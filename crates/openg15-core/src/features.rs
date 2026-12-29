//! Optional machine features and their bounded IPC vocabulary.
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Caps,
    Info,
    Charge(u8, u8),
    Standard,
    ChargeOnce(bool),
    Power(u8),
    PowerUnplug(bool),
    Keyboard(u8),
    KeyboardUnplug(bool),
    Timeout(String, String),
    FnLock(bool),
    GMode(bool),
    GModeUnplug(bool),
    DynamicBoost(bool),
}

pub const TIMEOUTS: [&str; 8] = ["5s", "10s", "15s", "30s", "1m", "5m", "15m", "Never"];
pub const PRESETS: [&str; 3] = ["silent", "balanced", "max"];

impl Command {
    pub fn parse(line: &str) -> Result<Self, String> {
        let words: Vec<_> = line.split_ascii_whitespace().collect();
        let invalid = || "invalid feature request".to_owned();
        let number = |word: &str, key: &str| -> Result<u8, String> {
            word.strip_prefix(key)
                .ok_or_else(invalid)?
                .parse()
                .map_err(|_| invalid())
        };
        let boolean = |value| match value {
            "on" => Ok(true),
            "off" => Ok(false),
            _ => Err(invalid()),
        };
        match words.as_slice() {
            ["caps"] => Ok(Self::Caps),
            ["info"] => Ok(Self::Info),
            ["charge", "mode=standard"] => Ok(Self::Standard),
            ["charge", start, stop] => {
                let (start, stop) = (number(start, "start=")?, number(stop, "stop=")?);
                if (50..=95).contains(&start) && (55..=100).contains(&stop) && stop >= start + 5 {
                    Ok(Self::Charge(start, stop))
                } else {
                    Err(invalid())
                }
            }
            ["charge-once", value] => Ok(Self::ChargeOnce(boolean(value)?)),
            ["power", preset] => PRESETS
                .iter()
                .position(|p| preset.strip_prefix("preset=") == Some(*p))
                .map(|i| Self::Power(i as u8))
                .ok_or_else(invalid),
            ["power-unplug", value] => Ok(Self::PowerUnplug(boolean(value)?)),
            ["kbd", level] => match number(level, "level=")? {
                n @ 0..=2 => Ok(Self::Keyboard(n)),
                _ => Err(invalid()),
            },
            ["kbd-unplug", value] => Ok(Self::KeyboardUnplug(boolean(value)?)),
            ["kbd-timeout", ac, batt] => {
                let ac = ac.strip_prefix("ac=").ok_or_else(invalid)?;
                let batt = batt.strip_prefix("batt=").ok_or_else(invalid)?;
                if TIMEOUTS.contains(&ac) && TIMEOUTS.contains(&batt) {
                    Ok(Self::Timeout(ac.into(), batt.into()))
                } else {
                    Err(invalid())
                }
            }
            ["fnlock", value] => Ok(Self::FnLock(boolean(value)?)),
            ["gmode", value] => Ok(Self::GMode(boolean(value)?)),
            ["gmode-unplug", value] => Ok(Self::GModeUnplug(boolean(value)?)),
            ["dboost", value] => Ok(Self::DynamicBoost(boolean(value)?)),
            _ => Err(invalid()),
        }
    }

    pub fn bios_write(&self) -> bool {
        matches!(
            self,
            Self::Charge(..)
                | Self::Standard
                | Self::ChargeOnce(_)
                | Self::Timeout(..)
                | Self::FnLock(_)
                | Self::Keyboard(_)
        )
    }

    pub fn key(&self) -> &'static str {
        match self {
            Self::Caps => "caps",
            Self::Info => "info",
            Self::Charge(..) | Self::Standard => "charge",
            Self::ChargeOnce(_) => "charge-once",
            Self::Power(_) => "power",
            Self::PowerUnplug(_) => "power-unplug",
            Self::Keyboard(_) => "kbd",
            Self::KeyboardUnplug(_) => "kbd-unplug",
            Self::Timeout(..) => "kbd-timeout",
            Self::FnLock(_) => "fnlock",
            Self::GMode(_) => "gmode",
            Self::GModeUnplug(_) => "gmode-unplug",
            Self::DynamicBoost(_) => "dboost",
        }
    }
}

impl fmt::Display for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let on = |b| if b { "on" } else { "off" };
        match self {
            Self::Caps | Self::Info => write!(f, "{}", self.key()),
            Self::Charge(a, b) => write!(f, "charge start={a} stop={b}"),
            Self::Standard => write!(f, "charge mode=standard"),
            Self::ChargeOnce(b) => write!(f, "charge-once {}", on(*b)),
            Self::Power(n) => write!(f, "power preset={}", PRESETS[*n as usize]),
            Self::PowerUnplug(b) => write!(f, "power-unplug {}", on(*b)),
            Self::Keyboard(n) => write!(f, "kbd level={n}"),
            Self::KeyboardUnplug(b) => write!(f, "kbd-unplug {}", on(*b)),
            Self::Timeout(a, b) => write!(f, "kbd-timeout ac={a} batt={b}"),
            Self::FnLock(b) => write!(f, "fnlock {}", on(*b)),
            Self::GMode(b) => write!(f, "gmode {}", on(*b)),
            Self::GModeUnplug(b) => write!(f, "gmode-unplug {}", on(*b)),
            Self::DynamicBoost(b) => write!(f, "dboost {}", on(*b)),
        }
    }
}

pub fn fields(line: &str) -> std::collections::BTreeMap<&str, &str> {
    line.split_ascii_whitespace()
        .filter_map(|s| s.split_once('='))
        .collect()
}

#[cfg(any(windows, test))]
#[derive(Default)]
pub struct BatteryInfo {
    health: Option<u32>,
    cycles: Option<u32>,
    capacity: Option<u32>,
    status: Option<&'static str>,
    ac: Option<bool>,
}

#[cfg(any(windows, test))]
impl BatteryInfo {
    pub fn from_values(
        full: Option<u32>,
        designed: Option<u32>,
        cycles: Option<u32>,
        capacity: Option<u32>,
        charging: Option<bool>,
        discharging: Option<bool>,
        ac: Option<bool>,
    ) -> Self {
        let valid = |value: Option<u32>| value.filter(|v| *v != u32::MAX);
        let health = valid(full)
            .zip(valid(designed))
            .filter(|&(_, d)| d > 0)
            .map(|(f, d)| ((u64::from(f) * 100 + u64::from(d) / 2) / u64::from(d)).min(100) as u32);
        let capacity = capacity.filter(|v| *v <= 100);
        let status = if charging == Some(true) {
            Some("Charging")
        } else if discharging == Some(true) || ac == Some(false) {
            Some("Discharging")
        } else if charging == Some(false) && ac == Some(true) {
            Some(if capacity == Some(100) {
                "Full"
            } else {
                "Not_charging"
            })
        } else {
            None
        };
        Self {
            health,
            cycles: valid(cycles),
            capacity,
            status,
            ac,
        }
    }

    pub fn available(&self) -> bool {
        self.health.is_some()
            || self.cycles.is_some()
            || self.capacity.is_some()
            || self.status.is_some()
            || self.ac.is_some()
    }

    pub fn fields(&self) -> String {
        let display = |value: Option<u32>| value.map_or("-".into(), |v| v.to_string());
        format!(
            "health={} cycles={} capacity={} status={} ac={}",
            display(self.health),
            display(self.cycles),
            display(self.capacity),
            self.status.unwrap_or("-"),
            display(self.ac.map(u32::from))
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn battery_percentages_and_status() {
        let battery = BatteryInfo::from_values(
            Some(47000),
            Some(50000),
            Some(126),
            Some(78),
            Some(false),
            Some(false),
            Some(true),
        );
        assert!(battery.available());
        assert_eq!(
            battery.fields(),
            "health=94 cycles=126 capacity=78 status=Not_charging ac=1"
        );
        let battery = BatteryInfo::from_values(
            Some(476),
            Some(500),
            Some(0),
            Some(100),
            Some(false),
            Some(false),
            Some(true),
        );
        assert_eq!(
            battery.fields(),
            "health=95 cycles=0 capacity=100 status=Full ac=1"
        );
        let battery = BatteryInfo::from_values(
            Some(100),
            Some(0),
            Some(u32::MAX),
            Some(255),
            Some(true),
            Some(false),
            Some(true),
        );
        assert_eq!(
            battery.fields(),
            "health=- cycles=- capacity=- status=Charging ac=1"
        );
        let battery = BatteryInfo::from_values(
            Some(550),
            Some(500),
            None,
            Some(21),
            Some(false),
            Some(true),
            Some(false),
        );
        assert_eq!(
            battery.fields(),
            "health=100 cycles=- capacity=21 status=Discharging ac=0"
        );
        assert!(!BatteryInfo::default().available());
    }

    #[test]
    fn feature_requests() {
        for line in [
            "caps",
            "info",
            "charge start=50 stop=60",
            "charge mode=standard",
            "power preset=max",
            "power preset=silent",
            "power preset=balanced",
            "kbd level=2",
            "kbd-timeout ac=5s batt=Never",
            "fnlock on",
            "fnlock off",
            "gmode on",
            "gmode off",
            "charge-once on",
            "charge-once off",
            "power-unplug on",
            "power-unplug off",
            "kbd-unplug on",
            "kbd-unplug off",
            "gmode-unplug on",
            "gmode-unplug off",
            "dboost on",
            "dboost off",
        ] {
            assert_eq!(Command::parse(line).unwrap().to_string(), line);
        }
        for line in [
            "caps extra",
            "info x",
            "charge start=95 stop=99",
            "charge start=49 stop=60",
            "charge start=95 stop=255",
            "power preset=other",
            "kbd level=3",
            "kbd-timeout ac=../x batt=5s",
            "fnlock 1",
            "gmode on off",
            "charge-once",
            "power-unplug silent",
            "kbd-unplug 0",
            "gmode-unplug toggle",
            "dboost on extra",
            "dboost other.service",
        ] {
            assert!(Command::parse(line).is_err(), "{line}");
        }
    }
}
