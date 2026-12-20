use openg15_core::features::Command;
use openg15_core::ipc::{self, CustomModes, Live, Request, Settings};
use std::{io, path::Path};

fn mode_name(id: u8, modes: &CustomModes) -> String {
    let name = ["Silent", "Balanced", "Gaming", "Render / 3D", "Battery"]
        .get(id as usize)
        .copied()
        .or_else(|| modes.get(&id).map(|mode| mode.name.as_str()))
        .unwrap_or("Custom mode");
    format!("{name} ({id})")
}

fn format_status(
    settings: Settings,
    live: &Live,
    modes: &CustomModes,
    info: Option<&str>,
) -> String {
    if live.unsupported {
        return format!("Hardware unsupported: {}\n", live.why);
    }
    let reading = |value: Option<u32>, unit: &str| {
        value.map_or("unavailable".into(), |v| format!("{v} {unit}"))
    };
    let why = match live.why.as_str() {
        "" => "user choice".into(),
        "battery" => "running on battery".into(),
        "gmode" => "G-Mode".into(),
        "app:steam-game" => "a Steam game is running".into(),
        reason => reason
            .strip_prefix("app:")
            .map_or_else(|| reason.to_owned(), |app| format!("{app} is running")),
    };
    let mut status = format!(
        "Mode: {}\nSmart: {}\nActive mode: {} ({why})\nCPU: {}\nGPU: {}\nFan: {}\n",
        mode_name(settings.mode, modes),
        if settings.auto { "on" } else { "off" },
        mode_name(live.active, modes),
        reading(live.cpu, "°C"),
        if live.gpu_asleep {
            "asleep".into()
        } else {
            reading(live.gpu, "°C")
        },
        reading(live.rpm, "rpm")
    );
    if !live.conflict.is_empty() {
        status.push_str(&format!("Other fan controller: {}\n", live.conflict));
    }
    if let Some(info) = info.and_then(|line| line.trim().strip_prefix("ok info")) {
        status.push_str(&format!("Features:{info}\n"));
    }
    status
}

pub fn get(socket: &Path) -> io::Result<()> {
    let line = ipc::request_line(socket, Request::Get).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("service is not running or reachable: {e}"),
        )
    })?;
    let (settings, live) = ipc::parse_reply(&line).map_err(io::Error::other)?;
    let modes = if settings.mode >= ipc::MODES || live.active >= ipc::MODES {
        ipc::request_line(socket, Request::Modes)
            .ok()
            .and_then(|line| ipc::parse_modes_reply(&line).ok())
            .unwrap_or_default()
    } else {
        CustomModes::new()
    };
    let info = ipc::request_line(socket, Request::Feature(Command::Info)).ok();
    print!(
        "{}",
        format_status(settings, &live, &modes, info.as_deref())
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn status_format_includes_readings_and_optional_features() {
        let (_, live) =
            ipc::parse_reply("ok mode=1 active=3 why=app:blender cpu=52 rpm=0 conflict=nbfc")
                .unwrap();
        assert_eq!(
            format_status(
                Settings::default(),
                &live,
                &CustomModes::new(),
                Some("ok info level=1\n")
            ),
            "Mode: Balanced (1)\nSmart: on\nActive mode: Render / 3D (3) (blender is running)\nCPU: 52 °C\nGPU: unavailable\nFan: 0 rpm\nOther fan controller: nbfc\nFeatures: level=1\n"
        );
        assert!(
            !format_status(
                Settings::default(),
                &Live::default(),
                &CustomModes::new(),
                Some("err unsupported")
            )
            .contains("Features:")
        );
    }
}
