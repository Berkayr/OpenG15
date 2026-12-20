use crate::features::{Command, TIMEOUTS};
use std::{
    fs, io,
    io::Write,
    path::{Path, PathBuf},
};

const BAT: &str = "sys/class/power_supply/BAT0";
const RAPL: &str = "sys/class/powercap/intel-rapl:0";
const RAPL_MMIO: &str = "sys/class/powercap/intel-rapl-mmio:0";
const LED: &str = "sys/class/leds/dell::kbd_backlight";
const BIOS: &str = "sys/class/firmware-attributes/dell-wmi-sysman";

pub struct Features {
    root: PathBuf,
    firmware: Option<FirmwarePower>,
}

fn read(path: &Path) -> Option<String> {
    Some(fs::read_to_string(path).ok()?.trim().into())
}
fn number(path: &Path) -> Option<u64> {
    read(path)?.parse().ok()
}
fn writable(path: &Path) -> bool {
    fs::OpenOptions::new().write(true).open(path).is_ok()
}
fn transaction(writes: &[(PathBuf, String)]) -> io::Result<()> {
    let old = writes
        .iter()
        .map(|(p, _)| {
            let value = fs::read_to_string(p)?;
            if p.file_name().is_some_and(|n| n == "charge_types") {
                Ok(value
                    .split_whitespace()
                    .find_map(|v| v.strip_prefix('[')?.strip_suffix(']'))
                    .unwrap_or(value.trim())
                    .to_owned())
            } else {
                Ok(value.trim().to_owned())
            }
        })
        .collect::<io::Result<Vec<_>>>()?;
    for (i, (path, value)) in writes.iter().enumerate() {
        if let Err(e) = fs::write(path, value) {
            for j in (0..=i).rev() {
                if let Err(error) = fs::write(&writes[j].0, &old[j]) {
                    eprintln!("openg15d: restore {}: {error}", writes[j].0.display());
                }
            }
            return Err(e);
        }
    }
    Ok(())
}

struct FirmwarePower {
    path: PathBuf,
    pl1: u64,
    pl2: u64,
    ceiling: u64,
    boot: String,
}

impl FirmwarePower {
    fn load(root: &Path, state: &Path, current: (u64, u64)) -> io::Result<Self> {
        let path = state.with_extension("rapl-firmware");
        let boot = read(&root.join("proc/sys/kernel/random/boot_id")).unwrap_or_else(|| "-".into());
        let mut pl1 = current.0;
        let mut pl2 = current.1;
        let mut applied = None;
        match fs::read_to_string(&path) {
            Ok(text) => {
                let mut fields = text.split_whitespace();
                let invalid = || {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "invalid RAPL firmware reference",
                    )
                };
                let old_pl1: u64 = fields
                    .next()
                    .and_then(|v| v.parse().ok())
                    .filter(|v| *v > 0)
                    .ok_or_else(invalid)?;
                let old_pl2: u64 = fields
                    .next()
                    .and_then(|v| v.parse().ok())
                    .filter(|v| *v > 0)
                    .ok_or_else(invalid)?;
                // A preset left by an interrupted run in this boot is not a firmware change.
                if let Some(previous) = fields.next() {
                    let previous = previous.parse::<u64>().map_err(|_| invalid())?;
                    let target = fields
                        .next()
                        .and_then(|v| v.parse::<u64>().ok())
                        .ok_or_else(invalid)?;
                    let saved_boot = fields.next().ok_or_else(invalid)?;
                    if saved_boot == boot && (previous == current.0 || target == current.0) {
                        applied = Some((current.0, current.0));
                    }
                }
                pl1 = if applied.is_some() {
                    old_pl1
                } else {
                    old_pl1.max(current.0)
                };
                pl2 = old_pl2.max(current.1);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let mmio = number(&root.join(RAPL_MMIO).join("constraint_0_power_limit_uw")).unwrap_or(pl1);
        let firmware = Self {
            path,
            pl1,
            pl2,
            ceiling: pl1.max(mmio).min(115_000_000),
            boot,
        };
        firmware.save(applied)?;
        Ok(firmware)
    }

    fn save(&self, applied: Option<(u64, u64)>) -> io::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut text = format!("{} {}\n", self.pl1, self.pl2);
        if let Some((previous, target)) = applied {
            text.push_str(&format!("{previous} {target} {}\n", self.boot));
        }
        let tmp = self.path.with_extension("rapl-firmware.tmp");
        let mut file = fs::File::create(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(tmp, &self.path)?;
        if let Some(parent) = self.path.parent() {
            fs::File::open(if parent.as_os_str().is_empty() {
                Path::new(".")
            } else {
                parent
            })?
            .sync_all()?;
        }
        Ok(())
    }
}

impl Features {
    pub fn new(root: &Path, state: &Path) -> Self {
        let path = |i| {
            root.join(RAPL)
                .join(format!("constraint_{i}_power_limit_uw"))
        };
        let firmware = number(&path(0))
            .zip(number(&path(1)))
            .filter(|&(pl1, pl2)| pl1 > 0 && pl2 > 0 && writable(&path(0)) && writable(&path(1)))
            .and_then(|current| match FirmwarePower::load(root, state, current) {
                Ok(firmware) => Some(firmware),
                Err(e) => {
                    eprintln!("openg15d: cannot preserve RAPL firmware reference: {e}");
                    None
                }
            });
        Self {
            root: root.into(),
            firmware,
        }
    }
    fn path(&self, dir: &str, name: &str) -> PathBuf {
        self.root.join(dir).join(name)
    }
    fn attr(&self, name: &str, file: &str) -> PathBuf {
        self.root
            .join(BIOS)
            .join("attributes")
            .join(name)
            .join(file)
    }
    fn options(&self, name: &str) -> Vec<String> {
        read(&self.attr(name, "possible_values"))
            .unwrap_or_default()
            .split(';')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
            .collect()
    }
    fn attr_supported(&self, name: &str) -> bool {
        writable(&self.attr(name, "current_value")) && !self.options(name).is_empty()
    }
    pub fn caps(&self) -> String {
        let charge = [
            "charge_control_start_threshold",
            "charge_control_end_threshold",
            "charge_types",
        ]
        .iter()
        .all(|n| writable(&self.path(BAT, n)))
            && read(&self.path(BAT, "charge_types"))
                .is_some_and(|s| s.contains("Custom") || s.contains("Standard"));
        let timeout_options = |name| {
            let options = self.options(name);
            TIMEOUTS
                .iter()
                .copied()
                .filter(|v| options.iter().any(|o| o == v))
                .collect::<Vec<_>>()
                .join(",")
        };
        format!(
            "ok caps health={} charge={} power={} kbd={} timeout={} fnlock={} gmode=1 acopts={} battopts={}",
            u8::from(self.path(BAT, "capacity").exists()),
            u8::from(charge),
            u8::from(self.firmware.is_some()),
            u8::from(
                writable(&self.path(LED, "brightness"))
                    && number(&self.path(LED, "max_brightness")) == Some(2)
            ),
            u8::from(
                self.attr_supported("KbdBacklightTimeoutAc")
                    && self.attr_supported("KbdBacklightTimeoutBatt")
                    && !timeout_options("KbdBacklightTimeoutAc").is_empty()
                    && !timeout_options("KbdBacklightTimeoutBatt").is_empty()
            ),
            u8::from(self.attr_supported("FnLock")),
            timeout_options("KbdBacklightTimeoutAc"),
            timeout_options("KbdBacklightTimeoutBatt")
        )
    }
    pub fn info(&self) -> String {
        let n = |d, k| number(&self.path(d, k)).map_or("-".to_owned(), |v| v.to_string());
        let health = number(&self.path(BAT, "charge_full"))
            .zip(number(&self.path(BAT, "charge_full_design")))
            .filter(|(_, d)| *d > 0)
            .map_or("-".into(), |(f, d)| {
                format!("{:.0}", f as f64 / d as f64 * 100.0)
            });
        let status = read(&self.path(BAT, "status"))
            .unwrap_or_default()
            .replace(' ', "_");
        let standard = read(&self.path(BAT, "charge_types"))
            .is_some_and(|s| s.contains("[Standard]") || s == "Standard");
        let attr = |name| read(&self.attr(name, "current_value")).unwrap_or_else(|| "-".into());

        let ac = fs::read_dir(self.root.join("sys/class/power_supply"))
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| {
                read(&e.path().join("type")).as_deref() == Some("Mains")
                    && number(&e.path().join("online")) == Some(1)
            });
        format!(
            "ok info health={health} cycles={} capacity={} status={status} ac={} start={} stop={} standard={} pl1={} pl2={} level={} timeoutac={} timeoutbatt={} fnlock={} pending={}",
            n(BAT, "cycle_count"),
            n(BAT, "capacity"),
            u8::from(ac),
            n(BAT, "charge_control_start_threshold"),
            n(BAT, "charge_control_end_threshold"),
            u8::from(standard),
            n(RAPL, "constraint_0_power_limit_uw"),
            n(RAPL, "constraint_1_power_limit_uw"),
            n(LED, "brightness"),
            attr("KbdBacklightTimeoutAc"),
            attr("KbdBacklightTimeoutBatt"),
            attr("FnLock"),
            number(&self.path(BIOS, "attributes/pending_reboot"))
                .or_else(|| number(&self.path(BIOS, "pending_reboot")))
                .map_or("-".into(), |v| v.to_string())
        )
    }
    pub fn apply(&self, command: &Command) -> io::Result<()> {
        let invalid =
            || io::Error::new(io::ErrorKind::InvalidInput, "unsupported feature or value");
        let caps = self.caps();
        let fields = crate::features::fields(&caps);
        let supported = |key| fields.get(key) == Some(&"1");
        let mut writes = Vec::new();
        match command {
            Command::Charge(start, stop)
                if supported("charge")
                    && (50..=95).contains(start)
                    && (55..=100).contains(stop)
                    && *stop >= *start + 5 =>
            {
                let start_path = self.path(BAT, "charge_control_start_threshold");
                let stop_path = self.path(BAT, "charge_control_end_threshold");
                writes.push((self.path(BAT, "charge_types"), "Custom".into()));
                let a = (start_path.clone(), start.to_string());
                let b = (stop_path, stop.to_string());
                if number(&start_path).unwrap_or(100).saturating_add(5) > u64::from(*stop) {
                    writes.extend([a, b]);
                } else {
                    writes.extend([b, a]);
                }
            }
            Command::Standard if supported("charge") => {
                writes.push((self.path(BAT, "charge_types"), "Standard".into()))
            }
            Command::Power(preset @ 0..=2) if supported("power") => {
                let firmware = self.firmware.as_ref().unwrap();
                let pl1 = match preset {
                    0 => 55_000_000.min(firmware.pl1),
                    1 => firmware.pl1,
                    _ => firmware.ceiling,
                };
                let path = self.path(RAPL, "constraint_0_power_limit_uw");
                if number(&path) == Some(pl1) {
                    return Ok(());
                }
                let previous = number(&path).ok_or_else(invalid)?;
                // Record both values before the write, so an interrupted transition can be recognized.
                firmware.save(Some((previous, pl1)))?;
                return transaction(&[(path, pl1.to_string())]);
            }
            Command::Keyboard(level @ 0..=2) if supported("kbd") => {
                writes.push((self.path(LED, "brightness"), level.to_string()))
            }
            Command::Timeout(ac, batt) if supported("timeout") => {
                for (name, value) in [
                    ("KbdBacklightTimeoutAc", ac),
                    ("KbdBacklightTimeoutBatt", batt),
                ] {
                    if !self.options(name).contains(value) || !TIMEOUTS.contains(&value.as_str()) {
                        return Err(invalid());
                    }
                    writes.push((self.attr(name, "current_value"), value.clone()));
                }
            }
            Command::FnLock(on) if supported("fnlock") => {
                let value = if *on { "Enabled" } else { "Disabled" };
                if !self.options("FnLock").iter().any(|v| v == value) {
                    return Err(invalid());
                }
                writes.push((self.attr("FnLock", "current_value"), value.into()));
            }
            _ => return Err(invalid()),
        }
        transaction(&writes)
    }
}
impl Drop for Features {
    fn drop(&mut self) {
        if let Some(firmware) = &self.firmware {
            let mut restored = true;
            for (i, value) in [(0, firmware.pl1), (1, firmware.pl2)] {
                let path = self.path(RAPL, &format!("constraint_{i}_power_limit_uw"));
                if number(&path) != Some(value)
                    && let Err(e) = fs::write(path, value.to_string())
                {
                    restored = false;
                    eprintln!("openg15d: restore RAPL: {e}");
                }
            }
            if restored && let Err(e) = firmware.save(None) {
                eprintln!("openg15d: save RAPL firmware reference: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fake_sysfs_features_and_restoration() {
        let root = std::env::temp_dir().join(format!("openg15-features-{}", std::process::id()));
        let write = |dir: &str, name: &str, value: &str| {
            let path = root.join(dir).join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, value).unwrap();
        };
        for (dir, name, value) in [
            (BAT, "charge_control_start_threshold", "75"),
            (BAT, "charge_control_end_threshold", "80"),
            (
                BAT,
                "charge_types",
                "Trickle Fast Standard Adaptive [Custom]",
            ),
            (BAT, "charge_full", "47000"),
            (BAT, "charge_full_design", "50000"),
            (BAT, "capacity", "78"),
            (BAT, "status", "Not charging"),
            (BAT, "cycle_count", "126"),
            ("sys/class/power_supply/AC", "type", "Mains"),
            ("sys/class/power_supply/AC", "online", "1"),
            (RAPL, "constraint_0_power_limit_uw", "85000000"),
            (RAPL, "constraint_1_power_limit_uw", "191000000"),
            (RAPL, "constraint_0_max_power_uw", "55000000"),
            (RAPL_MMIO, "constraint_0_power_limit_uw", "115000000"),
            (RAPL_MMIO, "constraint_1_power_limit_uw", "191000000"),
            (LED, "brightness", "1"),
            (LED, "max_brightness", "2"),
            (BIOS, "pending_reboot", "0"),
        ] {
            write(dir, name, value);
        }
        for (name, value, choices) in [
            ("KbdBacklightTimeoutAc", "30s", "5s;30s;Never"),
            ("KbdBacklightTimeoutBatt", "5s", "5s;30s;Never"),
            ("FnLock", "Disabled", "Enabled;Disabled"),
        ] {
            let dir = format!("{BIOS}/attributes/{name}");
            write(&dir, "current_value", value);
            write(&dir, "possible_values", choices);
        }
        let get = |dir: &str, name: &str| read(&root.join(dir).join(name)).unwrap();
        {
            let features = Features::new(&root, &root.join("settings"));
            assert!(
                features
                    .caps()
                    .contains("health=1 charge=1 power=1 kbd=1 timeout=1 fnlock=1")
            );
            assert!(
                features
                    .info()
                    .contains("health=94 cycles=126 capacity=78 status=Not_charging ac=1")
            );
            features.apply(&Command::Charge(50, 60)).unwrap();
            assert_eq!(get(BAT, "charge_control_start_threshold"), "50");
            assert_eq!(get(BAT, "charge_control_end_threshold"), "60");
            assert_eq!(get(BAT, "charge_types"), "Custom");
            features.apply(&Command::Charge(95, 100)).unwrap();
            assert_eq!(get(BAT, "charge_control_start_threshold"), "95");
            features.apply(&Command::Standard).unwrap();
            assert_eq!(get(BAT, "charge_types"), "Standard");
            features.apply(&Command::Power(0)).unwrap();
            assert_eq!(get(RAPL, "constraint_0_power_limit_uw"), "55000000");
            features.apply(&Command::Power(1)).unwrap();
            assert_eq!(get(RAPL, "constraint_0_power_limit_uw"), "85000000");
            features.apply(&Command::Power(2)).unwrap();
            assert_eq!(get(RAPL, "constraint_0_power_limit_uw"), "115000000");
            assert_eq!(get(RAPL, "constraint_1_power_limit_uw"), "191000000");
            features.apply(&Command::Keyboard(2)).unwrap();
            assert_eq!(get(LED, "brightness"), "2");
            features
                .apply(&Command::Timeout("Never".into(), "30s".into()))
                .unwrap();
            assert_eq!(
                get(
                    &format!("{BIOS}/attributes/KbdBacklightTimeoutAc"),
                    "current_value"
                ),
                "Never"
            );
            assert_eq!(
                get(
                    &format!("{BIOS}/attributes/KbdBacklightTimeoutBatt"),
                    "current_value"
                ),
                "30s"
            );
            assert!(
                features
                    .apply(&Command::Timeout("10s".into(), "5s".into()))
                    .is_err()
            );
            features.apply(&Command::FnLock(true)).unwrap();
            assert_eq!(
                get(&format!("{BIOS}/attributes/FnLock"), "current_value"),
                "Enabled"
            );
            write(BIOS, "pending_reboot", "1");
            assert!(features.info().contains("pending=1"));
            features.apply(&Command::FnLock(false)).unwrap();
            assert!(features.info().len() + 40 < 256);
            write(RAPL, "constraint_1_power_limit_uw", "180000000");
            assert_eq!(
                get(&format!("{BIOS}/attributes/FnLock"), "current_value"),
                "Disabled"
            );
        }
        assert_eq!(get(RAPL, "constraint_0_power_limit_uw"), "85000000");
        assert_eq!(get(RAPL, "constraint_1_power_limit_uw"), "191000000");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn firmware_reference_survives_restarts() {
        let root =
            std::env::temp_dir().join(format!("openg15-rapl-restart-{}", std::process::id()));
        let rapl = root.join(RAPL);
        let mmio = root.join(RAPL_MMIO);
        fs::create_dir_all(&rapl).unwrap();
        fs::create_dir_all(&mmio).unwrap();
        let pl1 = rapl.join("constraint_0_power_limit_uw");
        let pl2 = rapl.join("constraint_1_power_limit_uw");
        let mmio_pl1 = mmio.join("constraint_0_power_limit_uw");
        fs::write(&pl1, "85000000").unwrap();
        fs::write(&pl2, "191000000").unwrap();
        fs::write(rapl.join("constraint_0_max_power_uw"), "55000000").unwrap();
        fs::write(&mmio_pl1, "115000000").unwrap();
        fs::write(mmio.join("constraint_1_power_limit_uw"), "191000000").unwrap();
        let state = root.join("settings");
        let reference = state.with_extension("rapl-firmware");
        for (preset, expected) in [(0, 55_000_000), (1, 85_000_000), (2, 115_000_000)] {
            let features = Features::new(&root, &state);
            let before = fs::metadata(&pl1).unwrap().modified().unwrap();
            features.apply(&Command::Power(preset)).unwrap();
            assert_eq!(number(&pl1), Some(expected));
            if preset == 1 {
                assert_eq!(fs::metadata(&pl1).unwrap().modified().unwrap(), before);
            }
            // Simulate process termination without running the Drop restoration.
            std::mem::forget(features);
            let restarted = Features::new(&root, &state);
            assert_eq!(restarted.firmware.as_ref().unwrap().pl1, 85_000_000);
            restarted.apply(&Command::Power(preset)).unwrap();
            assert_eq!(number(&pl1), Some(expected));
            drop(restarted);
            assert_eq!(number(&pl1), Some(85_000_000));
            assert_eq!(number(&pl2), Some(191_000_000));
            assert_eq!(
                fs::read_to_string(&reference).unwrap(),
                "85000000 191000000\n"
            );
        }
        // Termination between recording a new preset and writing it keeps the original reference.
        let features = Features::new(&root, &state);
        features.apply(&Command::Power(2)).unwrap();
        features
            .firmware
            .as_ref()
            .unwrap()
            .save(Some((115_000_000, 55_000_000)))
            .unwrap();
        std::mem::forget(features);
        let restarted = Features::new(&root, &state);
        assert_eq!(restarted.firmware.as_ref().unwrap().pl1, 85_000_000);
        drop(restarted);
        assert_eq!(number(&pl1), Some(85_000_000));
        // A genuine higher value observed at startup becomes the new reference.
        fs::write(&pl1, "95000000").unwrap();
        fs::write(&pl2, "200000000").unwrap();
        fs::write(&mmio_pl1, "130000000").unwrap();
        let features = Features::new(&root, &state);
        features.apply(&Command::Power(1)).unwrap();
        assert_eq!(number(&pl1), Some(95_000_000));
        features.apply(&Command::Power(2)).unwrap();
        assert_eq!(number(&pl1), Some(115_000_000));
        drop(features);
        assert_eq!(number(&pl1), Some(95_000_000));
        fs::remove_file(mmio_pl1).unwrap();
        let features = Features::new(&root, &state);
        features.apply(&Command::Power(2)).unwrap();
        assert_eq!(number(&pl1), Some(95_000_000));
        drop(features);
        fs::remove_file(&reference).unwrap();
        fs::write(&pl1, "45000000").unwrap();
        let features = Features::new(&root, &state);
        features.apply(&Command::Power(0)).unwrap();
        assert_eq!(number(&pl1), Some(45_000_000));
        drop(features);
        fs::write(&reference, "corrupt").unwrap();
        let unavailable = Features::new(&root, &state);
        assert!(unavailable.caps().contains("power=0"));
        assert!(unavailable.apply(&Command::Power(2)).is_err());
        assert_eq!(number(&pl1), Some(45_000_000));
        drop(unavailable);
        fs::remove_dir_all(root).unwrap();
    }
}
