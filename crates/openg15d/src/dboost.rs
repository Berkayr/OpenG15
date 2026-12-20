//! Dynamic Boost enablement lives in systemd; the service runs only on AC.
use std::io;
use std::path::Path;
use std::process::Output;
use std::sync::Mutex;

const UNIT: &str = "nvidia-powerd.service";
static OPERATIONS: Mutex<()> = Mutex::new(());

fn systemctl(root: &Path, args: &[&str]) -> io::Result<Output> {
    let seconds = if matches!(args.first(), Some(&("show" | "is-enabled" | "is-active"))) {
        2
    } else {
        10
    };
    openg15_core::linux::systemctl(root, seconds)
        .args(args)
        .arg(UNIT)
        .output()
}

fn result(root: &Path, args: &[&str]) -> Option<String> {
    let output = systemctl(root, args).ok()?;
    Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

#[derive(Debug, PartialEq, Eq)]
struct State {
    enabled: bool,
    active: bool,
}

fn state(root: &Path) -> Option<State> {
    let output = systemctl(root, &["show", "--property=LoadState", "--value"]).ok()?;
    if !output.status.success() || String::from_utf8_lossy(&output.stdout).trim() != "loaded" {
        return None;
    }
    let enabled = match result(root, &["is-enabled"])?.as_str() {
        "enabled" | "enabled-runtime" => true,
        "disabled" | "static" | "indirect" => false,
        _ => return None,
    };
    let active = match result(root, &["is-active"])?.as_str() {
        "active" | "activating" | "reloading" => true,
        "inactive" | "failed" | "deactivating" => false,
        _ => return None,
    };
    Some(State { enabled, active })
}

pub fn caps(root: &Path) -> String {
    // Observe the actual service state even if the user changed it outside OpenG15.
    let _guard = OPERATIONS.lock().unwrap_or_else(|e| e.into_inner());
    state(root).map_or_else(String::new, |s| {
        format!(
            " dboost=1 dbooston={} dboostactive={}",
            u8::from(s.enabled),
            u8::from(s.active)
        )
    })
}

fn change(root: &Path, args: &[&str]) -> Result<(), String> {
    let output = systemctl(root, args).map_err(|e| e.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        eprintln!(
            "openg15d: {UNIT}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        Err("could not change Dynamic Boost service".into())
    }
}

pub fn set(root: &Path, on: bool) -> Result<(), String> {
    let _guard = OPERATIONS.lock().unwrap_or_else(|e| e.into_inner());
    let s = state(root).ok_or("Dynamic Boost unavailable")?;
    if !on {
        return change(root, &["disable", "--now"]);
    }
    if crate::automatic::on_ac(root) == Some(true) {
        return change(root, &["enable", "--now"]);
    }
    // On battery (or unknown power), enable the unit without starting the GPU daemon.
    if s.active {
        change(root, &["stop"])?;
    }
    change(root, &["enable"])
}

pub fn reconcile(root: &Path) -> Result<(), String> {
    let _guard = OPERATIONS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = state(root).filter(|s| s.enabled) else {
        return Ok(());
    };
    let ac = crate::automatic::on_ac(root) == Some(true);
    if ac != s.active {
        change(root, &[if ac { "start" } else { "stop" }])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn fixed_unit_commands_follow_ac_and_enablement() {
        let root = std::env::temp_dir().join(format!("openg15-dboost-{}", std::process::id()));
        let bin = root.join("usr/bin");
        let ac = root.join("sys/class/power_supply/AC");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&ac).unwrap();
        fs::write(ac.join("type"), "Mains").unwrap();
        fs::write(ac.join("online"), "1").unwrap();
        let ctl = bin.join("systemctl");
        fs::write(
            &ctl,
            r#"#!/bin/sh
cd "$(dirname "$0")"/../.. || exit 1
printf '%s\n' "$*" >> calls
case "$*" in
  'show --property=LoadState --value nvidia-powerd.service') cat loaded;;
  'is-enabled nvidia-powerd.service') cat enabled;;
  'is-active nvidia-powerd.service') cat active;;
  'enable --now nvidia-powerd.service') echo enabled > enabled; echo active > active;;
  'enable nvidia-powerd.service') echo enabled > enabled;;
  'disable --now nvidia-powerd.service') echo disabled > enabled; echo inactive > active;;
  'start nvidia-powerd.service') echo active > active;;
  'stop nvidia-powerd.service') echo inactive > active;;
  *) exit 1;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&ctl, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(root.join("loaded"), "not-found").unwrap();
        fs::write(root.join("enabled"), "disabled").unwrap();
        fs::write(root.join("active"), "inactive").unwrap();
        assert_eq!(caps(&root), "");
        assert!(set(&root, true).is_err());
        fs::write(root.join("loaded"), "loaded").unwrap();
        assert_eq!(caps(&root), " dboost=1 dbooston=0 dboostactive=0");
        set(&root, true).unwrap();
        assert_eq!(caps(&root), " dboost=1 dbooston=1 dboostactive=1");
        fs::write(ac.join("online"), "0").unwrap();
        reconcile(&root).unwrap();
        assert_eq!(caps(&root), " dboost=1 dbooston=1 dboostactive=0");
        fs::write(ac.join("online"), "1").unwrap();
        reconcile(&root).unwrap();
        assert_eq!(caps(&root), " dboost=1 dbooston=1 dboostactive=1");
        set(&root, false).unwrap();
        reconcile(&root).unwrap();
        assert_eq!(caps(&root), " dboost=1 dbooston=0 dboostactive=0");
        fs::write(ac.join("online"), "0").unwrap();
        set(&root, true).unwrap();
        assert_eq!(caps(&root), " dboost=1 dbooston=1 dboostactive=0");
        set(&root, false).unwrap();
        let calls = fs::read_to_string(root.join("calls")).unwrap();
        for args in ["enable --now", "disable --now", "enable", "start", "stop"] {
            assert!(calls.lines().any(|line| line == format!("{args} {UNIT}")));
        }
        fs::remove_dir_all(root).unwrap();
    }
}
