//! KScreen mode ids are output-specific and may distinguish rates that round to the same Hz.
use super::{Mode, ModeDetails, Panel};

#[cfg(not(test))]
pub(super) fn available() -> bool {
    use std::os::unix::fs::PermissionsExt;
    is_kde(&std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default())
        && std::env::var_os("PATH").is_some_and(|path| {
            std::env::split_paths(&path).any(|dir| {
                dir.join("kscreen-doctor")
                    .metadata()
                    .is_ok_and(|entry| entry.is_file() && entry.permissions().mode() & 0o111 != 0)
            })
        })
}

fn is_kde(desktop: &str) -> bool {
    desktop.to_ascii_uppercase().contains("KDE")
}

fn strip_ansi(text: &str) -> String {
    let mut clean = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for code in chars.by_ref() {
                if ('@'..='~').contains(&code) {
                    break;
                }
            }
        } else {
            clean.push(c);
        }
    }
    clean
}

// The connector and mode id are dot-delimited components of the KScreen command.
fn valid_component(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

fn parse_mode(text: &str) -> Option<(Mode, bool)> {
    let (id, info) = text.split_once(':')?;
    if !valid_component(id) {
        return None;
    }
    let (resolution, rate) = info.split_once('@')?;
    let (width, height) = resolution.split_once('x')?;
    let current = rate.contains('*');
    let hz: f64 = rate.trim_end_matches(['*', '!']).parse().ok()?;
    let millihz = (hz * 1000.0).round();
    if !(2000.0..=u32::MAX as f64).contains(&millihz) {
        return None;
    }
    Some((
        Mode::kde(
            width.parse().ok()?,
            height.parse().ok()?,
            id.into(),
            millihz as u32,
        ),
        current,
    ))
}

fn parse_output(header: &str, body: &[&str]) -> Result<Option<Panel>, String> {
    let (header, inline_modes) = header
        .split_once("Modes:")
        .map_or((header, None), |(header, modes)| (header, Some(modes)));
    let mut fields = header.split_whitespace();
    let _number = fields.next();
    let Some(name) = fields.next() else {
        return Ok(None);
    };
    let header_fields: Vec<_> = fields.collect();
    let has = |flag| header_fields.contains(&flag) || body.contains(&flag);
    if !has("enabled")
        || !has("connected")
        || has("disabled")
        || has("disconnected")
        || !(has("Panel")
            || ["eDP", "LVDS", "DSI"]
                .iter()
                .any(|prefix| name.starts_with(prefix)))
    {
        return Ok(None);
    }
    if !valid_component(name) {
        return Err("Invalid internal output name".into());
    }
    let uuid = header_fields
        .first()
        .filter(|id| !matches!(**id, "enabled" | "connected" | "Panel"))
        .copied()
        .unwrap_or_default();
    let id = format!("kde:{name}:{uuid}");
    let modes_text = inline_modes
        .or_else(|| body.iter().find_map(|line| line.strip_prefix("Modes:")))
        .ok_or("Internal output has no modes")?;
    let mut modes: Vec<_> = modes_text
        .split_whitespace()
        .take_while(|word| !word.ends_with(':'))
        .map(parse_mode)
        .collect::<Option<_>>()
        .ok_or("Invalid KScreen mode list")?;
    let mut active = modes.iter().filter(|(_, current)| *current);
    let mode = active
        .next()
        .ok_or("No current internal output mode")?
        .0
        .clone();
    if active.next().is_some() {
        return Err("Multiple current internal output modes".into());
    }
    modes.retain(|(candidate, _)| candidate.width == mode.width && candidate.height == mode.height);
    // Prefer the highest exact frequency when two advertised modes share a nominal rate.
    modes.sort_by_key(|(mode, _)| match mode.details {
        ModeDetails::Kde { millihz, .. } => std::cmp::Reverse(millihz),
        _ => unreachable!(),
    });
    Ok(Some(Panel {
        id,
        #[cfg(not(test))]
        name: name.into(),
        mode,
        modes: modes.into_iter().map(|(mode, _)| mode).collect(),
    }))
}

fn parse_panel(text: &str) -> Result<Option<Panel>, String> {
    let clean = strip_ansi(text);
    let mut lines = clean.lines().map(str::trim).peekable();
    let mut panel = None;
    while let Some(line) = lines.next() {
        let Some(header) = line.strip_prefix("Output:") else {
            continue;
        };
        let mut body = Vec::new();
        while lines
            .peek()
            .is_some_and(|line| !line.starts_with("Output:"))
        {
            body.push(lines.next().unwrap());
        }
        if let Some(candidate) = parse_output(header, &body)? {
            if panel.is_some() {
                return Ok(None);
            }
            panel = Some(candidate);
        }
    }
    Ok(panel)
}

#[cfg(not(test))]
fn doctor(arg: &str) -> Result<String, String> {
    let output = std::process::Command::new("kscreen-doctor")
        .arg(arg)
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| format!("kscreen-doctor: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "kscreen-doctor: {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    String::from_utf8(output.stdout).map_err(|e| e.to_string())
}

#[cfg(not(test))]
pub(super) fn panel() -> Result<Option<Panel>, String> {
    if !available() {
        return Err("Internal display refresh rates require KDE Plasma and kscreen-doctor".into());
    }
    parse_panel(&doctor("-o")?)
}

#[cfg(not(test))]
pub(super) fn apply(expected: &Panel, mode: &Mode) -> Result<(), String> {
    let current = panel()?.ok_or("Internal display is no longer active")?;
    if current.id != expected.id || current.mode != expected.mode || !current.modes.contains(mode) {
        return Err("The display mode changed before the refresh-rate update".into());
    }
    let ModeDetails::Kde { id, .. } = &mode.details else {
        return Err("Invalid KScreen target mode".into());
    };
    doctor(&format!("output.{}.mode.{id}", current.name))?;
    let actual = panel()?.ok_or("Internal display is no longer active")?;
    if actual.id != current.id || actual.mode != *mode {
        return Err("KScreen did not report the requested display mode".into());
    }
    Ok(())
}

#[cfg(not(test))]
pub(super) fn print_modes() {
    match panel() {
        Ok(Some(panel)) => {
            println!("Internal panel: {} ({})", panel.name, panel.id);
            println!("Current mode: {}", describe(&panel.mode));
            for mode in &panel.modes {
                println!("  {}", describe(mode));
            }
            println!("Available rates (Hz): {:?}", panel.rates());
        }
        Ok(None) => println!("No independently active internal panel"),
        Err(e) => println!("Could not query internal panel: {e}"),
    }
}

#[cfg(not(test))]
fn describe(mode: &Mode) -> String {
    let ModeDetails::Kde { id, millihz } = &mode.details else {
        unreachable!()
    };
    format!(
        "{id}: {}x{} @ {:.3} Hz",
        mode.width,
        mode.height,
        f64::from(*millihz) / 1000.0
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display::{Change, Controller, rate_pair};
    use crate::preferences::Preferences;

    const PANEL_60: &str = "Output: 3 eDP-1 569ea823-752f-4d69-995e-3c427b01c490
        enabled
        connected
        priority 1
        Panel
        Modes:  73:1920x1200@60.00*!  74:1920x1200@48.00  75:1920x1080@60.00
        Geometry: 0,0 1920x1200
        Scale: 1
        Rotation: 1";
    const PANEL_165: &str = "Output: 1 eDP-1-1 enabled connected Panel Modes:  1:1920x1080@164.99*!  2:1920x1080@60.00  3:1920x1080@59.94  4:1280x720@120.00 Geometry: 0,0 1920x1080 Scale: 1 Rotation: 1";
    const EXTERNAL: &str = "Output: 4 HDMI-A-1 de9cd2e2-0706-4567-95b3-abcfbb2dc00b
        enabled
        connected
        priority 2
        HDMI
        Modes:  72:2560x1440@144.00*!  73:2560x1440@60.00
        Geometry: 1920,0 2560x1440";

    #[test]
    fn desktop_detection_and_ansi_colours() {
        assert!(is_kde("KDE"));
        assert!(is_kde("Plasma:KDE"));
        assert!(!is_kde("GNOME"));
        assert!(!is_kde(""));
        let colored = PANEL_60
            .replace("Output:", "\x1b[01;33mOutput:\x1b[0m")
            .replace("enabled", "\x1b[32menabled\x1b[0m")
            .replace("*!", "\x1b[1m*!\x1b[0m");
        assert_eq!(strip_ansi(&colored), PANEL_60);
        let panel = parse_panel(&colored).unwrap().unwrap();
        assert_eq!(panel.id, "kde:eDP-1:569ea823-752f-4d69-995e-3c427b01c490");
        assert_eq!(panel.mode, Mode::kde(1920, 1200, "73".into(), 60000));
        assert_eq!(panel.rates(), vec![48, 60]);
        assert_eq!(rate_pair(&panel.rates()), Some((48, 60)));
        assert_eq!(
            panel.target(Some(false), None),
            Some(Mode::kde(1920, 1200, "74".into(), 48000))
        );
    }

    #[test]
    fn current_resolution_and_only_active_internal_output() {
        let text = format!("{EXTERNAL}\n{PANEL_165}");
        let panel = parse_panel(&text).unwrap().unwrap();
        assert_eq!(panel.rates(), vec![60, 165]);
        assert_eq!(panel.mode, Mode::kde(1920, 1080, "1".into(), 164990));
        assert_eq!(
            panel.target(Some(false), None),
            Some(Mode::kde(1920, 1080, "2".into(), 60000))
        );
        assert!(parse_panel(EXTERNAL).unwrap().is_none());
        for inactive in [
            PANEL_60.replace("enabled", "disabled"),
            PANEL_60.replace("connected", "disconnected"),
        ] {
            assert!(
                parse_panel(&format!("{inactive}\n{EXTERNAL}"))
                    .unwrap()
                    .is_none()
            );
        }
        assert!(
            parse_panel(&format!("{PANEL_60}\n{PANEL_165}"))
                .unwrap()
                .is_none()
        );
        for name in ["LVDS-1", "DSI-1", "eDP-2"] {
            let text = PANEL_60.replace("eDP-1", name).replace("Panel", "Unknown");
            assert!(parse_panel(&text).unwrap().is_some());
        }
        assert!(
            parse_panel(&PANEL_60.replace("eDP-1", "Internal-1"))
                .unwrap()
                .is_some()
        );
        assert!(parse_panel(&PANEL_60.replace("*!", "!")).is_err());
    }

    #[test]
    fn exact_mode_ownership_round_trips_and_rejects_manual_changes() {
        let panel = parse_panel(PANEL_165).unwrap().unwrap();
        let original = panel.mode.clone();
        let mut controller = Controller {
            fake: Some(panel),
            ..Controller::default()
        };
        let mut prefs = Preferences {
            lower_refresh: true,
            ..Preferences::default()
        };
        controller.update(&mut prefs, Some(false), true);
        let change = prefs.refresh_change.clone().unwrap();
        assert_eq!(change.replaced, original);
        assert_eq!(change.mode, Mode::kde(1920, 1080, "2".into(), 60000));
        assert_eq!(Change::parse(&change.encode()), Some(change.clone()));
        prefs.refresh_change = Change::parse(&change.encode());
        let mut restarted = Controller {
            fake: controller.fake,
            ..Controller::default()
        };
        restarted.restore_owned(&mut prefs).unwrap();
        assert_eq!(restarted.fake.as_ref().unwrap().mode, original);
        assert!(prefs.refresh_change.is_none());
        restarted.update(&mut prefs, Some(false), true);
        let manual = Mode::kde(1920, 1080, "3".into(), 59940);
        restarted.fake.as_mut().unwrap().mode = manual.clone();
        assert!(restarted.update(&mut prefs, Some(true), false).paused);
        assert!(prefs.refresh_change.is_none());
        assert_eq!(restarted.fake.as_ref().unwrap().mode, manual);
    }

    #[test]
    fn restore_needs_the_original_mode_id_even_at_the_same_nominal_rate() {
        let panel = parse_panel(PANEL_165).unwrap().unwrap();
        let mut controller = Controller {
            fake: Some(panel),
            ..Controller::default()
        };
        let mut prefs = Preferences {
            lower_refresh: true,
            ..Preferences::default()
        };
        controller.update(&mut prefs, Some(false), true);
        let change = prefs.refresh_change.clone();
        controller
            .fake
            .as_mut()
            .unwrap()
            .modes
            .retain(|mode| mode.rate != 165);
        controller
            .fake
            .as_mut()
            .unwrap()
            .modes
            .push(Mode::kde(1920, 1080, "9".into(), 164990));
        assert!(controller.restore_owned(&mut prefs).is_err());
        assert_eq!(prefs.refresh_change, change);
        assert_eq!(controller.mock_rate(), 60);
    }
}
