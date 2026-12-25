//! Automatic mode selection from process names and power source.

pub const PROCESS_SCAN_LIMIT: usize = 16384;
pub const PROCESS_SCAN_TIME: std::time::Duration = std::time::Duration::from_millis(200);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub kind: RuleKind,
    pub mode: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleKind {
    Process(String),
    SteamGame,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcInfo {
    pub comm: String,
    pub steam: bool,
}

pub fn default_rules() -> Vec<Rule> {
    let mut rules = ["blender", "freecad", "resolve", "kdenlive", "obs", "obs64"]
        .into_iter()
        .map(|name| Rule {
            kind: RuleKind::Process(name.into()),
            mode: 3,
        })
        .collect::<Vec<_>>();
    rules.extend([
        Rule {
            kind: RuleKind::SteamGame,
            mode: 2,
        },
        Rule {
            kind: RuleKind::Process("gamescope".into()),
            mode: 2,
        },
    ]);
    rules
}

pub const BUILTIN_NAMES: [&str; 5] = ["quiet", "balanced", "gaming", "render", "battery"];

pub fn builtin_id(name: &str) -> Option<u8> {
    BUILTIN_NAMES
        .iter()
        .position(|&n| n == name)
        .map(|i| i as u8)
}

pub fn validate_app(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > 32
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._+-".contains(&c))
    {
        return Err("invalid process name".into());
    }
    Ok(())
}

pub fn app_kind(name: &str) -> RuleKind {
    if name.eq_ignore_ascii_case("steam-game") {
        RuleKind::SteamGame
    } else {
        RuleKind::Process(name.into())
    }
}

impl Rule {
    pub fn app(&self) -> &str {
        match &self.kind {
            RuleKind::Process(name) => name,
            RuleKind::SteamGame => "steam-game",
        }
    }
}

/// Reads the battery flag: the highest charge at which the battery rule applies, 0 = off.
pub fn parse_battery(word: &str) -> Result<u8, String> {
    match word {
        "on" => Ok(100),
        "off" => Ok(0),
        _ => word
            .parse()
            .ok()
            .filter(|percent| (1..100).contains(percent))
            .ok_or_else(|| "invalid battery flag".into()),
    }
}

pub fn battery_word(limit: u8) -> String {
    match limit {
        0 => "off".into(),
        1..100 => limit.to_string(),
        _ => "on".into(),
    }
}

pub fn parse_rules(text: &str) -> (Vec<Rule>, Vec<String>) {
    let (rules, _, errors) = parse_file(text, &Default::default());
    (rules, errors)
}

pub fn parse_file(text: &str, modes: &crate::ipc::CustomModes) -> (Vec<Rule>, u8, Vec<String>) {
    let mut rules = Vec::new();
    let mut errors = Vec::new();
    let mut battery = 100;
    for (index, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim_ascii();
        if line.is_empty() {
            continue;
        }
        let result = (|| {
            let (app, mode) = line.split_once('=').ok_or("missing '='")?;
            let (app, mode) = (app.trim(), mode.trim_ascii());
            if app == "@battery" {
                battery = parse_battery(mode)?;
                return Ok(());
            }
            validate_app(app)?;
            let id = builtin_id(mode)
                .or_else(|| {
                    let name = crate::ipc::decode(mode.strip_prefix("custom:")?).ok()?;
                    modes
                        .iter()
                        .find(|(_, m)| m.name == name)
                        .map(|(&id, _)| id)
                })
                .ok_or_else(|| format!("unknown mode {mode:?}"))?;
            if rules.len() >= 64 {
                return Err("rule limit reached".into());
            }
            rules.push(Rule {
                kind: app_kind(app),
                mode: id,
            });
            Ok::<_, String>(())
        })();
        if let Err(error) = result {
            errors.push(format!("line {}: {error}", index + 1));
        }
    }
    (rules, battery, errors)
}

pub fn save_file(rules: &[Rule], battery: u8, modes: &crate::ipc::CustomModes) -> String {
    let mut text = format!("@battery = {}\n", battery_word(battery));
    for rule in rules {
        let mode = if let Some(name) = BUILTIN_NAMES.get(rule.mode as usize) {
            name.to_string()
        } else if let Some(mode) = modes.get(&rule.mode) {
            format!("custom:{}", crate::ipc::encode(&mode.name))
        } else {
            continue;
        };
        text.push_str(&format!("{} = {mode}\n", rule.app()));
    }
    text
}

pub fn decide(
    chosen: u8,
    auto: bool,
    rules: &[Rule],
    procs: &[ProcInfo],
    on_ac: Option<bool>,
) -> (u8, String) {
    if !auto {
        return (chosen, String::new());
    }
    for rule in rules {
        match &rule.kind {
            RuleKind::Process(name) => {
                // Linux comm is limited to 15 characters for ordinary process names.
                #[cfg(not(windows))]
                let truncated: String = name.chars().take(15).collect();
                #[cfg(windows)]
                let truncated = name.clone();
                if procs.iter().any(|p| {
                    p.comm.eq_ignore_ascii_case(name) || p.comm.eq_ignore_ascii_case(&truncated)
                }) {
                    return (rule.mode, format!("app:{name}"));
                }
            }
            RuleKind::SteamGame if procs.iter().any(|p| p.steam) => {
                return (rule.mode, "app:steam-game".into());
            }
            RuleKind::SteamGame => {}
        }
    }
    if on_ac == Some(false) {
        return (4, "battery".into());
    }
    (chosen, String::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(comm: &str) -> ProcInfo {
        ProcInfo {
            comm: comm.into(),
            steam: false,
        }
    }

    #[test]
    fn process_name_character_and_length_limits() {
        for name in ["steam-game", "A1._+-", &"a".repeat(32)] {
            assert!(validate_app(name).is_ok());
        }
        for name in ["", "../etc", "with space", "é", "a\\b", &"a".repeat(33)] {
            assert!(validate_app(name).is_err());
        }
    }

    #[test]
    fn defaults_match_each_application() {
        let rules = default_rules();
        assert_eq!(rules.len(), 8);
        for name in ["blender", "freecad", "resolve", "kdenlive", "obs", "obs64"] {
            assert_eq!(
                decide(1, true, &rules, &[process(name)], Some(true)),
                (3, format!("app:{name}"))
            );
        }
        assert_eq!(
            decide(1, true, &rules, &[process("gamescope")], None),
            (2, "app:gamescope".into())
        );
    }

    #[test]
    fn process_matches_case_and_truncation() {
        let (rules, _) = parse_rules("LongProcessName123 = render");
        #[cfg(not(windows))]
        let names = ["longprocessname", "LONGPROCESSNAME123"];
        #[cfg(windows)]
        let names = ["LONGPROCESSNAME123"];
        for name in names {
            assert_eq!(
                decide(1, true, &rules, &[process(name)], None),
                (3, "app:LongProcessName123".into())
            );
        }
        assert_eq!(
            decide(1, true, &rules, &[process("LongProcess")], None),
            (1, String::new())
        );
    }

    #[test]
    fn steam_requires_game_marker() {
        let rules = default_rules();
        let mut reaper = process("reaper");
        assert_eq!(decide(1, true, &rules, &[reaper.clone()], None).0, 1);
        reaper.steam = true;
        assert_eq!(
            decide(2, true, &rules, &[reaper], Some(false)),
            (2, "app:steam-game".into())
        );
    }

    #[test]
    fn parser_keeps_valid_lines_and_reports_errors() {
        let (rules, errors) = parse_rules(
            "# comment\n\n blender = render # inline\nbroken\nfoo = unknown\n= quiet\nsteam-game = gaming\na = quiet\nb = balanced\nc = battery\n",
        );
        assert_eq!(
            rules.iter().map(|r| r.mode).collect::<Vec<_>>(),
            [3, 2, 0, 1, 4]
        );
        assert_eq!(rules[1].kind, RuleKind::SteamGame);
        assert_eq!(errors.len(), 3);
        for (error, line) in errors.iter().zip(4..=6) {
            assert!(error.starts_with(&format!("line {line}:")));
        }
    }

    #[test]
    fn priority_and_auto_off() {
        let rules = default_rules();
        let procs = [process("gamescope"), process("BLENDER")];
        assert_eq!(
            decide(3, true, &rules, &procs, Some(false)),
            (3, "app:blender".into())
        );
        assert_eq!(
            decide(1, true, &rules, &[], Some(false)),
            (4, "battery".into())
        );
        for ac in [Some(true), None] {
            assert_eq!(decide(0, true, &rules, &[], ac), (0, String::new()));
        }
        assert_eq!(
            decide(0, false, &rules, &procs, Some(false)),
            (0, String::new())
        );
        let (custom, _) = parse_rules("gamescope = gaming\nblender = render");
        assert_eq!(
            decide(1, true, &custom, &procs, None),
            (2, "app:gamescope".into())
        );
    }
}
