use std::ffi::OsString;
use std::io;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::System::Console::{
    CTRL_BREAK_EVENT, CTRL_C_EVENT, CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT,
    SetConsoleCtrlHandler,
};
use windows::core::BOOL;
use windows_service::{
    define_windows_service,
    service::{
        ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
        ServiceType,
    },
    service_control_handler::{self, ServiceControlHandlerResult, ServiceStatusHandle},
    service_dispatcher,
};

use crate::STOP;

const NAME: &str = "OpenG15";
static STATUS: OnceLock<ServiceStatusHandle> = OnceLock::new();
static FOREGROUND_DONE: AtomicBool = AtomicBool::new(false);
define_windows_service!(ffi_service_main, service_main);

pub fn dispatch() -> windows_service::Result<()> {
    service_dispatcher::start(NAME, ffi_service_main)
}

fn status(state: ServiceState, code: u32) -> ServiceStatus {
    ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: if state == ServiceState::Running {
            ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
        } else {
            ServiceControlAccept::empty()
        },
        exit_code: ServiceExitCode::Win32(code),
        checkpoint: u32::from(state == ServiceState::StopPending),
        wait_hint: if state == ServiceState::StopPending {
            Duration::from_secs(30)
        } else {
            Duration::ZERO
        },
        process_id: None,
    }
}

fn service_main(_: Vec<OsString>) {
    if let Err(e) = run_service() {
        eprintln!("openg15d: service: {e}");
    }
}

fn run_service() -> windows_service::Result<()> {
    let handle = service_control_handler::register(NAME, |event| match event {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            if let Some(handle) = STATUS.get() {
                let _ = handle.set_service_status(status(ServiceState::StopPending, 0));
            }
            STOP.store(true, Ordering::SeqCst);
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    })?;
    let _ = STATUS.set(handle);
    handle.set_service_status(status(ServiceState::Running, 0))?;
    let result = std::panic::catch_unwind(|| crate::command(&["run".into()], false));
    let code = match result {
        Ok(Ok(())) => 0,
        Ok(Err(e)) => {
            eprintln!("openg15d: {e}");
            1
        }
        Err(_) => 1,
    };
    handle.set_service_status(status(ServiceState::Stopped, code))
}

unsafe extern "system" fn console_handler(event: u32) -> BOOL {
    match event {
        CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT
        | CTRL_SHUTDOWN_EVENT => {
            STOP.store(true, Ordering::SeqCst);
            if !matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT) {
                let deadline = Instant::now() + Duration::from_secs(4);
                while !FOREGROUND_DONE.load(Ordering::SeqCst) && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(25));
                }
            }
            true.into()
        }
        _ => false.into(),
    }
}

pub fn foreground_done() {
    FOREGROUND_DONE.store(true, Ordering::SeqCst);
}

pub fn register_console_handler() -> io::Result<()> {
    // SAFETY: the callback only stores to a static atomic and stays valid for the process lifetime.
    unsafe { SetConsoleCtrlHandler(Some(console_handler), true)? };
    Ok(())
}
