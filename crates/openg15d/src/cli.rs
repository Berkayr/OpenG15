use openg15_core::backup;
use openg15_core::features::Command;
use openg15_core::ipc::history::local_time;
use openg15_core::ipc::{
    self, Configuration, CustomModes, GpuReadings, GpuState, Live, Request, Settings,
};
use openg15_core::rules;
use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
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
        let fields = openg15_core::features::fields(info);
        if let Some(count) = fields
            .get("freqconflict")
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|count| *count > 0)
        {
            let noun = if count == 1 { "policy" } else { "policies" };
            let names = fields
                .get("freqconflictpolicies")
                .map_or(String::new(), |names| format!(" ({names})"));
            status.push_str(&format!(
                "CPU frequency: {count} {noun} changed by another writer{names}\n"
            ));
        }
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
    let mut out = format_status(settings, &live, &modes, info.as_deref());
    if !live.unsupported
        && let Ok(line) = ipc::request_line(socket, Request::Gpu)
        && let Ok(gpu) = GpuReadings::parse(&line)
    {
        out.push_str(&format_gpu(&gpu));
    }
    write_stdout(&out)
}

/// One request; an `err` reply becomes an error.
fn ask(socket: &Path, req: Request) -> io::Result<String> {
    let line = ipc::request_line(socket, req).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("service is not running or reachable: {e}"),
        )
    })?;
    match line.trim().strip_prefix("err ") {
        Some(reason) => Err(io::Error::other(reason.to_owned())),
        None => Ok(line),
    }
}

/// Built-in name first, then a custom mode's name, then a mode number.
fn find_mode(name: &str, modes: &CustomModes) -> Option<u8> {
    let word = name.to_lowercase();
    if word == "silent" {
        return Some(0);
    }
    rules::builtin_id(&word)
        .or_else(|| {
            let mut modes = modes.iter();
            modes
                .find(|(_, mode)| mode.name.to_lowercase() == word)
                .map(|(&id, _)| id)
        })
        .or_else(|| {
            name.parse()
                .ok()
                .filter(|id| *id < ipc::MODES || modes.contains_key(id))
        })
}

pub fn set_mode(socket: &Path, name: &str) -> io::Result<()> {
    let modes = ipc::parse_modes_reply(&ask(socket, Request::Modes)?).map_err(io::Error::other)?;
    let id = find_mode(name, &modes)
        .ok_or_else(|| io::Error::other(format!("unknown mode {name:?}")))?;
    let request = Request::Set {
        mode: Some(id),
        steady: None,
        predictive: None,
        auto: None,
    };
    let (settings, _) = ipc::parse_reply(&ask(socket, request)?).map_err(io::Error::other)?;
    let mut out = format!("Mode: {}\n", mode_name(settings.mode, &modes));
    if settings.auto {
        out.push_str("Smart is on, so an app or battery rule can still select another mode.\n");
    }
    write_stdout(&out)
}

/// `on` of `None` toggles the current state.
pub fn set_smart(socket: &Path, on: Option<bool>) -> io::Result<()> {
    let settings = |line: String| {
        ipc::parse_reply(&line)
            .map(|(settings, _)| settings)
            .map_err(io::Error::other)
    };
    let on = match on {
        Some(on) => on,
        None => !settings(ask(socket, Request::Get)?)?.auto,
    };
    let request = Request::Set {
        mode: None,
        steady: None,
        predictive: None,
        auto: Some(on),
    };
    let on = settings(ask(socket, request)?)?.auto;
    write_stdout(if on { "Smart: on\n" } else { "Smart: off\n" })
}

fn configuration(socket: &Path) -> io::Result<Configuration> {
    let (settings, _) = ipc::parse_reply(&ask(socket, Request::Get)?).map_err(io::Error::other)?;
    let modes = ipc::parse_modes_reply(&ask(socket, Request::Modes)?).map_err(io::Error::other)?;
    let (rules, battery) =
        ipc::parse_rules_reply(&ask(socket, Request::Rules)?).map_err(io::Error::other)?;
    Ok(Configuration {
        settings,
        modes,
        rules,
        battery,
    })
}

/// Writes to a new file, or to standard output without one.
pub fn export(socket: &Path, file: Option<&Path>) -> io::Result<()> {
    let text = backup::export(&configuration(socket)?);
    let Some(file) = file else {
        return write_stdout(&text);
    };
    std::fs::File::create_new(file)
        .and_then(|mut out| out.write_all(text.as_bytes()))
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", file.display())))
}

pub fn import(socket: &Path, file: &Path) -> io::Result<()> {
    let mut text = String::new();
    std::fs::File::open(file)
        .and_then(|input| {
            input
                .take(backup::MAX_BYTES as u64 + 1)
                .read_to_string(&mut text)
        })
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", file.display())))?;
    if text.len() > backup::MAX_BYTES {
        return Err(io::Error::other("settings file is too large"));
    }
    let wanted = backup::parse(&text).map_err(io::Error::other)?;
    let requests = backup::plan(&configuration(socket)?, &wanted).map_err(io::Error::other)?;
    if requests.is_empty() {
        return write_stdout("Settings already match the file.\n");
    }
    let total = requests.len();
    for (done, request) in requests.into_iter().enumerate() {
        ask(socket, request).map_err(|e| {
            io::Error::other(format!(
                "stopped after {done} of {total} changes, run the import again: {e}"
            ))
        })?;
        // Stay below the service's request rate limit, which the UI shares.
        std::thread::sleep(std::time::Duration::from_millis(60));
    }
    write_stdout("Settings imported.\n")
}

/// Writes CLI output; a closed pipe (`openg15d get | head`) is not an error.
fn write_stdout(text: &str) -> io::Result<()> {
    match io::stdout().lock().write_all(text.as_bytes()) {
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => result,
    }
}

fn history_csv(reply: &ipc::HistoryReply) -> String {
    let mut out = String::from(
        "bucket_start_unix_s,bucket_duration_s,cpu_min_c,cpu_avg_c,cpu_max_c,gpu_min_c,gpu_avg_c,gpu_max_c,gpu_asleep_percent,cpu_w,fan_rpm\n",
    );
    let start = reply.end.saturating_sub(reply.range.seconds());
    let duration = reply.range.bucket_seconds();
    let temperatures = |band: Option<[u16; 3]>| {
        band.map_or_else(
            || ",,".into(),
            |[min, avg, max]| format!("{min},{avg},{max}"),
        )
    };
    for p in &reply.points {
        let watts = p
            .watts10
            .map_or_else(String::new, |w| format!("{:.1}", f32::from(w) / 10.0));
        let rpm = p.rpm.map_or_else(String::new, |rpm| rpm.to_string());
        let _ = writeln!(
            out,
            "{},{duration},{},{},{},{watts},{rpm}",
            start + u64::from(p.index) * duration,
            temperatures(p.cpu),
            temperatures(p.gpu),
            p.asleep_percent,
        );
    }
    out
}

pub fn history(socket: &Path, range: ipc::HistoryRange, csv: bool) -> io::Result<()> {
    let line = ipc::request_line(socket, Request::History(range))?;
    let reply = ipc::HistoryReply::parse(&line).map_err(io::Error::other)?;
    if reply.range != range {
        return Err(io::Error::other("unexpected history range"));
    }
    if csv {
        return write_stdout(&history_csv(&reply));
    }
    let mut out = String::new();
    let _ = writeln!(
        out,
        "History {} (bucket start, local time; {} min per bucket)",
        range,
        range.bucket_seconds() / 60
    );
    let _ = writeln!(
        out,
        "Time             CPU min/avg/max °C  GPU avg °C  GPU asleep  CPU W    Fan rpm"
    );
    let display = |v: Option<u16>| v.map_or("-".into(), |v| v.to_string());
    let start = reply.end.saturating_sub(range.seconds());
    for p in reply.points {
        let cpu = p.cpu.map_or("-".into(), |[a, b, c]| format!("{a}/{b}/{c}"));
        let watts = p
            .watts10
            .map_or("-".into(), |w| format!("{:.1}", f32::from(w) / 10.0));
        let _ = writeln!(
            out,
            "{:<16} {:<19} {:<11} {:>3}%        {:<8} {}",
            local_time(start + u64::from(p.index) * range.bucket_seconds())
                .unwrap_or_else(|| "unavailable".into()),
            cpu,
            display(p.gpu.map(|t| t[1])),
            p.asleep_percent,
            watts,
            display(p.rpm)
        );
    }
    let _ = writeln!(
        out,
        "Cooling: {}",
        match reply.cooling {
            None => "not enough data".into(),
            Some(0) => "normal".into(),
            Some(rise) => format!("getting worse (+{rise} °C at equal power)"),
        }
    );
    write_stdout(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_local_time_format_and_invalid_timestamp() {
        // Midday UTC keeps the local year and month unchanged in every time zone.
        let time = local_time(1_797_769_800).unwrap();
        assert!(time.starts_with("2026-12-"));
        assert_eq!(time.len(), 16);
        assert_eq!(&time[10..11], " ");
        assert_eq!(&time[13..14], ":");
        assert!(time[11..13].parse::<u8>().unwrap() < 24);
        assert!(time[14..].parse::<u8>().unwrap() < 60);
        assert_eq!(local_time(u64::MAX), None);
    }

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
            format_status(
                Settings::default(),
                &live,
                &CustomModes::new(),
                Some("ok info freqconflict=1")
            )
            .contains("CPU frequency: 1 policy changed by another writer")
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
