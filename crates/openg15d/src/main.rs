//! OpenG15 service.
//!
//! - `openg15d status`: one read-only snapshot.
//! - `openg15d run [--dry-run] [--seconds N] [--mode N] [--steady] [--predict]
//!   [--socket PATH] [--state PATH] [--rules PATH]`: the fan controller loop. With `--dry-run`
//!   nothing is written; decisions are only logged, so it can run next to
//!   another fan tool for comparison. `--mode` picks a mode curve (0 Silent,
//!   1 Balanced, 2 Gaming, 3 Render, 4 Battery). `--steady` and `--predict` turn on the
//!   optional hold behaviours (see `controller.rs`). Without these flags the
//!   choice saved in the state file is used.
//!
//! While running, the UI changes mode and options over a Unix socket
//! (protocol in `openg15_core::ipc`); the choice is saved to the state file.

mod automatic;
#[cfg(windows)]
mod service_windows;
mod transport;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use openg15_core::backend::Backend;
use openg15_core::ipc::{self, Live, Settings};
#[cfg(not(windows))]
use openg15_core::linux::{LinuxBackend as Hardware, Rapl, nvidia_awake};
use openg15_core::rules::{self, Rule};
#[cfg(windows)]
use openg15_core::windows::WindowsBackend as Hardware;
use openg15_core::{Action, Controller, ControllerConfig, Load, Mode};

const TICK: Duration = Duration::from_secs(2);
const SCAN_INTERVAL: Duration = Duration::from_secs(5);
#[cfg(not(windows))]
const RULES: &str = "/etc/openg15/rules";
#[cfg(not(windows))]
const STATE: &str = "/var/lib/openg15/settings";
#[cfg(windows)]
const RULES: &str = r"C:\ProgramData\OpenG15\rules";
#[cfg(windows)]
const STATE: &str = r"C:\ProgramData\OpenG15\settings";
#[cfg(not(windows))]
const SIGINT: i32 = 2;
#[cfg(not(windows))]
const SIGTERM: i32 = 15;

static STOP: AtomicBool = AtomicBool::new(false);

#[cfg(not(windows))]
unsafe extern "C" {
    fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
}

#[cfg(not(windows))]
extern "C" fn on_signal(_: i32) {
    STOP.store(true, Ordering::SeqCst);
}

fn detect(trace: bool) -> io::Result<Hardware> {
    #[cfg(not(windows))]
    {
        let _ = trace;
        Hardware::detect(Path::new("/"))
    }
    #[cfg(windows)]
    Hardware::detect(trace)
}

fn status() -> io::Result<()> {
    let b = detect(true)?;
    let s = Backend::snapshot(&b);
    print_snapshot(&s);
    println!("choices {:?}", b.choices());
    Ok(())
}

fn print_snapshot(s: &openg15_core::backend::Snapshot) {
    for r in &s.temps {
        println!("temp  {:<10} {:>5.1} °C", r.label, r.value);
    }
    for r in &s.fans {
        println!("fan   {:<10} {:>5.0} rpm", r.label, r.value);
    }
    println!("profile {:?}  boost {:?}", s.profile, s.boost);
}

fn apply(b: &impl Backend, a: Action, dry: bool) -> io::Result<()> {
    if dry {
        return Ok(());
    }
    #[cfg(windows)]
    if a.profile == Some(openg15_core::ThermalProfile::Balanced) && a.boost == Some(0) {
        return b.restore_defaults();
    }
    if let Some(p) = a.profile
        && let Err(e) = b.set_profile(p)
    {
        eprintln!("openg15d: set profile {p:?}: {e}");
        if cfg!(windows) {
            return Err(e);
        }
    }
    if let Some(v) = a.boost
        && let Err(e) = b.set_boost(v)
    {
        eprintln!("openg15d: set boost {v}: {e}");
        if cfg!(windows) {
            return Err(e);
        }
    }
    Ok(())
}

struct Restore<'a, B: Backend> {
    backend: &'a B,
    armed: bool,
}

impl<B: Backend> Restore<'_, B> {
    fn restore(&mut self) -> io::Result<()> {
        if self.armed {
            self.backend.restore_defaults()?;
            self.armed = false;
        }
        Ok(())
    }
}

impl<B: Backend> Drop for Restore<'_, B> {
    fn drop(&mut self) {
        if let Err(e) = self.restore() {
            eprintln!("openg15d: restore firmware defaults: {e}");
        }
    }
}

fn config(s: Settings, active: u8) -> ControllerConfig {
    let mut cfg = ControllerConfig::for_mode(usize::from(active));
    cfg.steady = s.steady;
    cfg.predictive = s.predictive;
    cfg
}

/// State shared between the control loop and the socket thread.
struct Shared {
    settings: Settings,
    live: Live,
    changed: bool,
    state: PathBuf,
}

fn save(path: &Path, s: Settings) {
    let tmp = path.with_extension("tmp");
    let r = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&tmp, ipc::save_line(s)))
        .and_then(|()| std::fs::rename(&tmp, path));
    if let Err(e) = r {
        eprintln!("openg15d: save {}: {e}", path.display());
    }
}

fn run(
    dry: bool,
    limit: Option<f64>,
    settings: Settings,
    socket: &Path,
    state: PathBuf,
    rules: &[Rule],
) -> io::Result<()> {
    let b = detect(dry)?;
    #[cfg(not(windows))]
    let mut rapl = Rapl::detect(Path::new("/")).ok();
    #[cfg(not(windows))]
    // SAFETY: the handler only stores to an atomic, which is async-signal-safe.
    unsafe {
        signal(SIGINT, on_signal);
        signal(SIGTERM, on_signal);
    }
    let root = Path::new("/");
    let t0 = Instant::now();
    let mut procs = automatic::scan_processes(root);
    let mut next_scan = SCAN_INTERVAL;
    let mut selection = automatic::Selection::new(rules::decide(
        settings.mode,
        settings.auto,
        rules,
        &procs,
        automatic::on_ac(root),
    ));
    let shared = Arc::new(Mutex::new(Shared {
        settings,
        live: Live {
            active: selection.active,
            why: selection.why.clone(),
            ..Live::default()
        },
        changed: false,
        state,
    }));
    let _listener = if !cfg!(windows) || !dry {
        Some(transport::listen(socket, shared.clone())?)
    } else {
        None
    };
    let mut restore = Restore {
        backend: &b,
        armed: !dry,
    };
    let initial = Backend::snapshot(&b);
    shared
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .live
        .update_readings(&initial);
    if cfg!(windows) && dry {
        print_snapshot(&initial);
        println!(
            "Dry-run: no hardware commands or IPC state writes; CPU package power and GPU activity are unavailable."
        );
    }
    let first = initial.hottest_c().unwrap_or(99.0);
    let mut c = Controller::new(config(settings, selection.active), first);
    #[cfg(not(windows))]
    apply(&b, Controller::release(), dry)?;
    #[cfg(windows)]
    if !dry {
        b.restore_defaults()?;
    }
    println!(
        "openg15d: run{} start {first:.0} °C {settings:?}",
        if dry { " (dry-run)" } else { "" }
    );

    println!("openg15d: active {} ({})", selection.active, selection.why);
    let mut last_log = -60.0;
    while !STOP.load(Ordering::SeqCst) {
        std::thread::sleep(TICK);
        let elapsed = t0.elapsed();
        let now = elapsed.as_secs_f64();
        if STOP.load(Ordering::SeqCst) || limit.is_some_and(|l| now >= l) {
            break;
        }
        if elapsed >= next_scan {
            procs = automatic::scan_processes(root);
            next_scan += SCAN_INTERVAL;
            if next_scan <= elapsed {
                next_scan = elapsed + SCAN_INTERVAL;
            }
        }
        let (settings, changed) = {
            let mut sh = shared.lock().unwrap_or_else(|e| e.into_inner());
            (sh.settings, std::mem::take(&mut sh.changed))
        };
        let previous = selection.active;
        selection.update(
            rules::decide(
                settings.mode,
                settings.auto,
                rules,
                &procs,
                automatic::on_ac(root),
            ),
            settings.auto,
            elapsed,
        );
        if changed || selection.active != previous {
            c.set_config(config(settings, selection.active));
        }
        if selection.active != previous {
            println!("openg15d: active {} ({})", selection.active, selection.why);
        }
        let s = Backend::snapshot(&b);
        // Unreadable sensors count as hot: fail towards more cooling.
        let raw = s.hottest_c().unwrap_or(99.0);
        #[cfg(not(windows))]
        let cpu_w = rapl.as_mut().and_then(|r| r.watts(now));
        #[cfg(not(windows))]
        let load = Load {
            cpu_w,
            gpu_active: nvidia_awake(Path::new("/")) == Some(true),
        };
        #[cfg(windows)]
        let (cpu_w, load) = (None::<f32>, Load::default());
        let a = c.step_with(now, raw, load);
        if cfg!(windows) && dry {
            print_snapshot(&s);
            println!(
                "Dry-run decision: profile={:?}, boost={:?}",
                a.profile, a.boost
            );
        }
        apply(&b, a, dry)?;
        {
            let mut sh = shared.lock().unwrap_or_else(|e| e.into_inner());
            sh.live = Live {
                boost: c.boost(),
                custom: c.mode() == Mode::Custom,
                active: selection.active,
                why: selection.why.clone(),
                ..Live::default()
            };
            sh.live.update_readings(&s);
        }
        if (cfg!(windows) && dry)
            || a.event.is_some()
            || a.profile.is_some()
            || now - last_log >= 60.0
        {
            last_log = now;
            println!(
                "t={now:>6.0}s raw={raw:.0} avg={:.1} mode={:?} boost={} cpu={} gpu={} load={} event={:?}",
                c.smoothed_c(),
                c.mode(),
                c.boost(),
                cpu_w.map_or("-".into(), |w| format!("{w:.1}W")),
                if cfg!(windows) {
                    "-"
                } else if load.gpu_active {
                    "on"
                } else {
                    "off"
                },
                c.load_continues(),
                a.event
            );
        }
    }
    #[cfg(not(windows))]
    {
        apply(&b, Controller::release(), dry)?;
        restore.armed = false;
        let _ = std::fs::remove_file(socket);
    }
    #[cfg(windows)]
    {
        restore.restore()?;
        if let Some(mut listener) = _listener {
            listener.finish()?;
        }
    }
    if cfg!(windows) && dry {
        println!("openg15d: stopped (dry-run; no hardware commands sent)");
        return Ok(());
    }
    println!(
        "openg15d: stopped, firmware balanced restored{}",
        if dry { " (dry-run)" } else { "" }
    );
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(windows)]
    if args.first().is_some_and(|a| a == "service") {
        if let Err(e) = service_windows::dispatch() {
            eprintln!("openg15d: {e}");
            std::process::exit(1);
        }
        return;
    }
    let result = command(&args, true);
    #[cfg(windows)]
    service_windows::foreground_done();
    if let Err(e) = result {
        eprintln!("openg15d: {e}");
        std::process::exit(1);
    }
}

fn command(args: &[String], foreground: bool) -> io::Result<()> {
    #[cfg(not(windows))]
    let _ = foreground;
    let flag = |f: &str| args.iter().any(|a| a == f);
    let value = |f: &str| {
        args.iter()
            .position(|a| a == f)
            .and_then(|i| args.get(i + 1).cloned())
    };
    let dry = flag("--dry-run");
    let limit = value("--seconds").and_then(|v| v.parse().ok());
    let socket = PathBuf::from(value("--socket").unwrap_or_else(|| ipc::SOCKET.into()));
    let state = PathBuf::from(value("--state").unwrap_or_else(|| STATE.into()));
    let mut settings = std::fs::read_to_string(&state)
        .map_or_else(|_| Settings::default(), |t| ipc::load_line(&t));
    if let Some(m) = value("--mode") {
        match m.parse() {
            Ok(m) if m < ipc::MODES => settings.mode = m,
            _ => {
                eprintln!("openg15d: --mode must be 0-{}", ipc::MODES - 1);
                std::process::exit(2);
            }
        }
    }
    settings.steady |= flag("--steady");
    settings.predictive |= flag("--predict");
    match args.first().map(String::as_str) {
        Some("status") => status(),
        Some("run") => {
            let path = PathBuf::from(value("--rules").unwrap_or_else(|| RULES.into()));
            let rules = automatic::load_rules(&path);
            #[cfg(windows)]
            if foreground {
                service_windows::register_console_handler()?;
            }
            run(dry, limit, settings, &socket, state, &rules)
        }
        _ => {
            eprintln!(
                "usage: openg15d status | run [--dry-run] [--seconds N] [--mode 0-4] [--steady] [--predict] [--socket PATH] [--state PATH] [--rules PATH]"
            );
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openg15_core::{ThermalProfile, backend::Snapshot};
    use std::cell::Cell;

    #[derive(Default)]
    struct MockBackend {
        profile: Cell<Option<ThermalProfile>>,
        boost: Cell<Option<u8>>,
    }

    impl Backend for MockBackend {
        fn snapshot(&self) -> Snapshot {
            Snapshot::default()
        }
        fn set_profile(&self, profile: ThermalProfile) -> io::Result<()> {
            self.profile.set(Some(profile));
            Ok(())
        }
        fn set_boost(&self, boost: u8) -> io::Result<()> {
            self.boost.set(Some(boost));
            Ok(())
        }
    }

    #[test]
    fn restores_on_panic_but_never_in_dry_run() {
        let hardware = MockBackend::default();
        for dry in [true, false] {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _restore = Restore {
                    backend: &hardware,
                    armed: !dry,
                };
                panic!("controller panic");
            }));
            assert!(result.is_err());
            assert_eq!(
                hardware.profile.get(),
                (!dry).then_some(ThermalProfile::Balanced)
            );
            assert_eq!(hardware.boost.get(), (!dry).then_some(0));
        }
    }
}
