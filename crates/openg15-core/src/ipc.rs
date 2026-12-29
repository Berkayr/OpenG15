//! Line protocol between the privileged service and the UI.
//!
//! One request line, one reply line:
//!
//! - `get` → `ok mode=1 steady=0 predict=0 auto=1 boost=0 ctl=firmware active=1 why=- conflict=-`
//! - `set mode=2 steady=1 predict=0 auto=0` → the same reply with the new
//!   values. Keys may be left out; they keep their value.
//!
//! `mode` is the user's choice; `active` is the mode the service runs now. They
//! differ while automatic switching (`auto=1`) overrides the choice, and `why`
//! names the reason as one token: `app:<process name>`, `battery`, or `-`.
//! `gpu=sleep` means the discrete GPU is asleep; `gpu=-` means no reading.
//! - `modes` → `ok modes ` followed by zero or more mode-save records separated by `|`.
//! - `mode-save [id=N] name=NAME icon=EMOJI points=40:0,60:10` creates (no id)
//!   or replaces an existing custom mode; `mode-del id=N` removes it.
//! - `rules` → `ok rules on|off|1-99 APP:N APP:N ...` (battery flag, then ordered rules).
//! - `rule-add app=NAME mode=WORD|N` adds or replaces an app rule;
//!   `rule-del app=NAME` removes it; `rule-move app=NAME direction=up|down`
//!   changes its priority; `battery-rule on|off|1-99` sets the battery flag; a number
//!   applies the rule only at or below that charge in percent.
//! - `caps` → `ok caps` with feature flags and supported timeout options.
//!   Linux `dboost=1 dbooston=0|1 dboostactive=0|1` reports availability, enablement and activity.
//! - `gpu` → `ok gpu state=none|sleep|unknown|on`; only `on` includes
//!   `power`, `limit` (enforced), `defaultlimit`, `maxlimit` (all mW),
//!   `lowpower=0|1` (low-power lock warning), `clockreasons` (NVML event mask), `clock` (MHz), `vram` (used/total MiB), `util` (%),
//!   `apps` (comma-separated escaped process names; empty = no apps, `-` = unavailable),
//!   and `partial=0|1` (some apps omitted). Values `-` mean unavailable.
//!   Commas in names are %2C, a literal `-` is %2D. Reply including LF ≤ MAX_REPLY_BYTES.
//! - `gpu-apps` → `ok gpu-apps APP:MINUTES ...`: up to five apps, most minutes first, that were
//!   on the GPU in the last 24 hours. Only minutes in which the GPU stayed awake count (Linux only).
//! - `history range=24h|7d|30d` → `ok history range=24h end=UNIX cooling=- power=- rpm=- points=...`.
//!   The range ends at the Unix second `end`; 240 equal-width buckets, numbered 0–239.
//!   Nonempty buckets are separated by |, with comma-separated fields: index,
//!   CPU min/avg/max °C, GPU min/avg/max °C, GPU asleep percentage of samples,
//!   average CPU package power (0.1 W), average maximum fan rpm. Missing values
//!   use "-", absent buckets are gaps. Cooling is "-" (insufficient data), 0
//!   (normal), or the estimated temperature rise in °C at equal power.
//!   Header power (0.1 W) and rpm are averages over all available samples in the range.
//!   Reply including LF ≤ MAX_REPLY_BYTES. This request is read-only.
//! - `info` → `ok info` with battery, power and keyboard readings; "-" means unknown.
//!   Linux `battwatts` is the battery power while charging or discharging, and `battmin` the
//!   minutes left at the current discharge rate.
//!   Linux `freqconflict` counts frequency policies changed by another writer;
//!   `freqconflictpolicies` lists up to 64 affected policies.
//! - `charge start=N stop=N` or `charge mode=standard`; `power preset=silent|balanced|max`.
//! - `charge-once on|off` charges to 100% and returns to the current limit at the next unplug
//!   (Linux only); `info` reports it as `chargeonce=0|1` while there is a limit to return to.
//! - `power-unplug on|off` runs the silent preset on battery and the chosen one on AC (Linux only);
//!   `info` reports it as `powerunplug=0|1` and the preset running now as `preset`.
//! - `kbd level=0|1|2`; `kbd-timeout ac=V batt=V`; `fnlock on|off`; `gmode on|off`.
//! - `kbd-unplug on|off` turns the keyboard light off on battery and back on with AC (Linux only);
//!   `info` reports it as `kbdunplug=0|1` where the light can be controlled.
//! - `gmode-unplug on|off` turns G-Mode off when AC goes away; `info` reports it as
//!   `gmodeunplug=0|1`.
//! - `dboost on|off` enables/disables NVIDIA Dynamic Boost on AC (Linux only).
//! - Mutations return the ordinary `ok mode=...` settings reply.
//! - Invalid commands return `err <reason>`.
//!
//! Custom IDs are stable slots 5–12, allocated in ascending free-slot order.
//! Built-in IDs are 0–4; WORD is quiet, balanced, gaming, render or battery.
//! Values are UTF-8 with ASCII whitespace, percent and delimiters escaped as %HH
//! (e.g. `name=Quiet%20work`, `icon=` for none). Requests including LF fit 256 bytes.
//! The modes file stores one mode-save record per line; the rules file uses
//! `@battery = on|off|1-99` and `app = custom:ENCODED_NAME` for custom modes.
//!
//! Plain text keeps the service free of extra dependencies and easy to test
//! with `socat`.

use crate::curve::CustomMode;
use crate::rules::{self, Rule};
use std::collections::BTreeMap;
use std::fmt;

pub mod gpu;
pub mod history;
pub use gpu::{GpuApps, GpuReadings, GpuState};
pub use history::{HistoryPoint, HistoryRange, HistoryReply};

/// Default socket path. The service creates it; anyone on the machine may
/// change the fan mode, like `power-profiles-daemon` allows.
#[cfg(not(windows))]
pub const SOCKET: &str = "/run/openg15/openg15d.sock";
#[cfg(windows)]
pub const SOCKET: &str = r"\\.\pipe\openg15d";
pub const MAX_LINE_BYTES: usize = 256;
// A list can contain 64 32-byte rule names or eight mode records.
pub const MAX_REPLY_BYTES: usize = 16 * 1024;
/// Number of built-in modes; custom slots start here.
pub const MODES: u8 = 5;
pub const MAX_MODES: u8 = MODES + 8;
pub type CustomModes = BTreeMap<u8, CustomMode>;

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
    /// Hardware detection failed; no control operations are available.
    pub unsupported: bool,
    /// Mode in effect now (see the module docs).
    pub active: u8,
    /// Why `active` differs from the choice; empty when it does not.
    pub why: String,
    /// A known competing fan controller, or empty when none is detected.
    pub conflict: String,
    pub cpu: Option<u32>,
    pub gpu: Option<u32>,
    pub gpu_asleep: bool,
    pub rpm: Option<u32>,
    /// A CPU sensor that has worked before stopped answering.
    pub cpu_lost: bool,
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
        self.gpu_asleep = snapshot.gpu_awake == Some(false);
        self.gpu = if self.gpu_asleep { None } else { temp("GPU") };
        self.rpm = snapshot.fans.iter().map(|r| r.value.round() as u32).max();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Get,
    Gpu,
    GpuApps,
    History(HistoryRange),
    Feature(crate::features::Command),
    Modes,
    ModeSave {
        id: Option<u8>,
        mode: CustomMode,
    },
    ModeDel(u8),
    Rules,
    RuleAdd {
        app: String,
        mode: String,
    },
    RuleDel(String),
    RuleMove {
        app: String,
        up: bool,
    },
    BatteryRule(u8),
    Set {
        mode: Option<u8>,
        steady: Option<bool>,
        predictive: Option<bool>,
        auto: Option<bool>,
    },
}

impl Request {
    pub fn parse(line: &str) -> Result<Self, String> {
        let length = line.len();
        let line = line
            .strip_suffix('\n')
            .map_or(line, |line| line.strip_suffix('\r').unwrap_or(line));
        if length > MAX_LINE_BYTES || line.chars().any(char::is_control) {
            return Err("invalid request line".into());
        }
        let mut words = line.split_ascii_whitespace();
        match words.next() {
            Some("get") if words.next().is_none() => Ok(Self::Get),
            Some("gpu") if words.next().is_none() => Ok(Self::Gpu),
            Some("gpu-apps") if words.next().is_none() => Ok(Self::GpuApps),
            Some("history") => match (words.next(), words.next()) {
                (Some(range), None) => Ok(Self::History(HistoryRange::parse(
                    range
                        .strip_prefix("range=")
                        .ok_or("missing history range")?,
                )?)),
                _ => Err("invalid history request".into()),
            },
            Some("set") => {
                let (mut mode, mut steady, mut predictive, mut auto) = (None, None, None, None);
                for w in words {
                    let (k, v) = w.split_once('=').ok_or_else(|| format!("bad field {w}"))?;
                    match k {
                        "mode" if mode.is_none() => {
                            let m: u8 = v.parse().map_err(|_| format!("bad mode {v}"))?;
                            if m >= MAX_MODES {
                                return Err(format!("mode out of range {m}"));
                            }
                            mode = Some(m);
                        }
                        "steady" if steady.is_none() => steady = Some(flag(v)?),
                        "predict" if predictive.is_none() => predictive = Some(flag(v)?),
                        "auto" if auto.is_none() => auto = Some(flag(v)?),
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
            Some("modes") if words.next().is_none() => Ok(Self::Modes),
            Some("rules") if words.next().is_none() => Ok(Self::Rules),
            Some("battery-rule") => match (words.next(), words.next()) {
                (Some(word), None) => rules::parse_battery(word).map(Self::BatteryRule),
                _ => Err("invalid battery flag".into()),
            },
            Some(command @ ("mode-save" | "mode-del" | "rule-add" | "rule-del" | "rule-move")) => {
                let mut fields = BTreeMap::new();
                for word in words {
                    let (key, value) = word.split_once('=').ok_or("invalid field")?;
                    if fields.insert(key, value).is_some() {
                        return Err("duplicate field".into());
                    }
                }
                let req = match command {
                    "mode-save" => {
                        let id = fields.remove("id").map(custom_id).transpose()?;
                        let mode = CustomMode {
                            name: decode(fields.remove("name").ok_or("missing name")?)?,
                            icon: decode(fields.remove("icon").ok_or("missing icon")?)?,
                            points: fields
                                .remove("points")
                                .ok_or("missing points")?
                                .split(',')
                                .map(|pair| {
                                    let (t, b) = pair.split_once(':').ok_or("invalid point")?;
                                    Ok((
                                        t.parse().map_err(|_| "invalid temperature")?,
                                        b.parse().map_err(|_| "invalid boost")?,
                                    ))
                                })
                                .collect::<Result<_, &str>>()?,
                        };
                        mode.validate()?;
                        Self::ModeSave { id, mode }
                    }
                    "mode-del" => {
                        Self::ModeDel(custom_id(fields.remove("id").ok_or("missing id")?)?)
                    }
                    _ => {
                        let app = decode(fields.remove("app").ok_or("missing app")?)?;
                        rules::validate_app(&app)?;
                        if command == "rule-del" {
                            Self::RuleDel(app)
                        } else if command == "rule-move" {
                            let up = match fields.remove("direction") {
                                Some("up") => true,
                                Some("down") => false,
                                _ => return Err("invalid rule direction".into()),
                            };
                            Self::RuleMove { app, up }
                        } else {
                            let mode = decode(fields.remove("mode").ok_or("missing mode")?)?;
                            if rules::builtin_id(&mode).is_none()
                                && !mode.parse::<u8>().is_ok_and(|id| id < MAX_MODES)
                            {
                                return Err("invalid mode".into());
                            }
                            Self::RuleAdd { app, mode }
                        }
                    }
                };
                if !fields.is_empty() {
                    return Err("unknown field".into());
                }
                Ok(req)
            }
            _ => crate::features::Command::parse(line).map(Self::Feature),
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
            Self::Gpu => write!(f, "gpu"),
            Self::GpuApps => write!(f, "gpu-apps"),
            Self::History(range) => write!(f, "history range={range}"),
            Self::Feature(command) => command.fmt(f),
            Self::Modes => write!(f, "modes"),
            Self::Rules => write!(f, "rules"),
            Self::ModeSave { id, mode } => {
                write!(f, "mode-save")?;
                if let Some(id) = id {
                    write!(f, " id={id}")?;
                }
                write!(
                    f,
                    " name={} icon={} points=",
                    encode(&mode.name),
                    encode(&mode.icon)
                )?;
                for (i, (t, b)) in mode.points.iter().enumerate() {
                    if i != 0 {
                        write!(f, ",")?;
                    }
                    write!(f, "{t}:{b}")?;
                }
                Ok(())
            }
            Self::ModeDel(id) => write!(f, "mode-del id={id}"),
            Self::RuleAdd { app, mode } => {
                write!(f, "rule-add app={} mode={}", encode(app), encode(mode))
            }
            Self::RuleDel(app) => write!(f, "rule-del app={}", encode(app)),
            Self::RuleMove { app, up } => write!(
                f,
                "rule-move app={} direction={}",
                encode(app),
                if *up { "up" } else { "down" }
            ),
            Self::BatteryRule(limit) => write!(f, "battery-rule {}", rules::battery_word(*limit)),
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

/// A full Unix accept queue must fail promptly instead of blocking the caller.
#[cfg(target_os = "linux")]
pub fn connect_local(path: &std::path::Path) -> std::io::Result<std::os::unix::net::UnixStream> {
    use std::{
        io,
        os::unix::{
            ffi::OsStrExt,
            io::{AsRawFd, FromRawFd},
            net::UnixStream,
        },
    };
    // SAFETY: sockaddr_un is a plain C struct; zero fills its path terminator.
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    let bytes = path.as_os_str().as_bytes();
    if bytes.is_empty() || bytes.len() >= address.sun_path.len() || bytes.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid socket path",
        ));
    }
    address.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (slot, &byte) in address.sun_path.iter_mut().zip(bytes) {
        *slot = byte as libc::c_char;
    }
    // SAFETY: socket creates an owned fd, and connect receives an initialized address.
    let fd = unsafe {
        libc::socket(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            0,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let stream = unsafe { UnixStream::from_raw_fd(fd) };
    if unsafe {
        libc::connect(
            stream.as_raw_fd(),
            (&address as *const libc::sockaddr_un).cast(),
            std::mem::size_of_val(&address) as libc::socklen_t,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    stream.set_nonblocking(false)?;
    Ok(stream)
}

/// One bounded request to the local service, shared by the UI and CLI.
#[cfg(not(windows))]
pub fn request_line(socket: &std::path::Path, req: Request) -> std::io::Result<String> {
    use std::io::{self, BufRead, BufReader, Read, Write};
    use std::time::Duration;

    #[cfg(target_os = "linux")]
    let mut stream = connect_local(socket)?;
    #[cfg(not(target_os = "linux"))]
    let mut stream = std::os::unix::net::UnixStream::connect(socket)?;
    let timeout = if matches!(
        req,
        Request::Feature(crate::features::Command::DynamicBoost(_))
    ) {
        Duration::from_secs(30)
    } else {
        Duration::from_secs(1)
    };
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(Duration::from_secs(1)))?;
    stream.write_all(format!("{req}\n").as_bytes())?;
    let mut line = String::new();
    BufReader::new((&stream).take(MAX_REPLY_BYTES as u64)).read_line(&mut line)?;
    if !line.ends_with('\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "incomplete service reply",
        ));
    }
    Ok(line)
}

#[cfg(windows)]
pub fn request_line(socket: &std::path::Path, req: Request) -> std::io::Result<String> {
    crate::pipe::request(socket, &format!("{req}\n"))
}

fn gmode_toggle_request(info: &str) -> Result<crate::features::Command, String> {
    use crate::features::{Command, fields};
    if !info.trim().starts_with("ok info ") {
        return Err(info.trim().to_owned());
    }
    match fields(info).get("gmode") {
        Some(&"0") => Ok(Command::GMode(true)),
        Some(&"1") => Ok(Command::GMode(false)),
        _ => Err("G-Mode state unavailable".into()),
    }
}

/// Toggle G-Mode using the current service state and return the new state.
pub fn toggle_gmode(socket: &std::path::Path) -> std::io::Result<bool> {
    use crate::features::Command;
    use std::io;
    // shortcut: simultaneous toggles can read the same state; use an atomic service request if needed.
    let info = request_line(socket, Request::Feature(Command::Info)).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("service is not running or reachable: {e}"),
        )
    })?;
    let command = gmode_toggle_request(&info).map_err(io::Error::other)?;
    let on = command == Command::GMode(true);
    let reply = request_line(socket, Request::Feature(command))?;
    let (_, live) = parse_reply(&reply).map_err(io::Error::other)?;
    if live.unsupported
        || (live.why == "gmode") != on
        || !reply.starts_with("ok mode=")
        || !crate::features::fields(&reply).contains_key("why")
    {
        return Err(io::Error::other(
            "service did not confirm the G-Mode change",
        ));
    }
    Ok(on)
}

/// The `ok …` reply line (without newline).
pub fn reply(s: Settings, l: &Live) -> String {
    if l.unsupported {
        return unsupported_reply(false, &l.why);
    }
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
    why.truncate(why.floor_char_boundary(if l.conflict.is_empty() { 112 } else { 96 }));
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
    let conflict: String = l
        .conflict
        .chars()
        .map(|c| {
            if c.is_whitespace() || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let conflict = &conflict[..conflict.floor_char_boundary(24)];
    line.push_str(&format!(
        " conflict={}",
        if conflict.is_empty() { "-" } else { conflict }
    ));
    for (key, value) in [("cpu", l.cpu), ("rpm", l.rpm)] {
        if let Some(value) = value {
            line.push_str(&format!(" {key}={value}"));
        }
    }
    let gpu = if l.gpu_asleep {
        "sleep".into()
    } else {
        l.gpu.map_or("-".into(), |value| value.to_string())
    };
    line.push_str(&format!(" gpu={gpu}"));
    // Sent only when true, and older apps skip keys that they do not know.
    if l.cpu_lost {
        line.push_str(" cpulost=1");
    }
    line
}

/// Keep the entire escaped reason within the normal IPC reply limit.
pub fn unsupported_reply(caps: bool, reason: &str) -> String {
    let mut line = if caps {
        "ok caps ctl=unsupported why="
    } else {
        "ok ctl=unsupported why="
    }
    .to_owned();
    for c in reason.chars() {
        let token = if c.is_whitespace() || c.is_control() {
            "%20".to_owned()
        } else {
            encode(&c.to_string())
        };
        if line.len() + token.len() >= MAX_LINE_BYTES - 1 {
            break;
        }
        line.push_str(&token);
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
            "ctl" => {
                l.custom = v == "custom";
                l.unsupported = v == "unsupported";
            }
            "auto" => s.auto = flag(v)?,
            "active" => l.active = v.parse().map_err(|_| format!("bad active {v}"))?,
            "cpu" => l.cpu = v.parse().ok(),
            "gpu" => {
                l.gpu_asleep = v == "sleep";
                l.gpu = v.parse().ok();
            }
            "rpm" => l.rpm = v.parse().ok(),
            "cpulost" => l.cpu_lost = flag(v)?,
            "why" if v != "-" => l.why = v.to_string(),
            "conflict" if v != "-" => l.conflict = v.to_string(),
            _ => {}
        }
    }
    if l.unsupported {
        l.why = decode(&l.why)?;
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
    if let Ok(r) = Request::parse(text.lines().next().unwrap_or("").trim()) {
        r.apply(&mut s);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gmode_toggle_decision_requires_a_known_state() {
        use crate::features::Command;
        assert_eq!(
            gmode_toggle_request("ok info watts=- gmode=0\n"),
            Ok(Command::GMode(true))
        );
        assert_eq!(
            gmode_toggle_request("ok info gmode=1\n"),
            Ok(Command::GMode(false))
        );
        for reply in [
            "err hardware unsupported",
            "ok info watts=-",
            "ok info gmode=-",
            "ok info gmode=2",
            "ok caps gmode=1",
        ] {
            assert!(gmode_toggle_request(reply).is_err(), "{reply}");
        }
    }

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
        assert_eq!(Request::parse(&r.to_string()), Ok(r.clone()));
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
            "gpu x",
            "set mode=13",
            "set mode=-1",
            "set mode=1 mode=2",
            "set steady=yes",
            "set fan=100",
            "set mode",
            "reboot",
            "get\r",
            "get\r\r\n",
            "get\n\n",
            "set\tmode=1\n",
            "get\x00\n",
            "get\u{0085}\n",
        ] {
            assert!(Request::parse(bad).is_err(), "{bad:?}");
        }
        assert_eq!(Request::parse("gpu\n"), Ok(Request::Gpu));
        assert_eq!(Request::Gpu.to_string(), "gpu");
        assert_eq!(Request::parse("gpu-apps\n"), Ok(Request::GpuApps));
        assert_eq!(Request::GpuApps.to_string(), "gpu-apps");
        for line in ["get", "get\n", "get\r\n"] {
            assert_eq!(Request::parse(line), Ok(Request::Get));
        }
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
            "ok mode=2 steady=0 predict=1 auto=1 boost=30 ctl=custom active=3 why=app:blender conflict=- gpu=-"
        );
        assert_eq!(parse_reply(&format!("{line}\n")), Ok((s, l.clone())));
        let odd = Live {
            why: "app:my game".into(),
            ..l
        };
        assert!(reply(s, &odd).contains("why=app:my_game conflict=-"));
        let idle = Live::default();
        assert_eq!(parse_reply(&reply(s, &idle)).unwrap().1, idle);
        assert_eq!(parse_reply("err bad"), Err("err bad".into()));
    }

    #[test]
    fn unsupported_reason_round_trips() {
        let reason = "AWCC WMI: missing 100% (é)";
        let live = Live {
            unsupported: true,
            why: reason.into(),
            ..Live::default()
        };
        assert_eq!(
            parse_reply(&reply(Settings::default(), &live)).unwrap().1,
            live
        );
        let caps = unsupported_reply(true, reason);
        assert!(caps.starts_with("ok caps ctl=unsupported why="));
        assert_eq!(
            decode(crate::features::fields(&caps)["why"]).unwrap(),
            reason
        );
        let long = unsupported_reply(false, &"é %".repeat(200));
        assert!(long.len() < MAX_LINE_BYTES);
        assert!(parse_reply(&long).unwrap().1.unsupported);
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
        assert!(!legacy.cpu_lost && !reply(settings, &legacy).contains("cpulost"));
        let lost = Live {
            cpu_lost: true,
            ..Live::default()
        };
        assert_eq!(parse_reply(&reply(settings, &lost)), Ok((settings, lost)));
        assert!(legacy.conflict.is_empty());
    }

    #[test]
    fn gpu_sleep_round_trips_and_clears_previous_temperature() {
        let settings = Settings::default();
        let (_, mut live) = parse_reply("ok gpu=48").unwrap();
        assert_eq!(live.gpu, Some(48));
        assert!(!live.gpu_asleep);
        live.update_readings(&crate::backend::Snapshot {
            gpu_awake: Some(false),
            ..Default::default()
        });
        assert_eq!(live.gpu, None);
        assert!(live.gpu_asleep);
        let line = reply(settings, &live);
        assert!(line.contains(" gpu=sleep"));
        assert_eq!(parse_reply(&line), Ok((settings, live.clone())));
        live.update_readings(&crate::backend::Snapshot::default());
        assert!(!live.gpu_asleep);
        assert!(reply(settings, &live).contains(" gpu=-"));
        assert_eq!(parse_reply("ok gpu=-").unwrap().1, live);
    }

    #[test]
    fn reply_fits_transport_limit_with_long_unicode_reason() {
        let live = Live {
            why: format!("app:{}", "é".repeat(300)),
            conflict: "AlienwareCommandCenter".into(),
            cpu: Some(u32::MAX),
            gpu: Some(u32::MAX),
            rpm: Some(u32::MAX),
            cpu_lost: true,
            ..Live::default()
        };
        let line = reply(Settings::default(), &live);
        assert!(line.len() < MAX_LINE_BYTES);
        let parsed = parse_reply(&line).unwrap().1;
        assert!(live.why.starts_with(&parsed.why));
        assert_eq!(parsed.cpu, live.cpu);
        assert_eq!(parsed.conflict, live.conflict);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn saturated_accept_queue_does_not_block_client() {
        use std::{
            os::unix::{io::AsRawFd, net::UnixListener},
            time::{Duration, Instant},
        };
        let path =
            std::env::temp_dir().join(format!("openg15-backlog-{}.sock", std::process::id()));
        let listener = UnixListener::bind(&path).unwrap();
        // SAFETY: reset the backlog of this live test socket to a small fixed bound.
        assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 2) }, 0);
        let mut clients = Vec::new();
        let start = Instant::now();
        let mut saturated = false;
        for _ in 0..16 {
            match connect_local(&path) {
                Ok(client) => clients.push(client),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    saturated = true;
                    break;
                }
                Err(e) => panic!("{e}"),
            }
        }
        assert!(saturated);
        assert!(request_line(&path, Request::Get).is_err());
        assert!(start.elapsed() < Duration::from_secs(2));
        std::fs::remove_file(path).unwrap();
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
        assert_eq!(load_line("set mode=13"), Settings::default());
    }
}

fn custom_id(value: &str) -> Result<u8, String> {
    value
        .parse()
        .ok()
        .filter(|id| (MODES..MAX_MODES).contains(id))
        .ok_or_else(|| "invalid custom mode id".into())
}

/// UTF-8 tokens escape ASCII whitespace and protocol delimiters as %HH.
pub fn encode(value: &str) -> String {
    let mut result = String::new();
    for c in value.chars() {
        if c.is_ascii()
            && (c.is_ascii_whitespace()
                || c.is_control()
                || matches!(c, '%' | '|' | '=' | '#' | ':'))
        {
            result.push_str(&format!("%{:02X}", c as u32));
        } else {
            result.push(c);
        }
    }
    result
}

pub fn decode(value: &str) -> Result<String, String> {
    let mut bytes = value.bytes();
    let mut out = Vec::new();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let hi = bytes
                .next()
                .and_then(|b| (b as char).to_digit(16))
                .ok_or("invalid escape")?;
            let lo = bytes
                .next()
                .and_then(|b| (b as char).to_digit(16))
                .ok_or("invalid escape")?;
            out.push((hi * 16 + lo) as u8);
        } else {
            out.push(b);
        }
    }
    String::from_utf8(out).map_err(|_| "invalid UTF-8".into())
}

pub fn modes_text(modes: &CustomModes) -> String {
    modes
        .iter()
        .map(|(&id, mode)| {
            Request::ModeSave {
                id: Some(id),
                mode: mode.clone(),
            }
            .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn parse_modes(text: &str) -> Result<CustomModes, String> {
    let mut modes = CustomModes::new();
    for line in text.lines() {
        let Request::ModeSave { id: Some(id), mode } = Request::parse(line)? else {
            return Err("invalid mode record".into());
        };
        if modes.contains_key(&id) || modes.values().any(|m| m.name == mode.name) {
            return Err("duplicate mode".into());
        }
        modes.insert(id, mode);
    }
    Ok(modes)
}

/// Shared editable configuration; stable custom IDs keep other selections valid on deletion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Configuration {
    pub settings: Settings,
    pub modes: CustomModes,
    pub rules: Vec<Rule>,
    /// Highest charge at which the battery rule applies: 0 = off, 100 = always.
    pub battery: u8,
}

impl Default for Configuration {
    fn default() -> Self {
        Self {
            settings: Settings::default(),
            modes: CustomModes::new(),
            rules: rules::default_rules(),
            battery: 100,
        }
    }
}

impl Configuration {
    pub fn has_mode(&self, id: u8) -> bool {
        id < MODES || self.modes.contains_key(&id)
    }

    pub fn curve(&self, id: u8) -> crate::FanCurve {
        self.modes
            .get(&id)
            .and_then(|m| m.curve().ok())
            .unwrap_or_else(|| crate::FanCurve::for_mode(id.into()))
    }

    pub fn decide(
        &self,
        procs: &[rules::ProcInfo],
        ac: Option<bool>,
        charge: Option<u8>,
    ) -> (u8, String) {
        let battery = match self.battery {
            0 => false,
            1..100 => charge.is_some_and(|charge| charge <= self.battery),
            _ => true,
        };
        rules::decide(
            self.settings.mode,
            self.settings.auto,
            &self.rules,
            procs,
            ac.filter(|_| battery),
        )
    }

    pub fn execute(&mut self, req: Request) -> Result<(), String> {
        match req {
            Request::Set { mode, .. } => {
                if mode.is_some_and(|id| !self.has_mode(id)) {
                    return Err("unknown mode".into());
                }
                req.apply(&mut self.settings);
            }
            Request::ModeSave { id, mode } => {
                mode.validate()?;
                let id = match id {
                    Some(id) if self.modes.contains_key(&id) => id,
                    Some(_) => return Err("unknown custom mode".into()),
                    None => (MODES..MAX_MODES)
                        .find(|id| !self.modes.contains_key(id))
                        .ok_or("custom mode limit reached")?,
                };
                if self
                    .modes
                    .iter()
                    .any(|(&other, m)| other != id && m.name == mode.name)
                {
                    return Err("duplicate mode name".into());
                }
                self.modes.insert(id, mode);
            }
            Request::ModeDel(id) => {
                self.modes.remove(&id).ok_or("unknown custom mode")?;
                if self.settings.mode == id {
                    self.settings.mode = 1;
                }
                self.rules.retain(|rule| rule.mode != id);
            }
            Request::RuleAdd { app, mode } => {
                rules::validate_app(&app)?;
                let id = rules::builtin_id(&mode)
                    .or_else(|| mode.parse().ok())
                    .filter(|&id| self.has_mode(id))
                    .ok_or("unknown mode")?;
                let kind = rules::app_kind(&app);
                if let Some(rule) = self
                    .rules
                    .iter_mut()
                    .find(|r| r.app().eq_ignore_ascii_case(&app))
                {
                    *rule = Rule { kind, mode: id };
                } else {
                    if self.rules.len() >= 64 {
                        return Err("rule limit reached".into());
                    }
                    self.rules.push(Rule { kind, mode: id });
                }
            }
            Request::RuleDel(app) => {
                self.rules.retain(|r| !r.app().eq_ignore_ascii_case(&app));
            }
            Request::RuleMove { app, up } => {
                rules::validate_app(&app)?;
                let mut matches = self
                    .rules
                    .iter()
                    .enumerate()
                    .filter(|(_, rule)| rule.app().eq_ignore_ascii_case(&app));
                let (index, _) = matches.next().ok_or("unknown rule")?;
                if matches.next().is_some() {
                    return Err("ambiguous rule".into());
                }
                let target = if up {
                    index.checked_sub(1)
                } else {
                    Some(index + 1).filter(|&i| i < self.rules.len())
                }
                .ok_or("rule is already at the edge")?;
                self.rules.swap(index, target);
            }
            Request::BatteryRule(limit) => self.battery = limit,
            _ => {}
        }
        Ok(())
    }

    pub fn list_reply(&self, req: &Request) -> Option<String> {
        match req {
            Request::Modes => Some(format!(
                "ok modes {}",
                modes_text(&self.modes).replace('\n', "|")
            )),
            Request::Rules => Some(format!(
                "ok rules {}{}",
                rules::battery_word(self.battery),
                self.rules
                    .iter()
                    .map(|r| format!(" {}:{}", encode(r.app()), r.mode))
                    .collect::<String>()
            )),
            _ => None,
        }
    }
}

pub fn parse_modes_reply(line: &str) -> Result<CustomModes, String> {
    parse_modes(
        &line
            .trim_end_matches('\n')
            .strip_prefix("ok modes ")
            .ok_or("invalid modes reply")?
            .replace('|', "\n"),
    )
}

pub fn parse_rules_reply(line: &str) -> Result<(Vec<Rule>, u8), String> {
    let mut words = line.split_ascii_whitespace();
    if words.next() != Some("ok") || words.next() != Some("rules") {
        return Err("invalid rules reply".into());
    }
    let battery = rules::parse_battery(words.next().unwrap_or_default())?;
    let rules = words
        .map(|w| {
            let (app, mode) = w.rsplit_once(':').ok_or("invalid rule")?;
            let app = decode(app)?;
            rules::validate_app(&app)?;
            Ok(Rule {
                kind: rules::app_kind(&app),
                mode: mode.parse().map_err(|_| "invalid mode")?,
            })
        })
        .collect::<Result<_, String>>()?;
    Ok((rules, battery))
}

#[cfg(test)]
mod configuration_tests {
    use super::*;
    use crate::{Controller, Load};

    fn mode() -> CustomMode {
        CustomMode {
            name: "Quiet work % #".into(),
            icon: "🌙".into(),
            points: vec![(40, 0), (60, 10), (100, 25)],
        }
    }

    #[test]
    fn new_commands_round_trip_and_reject_invalid_fields() {
        for req in [
            Request::Modes,
            Request::Rules,
            Request::ModeSave {
                id: None,
                mode: mode(),
            },
            Request::ModeSave {
                id: Some(5),
                mode: mode(),
            },
            Request::ModeDel(12),
            Request::RuleAdd {
                app: "my-app".into(),
                mode: "render".into(),
            },
            Request::RuleAdd {
                app: "my-app".into(),
                mode: "5".into(),
            },
            Request::RuleDel("my-app".into()),
            Request::RuleMove {
                app: "my-app".into(),
                up: true,
            },
            Request::RuleMove {
                app: "my-app".into(),
                up: false,
            },
            Request::BatteryRule(100),
            Request::BatteryRule(30),
            Request::BatteryRule(0),
        ] {
            assert_eq!(Request::parse(&req.to_string()), Ok(req));
        }
        for bad in [
            "modes extra",
            "rules extra",
            "mode-del id=4",
            "mode-del id=13",
            "mode-del id=5 id=6",
            "mode-save name=x icon= points=40:0",
            "mode-save name=x icon=a points=40:0,60:10",
            "mode-save name=x icon=🌙🌙 points=40:0,60:10",
            "mode-save name=x icon=1️ points=40:0,60:10",
            "mode-save name=x icon=🌙‍ points=40:0,60:10",
            "mode-save name=x icon= points=40:0,40:10",
            "mode-save name=x icon= points=29:0,60:10",
            "mode-save name=x icon= points=40:50,60:10",
            "mode-save name=x icon= points=40:0,60:101",
            "mode-save name=x%0A icon= points=40:0,60:10",
            "mode-save name=x%0D icon= points=40:0,60:10",
            "mode-save name=x%00 icon= points=40:0,60:10",
            "mode-save name=x%C2%85 icon= points=40:0,60:10",
            "mode-save name=x%E2%80%A8 icon= points=40:0,60:10",
            "mode-save name=x%3D icon= points=40:0,60:10",
            "mode-save name=%FF icon= points=40:0,60:10",
            "mode-save name=x icon= points=40:0,60:10 extra=1",
            "rule-add app=x mode=invalid",
            "rule-add app=x mode=13",
            "rule-add app=%0A mode=1",
            "rule-add app=%23 mode=quiet",
            "rule-add app=../etc mode=2",
            "rule-add app=%2Fetc mode=2",
            "rule-add app=my%20app mode=2",
            "rule-del app=%GG",
            "rule-del app=@battery",
            "rule-del app=",
            "rule-move app=../etc direction=up",
            "rule-move app=x direction=sideways",
            "rule-move app=x",
            "rule-move app=x direction=up direction=down",
            "rule-move app=x direction=up extra=1",
            "battery-rule maybe",
            "battery-rule 0",
            "battery-rule 100",
            "battery-rule on extra",
        ] {
            assert!(Request::parse(bad).is_err(), "{bad}");
        }
        assert!(Request::parse(&format!("rule-del app={}", "x".repeat(256))).is_err());
    }

    #[test]
    fn rule_priority_changes_the_first_match() {
        let mut data = Configuration::default();
        data.settings.auto = true;
        let procs = [
            rules::ProcInfo {
                comm: "obs".into(),
                steam: false,
            },
            rules::ProcInfo {
                comm: "game".into(),
                steam: true,
            },
        ];
        assert_eq!(data.decide(&procs, Some(true), None).0, 3);
        for _ in 0..2 {
            data.execute(Request::RuleMove {
                app: "steam-game".into(),
                up: true,
            })
            .unwrap();
        }
        assert_eq!(
            data.decide(&procs, Some(true), None),
            (2, "app:steam-game".into())
        );
        let mut duplicate = data.rules[4].clone();
        duplicate.mode = 0;
        data.rules.push(duplicate);
        let before = data.rules.clone();
        assert!(
            data.execute(Request::RuleMove {
                app: "steam-game".into(),
                up: true
            })
            .is_err()
        );
        assert_eq!(data.rules, before);
    }

    #[test]
    fn mode_curve_emergency_and_persistence() {
        let custom = mode();
        assert_eq!(custom.curve().unwrap().boost_at(50.0), 5);
        let mut controller = Controller::new(custom.config().unwrap(), 45.0);
        assert_eq!(
            controller.step_with(1.0, 95.0, Load::default()).boost,
            Some(100)
        );
        let mut data = Configuration::default();
        assert!(data.execute(Request::parse("set mode=5").unwrap()).is_err());
        data.execute(Request::ModeSave {
            id: None,
            mode: custom.clone(),
        })
        .unwrap();
        let reply = data.list_reply(&Request::Modes).unwrap();
        assert_eq!(parse_modes_reply(&reply).unwrap(), data.modes);
        assert_eq!(parse_modes(&modes_text(&data.modes)).unwrap(), data.modes);
        data.execute(Request::parse("set mode=5").unwrap()).unwrap();
        data.execute(Request::parse("rule-add app=my-app mode=5").unwrap())
            .unwrap();
        data.execute(Request::BatteryRule(0)).unwrap();
        let rules_text = rules::save_file(&data.rules, data.battery, &data.modes);
        let (parsed, battery, errors) = rules::parse_file(&rules_text, &data.modes);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!((parsed, battery), (data.rules.clone(), 0));
        assert_eq!(
            parse_rules_reply(&data.list_reply(&Request::Rules).unwrap()).unwrap(),
            (data.rules.clone(), 0)
        );
        assert_eq!(data.decide(&[], Some(false), None), (5, String::new()));
        data.execute(Request::ModeDel(5)).unwrap();
        assert_eq!(data.settings.mode, 1);
        assert_eq!(data.rules, rules::default_rules());
        assert!(data.modes.is_empty());
    }

    #[test]
    fn limits_and_stable_ids() {
        let mut data = Configuration::default();
        for i in 0..8 {
            let mut custom = mode();
            custom.name = format!("Mode {i}");
            data.execute(Request::ModeSave {
                id: None,
                mode: custom,
            })
            .unwrap();
        }
        assert!(
            data.execute(Request::ModeSave {
                id: None,
                mode: mode()
            })
            .is_err()
        );
        data.execute(Request::parse("set mode=12").unwrap())
            .unwrap();
        data.execute(Request::ModeDel(5)).unwrap();
        assert_eq!(data.settings.mode, 12);
        assert_eq!(data.modes[&12].name, "Mode 7");
        for i in data.rules.len()..64 {
            data.execute(Request::RuleAdd {
                app: format!("app{i}"),
                mode: "1".into(),
            })
            .unwrap();
        }
        assert!(
            data.execute(Request::RuleAdd {
                app: "too-many".into(),
                mode: "1".into()
            })
            .is_err()
        );
        data.execute(Request::RuleDel("app63".into())).unwrap();
        assert_eq!(data.rules.len(), 63);
    }
}

#[cfg(test)]
mod property_tests {
    use super::*;

    fn next(seed: &mut u64) -> usize {
        *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (*seed >> 32) as usize
    }

    fn bytes(seed: &mut u64) -> Vec<u8> {
        let len = next(seed) % 320;
        (0..len).map(|_| next(seed) as u8).collect()
    }

    fn request_round_trip(line: &str) {
        if let Ok(request) = Request::parse(line) {
            assert_eq!(
                Request::parse(&request.to_string()),
                Ok(request),
                "{line:?}"
            );
        }
    }

    #[test]
    fn generated_request_bytes_and_escaped_fields() {
        let mut seed = 42;
        let templates = [
            "get",
            "set mode=",
            "charge start=50 stop=",
            "kbd level=",
            "power preset=",
            "rule-add app=",
            "mode-save name=",
            "history range=",
        ];
        for _ in 0..10000 {
            let raw = bytes(&mut seed);
            if let Ok(line) = std::str::from_utf8(&raw) {
                request_round_trip(line);
            }
            let lossy = String::from_utf8_lossy(&raw);
            request_round_trip(&lossy);
            let token = encode(&lossy);
            assert_eq!(decode(&token).unwrap(), lossy);
            request_round_trip(&format!(
                "{}{}",
                templates[next(&mut seed) % templates.len()],
                token
            ));
            request_round_trip(&format!("mode-save name={token} icon= points=40:0,60:10"));
            request_round_trip(&format!("rule-add app={token} mode=1"));
            let _ = decode(&lossy);
        }
    }

    #[test]
    fn battery_rule_can_wait_for_a_low_charge() {
        let mut data = Configuration::default();
        let battery = (4, "battery".to_string());
        let chosen = (1, String::new());
        assert_eq!(data.decide(&[], Some(false), Some(90)), battery);
        assert_eq!(data.decide(&[], Some(false), None), battery);
        data.execute(Request::parse("battery-rule 30").unwrap())
            .unwrap();
        for (ac, charge, expected) in [
            (Some(false), Some(31), &chosen),
            (Some(false), Some(30), &battery),
            (Some(false), Some(0), &battery),
            (Some(false), None, &chosen),
            (Some(true), Some(10), &chosen),
            (None, Some(10), &chosen),
        ] {
            assert_eq!(&data.decide(&[], ac, charge), expected, "{ac:?} {charge:?}");
        }
        let game = [rules::ProcInfo {
            comm: "gamescope".into(),
            steam: false,
        }];
        assert_eq!(data.decide(&game, Some(false), Some(10)).0, 2);
        let reply = data.list_reply(&Request::Rules).unwrap();
        assert_eq!(parse_rules_reply(&reply).unwrap().1, 30);
        config_round_trip(&data.modes, "@battery = 30\n");
        data.execute(Request::BatteryRule(0)).unwrap();
        assert_eq!(data.decide(&[], Some(false), Some(0)), chosen);
    }

    fn config_round_trip(modes: &CustomModes, input: &str) {
        let (parsed, battery, _) = rules::parse_file(input, modes);
        let saved = rules::save_file(&parsed, battery, modes);
        let (again, again_battery, errors) = rules::parse_file(&saved, modes);
        assert!(errors.is_empty(), "{saved:?}: {errors:?}");
        assert_eq!((again, again_battery), (parsed, battery));
    }

    #[test]
    fn generated_stored_modes_and_rules_round_trip() {
        let mut seed = 123456;
        let alphabet = [
            'a', ' ', '#', '|', '%', ':', '/', '\\', 'é', '🌙', '\u{a0}', '\n', '=', '\u{2028}',
            '\0',
        ];
        let mut accepted = 0;
        for _ in 0..5000 {
            let raw = bytes(&mut seed);
            let text = String::from_utf8_lossy(&raw);
            if let Ok(parsed) = parse_modes(&text) {
                assert_eq!(parse_modes(&modes_text(&parsed)), Ok(parsed));
            }
            let name: String = (0..1 + next(&mut seed) % 24)
                .map(|_| alphabet[next(&mut seed) % alphabet.len()])
                .collect();
            let line = format!(
                "mode-save id=5 name={} icon=🌙 points=40:0,60:10",
                encode(&name)
            );
            let modes = match parse_modes(&line) {
                Ok(modes) => {
                    accepted += 1;
                    assert_eq!(parse_modes(&modes_text(&modes)), Ok(modes.clone()));
                    modes
                }
                Err(_) => CustomModes::new(),
            };
            config_round_trip(&modes, &text);
            config_round_trip(
                &modes,
                &format!(
                    "@battery = off\napp = custom:{}\n{} = balanced\n",
                    encode(&name),
                    text
                ),
            );
        }
        assert!(
            accepted > 100,
            "generator must exercise valid persisted records"
        );
    }
}
