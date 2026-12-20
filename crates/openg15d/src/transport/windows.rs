use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use crate::STOP;
use openg15_core::pipe::Server;

pub struct Listener {
    stop: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
    _servers: Vec<Arc<Server>>,
}

impl Listener {
    pub fn finish(&mut self) -> io::Result<()> {
        self.stop.store(true, Ordering::SeqCst);
        for worker in self.workers.drain(..) {
            worker
                .join()
                .map_err(|_| io::Error::other("named pipe thread panicked"))?;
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
    handle: impl Fn(&str) -> String + Send + Sync + std::panic::RefUnwindSafe + 'static,
) -> io::Result<Listener> {
    let servers: Vec<_> = Server::pool(path)?.into_iter().map(Arc::new).collect();
    let mut listener = Listener {
        stop: Arc::new(AtomicBool::new(false)),
        workers: Vec::new(),
        _servers: servers,
    };
    let handle = Arc::new(super::limited(handle));
    for server in &listener._servers {
        let (server, stopping, handle) = (server.clone(), listener.stop.clone(), handle.clone());
        listener
            .workers
            .push(std::thread::Builder::new().spawn(move || {
                let result = std::panic::catch_unwind(|| {
                    while !stopping.load(Ordering::SeqCst) {
                        let _ = server.serve(&*handle);
                    }
                });
                if let Err(panic) = result {
                    STOP.store(true, Ordering::SeqCst);
                    std::panic::resume_unwind(panic);
                }
            })?);
    }
    Ok(listener)
}
