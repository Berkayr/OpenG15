//! Read-only diagnostics when the service cannot be reached.
use crate::AppWindow;
use std::io;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

pub const HARDWARE_REPORT: &str =
    "https://github.com/Berkayr/OpenG15/issues/new?template=hardware_report.yml";
pub const INSTALL: &str = if cfg!(windows) {
    "https://github.com/Berkayr/OpenG15#install-windows-1011"
} else {
    "https://github.com/Berkayr/OpenG15#install-linux"
};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Unavailable {
    Unsupported(String),
    Stopped,
    NotInstalled,
    Unknown,
    NotResponding,
}

impl Unavailable {
    pub(super) fn show(&self, ui: &AppWindow) {
        let (kind, detail) = match self {
            Self::Unsupported(reason) => (1, short_reason(reason)),
            Self::Stopped => (2, String::new()),
            Self::NotInstalled => (3, String::new()),
            Self::Unknown => (4, String::new()),
            Self::NotResponding => (5, String::new()),
        };
        ui.set_unavailable_kind(kind);
        ui.set_unavailable_detail(detail.into());
    }
}

fn short_reason(reason: &str) -> String {
    let reason = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    match reason.char_indices().nth(160) {
        Some((end, _)) => format!("{}…", &reason[..end]),
        None => reason,
    }
}

pub fn unsupported(ui: &AppWindow, reason: &str) {
    Unavailable::Unsupported(reason.into()).show(ui);
}

#[derive(Debug, PartialEq, Eq)]
enum ServiceState {
    NotInstalled,
    Stopped,
    Running,
}

fn classify_service(state: io::Result<ServiceState>) -> Unavailable {
    match state {
        Ok(ServiceState::NotInstalled) => Unavailable::NotInstalled,
        Ok(ServiceState::Stopped) => Unavailable::Stopped,
        Ok(ServiceState::Running) => Unavailable::NotResponding,
        Err(_) => Unavailable::Unknown,
    }
}

#[cfg(any(not(windows), test))]
fn classify_linux(hardware: io::Result<()>, state: io::Result<ServiceState>) -> Unavailable {
    if let Err(e) = hardware
        && e.kind() == io::ErrorKind::NotFound
    {
        return Unavailable::Unsupported(e.to_string());
    }
    classify_service(state)
}

#[cfg(any(not(windows), test))]
fn systemd_state(output: &str) -> Option<ServiceState> {
    let load = output
        .lines()
        .find_map(|line| line.strip_prefix("LoadState="))?;
    let active = output
        .lines()
        .find_map(|line| line.strip_prefix("ActiveState="))?;
    match (load, active) {
        (_, "active" | "reloading" | "refreshing") => Some(ServiceState::Running),
        ("not-found", _) => Some(ServiceState::NotInstalled),
        (
            "loaded" | "masked" | "error" | "bad-setting",
            "inactive" | "failed" | "activating" | "deactivating" | "maintenance",
        ) => Some(ServiceState::Stopped),
        _ => None,
    }
}

#[cfg(not(windows))]
fn service_state() -> io::Result<ServiceState> {
    use std::path::Path;
    let output = std::process::Command::new("systemctl")
        .args([
            "show",
            "--property=LoadState,ActiveState",
            "openg15d.service",
        ])
        .output();
    if let Ok(output) = &output
        && let Some(state) = systemd_state(&String::from_utf8_lossy(&output.stdout))
    {
        return Ok(state);
    }
    // A unit can still be installed when systemd is unavailable (e.g. in a container).
    for dir in [
        "/etc/systemd/system",
        "/run/systemd/system",
        "/usr/lib/systemd/system",
        "/lib/systemd/system",
    ] {
        match Path::new(dir).join("openg15d.service").symlink_metadata() {
            Ok(_) => return Ok(ServiceState::Stopped),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(ServiceState::NotInstalled)
}

#[cfg(any(windows, test))]
fn open_service_error(error: io::Error) -> io::Result<ServiceState> {
    match error.raw_os_error() {
        Some(1060) => Ok(ServiceState::NotInstalled), // ERROR_SERVICE_DOES_NOT_EXIST
        _ => Err(error),
    }
}

#[cfg(windows)]
fn service_state() -> io::Result<ServiceState> {
    use std::ptr::null;
    use windows_sys::Win32::System::Services::*;

    let manager = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) };
    if manager.is_null() {
        return Err(io::Error::last_os_error());
    }
    let name: Vec<u16> = "OpenG15".encode_utf16().chain([0]).collect();
    let service = unsafe { OpenServiceW(manager, name.as_ptr(), SERVICE_QUERY_STATUS) };
    // Capture GetLastError before closing the SCM handle.
    let opened = if service.is_null() {
        Err(io::Error::last_os_error())
    } else {
        Ok(service)
    };
    unsafe { CloseServiceHandle(manager) };
    let service = match opened {
        Ok(service) => service,
        Err(error) => return open_service_error(error),
    };
    let mut status = SERVICE_STATUS::default();
    let result = if unsafe { QueryServiceStatus(service, &mut status) } == 0 {
        Err(io::Error::last_os_error())
    } else if status.dwCurrentState == SERVICE_RUNNING {
        Ok(ServiceState::Running)
    } else {
        Ok(ServiceState::Stopped)
    };
    unsafe { CloseServiceHandle(service) };
    result
}

fn probe() -> Unavailable {
    #[cfg(not(windows))]
    {
        let hardware =
            openg15_core::linux::LinuxBackend::detect(std::path::Path::new("/")).map(|_| ());
        classify_linux(hardware, service_state())
    }
    #[cfg(windows)]
    {
        // AWCC WMI requires elevation. Only the service can diagnose Windows hardware.
        classify_service(service_state())
    }
}

#[derive(Default)]
pub struct Diagnostics {
    pending: Option<Receiver<Unavailable>>,
    last: Option<Instant>,
}

impl Diagnostics {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn update(&mut self, ui: &AppWindow) {
        if let Some(receiver) = &self.pending {
            match receiver.try_recv() {
                Ok(result) => result.show(ui),
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => Unavailable::Unknown.show(ui),
            }
            self.pending = None;
        }
        if self
            .last
            .is_none_or(|last| last.elapsed() >= Duration::from_secs(10))
        {
            let (sender, receiver) = mpsc::channel();
            self.pending = Some(receiver);
            self.last = Some(Instant::now());
            // System service queries can block; keep the window responsive.
            std::thread::spawn(move || {
                let _ = sender.send(probe());
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_formats_all_cases() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = AppWindow::new().unwrap();
        slint::select_bundled_translation("en").unwrap();
        for (windows, interface, start, restart, status) in [
            (
                false,
                "/sys/class/hwmon",
                "sudo systemctl start openg15d",
                "sudo systemctl restart openg15d",
                "systemctl status openg15d",
            ),
            (
                true,
                "AWCCWmiMethodFunction",
                "Start-Service OpenG15",
                "Restart-Service OpenG15",
                "Get-Service OpenG15",
            ),
        ] {
            ui.set_windows_platform(windows);
            unsupported(&ui, "Missing hardware interface");
            assert_eq!(
                ui.get_unavailable_title(),
                "Required hardware interface unavailable"
            );
            assert!(ui.get_unavailable_instructions().contains(interface));
            assert_eq!(ui.get_unavailable_detail(), "Missing hardware interface");
            assert_eq!(ui.get_unavailable_command(), "");
            for (case, title, command) in [
                (Unavailable::Stopped, "OpenG15 service is stopped", start),
                (
                    Unavailable::NotResponding,
                    "OpenG15 service is not responding",
                    restart,
                ),
                (
                    Unavailable::Unknown,
                    "Could not verify OpenG15 service status",
                    status,
                ),
                (
                    Unavailable::NotInstalled,
                    "OpenG15 service is not installed",
                    "",
                ),
            ] {
                case.show(&ui);
                assert_eq!(ui.get_unavailable_title(), title);
                assert_eq!(ui.get_unavailable_command(), command);
                assert_eq!(ui.get_unavailable_detail(), "");
                assert!(
                    ui.get_unavailable_instructions()
                        .contains(if command.is_empty() {
                            "installation instructions"
                        } else if windows {
                            "administrator PowerShell"
                        } else {
                            "terminal"
                        })
                );
            }
        }
        slint::select_bundled_translation("de").unwrap();
        Unavailable::Stopped.show(&ui);
        assert_eq!(
            ui.get_unavailable_title(),
            "Der OpenG15-Dienst ist angehalten"
        );
        assert_eq!(ui.get_unavailable_command(), "Start-Service OpenG15");
    }

    #[test]
    fn windows_service_decision_table() {
        assert_eq!(
            classify_service(open_service_error(io::Error::from_raw_os_error(1060))),
            Unavailable::NotInstalled
        );
        // Access denied, invalid handle, marked for deletion and RPC unavailable.
        for code in [5, 6, 1072, 1722] {
            let error = open_service_error(io::Error::from_raw_os_error(code)).unwrap_err();
            assert_eq!(error.raw_os_error(), Some(code));
            assert_eq!(classify_service(Err(error)), Unavailable::Unknown);
        }
        assert_eq!(
            classify_service(Ok(ServiceState::Stopped)),
            Unavailable::Stopped
        );
        assert_eq!(
            classify_service(Ok(ServiceState::Running)),
            Unavailable::NotResponding
        );
        // An error from the manager or the status query cannot prove absence.
        assert_eq!(
            classify_service(Err(io::Error::from_raw_os_error(1060))),
            Unavailable::Unknown
        );
    }

    #[test]
    fn linux_service_decision_table() {
        for (load, active, expected) in [
            ("not-found", "inactive", Unavailable::NotInstalled),
            ("loaded", "inactive", Unavailable::Stopped),
            ("loaded", "failed", Unavailable::Stopped),
            ("masked", "inactive", Unavailable::Stopped),
            ("bad-setting", "inactive", Unavailable::Stopped),
            ("loaded", "active", Unavailable::NotResponding),
            ("loaded", "reloading", Unavailable::NotResponding),
        ] {
            let output = format!("ActiveState={active}\nLoadState={load}\n");
            let state = || systemd_state(&output).ok_or_else(|| io::Error::other("unknown state"));
            assert_eq!(classify_linux(Ok(()), state()), expected);
            assert_eq!(
                classify_linux(Err(io::ErrorKind::PermissionDenied.into()), state()),
                expected
            );
            assert_eq!(
                classify_linux(
                    Err(io::Error::new(io::ErrorKind::NotFound, "missing driver")),
                    state()
                ),
                Unavailable::Unsupported("missing driver".into())
            );
        }
        assert_eq!(systemd_state("LoadState=loaded\n"), None);
        assert_eq!(
            classify_linux(Ok(()), Err(io::ErrorKind::PermissionDenied.into())),
            Unavailable::Unknown
        );
    }

    #[test]
    fn diagnostic_is_short_and_single_line() {
        assert_eq!(short_reason("missing\ninterface"), "missing interface");
        assert_eq!(
            short_reason(&"界".repeat(170)),
            format!("{}…", "界".repeat(160))
        );
    }
}
