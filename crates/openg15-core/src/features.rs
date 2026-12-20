//! Optional machine features and their bounded IPC vocabulary.
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Caps,
    Info,
    Charge(u8, u8),
    Standard,
    Power(u8),
    Keyboard(u8),
    Timeout(String, String),
    FnLock(bool),
    GMode(bool),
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
            ["power", preset] => PRESETS
                .iter()
                .position(|p| preset.strip_prefix("preset=") == Some(*p))
                .map(|i| Self::Power(i as u8))
                .ok_or_else(invalid),
            ["kbd", level] => match number(level, "level=")? {
                n @ 0..=2 => Ok(Self::Keyboard(n)),
                _ => Err(invalid()),
            },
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
            _ => Err(invalid()),
        }
    }

    pub fn key(&self) -> &'static str {
        match self {
            Self::Caps => "caps",
            Self::Info => "info",
            Self::Charge(..) | Self::Standard => "charge",
            Self::Power(_) => "power",
            Self::Keyboard(_) => "kbd",
            Self::Timeout(..) => "kbd-timeout",
            Self::FnLock(_) => "fnlock",
            Self::GMode(_) => "gmode",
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
            Self::Power(n) => write!(f, "power preset={}", PRESETS[*n as usize]),
            Self::Keyboard(n) => write!(f, "kbd level={n}"),
            Self::Timeout(a, b) => write!(f, "kbd-timeout ac={a} batt={b}"),
            Self::FnLock(b) => write!(f, "fnlock {}", on(*b)),
            Self::GMode(b) => write!(f, "gmode {}", on(*b)),
        }
    }
}

pub fn fields(line: &str) -> std::collections::BTreeMap<&str, &str> {
    line.split_ascii_whitespace()
        .filter_map(|s| s.split_once('='))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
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
        ] {
            assert!(Command::parse(line).is_err(), "{line}");
        }
    }
}
