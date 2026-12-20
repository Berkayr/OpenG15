use crate::{Shared, save};
use openg15_core::ipc::{self, Request};
use std::sync::Mutex;

#[cfg(not(windows))]
#[path = "transport/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "transport/windows.rs"]
mod platform;
pub use platform::listen;

fn serve(line: &str, shared: &Mutex<Shared>) -> String {
    let answer = match Request::parse(line) {
        Ok(req) => {
            let mut sh = shared.lock().unwrap_or_else(|e| e.into_inner());
            let before = sh.settings;
            req.apply(&mut sh.settings);
            if sh.settings != before {
                sh.changed = true;
                save(&sh.state, sh.settings);
                println!("openg15d: settings {:?}", sh.settings);
            }
            ipc::reply(sh.settings, &sh.live)
        }
        Err(e) => format!("err {e}"),
    };
    if answer.len() >= ipc::MAX_LINE_BYTES {
        return "err response exceeds limit\n".into();
    }
    format!("{answer}\n")
}
