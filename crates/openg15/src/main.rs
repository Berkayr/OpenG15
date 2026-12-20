//! OpenG15 desktop UI. Uses local sensor readings or the service reply.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

use std::cell::RefCell;
use std::collections::VecDeque;
#[cfg(not(windows))]
use std::io::{BufRead, BufReader, Write};
#[cfg(not(windows))]
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;
#[cfg(not(windows))]
use std::time::Instant;

use openg15_core::backend::{Reading, Snapshot};
use openg15_core::ipc::{self, Live, Request, Settings};
#[cfg(not(windows))]
use openg15_core::linux::{LinuxBackend, Rapl};
use openg15_core::{FanCurve, ModePolicy, noise_db};
use slint::{ModelRc, SharedString, VecModel};

mod preferences;
use preferences::{LANGUAGES, Preferences, THEMES, format_rpm};

slint::include_modules!();

/// 10 minutes at one sample every 2 s.
const HISTORY: usize = 300;
const TICK: Duration = Duration::from_secs(2);

fn curves() -> Vec<CurveInfo> {
    (0..usize::from(ipc::MODES))
        .map(|mode| {
            let policy = ModePolicy::for_mode(mode);
            let (line, area) = curve_paths(&FanCurve::for_mode(mode), 700.0, 100.0);
            CurveInfo {
                line,
                area,
                ceiling: i32::from(policy.ceiling),
                noise: noise_db(policy.ceiling).round() as i32,
                full: policy.full_c.round() as i32,
            }
        })
        .collect()
}

/// Polyline for a `w`×`h` plot: x spans the full history window (newest at the
/// right edge), y maps 0–100 °C from bottom to top.
fn path(values: &VecDeque<f32>, w: f32, h: f32) -> SharedString {
    let mut s = String::new();
    let start = HISTORY.saturating_sub(values.len());
    for (i, v) in values.iter().enumerate() {
        let x = (start + i) as f32 * w / (HISTORY - 1) as f32;
        let y = h * (1.0 - v.clamp(0.0, 100.0) / 100.0);
        s.push_str(&format!(
            "{}{x:.2} {y:.2} ",
            if i == 0 { "M " } else { "L " }
        ));
    }
    s.into()
}

/// Fan curve as (line, filled area) paths for a `w`×`h` plot spanning 30–100 °C.
fn curve_paths(c: &FanCurve, w: f32, h: f32) -> (SharedString, SharedString) {
    let pos = |t: f32, b: f32| ((t - 30.0) / 70.0 * w, h * (1.0 - b / 100.0));
    let mut pts = vec![pos(30.0, f32::from(c.boost_at(30.0)))];
    pts.extend(
        c.points()
            .iter()
            .filter(|p| p.temp_c > 30.0 && p.temp_c < 100.0)
            .map(|p| pos(p.temp_c, f32::from(p.boost))),
    );
    pts.push(pos(100.0, f32::from(c.boost_at(100.0))));
    let mut line = String::new();
    for (i, (x, y)) in pts.iter().enumerate() {
        line.push_str(&format!(
            "{}{x:.1} {y:.1} ",
            if i == 0 { "M " } else { "L " }
        ));
    }
    let area = format!("{line}L {w:.1} {h:.1} L 0 {h:.1} Z");
    (line.into(), area.into())
}

/// One request to the service; `Err` carries a short reason.
#[cfg(not(windows))]
fn ask(socket: &Path, req: Request) -> Result<(Settings, Live), String> {
    let mut stream = UnixStream::connect(socket).map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(1)))
        .map_err(|e| e.to_string())?;
    stream
        .write_all(format!("{req}\n").as_bytes())
        .map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(&stream)
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    ipc::parse_reply(&line)
}

#[cfg(windows)]
fn ask(socket: &Path, req: Request) -> Result<(Settings, Live), String> {
    let line =
        openg15_core::pipe::request(socket, &format!("{req}\n")).map_err(|e| e.to_string())?;
    ipc::parse_reply(&line)
}

fn service_snapshot(live: &Live) -> Snapshot {
    let temps = [("CPU", live.cpu), ("GPU", live.gpu)]
        .into_iter()
        .filter_map(|(label, value)| {
            Some(Reading {
                label: label.into(),
                value: value? as f32,
            })
        })
        .collect();
    let fans = live
        .rpm
        .map(|value| {
            vec![Reading {
                label: "Fan".into(),
                value: value as f32,
            }]
        })
        .unwrap_or_default();
    Snapshot {
        temps,
        fans,
        ..Snapshot::default()
    }
}

// Keep IPC tokens separate from translated user-facing explanations.
fn reason(why: &str) -> (i32, &str) {
    match why {
        "battery" => (3, ""),
        "app:steam-game" => (2, ""),
        _ => match why.strip_prefix("app:").filter(|name| !name.is_empty()) {
            Some("blender") => (1, "Blender"),
            Some("freecad") => (1, "FreeCAD"),
            Some(name) => (1, name),
            None => (0, ""),
        },
    }
}

fn show_live(ui: &AppWindow, s: Settings, l: &Live) {
    ui.set_chosen_mode(i32::from(s.mode.min(ipc::MODES - 1)));
    ui.set_active_mode(i32::from(l.active.min(ipc::MODES - 1)));
    ui.set_steady(s.steady);
    ui.set_predictive(s.predictive);
    ui.set_smart(s.auto);
    let (kind, app) = reason(&l.why);
    ui.set_reason_kind(kind);
    ui.set_reason_app(app.into());
    ui.set_service_ok(true);
    ui.set_service_custom(l.custom);
    ui.set_service_boost(i32::from(l.boost));
}

/// Shows the service's answer: its settings win over the screen.
fn show_service(ui: &AppWindow, r: Result<(Settings, Live), String>) {
    match r {
        Ok((s, l)) => show_live(ui, s, &l),
        Err(e) => {
            eprintln!("openg15: service: {e}");
            ui.set_service_ok(false);
            ui.set_active_mode(ui.get_chosen_mode());
            ui.set_reason_kind(0);
        }
    }
}

fn screen_request(ui: &AppWindow) -> Request {
    Request::Set {
        mode: u8::try_from(ui.get_chosen_mode()).ok(),
        steady: Some(ui.get_steady()),
        predictive: Some(ui.get_predictive()),
        auto: Some(ui.get_smart()),
    }
}

fn temp(s: &Snapshot, label: &str) -> Option<f32> {
    s.temps.iter().find(|r| r.label == label).map(|r| r.value)
}

struct State {
    demo: bool,
    socket: PathBuf,
    #[cfg(not(windows))]
    backend: Option<LinuxBackend>,
    #[cfg(not(windows))]
    rapl: Option<Rapl>,
    cpu: VecDeque<f32>,
    gpu: VecDeque<f32>,
    #[cfg(not(windows))]
    t0: Instant,
    prefs: Preferences,
    config: Option<PathBuf>,
    language_override: Option<usize>,
}

impl State {
    fn redraw(&self, ui: &AppWindow) {
        let (w, h) = (ui.get_plot_width().max(1.0), ui.get_plot_height().max(1.0));
        ui.set_cpu_path(path(&self.cpu, w, h));
        ui.set_gpu_path(path(&self.gpu, w, h));
        let curve = FanCurve::for_mode(ui.get_active_mode() as usize);
        let now = ui.get_cpu_temp().max(ui.get_gpu_temp());
        let boost = curve.boost_at(now);
        ui.set_curve_boost(f32::from(boost));
        ui.set_curve_noise(noise_db(boost).round() as i32);
    }

    fn effective_preferences(&self) -> Preferences {
        Preferences {
            language: self.language_override.unwrap_or(self.prefs.language),
            ..self.prefs
        }
    }

    fn apply_preferences(&self, ui: &AppWindow) {
        let prefs = self.effective_preferences();
        let lang = prefs.language_code();
        slint::select_bundled_translation(lang).expect("bundled language");
        ui.set_language_index(prefs.language as i32);
        ui.set_theme_index(self.prefs.theme as i32);
        ui.set_rpm_text(format_rpm(ui.get_fan_rpm().round() as i32, lang).into());
    }

    fn change_preference(&mut self, ui: &AppWindow, language: bool, index: i32) {
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        if language && index < LANGUAGES.len() {
            self.prefs.language = index;
            self.language_override = None;
        } else if !language && index < THEMES.len() {
            self.prefs.theme = index;
        } else {
            return;
        }
        self.apply_preferences(ui);
        if let Some(path) = &self.config
            && let Err(e) = self.prefs.save(path)
        {
            eprintln!("openg15: ui.conf: {e}");
        }
    }

    fn tick(&mut self, ui: &AppWindow) {
        let mut service = Snapshot::default();
        if !self.demo {
            let reply = ask(&self.socket, Request::Get);
            if let Ok((_, live)) = &reply {
                service = service_snapshot(live);
            }
            show_service(ui, reply);
        }
        #[cfg(not(windows))]
        let service = self
            .backend
            .as_ref()
            .map(LinuxBackend::snapshot)
            .unwrap_or(service);
        let s = if self.demo {
            demo_snapshot(self.cpu.len())
        } else {
            service
        };
        ui.set_driver_found(self.demo || !s.temps.is_empty() || !s.fans.is_empty());
        let cpu = temp(&s, "CPU");
        let gpu = temp(&s, "GPU");
        ui.set_cpu_available(cpu.is_some());
        ui.set_gpu_available(gpu.is_some());
        ui.set_fan_available(!s.fans.is_empty());
        for (q, v) in [(&mut self.cpu, cpu), (&mut self.gpu, gpu)] {
            let Some(v) = v else {
                q.clear();
                continue;
            };
            if q.len() == HISTORY {
                q.pop_front();
            }
            q.push_back(v);
        }
        let fan = s.fans.iter().map(|r| r.value).fold(0.0, f32::max);
        ui.set_cpu_temp(cpu.unwrap_or_default());
        ui.set_gpu_temp(gpu.unwrap_or_default());
        ui.set_fan_rpm(fan);
        ui.set_rpm_text(
            format_rpm(
                fan.round() as i32,
                self.effective_preferences().language_code(),
            )
            .into(),
        );
        self.redraw(ui);
        #[cfg(not(windows))]
        let power = self
            .rapl
            .as_mut()
            .and_then(|r| r.watts(self.t0.elapsed().as_secs_f64()));
        #[cfg(windows)]
        let power = None;
        if let Some(w) = if self.demo { Some(38.0) } else { power } {
            ui.set_power(format!("{w:.0}").into());
            ui.set_power_frac(w / 157.0);
        }
        #[cfg(not(windows))]
        ui.set_gpu_asleep(
            !self.demo && openg15_core::linux::nvidia_awake(Path::new("/")) == Some(false),
        );
    }

    /// Sends the on-screen choice to the service.
    fn send(&self, ui: &AppWindow) {
        let req = screen_request(ui);
        if self.demo {
            ui.set_active_mode(ui.get_chosen_mode());
            ui.set_reason_kind(0);
        } else {
            show_service(ui, ask(&self.socket, req));
        }
        self.redraw(ui);
    }
}

/// `--demo`: made-up but plausible readings, for UI work on machines without the driver.
fn demo_snapshot(n: usize) -> Snapshot {
    let t = n as f32 / 12.0;
    let r = |label: &str, value: f32| Reading {
        label: label.into(),
        value,
    };
    Snapshot {
        temps: vec![
            r("CPU", 58.0 + 9.0 * t.sin()),
            r("GPU", 46.0 + 5.0 * (t * 0.7).sin()),
        ],
        fans: vec![r("CPU Fan", 2140.0), r("GPU Fan", 1980.0)],
        ..Snapshot::default()
    }
}

fn main() -> Result<(), slint::PlatformError> {
    #[cfg(windows)]
    if let Err(e) = openg15_core::windows::set_app_id() {
        eprintln!("openg15: application ID: {e}");
    }
    let ui = AppWindow::new()?;
    ui.set_curves(ModelRc::new(VecModel::from(curves())));
    ui.set_version(env!("CARGO_PKG_VERSION").into());
    let args: Vec<String> = std::env::args().collect();
    let demo = args.iter().any(|a| a == "--demo");
    let config = preferences::config_path();
    let prefs = config.as_deref().map(Preferences::load).unwrap_or_default();
    let language_override = args
        .iter()
        .position(|a| a == "--lang")
        .and_then(|i| args.get(i + 1))
        .and_then(|code| preferences::index(&LANGUAGES, code));
    // `--mode N` opens with mode N selected (0 Silent … 4 Battery).
    if let Some(m) = args
        .iter()
        .position(|a| a == "--mode")
        .and_then(|i| args.get(i + 1)?.parse::<i32>().ok())
        .filter(|m| (0..i32::from(ipc::MODES)).contains(m))
    {
        ui.set_chosen_mode(m);
        ui.set_active_mode(m);
    }
    // `--page N` opens a page (0 Home, 1 Fans, 2 Auto switch, 3 Settings); used for screenshots.
    if let Some(p) = args
        .iter()
        .position(|a| a == "--page")
        .and_then(|i| args.get(i + 1)?.parse::<i32>().ok())
    {
        ui.set_page(p);
    }
    let socket = args
        .iter()
        .position(|a| a == "--socket")
        .and_then(|i| args.get(i + 1).cloned())
        .unwrap_or_else(|| ipc::SOCKET.into());
    let state = Rc::new(RefCell::new(State {
        demo,
        socket: socket.into(),
        #[cfg(not(windows))]
        backend: (!demo)
            .then(|| LinuxBackend::detect(Path::new("/")).ok())
            .flatten(),
        #[cfg(not(windows))]
        rapl: (!demo).then(|| Rapl::detect(Path::new("/")).ok()).flatten(),
        cpu: VecDeque::with_capacity(HISTORY),
        gpu: VecDeque::with_capacity(HISTORY),
        #[cfg(not(windows))]
        t0: Instant::now(),
        prefs,
        config,
        language_override,
    }));
    {
        let mut st = state.borrow_mut();
        st.apply_preferences(&ui);
        if demo {
            ui.set_service_ok(true);
            ui.set_service_custom(true);
            ui.set_service_boost(12);
        }
        // In demo mode pre-fill the chart so the screen looks like after 10 minutes.
        for _ in 0..if demo { HISTORY } else { 1 } {
            st.tick(&ui);
        }
    }

    let timer = slint::Timer::default();
    let weak = ui.as_weak();
    let st = state.clone();
    timer.start(slint::TimerMode::Repeated, TICK, move || {
        if let Some(ui) = weak.upgrade() {
            st.borrow_mut().tick(&ui);
        }
    });
    // Redraw the chart soon after a resize instead of waiting for the next sample.
    let resize = slint::Timer::default();
    let (weak, st, last) = (
        ui.as_weak(),
        state.clone(),
        Rc::new(RefCell::new((0.0f32, 0.0f32))),
    );
    resize.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(250),
        move || {
            if let Some(ui) = weak.upgrade() {
                let size = (ui.get_plot_width(), ui.get_plot_height());
                if *last.borrow() != size {
                    *last.borrow_mut() = size;
                    st.borrow().redraw(&ui);
                }
            }
        },
    );
    connect_callbacks(&ui, &state);
    ui.run()
}

fn connect_callbacks(ui: &AppWindow, state: &Rc<RefCell<State>>) {
    let (weak, st) = (ui.as_weak(), state.clone());
    ui.on_mode_selected(move |mode| {
        if let Some(ui) = weak.upgrade() {
            if !(0..i32::from(ipc::MODES)).contains(&mode) {
                return;
            }
            ui.set_chosen_mode(mode);
            st.borrow().send(&ui);
        }
    });
    let (weak, st) = (ui.as_weak(), state.clone());
    ui.on_options_changed(move || {
        if let Some(ui) = weak.upgrade() {
            st.borrow().send(&ui);
        }
    });
    let (weak, st) = (ui.as_weak(), state.clone());
    ui.on_language_changed(move |i| {
        if let Some(ui) = weak.upgrade() {
            st.borrow_mut().change_preference(&ui, true, i);
        }
    });
    let (weak, st) = (ui.as_weak(), state.clone());
    ui.on_theme_changed(move |i| {
        if let Some(ui) = weak.upgrade() {
            st.borrow_mut().change_preference(&ui, false, i);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_is_right_aligned_and_clamped() {
        let q: VecDeque<f32> = [50.0, 120.0].into_iter().collect();
        let p = path(&q, 299.0, 200.0);
        assert!(p.starts_with("M 298.00 100.00 L 299.00 0.00"), "{p}");
    }

    #[test]
    fn curve_paths_span_the_plot() {
        let (line, area) = curve_paths(&FanCurve::g15_quiet(), 70.0, 100.0);
        assert!(line.starts_with("M 0.0 100.0 L 32.0 100.0"), "{line}");
        assert!(line.trim_end().ends_with("L 70.0 0.0"), "{line}");
        assert!(area.ends_with("L 70.0 100.0 L 0 100.0 Z"), "{area}");
    }

    #[test]
    fn service_readings_preserve_missing_values() {
        let snapshot = service_snapshot(&Live {
            cpu: Some(51),
            rpm: Some(0),
            ..Live::default()
        });
        assert_eq!(temp(&snapshot, "CPU"), Some(51.0));
        assert_eq!(temp(&snapshot, "GPU"), None);
        assert_eq!(snapshot.fans[0].value, 0.0);
        assert!(service_snapshot(&Live::default()).fans.is_empty());
    }

    #[test]
    fn why_maps_to_reason() {
        assert_eq!(reason("app:blender"), (1, "Blender"));
        assert_eq!(reason("app:gamescope"), (1, "gamescope"));
        assert_eq!(reason("app:steam-game"), (2, ""));
        assert_eq!(reason("battery"), (3, ""));
        assert_eq!(reason("-"), (0, ""));
        assert_eq!(reason("app:"), (0, ""));
    }
    #[cfg(not(windows))]
    #[test]
    fn callbacks_update_service_and_preferences() {
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        use slint::platform::{Platform, WindowAdapter};
        use std::os::unix::net::UnixListener;

        struct Headless;
        impl Platform for Headless {
            fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
                Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
            }
        }
        slint::platform::set_platform(Box::new(Headless)).unwrap();
        let ui = AppWindow::new().unwrap();
        ui.set_curves(ModelRc::new(VecModel::from(curves())));
        ui.window().set_size(slint::PhysicalSize::new(1180, 680));
        assert!(ui.get_plot_width() > 100.0);
        assert!(ui.get_plot_height() > 40.0);
        let dir = std::env::temp_dir().join(format!("openg15-callbacks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("test.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = std::thread::spawn(move || {
            let mut settings = Settings::default();
            for expected in [
                "set mode=2 steady=0 predict=0 auto=1",
                "set mode=2 steady=1 predict=1 auto=0",
            ] {
                let (mut client, _) = listener.accept().unwrap();
                let mut line = String::new();
                BufReader::new(&client).read_line(&mut line).unwrap();
                assert_eq!(line.trim(), expected);
                Request::parse(line.trim()).unwrap().apply(&mut settings);
                let live = Live {
                    active: if settings.auto { 3 } else { settings.mode },
                    why: if settings.auto {
                        "app:blender".into()
                    } else {
                        String::new()
                    },
                    ..Live::default()
                };
                writeln!(client, "{}", ipc::reply(settings, &live)).unwrap();
            }
        });
        let config = dir.join("ui.conf");
        let state = Rc::new(RefCell::new(State {
            demo: false,
            socket,
            backend: None,
            rapl: None,
            cpu: VecDeque::new(),
            gpu: VecDeque::new(),
            t0: Instant::now(),
            prefs: Preferences::default(),
            config: Some(config.clone()),
            language_override: Some(1),
        }));
        state.borrow().apply_preferences(&ui);
        connect_callbacks(&ui, &state);
        ui.invoke_mode_selected(2);
        assert_eq!(ui.get_chosen_mode(), 2);
        assert_eq!(ui.get_active_mode(), 3);
        assert_eq!(
            ui.get_override_status(),
            "Render / 3D because Blender is running"
        );
        ui.set_fan_rpm(2140.0);
        ui.invoke_language_changed(3);
        assert_eq!(ui.get_override_status(), "Render / 3D, weil Blender läuft");
        assert_eq!(ui.get_rpm_text(), "2.140");
        ui.invoke_language_changed(1);
        assert_eq!(ui.get_rpm_text(), "2,140");
        ui.invoke_theme_changed(2);
        assert!(ui.global::<Theme>().get_dark());
        assert_eq!(
            Preferences::load(&config),
            Preferences {
                language: 1,
                theme: 2
            }
        );
        ui.invoke_theme_changed(1);
        assert!(!ui.global::<Theme>().get_dark());
        ui.set_steady(true);
        ui.set_predictive(true);
        ui.set_smart(false);
        ui.invoke_options_changed();
        assert_eq!(ui.get_active_mode(), 2);
        for (index, title) in [(2, "Oyun"), (3, "Gaming"), (4, "Juegos"), (5, "Gry")] {
            ui.invoke_language_changed(index);
            assert!(ui.get_override_status().starts_with(title));
        }
        server.join().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
}
