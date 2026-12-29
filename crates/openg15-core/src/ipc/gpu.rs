//! Bounded GPU telemetry reply shared by the daemon, CLI and UI.

use super::{MAX_REPLY_BYTES, decode, encode};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum GpuState {
    #[default]
    None,
    Sleep,
    On,
    Unknown,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct GpuReadings {
    pub state: GpuState,
    pub power_mw: Option<u32>,
    pub enforced_limit_mw: Option<u32>,
    pub default_limit_mw: Option<u32>,
    pub max_limit_mw: Option<u32>,
    pub low_power_lock: bool,
    pub clock_event_reasons: Option<u64>,
    pub clock_mhz: Option<u32>,
    /// Used and total MiB.
    pub vram: Option<(u64, u64)>,
    pub util: Option<u32>,
    /// None means unavailable; an empty vector means no reported processes.
    pub apps: Option<Vec<String>>,
    pub apps_partial: bool,
}

pub fn valid_process_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['/', '\\']) && !name.chars().any(char::is_control)
}

impl GpuReadings {
    pub fn reply(&self) -> String {
        let state = match self.state {
            GpuState::None => "none",
            GpuState::Sleep => "sleep",
            GpuState::On => "on",
            GpuState::Unknown => "unknown",
        };
        let mut line = format!("ok gpu state={state}");
        if self.state != GpuState::On {
            return line;
        }
        let value = |n: Option<u32>| n.map_or("-".into(), |n| n.to_string());
        let vram = self
            .vram
            .map_or("-".into(), |(used, total)| format!("{used}/{total}"));
        line.push_str(&format!(
            " power={} limit={} defaultlimit={} maxlimit={} lowpower={} clockreasons={} clock={} vram={vram} util={} apps=",
            value(self.power_mw),
            value(self.enforced_limit_mw),
            value(self.default_limit_mw),
            value(self.max_limit_mw),
            u8::from(self.low_power_lock),
            self.clock_event_reasons.map_or("-".into(), |n| n.to_string()),
            value(self.clock_mhz),
            value(self.util)
        ));
        let mut partial = self.apps_partial;
        if let Some(apps) = &self.apps {
            let mut first = true;
            for app in apps {
                if !valid_process_name(app) {
                    partial = true;
                    continue;
                }
                let encoded = if app == "-" {
                    "%2D".into()
                } else {
                    encode(app).replace(',', "%2C")
                };
                // Leave room for a separator, partial flag and newline.
                if line.len() + encoded.len() + 20 >= MAX_REPLY_BYTES {
                    partial = true;
                    break;
                }
                if !first {
                    line.push(',');
                }
                line.push_str(&encoded);
                first = false;
            }
        } else {
            line.push('-');
        }
        line.push_str(if partial { " partial=1" } else { " partial=0" });
        line
    }

    pub fn parse(line: &str) -> Result<Self, String> {
        let invalid = || "invalid GPU reply".to_owned();
        if line.len() > MAX_REPLY_BYTES {
            return Err(invalid());
        }
        let rest = line
            .trim_end_matches(['\r', '\n'])
            .strip_prefix("ok gpu state=")
            .ok_or_else(invalid)?;
        let mut words = rest.split_ascii_whitespace();
        let state = match words.next() {
            Some("none") => GpuState::None,
            Some("sleep") => GpuState::Sleep,
            Some("on") => GpuState::On,
            Some("unknown") => GpuState::Unknown,
            _ => return Err(invalid()),
        };
        let mut result = Self {
            state,
            ..Self::default()
        };
        if state != GpuState::On {
            return if words.next().is_none() {
                Ok(result)
            } else {
                Err(invalid())
            };
        }
        let mut fields = std::collections::BTreeMap::new();
        for word in words {
            let (key, value) = word.split_once('=').ok_or_else(invalid)?;
            if fields.insert(key, value).is_some() {
                return Err(invalid());
            }
        }
        let number = |key| -> Result<Option<u32>, String> {
            match fields.get(key).copied() {
                Some("-") | None => Ok(None),
                Some(s) => s.parse().map(Some).map_err(|_| invalid()),
            }
        };
        result.power_mw = number("power")?;
        result.enforced_limit_mw = number("limit")?;
        result.default_limit_mw = number("defaultlimit")?;
        result.max_limit_mw = number("maxlimit")?;
        result.clock_event_reasons = match fields.get("clockreasons").copied() {
            None | Some("-") => None,
            Some(s) => Some(s.parse().map_err(|_| invalid())?),
        };
        result.low_power_lock = match fields.get("lowpower").copied() {
            None | Some("0") => false,
            Some("1") => true,
            _ => return Err(invalid()),
        };
        result.clock_mhz = number("clock")?;
        result.util = number("util")?;
        if result.util.is_some_and(|n| n > 100) {
            return Err(invalid());
        }
        if let Some(&v) = fields.get("vram").filter(|&&v| v != "-") {
            let (used, total) = v.split_once('/').ok_or_else(invalid)?;
            let (used, total) = (
                used.parse().map_err(|_| invalid())?,
                total.parse().map_err(|_| invalid())?,
            );
            if total == 0 || used > total {
                return Err(invalid());
            }
            result.vram = Some((used, total));
        }
        match fields.get("apps").copied() {
            None | Some("-") => {}
            Some("") => result.apps = Some(Vec::new()),
            Some(list) => {
                let names = list.split(',').map(decode).collect::<Result<Vec<_>, _>>()?;
                if !names.iter().all(|name| valid_process_name(name)) {
                    return Err(invalid());
                }
                result.apps = Some(names);
            }
        }
        result.apps_partial = match fields.get("partial").copied() {
            None | Some("0") => false,
            Some("1") => true,
            _ => return Err(invalid()),
        };
        Ok(result)
    }
}

/// Apps and their minutes on an awake GPU, most minutes first.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct GpuApps(pub Vec<(String, u16)>);

impl GpuApps {
    pub fn reply(&self) -> String {
        let mut line = "ok gpu-apps".to_owned();
        for (app, minutes) in &self.0 {
            line.push_str(&format!(" {}:{minutes}", encode(app)));
        }
        line
    }

    pub fn parse(line: &str) -> Result<Self, String> {
        let invalid = || "invalid GPU apps reply".to_owned();
        let mut words = line.split_ascii_whitespace();
        if (words.next(), words.next()) != (Some("ok"), Some("gpu-apps")) {
            return Err(invalid());
        }
        words
            .map(|word| {
                let (app, minutes) = word.split_once(':').ok_or_else(invalid)?;
                let app = decode(app)?;
                if !valid_process_name(&app) {
                    return Err(invalid());
                }
                Ok((app, minutes.parse().map_err(|_| invalid())?))
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_minutes_round_trip() {
        for apps in [
            GpuApps::default(),
            GpuApps(vec![("my app: 1%".into(), 200), ("-".into(), 1)]),
        ] {
            assert_eq!(GpuApps::parse(&format!("{}\n", apps.reply())), Ok(apps));
        }
        for bad in [
            "ok gpu",
            "err x",
            "ok gpu-apps a",
            "ok gpu-apps a:x",
            "ok gpu-apps a%2Fb:1",
        ] {
            assert!(GpuApps::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn states_and_escaped_process_names_round_trip() {
        for state in [GpuState::None, GpuState::Sleep, GpuState::Unknown] {
            let gpu = GpuReadings {
                state,
                ..Default::default()
            };
            assert_eq!(GpuReadings::parse(&gpu.reply()), Ok(gpu));
        }
        let gpu = GpuReadings {
            state: GpuState::On,
            power_mw: Some(12543),
            enforced_limit_mw: Some(25000),
            default_limit_mw: Some(115000),
            max_limit_mw: Some(140000),
            low_power_lock: true,
            clock_event_reasons: Some(128),
            clock_mhz: Some(2100),
            vram: Some((800, 8188)),
            util: Some(17),
            apps: Some(vec![
                "a b,%=|:#".into(),
                "日本語\u{a0}app".into(),
                "-".into(),
            ]),
            apps_partial: false,
        };
        let reply = gpu.reply();
        assert!(reply.contains("a%20b%2C%25%3D%7C%3A%23"));
        assert_eq!(GpuReadings::parse(&reply), Ok(gpu));
        for apps in [None, Some(vec![])] {
            let gpu = GpuReadings {
                state: GpuState::On,
                apps,
                ..Default::default()
            };
            assert_eq!(GpuReadings::parse(&gpu.reply()), Ok(gpu));
        }
    }

    #[test]
    fn reply_bound_and_malformed_fields() {
        let gpu = GpuReadings {
            state: GpuState::On,
            apps: Some(vec!["x,% ".repeat(60); 100]),
            ..Default::default()
        };
        let reply = gpu.reply();
        assert!(reply.len() < MAX_REPLY_BYTES);
        let parsed = GpuReadings::parse(&reply).unwrap();
        assert!(parsed.apps_partial);
        assert!(
            parsed
                .apps
                .unwrap()
                .iter()
                .all(|name| name == &"x,% ".repeat(60))
        );
        for line in [
            "err unavailable",
            "ok gpu state=off",
            "ok gpu state=sleep power=11",
            "ok gpu state=on util=101",
            "ok gpu state=on vram=2/1",
            "ok gpu state=on apps=x%0A",
            "ok gpu state=on apps=%2Fbin%2Fx",
            "ok gpu state=on apps=bad%",
            "ok gpu state=on power=1 power=2",
            "ok gpu state=on limit=bad",
            "ok gpu state=on lowpower=2",
        ] {
            assert!(GpuReadings::parse(line).is_err(), "{line}");
        }
    }
}
