use std::path::Path;
use std::time::Duration;
#[cfg(not(windows))]
use std::{fs, io::Read};

#[cfg(windows)]
pub use openg15_core::processes_windows::{battery_charge, on_ac, scan_processes};
#[cfg(all(test, not(windows)))]
use openg15_core::rules;
#[cfg(not(windows))]
use openg15_core::rules::ProcInfo;

#[cfg(not(windows))]
pub fn scan_processes(root: &Path) -> Vec<ProcInfo> {
    let mut procs = Vec::new();
    let Ok(entries) = fs::read_dir(root.join("proc")) else {
        return procs;
    };
    let deadline = std::time::Instant::now() + openg15_core::rules::PROCESS_SCAN_TIME;
    for entry in entries
        .flatten()
        .take(openg15_core::rules::PROCESS_SCAN_LIMIT)
    {
        if std::time::Instant::now() >= deadline {
            break;
        }
        if !entry
            .file_name()
            .as_encoded_bytes()
            .iter()
            .all(u8::is_ascii_digit)
        {
            continue;
        }
        let path = entry.path();
        let Ok(mut comm) = fs::read_to_string(path.join("comm")) else {
            continue;
        };
        if comm.ends_with('\n') {
            comm.pop();
        }
        // Only Steam's launcher needs a cmdline read, and cmdline can contain non-UTF-8 bytes.
        let steam = comm == "reaper" && steam_launcher(&path);
        procs.push(ProcInfo { comm, steam });
    }
    procs
}

#[cfg(not(windows))]
fn steam_launcher(path: &Path) -> bool {
    // shortcut: the launcher marker is expected in the first 64 KiB of argv;
    // revisit if a real Steam launcher exceeds this bound.
    let mut bytes = Vec::new();
    fs::File::open(path.join("cmdline"))
        .and_then(|file| file.take(64 * 1024).read_to_end(&mut bytes))
        .is_ok()
        && bytes
            .windows(b"SteamLaunch".len())
            .any(|w| w == b"SteamLaunch")
}

#[cfg(not(windows))]
pub use openg15_core::linux::{battery_charge, on_ac};

/// Charge for the battery rule. While the rule is active it reads slightly low, so a
/// reading that wavers around the limit does not switch the mode back and forth.
pub fn rule_charge(root: &Path, why: &str) -> Option<u8> {
    let margin = if why == "battery" { 2 } else { 0 };
    battery_charge(root).map(|charge| charge.saturating_sub(margin))
}

pub struct Selection {
    pub active: u8,
    pub why: String,
    return_since: Option<Duration>,
}

impl Selection {
    pub fn new((active, why): (u8, String)) -> Self {
        Self {
            active,
            why,
            return_since: None,
        }
    }

    pub fn update(&mut self, (active, why): (u8, String), auto: bool, now: Duration) {
        if auto && !self.why.is_empty() && why.is_empty() && active != self.active {
            let since = *self.return_since.get_or_insert(now);
            if now - since < Duration::from_secs(15) {
                return;
            }
        }
        self.return_since = None;
        self.active = active;
        self.why = why;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(not(windows))]
    use std::path::PathBuf;
    #[cfg(not(windows))]
    use std::time::{SystemTime, UNIX_EPOCH};

    #[cfg(not(windows))]
    struct FakeRoot(PathBuf);

    #[cfg(not(windows))]
    impl FakeRoot {
        fn new() -> Self {
            let n = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root =
                std::env::temp_dir().join(format!("openg15d-test-{}-{n}", std::process::id()));
            fs::create_dir(&root).unwrap();
            Self(root)
        }

        fn write(&self, path: &str, data: impl AsRef<[u8]>) {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, data).unwrap();
        }
    }

    #[cfg(not(windows))]
    impl Drop for FakeRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn launcher_scan_is_bounded() {
        let root = FakeRoot::new();
        let mut data = vec![b'x'; 64 * 1024];
        data.extend_from_slice(b"SteamLaunch");
        root.write("proc/1/cmdline", data);
        assert!(!steam_launcher(&root.0.join("proc/1")));
        root.write("proc/1/cmdline", b"reaper\0SteamLaunch\0");
        assert!(steam_launcher(&root.0.join("proc/1")));
    }

    #[cfg(not(windows))]
    #[test]
    fn fake_proc_and_power_decide_active_and_why() {
        let root = FakeRoot::new();
        root.write("proc/1/comm", "BLENDER\n");
        root.write("proc/2/comm", "reaper\n");
        root.write("proc/2/cmdline", b"reaper\0SteamLaunch\0AppId=123\0\xff");
        root.write("proc/3/comm", "other\n");
        root.write("proc/3/cmdline", "SteamLaunch");
        root.write("proc/4/cmdline", "SteamLaunch");
        root.write("proc/not-a-pid/comm", "obs\n");
        root.write("sys/class/power_supply/AC/type", "Mains\n");
        root.write("sys/class/power_supply/AC/online", "0\n");
        root.write("sys/class/power_supply/BAT0/type", "Battery\n");
        root.write("sys/class/power_supply/BAT0/online", "1\n");
        let rules = rules::default_rules();
        let decide = || rules::decide(1, true, &rules, &scan_processes(&root.0), on_ac(&root.0));
        let selected = Selection::new(decide());
        assert_eq!((selected.active, selected.why.as_str()), (3, "app:blender"));
        fs::remove_dir_all(root.0.join("proc/1")).unwrap();
        assert_eq!(decide(), (2, "app:steam-game".into()));
        fs::remove_file(root.0.join("proc/2/cmdline")).unwrap();
        assert_eq!(decide(), (4, "battery".into()));
        root.write("sys/class/power_supply/usb/type", "USB\n");
        root.write("sys/class/power_supply/usb/scope", "Device\n");
        root.write("sys/class/power_supply/usb/online", "1\n");
        assert_eq!(on_ac(&root.0), Some(false));
        root.write("sys/class/power_supply/usb/scope", "System\n");
        assert_eq!(on_ac(&root.0), Some(true));
        fs::remove_dir_all(root.0.join("sys/class/power_supply/usb")).unwrap();
        root.write("sys/class/power_supply/AC2/type", "Mains\n");
        root.write("sys/class/power_supply/AC2/online", "1\n");
        assert_eq!(decide(), (1, String::new()));
        fs::remove_dir_all(root.0.join("sys/class/power_supply/AC")).unwrap();
        root.write("sys/class/power_supply/AC2/online", "unknown\n");
        assert_eq!(on_ac(&root.0), None);
        fs::remove_dir_all(root.0.join("sys/class/power_supply/AC2")).unwrap();
        assert_eq!(on_ac(&root.0), None);
    }

    #[cfg(not(windows))]
    #[test]
    fn active_battery_rule_ignores_a_wavering_charge() {
        let root = FakeRoot::new();
        assert_eq!(rule_charge(&root.0, ""), None);
        root.write("sys/class/power_supply/BAT0/capacity", "31\n");
        assert_eq!(rule_charge(&root.0, ""), Some(31));
        assert_eq!(rule_charge(&root.0, "battery"), Some(29));
        root.write("sys/class/power_supply/BAT0/capacity", "1\n");
        assert_eq!(rule_charge(&root.0, "battery"), Some(0));
    }

    #[test]
    fn return_delay_resets_and_auto_off_is_immediate() {
        let mut selected = Selection::new((1, String::new()));
        let mut update = |active, why: &str, auto, seconds| {
            selected.update((active, why.into()), auto, Duration::from_secs(seconds));
            (selected.active, selected.why.clone())
        };
        assert_eq!(update(3, "app:blender", true, 0), (3, "app:blender".into()));
        assert_eq!(update(1, "", true, 5), (3, "app:blender".into()));
        assert_eq!(update(1, "", true, 19), (3, "app:blender".into()));
        assert_eq!(
            update(3, "app:blender", true, 20),
            (3, "app:blender".into())
        );
        assert_eq!(update(1, "", true, 25), (3, "app:blender".into()));
        assert_eq!(update(1, "", true, 39), (3, "app:blender".into()));
        assert_eq!(update(1, "", true, 40), (1, String::new()));
        assert_eq!(update(4, "battery", true, 41), (4, "battery".into()));
        assert_eq!(
            update(3, "app:blender", true, 42),
            (3, "app:blender".into())
        );
        assert_eq!(update(1, "", false, 43), (1, String::new()));
        assert_eq!(update(1, "app:editor", true, 44), (1, "app:editor".into()));
        assert_eq!(update(1, "", true, 45), (1, String::new()));
    }
}
