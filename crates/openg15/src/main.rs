//! OpenG15 desktop UI. Uses local sensor readings or the service reply.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
#[cfg(all(test, not(windows)))]
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;
use std::time::Instant;

use openg15_core::backend::{Reading, Snapshot};
use openg15_core::curve::CustomMode;
use openg15_core::features::{Command, TIMEOUTS, fields};
use openg15_core::ipc::{self, Configuration, GpuReadings, GpuState, Live, Request, Settings};
#[cfg(not(windows))]
use openg15_core::linux::{LinuxBackend, Rapl};
use openg15_core::rules::ProcInfo;
use openg15_core::{FanCurve, ModePolicy, noise_db};
use slint::{Model, ModelRc, SharedString, VecModel};

mod autostart;
mod display;
mod first_run;
mod history;
#[cfg(windows)]
mod hotkey;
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
/// right edge), y maps the temperature domain from bottom to top.
fn path(values: &VecDeque<Option<f32>>, w: f32, h: f32, low: f32) -> SharedString {
    let mut s = String::new();
    let start = HISTORY.saturating_sub(values.len());
    let mut connected = false;
    for (i, v) in values.iter().enumerate() {
        let Some(v) = v else {
            connected = false;
            continue;
        };
        let x = (start + i) as f32 * w / (HISTORY - 1) as f32;
        let y = h * (100.0 - v.clamp(low, 100.0)) / (100.0 - low);
        s.push_str(&format!(
            "{}{x:.2} {y:.2} ",
            if connected { "L " } else { "M " }
        ));
        connected = true;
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

fn ask_line(socket: &Path, req: Request) -> Result<String, String> {
    ipc::request_line(socket, req).map_err(|e| e.to_string())
}

fn ask(socket: &Path, req: Request) -> Result<(Settings, Live), String> {
    ipc::parse_reply(&ask_line(socket, req)?)
}

fn service_snapshot(live: &Live) -> Snapshot {
    let gpu = if live.gpu_asleep { None } else { live.gpu };
    let temps = [("CPU", live.cpu), ("GPU", gpu)]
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
        gpu_awake: live.gpu_asleep.then_some(false),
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

fn mode_index(data: &Configuration, id: u8) -> i32 {
    if id < ipc::MODES {
        return id.into();
    }
    data.modes
        .keys()
        .position(|&key| key == id)
        .map_or(1, |i| i as i32 + i32::from(ipc::MODES))
}

fn mode_id(data: &Configuration, index: i32) -> Option<u8> {
    let index = usize::try_from(index).ok()?;
    if index < usize::from(ipc::MODES) {
        Some(index as u8)
    } else {
        data.modes
            .keys()
            .nth(index - usize::from(ipc::MODES))
            .copied()
    }
}

fn show_live(ui: &AppWindow, data: &Configuration, s: Settings, l: &Live) {
    ui.set_chosen_mode(mode_index(data, s.mode));
    ui.set_active_mode(mode_index(
        data,
        if s.auto || l.why == "gmode" {
            l.active
        } else {
            s.mode
        },
    ));
    ui.set_steady(s.steady);
    ui.set_predictive(s.predictive);
    ui.set_smart(s.auto);
    ui.set_gmode(l.why == "gmode");
    let (kind, app) = reason(if s.auto { &l.why } else { "" });
    ui.set_reason_kind(kind);
    ui.set_reason_app(app.into());
    ui.set_service_ok(true);
    ui.set_unavailable_kind(0);
    ui.set_unavailable_detail("".into());
    ui.set_conflict(l.conflict.clone().into());
    ui.set_cpu_lost(l.cpu_lost);
    ui.set_service_custom(l.custom);
    ui.set_service_boost(i32::from(l.boost));
}

/// Shows the service's answer: its settings win over the screen.
fn show_service(ui: &AppWindow, data: &Configuration, r: Result<(Settings, Live), String>) {
    match r {
        Ok((s, l)) if !l.unsupported => {
            show_live(ui, data, s, &l);
            return;
        }
        Ok((_, l)) => first_run::unsupported(ui, &l.why),
        Err(e) => {
            if ui.get_service_ok() {
                eprintln!("openg15: service: {e}");
                ui.set_unavailable_kind(0);
            }
        }
    }
    ui.set_service_ok(false);
    ui.set_conflict("".into());
    ui.set_cpu_lost(false);
    ui.set_chosen_mode(mode_index(data, data.settings.mode));
    ui.set_active_mode(ui.get_chosen_mode());
    ui.set_smart(data.settings.auto);
    ui.set_steady(data.settings.steady);
    ui.set_predictive(data.settings.predictive);
    ui.set_reason_kind(0);
    ui.set_gmode(false);
    ui.set_editing(false);
    ui.set_adding_rule(false);
    ui.set_on_ac_known(false);
    ui.set_cap_health(false);
    ui.set_cap_charge(false);
    ui.set_cap_charge_once(false);
    ui.set_cap_power(false);
    ui.set_cap_power_unplug(false);
    ui.set_cap_kbd(false);
    ui.set_cap_kbd_unplug(false);
    ui.set_cap_gmode_unplug(false);
    ui.set_cap_timeout(false);
    ui.set_cap_fnlock(false);
    ui.set_cap_gmode(false);
    ui.set_cap_dboost(false);
    ui.set_dboost_on(false);
    ui.set_dboost_active(false);
    ui.set_pending_reboot(false);
    ui.set_package_watts("–".into());
    ui.set_bios_password_set(false);
    ui.set_power_managed_by_firmware(false);
    ui.set_power_managed_by_thermald(false);
}

fn screen_request(ui: &AppWindow, data: &Configuration) -> Request {
    Request::Set {
        mode: mode_id(data, ui.get_chosen_mode()),
        steady: Some(ui.get_steady()),
        predictive: Some(ui.get_predictive()),
        auto: Some(ui.get_smart()),
    }
}

fn temp(s: &Snapshot, label: &str) -> Option<f32> {
    s.temps.iter().find(|r| r.label == label).map(|r| r.value)
}

fn demo_gpu() -> GpuReadings {
    GpuReadings {
        state: GpuState::On,
        power_mw: Some(18500),
        enforced_limit_mw: Some(115000),
        default_limit_mw: Some(115000),
        max_limit_mw: Some(140000),
        clock_mhz: Some(1725),
        vram: Some((1240, 8188)),
        util: Some(24),
        apps: Some(vec!["blender".into(), "gamescope".into()]),
        apps_partial: false,
        ..Default::default()
    }
}

fn show_gpu_readings(ui: &AppWindow, gpu: &GpuReadings) {
    ui.set_gpu_details_state(match gpu.state {
        GpuState::None => 0,
        GpuState::Sleep => 1,
        GpuState::On => 2,
        GpuState::Unknown => 3,
    });
    let gpu = if gpu.state == GpuState::On {
        gpu.clone()
    } else {
        GpuReadings::default()
    };
    ui.set_gpu_power_w(
        gpu.power_mw
            .map_or(String::new(), |mw| format!("{:.1}", f64::from(mw) / 1000.0))
            .into(),
    );
    let limit_w = |mw: Option<u32>| -> SharedString {
        mw.map_or(String::new(), |n| {
            if n % 1000 == 0 {
                (n / 1000).to_string()
            } else {
                format!("{:.1}", f64::from(n) / 1000.0)
            }
        })
        .into()
    };
    ui.set_gpu_limit_w(limit_w(gpu.enforced_limit_mw));
    ui.set_gpu_max_limit_w(limit_w(gpu.max_limit_mw.filter(|&max| {
        gpu.enforced_limit_mw.is_some_and(|limit| max > limit)
            && gpu.default_limit_mw.is_some_and(|default| max > default)
    })));
    ui.set_gpu_low_power_lock(gpu.low_power_lock);
    ui.set_gpu_clock_mhz(
        gpu.clock_mhz
            .map_or(String::new(), |n| n.to_string())
            .into(),
    );
    ui.set_gpu_vram(
        gpu.vram
            .map_or(String::new(), |(used, total)| format!("{used} / {total}"))
            .into(),
    );
    ui.set_gpu_vram_frac(
        gpu.vram
            .map_or(0.0, |(used, total)| used as f32 / total as f32),
    );
    ui.set_gpu_util(gpu.util.map_or(String::new(), |n| n.to_string()).into());
    ui.set_gpu_apps_known(gpu.apps.is_some());
    ui.set_gpu_apps(
        gpu.apps
            .map_or(String::new(), |apps| apps.join(", "))
            .into(),
    );
    ui.set_gpu_apps_partial(gpu.apps_partial);
}

struct State {
    demo: bool,
    demo_gmode: bool,
    diagnostics: first_run::Diagnostics,
    socket: PathBuf,
    #[cfg(not(windows))]
    backend: Option<LinuxBackend>,
    #[cfg(not(windows))]
    rapl: Option<Rapl>,
    history: history::Poll,
    cpu: VecDeque<Option<f32>>,
    gpu: VecDeque<Option<f32>>,
    t0: Instant,
    prefs: Preferences,
    display: display::Controller,
    config: Option<PathBuf>,
    language_override: Option<usize>,
    data: Configuration,
    editor: Option<(Option<u8>, CustomMode)>,
    selected_point: usize,
    last_charge: Option<(i32, i32, bool)>,
    tray: Option<slint::Weak<AppTray>>,
    /// The running mode and G-Mode state last shown to the user.
    seen: Cell<Option<(u8, bool)>>,
}

impl State {
    fn redraw(&self, ui: &AppWindow) {
        let (w, h) = (ui.get_plot_width().max(1.0), ui.get_plot_height().max(1.0));
        let low = self
            .cpu
            .iter()
            .chain(&self.gpu)
            .flatten()
            .copied()
            .fold(30.0, f32::min)
            .clamp(0.0, 30.0);
        let low = (low / 10.0).floor() * 10.0;
        ui.set_plot_min(low);
        ui.set_cpu_path(path(&self.cpu, w, h, low));
        ui.set_gpu_path(path(&self.gpu, w, h, low));
        let curve = self
            .data
            .curve(mode_id(&self.data, ui.get_active_mode()).unwrap_or(1));
        let now = ui.get_cpu_temp().max(ui.get_gpu_temp());
        let boost = if ui.get_gmode() || now >= 95.0 {
            100
        } else {
            curve.boost_at(now)
        };
        if self.demo {
            ui.set_service_boost(if ui.get_gmode() {
                100
            } else {
                i32::from(boost)
            });
        }
        ui.set_curve_boost(f32::from(boost));
        ui.set_curve_noise(noise_db(boost).round() as i32);
    }

    fn effective_preferences(&self) -> Preferences {
        Preferences {
            language: self.language_override.unwrap_or(self.prefs.language),
            ..self.prefs.clone()
        }
    }

    fn apply_preferences(&self, ui: &AppWindow) {
        let prefs = self.effective_preferences();
        let lang = prefs.language_code();
        slint::select_bundled_translation(lang).expect("bundled language");
        ui.set_language_index(prefs.language as i32);
        ui.set_theme_index(self.prefs.theme as i32);
        ui.set_keep_in_tray(self.prefs.keep_in_tray);
        ui.set_notify_changes(self.prefs.notify_changes);
        ui.set_lower_refresh(self.prefs.lower_refresh);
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
        self.mode_labels(ui);
        self.sync_tray(ui);
        self.save_preferences();
    }

    fn save_preferences(&self) {
        if let Some(path) = &self.config
            && let Err(e) = self.prefs.save(path)
        {
            eprintln!("openg15: ui.conf: {e}");
        }
    }

    fn update_refresh(&mut self, ui: &AppWindow, toggled: bool) {
        if !ui.get_refresh_supported() || (self.demo && !cfg!(test)) {
            return;
        }
        let ac = (ui.get_service_ok() && ui.get_on_ac_known()).then(|| ui.get_on_ac());
        let previous = (self.prefs.refresh_change.clone(), self.prefs.refresh_paused);
        let status = self.display.update(&mut self.prefs, ac, toggled);
        ui.set_refresh_available(status.rates.is_some());
        if let Some((low, high)) = status.rates {
            ui.set_refresh_battery(low as i32);
            ui.set_refresh_ac(high as i32);
        }
        ui.set_refresh_error(status.error);
        ui.set_refresh_paused(status.paused);
        if toggled || previous != (self.prefs.refresh_change.clone(), self.prefs.refresh_paused) {
            self.save_preferences();
        }
    }

    fn tick(&mut self, ui: &AppWindow) {
        let mut service = Snapshot::default();
        if self.demo {
            self.show_demo(ui, self.t0.elapsed());
        } else {
            let result = ask(&self.socket, Request::Get);
            if let Ok((settings, live)) = &result {
                self.diagnostics.reset();
                if !live.unsupported {
                    self.refresh(ui);
                    self.data.settings = *settings;
                    service = service_snapshot(live);
                }
            }
            let unreachable = result.is_err();
            show_service(ui, &self.data, result);
            if unreachable {
                self.diagnostics.update(ui);
            }
            if !ui.get_service_ok() {
                self.last_charge = None;
                self.editor = None;
            }
        }
        #[cfg(not(windows))]
        let service = self
            .backend
            .as_ref()
            .map(LinuxBackend::snapshot)
            .unwrap_or(service);
        let s = if self.demo {
            let extra = if self.cpu.len() == HISTORY {
                self.t0.elapsed().as_secs() as usize / TICK.as_secs() as usize
            } else {
                0
            };
            demo_snapshot(self.cpu.len() + extra)
        } else {
            service
        };
        self.update_readings(ui, &s);
        self.refresh_gpu(ui);
        self.refresh_history(ui);
        self.refresh_gpu_apps(ui);
        if ui.get_service_ok() {
            self.refresh_features(ui);
        }
        self.update_refresh(ui, false);
        self.redraw(ui);
        #[cfg(not(windows))]
        let power = self
            .rapl
            .as_mut()
            .and_then(|r| r.watts(self.t0.elapsed().as_secs_f64()));
        #[cfg(windows)]
        let power = None;
        if let Some(w) = if self.demo {
            Some(38.0)
        } else {
            power.or_else(|| ui.get_package_watts().parse().ok())
        } {
            ui.set_power(format!("{w:.0}").into());
            ui.set_power_frac(w / 157.0);
        } else {
            ui.set_power("".into());
            ui.set_power_frac(0.0);
        }
        if let Some(text) = self.change_notice(ui) {
            notify(text);
        }
        self.sync_tray(ui);
    }

    fn running(&self, ui: &AppWindow) -> Option<(u8, bool)> {
        if self.demo || !ui.get_service_ok() {
            return None;
        }
        Some((mode_id(&self.data, ui.get_active_mode())?, ui.get_gmode()))
    }

    /// Text for a mode change that did not start in this window or its tray menu.
    fn change_notice(&self, ui: &AppWindow) -> Option<String> {
        let (before, now) = (self.seen.get()?, self.running(ui)?);
        if before == now || !self.prefs.notify_changes {
            return None;
        }
        Some(if now.1 {
            "G-Mode".into()
        } else {
            ui.get_override_status().into()
        })
    }

    fn refresh_gpu(&self, ui: &AppWindow) {
        let gpu = if ui.get_page() == 4 && ui.window().is_visible() && ui.get_service_ok() {
            if self.demo {
                demo_gpu()
            } else {
                ask_line(&self.socket, Request::Gpu)
                    .and_then(|line| GpuReadings::parse(&line))
                    .unwrap_or_default()
            }
        } else {
            GpuReadings::default()
        };
        show_gpu_readings(ui, &gpu);
    }

    fn update_readings(&mut self, ui: &AppWindow, s: &Snapshot) {
        let asleep = s.gpu_awake == Some(false);
        ui.set_driver_found(self.demo || asleep || !s.temps.is_empty() || !s.fans.is_empty());
        let cpu = temp(s, "CPU");
        let gpu = temp(s, "GPU");
        ui.set_gpu_asleep(asleep);
        ui.set_cpu_available(cpu.is_some());
        ui.set_gpu_available(gpu.is_some());
        ui.set_fan_available(!s.fans.is_empty());
        for (q, v) in [(&mut self.cpu, cpu), (&mut self.gpu, gpu)] {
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
        ui.set_sensor_lines(ModelRc::new(VecModel::from(
            s.temps
                .iter()
                .map(|r| format!("{} · {:.0} °C", r.label, r.value).into())
                .chain(
                    s.fans
                        .iter()
                        .map(|r| format!("{} · {:.0} rpm", r.label, r.value).into()),
                )
                .collect::<Vec<SharedString>>(),
        )));
    }

    fn show_demo(&self, ui: &AppWindow, elapsed: Duration) {
        let procs = if elapsed.as_secs() % 40 < 20 {
            vec![ProcInfo {
                comm: "blender".into(),
                steam: false,
            }]
        } else {
            Vec::new()
        };
        let (active, why) = if self.demo_gmode {
            (2, "gmode".into())
        } else {
            self.data.decide(&procs, Some(true), None)
        };
        show_live(
            ui,
            &self.data,
            self.data.settings,
            &Live {
                active,
                why,
                custom: true,
                boost: ui.get_service_boost() as u8,
                ..Live::default()
            },
        );
    }

    fn refresh_features(&mut self, ui: &AppWindow) {
        if self.demo {
            if !ui.get_cap_health() {
                ui.set_cap_health(true);
                ui.set_cap_charge(true);
                ui.set_cap_charge_once(!ui.get_windows_platform() && !ui.get_standard_charge());
                ui.set_cap_power(true);
                ui.set_cap_power_unplug(!ui.get_windows_platform());
                ui.set_cap_kbd(true);
                ui.set_cap_kbd_unplug(!ui.get_windows_platform());
                ui.set_cap_timeout(true);
                ui.set_cap_fnlock(true);
                ui.set_cap_gmode(true);
                ui.set_cap_gmode_unplug(true);
                ui.set_cap_dboost(!ui.get_windows_platform());
                ui.set_battery_health("94".into());
                ui.set_battery_cycles("126".into());
                ui.set_battery_capacity("78".into());
                ui.set_battery_status(4);
                ui.set_on_ac(true);
                ui.set_freq_ac("0".into());
                ui.set_freq_dc("0".into());
                ui.set_pl1("85".into());
                ui.set_pl2("191".into());
                ui.set_package_watts("38".into());
                let options = || {
                    ModelRc::new(VecModel::from(
                        TIMEOUTS
                            .iter()
                            .map(|s| SharedString::from(*s))
                            .collect::<Vec<_>>(),
                    ))
                };
                ui.set_timeout_ac_options(options());
                ui.set_timeout_batt_options(options());
            }
            return;
        }
        let caps = ask_line(&self.socket, Request::Feature(Command::Caps)).unwrap_or_default();
        let caps = fields(&caps);
        let has = |key| caps.get(key) == Some(&"1");
        ui.set_cap_health(has("health"));
        ui.set_cap_charge(has("charge"));
        ui.set_bios_password_set(caps.get("bioswhy") == Some(&"password"));
        ui.set_cap_power(has("power"));
        ui.set_power_managed_by_thermald(caps.get("powerwhy") == Some(&"thermald"));
        ui.set_power_managed_by_firmware(caps.get("powerwhy") == Some(&"firmware"));
        ui.set_cap_kbd(has("kbd"));
        ui.set_cap_timeout(has("timeout"));
        ui.set_cap_fnlock(has("fnlock"));
        ui.set_cap_gmode(has("gmode"));
        ui.set_cap_dboost(!ui.get_windows_platform() && has("dboost"));
        ui.set_dboost_on(has("dbooston"));
        ui.set_dboost_active(has("dboostactive"));
        ui.set_on_ac_known(false);
        let Ok(line) = ask_line(&self.socket, Request::Feature(Command::Info)) else {
            return;
        };
        let info = fields(&line);
        let value = |key| info.get(key).copied().unwrap_or("-");
        let display = |key| SharedString::from(if value(key) == "-" { "–" } else { value(key) });
        let int = |key| value(key).parse::<i32>().unwrap_or_default();
        ui.set_battery_health(display("health"));
        ui.set_battery_cycles(display("cycles"));
        ui.set_battery_capacity(display("capacity"));
        ui.set_battery_status(match value("status") {
            "Charging" => 1,
            "Discharging" => 2,
            "Full" => 3,
            "Not_charging" => 4,
            _ => 0,
        });
        ui.set_battery_watts(
            value("battwatts")
                .parse::<f32>()
                .map_or(0, |w| w.round() as i32),
        );
        ui.set_battery_minutes(value("battmin").parse().unwrap_or(-1));
        ui.set_on_ac(value("ac") == "1");
        ui.set_on_ac_known(matches!(value("ac"), "0" | "1"));
        let charge = (int("start"), int("stop"), value("standard") == "1");
        if self.last_charge != Some(charge) && charge.0 >= 50 && charge.1 >= charge.0 + 5 {
            self.last_charge = Some(charge);
            ui.set_charge_start(charge.0);
            ui.set_charge_stop(charge.1);
            ui.set_charge_adjusted(false);
        }
        let once = value("chargeonce") == "1";
        ui.set_cap_charge_once(info.contains_key("chargeonce"));
        ui.set_charge_once(once);
        // The limit stays selected while a one-time charge lifts it.
        ui.set_standard_charge(charge.2 && !once);
        let watts = |key| {
            value(key).parse::<f64>().map_or("–".into(), |v| {
                SharedString::from(format!("{:.0}", v / 1e6))
            })
        };
        ui.set_freq_ac(display("freqac"));
        ui.set_freq_dc(display("freqdc"));
        ui.set_pl1(watts("pl1"));
        ui.set_pl2(watts("pl2"));
        ui.set_package_watts(display("watts"));
        ui.set_power_preset(value("preset").parse().unwrap_or(1));
        ui.set_cap_power_unplug(info.contains_key("powerunplug"));
        ui.set_power_unplug(value("powerunplug") == "1");
        ui.set_keyboard_level(int("level"));
        ui.set_cap_kbd_unplug(info.contains_key("kbdunplug"));
        ui.set_kbd_unplug(value("kbdunplug") == "1");
        ui.set_cap_gmode_unplug(info.contains_key("gmodeunplug"));
        ui.set_gmode_unplug(value("gmodeunplug") == "1");
        ui.set_timeout_ac(display("timeoutac"));
        ui.set_timeout_batt(display("timeoutbatt"));
        let options = |key| {
            ModelRc::new(VecModel::from(
                caps.get(key)
                    .copied()
                    .unwrap_or("")
                    .split(',')
                    .map(SharedString::from)
                    .collect::<Vec<_>>(),
            ))
        };
        ui.set_timeout_ac_options(options("acopts"));
        ui.set_timeout_batt_options(options("battopts"));
        ui.set_fnlock(value("fnlock") == "Enabled");
        ui.set_pending_reboot(value("pending") == "1");
    }

    fn change_feature(&mut self, ui: &AppWindow, line: &str) {
        if !ui.get_service_ok() {
            return;
        }
        let Ok(command) = Command::parse(line) else {
            ui.set_feature_error(true);
            return;
        };
        let charge_changed = matches!(command, Command::Charge(..) | Command::Standard);
        if self.demo {
            self.refresh_features(ui);
            match command {
                Command::Charge(a, b) => {
                    ui.set_charge_start(a.into());
                    ui.set_charge_stop(b.into());
                    ui.set_standard_charge(false);
                    ui.set_charge_once(false);
                    ui.set_cap_charge_once(!ui.get_windows_platform() && b < 100);
                }
                Command::Standard => {
                    ui.set_standard_charge(true);
                    ui.set_charge_once(false);
                    ui.set_cap_charge_once(false);
                }
                Command::ChargeOnce(on) => {
                    if on && !ui.get_cap_charge_once() {
                        ui.set_feature_error(true);
                        return;
                    }
                    ui.set_charge_once(on);
                }
                Command::Power(n) => {
                    ui.set_power_preset(n.into());
                    ui.set_pl1(["55", "85", "115"][n as usize].into());
                    let frequency = if n == 0 { "3000" } else { "0" };
                    ui.set_freq_ac(frequency.into());
                    ui.set_freq_dc(frequency.into());
                }
                Command::PowerUnplug(on) => ui.set_power_unplug(on),
                Command::Keyboard(n) => ui.set_keyboard_level(n.into()),
                Command::KeyboardUnplug(on) => ui.set_kbd_unplug(on),
                Command::GModeUnplug(on) => ui.set_gmode_unplug(on),
                Command::Timeout(a, b) => {
                    ui.set_timeout_ac(a.into());
                    ui.set_timeout_batt(b.into());
                }
                Command::FnLock(on) => {
                    if ui.get_fnlock() != on {
                        ui.set_pending_reboot(true);
                    }
                    ui.set_fnlock(on);
                }
                Command::DynamicBoost(on) => {
                    ui.set_dboost_on(on);
                    ui.set_dboost_active(on);
                }
                Command::GMode(on) => {
                    self.demo_gmode = on;
                    self.show_demo(ui, self.t0.elapsed());
                    self.redraw(ui);
                }
                _ => {}
            }
            if charge_changed {
                ui.set_charge_adjusted(false);
            }
            ui.set_feature_error(false);
        } else {
            let result = ask(&self.socket, Request::Feature(command));
            ui.set_feature_error(result.is_err());
            if let Ok((settings, live)) = result {
                self.data.settings = settings;
                show_live(ui, &self.data, settings, &live);
                if charge_changed {
                    self.last_charge = None;
                    ui.set_charge_adjusted(false);
                }
                self.refresh_features(ui);
                self.redraw(ui);
            }
        }
        self.sync_tray(ui);
    }

    fn sync_tray(&self, ui: &AppWindow) {
        self.seen.set(self.running(ui));
        if let Some(tray) = self.tray.as_ref().and_then(slint::Weak::upgrade) {
            tray.set_service_ok(ui.get_service_ok());
            tray.set_mode_labels(ui.get_mode_labels());
            tray.set_active_mode(ui.get_active_mode());
            tray.set_smart(ui.get_smart());
            tray.set_gmode(ui.get_gmode());
            tray.set_cap_gmode(ui.get_cap_gmode());
            tray.set_cpu_reading(if ui.get_cpu_available() {
                format!("{:.0}", ui.get_cpu_temp()).into()
            } else {
                "–".into()
            });
        }
    }

    fn mode_labels(&self, ui: &AppWindow) {
        let labels = (0..ui.get_mode_count())
            .map(|i| ui.invoke_mode_info(i).title)
            .collect::<Vec<_>>();
        ui.set_mode_labels(ModelRc::new(VecModel::from(labels)));
    }

    fn sync_models(&self, ui: &AppWindow) {
        let custom = self
            .data
            .modes
            .values()
            .map(|m| ModeInfo {
                title: m.name.clone().into(),
                icon: m.icon.clone().into(),
                desc: "".into(),
            })
            .collect::<Vec<_>>();
        ui.set_custom_modes(ModelRc::new(VecModel::from(custom)));
        let mut infos = curves();
        infos.extend(self.data.modes.values().map(custom_curve_info));
        ui.set_curves(ModelRc::new(VecModel::from(infos)));
        self.mode_labels(ui);
        ui.set_rules(ModelRc::new(VecModel::from(
            self.data
                .rules
                .iter()
                .map(|r| RuleInfo {
                    app: r.app().into(),
                    mode: mode_index(&self.data, r.mode),
                })
                .collect::<Vec<_>>(),
        )));
        ui.set_battery_limit(self.data.battery.into());
    }

    fn refresh(&mut self, ui: &AppWindow) {
        let before = self.data.clone();
        if let Ok(modes) =
            ask_line(&self.socket, Request::Modes).and_then(|line| ipc::parse_modes_reply(&line))
        {
            self.data.modes = modes;
        }
        if let Ok((rules, battery)) =
            ask_line(&self.socket, Request::Rules).and_then(|line| ipc::parse_rules_reply(&line))
        {
            self.data.rules = rules;
            self.data.battery = battery;
        }
        if before != self.data {
            let selected = mode_id(&before, ui.get_rule_mode());
            self.sync_models(ui);
            if ui.get_adding_rule() {
                ui.set_rule_mode(selected.map_or(1, |id| mode_index(&self.data, id)));
            }
        }
    }

    fn change(&mut self, ui: &AppWindow, req: Request) -> bool {
        if !ui.get_service_ok() {
            return false;
        }
        if self.demo {
            let edit = !matches!(req, Request::Set { .. });
            if let Err(e) = self.data.execute(req) {
                eprintln!("openg15: {e}");
                return false;
            }
            if edit {
                self.sync_models(ui);
            }
            self.show_demo(ui, self.t0.elapsed());
        } else {
            let edit = !matches!(req, Request::Set { .. });
            match ask(&self.socket, req) {
                Ok((s, l)) if !l.unsupported => {
                    self.data.settings = s;
                    if edit {
                        self.refresh(ui);
                    }
                    show_live(ui, &self.data, s, &l);
                }
                Ok((s, l)) => {
                    show_service(ui, &self.data, Ok((s, l)));
                    self.sync_tray(ui);
                    return false;
                }
                Err(e) => {
                    eprintln!("openg15: {e}");
                    return false;
                }
            }
        }
        self.redraw(ui);
        self.sync_tray(ui);
        true
    }

    fn send(&mut self, ui: &AppWindow) {
        if !self.change(ui, screen_request(ui, &self.data)) {
            let result = ask(&self.socket, Request::Get);
            if let Ok((settings, live)) = &result
                && !live.unsupported
            {
                self.data.settings = *settings;
            }
            show_service(ui, &self.data, result);
            self.redraw(ui);
            self.sync_tray(ui);
        }
    }

    fn open_editor(&mut self, ui: &AppWindow, index: i32, edit: bool) {
        let id = mode_id(&self.data, index);
        let mut mode = id
            .and_then(|id| self.data.modes.get(&id).cloned())
            .unwrap_or_else(|| {
                let curve = self.data.curve(id.unwrap_or(1));
                CustomMode {
                    name: String::new(),
                    icon: if index >= 0 {
                        ui.invoke_mode_info(index).icon.to_string()
                    } else {
                        String::new()
                    },
                    points: curve
                        .points()
                        .iter()
                        .map(|p| (p.temp_c as u8, p.boost))
                        .collect(),
                }
            });
        if !edit {
            mode.name.clear();
        }
        ui.set_edit_name(mode.name.clone().into());
        ui.set_edit_icon(mode.icon.clone().into());
        ui.set_editing_existing(edit);
        ui.set_edit_error(false);
        self.editor = Some((id.filter(|_| edit), mode));
        self.selected_point = 0;
        ui.set_editing(true);
        self.update_editor(ui);
    }

    fn update_editor(&self, ui: &AppWindow) {
        if let Some((_, mode)) = &self.editor {
            let mut preview = mode.clone();
            preview.name = "Preview".into();
            preview.icon.clear();
            ui.set_edit_curve(custom_curve_info(&preview));
            ui.set_edit_points(ModelRc::new(VecModel::from(
                mode.points
                    .iter()
                    .map(|&(t, b)| EditPoint {
                        temp: t.into(),
                        boost: b.into(),
                    })
                    .collect::<Vec<_>>(),
            )));
            ui.set_edit_selected(self.selected_point as i32);
            ui.set_edit_can_add(
                mode.points.len() < 8
                    && (mode.points[0].0 > 30
                        || mode.points.last().unwrap().0 < 100
                        || mode.points.windows(2).any(|p| p[1].0 - p[0].0 > 1)),
            );
            ui.set_edit_can_remove(mode.points.len() > 2);
        }
    }

    fn drag(&mut self, ui: &AppWindow, temp: i32, boost: i32, start: bool) {
        if let Some((_, mode)) = &mut self.editor {
            if start {
                self.selected_point = mode
                    .points
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, p)| {
                        (i32::from(p.0) - temp).pow(2) * 2 + (i32::from(p.1) - boost).pow(2)
                    })
                    .unwrap()
                    .0;
                self.update_editor(ui);
                return;
            }
            let i = self.selected_point;
            let (min_t, min_b) = if i == 0 {
                (30, 0)
            } else {
                (mode.points[i - 1].0 + 1, mode.points[i - 1].1)
            };
            let (max_t, max_b) = if i + 1 == mode.points.len() {
                (100, 100)
            } else {
                (mode.points[i + 1].0 - 1, mode.points[i + 1].1)
            };
            mode.points[i] = (
                temp.clamp(min_t.into(), max_t.into()) as u8,
                boost.clamp(min_b.into(), max_b.into()) as u8,
            );
            self.update_editor(ui);
        }
    }

    fn add_point(&mut self, ui: &AppWindow) {
        if let Some((_, mode)) = &mut self.editor
            && mode.points.len() < 8
        {
            let gap = mode
                .points
                .windows(2)
                .enumerate()
                .max_by_key(|(_, p)| p[1].0 - p[0].0);
            if let Some((i, p)) = gap.filter(|(_, p)| p[1].0 - p[0].0 > 1) {
                let point = ((p[0].0 + p[1].0) / 2, (p[0].1 + p[1].1) / 2);
                mode.points.insert(i + 1, point);
                self.selected_point = i + 1;
            } else if mode.points[0].0 > 30 {
                mode.points.insert(0, (30, mode.points[0].1));
                self.selected_point = 0;
            } else if mode.points.last().unwrap().0 < 100 {
                mode.points.push((100, mode.points.last().unwrap().1));
                self.selected_point = mode.points.len() - 1;
            }
            self.update_editor(ui);
        }
    }

    fn remove_point(&mut self, ui: &AppWindow) {
        if let Some((_, mode)) = &mut self.editor
            && mode.points.len() > 2
        {
            mode.points.remove(self.selected_point);
            self.selected_point = self.selected_point.min(mode.points.len() - 1);
            self.update_editor(ui);
        }
    }
}

fn custom_curve_info(mode: &CustomMode) -> CurveInfo {
    let curve = mode.curve().expect("validated curve");
    let (line, area) = curve_paths(&curve, 700.0, 100.0);
    let full = (30..=95)
        .find(|&t| curve.boost_at(t as f32) == 100)
        .unwrap_or(95);
    let ceiling = if full < 95 {
        mode.points
            .iter()
            .rev()
            .find(|&&(t, b)| i32::from(t) < full && b < 100)
            .map_or(100, |p| p.1)
    } else {
        curve.boost_at(94.0)
    };
    CurveInfo {
        line,
        area,
        ceiling: ceiling.into(),
        noise: noise_db(ceiling).round() as i32,
        full,
    }
}

fn running_apps(demo: bool) -> Vec<SharedString> {
    if demo {
        return ["blender", "freecad", "gamescope", "obs", "firefox"]
            .map(SharedString::from)
            .to_vec();
    }
    let mut apps = std::collections::BTreeSet::new();
    #[cfg(not(windows))]
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten() {
            if !entry
                .file_name()
                .as_encoded_bytes()
                .iter()
                .all(u8::is_ascii_digit)
            {
                continue;
            }
            let path = entry.path();
            if !std::fs::read(path.join("cmdline")).is_ok_and(|cmd| !cmd.is_empty()) {
                continue;
            }
            if let Ok(comm) = std::fs::read_to_string(path.join("comm")) {
                let name = comm.trim_end_matches('\n');
                if openg15_core::rules::validate_app(name).is_ok() {
                    apps.insert(name.to_string());
                }
            }
        }
    }
    #[cfg(windows)]
    for proc in openg15_core::processes_windows::scan_processes(Path::new("/")) {
        if openg15_core::rules::validate_app(&proc.comm).is_ok() {
            apps.insert(proc.comm);
        }
    }
    apps.into_iter().map(SharedString::from).collect()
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

#[cfg(any(windows, test))]
fn initial_window_size(client_width: f32, client_height: f32) -> (f32, f32) {
    let scale = (client_width / 1180.0)
        .min(client_height / 788.0)
        .clamp(0.0, 1.0);
    (
        (1180.0 * scale).floor().max(900.0),
        (788.0 * scale).floor().max(600.0),
    )
}

#[cfg(windows)]
fn fit_initial_window(ui: &AppWindow) {
    use windows_sys::Win32::Foundation::{POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    };
    use windows_sys::Win32::UI::HiDpi::{
        AdjustWindowRectExForDpi, GetDpiForMonitor, GetDpiForSystem, MDT_EFFECTIVE_DPI,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, WS_OVERLAPPEDWINDOW};
    let mut cursor = POINT::default();
    let mut monitor = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let mut frame = RECT::default();
    // SAFETY: monitor and DPI APIs write to initialized, correctly sized structures.
    let (area, dpi) = unsafe {
        GetCursorPos(&mut cursor);
        let handle = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        if GetMonitorInfoW(handle, &mut monitor) == 0 {
            return;
        }
        let mut dpi = GetDpiForSystem().max(96);
        let mut monitor_dpi = 0;
        let mut dpi_y = 0;
        if GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut monitor_dpi, &mut dpi_y) >= 0
            && monitor_dpi > 0
        {
            dpi = monitor_dpi;
        }
        if AdjustWindowRectExForDpi(&mut frame, WS_OVERLAPPEDWINDOW, 0, 0, dpi) == 0 {
            frame = RECT {
                right: (16 * dpi / 96) as i32,
                bottom: (48 * dpi / 96) as i32,
                ..Default::default()
            };
        }
        (monitor.rcWork, dpi)
    };
    let scale = dpi as f32 / 96.0;
    let frame_width = frame.right - frame.left;
    let frame_height = frame.bottom - frame.top;
    let (width, height) = initial_window_size(
        (area.right - area.left - frame_width) as f32 / scale,
        (area.bottom - area.top - frame_height) as f32 / scale,
    );
    let x = area.left
        + ((area.right - area.left - frame_width - (width * scale).round() as i32) / 2).max(0);
    let y = area.top
        + ((area.bottom - area.top - frame_height - (height * scale).round() as i32) / 2).max(0);
    ui.window().set_position(slint::PhysicalPosition::new(x, y));
    ui.window().set_size(slint::LogicalSize::new(width, height));
}

fn main() -> Result<(), slint::PlatformError> {
    let args: Vec<String> = std::env::args().collect();
    let socket = PathBuf::from(
        args.iter()
            .position(|a| a == "--socket")
            .and_then(|i| args.get(i + 1).cloned())
            .unwrap_or_else(|| ipc::SOCKET.into()),
    );
    if args.get(1).is_some_and(|a| a == "--toggle-gmode") {
        match ipc::toggle_gmode(&socket) {
            Ok(on) => {
                #[cfg(not(target_os = "linux"))]
                let _ = on;
                #[cfg(target_os = "linux")]
                {
                    let prefs = preferences::config_path()
                        .map(|path| Preferences::load(&path))
                        .unwrap_or_default();
                    if shortcut_should_notify(Path::new("/proc"), std::process::id(), &prefs) {
                        send_notification(if on { "G-Mode on" } else { "G-Mode off" });
                    }
                }
            }
            Err(e) => {
                eprintln!("openg15: {e}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    #[cfg(windows)]
    if let Err(e) = openg15_core::windows::set_app_id() {
        eprintln!("openg15: application ID: {e}");
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "Usage: openg15 [--demo] [--hidden] [--page N] [--mode N] [--socket PATH] [--lang CODE]"
        );
        println!(
            "  --lang CODE  Language for this run ({})",
            LANGUAGES.join(", ")
        );
        return Ok(());
    }
    if args.iter().any(|a| a == "--display-modes") {
        #[cfg(not(test))]
        display::print_modes();
        return Ok(());
    }
    #[cfg(not(test))]
    if let Some(action) = args.get(1) {
        let result = match action.as_str() {
            "--restore-display" => Some(display::restore_display()),
            "--test-lower-refresh" => Some(display::test_lower_refresh()),
            _ => None,
        };
        if let Some(result) = result {
            if let Err(e) = result {
                eprintln!("openg15: {e}");
                std::process::exit(1);
            }
            return Ok(());
        }
    }
    // Desktops match the window to openg15.desktop (icon, name) through the app id / WM_CLASS.
    #[cfg(target_os = "linux")]
    slint::BackendSelector::new()
        .with_winit_window_attributes_hook(|attributes| {
            use slint::winit_030::winit::platform::{wayland, x11};
            let attributes =
                wayland::WindowAttributesExtWayland::with_name(attributes, "openg15", "openg15");
            x11::WindowAttributesExtX11::with_name(attributes, "openg15", "openg15")
        })
        .select()?;
    let ui = AppWindow::new()?;
    ui.set_windows_platform(cfg!(windows));
    #[cfg(not(test))]
    ui.set_refresh_supported(display::available() && !args.iter().any(|a| a == "--demo"));
    #[cfg(windows)]
    fit_initial_window(&ui);
    ui.set_curves(ModelRc::new(VecModel::from(curves())));
    ui.set_version(env!("CARGO_PKG_VERSION").into());
    let demo = args.iter().any(|a| a == "--demo");
    let config = preferences::config_path();
    let prefs = config.as_deref().map(Preferences::load).unwrap_or_default();
    let language_override = args
        .iter()
        .position(|a| a == "--lang")
        .and_then(|i| args.get(i + 1))
        .and_then(|code| preferences::index(&LANGUAGES, code));
    let initial_mode = args
        .iter()
        .position(|a| a == "--mode")
        .and_then(|i| args.get(i + 1)?.parse::<u8>().ok());
    // `--page N` follows the sidebar order.
    if let Some(p) = args
        .iter()
        .position(|a| a == "--page")
        .and_then(|i| args.get(i + 1)?.parse::<i32>().ok())
    {
        ui.set_page(p);
    }
    #[cfg(windows)]
    let _hotkey = if demo {
        None
    } else {
        let hotkey = hotkey::Hotkey::start(socket.clone());
        ui.set_g_key_unavailable(hotkey.is_none());
        hotkey
    };
    let state = Rc::new(RefCell::new(State {
        demo,
        demo_gmode: false,
        diagnostics: Default::default(),
        socket,
        #[cfg(not(windows))]
        backend: (!demo)
            .then(|| LinuxBackend::detect(Path::new("/")).ok())
            .flatten(),
        #[cfg(not(windows))]
        rapl: (!demo).then(|| Rapl::detect(Path::new("/")).ok()).flatten(),
        history: Default::default(),
        cpu: VecDeque::with_capacity(HISTORY),
        gpu: VecDeque::with_capacity(HISTORY),
        t0: Instant::now(),
        prefs,
        display: Default::default(),
        config,
        language_override,
        data: Configuration::default(),
        editor: None,
        selected_point: 0,
        last_charge: None,
        tray: None,
        seen: Default::default(),
    }));
    {
        let mut st = state.borrow_mut();
        st.apply_preferences(&ui);
        st.sync_models(&ui);
        if demo {
            if let Some(id) = initial_mode.filter(|&id| st.data.has_mode(id)) {
                st.data.settings.mode = id;
            }
            ui.set_service_ok(true);
            ui.set_service_custom(true);
            ui.set_service_boost(12);
        }
        // In demo mode pre-fill the chart so the screen looks like after 10 minutes.
        for _ in 0..if demo { HISTORY } else { 1 } {
            st.tick(&ui);
        }
        if !demo && let Some(id) = initial_mode.filter(|&id| st.data.has_mode(id)) {
            st.change(
                &ui,
                Request::Set {
                    mode: Some(id),
                    steady: None,
                    predictive: None,
                    auto: None,
                },
            );
        }
    }

    match autostart::enabled() {
        Ok(on) => ui.set_start_with_system(on),
        Err(e) => {
            eprintln!("openg15: startup: {e}");
            ui.set_startup_error(true);
        }
    }
    connect_callbacks(&ui, &state, open_url);
    let tray = match AppTray::new() {
        Ok(tray) => {
            state.borrow_mut().tray = Some(tray.as_weak());
            state.borrow().sync_tray(&ui);
            Some(tray)
        }
        Err(e) => {
            eprintln!("openg15: tray: {e}");
            None
        }
    };
    let hidden_start = Rc::new(Cell::new(
        tray.is_some() && args.iter().any(|a| a == "--hidden"),
    ));
    if let Some(tray) = &tray {
        let opened = hidden_start.clone();
        let quitting = hidden_start.clone();
        connect_tray(
            tray,
            &ui,
            move || opened.set(false),
            move || {
                quitting.set(false);
                if let Err(e) = slint::quit_event_loop() {
                    eprintln!("openg15: quit: {e}");
                }
            },
        );
    }
    let weak = ui.as_weak();
    ui.window().on_close_requested(move || {
        if let Some(ui) = weak.upgrade()
            && !ui.get_keep_in_tray()
            && let Err(e) = slint::quit_event_loop()
        {
            eprintln!("openg15: quit: {e}");
        }
        slint::CloseRequestResponse::HideWindow
    });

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
    if hidden_start.get() {
        // Slint 1.19 registers the native tray asynchronously and holds a keepalive
        // only on success. A temporary keepalive lets a failed hidden launch exit
        // the first loop, so we can fall back to showing the window.
        let guard = slint::private_unstable_api::ensure_context()?.keep_alive();
        slint::platform::update_timers_and_animations();
        slint::Timer::single_shot(Duration::ZERO, move || drop(guard));
        slint::run_event_loop()?;
        if hidden_start.get() {
            ui.run()?;
        }
    } else {
        ui.run()?;
    }
    Ok(())
}

fn tray_action(weak: &slint::Weak<AppWindow>, action: impl FnOnce(AppWindow) + 'static) {
    // Let Slint finish the native menu activation before updating the window and menu.
    let weak = weak.clone();
    slint::Timer::single_shot(Duration::ZERO, move || {
        if let Some(ui) = weak.upgrade() {
            action(ui);
        }
    });
}

fn connect_tray(
    tray: &AppTray,
    ui: &AppWindow,
    opened: impl Fn() + 'static,
    quit: impl Fn() + 'static,
) {
    let weak = ui.as_weak();
    tray.on_select_mode(move |mode| {
        tray_action(&weak, move |ui| ui.invoke_mode_selected(mode));
    });
    let weak = ui.as_weak();
    tray.on_toggle_smart(move || {
        tray_action(&weak, |ui| ui.invoke_smart_changed(!ui.get_smart()));
    });
    let weak = ui.as_weak();
    tray.on_toggle_gmode(move || {
        tray_action(&weak, |ui| {
            if ui.get_cap_gmode() {
                ui.invoke_feature_command(
                    if ui.get_gmode() {
                        "gmode off"
                    } else {
                        "gmode on"
                    }
                    .into(),
                );
            }
        });
    });
    let weak = ui.as_weak();
    tray.on_open_window(move || {
        if let Some(ui) = weak.upgrade() {
            if let Err(e) = ui.show() {
                eprintln!("openg15: show window: {e}");
                return;
            }
            opened();
            ui.window().set_minimized(false);
            use slint::winit_030::WinitWindowAccessor;
            ui.window()
                .with_winit_window(|window| window.focus_window());
        }
    });
    tray.on_quit(quit);
}

/// Linux only: the tray library has no notifications of its own.
fn notify(text: String) {
    if cfg!(all(target_os = "linux", not(test))) {
        std::thread::spawn(move || send_notification(&text));
    }
}

fn send_notification(text: &str) {
    let _ = std::process::Command::new("notify-send")
        .args(["-a", "OpenG15", "-i", "openg15", "-t", "2000", "--", text])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

#[cfg(target_os = "linux")]
fn shortcut_should_notify(proc: &Path, own_pid: u32, prefs: &Preferences) -> bool {
    prefs.notify_changes && !tray_app_running(proc, own_pid)
}

/// Whether the tray app is running, so `--toggle-gmode` does not notify twice.
#[cfg(target_os = "linux")]
fn tray_app_running(proc: &Path, own_pid: u32) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(own) = std::fs::metadata(proc.join(own_pid.to_string())) else {
        return false;
    };
    std::fs::read_dir(proc).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            entry.file_name() != *own_pid.to_string()
                && std::fs::read_to_string(entry.path().join("comm"))
                    .is_ok_and(|comm| comm.trim_end() == "openg15")
                && std::fs::read(entry.path().join("cmdline")).is_ok_and(|line| {
                    !line
                        .split(|&b| b == 0)
                        .any(|arg| arg == b"--toggle-gmode" || arg == b"--demo")
                })
                && entry.metadata().is_ok_and(|m| m.uid() == own.uid())
        })
    })
}

fn open_url(url: &str) {
    let url = url.to_owned();
    std::thread::spawn(move || {
        #[cfg(not(windows))]
        let result = std::process::Command::new("xdg-open").arg(url).status();
        #[cfg(windows)]
        let result = std::process::Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", &url])
            .status();
        if let Err(e) = result {
            eprintln!("openg15: open GitHub: {e}");
        }
    });
}

fn connect_callbacks(
    ui: &AppWindow,
    state: &Rc<RefCell<State>>,
    open_url: impl Fn(&str) + 'static,
) {
    ui.global::<UiUtilities>().on_model_index(|model, value| {
        model
            .iter()
            .position(|entry| entry == value)
            .map_or(-1, |index| index as i32)
    });
    ui.global::<UiUtilities>().on_filter_apps(|model, query| {
        let query = query.trim().to_ascii_lowercase();
        if query.is_empty() {
            return model;
        }
        ModelRc::new(VecModel::from(
            model
                .iter()
                .filter(|name| name.to_ascii_lowercase().contains(&query))
                .collect::<Vec<_>>(),
        ))
    });
    let (weak, st) = (ui.as_weak(), state.clone());
    ui.on_history_range_changed(move |range| {
        if let Some(ui) = weak.upgrade() {
            ui.set_history_range(range);
            st.borrow_mut().refresh_history(&ui);
        }
    });
    let (weak, st) = (ui.as_weak(), state.clone());
    ui.on_feature_command(move |line| {
        if let Some(ui) = weak.upgrade() {
            st.borrow_mut().change_feature(&ui, &line);
        }
    });
    let weak = ui.as_weak();
    ui.on_validate_rule(move |name| {
        if let Some(ui) = weak.upgrade() {
            ui.set_rule_valid(openg15_core::rules::validate_app(&name).is_ok());
        }
    });

    let open_url = Rc::new(open_url);
    let github = open_url.clone();
    ui.on_open_github(move || github("https://github.com/Berkayr/OpenG15"));
    ui.on_open_help(move |hardware| {
        open_url(if hardware {
            first_run::HARDWARE_REPORT
        } else {
            first_run::INSTALL
        })
    });
    let (weak, st) = (ui.as_weak(), state.clone());
    ui.on_mode_selected(move |mode| {
        if let Some(ui) = weak.upgrade() {
            if !ui.get_service_ok() || mode_id(&st.borrow().data, mode).is_none() {
                return;
            }
            ui.set_chosen_mode(mode);
            st.borrow_mut().send(&ui);
        }
    });
    let (weak, st) = (ui.as_weak(), state.clone());
    ui.on_smart_changed(move |on| {
        if let Some(ui) = weak.upgrade()
            && ui.get_service_ok()
        {
            ui.set_smart(on);
            st.borrow_mut().send(&ui);
        }
    });
    let (weak, st) = (ui.as_weak(), state.clone());
    ui.on_options_changed(move || {
        if let Some(ui) = weak.upgrade() {
            st.borrow_mut().send(&ui);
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
    let (weak, st) = (ui.as_weak(), state.clone());
    ui.on_notify_changes_changed(move |on| {
        if let Some(ui) = weak.upgrade() {
            let mut st = st.borrow_mut();
            st.prefs.notify_changes = on;
            st.save_preferences();
            ui.set_notify_changes(on);
        }
    });
    let (weak, st) = (ui.as_weak(), state.clone());
    ui.on_keep_in_tray_changed(move |on| {
        if let Some(ui) = weak.upgrade() {
            let mut st = st.borrow_mut();
            st.prefs.keep_in_tray = on;
            st.save_preferences();
            ui.set_keep_in_tray(on);
        }
    });
    {
        let (weak, st) = (ui.as_weak(), state.clone());
        ui.on_lower_refresh_changed(move |on| {
            if let Some(ui) = weak.upgrade()
                && ui.get_refresh_supported()
                && (!on || ui.get_refresh_available())
            {
                let mut st = st.borrow_mut();
                st.prefs.lower_refresh = on;
                ui.set_lower_refresh(on);
                st.update_refresh(&ui, true);
            }
        });
    }
    let (weak, st) = (ui.as_weak(), state.clone());
    ui.on_start_with_system_changed(move |on| {
        if let Some(ui) = weak.upgrade() {
            // Headless test windows have no persistent configuration.
            if !(cfg!(test) && st.borrow().config.is_none())
                && let Err(e) = autostart::set_enabled(on)
            {
                ui.set_startup_error(true);
                eprintln!("openg15: startup: {e}");
                return;
            }
            ui.set_startup_error(false);
            ui.set_start_with_system(on);
        }
    });
    let (weak, st) = (ui.as_weak(), state.clone());
    ui.on_open_editor(move |index, edit| {
        if let Some(ui) = weak.upgrade()
            && ui.get_service_ok()
        {
            st.borrow_mut().open_editor(&ui, index, edit);
        }
    });
    let (weak, st) = (ui.as_weak(), state.clone());
    ui.on_drag_point(move |t, b, start| {
        if let Some(ui) = weak.upgrade() {
            st.borrow_mut().drag(&ui, t, b, start);
        }
    });
    let (weak, st) = (ui.as_weak(), state.clone());
    ui.on_add_point(move || {
        if let Some(ui) = weak.upgrade() {
            st.borrow_mut().add_point(&ui);
        }
    });
    let (weak, st) = (ui.as_weak(), state.clone());
    ui.on_remove_point(move || {
        if let Some(ui) = weak.upgrade() {
            st.borrow_mut().remove_point(&ui);
        }
    });
    let (weak, st) = (ui.as_weak(), state.clone());
    ui.on_save_mode(move |name, icon| {
        if let Some(ui) = weak.upgrade() {
            let mut st = st.borrow_mut();
            if let Some((id, mut mode)) = st.editor.clone() {
                mode.name = name.to_string();
                mode.icon = icon.to_string();
                if st.change(&ui, Request::ModeSave { id, mode }) {
                    st.editor = None;
                    ui.set_editing(false);
                } else {
                    ui.set_edit_error(true);
                }
            }
        }
    });
    let (weak, st) = (ui.as_weak(), state.clone());
    ui.on_delete_mode(move || {
        if let Some(ui) = weak.upgrade() {
            let mut st = st.borrow_mut();
            if let Some((Some(id), _)) = &st.editor {
                let id = *id;
                if st.change(&ui, Request::ModeDel(id)) {
                    st.editor = None;
                    ui.set_editing(false);
                } else {
                    ui.set_edit_error(true);
                }
            }
        }
    });
    let (weak, st) = (ui.as_weak(), state.clone());
    ui.on_cancel_editor(move || {
        if let Some(ui) = weak.upgrade() {
            st.borrow_mut().editor = None;
            ui.set_editing(false);
        }
    });
    let (weak, st) = (ui.as_weak(), state.clone());
    ui.on_open_rule(move || {
        if let Some(ui) = weak.upgrade()
            && ui.get_service_ok()
        {
            ui.set_running_apps(ModelRc::new(VecModel::from(running_apps(st.borrow().demo))));
            ui.set_app_search("".into());
            ui.set_rule_app("".into());
            ui.set_rule_valid(false);
            ui.set_rule_mode(1);
            ui.set_rule_error(false);
            ui.set_adding_rule(true);
        }
    });
    let (weak, st) = (ui.as_weak(), state.clone());
    ui.on_save_rule(move |app, index| {
        if let Some(ui) = weak.upgrade() {
            let mut st = st.borrow_mut();
            let ok = openg15_core::rules::validate_app(&app).is_ok()
                && mode_id(&st.data, index).is_some_and(|id| {
                    st.change(
                        &ui,
                        Request::RuleAdd {
                            app: app.to_string(),
                            mode: id.to_string(),
                        },
                    )
                });
            ui.set_rule_error(!ok);
            if ok {
                ui.set_adding_rule(false);
            }
        }
    });
    let (weak, st) = (ui.as_weak(), state.clone());
    ui.on_delete_rule(move |app| {
        if let Some(ui) = weak.upgrade() {
            ui.set_rule_error(
                !st.borrow_mut()
                    .change(&ui, Request::RuleDel(app.to_string())),
            );
        }
    });
    let (weak, st) = (ui.as_weak(), state.clone());
    ui.on_move_rule(move |app, up| {
        if let Some(ui) = weak.upgrade() {
            ui.set_rule_error(!st.borrow_mut().change(
                &ui,
                Request::RuleMove {
                    app: app.to_string(),
                    up,
                },
            ));
        }
    });
    let (weak, st) = (ui.as_weak(), state.clone());
    ui.on_battery_changed(move |limit| {
        if let Some(ui) = weak.upgrade() {
            ui.set_rule_error(
                !st.borrow_mut()
                    .change(&ui, Request::BatteryRule(limit as u8)),
            );
        }
    });
}

#[cfg(test)]
mod control_audit;

#[cfg(test)]
mod tests {
    use super::*;
    use slint::Model;

    #[test]
    fn window_fits_scaled_work_area() {
        assert_eq!(initial_window_size(1920.0, 1040.0), (1180.0, 788.0));
        let (w, h) = initial_window_size(1536.0 - 16.0, 824.0 - 48.0);
        assert!(w + 16.0 <= 1536.0 && h + 48.0 <= 824.0);
        assert_eq!(initial_window_size(944.0, 600.0), (900.0, 600.0));
    }

    #[test]
    fn path_is_right_aligned_and_clamped() {
        let q: VecDeque<Option<f32>> = [Some(50.0), Some(120.0)].into_iter().collect();
        let p = path(&q, 299.0, 200.0, 0.0);
        assert!(p.starts_with("M 298.00 100.00 L 299.00 0.00"), "{p}");
        let p = path(&q, 299.0, 70.0, 30.0);
        assert_eq!(p, "M 298.00 50.00 L 299.00 0.00 ");
    }

    #[test]
    fn path_keeps_sleep_gaps_in_the_history() {
        let q = [Some(50.0), Some(60.0), None, Some(70.0), Some(80.0), None]
            .into_iter()
            .collect();
        assert_eq!(
            path(&q, 299.0, 100.0, 0.0),
            "M 294.00 50.00 L 295.00 40.00 M 297.00 30.00 L 298.00 20.00 "
        );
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
    fn gpu_asleep_ui_formatting() {
        let (ui, state, _) = demo_window();
        let update = |line| {
            let (_, live) = ipc::parse_reply(line).unwrap();
            state
                .borrow_mut()
                .update_readings(&ui, &service_snapshot(&live));
        };
        update("ok cpu=49 gpu=48");
        assert_eq!(ui.get_gpu_value(), "48");
        assert_eq!(ui.get_gpu_unit(), "°C");
        update("ok cpu=49 gpu=sleep");
        assert!(ui.get_gpu_asleep());
        assert!(!ui.get_gpu_available());
        assert_eq!(ui.get_gpu_value(), "Asleep");
        assert_eq!(ui.get_gpu_unit(), "");
        assert_eq!(ui.get_gpu_temp(), 0.0);
        assert_eq!(state.borrow().gpu.back(), Some(&None));
        assert!(!ui.get_sensor_lines().iter().any(|r| r.starts_with("GPU")));
        update("ok cpu=49 gpu=-");
        assert!(!ui.get_gpu_asleep());
        assert_eq!(ui.get_gpu_value(), "–");
        update("ok cpu=49 gpu=30");
        assert!(ui.get_gpu_available());
        assert_eq!(ui.get_gpu_value(), "30");
        assert_eq!(state.borrow().gpu.back(), Some(&Some(30.0)));
    }

    #[cfg(not(windows))]
    #[test]
    fn gpu_poll_only_on_visible_health_page_and_clears_old_values() {
        use std::os::unix::net::UnixListener;
        let (ui, state, _) = demo_window();
        let dir = std::env::temp_dir().join(format!("openg15-gpu-ui-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("gpu.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = std::thread::spawn(move || {
            for reply in [
                demo_gpu().reply(),
                "ok gpu state=sleep".into(),
                "ok gpu state=none".into(),
            ] {
                let (mut client, _) = listener.accept().unwrap();
                let mut req = String::new();
                BufReader::new(&client).read_line(&mut req).unwrap();
                assert_eq!(req, "gpu\n");
                writeln!(client, "{reply}").unwrap();
            }
        });
        let mut st = state.borrow_mut();
        st.demo = false;
        st.socket = socket;
        ui.set_page(0);
        st.refresh_gpu(&ui);
        assert_eq!(ui.get_gpu_details_state(), 0);
        ui.set_page(4);
        st.refresh_gpu(&ui);
        assert_eq!(ui.get_gpu_details_state(), 2);
        assert_eq!(ui.get_gpu_apps(), "blender, gamescope");
        assert_eq!(ui.get_gpu_power_w(), "18.5");
        assert_eq!(ui.get_gpu_limit_w(), "115");
        assert_eq!(ui.get_gpu_max_limit_w(), "140");
        ui.hide().unwrap();
        st.refresh_gpu(&ui);
        assert_eq!(ui.get_gpu_details_state(), 0);
        ui.show().unwrap();
        st.refresh_gpu(&ui);
        assert_eq!(ui.get_gpu_details_state(), 1);
        assert_eq!(ui.get_gpu_power_w(), "");
        assert_eq!(ui.get_gpu_limit_w(), "");
        assert!(!ui.get_gpu_low_power_lock());
        assert_eq!(ui.get_gpu_apps(), "");
        st.refresh_gpu(&ui);
        assert_eq!(ui.get_gpu_details_state(), 0);
        server.join().unwrap();
        show_gpu_readings(&ui, &demo_gpu());
        st.refresh_gpu(&ui);
        assert_eq!(ui.get_gpu_details_state(), 0);
        assert_eq!(ui.get_gpu_apps(), "");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(not(windows))]
    #[test]
    #[ignore = "requires a live service socket and suspended NVIDIA GPU"]
    fn gpu_live_sleep_poll() {
        let socket =
            PathBuf::from(std::env::var_os("OPENG15_GPU_TEST_SOCKET").expect("test socket"));
        let status =
            PathBuf::from(std::env::var_os("OPENG15_GPU_TEST_STATUS").expect("PCI runtime_status"));
        let (ui, state, window) = demo_window();
        {
            let mut st = state.borrow_mut();
            st.demo = false;
            st.socket = socket;
            st.backend = LinuxBackend::detect(Path::new("/")).ok();
            st.rapl = Rapl::detect(Path::new("/")).ok();
        }
        ui.set_page(4);
        let check = || {
            assert_eq!(
                std::fs::read_to_string(&status).unwrap().trim(),
                "suspended"
            )
        };
        let start = Instant::now();
        for i in 0..=60 {
            std::thread::sleep((start + TICK * i).saturating_duration_since(Instant::now()));
            check();
            state.borrow_mut().tick(&ui);
            slint::platform::update_timers_and_animations();
            window.request_redraw();
            let size = ui.window().size();
            let mut pixels = vec![slint::Rgb8Pixel::default(); (size.width * size.height) as usize];
            assert!(window.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, size.width as usize);
            }));
            assert!(ui.get_service_ok());
            assert_eq!(ui.get_gpu_details_state(), 1);
            check();
            if i % 10 == 0 {
                println!(
                    "t={:.1}s UI polls={}: runtime_status=suspended, GPU card=Asleep",
                    start.elapsed().as_secs_f64(),
                    i + 1
                );
            }
        }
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
            demo_gmode: false,
            diagnostics: Default::default(),
            socket,
            backend: None,
            rapl: None,
            history: Default::default(),
            cpu: VecDeque::new(),
            gpu: VecDeque::new(),
            t0: Instant::now(),
            prefs: Preferences::default(),
            display: Default::default(),
            config: Some(config.clone()),
            language_override: Some(1),
            data: Configuration::default(),
            editor: None,
            selected_point: 0,
            last_charge: None,
            tray: None,
            seen: Default::default(),
        }));
        state.borrow().apply_preferences(&ui);
        ui.set_service_ok(true);
        connect_callbacks(&ui, &state, |_| {});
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
                theme: 2,
                ..Preferences::default()
            }
        );
        ui.invoke_theme_changed(1);
        assert!(!ui.global::<Theme>().get_dark());
        use slint::private_unstable_api::{ensure_context, re_exports::ColorScheme};
        ensure_context()
            .unwrap()
            .set_color_scheme(ColorScheme::Dark);
        ui.invoke_theme_changed(0);
        slint::platform::update_timers_and_animations();
        assert!(ui.global::<Theme>().get_dark());
        ensure_context()
            .unwrap()
            .set_color_scheme(ColorScheme::Light);
        slint::platform::update_timers_and_animations();
        assert!(!ui.global::<Theme>().get_dark());
        ui.set_steady(true);
        ui.set_predictive(true);
        ui.set_smart(false);
        ui.invoke_options_changed();
        assert_eq!(ui.get_active_mode(), 2);
        assert!(ui.get_manual_banner());
        assert_eq!(ui.get_behaviour_status(), "Manual: stays on Gaming");
        for (index, title) in [(2, "Oyun"), (3, "Gaming"), (4, "Juegos"), (5, "Gry")] {
            ui.invoke_language_changed(index);
            assert!(ui.get_override_status().starts_with(title));
        }
        server.join().unwrap();
        ui.invoke_language_changed(1);
        {
            let mut st = state.borrow_mut();
            st.demo = true;
            st.data = Configuration::default();
            st.sync_models(&ui);
            st.show_demo(&ui, Duration::from_secs(0));
            assert_eq!(ui.get_active_mode(), 3);
            assert_eq!(
                ui.get_override_status(),
                "Render / 3D because Blender is running"
            );
            assert!(!ui.get_manual_banner());
            assert_eq!(
                ui.get_behaviour_status(),
                "Smart: switches modes for your apps and on battery"
            );
            st.show_demo(&ui, Duration::from_secs(20));
            assert_eq!(ui.get_active_mode(), 1);
        }
        ui.set_smart(false);
        ui.invoke_options_changed();
        assert!(ui.get_manual_banner());
        assert_eq!(ui.get_reason_kind(), 0);
        state.borrow().show_demo(&ui, Duration::from_secs(0));
        assert_eq!(ui.get_active_mode(), 1);
        ui.set_smart(true);
        ui.invoke_options_changed();
        assert!(!ui.get_manual_banner());
        ui.invoke_open_editor(1, false);
        assert!(ui.get_editing());
        let points = ui.get_edit_points().row_count();
        ui.invoke_add_point();
        assert_eq!(ui.get_edit_points().row_count(), points + 1);
        ui.invoke_remove_point();
        assert_eq!(ui.get_edit_points().row_count(), points);
        ui.invoke_drag_point(62, 0, true);
        ui.invoke_drag_point(63, 2, false);
        assert!(
            ui.get_edit_points()
                .row_data(0)
                .is_some_and(|p| p.temp == 63 && p.boost == 2)
        );
        ui.invoke_save_mode("Quiet work".into(), "🌙".into());
        assert!(!ui.get_editing());
        assert_eq!(ui.get_mode_count(), 6);
        assert_eq!(ui.invoke_mode_info(5).title, "Quiet work");
        ui.invoke_open_rule();
        ui.invoke_validate_rule("../etc".into());
        assert!(!ui.get_rule_valid());
        ui.invoke_save_rule("../etc".into(), 5);
        assert!(ui.get_adding_rule());
        assert!(ui.get_rule_error());
        ui.invoke_validate_rule("my-app".into());
        assert!(ui.get_rule_valid());
        ui.invoke_save_rule("my-app".into(), 5);
        assert_eq!(state.borrow().data.rules.last().unwrap().mode, 5);
        assert!(!ui.get_adding_rule());
        ui.invoke_move_rule("my-app".into(), true);
        assert_eq!(ui.get_rules().row_data(7).unwrap().app, "my-app");
        assert!(!ui.get_rule_error());
        ui.invoke_move_rule("blender".into(), true);
        assert!(ui.get_rule_error());
        assert_eq!(ui.get_rules().row_data(0).unwrap().app, "blender");
        ui.invoke_move_rule("my-app".into(), false);
        assert!(!ui.get_rule_error());
        assert_eq!(ui.get_rules().row_data(8).unwrap().app, "my-app");
        ui.invoke_delete_rule("my-app".into());
        assert_eq!(
            state.borrow().data.rules,
            openg15_core::rules::default_rules()
        );
        ui.invoke_battery_changed(0);
        assert_eq!(ui.get_battery_limit(), 0);
        ui.set_smart(false);
        ui.invoke_options_changed();
        ui.invoke_mode_selected(5);
        assert_eq!(ui.get_active_mode(), 5);
        ui.invoke_open_editor(5, true);
        ui.invoke_delete_mode();
        assert_eq!(ui.get_mode_count(), 5);
        assert_eq!(ui.get_chosen_mode(), 1);
        for i in 0..8 {
            ui.invoke_open_editor(-1, false);
            ui.invoke_save_mode(format!("Custom mode {i}").into(), "".into());
        }
        assert_eq!(ui.get_mode_count(), 13);
        ui.window().set_size(slint::PhysicalSize::new(1100, 760));
        ui.set_page(0);
        ui.invoke_mode_selected(12);
        assert_eq!(ui.get_active_mode(), 12);
        assert!(ui.get_plot_width() > 100.0);
        assert!(ui.get_plot_height() > 40.0);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn feature_callbacks() {
        let (ui, state, _) = demo_window();
        ui.invoke_feature_command("charge start=50 stop=60".into());
        assert_eq!((ui.get_charge_start(), ui.get_charge_stop()), (50, 60));
        assert_eq!(ui.get_charge_preset(), 0);
        assert!(ui.get_cap_charge_once());
        ui.invoke_feature_command("charge-once on".into());
        assert!(ui.get_charge_once());
        ui.invoke_feature_command("charge start=75 stop=80".into());
        assert!(!ui.get_charge_once());
        ui.invoke_feature_command("charge start=50 stop=60".into());
        ui.invoke_feature_command("charge-once on".into());
        ui.set_charge_start(55);
        assert_eq!(ui.get_charge_preset(), -1);
        ui.invoke_feature_command("charge mode=standard".into());
        assert!(ui.get_standard_charge());
        assert!(!ui.get_charge_once());
        assert!(!ui.get_cap_charge_once());
        assert_eq!(ui.get_charge_preset(), 2);
        ui.set_charge_adjusted(true);
        assert_eq!(ui.get_charge_preset(), -1);
        ui.invoke_feature_command("charge-once on".into());
        assert!(ui.get_feature_error());
        assert!(!ui.get_charge_once());
        ui.invoke_feature_command("charge start=95 stop=100".into());
        assert!(!ui.get_cap_charge_once());
        ui.invoke_feature_command("charge start=75 stop=80".into());
        assert!(ui.get_cap_charge_once());
        ui.invoke_feature_command("charge mode=standard".into());
        ui.invoke_feature_command("charge start=95 stop=99".into());
        assert!(ui.get_feature_error());
        ui.invoke_feature_command("power preset=silent".into());
        assert_eq!(ui.get_pl1(), "55");
        ui.set_smart(false);
        ui.invoke_options_changed();
        ui.invoke_feature_command("gmode on".into());
        assert_eq!(ui.get_active_mode(), 2);
        assert_eq!(ui.get_service_boost(), 100);
        ui.invoke_feature_command("gmode off".into());
        assert_ne!(ui.get_active_mode(), 2);
        ui.invoke_feature_command("kbd level=2".into());
        assert_eq!(ui.get_keyboard_level(), 2);
        ui.invoke_feature_command("kbd-timeout ac=Never batt=5s".into());
        assert_eq!(ui.get_timeout_ac(), "Never");
        assert_eq!(ui.get_timeout_batt(), "5s");
        ui.invoke_feature_command("fnlock on".into());
        assert!(ui.get_fnlock());
        assert!(ui.get_pending_reboot());
        state.borrow_mut().tick(&ui);
        assert_eq!(ui.get_keyboard_level(), 2);
        assert_eq!(ui.get_pl1(), "55");
    }

    fn assert_tray_state(
        ui: &AppWindow,
        tray: &AppTray,
        chosen: i32,
        active: i32,
        smart: bool,
        gmode: bool,
    ) {
        assert_eq!(ui.get_chosen_mode(), chosen);
        assert_eq!(ui.get_active_mode(), active);
        assert_eq!(ui.get_smart(), smart);
        assert_eq!(ui.get_gmode(), gmode);
        assert_eq!(tray.get_active_mode(), active);
        assert_eq!(tray.get_smart(), smart);
        assert_eq!(tray.get_gmode(), gmode);
        assert_eq!(tray.get_cap_gmode(), ui.get_cap_gmode());
        assert_eq!(
            tray.get_status_text(),
            format!(
                "OpenG15 · {} · CPU {} °C",
                ui.invoke_mode_info(active).title,
                tray.get_cpu_reading()
            )
        );
        assert_eq!(ui.get_manual_banner(), !smart);
        if !smart {
            assert_eq!(ui.get_reason_kind(), 0);
            assert_eq!(ui.get_override_status(), ui.invoke_mode_info(active).title);
        }
    }

    #[test]
    fn tray_callbacks() {
        let (ui, state, _) = demo_window();
        let tray = AppTray::new().unwrap();
        state.borrow_mut().tray = Some(tray.as_weak());
        state.borrow().sync_tray(&ui);
        let quit = Rc::new(Cell::new(false));
        let flag = quit.clone();
        connect_tray(&tray, &ui, || {}, move || flag.set(true));
        let flush = slint::platform::update_timers_and_animations;
        assert_tray_state(&ui, &tray, 1, 3, true, false);
        assert_eq!(
            ui.get_override_status(),
            "Render / 3D because Blender is running"
        );
        tray.invoke_toggle_smart();
        flush();
        assert_tray_state(&ui, &tray, 1, 1, false, false);
        tray.invoke_select_mode(0);
        flush();
        assert_tray_state(&ui, &tray, 0, 0, false, false);
        assert_eq!(ui.get_behaviour_status(), "Manual: stays on Silent");
        ui.invoke_open_editor(1, false);
        ui.invoke_save_mode("Custom mode".into(), "".into());
        tray.invoke_select_mode(5);
        flush();
        assert_tray_state(&ui, &tray, 5, 5, false, false);
        assert_eq!(tray.get_mode_labels().row_data(5).unwrap(), "Custom mode");
        tray.invoke_toggle_gmode();
        flush();
        assert_tray_state(&ui, &tray, 5, 2, false, true);
        tray.invoke_toggle_gmode();
        flush();
        assert_tray_state(&ui, &tray, 5, 5, false, false);
        ui.invoke_mode_selected(1);
        assert_tray_state(&ui, &tray, 1, 1, false, false);
        ui.invoke_smart_changed(true);
        assert_tray_state(&ui, &tray, 1, 3, true, false);
        ui.invoke_feature_command("gmode on".into());
        assert_tray_state(&ui, &tray, 1, 2, true, true);
        ui.invoke_feature_command("gmode off".into());
        assert_tray_state(&ui, &tray, 1, 3, true, false);
        state.borrow_mut().tick(&ui);
        assert_tray_state(&ui, &tray, 1, 3, true, false);
        tray.invoke_quit();
        assert!(quit.get());
        ui.invoke_keep_in_tray_changed(false);
        assert!(!ui.get_keep_in_tray());
        ui.invoke_start_with_system_changed(true);
        assert!(ui.get_start_with_system());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn shortcut_notifies_only_without_the_tray_app() {
        let proc = std::env::temp_dir().join(format!("openg15-proc-{}", std::process::id()));
        let add = |pid: u32, comm: &str, cmdline: &str| {
            let dir = proc.join(pid.to_string());
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("comm"), format!("{comm}\n")).unwrap();
            std::fs::write(dir.join("cmdline"), cmdline).unwrap();
        };
        let mut prefs = Preferences::default();
        assert!(shortcut_should_notify(&proc, 1, &prefs));
        add(1, "openg15", "openg15\0--toggle-gmode\0");
        add(2, "openg15d", "openg15d\0run\0");
        add(3, "openg15", "openg15\0--demo\0");
        assert!(shortcut_should_notify(&proc, 1, &prefs));
        add(4, "openg15", "openg15\0--hidden\0");
        assert!(!shortcut_should_notify(&proc, 1, &prefs));
        prefs.notify_changes = false;
        assert!(!shortcut_should_notify(&proc, 1, &prefs));
        std::fs::remove_dir_all(proc.join("4")).unwrap();
        assert!(!shortcut_should_notify(&proc, 1, &prefs));
        std::fs::remove_dir_all(proc).unwrap();
    }

    #[test]
    fn home_says_when_the_cpu_temperature_is_lost() {
        let (ui, state, _) = demo_window();
        let state = &*state.borrow();
        ui.set_driver_found(true);
        ui.set_cpu_temp(48.0);
        ui.set_gpu_temp(0.0);
        let show = |custom, cpu_lost| {
            let live = Live {
                active: 1,
                custom,
                cpu_lost,
                ..Live::default()
            };
            show_live(&ui, &state.data, Settings::default(), &live);
            (ui.get_headline().to_string(), ui.get_subline().to_string())
        };
        assert_eq!(show(false, false).0, "Your computer is comfortable");
        let (headline, subline) = show(true, true);
        assert_eq!(headline, "CPU temperature unavailable");
        assert_eq!(subline, "Fans at full power until the sensor returns");
        // Firmware G-Mode keeps the fans, so full power is not promised.
        assert!(show(false, true).1.starts_with("fans "));
        show_service(&ui, &state.data, Err("no answer".into()));
        assert_eq!(ui.get_headline(), "Your computer is comfortable");
    }

    #[test]
    fn only_changes_made_elsewhere_are_announced() {
        let (ui, state, _) = demo_window();
        let state = &mut *state.borrow_mut();
        let elsewhere = |state: &State, auto, active, why: &str| {
            let settings = Settings {
                mode: 1,
                auto,
                ..Settings::default()
            };
            show_live(
                &ui,
                &state.data,
                settings,
                &Live {
                    active,
                    why: why.into(),
                    ..Live::default()
                },
            );
            let notice = state.change_notice(&ui);
            state.sync_tray(&ui);
            notice
        };
        assert_eq!(elsewhere(state, true, 1, ""), None, "demo mode is quiet");
        state.demo = false;
        assert_eq!(elsewhere(state, true, 1, ""), None, "first reading");
        assert_eq!(elsewhere(state, true, 1, ""), None, "nothing changed");
        assert_eq!(
            elsewhere(state, true, 3, "app:blender").as_deref(),
            Some("Render / 3D because Blender is running")
        );
        assert_eq!(
            elsewhere(state, true, 2, "gmode").as_deref(),
            Some("G-Mode")
        );
        assert_eq!(elsewhere(state, true, 1, "").as_deref(), Some("Balanced"));
        // The screen already shows what the user just picked here.
        ui.set_active_mode(0);
        state.sync_tray(&ui);
        assert_eq!(state.change_notice(&ui), None);
        state.prefs.notify_changes = false;
        assert_eq!(elsewhere(state, true, 3, "app:blender"), None);
        state.prefs.notify_changes = true;
        ui.set_service_ok(false);
        assert_eq!(state.change_notice(&ui), None);
        state.sync_tray(&ui);
        assert_eq!(
            elsewhere(state, true, 1, ""),
            None,
            "a restarted service is not a mode change"
        );
    }

    #[test]
    fn battery_rate_text() {
        let (ui, _, _) = demo_window();
        assert_eq!(ui.get_battery_rate(), "");
        ui.set_battery_watts(18);
        ui.set_battery_status(2);
        assert_eq!(ui.get_battery_rate(), "Using 18 W");
        ui.set_battery_minutes(125);
        assert_eq!(
            ui.get_battery_rate(),
            "Using 18 W, about 2 h 5 min left at this rate"
        );
        ui.set_battery_status(1);
        assert_eq!(ui.get_battery_rate(), "Charging at 18 W");
        ui.set_battery_status(4);
        assert_eq!(ui.get_battery_rate(), "");
    }

    #[test]
    fn all_bundled_languages_selectable() {
        let (ui, state, _) = demo_window();
        for (index, code) in LANGUAGES.iter().enumerate().skip(1) {
            ui.invoke_language_changed(index as i32);
            assert_eq!(ui.get_language_index(), index as i32);
            assert_eq!(
                state.borrow().effective_preferences().language_code(),
                *code
            );
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn service_tray_callbacks() {
        use std::os::unix::net::UnixListener;
        let (ui, state, _) = demo_window();
        let dir = std::env::temp_dir().join(format!("openg15-tray-service-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("service.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = std::thread::spawn(move || {
            let mut settings = Settings::default();
            let mut gmode = false;
            let mut fnlock = false;
            for expected in [
                "set mode=1 steady=0 predict=0 auto=0",
                "set mode=0 steady=0 predict=0 auto=0",
                "gmode on",
                "caps",
                "info",
                "gmode off",
                "caps",
                "info",
                "set mode=1 steady=0 predict=0 auto=0",
                "set mode=1 steady=0 predict=0 auto=1",
                "gmode on",
                "caps",
                "info",
                "gmode off",
                "caps",
                "info",
                "fnlock on",
                "caps",
                "info",
            ] {
                let (mut client, _) = listener.accept().unwrap();
                let mut line = String::new();
                BufReader::new(&client).read_line(&mut line).unwrap();
                assert_eq!(line.trim(), expected);
                let req = Request::parse(line.trim()).unwrap();
                let reply = match req {
                    Request::Feature(Command::Caps) => {
                        "ok caps gmode=1 fnlock=1 power=0 powerwhy=firmware".into()
                    }
                    Request::Feature(Command::Info) => format!(
                        "ok info gmode={} fnlock={} pending={}",
                        u8::from(gmode),
                        if fnlock { "Enabled" } else { "Disabled" },
                        u8::from(fnlock)
                    ),
                    req => {
                        match req {
                            Request::Feature(Command::GMode(on)) => gmode = on,
                            Request::Feature(Command::FnLock(on)) => fnlock = on,
                            req => req.apply(&mut settings),
                        }
                        let (active, why) = if gmode {
                            (2, "gmode")
                        } else if settings.auto {
                            (3, "app:blender")
                        } else {
                            (settings.mode, "")
                        };
                        ipc::reply(
                            settings,
                            &Live {
                                active,
                                why: why.into(),
                                ..Live::default()
                            },
                        )
                    }
                };
                writeln!(client, "{reply}").unwrap();
            }
        });
        {
            let mut st = state.borrow_mut();
            st.demo = false;
            st.socket = socket;
        }
        let tray = AppTray::new().unwrap();
        state.borrow_mut().tray = Some(tray.as_weak());
        state.borrow().sync_tray(&ui);
        connect_tray(&tray, &ui, || {}, || {});
        let flush = slint::platform::update_timers_and_animations;
        tray.invoke_toggle_smart();
        flush();
        assert_tray_state(&ui, &tray, 1, 1, false, false);
        tray.invoke_select_mode(0);
        flush();
        assert_tray_state(&ui, &tray, 0, 0, false, false);
        tray.invoke_toggle_gmode();
        flush();
        assert_tray_state(&ui, &tray, 0, 2, false, true);
        tray.invoke_toggle_gmode();
        flush();
        assert_tray_state(&ui, &tray, 0, 0, false, false);
        ui.invoke_mode_selected(1);
        assert_tray_state(&ui, &tray, 1, 1, false, false);
        ui.invoke_smart_changed(true);
        assert_tray_state(&ui, &tray, 1, 3, true, false);
        ui.invoke_feature_command("gmode on".into());
        assert_tray_state(&ui, &tray, 1, 2, true, true);
        ui.invoke_feature_command("gmode off".into());
        assert_tray_state(&ui, &tray, 1, 3, true, false);
        ui.invoke_feature_command("fnlock on".into());
        assert!(ui.get_fnlock());
        assert!(ui.get_pending_reboot());
        assert!(ui.get_power_managed_by_firmware());
        assert!(!ui.get_power_managed_by_thermald());
        assert!(!ui.get_cap_power());
        assert!(ui.get_cap_gmode());
        server.join().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    pub(super) fn demo_window() -> (
        AppWindow,
        Rc<RefCell<State>>,
        Rc<slint::platform::software_renderer::MinimalSoftwareWindow>,
    ) {
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        use slint::platform::{Platform, WindowAdapter};
        struct Headless(Rc<MinimalSoftwareWindow>);
        impl Platform for Headless {
            fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
                Ok(self.0.clone())
            }
        }
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(window.clone()))).unwrap();
        let ui = AppWindow::new().unwrap();
        ui.window().set_size(slint::PhysicalSize::new(1100, 760));
        ui.set_version(env!("CARGO_PKG_VERSION").into());
        ui.set_service_ok(true);
        let state = Rc::new(RefCell::new(State {
            demo: true,
            demo_gmode: false,
            diagnostics: Default::default(),
            socket: PathBuf::new(),
            #[cfg(not(windows))]
            backend: None,
            #[cfg(not(windows))]
            rapl: None,
            history: Default::default(),
            cpu: VecDeque::new(),
            gpu: VecDeque::new(),
            t0: Instant::now(),
            prefs: Preferences::default(),
            display: Default::default(),
            config: None,
            language_override: Some(1),
            data: Configuration::default(),
            editor: None,
            selected_point: 0,
            last_charge: None,
            tray: None,
            seen: Default::default(),
        }));
        state.borrow().apply_preferences(&ui);
        state.borrow().sync_models(&ui);
        for _ in 0..HISTORY {
            state.borrow_mut().tick(&ui);
        }
        connect_callbacks(&ui, &state, |_| {});
        ui.show().unwrap();
        (ui, state, window)
    }

    #[test]
    #[ignore = "writes screenshots when OPENG15_SNAPSHOT_DIR is set"]
    fn snapshots() {
        use slint::Rgb8Pixel;
        let Some(dir) = std::env::var_os("OPENG15_SNAPSHOT_DIR") else {
            return;
        };
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (ui, state, window) = demo_window();
        let save = |page: &str, status: &str, theme: &str| {
            slint::platform::update_timers_and_animations();
            state.borrow().redraw(&ui);
            window.request_redraw();
            let size = ui.window().size();
            let mut pixels = vec![Rgb8Pixel::default(); (size.width * size.height) as usize];
            assert!(window.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, size.width as usize);
            }));
            let bytes: Vec<u8> = pixels.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
            let file =
                std::fs::File::create(dir.join(format!("{page}-{status}-{theme}.png"))).unwrap();
            let mut encoder = png::Encoder::new(file, size.width, size.height);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&bytes)
                .unwrap();
        };
        for (theme, index) in [("dark", 2), ("light", 1)] {
            ui.invoke_theme_changed(index);
            ui.set_page(0);
            ui.set_conflict("AlienwareCommandCenter".into());
            save("home", "conflict", theme);
            ui.set_conflict("".into());
            for (page, name) in [
                "home",
                "fans",
                "performance",
                "auto-switch",
                "health",
                "keyboard",
                "settings",
            ]
            .iter()
            .enumerate()
            {
                ui.set_page(page as i32);
                ui.set_smart(true);
                ui.invoke_options_changed();
                state.borrow().show_demo(&ui, Duration::ZERO);
                state.borrow().refresh_gpu(&ui);
                state.borrow_mut().refresh_history(&ui);
                state.borrow_mut().refresh_gpu_apps(&ui);
                save(name, "default", theme);
                match page {
                    0 => {
                        ui.set_smart(false);
                        ui.invoke_options_changed();
                        save(name, "manual", theme);
                        let cpu = ui.get_cpu_temp();
                        ui.set_cpu_temp(95.0);
                        *state.borrow_mut().cpu.back_mut().unwrap() = Some(95.0);
                        save(name, "hot", theme);
                        ui.set_cpu_temp(cpu);
                        *state.borrow_mut().cpu.back_mut().unwrap() = Some(cpu);
                    }
                    1 => {
                        ui.invoke_open_editor(1, false);
                        save(name, "editor", theme);
                        ui.invoke_cancel_editor();
                    }
                    2 => {
                        save(name, "dynamic-boost", theme);
                        ui.invoke_feature_command("power preset=max".into());
                        save(name, "max", theme);
                        ui.invoke_feature_command("power preset=balanced".into());
                        ui.invoke_feature_command("gmode on".into());
                        save(name, "gmode", theme);
                        ui.invoke_feature_command("gmode off".into());
                        ui.set_windows_platform(true);
                        save(name, "windows-shortcut", theme);
                        ui.set_windows_platform(false);
                    }
                    3 => {
                        ui.invoke_open_rule();
                        save(name, "add-app", theme);
                        ui.set_app_search("fire".into());
                        save(name, "filter-app", theme);
                        ui.set_app_search("no-match".into());
                        save(name, "filter-empty", theme);
                        ui.set_adding_rule(false);
                        use i_slint_backend_testing::{MotionPreference, set_motion_preference};
                        set_motion_preference(MotionPreference::Reduced);
                        ui.set_refresh_supported(true);
                        state.borrow_mut().display.mock_panel();
                        state.borrow_mut().update_refresh(&ui, false);
                        ui.invoke_lower_refresh_changed(true);
                        for option in ["power-unplug on", "kbd-unplug on", "gmode-unplug on"] {
                            ui.invoke_feature_command(option.into());
                        }
                        ui.window().set_size(slint::PhysicalSize::new(1100, 1500));
                        save(name, "battery", theme);
                        ui.set_smart(false);
                        ui.invoke_options_changed();
                        save(name, "manual", theme);
                        ui.window().set_size(slint::PhysicalSize::new(900, 600));
                        ui.set_smart(true);
                        ui.invoke_options_changed();
                        save(name, "battery-900x600", theme);
                        ui.window().set_size(slint::PhysicalSize::new(1100, 760));
                        ui.set_on_ac(false);
                        for (page, name) in [(2, "performance"), (5, "keyboard-lights")] {
                            ui.set_page(page);
                            save(name, "on-battery", theme);
                        }
                        ui.set_on_ac(true);
                        ui.set_page(3);
                        set_motion_preference(MotionPreference::NoPreference);
                        ui.invoke_lower_refresh_changed(false);
                        ui.set_refresh_supported(false);
                        for option in ["power-unplug off", "kbd-unplug off", "gmode-unplug off"] {
                            ui.invoke_feature_command(option.into());
                        }
                    }
                    4 => {
                        ui.invoke_feature_command("charge start=50 stop=60".into());
                        save(name, "plugged-in", theme);
                        ui.invoke_feature_command("charge start=65 stop=75".into());
                        save(name, "custom", theme);
                        ui.invoke_feature_command("charge mode=standard".into());
                        save(name, "full", theme);
                        ui.invoke_feature_command("charge start=75 stop=80".into());
                    }
                    5 => {
                        ui.invoke_feature_command("kbd level=2".into());
                        save(name, "high", theme);
                        ui.invoke_feature_command("kbd level=1".into());
                        ui.invoke_feature_command("fnlock on".into());
                        save(name, "restart-required", theme);
                        ui.set_cap_kbd(false);
                        ui.set_timeout_ac("1m".into());
                        ui.set_timeout_batt("1m".into());
                        ui.window().set_size(slint::PhysicalSize::new(900, 600));
                        save(name, "windows-900x600", theme);
                        ui.window().set_size(slint::PhysicalSize::new(1100, 760));
                        ui.set_cap_kbd(true);
                        ui.set_timeout_ac("30s".into());
                        ui.set_timeout_batt("10s".into());
                        ui.invoke_feature_command("fnlock off".into());
                        ui.set_pending_reboot(false);
                    }
                    6 => {
                        use i_slint_backend_testing::{AccessibleRole, ElementHandle};
                        use slint::platform::{PointerEventButton, WindowEvent};
                        let click = |x, y| {
                            let position = slint::LogicalPosition::new(x, y);
                            ui.window().dispatch_event(WindowEvent::PointerPressed {
                                position,
                                button: PointerEventButton::Left,
                            });
                            ui.window().dispatch_event(WindowEvent::PointerReleased {
                                position,
                                button: PointerEventButton::Left,
                            });
                        };
                        let combo = ElementHandle::find_by_accessible_label(&ui, "Language")
                            .find(|elem| elem.accessible_role() == Some(AccessibleRole::Combobox))
                            .unwrap();
                        combo.mock_single_click(PointerEventButton::Left);
                        save(name, "language-menu", theme);
                        if theme == "dark" {
                            let scroll = |delta_y| {
                                let rows = combo
                                    .query_descendants()
                                    .match_accessible_role(AccessibleRole::ListItem)
                                    .find_all();
                                rows[rows.len() / 2].scroll(0.0, delta_y);
                            };
                            scroll(-240.0);
                            save(name, "language-menu-middle", theme);
                            scroll(-600.0);
                            save(name, "language-menu-end", theme);
                            let czech = ElementHandle::find_by_accessible_label(&ui, "Čeština")
                                .find(|elem| {
                                    elem.accessible_role() == Some(AccessibleRole::ListItem)
                                })
                                .unwrap();
                            czech.mock_single_click(PointerEventButton::Left);
                            assert_eq!(ui.get_language_index(), 15);
                            ui.invoke_language_changed(1);
                        } else {
                            click(240.0, 40.0);
                        }
                        ui.invoke_keep_in_tray_changed(false);
                        ui.invoke_start_with_system_changed(true);
                        save(name, "startup", theme);
                        ui.invoke_keep_in_tray_changed(true);
                        ui.invoke_start_with_system_changed(false);
                    }
                    _ => {}
                }
            }
        }
        for (theme, index) in [("dark", 2), ("light", 1)] {
            ui.invoke_theme_changed(index);
            ui.set_page(4);
            for (range, name) in [(0, "history-24h"), (2, "history-30d")] {
                ui.invoke_history_range_changed(range);
                save("health", name, theme);
            }
            ui.invoke_history_range_changed(0);
        }
        // GPU telemetry uses the same presentation as real service replies.
        for (theme, index) in [("dark", 2), ("light", 1)] {
            ui.invoke_theme_changed(index);
            ui.set_page(4);
            for (name, gpu) in [
                ("gpu-awake", demo_gpu()),
                (
                    "gpu-low-power-lock",
                    GpuReadings {
                        enforced_limit_mw: Some(25000),
                        power_mw: Some(24000),
                        util: Some(94),
                        low_power_lock: true,
                        ..demo_gpu()
                    },
                ),
                (
                    "gpu-telemetry-asleep",
                    GpuReadings {
                        state: GpuState::Sleep,
                        ..Default::default()
                    },
                ),
                ("gpu-no-nvidia", GpuReadings::default()),
            ] {
                let mut sample = demo_snapshot(42);
                if gpu.state == GpuState::Sleep {
                    sample.gpu_awake = Some(false);
                    sample.temps.retain(|r| r.label != "GPU");
                }
                state.borrow_mut().update_readings(&ui, &sample);
                show_gpu_readings(&ui, &gpu);
                save("health", name, theme);
            }
        }
        // Simulate two suspended intervals, including the current GPU reading.
        for i in 0..HISTORY {
            let mut sample = demo_snapshot(i);
            if (100..145).contains(&i) || i >= 255 {
                sample.gpu_awake = Some(false);
                sample.temps.retain(|r| r.label != "GPU");
            }
            state.borrow_mut().update_readings(&ui, &sample);
        }
        for (theme, index) in [("dark", 2), ("light", 1)] {
            ui.invoke_theme_changed(index);
            ui.set_page(0);
            save("home", "gpu-asleep", theme);
            ui.set_page(4);
            save("health", "gpu-asleep", theme);
        }
        for i in 0..HISTORY {
            state.borrow_mut().update_readings(&ui, &demo_snapshot(i));
        }
        ui.invoke_theme_changed(2);
        ui.set_page(0);
        ui.invoke_smart_changed(true);
        let tray = AppTray::new().unwrap();
        state.borrow_mut().tray = Some(tray.as_weak());
        state.borrow().sync_tray(&ui);
        connect_tray(&tray, &ui, || {}, || {});
        tray.invoke_toggle_smart();
        slint::platform::update_timers_and_animations();
        tray.invoke_select_mode(0);
        slint::platform::update_timers_and_animations();
        assert_tray_state(&ui, &tray, 0, 0, false, false);
        save("home", "tray-silent", "dark");
        ui.invoke_mode_selected(1);
        ui.window().set_size(slint::PhysicalSize::new(900, 600));
        ui.set_smart(true);
        ui.invoke_options_changed();
        let scroll = |dy| {
            ui.window()
                .dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                    position: slint::LogicalPosition::new(700.0, 550.0),
                    delta_x: 0.0,
                    delta_y: dy,
                });
        };
        for (page, name) in [
            (0, "home"),
            (1, "fans"),
            (3, "auto-switch"),
            (4, "health"),
            (6, "settings"),
        ] {
            ui.set_page(page);
            if page == 1 {
                ui.invoke_open_editor(1, false);
            }
            if page == 3 {
                ui.invoke_open_rule();
            }
            save(name, "compact-900x600", "dark");
            scroll(-1000.0);
            save(name, "compact-bottom-900x600", "dark");
            scroll(1000.0);
            if page == 1 {
                ui.invoke_cancel_editor();
            }
            if page == 3 {
                ui.set_adding_rule(false);
            }
        }
        ui.set_page(4);
        for (theme, index) in [("light", 1), ("dark", 2)] {
            ui.invoke_theme_changed(index);
            ui.window().set_size(slint::PhysicalSize::new(1100, 1500));
            save("health", "gpu-apps", theme);
            ui.window().set_size(slint::PhysicalSize::new(900, 600));
            scroll(-300.0);
            save("health", "gpu-apps-900x600", theme);
            scroll(1000.0);
        }
        save("health", "windows-900x600", "dark");
        ui.set_page(2);
        ui.set_cap_power(false);
        ui.set_power_managed_by_thermald(true);
        save("performance", "thermald-900x600", "dark");
        ui.set_power_managed_by_thermald(false);
        ui.set_power_managed_by_firmware(true);
        save("performance", "firmware-900x600", "dark");
        ui.set_power_managed_by_firmware(false);
        ui.set_cap_power(true);
        ui.window().set_size(slint::PhysicalSize::new(1100, 760));
        for lang in ["ja", "ru", "de"] {
            ui.invoke_language_changed(preferences::index(&LANGUAGES, lang).unwrap() as i32);
            ui.invoke_smart_changed(true);
            state.borrow().show_demo(&ui, Duration::ZERO);
            for (page, name) in [(0, "home"), (1, "fans"), (4, "health")] {
                ui.set_page(page);
                save(name, lang, "dark");
            }
        }
        // First-run screenshots use empty histories and no simulated readings.
        ui.invoke_language_changed(1);
        ui.set_page(0);
        {
            let mut st = state.borrow_mut();
            st.demo = false;
            st.data = Configuration::default();
            st.sync_models(&ui);
            st.cpu.clear();
            st.gpu.clear();
            st.update_readings(&ui, &Snapshot::default());
            show_service(&ui, &st.data, Err("service unavailable".into()));
        }
        ui.set_power("".into());
        ui.set_power_frac(0.0);
        for (theme, index) in [("dark", 2), ("light", 1)] {
            ui.invoke_theme_changed(index);
            for (windows, platform, reason) in [
                (
                    false,
                    "linux",
                    "/sys/class/hwmon (alienware_wmi): no hwmon device named 'alienware_wmi'",
                ),
                (true, "windows", "no AWCC fans detected"),
            ] {
                ui.set_windows_platform(windows);
                use first_run::Unavailable;
                for (case, name) in [
                    (Unavailable::Unsupported(reason.into()), "unsupported"),
                    (Unavailable::Stopped, "stopped"),
                    (Unavailable::NotInstalled, "not-installed"),
                    (Unavailable::NotResponding, "not-responding"),
                    (Unavailable::Unknown, "unknown"),
                ] {
                    case.show(&ui);
                    save("home", &format!("{platform}-{name}"), theme);
                }
            }
        }
    }
}
