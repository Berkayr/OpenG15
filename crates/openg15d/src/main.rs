//! OpenG15 service.
//!
//! - `openg15d status`: one read-only snapshot.
//! - `openg15d run [--dry-run] [--seconds N] [--mode N] [--steady] [--predict]
//!   [--socket PATH] [--state PATH] [--rules PATH] [--modes PATH]`: the fan controller loop. With `--dry-run`
//!   nothing is written; decisions are only logged, so it can run next to
//!   another fan tool for comparison. `--mode` picks a mode curve (0 Silent,
//!   1 Balanced, 2 Gaming, 3 Render, 4 Battery, 5–12 custom slots). `--steady` and `--predict` turn on the
//!   optional hold behaviours (see `controller.rs`). Without these flags the
//!   choice saved in the state file is used.
//!
//! While running, the UI changes mode and options over a Unix socket
//! (protocol in `openg15_core::ipc`); the choice is saved to the state file.

mod automatic;

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use openg15_core::ipc::{self, Configuration, Live, Request};
use openg15_core::linux::{LinuxBackend, Rapl, nvidia_awake};
use openg15_core::rules;
use openg15_core::{Action, Controller, ControllerConfig, Load, Mode};

const TICK: Duration = Duration::from_secs(2);
const SCAN_INTERVAL: Duration = Duration::from_secs(5);
const RULES: &str = "/etc/openg15/rules";
const STATE: &str = "/var/lib/openg15/settings";
const MODES: &str = "/var/lib/openg15/modes";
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

fn config(data: &Configuration, active: u8) -> ControllerConfig {
    let mut cfg = data
        .modes
        .get(&active)
        .and_then(|mode| mode.config().ok())
        .unwrap_or_else(|| ControllerConfig::for_mode(usize::from(active)));
    cfg.steady = data.settings.steady;
    cfg.predictive = data.settings.predictive;
    cfg
}

struct Shared {
    data: Configuration,
    live: Live,
    changed: bool,
    state: PathBuf,
    modes: PathBuf,
    rules: PathBuf,
}

fn save(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    path.parent().map_or(Ok(()), std::fs::create_dir_all)?;
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

impl Shared {
    fn request(&mut self, req: Request) -> Result<String, String> {
        if let Some(reply) = self.data.list_reply(&req) {
            return Ok(reply);
        }
        let mut next = self.data.clone();
        next.execute(req)?;
        let old_rules = rules::save_file(&self.data.rules, self.data.battery, &self.data.modes);
        let new_rules = rules::save_file(&next.rules, next.battery, &next.modes);
        let mut writes = Vec::new();
        if old_rules != new_rules {
            writes.push((&self.rules, old_rules, new_rules));
        }
        if next.settings != self.data.settings {
            writes.push((
                &self.state,
                ipc::save_line(self.data.settings),
                ipc::save_line(next.settings),
            ));
        }
        if next.modes != self.data.modes {
            writes.push((
                &self.modes,
                ipc::modes_text(&self.data.modes),
                ipc::modes_text(&next.modes),
            ));
        }
        for (index, (path, _, text)) in writes.iter().enumerate() {
            if let Err(e) = save(path, text) {
                for (path, old, _) in writes[..index].iter().rev() {
                    if let Err(e) = save(path, old) {
                        eprintln!("openg15d: rollback {}: {e}", path.display());
                    }
                }
                eprintln!("openg15d: save {}: {e}", path.display());
                return Err("could not save configuration".into());
            }
        }
        if next != self.data {
            self.changed = true;
            self.data = next;
            if !self.data.settings.auto || !self.data.has_mode(self.live.active) {
                self.live.active = self.data.settings.mode;
                self.live.why.clear();
            }
        }
        Ok(ipc::reply(self.data.settings, &self.live))
    }
}

fn serve_one(stream: UnixStream, shared: &Mutex<Shared>) -> std::io::Result<()> {
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut buffer = [0; 256];
    let mut used = 0;
    let mut reader = &stream;
    let mut result = Err("request must end within 256 bytes".into());
    while used < buffer.len() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        stream.set_read_timeout(Some(remaining))?;
        let n = reader.read(&mut buffer[used..])?;
        if n == 0 {
            break;
        }
        let start = used;
        used += n;
        if let Some(i) = buffer[start..used].iter().position(|&b| b == b'\n') {
            let line = &buffer[..start + i + 1];
            result = std::str::from_utf8(line)
                .map_err(|_| "invalid UTF-8".into())
                .and_then(Request::parse)
                .and_then(|req| {
                    shared
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .request(req)
                });
            break;
        }
    }
    let answer = result.unwrap_or_else(|e| format!("err {}", e.replace(['\r', '\n'], " ")));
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
    data: Configuration,
    socket: &Path,
    state: PathBuf,
    modes: PathBuf,
    rules: PathBuf,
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
    let mut selection = automatic::Selection::new(data.decide(&procs, automatic::on_ac(root)));
    let settings = data.settings;
    let cfg = config(&data, selection.active);
    let shared = Arc::new(Mutex::new(Shared {
        data,
        live: Live {
            active: selection.active,
            why: selection.why.clone(),
            ..Live::default()
        },
        changed: false,
        state,
        modes,
        rules,
    }));
    listen(socket, shared.clone());
    let first = b.snapshot().hottest_c().unwrap_or(99.0);
    let mut c = Controller::new(cfg, first);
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
        let (data, changed) = {
            let mut sh = shared.lock().unwrap_or_else(|e| e.into_inner());
            (sh.data.clone(), std::mem::take(&mut sh.changed))
        };
        let previous = selection.active;
        selection.update(
            data.decide(&procs, automatic::on_ac(root)),
            data.settings.auto && !changed,
            elapsed,
        );
        if changed || selection.active != previous {
            c.set_config(config(&data, selection.active));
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
            if !sh.changed {
                sh.live = Live {
                    boost: c.boost(),
                    custom: c.mode() == Mode::Custom,
                    active: selection.active,
                    why: selection.why.clone(),
                };
            }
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
    if args.first().is_some_and(|arg| arg == "status") {
        status();
        return;
    }
    let dry = flag("--dry-run");
    let limit = value("--seconds").and_then(|v| v.parse().ok());
    let socket = PathBuf::from(value("--socket").unwrap_or_else(|| ipc::SOCKET.into()));
    let state = PathBuf::from(value("--state").unwrap_or_else(|| STATE.into()));
    let modes = PathBuf::from(value("--modes").unwrap_or_else(|| MODES.into()));
    let rules = PathBuf::from(value("--rules").unwrap_or_else(|| RULES.into()));
    let mut data = Configuration::default();
    match std::fs::read_to_string(&modes) {
        Ok(text) => match ipc::parse_modes(&text) {
            Ok(modes) => data.modes = modes,
            Err(e) => {
                eprintln!("openg15d: invalid modes file: {e}");
                std::process::exit(2);
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            eprintln!("openg15d: modes file: {e}");
            std::process::exit(2);
        }
    }
    data.settings =
        std::fs::read_to_string(&state).map_or_else(|_| Default::default(), |t| ipc::load_line(&t));
    if !data.has_mode(data.settings.mode) {
        data.settings.mode = 1;
    }
    match std::fs::read_to_string(&rules) {
        Ok(text) => {
            let (loaded, battery, errors) = rules::parse_file(&text, &data.modes);
            data.rules = loaded;
            data.battery = battery;
            for e in errors {
                eprintln!("openg15d: rules: {e}");
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            eprintln!("openg15d: rules file: {e}");
            std::process::exit(2);
        }
    }
    if let Some(m) = value("--mode") {
        match m.parse() {
            Ok(m) if data.has_mode(m) => data.settings.mode = m,
            _ => {
                eprintln!("openg15d: unknown --mode");
                std::process::exit(2);
            }
        }
    }
    data.settings.steady |= flag("--steady");
    data.settings.predictive |= flag("--predict");
    match args.first().map(String::as_str) {
        Some("run") => {
            run(dry, limit, data, &socket, state, modes, rules);
        }
        _ => {
            eprintln!(
                "usage: openg15d status | run [--dry-run] [--seconds N] [--mode N] [--steady] [--predict] [--socket PATH] [--state PATH] [--rules PATH] [--modes PATH]"
            );
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};

    fn exchange(shared: &Mutex<Shared>, request: &str) -> String {
        let (mut client, server) = UnixStream::pair().unwrap();
        client.write_all(request.as_bytes()).unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();
        serve_one(server, shared).unwrap();
        let mut reply = String::new();
        BufReader::new(client).read_line(&mut reply).unwrap();
        reply
    }

    #[test]
    fn socket_edits_persist_and_remove_references() {
        let root = std::env::temp_dir().join(format!("openg15d-config-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let shared = Mutex::new(Shared {
            data: Configuration::default(),
            live: Live::default(),
            changed: false,
            state: root.join("settings"),
            modes: root.join("modes"),
            rules: root.join("rules"),
        });
        let send = |s: &str| exchange(&shared, s);
        assert!(send("set mode=5\n").starts_with("err"));
        assert!(send("mode-save name=Quiet%20work icon=🌙 points=40:0,60:10\n").starts_with("ok"));
        let modes = ipc::parse_modes_reply(&send("modes\n")).unwrap();
        assert_eq!(modes[&5].name, "Quiet work");
        assert!(send("set mode=5 auto=0\n").starts_with("ok mode=5"));
        assert!(send("rule-add app=editor mode=5\n").starts_with("ok"));
        assert!(send("battery-rule off\n").starts_with("ok"));
        let text = std::fs::read_to_string(root.join("rules")).unwrap();
        let (rules, battery, errors) = rules::parse_file(&text, &modes);
        assert!(errors.is_empty());
        assert_eq!(rules.len(), 8);
        assert!(!battery);
        assert!(text.contains("editor = custom:Quiet%20work"));
        assert!(send("mode-save id=5 name=New%20name icon= points=40:5,60:10\n").starts_with("ok"));
        assert!(
            std::fs::read_to_string(root.join("rules"))
                .unwrap()
                .contains("editor = custom:New%20name")
        );
        assert!(send("rule-del app=editor\n").starts_with("ok"));
        assert!(send("rule-add app=editor mode=5\n").starts_with("ok"));
        assert!(send("mode-del id=5\n").starts_with("ok mode=1"));
        assert!(
            ipc::parse_modes(&std::fs::read_to_string(root.join("modes")).unwrap())
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            ipc::load_line(&std::fs::read_to_string(root.join("settings")).unwrap()).mode,
            1
        );
        assert_eq!(
            ipc::parse_rules_reply(&send("rules\n")).unwrap(),
            (rules::default_rules(), false)
        );
        assert!(send("set mode=2").starts_with("err"));
        assert!(send(&format!("set mode=2 {}\n", " ".repeat(256))).starts_with("err"));
        let blocked = root.join("blocked");
        std::fs::create_dir(&blocked).unwrap();
        shared.lock().unwrap().modes = blocked;
        assert!(send("mode-save name=Blocked icon= points=40:0,60:10\n").starts_with("err"));
        assert!(ipc::parse_modes_reply(&send("modes\n")).unwrap().is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
}
