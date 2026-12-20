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

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use openg15_core::ipc::{self, Live, Request, Settings};
use openg15_core::linux::{LinuxBackend, Rapl, nvidia_awake};
use openg15_core::rules::{self, Rule};
use openg15_core::{Action, Controller, ControllerConfig, Load, Mode};

const TICK: Duration = Duration::from_secs(2);
const SCAN_INTERVAL: Duration = Duration::from_secs(5);
const RULES: &str = "/etc/openg15/rules";
const STATE: &str = "/var/lib/openg15/settings";
const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;

static STOP: AtomicBool = AtomicBool::new(false);

unsafe extern "C" {
    fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
}

extern "C" fn on_signal(_: i32) {
    STOP.store(true, Ordering::SeqCst);
}

fn detect() -> LinuxBackend {
    LinuxBackend::detect(Path::new("/")).unwrap_or_else(|e| {
        eprintln!("openg15d: Alienware WMI not found: {e}");
        std::process::exit(1);
    })
}

fn status() {
    let b = detect();
    let s = b.snapshot();
    for r in &s.temps {
        println!("temp  {:<10} {:>5.1} °C", r.label, r.value);
    }
    for r in &s.fans {
        println!("fan   {:<10} {:>5.0} rpm", r.label, r.value);
    }
    println!("profile {:?}  boost {:?}", s.profile, s.boost);
    println!("choices {:?}", b.choices());
}

fn apply(b: &LinuxBackend, a: Action, dry: bool) {
    if dry {
        return;
    }
    if let Some(p) = a.profile
        && let Err(e) = b.set_profile(p)
    {
        eprintln!("openg15d: set profile {p:?}: {e}");
    }
    if let Some(v) = a.boost
        && let Err(e) = b.set_boost(v)
    {
        eprintln!("openg15d: set boost {v}: {e}");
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

fn serve_one(stream: UnixStream, shared: &Mutex<Shared>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut line = String::new();
    // A request is one short line; cap it so a client cannot make us buffer a lot.
    BufReader::new((&stream).take(256)).read_line(&mut line)?;
    let answer = match Request::parse(&line) {
        Ok(req) => {
            let mut sh = shared.lock().unwrap_or_else(|e| e.into_inner());
            let before = sh.settings;
            req.apply(&mut sh.settings);
            if sh.settings != before {
                sh.changed = true;
                save(&sh.state, sh.settings);
                println!("openg15d: settings {:?}", sh.settings);
            }
            ipc::reply(sh.settings, &sh.live)
        }
        Err(e) => format!("err {e}"),
    };
    (&stream).write_all(format!("{answer}\n").as_bytes())
}

fn listen(path: &Path, shared: Arc<Mutex<Shared>>) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // A leftover socket from a crash would make bind fail.
    let _ = std::fs::remove_file(path);
    let listener = match UnixListener::bind(path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!(
                "openg15d: socket {}: {e} (UI cannot change mode)",
                path.display()
            );
            return;
        }
    };
    // The UI runs as the user; changing the fan mode needs no extra rights.
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666));
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if let Err(e) = serve_one(stream, &shared) {
                eprintln!("openg15d: client: {e}");
            }
        }
    });
}

fn run(
    dry: bool,
    limit: Option<f64>,
    settings: Settings,
    socket: &Path,
    state: PathBuf,
    rules: &[Rule],
) {
    let b = detect();
    let mut rapl = Rapl::detect(Path::new("/")).ok();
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
    listen(socket, shared.clone());
    let first = b.snapshot().hottest_c().unwrap_or(99.0);
    let mut c = Controller::new(config(settings, selection.active), first);
    apply(&b, Controller::release(), dry);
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
        if limit.is_some_and(|l| now >= l) {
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
        let s = b.snapshot();
        // Unreadable sensors count as hot: fail towards more cooling.
        let raw = s.hottest_c().unwrap_or(99.0);
        let cpu_w = rapl.as_mut().and_then(|r| r.watts(now));
        let load = Load {
            cpu_w,
            gpu_active: nvidia_awake(Path::new("/")) == Some(true),
        };
        let a = c.step_with(now, raw, load);
        apply(&b, a, dry);
        {
            let mut sh = shared.lock().unwrap_or_else(|e| e.into_inner());
            sh.live = Live {
                boost: c.boost(),
                custom: c.mode() == Mode::Custom,
                active: selection.active,
                why: selection.why.clone(),
            };
        }
        if a.event.is_some() || a.profile.is_some() || now - last_log >= 60.0 {
            last_log = now;
            println!(
                "t={now:>6.0}s raw={raw:.0} avg={:.1} mode={:?} boost={} cpu={} gpu={} load={} event={:?}",
                c.smoothed_c(),
                c.mode(),
                c.boost(),
                cpu_w.map_or("-".into(), |w| format!("{w:.1}W")),
                if load.gpu_active { "on" } else { "off" },
                c.load_continues(),
                a.event
            );
        }
    }
    apply(&b, Controller::release(), dry);
    let _ = std::fs::remove_file(socket);
    println!(
        "openg15d: stopped, firmware balanced restored{}",
        if dry { " (dry-run)" } else { "" }
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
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
            run(dry, limit, settings, &socket, state, &rules);
        }
        _ => {
            eprintln!(
                "usage: openg15d status | run [--dry-run] [--seconds N] [--mode 0-4] [--steady] [--predict] [--socket PATH] [--state PATH] [--rules PATH]"
            );
            std::process::exit(2);
        }
    }
}
