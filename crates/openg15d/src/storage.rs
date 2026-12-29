//! Verify the installed service's filesystem trust boundary before opening data.
use std::{fs, io, path::Path};

fn unsafe_path(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("unsafe service path: {}", path.display()),
    )
}

#[cfg(target_os = "linux")]
fn check(path: &Path, directory: bool) -> io::Result<()> {
    check_owned(path, directory, 0)
}

#[cfg(target_os = "linux")]
fn check_owned(path: &Path, directory: bool, owner: u32) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::symlink_metadata(path)?;
    if metadata.uid() != owner
        || metadata.mode() & 0o022 != 0
        || if directory {
            !metadata.is_dir()
        } else {
            !metadata.is_file() || metadata.nlink() != 1
        }
    {
        return Err(unsafe_path(path));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn directory(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        directory(parent)?;
    }
    match check(path, true) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o755).create(path)?;
            check(path, true)
        }
        result => result,
    }
}

#[cfg(windows)]
fn check(path: &Path, directory: bool) -> io::Result<()> {
    use std::os::windows::{ffi::OsStrExt, fs::MetadataExt};
    use windows::Win32::{
        Foundation::*,
        Security::{Authorization::*, *},
    };
    use windows::core::PCWSTR;
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_attributes() & 0x400 != 0
        || if directory {
            !metadata.is_dir()
        } else {
            !metadata.is_file()
        }
    {
        return Err(unsafe_path(path));
    }
    let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut owner = PSID::default();
    let mut acl = std::ptr::null_mut();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: the returned owner and ACL are contained in the allocated descriptor.
    let status = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(name.as_ptr()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            Some(&mut acl),
            None,
            &mut descriptor,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status.0 as i32));
    }
    // SAFETY: inspect the ACL only while the descriptor remains allocated. The installed
    // private directory and files use ordinary allow ACEs for System and Administrators.
    let trusted = unsafe {
        let privileged = |sid| {
            IsWellKnownSid(sid, WinLocalSystemSid).as_bool()
                || IsWellKnownSid(sid, WinBuiltinAdministratorsSid).as_bool()
        };
        let trusted = !owner.0.is_null()
            && privileged(owner)
            && !acl.is_null()
            && (0..u32::from((*acl).AceCount)).all(|index| {
                let mut ace = std::ptr::null_mut();
                if GetAce(acl, index, &mut ace).is_err() || ace.is_null() {
                    return false;
                }
                let header = &*ace.cast::<ACE_HEADER>();
                // ACCESS_ALLOWED_ACE_TYPE is zero. Reject unfamiliar ACE types.
                if header.AceType != 0
                    || usize::from(header.AceSize) < std::mem::size_of::<ACCESS_ALLOWED_ACE>()
                {
                    return false;
                }
                let ace = &*ace.cast::<ACCESS_ALLOWED_ACE>();
                privileged(PSID((&ace.SidStart as *const u32).cast_mut().cast()))
            });
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        trusted
    };
    if !trusted {
        return Err(unsafe_path(path));
    }
    if !directory {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let file = fs::File::open(path)?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: file is open and info is writable for the duration of the call.
        unsafe {
            GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info)?;
        }
        if info.nNumberOfLinks != 1 {
            return Err(unsafe_path(path));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn directory(path: &Path) -> io::Result<()> {
    // ProgramData is a protected system directory, but users may create children.
    check(path, true)
}

fn files(parent: &Path, names: &[&str]) -> io::Result<()> {
    directory(parent)?;
    for name in names {
        let path = parent.join(name);
        match check(&path, false) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            result => result?,
        }
    }
    Ok(())
}

pub fn check_defaults(state: &Path, modes: &Path, rules: &Path, socket: &Path) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    // SAFETY: geteuid has no parameters or side effects.
    if unsafe { libc::geteuid() } != 0 {
        return Ok(());
    }
    if state == Path::new(crate::STATE) || modes == Path::new(crate::MODES) {
        let parent = Path::new(crate::STATE).parent().unwrap();
        #[cfg(target_os = "linux")]
        files(
            parent,
            &[
                "settings",
                "modes",
                "history",
                "gpu-apps",
                "settings.rapl-firmware",
                "settings.cpufreq",
                "power-managed",
            ],
        )?;
        #[cfg(windows)]
        files(
            parent,
            &[
                "settings",
                "modes",
                "rules",
                "history",
                "power-frequency",
                "rules.example",
            ],
        )?;
    }
    if rules == Path::new(crate::RULES) {
        files(rules.parent().unwrap(), &["rules"])?;
    }
    #[cfg(target_os = "linux")]
    if socket == Path::new(openg15_core::ipc::SOCKET) {
        directory(socket.parent().unwrap())?;
    }
    #[cfg(windows)]
    let _ = socket;
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn service_storage_rejects_writable_or_linked_paths() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = std::env::temp_dir().join(format!("openg15-storage-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    // SAFETY: geteuid has no parameters or side effects.
    let owner = unsafe { libc::geteuid() };
    assert!(check_owned(&root, true, owner).is_ok());
    fs::set_permissions(&root, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(check_owned(&root, true, owner).is_err());
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let file = root.join("settings");
    fs::write(&file, "get").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(check_owned(&file, false, owner).is_ok());
    assert!(check_owned(&file, false, owner.wrapping_add(1)).is_err());
    let link = root.join("link");
    symlink(&file, &link).unwrap();
    assert!(check_owned(&link, false, owner).is_err());
    fs::remove_file(&link).unwrap();
    fs::hard_link(&file, &link).unwrap();
    assert!(check_owned(&file, false, owner).is_err());
    fs::remove_dir_all(root).unwrap();
}
