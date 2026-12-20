use crate::features::{Command, TIMEOUTS};
use std::{
    cell::{Cell, RefCell},
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const BAT: &str = "sys/class/power_supply/BAT0";
const RAPL: &str = "sys/class/powercap/intel-rapl:0";
const RAPL_MMIO: &str = "sys/class/powercap/intel-rapl-mmio:0";
const LED: &str = "sys/class/leds/dell::kbd_backlight";
const BIOS: &str = "sys/class/firmware-attributes/dell-wmi-sysman";
const POWER_PROBE_DELAY: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, PartialEq, Eq)]
enum FirmwareManagement {
    Unmanaged,
    Detected,
    Persisted,
}

#[derive(Clone, Copy)]
struct PowerProbe {
    target: u64,
    deadline: Instant,
}

pub struct Features {
    root: PathBuf,
    state: PathBuf,
    firmware: RefCell<Option<FirmwarePower>>,
    firmware_management: Cell<FirmwareManagement>,
    power_probe: Cell<Option<PowerProbe>>,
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
    preset: u8,
    boot: String,
}

impl FirmwarePower {
    fn capture(root: &Path, state: &Path, current: (u64, u64)) -> io::Result<Self> {
        let path = state.with_extension("rapl-firmware");
        let boot = read(&root.join("proc/sys/kernel/random/boot_id")).unwrap_or_else(|| "-".into());
        let mut pl1 = current.0;
        let mut pl2 = current.1;
        let mut preset = 1;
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
                        pl1 = old_pl1;
                        pl2 = old_pl2;
                        preset = 0;
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Ok(Self {
            path,
            pl1: pl1.min(pl2),
            pl2,
            preset,
            boot,
        })
    }

    fn follow(&mut self, (pl1, pl2): (u64, u64)) -> io::Result<()> {
        if self.preset == 1 && (self.pl1, self.pl2) != (pl1.min(pl2), pl2) {
            let old = (self.pl1, self.pl2);
            (self.pl1, self.pl2) = (pl1.min(pl2), pl2);
            if let Err(e) = self.save(None) {
                (self.pl1, self.pl2) = old;
                return Err(e);
            }
        }
        Ok(())
    }

    fn save(&self, applied: Option<(u64, u64)>) -> io::Result<()> {
        let mut text = format!("{} {}\n", self.pl1, self.pl2);
        if let Some((previous, target)) = applied {
            text.push_str(&format!("{previous} {target} {}\n", self.boot));
        }
        save_power_file(&self.path, &text)
    }
}

fn save_power_file(path: &Path, text: &str) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".tmp");
    crate::storage::replace(path, Path::new(&tmp), text, true)
}

impl Features {
    pub fn new(root: &Path, state: &Path) -> Self {
        let features = Self {
            root: root.into(),
            state: state.into(),
            firmware: RefCell::new(None),
            firmware_management: Cell::new(
                if read(&state.with_file_name("power-managed")).as_deref() == Some("firmware") {
                    FirmwareManagement::Persisted
                } else {
                    FirmwareManagement::Unmanaged
                },
            ),
            power_probe: Cell::new(None),
        };
        // Only recover an interrupted write here. A fresh reference is taken lazily.
        if features.power_why().is_none()
            && read(&state.with_extension("rapl-firmware"))
                .is_some_and(|text| text.split_whitespace().count() == 5)
            && let Some(current) = features.power_limits()
            && let Ok(firmware) = FirmwarePower::capture(root, state, current)
            && firmware.preset != 1
        {
            features.firmware.replace(Some(firmware));
        }
        features
    }

    fn power_limits(&self) -> Option<(u64, u64)> {
        let pl1 = number(&self.path(RAPL, "constraint_0_power_limit_uw"))?;
        let pl2 = number(&self.path(RAPL, "constraint_1_power_limit_uw"))?;
        (pl1 > 0 && pl2 > 0).then_some((pl1, pl2))
    }

    fn thermald(&self) -> bool {
        let deadline = Instant::now() + crate::rules::PROCESS_SCAN_TIME;
        let running = fs::read_dir(self.root.join("proc"))
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .take(crate::rules::PROCESS_SCAN_LIMIT)
            .take_while(|_| Instant::now() < deadline)
            .filter(|entry| {
                entry
                    .file_name()
                    .as_encoded_bytes()
                    .iter()
                    .all(u8::is_ascii_digit)
            })
            .any(|entry| {
                let path = entry.path();
                read(&path.join("comm")).as_deref() == Some("thermald")
                    && read(&path.join("status")).is_some_and(|status| {
                        status.lines().find_map(|line| {
                            let mut uids = line.strip_prefix("Uid:")?.split_whitespace();
                            Some(uids.next() == Some("0") && uids.next() == Some("0"))
                        }) == Some(true)
                    })
            });
        // A fake root must never query the host's systemd instance.
        running
            || crate::linux::systemctl(&self.root, 2)
                .args(["is-active", "--quiet", "thermald.service"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
    }

    fn power_available(&self) -> bool {
        let Some(current) = self.power_limits() else {
            return false;
        };
        writable(&self.path(RAPL, "constraint_0_power_limit_uw"))
            && writable(&self.path(RAPL, "constraint_1_power_limit_uw"))
            && (self.firmware.borrow().is_some()
                || FirmwarePower::capture(&self.root, &self.state, current).is_ok())
    }

    fn power_why(&self) -> Option<&'static str> {
        if self.firmware_management.get() != FirmwareManagement::Unmanaged {
            Some("firmware")
        } else if self.thermald() {
            // A known manager can change PL1, so this probe cannot identify firmware.
            self.power_probe.set(None);
            Some("thermald")
        } else {
            None
        }
    }

    fn persist_firmware_management(&self) -> io::Result<()> {
        save_power_file(&self.state.with_file_name("power-managed"), "firmware\n")?;
        self.firmware_management.set(FirmwareManagement::Persisted);
        Ok(())
    }

    pub fn follow_power_reference(&self) -> io::Result<()> {
        self.follow_power_reference_at(Instant::now())
    }

    fn follow_power_reference_at(&self, now: Instant) -> io::Result<()> {
        match self.firmware_management.get() {
            FirmwareManagement::Detected => return self.persist_firmware_management(),
            FirmwareManagement::Persisted => return Ok(()),
            FirmwareManagement::Unmanaged => {}
        }
        if self.firmware.borrow().is_none() {
            return Ok(());
        }
        if self.power_why().is_some() {
            return Ok(());
        }
        if let Some(probe) = self.power_probe.get() {
            if now < probe.deadline {
                return Ok(());
            }
            let Some(pl1) =
                number(&self.path(RAPL, "constraint_0_power_limit_uw")).filter(|v| *v > 0)
            else {
                return Ok(());
            };
            self.power_probe.set(None);
            if pl1 != probe.target {
                eprintln!(
                    "openg15d: PL1 reverted from {} to {pl1}; disabling CPU power presets",
                    probe.target
                );
                self.firmware_management.set(FirmwareManagement::Detected);
                self.firmware.replace(None);
                return self.persist_firmware_management();
            }
        }
        if let Some(firmware) = self.firmware.borrow_mut().as_mut()
            && let Some(current) = self.power_limits()
        {
            firmware.follow(current)?;
        }
        Ok(())
    }

    fn apply_power(&self, preset: u8) -> io::Result<()> {
        self.follow_power_reference()?;
        if self.power_why().is_some() {
            return Err(io::Error::other("CPU power is managed"));
        }
        let current = self
            .power_limits()
            .ok_or_else(|| io::Error::other("RAPL limits unavailable"))?;
        let mut reference = self.firmware.borrow_mut();
        let had_reference = reference.is_some();
        if !had_reference {
            *reference = Some(FirmwarePower::capture(&self.root, &self.state, current)?);
        }
        let firmware = reference.as_mut().unwrap();
        let was_balanced = firmware.preset == 1;
        if preset == 1 && was_balanced {
            // Balanced does not take ownership of limits set by firmware or another service.
            if !had_reference {
                *reference = None;
            }
            return Ok(());
        }
        let mmio =
            number(&self.path(RAPL_MMIO, "constraint_0_power_limit_uw")).unwrap_or(firmware.pl1);
        let pl2 = if preset == 1 { firmware.pl2 } else { current.1 };
        let pl1 = match preset {
            0 => 55_000_000.min(firmware.pl1),
            1 => firmware.pl1,
            _ => firmware.pl1.max(mmio).min(115_000_000),
        }
        .min(pl2)
        .min(firmware.pl2);
        let mut writes = Vec::new();
        for (i, old, target) in [(0, current.0, pl1), (1, current.1, pl2)] {
            if old != target {
                writes.push((
                    self.path(RAPL, &format!("constraint_{i}_power_limit_uw")),
                    target.to_string(),
                ));
            }
        }
        if pl1 > current.1 {
            writes.reverse();
        }
        if !writes.is_empty() {
            // Record both values before the write to recover interrupted transitions.
            firmware.save(Some((current.0, pl1)))?;
            transaction(&writes)?;
            self.power_probe.set(Some(PowerProbe {
                target: pl1,
                deadline: Instant::now() + POWER_PROBE_DELAY,
            }));
        }
        firmware.preset = preset;
        if !had_reference && was_balanced && writes.is_empty() {
            *reference = None;
        } else if preset == 1
            && let Err(e) = firmware.save(None)
        {
            // The pre-write journal still describes a recoverable transition.
            eprintln!("openg15d: clear RAPL transition: {e}");
        }
        Ok(())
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
        let power_why = self.power_why();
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
            "ok caps health={} charge={} power={} kbd={} timeout={} fnlock={} gmode=1 acopts={} battopts={}{}",
            u8::from(self.path(BAT, "capacity").exists()),
            u8::from(charge),
            u8::from(power_why.is_none() && self.power_available()),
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
            timeout_options("KbdBacklightTimeoutBatt"),
            match power_why {
                Some("firmware") => " powerwhy=firmware",
                Some("thermald") => " powerwhy=thermald",
                _ => "",
            }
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

        let ac = crate::linux::on_ac(&self.root).unwrap_or(false);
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
                return self.apply_power(*preset);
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
        let result = self.follow_power_reference().and_then(|()| {
            if self
                .firmware
                .borrow()
                .as_ref()
                .is_some_and(|f| f.preset != 1)
                && self.power_why().is_none()
            {
                self.apply_power(1)?;
            }
            Ok(())
        });
        if let Err(e) = result {
            eprintln!("openg15d: restore RAPL: {e}");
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
    fn unprivileged_thermald_name_does_not_disable_power() {
        let root = std::env::temp_dir().join(format!("openg15-spoof-{}", std::process::id()));
        let proc = root.join("proc/123");
        fs::create_dir_all(&proc).unwrap();
        fs::write(proc.join("comm"), "thermald\n").unwrap();
        fs::write(proc.join("status"), "Uid:\t1000\t1000\t1000\t1000\n").unwrap();
        let features = Features::new(&root, &root.join("settings"));
        assert!(!features.thermald());
        fs::write(proc.join("status"), "Uid:\t1000\t0\t0\t0\n").unwrap();
        assert!(!features.thermald());
        fs::write(proc.join("status"), "Uid:\t0\t0\t0\t0\n").unwrap();
        assert!(features.thermald());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn boot_transients_balanced_changes_and_thermald() {
        let root = std::env::temp_dir().join(format!("openg15-transient-{}", std::process::id()));
        let write = |path: &str, value: &str| {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, value).unwrap();
        };
        let pl1 = format!("{RAPL}/constraint_0_power_limit_uw");
        let pl2 = format!("{RAPL}/constraint_1_power_limit_uw");
        let mmio = format!("{RAPL_MMIO}/constraint_0_power_limit_uw");
        let state = root.join("settings");
        let reference = state.with_extension("rapl-firmware");
        write(&pl1, "200000000");
        write(&pl2, "191000000");
        write(&mmio, "55000000");
        let features = Features::new(&root, &state);
        assert!(!reference.exists());
        features.apply(&Command::Power(1)).unwrap();
        assert!(!reference.exists());
        assert_eq!(number(&root.join(&pl1)), Some(200_000_000));
        write(&pl1, "85000000");
        write(&mmio, "115000000");
        write("settings.rapl-firmware", "191000000 191000000");
        features.apply(&Command::Power(0)).unwrap();
        assert_eq!(number(&root.join(&pl1)), Some(55_000_000));
        features.apply(&Command::Power(1)).unwrap();
        assert_eq!(number(&root.join(&pl1)), Some(85_000_000));
        features
            .follow_power_reference_at(features.power_probe.get().unwrap().deadline)
            .unwrap();
        write(&pl1, "75000000");
        features.follow_power_reference().unwrap();
        assert_eq!(read(&reference).unwrap(), "75000000 191000000");
        features.apply(&Command::Power(2)).unwrap();
        assert_eq!(number(&root.join(&pl1)), Some(115_000_000));
        features.apply(&Command::Power(1)).unwrap();
        assert_eq!(number(&root.join(&pl1)), Some(75_000_000));
        features
            .follow_power_reference_at(features.power_probe.get().unwrap().deadline)
            .unwrap();
        write(&pl1, "200000000");
        features.follow_power_reference().unwrap();
        assert_eq!(read(&reference).unwrap(), "191000000 191000000");
        write(&pl1, "85000000");
        use std::os::unix::fs::PermissionsExt;
        write("proc/123/status", "Uid:\t0\t0\t0\t0\n");
        for (path, value) in [
            (
                "usr/bin/systemctl",
                "#!/bin/sh\ntest \"$*\" = 'is-active --quiet thermald.service'\n",
            ),
            ("proc/123/comm", "thermald\n"),
        ] {
            write(path, value);
            if path == "usr/bin/systemctl" {
                fs::set_permissions(root.join(path), fs::Permissions::from_mode(0o755)).unwrap();
            }
            let caps = features.caps();
            assert!(caps.contains("power=0"));
            assert!(caps.contains("powerwhy=thermald"));
            assert!(caps.contains("gmode=1"));
            assert!(features.apply(&Command::Power(0)).is_err());
            features.follow_power_reference().unwrap();
            assert_eq!(read(&reference).unwrap(), "191000000 191000000");
            assert_eq!(number(&root.join(&pl1)), Some(85_000_000));
            let managed = Features::new(&root, &state);
            assert!(managed.apply(&Command::Power(2)).is_err());
            managed.follow_power_reference().unwrap();
            drop(managed);
            assert_eq!(read(&reference).unwrap(), "191000000 191000000");
            fs::remove_file(root.join(path)).unwrap();
        }
        features.apply(&Command::Power(0)).unwrap();
        write("proc/123/comm", "thermald");
        write(&pl1, "85000000");
        let before = fs::read(&reference).unwrap();
        features
            .follow_power_reference_at(features.power_probe.get().unwrap().deadline)
            .unwrap();
        assert!(features.caps().contains("powerwhy=thermald"));
        assert!(!state.with_file_name("power-managed").exists());
        assert_eq!(fs::read(&reference).unwrap(), before);
        drop(features);
        assert_eq!(number(&root.join(&pl1)), Some(85_000_000));
        assert_eq!(fs::read(&reference).unwrap(), before);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn firmware_reverts_power_presets() {
        let root = std::env::temp_dir().join(format!("openg15-power-probe-{}", std::process::id()));
        let rapl = root.join(RAPL);
        let mmio = root.join(RAPL_MMIO);
        fs::create_dir_all(&rapl).unwrap();
        fs::create_dir_all(&mmio).unwrap();
        let pl1 = rapl.join("constraint_0_power_limit_uw");
        let pl2 = rapl.join("constraint_1_power_limit_uw");
        fs::write(&pl2, "191000000").unwrap();
        fs::write(mmio.join("constraint_0_power_limit_uw"), "115000000").unwrap();
        let state = root.join("settings");
        let marker = state.with_file_name("power-managed");
        let reference = state.with_extension("rapl-firmware");
        for (preset, target, reverted) in [
            (0, 55_000_000, 85_000_000),
            (2, 115_000_000, 85_000_000),
            (1, 85_000_000, 95_000_000),
        ] {
            fs::write(&pl1, "85000000").unwrap();
            let features = Features::new(&root, &state);
            assert!(features.caps().contains("power=1"));
            if preset == 1 {
                features.apply(&Command::Power(0)).unwrap();
                let probe = features.power_probe.get().unwrap();
                features.follow_power_reference_at(probe.deadline).unwrap();
                assert!(features.power_probe.get().is_none());
            }
            features.apply(&Command::Power(preset)).unwrap();
            assert_eq!(number(&pl1), Some(target));
            let probe = features.power_probe.get().unwrap();
            let before = fs::read(&reference).unwrap();
            let modified = fs::metadata(&reference).unwrap().modified().unwrap();
            fs::write(&pl1, reverted.to_string()).unwrap();
            features
                .follow_power_reference_at(probe.deadline - Duration::from_secs(2))
                .unwrap();
            assert!(features.caps().contains("power=1"));
            assert!(!marker.exists());
            assert_eq!(fs::read(&reference).unwrap(), before);
            if preset == 0 {
                // A failed marker write must still disable presets and be retried.
                let tmp = marker.with_extension("tmp");
                fs::create_dir(&tmp).unwrap();
                assert!(features.follow_power_reference_at(probe.deadline).is_err());
                assert!(features.caps().contains("powerwhy=firmware"));
                assert!(features.apply(&Command::Power(2)).is_err());
                fs::remove_dir(tmp).unwrap();
            }
            features.follow_power_reference_at(probe.deadline).unwrap();
            assert_eq!(read(&marker).as_deref(), Some("firmware"));
            let caps = features.caps();
            assert!(caps.contains("power=0"));
            assert!(caps.contains("powerwhy=firmware"));
            assert!(caps.contains("gmode=1"));
            for preset in 0..=2 {
                assert!(features.apply(&Command::Power(preset)).is_err());
            }
            // A different external limit must survive both shutdown and restart.
            fs::write(&pl1, "100000000").unwrap();
            features.follow_power_reference().unwrap();
            drop(features);
            let restarted = Features::new(&root, &state);
            assert!(restarted.caps().contains("powerwhy=firmware"));
            assert!(restarted.apply(&Command::Power(preset)).is_err());
            restarted.follow_power_reference().unwrap();
            drop(restarted);
            assert_eq!(number(&pl1), Some(100_000_000));
            assert_eq!(number(&pl2), Some(191_000_000));
            assert_eq!(fs::read(&reference).unwrap(), before);
            assert_eq!(
                fs::metadata(&reference).unwrap().modified().unwrap(),
                modified
            );
            fs::remove_file(&marker).unwrap();
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn thermald_preserves_reference_on_balanced_shutdown() {
        let root =
            std::env::temp_dir().join(format!("openg15-thermald-balanced-{}", std::process::id()));
        let rapl = root.join(RAPL);
        fs::create_dir_all(&rapl).unwrap();
        let pl1 = rapl.join("constraint_0_power_limit_uw");
        fs::write(&pl1, "85000000").unwrap();
        fs::write(rapl.join("constraint_1_power_limit_uw"), "191000000").unwrap();
        let state = root.join("settings");
        let reference = state.with_extension("rapl-firmware");
        let features = Features::new(&root, &state);
        features.apply(&Command::Power(0)).unwrap();
        features.apply(&Command::Power(1)).unwrap();
        features
            .follow_power_reference_at(features.power_probe.get().unwrap().deadline)
            .unwrap();
        let before = fs::read(&reference).unwrap();
        let modified = fs::metadata(&reference).unwrap().modified().unwrap();
        fs::create_dir_all(root.join("proc/123")).unwrap();
        fs::write(root.join("proc/123/comm"), "thermald").unwrap();
        fs::write(root.join("proc/123/status"), "Uid:\t0\t0\t0\t0\n").unwrap();
        fs::write(&pl1, "200000000").unwrap();
        features.follow_power_reference().unwrap();
        drop(features);
        let restarted = Features::new(&root, &state);
        assert!(restarted.caps().contains("powerwhy=thermald"));
        assert!(restarted.apply(&Command::Power(1)).is_err());
        assert!(restarted.apply(&Command::Power(2)).is_err());
        restarted.follow_power_reference().unwrap();
        drop(restarted);
        assert_eq!(fs::read(&reference).unwrap(), before);
        assert_eq!(
            fs::metadata(&reference).unwrap().modified().unwrap(),
            modified
        );
        assert_eq!(number(&pl1), Some(200_000_000));
        fs::remove_file(&reference).unwrap();
        let managed = Features::new(&root, &state);
        managed.follow_power_reference().unwrap();
        assert!(managed.apply(&Command::Power(0)).is_err());
        drop(managed);
        assert!(!reference.exists());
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
            .borrow()
            .as_ref()
            .unwrap()
            .save(Some((115_000_000, 55_000_000)))
            .unwrap();
        std::mem::forget(features);
        let restarted = Features::new(&root, &state);
        assert_eq!(
            restarted.firmware.borrow().as_ref().unwrap().pl1,
            85_000_000
        );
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
