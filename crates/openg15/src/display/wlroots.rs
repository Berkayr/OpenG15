//! Sway's `swaymsg -t get_outputs` and `wlr-randr --json`, used on Hyprland.
//! Both tools change only the mode; scale, position, transform and adaptive sync stay as they are.
use super::linux::{internal, valid_component};
use super::{Desktop, Mode, Panel};
use serde_json::Value;

pub(super) fn parse_sway(text: &str) -> Result<Option<Panel>, String> {
    panel(text, Desktop::Sway, "active", 1.0, |output, modes| {
        let current = parse_mode(Desktop::Sway, &output["current_mode"], 1.0)?;
        // A custom mode is not advertised, so it could not be restored.
        modes.contains(&current).then_some(current)
    })
}

pub(super) fn parse_wlr_randr(text: &str) -> Result<Option<Panel>, String> {
    panel(
        text,
        Desktop::Hyprland,
        "enabled",
        1000.0,
        |output, modes| {
            let index = output["modes"]
                .as_array()?
                .iter()
                .position(|mode| mode["current"] == true)?;
            modes.get(index).cloned()
        },
    )
}

/// `unit` converts the tool's refresh rates to millihertz.
fn parse_mode(desktop: Desktop, mode: &Value, unit: f64) -> Option<Mode> {
    let size = |key: &str| mode[key].as_u64().and_then(|value| value.try_into().ok());
    let (width, height): (u32, u32) = (size("width")?, size("height")?);
    let millihz = (mode["refresh"].as_f64()? * unit).round();
    let id = format!("{width}x{height}@{:.3}Hz", millihz / 1000.0);
    (0.0..=u32::MAX as f64)
        .contains(&millihz)
        .then(|| Mode::linux(desktop, width, height, id, millihz as u32))
}

fn panel(
    text: &str,
    desktop: Desktop,
    active: &str,
    unit: f64,
    current: impl Fn(&Value, &[Mode]) -> Option<Mode>,
) -> Result<Option<Panel>, String> {
    let outputs: Vec<Value> = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let mut internal = outputs
        .iter()
        .filter(|output| output[active] == true && output["name"].as_str().is_some_and(internal));
    let (Some(output), None) = (internal.next(), internal.next()) else {
        return Ok(None);
    };
    let text = |key: &str| output[key].as_str().unwrap_or_default();
    let name = text("name");
    if !valid_component(name) {
        return Err("Invalid internal output name".into());
    }
    let modes: Vec<_> = output["modes"]
        .as_array()
        .and_then(|modes| {
            modes
                .iter()
                .map(|mode| parse_mode(desktop, mode, unit))
                .collect()
        })
        .ok_or("Invalid mode list")?;
    let id = format!(
        "{}:{name}:{} {} {}",
        desktop.name(),
        text("make"),
        text("model"),
        text("serial")
    );
    Ok(current(output, &modes).map(|mode| Panel::linux(name, id, mode, modes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SWAY: &str = include_str!("../../tests/samples/sway.json");
    const WLR_RANDR: &str = include_str!("../../tests/samples/wlr-randr.json");

    #[test]
    fn real_formats_give_the_internal_panel_at_its_resolution() {
        for (desktop, panel) in [
            (Desktop::Sway, parse_sway(SWAY)),
            (Desktop::Hyprland, parse_wlr_randr(WLR_RANDR)),
        ] {
            let panel = panel.unwrap().unwrap();
            let mode = |rate: &str, millihz| {
                Mode::linux(desktop, 1920, 1080, format!("1920x1080@{rate}Hz"), millihz)
            };
            assert_eq!(panel.mode, mode("165.004", 165_004));
            assert_eq!(
                panel.modes,
                [mode("165.004", 165_004), mode("60.001", 60_001)]
            );
            assert_eq!(panel.rates(), [60, 165]);
            assert!(
                panel
                    .id
                    .starts_with(&format!("{}:eDP-1:BOE 0x0A9B", desktop.name()))
            );
        }
    }

    #[test]
    fn panels_that_cannot_be_switched_safely_are_left_alone() {
        let sway = |change: fn(&mut Value)| {
            let mut outputs: Value = serde_json::from_str(SWAY).unwrap();
            change(&mut outputs);
            parse_sway(&outputs.to_string())
        };
        assert_eq!(
            sway(|outputs| outputs[0]["active"] = false.into()),
            Ok(None)
        );
        assert_eq!(sway(|outputs| outputs[0]["name"] = "DP-1".into()), Ok(None));
        // A custom mode is missing from the advertised list.
        assert_eq!(
            sway(|outputs| outputs[0]["current_mode"]["refresh"] = 100_000.into()),
            Ok(None)
        );
        assert_eq!(
            parse_wlr_randr(&WLR_RANDR.replace("\"current\": true", "\"current\": false")),
            Ok(None)
        );
        // Two internal panels.
        assert_eq!(
            parse_wlr_randr(&WLR_RANDR.replace("HDMI-A-1", "eDP-2")),
            Ok(None)
        );
    }

    #[test]
    fn malformed_replies_and_names_are_rejected() {
        for text in ["", "{}", "[", "null"] {
            assert!(parse_sway(text).is_err(), "{text}");
        }
        assert!(parse_sway(&SWAY.replace("eDP-1", "eDP-1 enable")).is_err());
        assert!(parse_sway(&SWAY.replace("\"width\": 1280", "\"width\": -1")).is_err());
        assert!(parse_wlr_randr(&WLR_RANDR.replace("60.001000", "\"60\"")).is_err());
    }
}
