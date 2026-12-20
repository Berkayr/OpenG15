use crate::Shared;
use openg15_core::ipc::{self, Request};
use std::sync::Mutex;

#[cfg(not(windows))]
#[path = "transport/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "transport/windows.rs"]
mod platform;
pub use platform::listen;

#[cfg(all(test, not(windows)))]
pub use platform::serve_one;

pub(super) fn serve(line: &str, shared: &Mutex<Shared>) -> String {
    if !line.ends_with('\n') || line.len() > ipc::MAX_LINE_BYTES {
        return "err request must end within 256 bytes\n".into();
    }
    let result = Request::parse(line).and_then(|req| {
        #[cfg(windows)]
        if let Request::Feature(command) = &req
            && command.bios_write()
        {
            return crate::features_windows::request(shared, command.clone());
        }
        shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .request(req)
    });
    let answer = result.unwrap_or_else(|e| format!("err {}", e.replace(['\r', '\n'], " ")));
    let limit = if answer.starts_with("ok modes ") || answer.starts_with("ok rules ") {
        ipc::MAX_REPLY_BYTES
    } else {
        ipc::MAX_LINE_BYTES
    };
    if answer.len() >= limit {
        return "err response exceeds limit\n".into();
    }
    format!("{answer}\n")
}
