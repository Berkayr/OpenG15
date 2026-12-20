use crate::Shared;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn serve_one(stream: UnixStream, shared: &Mutex<Shared>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut line = String::new();
    // A request is one short line; cap it so a client cannot make us buffer a lot.
    BufReader::new((&stream).take(openg15_core::ipc::MAX_LINE_BYTES as u64))
        .read_line(&mut line)?;
    if !line.ends_with('\n') {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "incomplete request",
        ));
    }
    (&stream).write_all(super::serve(&line, shared).as_bytes())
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
