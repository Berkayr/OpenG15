//! Line protocol between the privileged service and the UI.
//!
//! One request line, one reply line:
//!
//! - `get` → `ok mode=1 steady=0 predict=0 auto=1 boost=0 ctl=firmware active=1 why=-`
//! - `set mode=2 steady=1 predict=0 auto=0` → the same reply with the new
//!   values. Keys may be left out; they keep their value.
//!
//! `mode` is the user's choice; `active` is the mode the service runs now. They
//! differ while automatic switching (`auto=1`) overrides the choice, and `why`
//! names the reason as one token: `app:<process name>`, `battery`, or `-`.
//! - anything else → `err <reason>`
//!
//! Plain text keeps the service free of extra dependencies and easy to test
//! with `socat`.

use std::fmt;

/// Default socket path. The service creates it; anyone on the machine may
/// change the fan mode, like `power-profiles-daemon` allows.
#[cfg(not(windows))]
pub const SOCKET: &str = "/run/openg15/openg15d.sock";
#[cfg(windows)]
pub const SOCKET: &str = r"\\.\pipe\openg15d";
pub const MAX_LINE_BYTES: usize = 256;
/// The mode count matches the five UI mode cards.
pub const MODES: u8 = 5;

/// What the user chooses; the service keeps it across restarts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub mode: u8,
    pub steady: bool,
    pub predictive: bool,
    /// Automatic switching by running apps and power source.
    pub auto: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mode: 1,
            steady: false,
            predictive: false,
            auto: true,
        }
    }
}

/// What the service reports back besides the settings.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Live {
    pub boost: u8,
    /// True while the service drives the fans (`custom` profile).
    pub custom: bool,
    /// Mode in effect now (see the module docs).
    pub active: u8,
    /// Why `active` differs from the choice; empty when it does not.
    pub why: String,
    pub cpu: Option<u32>,
    pub gpu: Option<u32>,
    pub rpm: Option<u32>,
}

impl Live {
    pub fn update_readings(&mut self, snapshot: &crate::backend::Snapshot) {
        let temp = |label| {
            snapshot
                .temps
                .iter()
                .find(|r| r.label == label)
                .map(|r| r.value.round() as u32)
        };
        self.cpu = temp("CPU");
        self.gpu = temp("GPU");
        self.rpm = snapshot.fans.iter().map(|r| r.value.round() as u32).max();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Get,
    Set {
        mode: Option<u8>,
        steady: Option<bool>,
        predictive: Option<bool>,
        auto: Option<bool>,
    },
}

impl Request {
    pub fn parse(line: &str) -> Result<Self, String> {
        let mut words = line.split_whitespace();
        match words.next() {
            Some("get") if words.next().is_none() => Ok(Self::Get),
            Some("set") => {
                let (mut mode, mut steady, mut predictive, mut auto) = (None, None, None, None);
                for w in words {
                    let (k, v) = w.split_once('=').ok_or_else(|| format!("bad field {w}"))?;
                    match k {
                        "mode" => {
                            let m: u8 = v.parse().map_err(|_| format!("bad mode {v}"))?;
                            if m >= MODES {
                                return Err(format!("mode out of range {m}"));
                            }
                            mode = Some(m);
                        }
                        "steady" => steady = Some(flag(v)?),
                        "predict" => predictive = Some(flag(v)?),
                        "auto" => auto = Some(flag(v)?),
                        _ => return Err(format!("unknown key {k}")),
                    }
                }
                Ok(Self::Set {
                    mode,
                    steady,
                    predictive,
                    auto,
                })
            }
            _ => Err("expected get or set".into()),
        }
    }

    /// Applies a `set` to `s`; `get` leaves it alone.
    pub fn apply(self, s: &mut Settings) {
        if let Self::Set {
            mode,
            steady,
            predictive,
            auto,
        } = self
        {
            s.mode = mode.unwrap_or(s.mode);
            s.steady = steady.unwrap_or(s.steady);
            s.predictive = predictive.unwrap_or(s.predictive);
            s.auto = auto.unwrap_or(s.auto);
        }
    }
}

impl fmt::Display for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Get => write!(f, "get"),
            Self::Set {
                mode,
                steady,
                predictive,
                auto,
            } => {
                write!(f, "set")?;
                if let Some(m) = mode {
                    write!(f, " mode={m}")?;
                }
                if let Some(v) = steady {
                    write!(f, " steady={}", u8::from(*v))?;
                }
                if let Some(v) = predictive {
                    write!(f, " predict={}", u8::from(*v))?;
                }
                if let Some(v) = auto {
                    write!(f, " auto={}", u8::from(*v))?;
                }
                Ok(())
            }
        }
    }
}

fn flag(v: &str) -> Result<bool, String> {
    match v {
        "0" => Ok(false),
        "1" => Ok(true),
        _ => Err(format!("bad flag {v}")),
    }
}

/// The `ok …` reply line (without newline).
pub fn reply(s: Settings, l: &Live) -> String {
    // `why` must stay one token so the line splits on spaces.
    let mut why: String = l
        .why
        .chars()
        .map(|c| {
            if c.is_whitespace() || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    // Bound the reason so sensor fields and the newline fit in a single pipe reply.
    why.truncate(why.floor_char_boundary(112));
    let mut line = format!(
        "ok mode={} steady={} predict={} auto={} boost={} ctl={} active={} why={}",
        s.mode,
        u8::from(s.steady),
        u8::from(s.predictive),
        u8::from(s.auto),
        l.boost,
        if l.custom { "custom" } else { "firmware" },
        l.active,
        if why.is_empty() { "-" } else { &why }
    );
    for (key, value) in [("cpu", l.cpu), ("gpu", l.gpu), ("rpm", l.rpm)] {
        if let Some(value) = value {
            line.push_str(&format!(" {key}={value}"));
        }
    }
    line
}

/// Parses an `ok …` reply.
pub fn parse_reply(line: &str) -> Result<(Settings, Live), String> {
    let rest = line
        .trim()
        .strip_prefix("ok ")
        .ok_or_else(|| line.trim().to_string())?;
    let mut s = Settings::default();
    let mut l = Live::default();
    for w in rest.split_whitespace() {
        let (k, v) = w.split_once('=').ok_or_else(|| format!("bad field {w}"))?;
        match k {
            "mode" => s.mode = v.parse().map_err(|_| format!("bad mode {v}"))?,
            "steady" => s.steady = flag(v)?,
            "predict" => s.predictive = flag(v)?,
            "boost" => l.boost = v.parse().map_err(|_| format!("bad boost {v}"))?,
            "ctl" => l.custom = v == "custom",
            "auto" => s.auto = flag(v)?,
            "active" => l.active = v.parse().map_err(|_| format!("bad active {v}"))?,
            "cpu" => l.cpu = v.parse().ok(),
            "gpu" => l.gpu = v.parse().ok(),
            "rpm" => l.rpm = v.parse().ok(),
            "why" if v != "-" => l.why = v.to_string(),
            _ => {}
        }
    }
    Ok((s, l))
}

/// Settings file body (one `set` line) and its parser; a bad file gives defaults.
pub fn save_line(s: Settings) -> String {
    format!(
        "{}\n",
        Request::Set {
            mode: Some(s.mode),
            steady: Some(s.steady),
            predictive: Some(s.predictive),
            auto: Some(s.auto),
        }
    )
}

pub fn load_line(text: &str) -> Settings {
    let mut s = Settings::default();
    if let Ok(r) = Request::parse(text.trim()) {
        r.apply(&mut s);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_round_trips_and_keeps_missing_keys() {
        let mut s = Settings::default();
        Request::parse("set steady=1").unwrap().apply(&mut s);
        assert_eq!(
            s,
            Settings {
                mode: 1,
                steady: true,
                predictive: false,
                auto: true,
            }
        );
        let r = Request::parse("set mode=3 predict=1 auto=0").unwrap();
        assert_eq!(Request::parse(&r.to_string()), Ok(r));
        r.apply(&mut s);
        assert_eq!(
            (s.mode, s.steady, s.predictive, s.auto),
            (3, true, true, false)
        );
    }

    #[test]
    fn rejects_bad_input() {
        for bad in [
            "",
            "get x",
            "set mode=5",
            "set mode=-1",
            "set steady=yes",
            "set fan=100",
            "set mode",
            "reboot",
        ] {
            assert!(Request::parse(bad).is_err(), "{bad:?}");
        }
        assert_eq!(Request::parse("get"), Ok(Request::Get));
    }

    #[test]
    fn reply_parses_back() {
        let s = Settings {
            mode: 2,
            steady: false,
            predictive: true,
            auto: true,
        };
        let l = Live {
            boost: 30,
            custom: true,
            active: 3,
            why: "app:blender".into(),
            ..Live::default()
        };
        let line = reply(s, &l);
        assert_eq!(
            line,
            "ok mode=2 steady=0 predict=1 auto=1 boost=30 ctl=custom active=3 why=app:blender"
        );
        assert_eq!(parse_reply(&format!("{line}\n")), Ok((s, l.clone())));
        let odd = Live {
            why: "app:my game".into(),
            ..l
        };
        assert!(reply(s, &odd).ends_with("why=app:my_game"));
        let idle = Live::default();
        assert_eq!(parse_reply(&reply(s, &idle)).unwrap().1, idle);
        assert_eq!(parse_reply("err bad"), Err("err bad".into()));
    }

    #[test]
    fn optional_readings_round_trip() {
        let settings = Settings::default();
        let live = Live {
            cpu: Some(52),
            gpu: None,
            rpm: Some(0),
            ..Live::default()
        };
        assert_eq!(parse_reply(&reply(settings, &live)), Ok((settings, live)));
        let (_, legacy) = parse_reply("ok mode=1 boost=0").unwrap();
        assert_eq!((legacy.cpu, legacy.gpu, legacy.rpm), (None, None, None));
    }

    #[test]
    fn reply_fits_transport_limit_with_long_unicode_reason() {
        let live = Live {
            why: format!("app:{}", "é".repeat(300)),
            cpu: Some(u32::MAX),
            gpu: Some(u32::MAX),
            rpm: Some(u32::MAX),
            ..Live::default()
        };
        let line = reply(Settings::default(), &live);
        assert!(line.len() < MAX_LINE_BYTES);
        let parsed = parse_reply(&line).unwrap().1;
        assert!(live.why.starts_with(&parsed.why));
        assert_eq!(parsed.cpu, live.cpu);
    }

    #[test]
    fn settings_file_round_trips_and_survives_garbage() {
        let s = Settings {
            mode: 4,
            steady: true,
            predictive: true,
            auto: false,
        };
        assert_eq!(load_line(&save_line(s)), s);
        assert_eq!(load_line("garbage"), Settings::default());
        assert_eq!(load_line("set mode=9"), Settings::default());
    }
}
