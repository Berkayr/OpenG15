use openg15_core::features::Command;
use openg15_core::ipc::{self, CustomModes, GpuReadings, GpuState, Live, Request, Settings};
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

fn format_gpu(gpu: &GpuReadings) -> String {
    match gpu.state {
        GpuState::None => String::new(),
        GpuState::Sleep => "GPU details: asleep\n".into(),
        GpuState::Unknown => "GPU details: unavailable\n".into(),
        GpuState::On => {
            let power = gpu.power_mw.map_or("unavailable".into(), |mw| {
                format!("{:.1} W", f64::from(mw) / 1000.0)
            });
            let clock = gpu
                .clock_mhz
                .map_or("unavailable".into(), |mhz| format!("{mhz} MHz"));
            let vram = gpu.vram.map_or("unavailable".into(), |(used, total)| {
                format!("{used}/{total} MiB")
            });
            let util = gpu
                .util
                .map_or("unavailable".into(), |util| format!("{util}%"));
            let apps = match gpu.apps.as_deref() {
                None => "unavailable".into(),
                Some([]) => "none reported".into(),
                Some(apps) => apps.join(", "),
            };
            let partial = if gpu.apps_partial {
                " (partial list)"
            } else {
                ""
            };
            let mut text = format!(
                "GPU power: {power}\nGPU core clock: {clock}\nGPU VRAM: {vram}\nGPU utilisation: {util}\nGPU apps: {apps}{partial}\n"
            );
            if let Some(limit) = gpu.enforced_limit_mw {
                text.push_str(&format!(
                    "GPU power limit: {:.1} W",
                    f64::from(limit) / 1000.0
                ));
                if let Some(max) = gpu.max_limit_mw {
                    text.push_str(&format!(" (maximum {:.1} W)", f64::from(max) / 1000.0));
                }
                text.push('\n');
            }
            if gpu.low_power_lock {
                text.push_str("GPU power may be locked to laptop mode. Use the original 240 W Dell adapter on the barrel port.\n");
            }
            text
        }
    }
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
    if !live.unsupported
        && let Ok(line) = ipc::request_line(socket, Request::Gpu)
        && let Ok(gpu) = GpuReadings::parse(&line)
    {
        print!("{}", format_gpu(&gpu));
    }
    Ok(())
}

pub fn history(socket: &Path, range: ipc::HistoryRange) -> io::Result<()> {
    let line = ipc::request_line(socket, Request::History(range))?;
    let reply = ipc::HistoryReply::parse(&line).map_err(io::Error::other)?;
    println!(
        "History {} (bucket start, Unix seconds; {} min per bucket)",
        range,
        range.bucket_seconds() / 60
    );
    println!("Time         CPU min/avg/max °C  GPU avg °C  GPU asleep  CPU W    Fan rpm");
    let display = |v: Option<u16>| v.map_or("-".into(), |v| v.to_string());
    let start = reply.end.saturating_sub(range.seconds());
    for p in reply.points {
        let cpu = p.cpu.map_or("-".into(), |[a, b, c]| format!("{a}/{b}/{c}"));
        let watts = p
            .watts10
            .map_or("-".into(), |w| format!("{:.1}", f32::from(w) / 10.0));
        println!(
            "{:<12} {:<19} {:<11} {:>3}%        {:<8} {}",
            start + u64::from(p.index) * range.bucket_seconds(),
            cpu,
            display(p.gpu.map(|t| t[1])),
            p.asleep_percent,
            watts,
            display(p.rpm)
        );
    }
    println!(
        "Cooling: {}",
        match reply.cooling {
            None => "not enough data".into(),
            Some(0) => "normal".into(),
            Some(rise) => format!("getting worse (+{rise} °C at equal power)"),
        }
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gpu_format_keeps_units_and_apps() {
        let gpu = GpuReadings::parse("ok gpu state=on power=12500 clock=2100 vram=800/8188 util=17 apps=my%20game,blender partial=0").unwrap();
        assert_eq!(
            format_gpu(&gpu),
            "GPU power: 12.5 W\nGPU core clock: 2100 MHz\nGPU VRAM: 800/8188 MiB\nGPU utilisation: 17%\nGPU apps: my game, blender\n"
        );
        assert!(format_gpu(&GpuReadings::default()).is_empty());
        assert_eq!(
            format_gpu(&GpuReadings {
                state: GpuState::Sleep,
                ..Default::default()
            }),
            "GPU details: asleep\n"
        );
    }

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
