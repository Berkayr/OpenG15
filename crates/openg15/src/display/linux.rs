//! Reads and changes the internal panel with the running desktop's own command-line tool.
use super::Desktop;
#[cfg(not(test))]
use super::{Mode, ModeDetails, Panel, gnome, kde, wlroots};

/// eDP, LVDS and DSI connectors are only used for built-in panels.
pub(super) fn internal(connector: &str) -> bool {
    ["eDP", "LVDS", "DSI"]
        .iter()
        .any(|prefix| connector.starts_with(prefix))
}

/// Connector and mode names become parts of a command.
pub(super) fn valid_component(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

/// Sway started from a console may leave XDG_CURRENT_DESKTOP unset, but always sets SWAYSOCK.
fn desktop(current: &str, sway_socket: bool) -> Option<Desktop> {
    current
        .split(':')
        .find_map(Desktop::parse)
        .or(sway_socket.then_some(Desktop::Sway))
}

#[cfg(not(test))]
fn detect() -> Option<Desktop> {
    desktop(
        &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
        std::env::var_os("SWAYSOCK").is_some(),
    )
}

#[cfg(not(test))]
fn tool(desktop: Desktop) -> &'static str {
    match desktop {
        Desktop::Kde => "kscreen-doctor",
        Desktop::Gnome => "busctl",
        // Hyprland's own `keyword monitor` is gone in 0.57 and resets VRR and colour settings.
        Desktop::Hyprland => "wlr-randr",
        Desktop::Sway => "swaymsg",
    }
}

#[cfg(not(test))]
pub(super) fn available() -> bool {
    use std::os::unix::fs::PermissionsExt;
    detect().is_some_and(|desktop| {
        std::env::var_os("PATH").is_some_and(|path| {
            std::env::split_paths(&path).any(|dir| {
                dir.join(tool(desktop))
                    .metadata()
                    .is_ok_and(|entry| entry.is_file() && entry.permissions().mode() & 0o111 != 0)
            })
        })
    })
}

#[cfg(not(test))]
fn run<S: AsRef<std::ffi::OsStr>>(
    desktop: Desktop,
    args: impl IntoIterator<Item = S>,
) -> Result<String, String> {
    let tool = tool(desktop);
    let output = std::process::Command::new(tool)
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| format!("{tool}: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "{tool}: {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    String::from_utf8(output.stdout).map_err(|e| e.to_string())
}

#[cfg(not(test))]
pub(super) fn panel() -> Result<Option<Panel>, String> {
    let desktop = detect()
        .filter(|_| available())
        .ok_or("Internal display refresh rates require KDE Plasma with kscreen-doctor, GNOME, Hyprland with wlr-randr, or Sway")?;
    match desktop {
        Desktop::Kde => kde::parse_panel(&run(desktop, ["-o"])?),
        Desktop::Gnome => gnome::parse_panel(&run(desktop, gnome::GET_STATE)?),
        Desktop::Hyprland => wlroots::parse_wlr_randr(&run(desktop, ["--json"])?),
        Desktop::Sway => wlroots::parse_sway(&run(desktop, ["-r", "-t", "get_outputs"])?),
    }
}

#[cfg(not(test))]
pub(super) fn apply(expected: &Panel, mode: &Mode) -> Result<(), String> {
    let current = panel()?.ok_or("Internal display is no longer active")?;
    if current.id != expected.id || current.mode != expected.mode || !current.modes.contains(mode) {
        return Err("The display mode changed before the refresh-rate update".into());
    }
    let ModeDetails::Linux { desktop, id, .. } = &mode.details else {
        return Err("Invalid target mode".into());
    };
    let (desktop, name, id) = (*desktop, current.name.as_str(), id.as_str());
    match desktop {
        Desktop::Kde => run(desktop, [format!("output.{name}.mode.{id}")]),
        Desktop::Gnome => {
            let state = run(desktop, gnome::GET_STATE)?;
            run(desktop, gnome::apply_args(&state, name, id)?)
        }
        Desktop::Hyprland => run(desktop, ["--output", name, "--mode", id]),
        Desktop::Sway => run(desktop, ["--", "output", name, "mode", id]),
    }?;
    // Sway answers before it switches the mode.
    for _ in 0..20 {
        let actual = panel()?.ok_or("Internal display is no longer active")?;
        if actual.id == current.id && actual.mode == *mode {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Err("The desktop did not report the requested display mode".into())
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
    let ModeDetails::Linux { id, millihz, .. } = &mode.details else {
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

    #[test]
    fn desktop_detection() {
        for (current, sway_socket, expected) in [
            ("KDE", false, Some(Desktop::Kde)),
            ("Plasma:KDE", false, Some(Desktop::Kde)),
            ("GNOME", false, Some(Desktop::Gnome)),
            ("ubuntu:GNOME", false, Some(Desktop::Gnome)),
            ("Hyprland", false, Some(Desktop::Hyprland)),
            ("sway:wlroots", true, Some(Desktop::Sway)),
            ("", true, Some(Desktop::Sway)),
            // A stale socket left in the user manager must not win over the running desktop.
            ("GNOME", true, Some(Desktop::Gnome)),
            ("XFCE", false, None),
            ("", false, None),
        ] {
            assert_eq!(desktop(current, sway_socket), expected, "{current}");
        }
    }
}
