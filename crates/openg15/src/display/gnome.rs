//! Mutter's org.gnome.Mutter.DisplayConfig D-Bus interface, called with systemd's busctl.
use super::linux::valid_component;
use super::{Desktop, Mode, Panel};
use serde_json::Value;

macro_rules! call {
    ($($arg:expr),*) => {
        [
            "--user",
            "--json=short",
            "--timeout=5",
            // Monitor names are data, not options.
            "--",
            "call",
            "org.gnome.Mutter.DisplayConfig",
            "/org/gnome/Mutter/DisplayConfig",
            "org.gnome.Mutter.DisplayConfig",
            $($arg),*
        ]
    };
}

#[cfg_attr(test, allow(dead_code))]
pub(super) const GET_STATE: [&str; 9] = call!["GetCurrentState"];

struct State {
    serial: Value,
    monitors: Vec<Value>,
    logical: Vec<Value>,
    properties: Value,
}

fn parse(text: &str) -> Result<State, String> {
    let mut reply: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if let Some(Value::Array(data)) = reply.get_mut("data").map(Value::take)
        && let Ok(
            [
                serial,
                Value::Array(monitors),
                Value::Array(logical),
                properties,
            ],
        ) = <[Value; 4]>::try_from(data)
    {
        return Ok(State {
            serial,
            monitors,
            logical,
            properties,
        });
    }
    Err("Unexpected GetCurrentState reply".into())
}

/// The value inside an a{sv} dictionary, or null.
fn property<'a>(properties: &'a Value, key: &str) -> &'a Value {
    &properties[key]["data"]
}

fn current_mode(monitor: &Value) -> Option<&Value> {
    monitor[1]
        .as_array()?
        .iter()
        .find(|mode| *property(&mode[6], "is-current") == true)
}

fn parse_mode(mode: &Value) -> Option<Mode> {
    let id = mode[0].as_str().filter(|id| !id.contains(' '))?;
    let size = |index: usize| mode[index].as_u64().and_then(|value| value.try_into().ok());
    let millihz = (mode[3].as_f64()? * 1000.0).round();
    (0.0..=u32::MAX as f64).contains(&millihz).then(|| {
        Some(Mode::linux(
            Desktop::Gnome,
            size(1)?,
            size(2)?,
            id.into(),
            millihz as u32,
        ))
    })?
}

pub(super) fn parse_panel(text: &str) -> Result<Option<Panel>, String> {
    let state = parse(text)?;
    let mut internal = state.monitors.iter().filter(|monitor| {
        // A mirrored panel shares its logical monitor and is not changed on its own.
        *property(&monitor[2], "is-builtin") == true
            && state.logical.iter().any(|logical| {
                logical[5]
                    .as_array()
                    .is_some_and(|all| *all == [monitor[0].clone()])
            })
    });
    let (Some(monitor), None) = (internal.next(), internal.next()) else {
        return Ok(None);
    };
    let spec: Vec<_> = monitor[0]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let name = *spec.first().ok_or("Internal output has no name")?;
    if !valid_component(name) {
        return Err("Invalid internal output name".into());
    }
    let current = current_mode(monitor).ok_or("No current internal output mode")?;
    // Variable refresh rate and interlacing are separate modes in Mutter.
    let kind = |mode: &Value| {
        (
            *property(&mode[6], "refresh-rate-mode") == "variable",
            *property(&mode[6], "is-interlaced") == true,
        )
    };
    let mode = parse_mode(current).ok_or("Invalid current mode")?;
    let modes = monitor[1]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|mode| kind(mode) == kind(current))
        .filter_map(parse_mode);
    let id = format!("gnome:{}", spec.join(":"));
    Ok(Some(Panel::linux(name, id, mode, modes)))
}

/// ApplyMonitorsConfig replaces the whole layout, so every other setting is sent back unchanged.
pub(super) fn apply_args(text: &str, connector: &str, mode: &str) -> Result<Vec<String>, String> {
    let state = parse(text)?;
    // Method 1 is temporary: persistent changes make GNOME ask for confirmation and revert.
    let mut args: Vec<String> = call![
        "ApplyMonitorsConfig",
        "uua(iiduba(ssa{sv}))a{sv}",
        &state.serial.to_string(),
        "1"
    ]
    .map(String::from)
    .to_vec();
    args.push(state.logical.len().to_string());
    for logical in &state.logical {
        // x, y, scale, transform and primary
        args.extend((0..5).map(|index| logical[index].to_string()));
        let members = logical[5].as_array().ok_or("Invalid logical monitor")?;
        args.push(members.len().to_string());
        for spec in members {
            let monitor = state
                .monitors
                .iter()
                .find(|monitor| monitor[0] == *spec)
                .ok_or("Unknown monitor in the layout")?;
            let name = spec[0].as_str().ok_or("Invalid monitor name")?;
            let id = if name == connector {
                mode
            } else {
                current_mode(monitor)
                    .and_then(|mode| mode[0].as_str())
                    .ok_or("A monitor in the layout has no current mode")?
            };
            args.extend([name.into(), id.into()]);
            push_properties(
                &mut args,
                &monitor[2],
                &[
                    ("is-underscanning", "underscanning", "b"),
                    ("color-mode", "color-mode", "u"),
                    ("rgb-range", "rgb-range", "u"),
                ],
            );
        }
    }
    let leased: Vec<_> = state
        .monitors
        .iter()
        .filter(|monitor| *property(&monitor[2], "is-for-lease") == true)
        .collect();
    let layout = (*property(&state.properties, "supports-changing-layout-mode") == true)
        .then(|| property(&state.properties, "layout-mode"))
        .filter(|mode| !mode.is_null());
    args.push((usize::from(layout.is_some()) + usize::from(!leased.is_empty())).to_string());
    if let Some(mode) = layout {
        args.extend(["layout-mode".into(), "u".into(), mode.to_string()]);
    }
    if !leased.is_empty() {
        args.extend([
            "monitors-for-lease".into(),
            "a(ssss)".into(),
            leased.len().to_string(),
        ]);
        for monitor in leased {
            args.extend((0..4).map(|index| monitor[0][index].as_str().unwrap_or_default().into()));
        }
    }
    Ok(args)
}

/// Appends an a{sv} with the properties that this Mutter version reports.
fn push_properties(args: &mut Vec<String>, current: &Value, names: &[(&str, &str, &str)]) {
    let present: Vec<_> = names
        .iter()
        .map(|(from, to, signature)| (property(current, from), to, signature))
        .filter(|(value, ..)| !value.is_null())
        .collect();
    args.push(present.len().to_string());
    for (value, name, signature) in present {
        args.extend([name.to_string(), signature.to_string(), value.to_string()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MUTTER: &str = include_str!("../../tests/samples/mutter.json");

    fn change(change: fn(&mut Value)) -> String {
        let mut state: Value = serde_json::from_str(MUTTER).unwrap();
        change(&mut state["data"]);
        state.to_string()
    }

    #[test]
    fn panel_keeps_only_modes_of_the_same_kind() {
        let mode = |id: &str, millihz| Mode::linux(Desktop::Gnome, 1920, 1080, id.into(), millihz);
        let panel = parse_panel(MUTTER).unwrap().unwrap();
        assert_eq!(panel.id, "gnome:eDP-1:BOE:0x0a9b:0x00000000");
        assert_eq!(panel.mode, mode("1920x1080@165.004", 165_004));
        assert_eq!(
            panel.modes,
            [
                mode("1920x1080@165.004", 165_004),
                mode("1920x1080@60.001", 60_001)
            ]
        );
        let variable = change(|data| {
            let modes = &mut data[1][0][1];
            let current = modes[0][6]["is-current"].take();
            modes[1][6]["is-current"] = current;
        });
        let panel = parse_panel(&variable).unwrap().unwrap();
        assert_eq!(panel.mode, mode("1920x1080@165.004+vrr", 165_004));
        assert_eq!(panel.modes[1], mode("1920x1080@60.001+vrr", 60_001));
        assert_eq!(panel.modes.len(), 2);
    }

    #[test]
    fn external_disabled_and_mirrored_panels_are_left_alone() {
        for text in [
            change(|data| data[1][0][2]["is-builtin"]["data"] = false.into()),
            change(|data| data[2] = Value::Array(vec![data[2][1].clone()])),
            change(|data| {
                let external = data[2][1][5][0].clone();
                data[2][0][5].as_array_mut().unwrap().push(external);
            }),
        ] {
            assert_eq!(parse_panel(&text), Ok(None));
        }
    }

    #[test]
    fn applying_sends_every_other_setting_back_unchanged() {
        let args = apply_args(MUTTER, "eDP-1", "1920x1080@60.001").unwrap();
        let expected = [
            // Temporary change to configuration 7.
            &["7", "1"][..],
            &["2"],
            &["1920", "0", "1.3333333730697632", "1", "true", "1"],
            &["eDP-1", "1920x1080@60.001"],
            &["2", "color-mode", "u", "1", "rgb-range", "u", "1"],
            &["0", "0", "1.0", "0", "false", "1"],
            &["HDMI-1", "1920x1080@120.000"],
            &["3", "underscanning", "b", "false"],
            &["color-mode", "u", "0", "rgb-range", "u", "2"],
            &["2", "layout-mode", "u", "1"],
            &["monitors-for-lease", "a(ssss)", "1"],
            &["DP-3", "VRV", "Headset", "7"],
        ]
        .concat();
        assert_eq!(args[..8], GET_STATE[..8]);
        assert_eq!(
            args[8..10],
            ["ApplyMonitorsConfig", "uua(iiduba(ssa{sv}))a{sv}"]
        );
        assert_eq!(args[10..], expected);
        // Mutter refuses a layout mode it cannot change.
        let fixed = change(|data| {
            data[3]["supports-changing-layout-mode"]["data"] = false.into();
            data[1][2][2]["is-for-lease"]["data"] = false.into();
        });
        let args = apply_args(&fixed, "eDP-1", "1920x1080@60.001").unwrap();
        assert_eq!(args.last().unwrap(), "0");
        assert!(!args.contains(&"layout-mode".into()));
    }

    #[test]
    fn malformed_replies_and_names_are_rejected() {
        for text in [
            "",
            "{}",
            "[]",
            r#"{"data":[1,[],[]]}"#,
            r#"{"data":[1,2,3,4]}"#,
        ] {
            assert!(parse_panel(text).is_err(), "{text}");
            assert!(apply_args(text, "eDP-1", "mode").is_err(), "{text}");
        }
        assert!(parse_panel(&MUTTER.replace("eDP-1", "eDP-1 x")).is_err());
        let unknown = change(|data| data[2][0][5][0][3] = "other".into());
        assert!(apply_args(&unknown, "eDP-1", "mode").is_err());
    }
}
