use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::{fs::PermissionsExt, io::AsRawFd};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use openg15_core::ipc::MAX_LINE_BYTES;

pub fn serve_one(stream: UnixStream, handle: impl FnOnce(&str) -> String) -> std::io::Result<()> {
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut buffer = [0; MAX_LINE_BYTES];
    let mut used = 0;
    let mut reader = &stream;
    let mut answer = "err request must end within 256 bytes\n".to_string();
    while used < buffer.len() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        stream.set_read_timeout(Some(remaining))?;
        let n = reader.read(&mut buffer[used..])?;
        if n == 0 {
            break;
        }
        let start = used;
        used += n;
        if let Some(i) = buffer[start..used].iter().position(|&b| b == b'\n') {
            answer = match std::str::from_utf8(&buffer[..start + i + 1]) {
                Ok(line) => handle(line),
                Err(_) => "err invalid UTF-8\n".into(),
            };
            break;
        }
    }
    (&stream).write_all(answer.as_bytes())
}

pub struct Listener {
    stop: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
}

impl Listener {
    pub fn finish(&mut self) -> std::io::Result<()> {
        self.stop.store(true, Ordering::SeqCst);
        for worker in self.workers.drain(..) {
            worker
                .join()
                .map_err(|_| std::io::Error::other("socket worker panicked"))?;
        }
        Ok(())
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

pub fn listen(
    path: &Path,
    handle: impl Fn(&str) -> String + Send + Sync + 'static,
) -> std::io::Result<Listener> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Never unlink an active service's socket or a non-socket file.
    if let Ok(metadata) = std::fs::symlink_metadata(path) {
        use std::os::unix::fs::FileTypeExt;
        if !metadata.file_type().is_socket()
            || !openg15_core::ipc::connect_local(path)
                .is_err_and(|e| e.kind() == std::io::ErrorKind::ConnectionRefused)
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AddrInUse,
                "socket path already in use",
            ));
        }
        std::fs::remove_file(path)?;
    }
    let listener = Arc::new(UnixListener::bind(path)?);
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666))?;
    listener.set_nonblocking(true)?;
    let handle = Arc::new(super::limited(handle));
    let mut group = Listener {
        stop: Arc::new(AtomicBool::new(false)),
        workers: Vec::new(),
    };
    for _ in 0..super::CLIENTS {
        let (listener, handle, stop) = (listener.clone(), handle.clone(), group.stop.clone());
        group
            .workers
            .push(std::thread::Builder::new().spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    let mut descriptor = libc::pollfd {
                        fd: listener.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    // SAFETY: poll receives one initialized descriptor while listener is alive.
                    if unsafe { libc::poll(&mut descriptor, 1, 100) } <= 0 {
                        continue;
                    }
                    if let Ok((stream, _)) = listener.accept()
                        && stream.set_nonblocking(false).is_ok()
                    {
                        let _ = serve_one(stream, &*handle);
                    }
                }
            })?);
    }
    Ok(group)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_socket_cannot_be_unlinked_by_another_listener() {
        let path =
            std::env::temp_dir().join(format!("openg15-listener-{}.sock", std::process::id()));
        let mut listener = listen(&path, |_| "ok\n".into()).unwrap();
        assert!(listen(&path, |_| panic!("second listener dispatched")).is_err());
        let mut client = UnixStream::connect(&path).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        client.write_all(b"get\n").unwrap();
        let mut reply = [0; 3];
        client.read_exact(&mut reply).unwrap();
        assert_eq!(&reply, b"ok\n");
        listener.finish().unwrap();
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn slow_clients_are_bounded_and_do_not_block_one_other_client() {
        let path = std::env::temp_dir().join(format!("openg15-slow-{}.sock", std::process::id()));
        let mut listener = listen(&path, |_| "ok\n".into()).unwrap();
        let start = Instant::now();
        let mut idle = Vec::new();
        for _ in 0..super::super::CLIENTS - 1 {
            let mut client = UnixStream::connect(&path).unwrap();
            client.write_all(b"g").unwrap();
            idle.push(client);
        }
        std::thread::sleep(Duration::from_millis(50));
        let mut client = UnixStream::connect(&path).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        client.write_all(b"get\n").unwrap();
        let mut reply = [0; 3];
        client.read_exact(&mut reply).unwrap();
        assert_eq!(&reply, b"ok\n");
        listener.finish().unwrap();
        assert!(start.elapsed() < Duration::from_secs(4));
        std::fs::remove_file(path).unwrap();
    }
}
