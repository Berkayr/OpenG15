//! Portable text copy of the mode choice, custom modes and Smart rules.
//!
//! The first line is [`HEADER`]. The rest reuses the service's own file formats: a `set` line,
//! `mode-save` records and the rules file. Hardware settings such as the charge limit are not
//! included because they depend on the machine.

use crate::ipc::{self, Configuration, CustomModes, Request};
use crate::rules::{self, BUILTIN_NAMES, Rule};

pub const HEADER: &str = "# OpenG15 settings, version 1";
/// Far above the largest possible file (8 modes and 64 rules).
pub const MAX_BYTES: usize = 64 * 1024;

pub fn export(data: &Configuration) -> String {
    let mut text = format!("{HEADER}\n{}", ipc::save_line(data.settings));
    for line in ipc::modes_text(&data.modes).lines() {
        text.push_str(line);
        text.push('\n');
    }
    text + &rules::save_file(&data.rules, data.battery, &data.modes)
}

/// Rejects the whole file on any invalid line, so an import never applies half of it.
pub fn parse(text: &str) -> Result<Configuration, String> {
    let mut lines = text.lines();
    if lines.next().map(str::trim_end) != Some(HEADER) {
        return Err("not an OpenG15 settings file of a supported version".into());
    }
    let (mut set, mut modes, mut rules_text) = (None, Vec::new(), String::new());
    for line in lines {
        // Rule lines are `app = mode`, so an app called `set` cannot match these prefixes.
        if line.starts_with("set mode=") {
            if set.replace(line).is_some() {
                return Err("duplicate set line".into());
            }
        } else if line.starts_with("mode-save id=") {
            modes.push(line);
        } else {
            rules_text.push_str(line);
            rules_text.push('\n');
        }
    }
    let modes = ipc::parse_modes(&modes.join("\n"))?;
    let (rules, battery, errors) = rules::parse_file(&rules_text, &modes);
    if let Some(error) = errors.first() {
        // The line numbers count rule lines only.
        let reason = error.split_once(": ").map_or(error.as_str(), |(_, e)| e);
        return Err(format!("invalid rule: {reason}"));
    }
    let mut data = Configuration {
        modes,
        rules,
        battery,
        ..Configuration::default()
    };
    data.execute(Request::parse(set.ok_or("missing set line")?)?)?;
    Ok(data)
}

/// The service requests that turn `current` into `wanted`, checked before any is sent.
///
/// Custom modes are matched by name: the same name is replaced, others are added, and modes
/// missing from `wanted` stay. Rules, their order and the options are replaced.
pub fn plan(current: &Configuration, wanted: &Configuration) -> Result<Vec<Request>, String> {
    let mut next = current.clone();
    let mut requests = Vec::new();
    let mut send = |next: &mut Configuration, request: Request| {
        next.execute(request.clone())?;
        requests.push(request);
        Ok::<_, String>(())
    };
    let find = |modes: &CustomModes, name: &str| {
        modes
            .iter()
            .find(|(_, m)| m.name == name)
            .map(|(&id, _)| id)
    };
    for mode in wanted.modes.values() {
        let id = find(&next.modes, &mode.name);
        if id.is_none_or(|id| next.modes[&id] != *mode) {
            let mode = mode.clone();
            send(&mut next, Request::ModeSave { id, mode })?;
        }
    }
    // Slot numbers can differ between the two sides.
    let slot = |modes: &CustomModes, id: u8| {
        wanted
            .modes
            .get(&id)
            .and_then(|mode| find(modes, &mode.name))
            .unwrap_or(id)
    };
    let mut target: Vec<Rule> = Vec::new();
    for rule in &wanted.rules {
        // The first match wins, so a repeated app in a hand-written file has no effect.
        if !target
            .iter()
            .any(|r| r.app().eq_ignore_ascii_case(rule.app()))
        {
            let mode = slot(&next.modes, rule.mode);
            target.push(Rule {
                mode,
                ..rule.clone()
            });
        }
    }
    if next.rules != target {
        for rule in next.rules.clone() {
            send(&mut next, Request::RuleDel(rule.app().into()))?;
        }
        for rule in &target {
            let mode = BUILTIN_NAMES
                .get(usize::from(rule.mode))
                .map_or_else(|| rule.mode.to_string(), |&name| name.into());
            let app = rule.app().into();
            send(&mut next, Request::RuleAdd { app, mode })?;
        }
    }
    if next.battery != wanted.battery {
        send(&mut next, Request::BatteryRule(wanted.battery))?;
    }
    let settings = ipc::Settings {
        mode: slot(&next.modes, wanted.settings.mode),
        ..wanted.settings
    };
    if next.settings != settings {
        let request = Request::Set {
            mode: Some(settings.mode),
            steady: Some(settings.steady),
            predictive: Some(settings.predictive),
            auto: Some(settings.auto),
        };
        send(&mut next, request)?;
    }
    Ok(requests)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn configure(lines: &[&str]) -> Configuration {
        let mut data = Configuration::default();
        for line in lines {
            data.execute(Request::parse(line).unwrap()).unwrap();
        }
        data
    }

    fn import(current: &Configuration, wanted: &Configuration) -> Configuration {
        let mut data = current.clone();
        for request in plan(current, wanted).unwrap() {
            let line = request.to_string();
            assert!(line.len() < ipc::MAX_LINE_BYTES, "{line}");
            data.execute(Request::parse(&line).unwrap()).unwrap();
        }
        data
    }

    fn sample() -> Configuration {
        configure(&[
            "mode-save name=Quiet%20work%20%23%3A icon=🌙 points=40:0,60:10",
            "mode-save name=Loud icon= points=30:0,50:40,70:100",
            "rule-add app=set mode=6",
            "rule-add app=mode-save mode=quiet",
            "rule-move app=set direction=up",
            "rule-del app=obs",
            "battery-rule off",
            "set mode=5 steady=1 predict=1 auto=0",
        ])
    }

    #[test]
    fn export_round_trips() {
        for data in [Configuration::default(), sample()] {
            let text = export(&data);
            assert!(text.len() < MAX_BYTES);
            assert_eq!(parse(&text).unwrap(), data);
            assert_eq!(parse(&text.replace('\n', "\r\n")).unwrap(), data);
            assert!(plan(&data, &data).unwrap().is_empty());
        }
    }

    #[test]
    fn invalid_files_are_rejected_as_a_whole() {
        let text = export(&sample());
        for bad in [
            String::new(),
            text.replacen("version 1", "version 2", 1),
            text.replacen("set mode=5", "set mode=9", 1),
            text.replacen("set mode=5 steady=1 predict=1 auto=0\n", "", 1),
            text.replacen("60:10", "60:101", 1),
            text.replacen("id=6 name=Loud", "id=5 name=Loud", 1),
            text.replacen("custom:Loud", "custom:Missing", 1),
            format!("{text}../etc = gaming\n"),
            format!("{text}set mode=1\n"),
        ] {
            assert_ne!(bad, text);
            assert!(parse(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn import_into_a_new_installation_restores_everything() {
        let wanted = sample();
        assert_eq!(import(&Configuration::default(), &wanted), wanted);
    }

    #[test]
    fn import_matches_modes_by_name_and_keeps_others() {
        let current = configure(&[
            "mode-save name=Mine icon= points=40:0,60:10",
            "mode-save name=Loud icon= points=40:0,60:20",
            "rule-add app=game mode=5",
        ]);
        let wanted = sample();
        let result = import(&current, &wanted);
        // Slots: Mine 5, Loud 6 (replaced), the new mode 7.
        assert_eq!(result.modes[&5], current.modes[&5]);
        assert_eq!(result.modes[&6], wanted.modes[&6]);
        assert_eq!(result.modes[&7], wanted.modes[&5]);
        assert_eq!(result.settings.mode, 7);
        assert_eq!(result.battery, 0);
        let rules = |data: &Configuration| rules::save_file(&data.rules, data.battery, &data.modes);
        assert_eq!(rules(&result), rules(&wanted));
    }

    #[test]
    fn import_that_cannot_fit_sends_nothing() {
        let names: Vec<String> = (0..7)
            .map(|i| format!("mode-save name=M{i} icon= points=40:0,60:10"))
            .collect();
        let current = configure(&names.iter().map(String::as_str).collect::<Vec<_>>());
        assert!(plan(&current, &sample()).unwrap_err().contains("limit"));
    }

    #[test]
    fn repeated_apps_in_a_hand_written_file_keep_the_first_rule() {
        let default = Configuration::default();
        let mut repeated = default.clone();
        repeated.rules.push(Rule {
            mode: 0,
            ..repeated.rules[0].clone()
        });
        assert!(plan(&default, &repeated).unwrap().is_empty());
        assert_eq!(import(&repeated, &default), default);
    }
}
