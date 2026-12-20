use crate::Shared;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use openg15_core::ipc::MAX_LINE_BYTES;

pub fn serve_one(stream: UnixStream, shared: &Mutex<Shared>) -> std::io::Result<()> {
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
                Ok(line) => super::serve(line, shared),
                Err(_) => "err invalid UTF-8\n".into(),
            };
            break;
        }
    }
    (&stream).write_all(answer.as_bytes())
}

pub fn listen(path: &Path, shared: Arc<Mutex<Shared>>) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // A leftover socket from a crash would make bind fail.
    let _ = std::fs::remove_file(path);
    let listener = match UnixListener::bind(path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!(
                "openg15d: socket {}: {e} (UI cannot change mode)",
                path.display()
            );
            return Ok(());
        }
    };
    // The UI runs as the user; changing the fan mode needs no extra rights.
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666));
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if let Err(e) = serve_one(stream, &shared) {
                eprintln!("openg15d: client: {e}");
            }
        }
    });
    Ok(())
}
