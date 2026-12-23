use crate::features::{Command, TIMEOUTS};
use std::{
    cell::RefCell,
    fs, io,
    path::{Path, PathBuf},
};

const BAT: &str = "sys/class/power_supply/BAT0";
const RAPL: &str = "sys/class/powercap/intel-rapl:0";
const LED: &str = "sys/class/leds/dell::kbd_backlight";
const BIOS: &str = "sys/class/firmware-attributes/dell-wmi-sysman";

pub struct Features {
    root: PathBuf,
    frequency: RefCell<io::Result<crate::frequency_linux::Frequency>>,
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

impl Features {
    pub fn new(root: &Path, state: &Path) -> Self {
        let frequency = crate::frequency_linux::Frequency::new(root, state);
        if let Err(e) = &frequency {
            eprintln!("openg15d: CPU frequency recovery: {e}");
        }
        Self {
            root: root.into(),
            frequency: RefCell::new(frequency),
        }
    }

    fn with_frequency<T>(
        &self,
        action: impl FnOnce(&mut crate::frequency_linux::Frequency) -> io::Result<T>,
    ) -> io::Result<T> {
        action(
            self.frequency
                .borrow_mut()
                .as_mut()
                .map_err(|e| io::Error::other(e.to_string()))?,
        )
    }

    pub fn follow_power(&self) -> io::Result<()> {
        self.with_frequency(|frequency| frequency.follow())
    }

    pub fn restore_power(&self) -> io::Result<()> {
        self.with_frequency(|frequency| frequency.restore())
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
    /// Current keyboard light level, if this machine can also set it.
    pub fn keyboard(&self) -> Option<u8> {
        let supported = writable(&self.path(LED, "brightness"))
            && number(&self.path(LED, "max_brightness")) == Some(2);
        supported
            .then(|| number(&self.path(LED, "brightness")))
            .flatten()
            .and_then(|level| u8::try_from(level).ok())
            .filter(|level| *level <= 2)
    }

    /// Active charge limit, if this machine can also set it.
    pub fn charge(&self) -> Option<Command> {
        if crate::features::fields(&self.caps()).get("charge") != Some(&"1") {
            return None;
        }
        let threshold = |name| u8::try_from(number(&self.path(BAT, name))?).ok();
        if self.standard_charge() {
            return Some(Command::Standard);
        }
        let kind = read(&self.path(BAT, "charge_types"))?;
        if kind != "Custom" && !kind.contains("[Custom]") {
            return None;
        }
        let start = threshold("charge_control_start_threshold")?;
        let stop = threshold("charge_control_end_threshold")?;
        if stop == 100 {
            return None;
        }
        // Only lift a limit that the service can parse and restore after a restart.
        Command::parse(&format!("charge start={start} stop={stop}")).ok()
    }

    fn standard_charge(&self) -> bool {
        read(&self.path(BAT, "charge_types"))
            .is_some_and(|s| s.contains("[Standard]") || s == "Standard")
    }

    /// Whether this machine lets the service cap the CPU frequency.
    pub fn power(&self) -> bool {
        self.frequency
            .borrow()
            .as_ref()
            .is_ok_and(|f| f.available())
    }

    pub fn on_ac(&self) -> Option<bool> {
        crate::linux::on_ac(&self.root)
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
            u8::from(self.power()),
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
        let (watts, minutes) = self.battery_rate(&status);
        let standard = self.standard_charge();
        let attr = |name| read(&self.attr(name, "current_value")).unwrap_or_else(|| "-".into());

        let ac = crate::linux::on_ac(&self.root).unwrap_or(false);
        let frequency = self.frequency.borrow();
        let conflicts = frequency
            .as_ref()
            .map_or_else(|_| Vec::new(), |f| f.conflicts());
        let count = conflicts.len();
        let conflict_names = conflicts
            .iter()
            .take(64)
            .copied()
            .collect::<Vec<_>>()
            .join(",");
        let conflict_names = if count > 64 {
            format!("{conflict_names},...")
        } else {
            conflict_names
        };
        let conflict_details = if count == 0 {
            String::new()
        } else {
            format!(" freqconflictpolicies={conflict_names}")
        };
        format!(
            "ok info health={health} cycles={} capacity={} status={status} ac={} start={} stop={} standard={} pl1={} pl2={} level={} timeoutac={} timeoutbatt={} fnlock={} pending={} battwatts={} battmin={} freqconflict={count}{conflict_details}",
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
                .map_or("-".into(), |v| v.to_string()),
            watts.map_or("-".into(), |w| format!("{w:.1}")),
            minutes.map_or("-".into(), |m| m.to_string())
        )
    }

    /// Battery power in watts while charging or discharging, and the minutes left at the current
    /// discharge rate. Batteries report either charge (µAh, µA) or energy (µWh, µW).
    fn battery_rate(&self, status: &str) -> (Option<f64>, Option<u64>) {
        if !matches!(status, "Charging" | "Discharging") {
            return (None, None);
        }
        let amount = |name| {
            read(&self.path(BAT, name))?
                .parse::<i64>()
                .ok()
                .map(i64::unsigned_abs)
                .filter(|v| *v > 0)
        };
        let current = amount("current_now");
        let watts = amount("power_now")
            .map(|uw| uw as f64 / 1e6)
            .or_else(|| Some(current? as f64 * amount("voltage_now")? as f64 / 1e12))
            .filter(|w| *w >= 1.0);
        let minutes = [("energy_now", amount("power_now")), ("charge_now", current)]
            .into_iter()
            .find_map(|(stored, rate)| Some(amount(stored)? * 60 / rate?))
            .filter(|_| watts.is_some() && status == "Discharging");
        (watts, minutes)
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
                return self.with_frequency(|frequency| frequency.set(*preset));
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
        if let Err(e) = self.restore_power() {
            eprintln!("openg15d: restore CPU frequency: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn battery_draw_and_time_left() {
        let root = std::env::temp_dir().join(format!("openg15-draw-{}", std::process::id()));
        let bat = root.join(BAT);
        fs::create_dir_all(&bat).unwrap();
        let info = |files: &[(&str, &str)]| {
            for (name, value) in files {
                fs::write(bat.join(name), value).unwrap();
            }
            let info = Features::new(&root, &root.join("settings")).info();
            let fields = crate::features::fields(&info);
            [fields["battwatts"], fields["battmin"]].map(str::to_owned)
        };
        assert_eq!(info(&[("status", "Discharging")]), ["-", "-"]);
        // Charge-based batteries report µA and µAh.
        let charge = [
            ("current_now", "1500000"),
            ("voltage_now", "12000000"),
            ("charge_now", "3000000"),
        ];
        assert_eq!(info(&charge), ["18.0", "120"]);
        // Some drivers report the discharge current as a negative number.
        assert_eq!(info(&[("current_now", "-1500000")]), ["18.0", "120"]);
        assert_eq!(info(&[("status", "Charging")]), ["18.0", "-"]);
        assert_eq!(info(&[("status", "Not charging")]), ["-", "-"]);
        // Energy-based batteries report µW and µWh.
        let energy = [
            ("status", "Discharging"),
            ("power_now", "20000000"),
            ("energy_now", "50000000"),
        ];
        assert_eq!(info(&energy), ["20.0", "150"]);
        assert_eq!(info(&[("power_now", "0")]), ["18.0", "120"]);
        assert_eq!(info(&[("current_now", "0")]), ["-", "-"]);
        fs::remove_dir_all(root).unwrap();
    }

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
        let cpu = "sys/devices/system/cpu/cpu0/cpufreq";
        write(cpu, "scaling_max_freq", "4500000");
        write(cpu, "cpuinfo_max_freq", "5200000");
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
            assert_eq!(get(cpu, "scaling_max_freq"), "3000000");
            features.apply(&Command::Power(1)).unwrap();
            assert_eq!(get(cpu, "scaling_max_freq"), "4500000");
            features.apply(&Command::Power(2)).unwrap();
            assert_eq!(get(cpu, "scaling_max_freq"), "5200000");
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
            assert!(features.info().len() + 40 < crate::ipc::MAX_REPLY_BYTES);
            write(RAPL, "constraint_1_power_limit_uw", "180000000");
            assert_eq!(
                get(&format!("{BIOS}/attributes/FnLock"), "current_value"),
                "Disabled"
            );
        }
        assert_eq!(get(RAPL, "constraint_0_power_limit_uw"), "85000000");
        assert_eq!(get(RAPL, "constraint_1_power_limit_uw"), "180000000");
        assert_eq!(get(cpu, "scaling_max_freq"), "4500000");
        fs::remove_dir_all(root).unwrap();
    }
}
