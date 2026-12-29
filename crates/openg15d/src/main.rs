//! OpenG15 service.
//!
//! - `openg15d status`: one read-only snapshot.
//! - `openg15d history 24h|7d|30d [--csv]`: read-only local history.
//! - `openg15d mode NAME`: select a fan mode through the running service.
//! - `openg15d smart on|off|toggle`: switch Smart through the running service.
//! - `openg15d export [FILE]` and `openg15d import FILE`: copy modes, rules and options.
//! - `openg15d gmode toggle`: toggle G-Mode through the running service.
//! - `openg15d run [--dry-run] [--seconds N] [--mode N] [--steady] [--predict]
//!   [--socket PATH] [--state PATH] [--rules PATH] [--modes PATH]`: the fan controller loop. With `--dry-run`
//!   no hardware commands are sent, so it can run next to another fan tool
//!   for comparison. An alternate state path also enables minute history in
//!   its directory for dry-run testing. `--mode` picks a mode curve (0 Silent,
//!   1 Balanced, 2 Gaming, 3 Render, 4 Battery, 5–12 custom slots). `--steady` and `--predict` turn on the
//!   optional hold behaviours (see `controller.rs`). Without these flags the
//!   choice saved in the state file is used.
//!
//! While running, the UI changes mode and options over a local socket or named pipe
//! (protocol in `openg15_core::ipc`); the choice is saved to the state file.

mod automatic;
mod cli;
mod conflict;
#[cfg(target_os = "linux")]
mod dboost;
#[cfg(windows)]
mod features_windows;
mod firmware;
mod gpu;
#[cfg(target_os = "linux")]
mod gpu_apps;
mod history;
#[cfg(target_os = "linux")]
mod keys;
#[cfg(any(windows, test))]
mod power_windows;
#[cfg(windows)]
mod service_windows;
mod storage;
mod transport;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use openg15_core::backend::{Backend, FanInput};
use openg15_core::features::Command;
use openg15_core::ipc::{self, Configuration, Live, Request};
#[cfg(not(windows))]
use openg15_core::linux::{LinuxBackend as Hardware, Rapl};
use openg15_core::rules;
#[cfg(windows)]
use openg15_core::windows::WindowsBackend as Hardware;
use openg15_core::{Action, Controller, ControllerConfig, Load, Mode};

const TICK: Duration = Duration::from_secs(2);
const SCAN_INTERVAL: Duration = Duration::from_secs(5);
#[cfg(not(windows))]
const RULES: &str = "/etc/openg15/rules";
#[cfg(not(windows))]
const STATE: &str = "/var/lib/openg15/settings";
#[cfg(not(windows))]
const MODES: &str = "/var/lib/openg15/modes";
#[cfg(windows)]
const RULES: &str = r"C:\ProgramData\OpenG15\rules";
#[cfg(windows)]
const STATE: &str = r"C:\ProgramData\OpenG15\settings";
#[cfg(windows)]
const MODES: &str = r"C:\ProgramData\OpenG15\modes";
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
    #[cfg(not(windows))]
    if let Some(mhz) = openg15_core::linux::cpu_clock_mhz(Path::new("/")) {
        println!("clock CPU        {mhz:>5} MHz (fastest core)");
    }
    println!("choices {:?}", b.choices());
    Ok(())
}

fn print_snapshot(s: &openg15_core::backend::Snapshot) {
    for r in &s.temps {
        println!("temp  {:<10} {:>5.1} °C", r.label, r.value);
    }
    if s.gpu_awake == Some(false) {
        println!("temp  GPU        asleep");
    }
    for r in &s.fans {
        println!("fan   {:<10} {:>5.0} rpm", r.label, r.value);
    }
    println!("profile {:?}  boost {:?}", s.profile, s.boost);
}

fn apply(b: &impl Backend, a: Action, dry: bool) -> io::Result<bool> {
    if dry {
        return Ok(true);
    }
    #[cfg(windows)]
    if a.profile == Some(openg15_core::ThermalProfile::Balanced) && a.boost == Some(0) {
        return b.restore_defaults().map(|()| true);
    }
    let mut success = true;
    if let Some(p) = a.profile
        && let Err(e) = b.set_profile(p)
    {
        eprintln!("openg15d: set profile {p:?}: {e}");
        if cfg!(windows) {
            return Err(e);
        }
        success = false;
    }
    if let Some(v) = a.boost
        && let Err(e) = b.set_boost(v)
    {
        eprintln!("openg15d: set boost {v}: {e}");
        if cfg!(windows) {
            return Err(e);
        }
        success = false;
    }
    Ok(success)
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
    feature_choices: Vec<Command>,
    gmode: bool,
    gmode_previous: Option<(u8, String)>,
    /// Power source at the last check since G-Mode was turned on; `None` before the first one.
    gmode_ac: Option<bool>,
    package_w: Option<f32>,
    #[cfg(windows)]
    windows_features: features_windows::Features,
    #[cfg(not(windows))]
    features: Option<openg15_core::feature_linux::Features>,
    /// Power source at the last keyboard light check; `None` before the first one.
    #[cfg(not(windows))]
    keyboard_ac: Option<bool>,
    /// Power source at the last battery preset check; `None` before the first one.
    #[cfg(not(windows))]
    power_ac: Option<bool>,
    /// The silent preset runs because of battery power, not because it was chosen.
    #[cfg(not(windows))]
    power_silenced: bool,
}

fn save(path: &Path, text: &str) -> std::io::Result<()> {
    openg15_core::storage::replace(path, &path.with_extension("tmp"), text, false)
}

fn settings_text(settings: ipc::Settings, features: &[Command]) -> String {
    let mut text = ipc::save_line(settings);
    for command in features {
        text.push_str(&format!("{command}\n"));
    }
    text
}

fn saved_features(state: &Path) -> Vec<Command> {
    std::fs::read_to_string(state)
        .unwrap_or_default()
        .lines()
        .skip(1)
        .filter_map(|line| Command::parse(line).ok())
        .filter(|command| {
            !matches!(
                command,
                Command::Caps | Command::Info | Command::GMode(_) | Command::DynamicBoost(_)
            )
        })
        .collect()
}

impl Shared {
    #[cfg(not(windows))]
    fn reapply_features(&self) {
        if let Some(features) = &self.features {
            for command in &self.feature_choices {
                let command = match command {
                    // Only the `follow_` functions act on these.
                    Command::KeyboardUnplug(_)
                    | Command::PowerUnplug(_)
                    | Command::GModeUnplug(_) => continue,
                    // The saved limit waits until the one-time charge ends.
                    Command::Charge(..) if self.charge_once() => continue,
                    Command::ChargeOnce(_) => &Command::Standard,
                    command => command,
                };
                if let Err(e) = features.apply(command) {
                    eprintln!("openg15d: reapply {command}: {e}");
                }
            }
        }
    }

    #[cfg(not(windows))]
    fn keyboard_unplug(&self) -> bool {
        self.feature_choices
            .contains(&Command::KeyboardUnplug(true))
    }

    /// Replace the saved choice of the same kind, on disk first.
    fn save_feature(&mut self, command: Command) -> Result<(), String> {
        let mut next = self.feature_choices.clone();
        next.retain(|c| c.key() != command.key());
        next.push(command);
        self.save_features(next)
    }

    fn save_features(&mut self, next: Vec<Command>) -> Result<(), String> {
        save(&self.state, &settings_text(self.data.settings, &next)).map_err(|e| e.to_string())?;
        self.feature_choices = next;
        Ok(())
    }

    #[cfg(not(windows))]
    fn charge_once(&self) -> bool {
        self.feature_choices.contains(&Command::ChargeOnce(true))
    }

    #[cfg(not(windows))]
    fn set_charge_once(&mut self, on: bool) -> Result<String, String> {
        let Some(features) = &self.features else {
            return Err("feature unavailable".into());
        };
        if !on {
            self.end_charge_once()?;
        } else if !self.charge_once() {
            // The BIOS may hold a newer limit than the last saved choice.
            let Some(limit @ Command::Charge(..)) = features.charge() else {
                return Err("no charge limit to return to".into());
            };
            // Plugging in after this starts the charge; without this, battery power would end it.
            // Saved on disk, so that a restart before the first plug-in keeps the request.
            if features.on_ac() == Some(false) {
                save(&self.charger_wait(), "").map_err(|e| e.to_string())?;
            } else {
                let _ = std::fs::remove_file(self.charger_wait());
            }
            let before = self.feature_choices.clone();
            let mut next = before.clone();
            next.retain(|c| c.key() != "charge");
            next.extend([limit, Command::ChargeOnce(true)]);
            self.save_features(next)?;
            if let Some(features) = &self.features
                && let Err(e) = features.apply(&Command::Standard)
            {
                self.save_features(before)?;
                return Err(e.to_string());
            }
        }
        Ok(ipc::reply(self.data.settings, &self.live))
    }

    /// Exists while a one-time charge chosen on battery has not seen the charger yet.
    #[cfg(not(windows))]
    fn charger_wait(&self) -> PathBuf {
        self.state.with_file_name("charge-once-wait")
    }

    /// Put the saved limit back, then forget the one-time charge.
    #[cfg(not(windows))]
    fn end_charge_once(&mut self) -> Result<(), String> {
        if !self.charge_once() {
            return Ok(());
        }
        let limit = self.feature_choices.iter().find(|c| c.key() == "charge");
        if let (Some(features), Some(limit)) = (&self.features, limit) {
            features.apply(limit).map_err(|e| e.to_string())?;
        }
        let mut next = self.feature_choices.clone();
        next.retain(|c| c.key() != "charge-once");
        self.save_features(next)
    }

    /// End a one-time charge when the charger is unplugged, also while the service was stopped.
    #[cfg(not(windows))]
    fn follow_charge(&mut self) -> Result<(), String> {
        if !self.charge_once() {
            return Ok(());
        }
        let Some(ac) = self.features.as_ref().and_then(|f| f.on_ac()) else {
            return Ok(());
        };
        if ac {
            if let Err(e) = std::fs::remove_file(self.charger_wait())
                && e.kind() != std::io::ErrorKind::NotFound
            {
                return Err(e.to_string());
            }
            return Ok(());
        }
        if self.charger_wait().exists() {
            return Ok(());
        }
        // Keep the old state until the limit is back, so that a failed write is tried again.
        self.end_charge_once()
    }

    /// The saved keyboard level is the one for AC power, so it survives a service restart on battery.
    #[cfg(not(windows))]
    fn restore_keyboard(&self) -> Result<(), String> {
        let saved = self
            .feature_choices
            .iter()
            .find(|c| matches!(c, Command::Keyboard(_)));
        match (&self.features, saved) {
            (Some(features), Some(level)) => features.apply(level).map_err(|e| e.to_string()),
            _ => Ok(()),
        }
    }

    /// Turn the keyboard light off when AC goes away and restore it when AC returns.
    #[cfg(not(windows))]
    fn follow_keyboard(&mut self) -> Result<(), String> {
        let Some(features) = self.features.as_ref().filter(|_| self.keyboard_unplug()) else {
            self.keyboard_ac = None;
            return Ok(());
        };
        let Some(ac) = features.on_ac() else {
            return Ok(());
        };
        let Some(level) = features.keyboard() else {
            return Ok(());
        };
        let before = self.keyboard_ac;
        if before != Some(ac) {
            if ac {
                if before.is_some() {
                    self.restore_keyboard()?;
                }
            } else {
                // The Fn key may have changed the level since the last saved choice.
                let choice = Command::Keyboard(level);
                if !self.feature_choices.contains(&choice) {
                    self.save_feature(choice)?;
                }
                if let Some(features) = &self.features {
                    features
                        .apply(&Command::Keyboard(0))
                        .map_err(|e| e.to_string())?;
                }
            }
            self.keyboard_ac = Some(ac);
        }
        Ok(())
    }

    #[cfg(not(windows))]
    fn set_keyboard_unplug(&mut self, on: bool) -> Result<String, String> {
        if self.features.as_ref().and_then(|f| f.keyboard()).is_none() {
            return Err("feature unavailable".into());
        }
        if on != self.keyboard_unplug() {
            if !on && self.keyboard_ac == Some(false) {
                self.restore_keyboard()?;
                self.keyboard_ac = None;
            }
            self.save_feature(Command::KeyboardUnplug(on))?;
            if on {
                self.follow_keyboard()?;
            }
        }
        Ok(ipc::reply(self.data.settings, &self.live))
    }

    #[cfg(not(windows))]
    fn power_unplug(&self) -> bool {
        self.feature_choices.contains(&Command::PowerUnplug(true))
    }

    /// The chosen CPU preset; balanced keeps the original caps.
    #[cfg(not(windows))]
    fn power_choice(&self) -> u8 {
        self.feature_choices
            .iter()
            .find_map(|c| match c {
                Command::Power(n) => Some(*n),
                _ => None,
            })
            .unwrap_or(1)
    }

    #[cfg(not(windows))]
    fn silence_power(&mut self, on: bool) -> Result<(), String> {
        if on != self.power_silenced
            && let Some(features) = &self.features
        {
            let preset = if on { 0 } else { self.power_choice() };
            features
                .apply(&Command::Power(preset))
                .map_err(|e| e.to_string())?;
            self.power_silenced = on;
        }
        Ok(())
    }

    /// Run the silent preset when AC goes away and the chosen one when AC returns.
    #[cfg(not(windows))]
    fn follow_battery_power(&mut self) -> Result<(), String> {
        let Some(features) = self.features.as_ref().filter(|_| self.power_unplug()) else {
            self.power_ac = None;
            return Ok(());
        };
        let Some(ac) = features.on_ac().filter(|_| features.power()) else {
            return Ok(());
        };
        if self.power_ac != Some(ac) {
            // Keep the old state on failure, so that the change is tried again.
            self.silence_power(!ac)?;
            self.power_ac = Some(ac);
        }
        Ok(())
    }

    #[cfg(not(windows))]
    fn set_power_unplug(&mut self, on: bool) -> Result<String, String> {
        if !self.features.as_ref().is_some_and(|f| f.power()) {
            return Err("feature unavailable".into());
        }
        if on != self.power_unplug() {
            if !on {
                self.silence_power(false)?;
                self.power_ac = None;
            }
            self.save_feature(Command::PowerUnplug(on))?;
            if on {
                self.follow_battery_power()?;
            }
        }
        Ok(ipc::reply(self.data.settings, &self.live))
    }

    fn gmode_unplug(&self) -> bool {
        self.feature_choices.contains(&Command::GModeUnplug(true))
    }

    /// Turn G-Mode off when AC goes away. It stays on if it was turned on while on battery.
    fn follow_gmode(&mut self, ac: Option<bool>) {
        let Some(ac) = ac else { return };
        if self.gmode && !ac && self.gmode_ac == Some(true) && self.gmode_unplug() {
            self.set_gmode(false);
        }
        self.gmode_ac = Some(ac);
    }

    fn set_gmode(&mut self, on: bool) -> String {
        if on && !self.gmode {
            self.gmode_ac = None;
            self.gmode_previous = Some((self.live.active, self.live.why.clone()));
            self.gmode = true;
            self.live.active = 2;
            self.live.why = "gmode".into();
            self.live.boost = 100;
            self.live.custom = true;
        } else if !on && self.gmode {
            self.gmode = false;
            let (active, why) = self
                .gmode_previous
                .clone()
                .filter(|(active, _)| self.data.has_mode(*active))
                .unwrap_or((self.data.settings.mode, String::new()));
            self.gmode_previous = Some((active, why.clone()));
            self.live.active = active;
            self.live.why = why;
        }
        ipc::reply(self.data.settings, &self.live)
    }

    fn feature_request(&mut self, command: Command) -> Result<String, String> {
        if matches!(command, Command::DynamicBoost(_)) {
            return Err("feature unavailable".into());
        }
        #[cfg(not(windows))]
        let gmode_available = self.features.is_some();
        #[cfg(windows)]
        let gmode_available = true;
        if gmode_available && matches!(command, Command::GModeUnplug(_)) {
            self.save_feature(command)?;
            return Ok(ipc::reply(self.data.settings, &self.live));
        }
        #[cfg(not(windows))]
        if let Command::KeyboardUnplug(on) = command {
            return self.set_keyboard_unplug(on);
        }
        #[cfg(not(windows))]
        if let Command::PowerUnplug(on) = command {
            return self.set_power_unplug(on);
        }
        #[cfg(not(windows))]
        if let Command::ChargeOnce(on) = command {
            return self.set_charge_once(on);
        }
        #[cfg(not(windows))]
        if let Some(hardware) = &self.features {
            match command {
                Command::Caps => return Ok(hardware.caps()),
                Command::Info => {
                    return Ok(format!(
                        "{}{}{}{} preset={} watts={} gmode={} gmodeunplug={}",
                        hardware.info(),
                        if self.charge_once() {
                            " chargeonce=1"
                        } else if matches!(hardware.charge(), Some(Command::Charge(..))) {
                            " chargeonce=0"
                        } else {
                            ""
                        },
                        if hardware.keyboard().is_some() {
                            format!(" kbdunplug={}", u8::from(self.keyboard_unplug()))
                        } else {
                            String::new()
                        },
                        if hardware.power() {
                            format!(" powerunplug={}", u8::from(self.power_unplug()))
                        } else {
                            String::new()
                        },
                        if self.power_silenced {
                            0
                        } else {
                            self.power_choice()
                        },
                        self.package_w.map_or("-".into(), |w| format!("{w:.1}")),
                        u8::from(self.gmode),
                        u8::from(self.gmode_unplug())
                    ));
                }
                Command::GMode(on) => return Ok(self.set_gmode(on)),
                _ => {}
            }
            let mut next = self.feature_choices.clone();
            next.retain(|c| c.key() != command.key());
            if command.key() == "charge" {
                next.retain(|c| c.key() != "charge-once"); // A new limit replaces the one-time charge.
            }
            next.push(command.clone());
            save(&self.state, &settings_text(self.data.settings, &next))
                .map_err(|e| e.to_string())?;
            if let Err(e) = hardware.apply(&command) {
                if let Err(error) = save(
                    &self.state,
                    &settings_text(self.data.settings, &self.feature_choices),
                ) {
                    eprintln!("openg15d: settings rollback: {error}");
                }
                return Err(e.to_string());
            }
            self.feature_choices = next;
            // A manual choice on battery wins even if the periodic check has not seen the unplug.
            match command {
                Command::Power(_) => {
                    self.power_silenced = false;
                    if self.power_unplug() {
                        self.power_ac = hardware.on_ac().or(self.power_ac);
                    }
                }
                Command::Keyboard(_) if self.keyboard_unplug() => {
                    self.keyboard_ac = hardware.on_ac().or(self.keyboard_ac);
                }
                _ => {}
            }
            return Ok(ipc::reply(self.data.settings, &self.live));
        }
        #[cfg(windows)]
        match command {
            Command::Caps => {
                return Ok(self.windows_features.caps(&self.state));
            }
            Command::Info => {
                return Ok(format!(
                    "{} gmodeunplug={}",
                    self.windows_features.info(&self.state, self.gmode),
                    u8::from(self.gmode_unplug())
                ));
            }
            Command::GMode(on) => return Ok(self.set_gmode(on)),
            Command::Power(preset) => {
                power_windows::set(&self.state, preset).map_err(|e| e.to_string())?;
                return Ok(ipc::reply(self.data.settings, &self.live));
            }
            _ => {}
        }
        match command {
            Command::Caps => {
                Ok("ok caps health=0 charge=0 power=0 kbd=0 timeout=0 fnlock=0 gmode=0".into())
            }
            Command::Info => Ok(format!(
                "ok info watts={} gmode={}",
                self.package_w.map_or("-".into(), |w| format!("{w:.1}")),
                u8::from(self.gmode)
            )),
            _ => Err("feature unavailable".into()),
        }
    }

    fn request(&mut self, req: Request) -> Result<String, String> {
        if let Request::Feature(command) = req {
            return self.feature_request(command);
        }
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
                settings_text(self.data.settings, &self.feature_choices),
                settings_text(next.settings, &self.feature_choices),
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
            if !self.gmode && (!self.data.settings.auto || !self.data.has_mode(self.live.active)) {
                self.gmode_previous = None;
                self.live.active = self.data.settings.mode;
                self.live.why.clear();
            }
        }
        Ok(ipc::reply(self.data.settings, &self.live))
    }
}

#[cfg(not(windows))]
struct FeatureRestore(Arc<Mutex<Shared>>);
#[cfg(not(windows))]
impl Drop for FeatureRestore {
    fn drop(&mut self) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .features
            .take();
    }
}

/// Serve only the detection failure, without constructing a controller or feature backend.
fn unsupported(socket: &Path, limit: Option<f64>, reason: String) -> io::Result<()> {
    eprintln!("openg15d: hardware unsupported: {reason}");
    let handle = move |line: &str| transport::serve_unsupported(line, &reason);
    let mut listener = transport::listen(socket, handle)?;
    let start = Instant::now();
    while !STOP.load(Ordering::SeqCst) && !limit.is_some_and(|s| start.elapsed().as_secs_f64() >= s)
    {
        std::thread::sleep(Duration::from_millis(100));
    }
    listener.finish()?;
    #[cfg(not(windows))]
    let _ = std::fs::remove_file(socket);
    Ok(())
}

fn run(
    dry: bool,
    limit: Option<f64>,
    data: Configuration,
    socket: &Path,
    state: PathBuf,
    modes: PathBuf,
    rules: PathBuf,
) -> io::Result<()> {
    #[cfg(windows)]
    // SAFETY: changes only the process console output encoding.
    unsafe {
        let _ = windows::Win32::System::Console::SetConsoleOutputCP(65001);
    }
    #[cfg(not(windows))]
    // SAFETY: the handler only stores to an atomic, which is async-signal-safe.
    unsafe {
        signal(SIGINT, on_signal);
        signal(SIGTERM, on_signal);
    }
    let b = match detect(dry) {
        Ok(b) => b,
        Err(e) if dry => return Err(e),
        Err(e) => return unsupported(socket, limit, e.to_string()),
    };
    #[cfg(not(windows))]
    let mut rapl = Rapl::detect(Path::new("/")).ok();
    let root = Path::new("/");
    let t0 = Instant::now();
    let mut procs = automatic::scan_processes(root);
    let mut next_scan = SCAN_INTERVAL;
    let mut conflict = conflict::scan(root, &procs);
    let mut selection = automatic::Selection::new(data.decide(
        &procs,
        automatic::on_ac(root),
        automatic::rule_charge(root, ""),
    ));
    let history_path = state.with_file_name("history");
    let mut history = if !dry || history_path != Path::new(STATE).with_file_name("history") {
        match history::Ring::open(&history_path) {
            Ok(ring) => Some(ring),
            Err(e) => {
                eprintln!("openg15d: history: {e}");
                None
            }
        }
    } else {
        None
    };
    #[cfg(target_os = "linux")]
    if history.is_some()
        && let Err(e) = gpu_apps::start(root, state.with_file_name("gpu-apps"))
    {
        eprintln!("openg15d: GPU app history: {e}");
    }
    let mut next_history = Duration::from_secs(60);
    let settings = data.settings;
    let cfg = config(&data, selection.active);
    let feature_choices = saved_features(&state);
    #[cfg(not(windows))]
    let features = (!dry).then(|| openg15_core::feature_linux::Features::new(root, &state));
    let shared = Arc::new(Mutex::new(Shared {
        data,
        live: Live {
            active: selection.active,
            why: selection.why.clone(),
            conflict: conflict.clone(),
            ..Live::default()
        },
        changed: false,
        feature_choices,
        gmode: false,
        gmode_previous: None,
        gmode_ac: None,
        package_w: None,
        #[cfg(windows)]
        windows_features: Default::default(),
        #[cfg(not(windows))]
        features,
        #[cfg(not(windows))]
        keyboard_ac: None,
        #[cfg(not(windows))]
        power_ac: None,
        #[cfg(not(windows))]
        power_silenced: false,
        state,
        modes,
        rules,
    }));
    #[cfg(windows)]
    if !dry {
        features_windows::start(&shared);
    }
    #[cfg(not(windows))]
    let _feature_restore = FeatureRestore(shared.clone());
    #[cfg(target_os = "linux")]
    if !dry {
        // Unit operations can wait for systemd jobs; keep them off the fan-control thread.
        std::thread::spawn(|| {
            while !STOP.load(Ordering::SeqCst) {
                if let Err(e) = dboost::reconcile(Path::new("/")) {
                    eprintln!("openg15d: Dynamic Boost: {e}");
                }
                std::thread::sleep(SCAN_INTERVAL);
            }
        });
    }
    let listener = if !cfg!(windows) || !dry {
        let shared = shared.clone();
        Some(transport::listen(socket, move |line| {
            transport::serve(line, &shared)
        })?)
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
    let mut input = FanInput::default();
    let first = input.read(&initial, false);
    let mut c = Controller::new(cfg, first);
    let mut firmware = firmware::Firmware::new(!apply(&b, Controller::release(), dry)?);
    let mut resume = firmware::Resume::new();
    #[cfg(not(windows))]
    shared
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .reapply_features();
    println!(
        "openg15d: run{} start {first:.0} °C {settings:?}",
        if dry { " (dry-run)" } else { "" }
    );

    println!("openg15d: active {} ({})", selection.active, selection.why);
    #[cfg(windows)]
    let firmware_gmode = true;
    #[cfg(not(windows))]
    let mut firmware_gmode = b.firmware_gmode();
    #[cfg(target_os = "linux")]
    let keys = (!dry).then(|| keys::watch(shared.clone()));
    let mut last_log = -60.0;
    while !STOP.load(Ordering::SeqCst) {
        std::thread::sleep(TICK);
        let elapsed = t0.elapsed();
        let now = elapsed.as_secs_f64();
        if STOP.load(Ordering::SeqCst) || limit.is_some_and(|l| now >= l) {
            break;
        }
        let resumed = resume.tick();
        if elapsed >= next_scan {
            procs = automatic::scan_processes(root);
            conflict = conflict::scan(root, &procs);
            next_scan += SCAN_INTERVAL;
            if next_scan <= elapsed {
                next_scan = elapsed + SCAN_INTERVAL;
            }
        }
        let (data, changed, gmode, restored) = {
            let mut sh = shared.lock().unwrap_or_else(|e| e.into_inner());
            let restored = if sh.gmode {
                None
            } else {
                sh.gmode_previous.take()
            };
            (
                sh.data.clone(),
                std::mem::take(&mut sh.changed),
                sh.gmode,
                restored,
            )
        };
        let previous = selection.active;
        if let Some((active, why)) = restored {
            selection = automatic::Selection::new((active, why));
        } else if !gmode {
            selection.update(
                data.decide(
                    &procs,
                    automatic::on_ac(root),
                    automatic::rule_charge(root, &selection.why),
                ),
                data.settings.auto && !changed,
                elapsed,
            );
        }
        if changed || selection.active != previous {
            c.set_config(config(&data, selection.active));
        }
        if selection.active != previous {
            println!("openg15d: active {} ({})", selection.active, selection.why);
        }
        let s = Backend::snapshot(&b);
        // Unreadable sensors count as hot: fail towards more cooling.
        let was_lost = input.cpu_lost();
        let raw = input.read(&s, resumed);
        if input.cpu_lost() != was_lost {
            eprintln!(
                "openg15d: {}",
                if was_lost {
                    "CPU temperature is readable again"
                } else {
                    "CPU temperature is unreadable; using full fans until it returns, unless firmware G-Mode controls them"
                }
            );
        }
        #[cfg(not(windows))]
        let cpu_w = rapl.as_mut().and_then(|r| r.watts(now));
        #[cfg(not(windows))]
        let load = Load {
            cpu_w,
            gpu_active: s.gpu_awake == Some(true),
        };
        #[cfg(windows)]
        let (cpu_w, load) = (None::<f32>, Load::default());
        #[cfg(not(windows))]
        if !dry
            && gmode
            && firmware_gmode
            && let Err(e) = firmware.gmode(&b, &s, resumed)
        {
            eprintln!("openg15d: firmware G-Mode unavailable: {e}; using full fans");
            firmware_gmode = false;
        }
        let native_gmode = gmode && firmware_gmode;
        let a = if native_gmode {
            Action::default()
        } else if gmode {
            c.full_speed(raw)
        } else {
            c.step_with(now, raw, load)
        };
        if cfg!(windows) && dry {
            print_snapshot(&s);
            println!(
                "Dry-run decision: profile={:?}, boost={:?}",
                a.profile, a.boost
            );
        }
        if !dry {
            #[cfg(windows)]
            if native_gmode {
                firmware.gmode(&b, &s, resumed)?;
            }
            if !native_gmode {
                firmware.tick(&b, &s, a, resumed, elapsed)?;
            }
        }
        {
            let mut sh = shared.lock().unwrap_or_else(|e| e.into_inner());
            sh.package_w = cpu_w;
            sh.follow_gmode(automatic::on_ac(root));
            #[cfg(not(windows))]
            if let Some(features) = &sh.features
                && let Err(e) = features.follow_power()
            {
                eprintln!("openg15d: update CPU frequency caps: {e}");
            }
            #[cfg(not(windows))]
            if let Err(e) = sh.follow_keyboard() {
                eprintln!("openg15d: keyboard light: {e}");
            }
            #[cfg(not(windows))]
            if let Err(e) = sh.follow_charge() {
                eprintln!("openg15d: restore charge limit: {e}");
            }
            #[cfg(not(windows))]
            if let Err(e) = sh.follow_battery_power() {
                eprintln!("openg15d: battery CPU preset: {e}");
            }
            if !sh.changed && sh.gmode == gmode {
                sh.live = Live {
                    boost: if native_gmode {
                        s.boost.iter().copied().max().unwrap_or(0)
                    } else {
                        c.boost()
                    },
                    custom: !native_gmode && c.mode() == Mode::Custom,
                    active: if gmode { 2 } else { selection.active },
                    why: if gmode {
                        "gmode".into()
                    } else {
                        selection.why.clone()
                    },
                    ..Live::default()
                };
            }
            sh.live.conflict.clone_from(&conflict);
            sh.live.update_readings(&s);
            sh.live.cpu_lost = input.cpu_lost();
            if elapsed >= next_history {
                next_history += Duration::from_secs(60);
                if next_history <= elapsed {
                    next_history = elapsed + Duration::from_secs(60);
                }
                if let Some(ring) = &mut history {
                    #[cfg(target_os = "linux")]
                    let cpu_start = dry.then(history::thread_cpu_ns);
                    let mode = if gmode {
                        ipc::MAX_MODES
                    } else {
                        selection.active
                    };
                    let result = ring.sample(&sh.live, cpu_w, mode, automatic::on_ac(root));
                    #[cfg(target_os = "linux")]
                    if let Some(start) = cpu_start {
                        println!(
                            "history: sample CPU {} ns",
                            history::thread_cpu_ns().saturating_sub(start)
                        );
                    }
                    if let Err(e) = result {
                        eprintln!("openg15d: history sample: {e}");
                    }
                }
            }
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
    #[cfg(target_os = "linux")]
    drop(keys);
    let mut listener = listener;
    if let Some(listener) = &mut listener {
        listener.finish()?;
    }
    #[cfg(not(windows))]
    {
        apply(&b, Controller::release(), dry)?;
        restore.armed = false;
        let sh = shared.lock().unwrap_or_else(|e| e.into_inner());
        if sh.keyboard_ac == Some(false)
            && let Err(e) = sh.restore_keyboard()
        {
            eprintln!("openg15d: restore keyboard light: {e}");
        }
        if let Some(features) = &sh.features {
            features.restore_power()?;
        }
        drop(sh);
        #[cfg(target_os = "linux")]
        gpu_apps::save();
        let _ = std::fs::remove_file(socket);
    }
    #[cfg(windows)]
    {
        restore.restore()?;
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
    if args.first().is_some_and(|arg| arg == "status") {
        return status();
    }
    if args.first().is_some_and(|arg| arg == "get") {
        return cli::get(Path::new(
            &value("--socket").unwrap_or_else(|| ipc::SOCKET.into()),
        ));
    }
    if args.first().is_some_and(|arg| arg == "history") {
        let range = ipc::HistoryRange::parse(args.get(1).map_or("", String::as_str))
            .map_err(io::Error::other)?;
        return cli::history(
            Path::new(&value("--socket").unwrap_or_else(|| ipc::SOCKET.into())),
            range,
            flag("--csv"),
        );
    }
    if let Some(command @ ("export" | "import")) = args.first().map(String::as_str) {
        let socket = value("--socket").unwrap_or_else(|| ipc::SOCKET.into());
        let file = args.get(1).filter(|name| !name.starts_with("--"));
        return match (command, file) {
            ("export", file) => cli::export(Path::new(&socket), file.map(Path::new)),
            (_, Some(file)) => cli::import(Path::new(&socket), Path::new(file)),
            _ => Err(io::Error::other(
                "usage: openg15d import FILE [--socket PATH]",
            )),
        };
    }
    if args.first().is_some_and(|arg| arg == "mode") {
        let name = args.get(1).filter(|name| !name.starts_with("--"));
        let name = name.ok_or_else(|| {
            io::Error::other(
                "usage: openg15d mode silent|balanced|gaming|render|battery|NUMBER|CUSTOM_NAME [--socket PATH]",
            )
        })?;
        let socket = value("--socket").unwrap_or_else(|| ipc::SOCKET.into());
        return cli::set_mode(Path::new(&socket), name);
    }
    if args.first().is_some_and(|arg| arg == "smart") {
        let on = match args.get(1).map(String::as_str) {
            Some("on") => Some(true),
            Some("off") => Some(false),
            Some("toggle") => None,
            _ => {
                return Err(io::Error::other(
                    "usage: openg15d smart on|off|toggle [--socket PATH]",
                ));
            }
        };
        let socket = value("--socket").unwrap_or_else(|| ipc::SOCKET.into());
        return cli::set_smart(Path::new(&socket), on);
    }
    if args.first().is_some_and(|arg| arg == "gmode") {
        if args.get(1).map(String::as_str) != Some("toggle") {
            return Err(io::Error::other(
                "usage: openg15d gmode toggle [--socket PATH]",
            ));
        }
        let on = ipc::toggle_gmode(Path::new(
            &value("--socket").unwrap_or_else(|| ipc::SOCKET.into()),
        ))?;
        println!("G-Mode {}", if on { "on" } else { "off" });
        return Ok(());
    }
    #[cfg(not(windows))]
    if args.first().is_some_and(|arg| arg == "restore-power") {
        let state = PathBuf::from(value("--state").unwrap_or_else(|| STATE.into()));
        storage::check_defaults(
            &state,
            Path::new(MODES),
            Path::new(RULES),
            Path::new(ipc::SOCKET),
        )?;
        return openg15_core::feature_linux::Features::new(Path::new("/"), &state).restore_power();
    }
    #[cfg(windows)]
    if args.first().is_some_and(|arg| arg == "restore-power") {
        if !Path::new(STATE).with_file_name("power-frequency").exists() {
            return Ok(());
        }
        storage::check_defaults(
            Path::new(STATE),
            Path::new(MODES),
            Path::new(RULES),
            Path::new(ipc::SOCKET),
        )?;
        return power_windows::restore_originals(Path::new(STATE));
    }
    #[cfg(target_os = "linux")]
    if args.first().is_some_and(|arg| arg == "keys") {
        return keys::run(&args[1..]);
    }
    let dry = flag("--dry-run");
    let limit = value("--seconds").and_then(|v| v.parse().ok());
    let socket = PathBuf::from(value("--socket").unwrap_or_else(|| ipc::SOCKET.into()));
    let state = PathBuf::from(value("--state").unwrap_or_else(|| STATE.into()));
    let modes = PathBuf::from(value("--modes").unwrap_or_else(|| MODES.into()));
    let rules = PathBuf::from(value("--rules").unwrap_or_else(|| RULES.into()));
    if args.first().is_some_and(|arg| arg == "run") && !(cfg!(windows) && dry) {
        storage::check_defaults(&state, &modes, &rules, &socket)?;
    }
    let mut data = Configuration::default();
    match std::fs::read_to_string(&modes) {
        Ok(text) => match ipc::parse_modes(&text) {
            Ok(modes) => data.modes = modes,
            Err(e) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid modes file: {e}"),
                ));
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(io::Error::new(e.kind(), format!("modes file: {e}")));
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
            return Err(io::Error::new(e.kind(), format!("rules file: {e}")));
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
            #[cfg(windows)]
            if foreground {
                service_windows::register_console_handler()?;
            }
            run(dry, limit, data, &socket, state, modes, rules)
        }
        _ => {
            eprintln!(
                "usage: openg15d status | get [--socket PATH] | history 24h|7d|30d [--csv] [--socket PATH] | mode NAME [--socket PATH] | smart on|off|toggle [--socket PATH] | gmode toggle [--socket PATH] | export [FILE] [--socket PATH] | import FILE [--socket PATH] | keys [--seconds N] (Linux) | run [--dry-run] [--seconds N] [--mode N] [--steady] [--predict] [--socket PATH] [--state PATH] [--rules PATH] [--modes PATH]"
            );
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(not(windows))]
    fn exchange(shared: &Mutex<Shared>, request: &str) -> String {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixStream;

        let (mut client, server) = UnixStream::pair().unwrap();
        client.write_all(request.as_bytes()).unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();
        transport::serve_one(server, |line| transport::serve(line, shared)).unwrap();
        let mut reply = String::new();
        BufReader::new(client).read_line(&mut reply).unwrap();
        reply
    }

    #[cfg(windows)]
    fn exchange(shared: &Mutex<Shared>, request: &str) -> String {
        use openg15_core::pipe::{self, Server};

        if !request.ends_with('\n') || request.len() > ipc::MAX_LINE_BYTES {
            return transport::serve(request, shared);
        }
        let path = PathBuf::from(format!(r"\\.\pipe\openg15d-config-{}", std::process::id()));
        let server = Server::create(&path).unwrap();
        std::thread::scope(|scope| {
            let worker =
                scope.spawn(|| server.serve(|line| transport::serve(line, shared)).unwrap());
            let reply = pipe::request(&path, request).unwrap();
            worker.join().unwrap();
            reply
        })
    }

    #[test]
    fn transport_edits_persist_and_remove_references() {
        let root = std::env::temp_dir().join(format!("openg15d-config-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let shared = Mutex::new(Shared {
            data: Configuration::default(),
            live: Live {
                cpu: Some(52),
                gpu: Some(40),
                rpm: Some(2100),
                ..Live::default()
            },
            changed: false,
            feature_choices: Vec::new(),
            gmode: false,
            gmode_previous: None,
            gmode_ac: None,
            package_w: None,
            #[cfg(windows)]
            windows_features: Default::default(),
            #[cfg(not(windows))]
            features: None,
            #[cfg(not(windows))]
            keyboard_ac: None,
            #[cfg(not(windows))]
            power_ac: None,
            #[cfg(not(windows))]
            power_silenced: false,
            state: root.join("settings"),
            modes: root.join("modes"),
            rules: root.join("rules"),
        });
        let send = |s: &str| exchange(&shared, s);
        #[cfg(not(windows))]
        assert!(send("caps\n").contains("power=0"));
        assert!(send("kbd level=2\n").starts_with("err"));
        assert!(send("rule-add app=../etc mode=2\n").starts_with("err"));
        assert!(send("set mode=5\n").starts_with("err"));
        assert!(send("mode-save name=Quiet%20work icon=🌙 points=40:0,60:10\n").starts_with("ok"));
        let modes = ipc::parse_modes_reply(&send("modes\n")).unwrap();
        assert_eq!(modes[&5].name, "Quiet work");
        let (settings, live) = ipc::parse_reply(&send("set mode=5 auto=0\n")).unwrap();
        assert_eq!(settings.mode, 5);
        assert_eq!(
            (live.active, live.cpu, live.gpu, live.rpm),
            (5, Some(52), Some(40), Some(2100))
        );
        assert_eq!(
            config(&shared.lock().unwrap().data, 5).curve.boost_at(50.0),
            5
        );
        assert!(send("rule-add app=editor mode=5\n").starts_with("ok"));
        assert!(send("battery-rule off\n").starts_with("ok"));
        let text = std::fs::read_to_string(root.join("rules")).unwrap();
        let (rules, battery, errors) = rules::parse_file(&text, &modes);
        assert!(errors.is_empty());
        assert_eq!(rules.len(), rules::default_rules().len() + 1);
        assert_eq!(battery, 0);
        assert!(text.contains("editor = custom:Quiet%20work"));
        assert!(send("rule-move app=editor direction=up\n").starts_with("ok"));
        let (moved, battery) = ipc::parse_rules_reply(&send("rules\n")).unwrap();
        assert_eq!(moved[7].app(), "editor");
        assert_eq!(moved[8].app(), "gamescope");
        assert_eq!(battery, 0);
        let text = std::fs::read_to_string(root.join("rules")).unwrap();
        assert_eq!(rules::parse_file(&text, &modes), (moved.clone(), 0, vec![]));
        assert!(send("rule-move app=blender direction=up\n").starts_with("err"));
        assert!(send("rule-move app=unknown direction=down\n").starts_with("err"));
        assert!(send("rule-move app=gamescope direction=down\n").starts_with("err"));
        assert_eq!(ipc::parse_rules_reply(&send("rules\n")).unwrap().0, moved);
        let blocked_rules = root.join("blocked-rules");
        std::fs::create_dir(&blocked_rules).unwrap();
        shared.lock().unwrap().rules = blocked_rules;
        assert!(send("rule-move app=editor direction=down\n").starts_with("err"));
        assert_eq!(ipc::parse_rules_reply(&send("rules\n")).unwrap().0, moved);
        shared.lock().unwrap().rules = root.join("rules");
        assert!(send("rule-move app=editor direction=down\n").starts_with("ok"));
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
            (rules::default_rules(), 0)
        );
        assert!(send("get\r\n").starts_with("ok"));
        assert!(send("set mode=2\r\n").starts_with("ok"));
        assert!(send("set\tmode=2\r\n").starts_with("err"));
        assert!(send("get\r\r\n").starts_with("err"));
        assert!(send("set mode=2").starts_with("err"));
        assert!(send(&format!("set mode=2 {}\n", " ".repeat(256))).starts_with("err"));
        let blocked = root.join("blocked");
        std::fs::create_dir(&blocked).unwrap();
        shared.lock().unwrap().modes = blocked;
        assert!(send("mode-save name=Blocked icon= points=40:0,60:10\n").starts_with("err"));
        assert!(ipc::parse_modes_reply(&send("modes\n")).unwrap().is_empty());
        shared.lock().unwrap().modes = root.join("modes");
        for i in 0..8 {
            assert!(
                send(&format!("mode-save name=Mode{i} icon= points=40:0,60:10\n"))
                    .starts_with("ok")
            );
        }
        let reply = send("modes\n");
        assert!(reply.len() > ipc::MAX_LINE_BYTES);
        assert_eq!(ipc::parse_modes_reply(&reply).unwrap().len(), 8);
        for i in rules::default_rules().len()..64 {
            assert!(
                send(&format!("rule-add app=app{i}{} mode=5\n", "x".repeat(25))).starts_with("ok")
            );
        }
        let reply = send("rules\n");
        assert!(reply.len() > ipc::MAX_LINE_BYTES);
        assert!(reply.len() <= ipc::MAX_REPLY_BYTES);
        assert_eq!(ipc::parse_rules_reply(&reply).unwrap().0.len(), 64);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(windows))]
    #[test]
    fn feature_service_persists_and_reapplies() {
        let root =
            std::env::temp_dir().join(format!("openg15-feature-service-{}", std::process::id()));
        let battery = root.join("sys/class/power_supply/BAT0");
        std::fs::create_dir_all(&battery).unwrap();
        for (name, value) in [
            ("charge_control_start_threshold", "75"),
            ("charge_control_end_threshold", "80"),
            ("charge_types", "Custom"),
            ("capacity", "78"),
        ] {
            std::fs::write(battery.join(name), value).unwrap();
        }
        let shared = Mutex::new(Shared {
            data: Configuration::default(),
            live: Live::default(),
            changed: false,
            state: root.join("settings"),
            modes: root.join("modes"),
            rules: root.join("rules"),
            feature_choices: Vec::new(),
            gmode: false,
            gmode_previous: None,
            gmode_ac: None,
            package_w: None,
            #[cfg(windows)]
            windows_features: Default::default(),
            features: Some(openg15_core::feature_linux::Features::new(
                &root,
                &root.join("settings"),
            )),
            keyboard_ac: None,
            #[cfg(not(windows))]
            power_ac: None,
            #[cfg(not(windows))]
            power_silenced: false,
        });
        let send = |line: &str| exchange(&shared, line);
        assert!(send("caps\n").contains("charge=1"));
        assert!(send("charge start=50 stop=60\n").starts_with("ok"));
        assert!(send("set mode=2\n").starts_with("ok"));
        assert!(send("info\n").contains("start=50 stop=60"));
        assert!(send("charge start=99 stop=100\n").starts_with("err"));
        let choices = saved_features(&root.join("settings"));
        assert_eq!(choices, vec![Command::Charge(50, 60)]);
        std::fs::write(battery.join("charge_control_start_threshold"), "75").unwrap();
        std::fs::write(battery.join("charge_control_end_threshold"), "80").unwrap();
        for command in &choices {
            shared
                .lock()
                .unwrap()
                .features
                .as_ref()
                .unwrap()
                .apply(command)
                .unwrap();
        }
        assert!(send("info\n").contains("start=50 stop=60"));
        assert!(send("set mode=3 auto=0\n").starts_with("ok"));
        let (_, live) = ipc::parse_reply(&send("gmode on\n")).unwrap();
        assert_eq!(
            (live.active, live.boost, live.why.as_str()),
            (2, 100, "gmode")
        );
        assert!(send("info\n").contains("gmode=1"));
        let (_, live) = ipc::parse_reply(&send("gmode off\n")).unwrap();
        assert_eq!((live.active, live.why.as_str()), (3, ""));
        assert!(send("info\n").contains("gmode=0"));
        assert_eq!(
            shared.lock().unwrap().gmode_previous,
            Some((3, String::new()))
        );
        for (option, sources, stays_on) in [
            ("off", [Some(true), Some(false)], true),
            ("on", [Some(true), Some(false)], false),
            // An unreadable adapter is not treated as unplugged.
            ("on", [Some(true), None], true),
            // Turned on after unplugging.
            ("on", [Some(false), Some(false)], true),
        ] {
            assert!(send(&format!("gmode-unplug {option}\n")).starts_with("ok"));
            assert!(send("gmode on\n").contains("active=2"));
            for ac in sources {
                shared.lock().unwrap().follow_gmode(ac);
            }
            let info = send("info\n");
            assert!(info.contains(&format!("gmode={}", u8::from(stays_on))));
            assert!(info.contains(&format!("gmodeunplug={}", u8::from(option == "on"))));
            assert_eq!(send("get\n").contains("active=3"), !stays_on);
            send("gmode off\n");
        }
        // The choice is saved for the next start.
        assert!(saved_features(&root.join("settings")).contains(&Command::GModeUnplug(true)));
        drop(shared);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(windows))]
    #[test]
    fn power_presets_reapply_on_service_restart() {
        use openg15_core::feature_linux::Features;
        let root =
            std::env::temp_dir().join(format!("openg15-power-service-{}", std::process::id()));
        let cpu = root.join("sys/devices/system/cpu/cpu0/cpufreq");
        std::fs::create_dir_all(&cpu).unwrap();
        let limit = cpu.join("scaling_max_freq");
        std::fs::write(&limit, "4500000").unwrap();
        std::fs::write(cpu.join("cpuinfo_max_freq"), "5200000").unwrap();
        let state = root.join("state/settings");
        let open = || {
            let shared = Shared {
                data: Configuration::default(),
                live: Live::default(),
                changed: false,
                feature_choices: saved_features(&state),
                gmode: false,
                gmode_previous: None,
                gmode_ac: None,
                package_w: None,
                #[cfg(windows)]
                windows_features: Default::default(),
                features: Some(Features::new(&root, &state)),
                keyboard_ac: None,
                #[cfg(not(windows))]
                power_ac: None,
                #[cfg(not(windows))]
                power_silenced: false,
                state: state.clone(),
                modes: root.join("modes"),
                rules: root.join("rules"),
            };
            shared.reapply_features();
            shared
        };
        for (preset, expected) in [(0, "3000000"), (1, "4500000"), (2, "5200000")] {
            let mut first = open();
            first
                .request(Request::Feature(Command::Power(preset)))
                .unwrap();
            assert_eq!(std::fs::read_to_string(&limit).unwrap(), expected);
            drop(first);
            assert_eq!(std::fs::read_to_string(&limit).unwrap(), "4500000");
            let restarted = open();
            assert_eq!(restarted.feature_choices, vec![Command::Power(preset)]);
            assert_eq!(std::fs::read_to_string(&limit).unwrap(), expected);
            drop(restarted);
            assert_eq!(std::fs::read_to_string(&limit).unwrap(), "4500000");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(windows))]
    #[test]
    fn one_time_full_charge_returns_to_the_limit_after_unplugging() {
        use openg15_core::feature_linux::Features;
        let root =
            std::env::temp_dir().join(format!("openg15-once-service-{}", std::process::id()));
        let battery = root.join("sys/class/power_supply/BAT0");
        let ac = root.join("sys/class/power_supply/AC");
        for dir in [&battery, &ac] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let write = |name: &str, value: &str| std::fs::write(battery.join(name), value).unwrap();
        let mode = || std::fs::read_to_string(battery.join("charge_types")).unwrap();
        let stop =
            || std::fs::read_to_string(battery.join("charge_control_end_threshold")).unwrap();
        let plug = |on: bool| std::fs::write(ac.join("online"), u8::from(on).to_string()).unwrap();
        std::fs::write(ac.join("type"), "Mains").unwrap();
        write("charge_control_start_threshold", "75");
        write("charge_control_end_threshold", "80");
        write("charge_types", "Trickle Fast [Standard] Adaptive Custom");
        let state = root.join("state/settings");
        let open = || {
            let shared = Shared {
                data: Configuration::default(),
                live: Live::default(),
                changed: false,
                feature_choices: saved_features(&state),
                gmode: false,
                gmode_previous: None,
                gmode_ac: None,
                package_w: None,
                features: Some(Features::new(&root, &state)),
                keyboard_ac: None,
                #[cfg(not(windows))]
                power_ac: None,
                #[cfg(not(windows))]
                power_silenced: false,
                state: state.clone(),
                modes: root.join("modes"),
                rules: root.join("rules"),
            };
            shared.reapply_features();
            shared
        };
        let send = |shared: &mut Shared, line: &str| {
            shared.request(Request::Feature(Command::parse(line).unwrap()))
        };
        plug(true);
        let mut shared = open();
        // Without a limit there is nothing to lift.
        assert!(!send(&mut shared, "info").unwrap().contains("chargeonce"));
        assert!(send(&mut shared, "charge-once on").is_err());
        // Only a restorable custom limit below 100% can be lifted.
        for (kind, start, stop) in [
            ("Trickle Fast Standard [Adaptive] Custom", "75", "80"),
            ("Custom", "40", "80"),
            ("Custom", "95", "100"),
        ] {
            write("charge_types", kind);
            write("charge_control_start_threshold", start);
            write("charge_control_end_threshold", stop);
            assert!(!send(&mut shared, "info").unwrap().contains("chargeonce"));
            assert!(send(&mut shared, "charge-once on").is_err());
            assert_eq!(mode(), kind);
        }
        write("charge_control_start_threshold", "75");
        write("charge_control_end_threshold", "80");
        // The limit set in the BIOS counts even if it was never saved here.
        write("charge_types", "Trickle Fast Standard Adaptive [Custom]");
        assert!(send(&mut shared, "info").unwrap().contains("chargeonce=0"));
        send(&mut shared, "charge-once on").unwrap();
        assert_eq!(mode(), "Standard");
        assert!(send(&mut shared, "info").unwrap().contains("chargeonce=1"));
        shared.follow_charge().unwrap();
        assert_eq!(mode(), "Standard");
        // A restart while plugged in keeps charging; unplugging puts the limit back.
        drop(shared);
        let mut shared = open();
        assert_eq!(mode(), "Standard");
        shared.follow_charge().unwrap();
        plug(false);
        shared.follow_charge().unwrap();
        assert_eq!((mode().as_str(), stop().as_str()), ("Custom", "80"));
        assert_eq!(shared.feature_choices, vec![Command::Charge(75, 80)]);
        // Chosen on battery, it waits for the charger, also across a service restart.
        send(&mut shared, "charge-once on").unwrap();
        shared.follow_charge().unwrap();
        assert_eq!(mode(), "Standard");
        drop(shared);
        let mut shared = open();
        shared.follow_charge().unwrap();
        assert_eq!(mode(), "Standard");
        assert!(send(&mut shared, "info").unwrap().contains("chargeonce=1"));
        plug(true);
        shared.follow_charge().unwrap();
        // Shut down while charging, started again on battery.
        drop(shared);
        plug(false);
        let mut shared = open();
        shared.follow_charge().unwrap();
        assert_eq!(mode(), "Custom");
        plug(true);
        // Turning it off and choosing another limit both end it.
        send(&mut shared, "charge-once on").unwrap();
        send(&mut shared, "charge-once off").unwrap();
        assert_eq!(mode(), "Custom");
        send(&mut shared, "charge-once on").unwrap();
        send(&mut shared, "charge start=50 stop=60").unwrap();
        assert_eq!((mode().as_str(), stop().as_str()), ("Custom", "60"));
        assert_eq!(saved_features(&state), vec![Command::Charge(50, 60)]);
        send(&mut shared, "charge-once on").unwrap();
        send(&mut shared, "charge mode=standard").unwrap();
        assert_eq!(saved_features(&state), vec![Command::Standard]);
        drop(shared);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(windows))]
    #[test]
    fn keyboard_light_goes_off_on_battery_and_returns_on_ac() {
        use openg15_core::feature_linux::Features;
        let root = std::env::temp_dir().join(format!("openg15-kbd-service-{}", std::process::id()));
        let led = root.join("sys/class/leds/dell::kbd_backlight");
        let ac = root.join("sys/class/power_supply/AC");
        for dir in [&led, &ac] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(led.join("max_brightness"), "2").unwrap();
        std::fs::write(ac.join("type"), "Mains").unwrap();
        let plug = |on: bool| std::fs::write(ac.join("online"), u8::from(on).to_string()).unwrap();
        let press_fn = |level: &str| std::fs::write(led.join("brightness"), level).unwrap();
        let level = || std::fs::read_to_string(led.join("brightness")).unwrap();
        let state = root.join("state/settings");
        let open = || {
            let shared = Shared {
                data: Configuration::default(),
                live: Live::default(),
                changed: false,
                feature_choices: saved_features(&state),
                gmode: false,
                gmode_previous: None,
                gmode_ac: None,
                package_w: None,
                features: Some(Features::new(&root, &state)),
                keyboard_ac: None,
                #[cfg(not(windows))]
                power_ac: None,
                #[cfg(not(windows))]
                power_silenced: false,
                state: state.clone(),
                modes: root.join("modes"),
                rules: root.join("rules"),
            };
            shared.reapply_features();
            shared
        };
        let send = |shared: &mut Shared, line: &str| {
            shared.request(Request::Feature(Command::parse(line).unwrap()))
        };
        plug(true);
        press_fn("2");
        let mut shared = open();
        // Off by default: unplugging changes nothing.
        plug(false);
        shared.follow_keyboard().unwrap();
        assert_eq!(level(), "2");
        assert!(send(&mut shared, "info").unwrap().contains("kbdunplug=0"));
        plug(true);
        send(&mut shared, "kbd-unplug on").unwrap();
        assert!(send(&mut shared, "info").unwrap().contains("kbdunplug=1"));
        shared.follow_keyboard().unwrap();
        assert_eq!(level(), "2");
        // The level at unplug time comes back, and a change on battery is left alone until then.
        press_fn("1");
        plug(false);
        // A temporary settings write failure must not consume the unplug transition.
        std::fs::create_dir(state.with_extension("tmp")).unwrap();
        assert!(shared.follow_keyboard().is_err());
        assert_eq!(level(), "1");
        std::fs::remove_dir(state.with_extension("tmp")).unwrap();
        shared.follow_keyboard().unwrap();
        assert_eq!(level(), "0");
        press_fn("2");
        shared.follow_keyboard().unwrap();
        assert_eq!(level(), "2");
        plug(true);
        shared.follow_keyboard().unwrap();
        assert_eq!(level(), "1");
        // A manual choice immediately after unplugging wins even before the next poll.
        plug(false);
        send(&mut shared, "kbd level=2").unwrap();
        shared.follow_keyboard().unwrap();
        assert_eq!(level(), "2");
        plug(true);
        shared.follow_keyboard().unwrap();
        assert_eq!(level(), "2");
        press_fn("1");
        // A restart on battery keeps the AC level.
        plug(false);
        shared.follow_keyboard().unwrap();
        drop(shared);
        let mut shared = open();
        shared.follow_keyboard().unwrap();
        assert_eq!(level(), "0");
        // An explicit level chosen on battery applies now and stays after plugging in.
        send(&mut shared, "kbd level=2").unwrap();
        assert_eq!(level(), "2");
        shared.follow_keyboard().unwrap();
        assert_eq!(level(), "2");
        plug(true);
        shared.follow_keyboard().unwrap();
        assert_eq!(level(), "2");
        // Turning the option off or on while on battery takes effect at once.
        plug(false);
        shared.follow_keyboard().unwrap();
        assert_eq!(level(), "0");
        send(&mut shared, "kbd-unplug off").unwrap();
        assert_eq!(level(), "2");
        send(&mut shared, "kbd-unplug on").unwrap();
        assert_eq!(level(), "0");
        // An unreadable adapter is not treated as unplugged or plugged in.
        std::fs::remove_file(ac.join("online")).unwrap();
        shared.follow_keyboard().unwrap();
        assert_eq!(level(), "0");
        std::fs::remove_file(led.join("max_brightness")).unwrap();
        assert!(!send(&mut shared, "info").unwrap().contains("kbdunplug"));
        assert!(send(&mut shared, "kbd-unplug off").is_err());
        drop(shared);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(windows))]
    #[test]
    fn silent_on_battery_returns_to_the_preset_on_ac() {
        use openg15_core::feature_linux::Features;
        let root = std::env::temp_dir().join(format!("openg15-silent-{}", std::process::id()));
        let cpu = root.join("sys/devices/system/cpu/cpu0/cpufreq");
        let ac = root.join("sys/class/power_supply/AC");
        for dir in [&cpu, &ac] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(cpu.join("scaling_max_freq"), "4500000").unwrap();
        std::fs::write(cpu.join("cpuinfo_max_freq"), "5200000").unwrap();
        std::fs::write(ac.join("type"), "Mains").unwrap();
        let plug = |on: bool| std::fs::write(ac.join("online"), u8::from(on).to_string()).unwrap();
        let cap = || std::fs::read_to_string(cpu.join("scaling_max_freq")).unwrap();
        let state = root.join("state/settings");
        let open = || {
            let shared = Shared {
                data: Configuration::default(),
                live: Live::default(),
                changed: false,
                feature_choices: saved_features(&state),
                gmode: false,
                gmode_previous: None,
                gmode_ac: None,
                package_w: None,
                features: Some(Features::new(&root, &state)),
                keyboard_ac: None,
                power_ac: None,
                power_silenced: false,
                state: state.clone(),
                modes: root.join("modes"),
                rules: root.join("rules"),
            };
            shared.reapply_features();
            shared
        };
        let send = |shared: &mut Shared, line: &str| {
            shared.request(Request::Feature(Command::parse(line).unwrap()))
        };
        let preset = |shared: &mut Shared| {
            let info = send(shared, "info").unwrap();
            openg15_core::features::fields(&info)["preset"].to_owned()
        };
        plug(true);
        let mut shared = open();
        send(&mut shared, "power preset=max").unwrap();
        // Off by default: unplugging changes nothing.
        plug(false);
        shared.follow_battery_power().unwrap();
        assert_eq!(cap(), "5200000");
        assert!(send(&mut shared, "info").unwrap().contains("powerunplug=0"));
        plug(true);
        send(&mut shared, "power-unplug on").unwrap();
        assert!(send(&mut shared, "info").unwrap().contains("powerunplug=1"));
        shared.follow_battery_power().unwrap();
        assert_eq!(cap(), "5200000");
        plug(false);
        shared.follow_battery_power().unwrap();
        assert_eq!(
            (cap().as_str(), preset(&mut shared).as_str()),
            ("3000000", "0")
        );
        plug(true);
        shared.follow_battery_power().unwrap();
        assert_eq!(
            (cap().as_str(), preset(&mut shared).as_str()),
            ("5200000", "2")
        );
        // A manual choice immediately after unplugging wins even before the next poll.
        plug(false);
        send(&mut shared, "power preset=balanced").unwrap();
        shared.follow_battery_power().unwrap();
        assert_eq!(cap(), "4500000");
        plug(true);
        shared.follow_battery_power().unwrap();
        send(&mut shared, "power preset=max").unwrap();
        // A restart on battery is silent again and still knows the preset for AC.
        plug(false);
        shared.follow_battery_power().unwrap();
        drop(shared);
        let mut shared = open();
        shared.follow_battery_power().unwrap();
        assert_eq!(cap(), "3000000");
        // A preset chosen on battery applies now and stays after plugging in.
        send(&mut shared, "power preset=balanced").unwrap();
        shared.follow_battery_power().unwrap();
        assert_eq!(
            (cap().as_str(), preset(&mut shared).as_str()),
            ("4500000", "1")
        );
        plug(true);
        shared.follow_battery_power().unwrap();
        assert_eq!(cap(), "4500000");
        // Turning the option off or on while on battery takes effect at once.
        send(&mut shared, "power preset=max").unwrap();
        plug(false);
        shared.follow_battery_power().unwrap();
        assert_eq!(cap(), "3000000");
        // A failed restore must leave the option enabled and allow a retry.
        std::fs::write(cpu.join("scaling_max_freq"), "invalid").unwrap();
        assert!(send(&mut shared, "power-unplug off").is_err());
        assert!(shared.power_unplug());
        std::fs::write(cpu.join("scaling_max_freq"), "3000000").unwrap();
        send(&mut shared, "power-unplug off").unwrap();
        assert_eq!(
            (cap().as_str(), preset(&mut shared).as_str()),
            ("5200000", "2")
        );
        send(&mut shared, "power-unplug on").unwrap();
        assert_eq!(cap(), "3000000");
        // An unreadable adapter is not treated as plugged in.
        std::fs::remove_file(ac.join("online")).unwrap();
        shared.follow_battery_power().unwrap();
        assert_eq!(cap(), "3000000");
        drop(shared);
        // Without a preset ever chosen, AC means the original caps.
        std::fs::remove_file(&state).unwrap();
        plug(true);
        let mut shared = open();
        send(&mut shared, "power-unplug on").unwrap();
        plug(false);
        shared.follow_battery_power().unwrap();
        assert_eq!(cap(), "3000000");
        plug(true);
        shared.follow_battery_power().unwrap();
        assert_eq!(cap(), "4500000");
        drop(shared);
        std::fs::remove_dir_all(root).unwrap();
    }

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
