//! Detect known competing fan controllers without touching their settings.
use openg15_core::rules::ProcInfo;
use std::path::Path;

fn controller(name: &str, windows: bool) -> Option<&'static str> {
    let name = name.trim().to_ascii_lowercase();
    let name = name
        .strip_suffix(if windows { ".exe" } else { ".service" })
        .unwrap_or(&name);
    match name {
        "tcc-g15" => Some("tcc-g15"),
        "awcc" => Some("AWCC"),
        "awccservice" if windows => Some("AWCC"),
        "alienfx" | "alienfx-gui" | "alienfx-daemon" => Some("alienfx"),
        "nbfc" | "nbfc_service" | "nbfc-service" => Some("nbfc"),
        "thinkfan" if !windows => Some("thinkfan"),
        "fancontrol" if !windows => Some("fancontrol"),
        name if windows && name.starts_with("alienwarecommandcenter") => {
            Some("AlienwareCommandCenter")
        }
        name if windows && name.starts_with("nbfc") => Some("nbfc"),
        _ => None,
    }
}

fn detect<'a>(names: impl IntoIterator<Item = &'a str>, windows: bool) -> Option<&'static str> {
    names
        .into_iter()
        .filter_map(|name| controller(name, windows))
        .min()
}

#[cfg(not(windows))]
fn active_services(root: &Path) -> Vec<String> {
    let systemctl = if root == Path::new("/") {
        "systemctl".into()
    } else {
        root.join("usr/bin/systemctl")
    };
    let Ok(output) = std::process::Command::new(systemctl)
        .args([
            "list-units",
            "--type=service",
            "--state=active",
            "--no-legend",
            "--plain",
            "--no-pager",
        ])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.split_whitespace().next().map(str::to_owned))
        .collect()
}

#[cfg(windows)]
fn active_services(_: &Path) -> Vec<String> {
    use windows::Win32::Foundation::ERROR_MORE_DATA;
    use windows::Win32::System::Services::*;
    use windows::core::{Owned, PCWSTR};

    // SAFETY: null machine/database names select the local service manager.
    let Ok(handle) =
        (unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_ENUMERATE_SERVICE) })
    else {
        return Vec::new();
    };
    // SAFETY: OpenSCManagerW returned an owned handle that must be closed once.
    let handle = unsafe { Owned::new(handle) };
    let mut buffer = vec![
        ENUM_SERVICE_STATUSW::default();
        256 * 1024 / std::mem::size_of::<ENUM_SERVICE_STATUSW>()
    ];
    let mut names = Vec::new();
    let mut resume = 0;
    loop {
        let (mut needed, mut count) = (0, 0);
        // SAFETY: the aligned buffer holds both records and their strings until the next call.
        let result = unsafe {
            EnumServicesStatusW(
                *handle,
                SERVICE_WIN32,
                SERVICE_ACTIVE,
                Some(buffer.as_mut_ptr()),
                std::mem::size_of_val(buffer.as_slice()) as u32,
                &mut needed,
                &mut count,
                Some(&mut resume),
            )
        };
        if result
            .as_ref()
            .is_err_and(|e| e.code() != ERROR_MORE_DATA.to_hresult())
        {
            break;
        }
        for entry in &buffer[..count as usize] {
            // SAFETY: successful enumeration returns NUL-terminated names within the live buffer.
            if let Ok(name) = unsafe { entry.lpServiceName.to_string() } {
                names.push(name);
            }
        }
        if result.is_ok() || resume == 0 || count == 0 {
            break;
        }
    }
    names
}

pub fn scan(root: &Path, processes: &[ProcInfo]) -> String {
    let process = detect(processes.iter().map(|p| p.comm.as_str()), cfg!(windows));
    process
        .or_else(|| {
            detect(
                active_services(root).iter().map(String::as_str),
                cfg!(windows),
            )
        })
        .unwrap_or_default()
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(windows))]
    #[test]
    fn active_units_are_considered_when_process_list_is_empty() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("openg15-conflict-{}", std::process::id()));
        let bin = root.join("usr/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let systemctl = bin.join("systemctl");
        std::fs::write(&systemctl, "#!/bin/sh\nprintf '%s\\n' 'thermald.service loaded active running' 'nbfc.service loaded active running'\n").unwrap();
        std::fs::set_permissions(&systemctl, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(scan(&root, &[]), "nbfc");
        std::fs::write(
            &systemctl,
            "#!/bin/sh\nprintf '%s\\n' 'thermald.service loaded active running'\n",
        )
        .unwrap();
        assert_eq!(scan(&root, &[]), "");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn competing_processes_and_units() {
        for (name, expected) in [
            ("tcc-g15", "tcc-g15"),
            ("awcc.service", "AWCC"),
            ("alienfx-gui", "alienfx"),
            ("nbfc_service", "nbfc"),
            ("thinkfan.service", "thinkfan"),
            ("fancontrol", "fancontrol"),
        ] {
            assert_eq!(
                detect(["openg15d", "thermald", name], false),
                Some(expected)
            );
        }
        for (name, expected) in [
            ("AWCC.exe", "AWCC"),
            (
                "AlienwareCommandCenterService.exe",
                "AlienwareCommandCenter",
            ),
            ("tcc-g15.exe", "tcc-g15"),
            ("alienfx-gui.exe", "alienfx"),
            ("NbfcService", "nbfc"),
        ] {
            assert_eq!(detect(["openg15d.exe", name], true), Some(expected));
        }
        assert_eq!(
            detect(
                ["thermald", "openg15d", "not-thinkfan", "awcc-notes"],
                false
            ),
            None
        );
        assert_eq!(
            detect(["thermald.exe", "openg15d.exe", "not-AWCC.exe"], true),
            None
        );
    }
}
