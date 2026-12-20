use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use crate::STOP;
use openg15_core::pipe::Server;

pub struct Listener {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Listener {
    pub fn finish(&mut self) -> io::Result<()> {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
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
    handle: impl Fn(&str) -> String + Send + std::panic::RefUnwindSafe + 'static,
) -> io::Result<Listener> {
    let server = Server::create(path)?;
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = stop.clone();
    let worker = std::thread::Builder::new().spawn(move || {
        let result = std::panic::catch_unwind(|| {
            while !stopping.load(Ordering::SeqCst) {
                if let Err(e) = server.serve(&handle)
                    && e.kind() != io::ErrorKind::TimedOut
                {
                    eprintln!("openg15d: pipe client: {e}");
                }
            }
        });
        if let Err(panic) = result {
            STOP.store(true, Ordering::SeqCst);
            // Keep the exclusive pipe handle until the controller releases the hardware.
            while !stopping.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            std::panic::resume_unwind(panic);
        }
    })?;
    Ok(Listener {
        stop,
        worker: Some(worker),
    })
}
