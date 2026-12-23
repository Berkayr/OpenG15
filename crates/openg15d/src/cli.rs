use openg15_core::features::Command;
use openg15_core::ipc::{self, CustomModes, GpuReadings, GpuState, Live, Request, Settings};
use std::fmt::Write as _;
use std::io::Write as _;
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

/// Writes CLI output; a closed pipe (`openg15d get | head`) is not an error.
fn write_stdout(text: &str) -> io::Result<()> {
    match io::stdout().lock().write_all(text.as_bytes()) {
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => result,
    }
}

#[cfg(target_os = "linux")]
fn local_time(seconds: u64) -> Option<String> {
    let seconds = libc::time_t::try_from(seconds).ok()?;
    // SAFETY: localtime_r writes a tm to the supplied storage on success.
    unsafe {
        let mut time = std::mem::MaybeUninit::<libc::tm>::uninit();
        if libc::localtime_r(&seconds, time.as_mut_ptr()).is_null() {
            return None;
        }
        let time = time.assume_init();
        Some(format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            i64::from(time.tm_year) + 1900,
            time.tm_mon + 1,
            time.tm_mday,
            time.tm_hour,
            time.tm_min
        ))
    }
}

#[cfg(windows)]
fn local_time(seconds: u64) -> Option<String> {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTimeEx};

    // FILETIME counts 100 ns intervals since 1601-01-01 UTC.
    let ticks = seconds
        .checked_add(11_644_473_600)?
        .checked_mul(10_000_000)?;
    let file_time = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    // SAFETY: all pointers refer to initialized structures; None selects the local time zone.
    unsafe {
        FileTimeToSystemTime(&file_time, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTimeEx(None, &utc, &mut local).ok()?;
    }
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute
    ))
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
