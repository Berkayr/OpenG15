//! Atomic replacement of service-owned files in a protected directory.
use std::{fs, io, io::Write, path::Path};

pub fn replace(path: &Path, tmp: &Path, text: &str, durable: bool) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    // A stale journal is disposable. Never open an existing name for writing.
    match fs::remove_file(tmp) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o644);
    }
    let mut file = options.open(tmp)?;
    let result = file
        .write_all(text.as_bytes())
        .and_then(|()| if durable { file.sync_all() } else { Ok(()) });
    drop(file);
    let result = result.and_then(|()| fs::rename(tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result?;
    #[cfg(unix)]
    if durable && let Some(parent) = path.parent() {
        fs::File::open(if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        })?
        .sync_all()?;
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn replacement_never_truncates_link_target() {
        let root = std::env::temp_dir().join(format!("openg15-replace-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let victim = root.join("victim");
        let target = root.join("settings");
        let tmp = root.join("settings.tmp");
        fs::write(&victim, "keep").unwrap();
        for hard in [false, true] {
            if hard {
                fs::hard_link(&victim, &tmp).unwrap();
            } else {
                symlink(&victim, &tmp).unwrap();
            }
            replace(&target, &tmp, "new", true).unwrap();
            assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
            assert_eq!(fs::read_to_string(&target).unwrap(), "new");
        }
        fs::remove_dir_all(root).unwrap();
    }
}
