//! The G key belongs to the interactive session, including while the UI is hidden in the tray.
use std::{path::PathBuf, ptr::null_mut, sync::mpsc, thread};
use windows_sys::Win32::{
    System::Threading::GetCurrentThreadId,
    UI::{
        Input::KeyboardAndMouse::{MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_F17},
        WindowsAndMessaging::{
            GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, WM_HOTKEY, WM_QUIT,
        },
    },
};

const ID: i32 = 1;

pub struct Hotkey {
    thread: u32,
    worker: Option<thread::JoinHandle<()>>,
}

impl Hotkey {
    pub fn start(socket: PathBuf) -> Option<Self> {
        Self::register(move || {
            if let Err(e) = openg15_core::ipc::toggle_gmode(&socket) {
                eprintln!("openg15: G key: {e}");
            }
        })
    }

    fn register(mut toggle: impl FnMut() + Send + 'static) -> Option<Self> {
        let (ready, result) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .spawn(move || {
                // SAFETY: this thread owns its message queue and registration for its lifetime.
                unsafe {
                    let mut message = MSG::default();
                    PeekMessageW(&mut message, null_mut(), 0, 0, PM_NOREMOVE);
                    if RegisterHotKey(null_mut(), ID, MOD_NOREPEAT, u32::from(VK_F17)) == 0 {
                        let _ = ready.send(None);
                        return;
                    }
                    if ready.send(Some(GetCurrentThreadId())).is_ok() {
                        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                            if message.message == WM_HOTKEY && message.wParam == ID as usize {
                                toggle();
                            }
                        }
                    }
                    UnregisterHotKey(null_mut(), ID);
                }
            })
            .ok()?;
        match result.recv().ok().flatten() {
            Some(thread) => Some(Self {
                thread,
                worker: Some(worker),
            }),
            None => {
                let _ = worker.join();
                None
            }
        }
    }
}

impl Drop for Hotkey {
    fn drop(&mut self) {
        // SAFETY: WM_QUIT carries no pointer payload, and the worker created its queue before reporting ready.
        unsafe {
            PostThreadMessageW(self.thread, WM_QUIT, 0, 0);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_conflict_exits_without_a_worker() {
        // Some CI sessions have no interactive desktop. A failed initial registration is also safe.
        if let Some(first) = Hotkey::register(|| {}) {
            assert!(Hotkey::register(|| panic!("conflicting hotkey dispatched")).is_none());
            drop(first);
            assert!(Hotkey::register(|| {}).is_some());
        }
    }
}
