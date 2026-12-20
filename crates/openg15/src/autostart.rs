//! Per-user startup registration. The operating system entry is the source of truth.
use std::io;

#[cfg(any(not(windows), test))]
fn desktop_entry() -> String {
    include_str!("../../../packaging/linux/openg15.desktop")
        .replace("Exec=openg15\n", "Exec=openg15 --hidden\n")
}

#[cfg(not(windows))]
fn path() -> io::Result<std::path::PathBuf> {
    crate::preferences::config_path()
        .and_then(|path| Some(path.parent()?.parent()?.join("autostart/openg15.desktop")))
        .ok_or_else(|| io::Error::other("configuration directory unavailable"))
}

#[cfg(not(windows))]
pub fn enabled() -> io::Result<bool> {
    path()?.try_exists()
}

#[cfg(not(windows))]
pub fn set_enabled(on: bool) -> io::Result<()> {
    write_desktop_entry(&path()?, on)
}

#[cfg(not(windows))]
fn write_desktop_entry(path: &std::path::Path, on: bool) -> io::Result<()> {
    if on {
        std::fs::create_dir_all(path.parent().unwrap())?;
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&tmp, desktop_entry())?;
        std::fs::rename(tmp, path)
    } else {
        match std::fs::remove_file(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

#[cfg(any(windows, test))]
fn windows_command(exe: &std::path::Path) -> std::ffi::OsString {
    let mut command = std::ffi::OsString::from("\"");
    command.push(exe);
    command.push("\" --hidden");
    command
}

#[cfg(windows)]
mod registry {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::*;

    const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const NAME: &str = "OpenG15";

    fn wide(value: &std::ffi::OsStr) -> Vec<u16> {
        value.encode_wide().chain([0]).collect()
    }

    fn result(code: u32) -> io::Result<()> {
        if code == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(code as i32))
        }
    }

    pub fn enabled() -> io::Result<bool> {
        let (key, name) = (wide(RUN.as_ref()), wide(NAME.as_ref()));
        let mut size = 0;
        // SAFETY: NUL-terminated inputs, and a valid size pointer for a size-only query.
        let code = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                null_mut(),
                &mut size,
            )
        };
        if code == ERROR_FILE_NOT_FOUND {
            Ok(false)
        } else {
            result(code).map(|()| true)
        }
    }

    pub fn set_enabled(on: bool) -> io::Result<()> {
        let (key, name) = (wide(RUN.as_ref()), wide(NAME.as_ref()));
        if on {
            let command = wide(&windows_command(&std::env::current_exe()?));
            // SAFETY: all buffers are NUL-terminated, with the size in bytes including NUL.
            result(unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    name.as_ptr(),
                    REG_SZ,
                    command.as_ptr().cast(),
                    (command.len() * 2) as u32,
                )
            })
        } else {
            // SAFETY: both key and value names are valid NUL-terminated buffers.
            let code =
                unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) };
            if code == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                result(code)
            }
        }
    }
}

#[cfg(windows)]
pub use registry::{enabled, set_enabled};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn startup_builders() {
        let entry = desktop_entry();
        assert!(entry.starts_with("[Desktop Entry]\n"));
        assert!(entry.lines().any(|line| line == "Exec=openg15 --hidden"));
        assert!(entry.lines().any(|line| line == "Terminal=false"));
        assert_eq!(
            windows_command(std::path::Path::new(
                r"C:\Program Files\OpenG15\öpeng15.exe"
            )),
            r#""C:\Program Files\OpenG15\öpeng15.exe" --hidden"#
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn desktop_entry_round_trip() {
        let dir = std::env::temp_dir().join(format!("openg15-autostart-{}", std::process::id()));
        let path = dir.join("autostart/openg15.desktop");
        write_desktop_entry(&path, false).unwrap();
        write_desktop_entry(&path, true).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), desktop_entry());
        write_desktop_entry(&path, false).unwrap();
        assert!(!path.exists());
        write_desktop_entry(&path, false).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
}
