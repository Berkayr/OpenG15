//! Smooth fan controller: ported from an earlier standalone fan-curve script.
//!
//! Goals: steady noise is fine, sudden up-and-down is not; when the fan
//! has spun up it should stay there for a while.
//!
//! - Idle: the firmware's own `balanced` profile (fan stays off when cool).
//! - Warm (smoothed temperature ≥ `enter_c` for `enter_s`): switch to the `custom`
//!   profile and drive the fan boost from the curve.
//! - Up is quick but stepped (`up_step` per tick); down waits `hold_s` of lower
//!   target, then falls `down_step` every `down_interval_s`.
//! - Cool again (boost 0 and smoothed ≤ `exit_c` for `exit_s`): back to `balanced`.
//! - Emergency: raw temperature ≥ `emergency_c` gives full boost at once.
//!
//! Two optional behaviours (off by default):
//!
//! - **steady**: a small temperature drop does not lower the fan. Going down
//!   needs the temperature `steady_band_c` below the level that set the
//!   current speed, and the wait before going down is longer (`steady_hold_s`).
//! - **predictive**: judges where the temperature is heading from the CPU
//!   power (and whether the GPU is awake). The power at the moment the fan last
//!   sped up is remembered; while the power stays near it the load is still
//!   there, so a dip in temperature (the fan catching up) is treated as
//!   `predictive_band_c` hotter and does not lower the fan. Once the load drops
//!   the fan goes down, `predictive_slowdown` times slower than usual.
//!
//! The controller does no I/O: the caller passes time and temperature and
//! applies the returned [`Action`].

use crate::curve::FanCurve;
use crate::profile::ThermalProfile;

#[derive(Debug, Clone)]
pub struct ControllerConfig {
    pub curve: FanCurve,
    pub enter_c: f32,
    pub enter_s: f64,
    pub exit_c: f32,
    pub exit_s: f64,
    pub emergency_c: f32,
    pub hold_s: f64,
    pub up_step: u8,
    pub down_step: u8,
    pub down_interval_s: f64,
    pub boost_max: u8,
    /// The fan slows down only once the temperature is this far below the
    /// point that set its speed, so a game's 1-2 °C ripple does not pump it.
    pub deadband_c: f32,
    pub steady: bool,
    pub steady_band_c: f32,
    pub steady_hold_s: f64,
    pub predictive: bool,
    pub predictive_band_c: f32,
    /// Power above this share of the remembered load means the load continues.
    pub predictive_share: f32,
    /// Down-step interval is multiplied by this when predictive is on.
    pub predictive_slowdown: f64,
}

impl ControllerConfig {
    /// Configuration for one of the five user modes (see [`FanCurve::for_mode`]).
    pub fn for_mode(index: usize) -> Self {
        let p = crate::curve::ModePolicy::for_mode(index);
        Self {
            curve: FanCurve::for_mode(index),
            enter_c: p.enter_c,
            ..Self::default()
        }
    }
}

impl Default for ControllerConfig {
    /// Defaults for the reference G15 5530: tuned on 12.12.2026, 2 °C deadband added 20.12.2026.
    fn default() -> Self {
        Self {
            curve: FanCurve::g15_quiet(),
            enter_c: 66.0,
            enter_s: 20.0,
            exit_c: 56.0,
            exit_s: 300.0,
            emergency_c: 95.0,
            hold_s: 120.0,
            up_step: 4,
            down_step: 1,
            down_interval_s: 4.0,
            boost_max: 100,
            deadband_c: 2.0,
            steady: false,
            steady_band_c: 2.0,
            steady_hold_s: 300.0,
            predictive: false,
            predictive_band_c: 10.0,
            predictive_share: 0.75,
            predictive_slowdown: 3.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Firmware `balanced` profile, the embedded controller drives the fans.
    Firmware,
    /// `custom` profile, this controller drives the fan boost.
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    EnteredCustom,
    BackToFirmware,
    Emergency,
}

/// Load hints for the predictive mode. Leave empty when unknown.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Load {
    /// CPU package power in watts (RAPL).
    pub cpu_w: Option<f32>,
    /// The discrete GPU is awake (not runtime-suspended).
    pub gpu_active: bool,
}

/// What the caller should write. `None` means leave as is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Action {
    pub profile: Option<ThermalProfile>,
    pub boost: Option<u8>,
    pub event: Option<Event>,
}

#[derive(Debug, Clone)]
pub struct Controller {
    cfg: ControllerConfig,
    mode: Mode,
    boost: u8,
    smoothed: f32,
    hot_since: Option<f64>,
    cold_since: Option<f64>,
    low_since: Option<f64>,
    last_down: f64,
    power_ema: Option<f32>,
    /// CPU power when the fan last sped up.
    load_ref: Option<f32>,
    curve_changed: bool,
}

impl Controller {
    /// Starts in firmware mode. Apply [`Controller::release`] first so the
    /// hardware matches.
    pub fn new(cfg: ControllerConfig, first_temp_c: f32) -> Self {
        Self {
            cfg,
            mode: Mode::Firmware,
            boost: 0,
            smoothed: first_temp_c,
            hot_since: None,
            cold_since: None,
            low_since: None,
            last_down: f64::NEG_INFINITY,
            power_ema: None,
            load_ref: None,
            curve_changed: false,
        }
    }

    /// The state to restore on start, stop or error: `balanced` and boost 0.
    pub fn release() -> Action {
        Action {
            profile: Some(ThermalProfile::Balanced),
            boost: Some(0),
            event: None,
        }
    }

    /// Switches to a new configuration (user changed mode or options) and keeps
    /// the running state, with a prompt transition when the curve changes.
    pub fn set_config(&mut self, cfg: ControllerConfig) {
        self.curve_changed |= self.cfg.curve != cfg.curve || self.cfg.enter_c != cfg.enter_c;
        self.cfg = cfg;
    }

    pub fn full_speed(&mut self, raw_c: f32) -> Action {
        self.smoothed = raw_c;
        self.mode = Mode::Custom;
        self.boost = self.cfg.boost_max;
        self.curve_changed = true;
        Action {
            profile: Some(ThermalProfile::Custom),
            boost: Some(self.boost),
            event: None,
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn boost(&self) -> u8 {
        self.boost
    }

    pub fn smoothed_c(&self) -> f32 {
        self.smoothed
    }

    /// True when the predictive mode sees the load that raised the fan still running.
    pub fn load_continues(&self) -> bool {
        match (self.power_ema, self.load_ref) {
            (Some(w), Some(r)) => r > 15.0 && w >= r * self.cfg.predictive_share,
            _ => false,
        }
    }

    /// One tick. `now_s` is a monotonic time in seconds, `raw_c` the hottest sensor.
    pub fn step(&mut self, now_s: f64, raw_c: f32) -> Action {
        self.step_with(now_s, raw_c, Load::default())
    }

    /// One tick with load hints (used only when `predictive` is on).
    pub fn step_with(&mut self, now_s: f64, raw_c: f32, load: Load) -> Action {
        // React quickly to heating, slowly to cooling.
        let k = if raw_c > self.smoothed { 0.35 } else { 0.1 };
        self.smoothed += (raw_c - self.smoothed) * k;
        let avg = self.smoothed;
        if let Some(w) = load.cpu_w {
            self.power_ema = Some(self.power_ema.map_or(w, |e| e + (w - e) * 0.3));
        }
        let c = &self.cfg;

        if raw_c >= c.emergency_c {
            let mut act = Action {
                boost: Some(c.boost_max),
                ..Action::default()
            };
            if self.mode != Mode::Custom {
                self.mode = Mode::Custom;
                act.profile = Some(ThermalProfile::Custom);
                act.event = Some(Event::Emergency);
            }
            self.boost = c.boost_max;
            self.low_since = None;
            self.cold_since = None;
            return act;
        }

        if std::mem::take(&mut self.curve_changed) {
            let target = c.curve.boost_at(avg.max(raw_c)).min(c.boost_max);
            self.low_since = None;
            self.hot_since = None;
            self.cold_since = None;
            self.load_ref = None;
            if self.mode == Mode::Custom || avg >= c.enter_c || target > 0 {
                let entering = self.mode != Mode::Custom;
                self.mode = Mode::Custom;
                self.boost = target;
                return Action {
                    profile: entering.then_some(ThermalProfile::Custom),
                    boost: Some(target),
                    event: entering.then_some(Event::EnteredCustom),
                };
            }
        }

        if self.mode == Mode::Firmware {
            if avg >= c.enter_c {
                let since = *self.hot_since.get_or_insert(now_s);
                if now_s - since >= c.enter_s {
                    self.mode = Mode::Custom;
                    self.boost = 0;
                    self.cold_since = None;
                    self.low_since = None;
                    return Action {
                        profile: Some(ThermalProfile::Custom),
                        boost: Some(0),
                        event: Some(Event::EnteredCustom),
                    };
                }
            } else {
                self.hot_since = None;
            }
            return Action::default();
        }

        let mut act = Action::default();
        let target = c.curve.boost_at(avg).min(c.boost_max);
        // The temperature used to decide on going down.
        let mut down_c = avg + c.deadband_c;
        let mut hold_s = c.hold_s;
        let mut interval = c.down_interval_s;
        if c.steady {
            down_c += c.steady_band_c;
            hold_s = hold_s.max(c.steady_hold_s);
        }
        if c.predictive {
            if self.load_continues() {
                down_c += c.predictive_band_c;
            }
            interval *= c.predictive_slowdown;
            if load.gpu_active {
                interval *= 2.0;
            }
        }
        let down_target = c.curve.boost_at(down_c).min(c.boost_max);
        if target > self.boost {
            self.boost = target.min(self.boost.saturating_add(c.up_step));
            act.boost = Some(self.boost);
            self.low_since = None;
            if let Some(w) = self.power_ema {
                self.load_ref = Some(self.load_ref.map_or(w, |r| r.max(w)));
            }
        } else if down_target < self.boost {
            let since = *self.low_since.get_or_insert(now_s);
            if now_s - since >= hold_s && now_s - self.last_down >= interval {
                self.boost = down_target.max(self.boost.saturating_sub(c.down_step));
                act.boost = Some(self.boost);
                self.last_down = now_s;
            }
        } else {
            self.low_since = None;
        }

        if self.boost == 0 {
            self.load_ref = None;
        }
        if self.boost == 0 && avg <= c.exit_c {
            let since = *self.cold_since.get_or_insert(now_s);
            if now_s - since >= c.exit_s {
                self.mode = Mode::Firmware;
                self.hot_since = None;
                act.profile = Some(ThermalProfile::Balanced);
                act.event = Some(Event::BackToFirmware);
            }
        } else {
            self.cold_since = None;
        }
        act
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f64 = 2.0;

    /// Runs `secs` of ticks at a fixed raw temperature, returns the last action
    /// and every event seen.
    fn run(c: &mut Controller, t: &mut f64, secs: f64, temp: f32) -> (Action, Vec<Event>) {
        let mut last = Action::default();
        let mut events = Vec::new();
        let end = *t + secs;
        while *t < end {
            *t += DT;
            last = c.step(*t, temp);
            events.extend(last.event);
        }
        (last, events)
    }

    #[test]
    fn stays_in_firmware_when_cool() {
        let mut c = Controller::new(ControllerConfig::default(), 45.0);
        let mut t = 0.0;
        let (_, ev) = run(&mut c, &mut t, 600.0, 55.0);
        assert!(ev.is_empty());
        assert_eq!(c.mode(), Mode::Firmware);
    }

    #[test]
    fn short_spike_does_not_switch() {
        let mut c = Controller::new(ControllerConfig::default(), 50.0);
        let mut t = 0.0;
        run(&mut c, &mut t, 10.0, 80.0); // under enter_s once smoothed crosses 66
        run(&mut c, &mut t, 120.0, 50.0);
        assert_eq!(c.mode(), Mode::Firmware);
    }

    #[test]
    fn enters_custom_after_sustained_heat_and_ramps_in_steps() {
        let mut c = Controller::new(ControllerConfig::default(), 50.0);
        let mut t = 0.0;
        let (_, ev) = run(&mut c, &mut t, 40.0, 90.0);
        assert_eq!(ev, vec![Event::EnteredCustom]);
        let before = c.boost();
        let a = c.step(t + DT, 90.0);
        let after = a.boost.unwrap();
        assert!(after > before && after - before <= 4, "{before} -> {after}");
        run(&mut c, &mut t, 120.0, 90.0);
        assert_eq!(c.boost(), 45); // curve at 90 °C
    }

    #[test]
    fn holds_before_going_down_then_steps_down_slowly() {
        let mut c = Controller::new(ControllerConfig::default(), 50.0);
        let mut t = 0.0;
        run(&mut c, &mut t, 200.0, 90.0);
        assert_eq!(c.boost(), 45);
        run(&mut c, &mut t, 100.0, 70.0); // target 0 but hold_s = 120
        assert_eq!(c.boost(), 45);
        run(&mut c, &mut t, 60.0, 70.0); // now falls 1 per 4 s
        assert!(c.boost() < 45 && c.boost() > 30, "{}", c.boost());
    }

    #[test]
    fn returns_to_firmware_after_long_cool_period() {
        let mut c = Controller::new(ControllerConfig::default(), 50.0);
        let mut t = 0.0;
        run(&mut c, &mut t, 60.0, 80.0);
        assert_eq!(c.mode(), Mode::Custom);
        let (_, ev) = run(&mut c, &mut t, 1200.0, 45.0);
        assert_eq!(ev, vec![Event::BackToFirmware]);
        assert_eq!(c.mode(), Mode::Firmware);
    }

    /// Temperature swinging between 88 and 84 °C on the default curve.
    fn swing(c: &mut Controller, t: &mut f64) -> (u8, u8) {
        run(c, t, 300.0, 88.0);
        let high = c.boost();
        let mut low = high;
        for _ in 0..3 {
            for _ in 0..100 {
                *t += DT;
                c.step(*t, 84.0);
                low = low.min(c.boost());
            }
            run(c, t, 200.0, 88.0);
        }
        (high, low)
    }

    #[test]
    fn steady_ignores_small_dips() {
        let mut plain = Controller::new(ControllerConfig::default(), 50.0);
        let mut t = 0.0;
        let (high, low) = swing(&mut plain, &mut t);
        assert!(
            low < high,
            "plain controller follows the dip: {high} -> {low}"
        );

        let cfg = ControllerConfig {
            steady: true,
            ..ControllerConfig::default()
        };
        let mut steady = Controller::new(cfg, 50.0);
        let mut t = 0.0;
        let (high, low) = swing(&mut steady, &mut t);
        assert_eq!(low, high, "steady keeps the speed");
    }

    /// Gaming curve, package temperature lagging the fan, plus a game-like
    /// load ripple: after it settles the fan must not keep going up and down.
    #[test]
    fn settles_under_rippling_game_load() {
        for (hot, cool, ripple) in [
            (76.0, 66.0, 1.5),
            (80.0, 70.0, 1.5),
            (82.0, 72.0, 0.0),
            (84.0, 72.0, 1.5),
            (90.0, 74.0, 0.0),
        ] {
            let mut c = Controller::new(ControllerConfig::for_mode(2), 50.0);
            let (mut temp, mut t) = (50.0f32, 0.0f64);
            let (mut last, mut dir, mut reversals) = (0u8, 0i8, 0);
            while t < 3600.0 {
                t += DT;
                let target = hot - (hot - cool) * f32::from(c.boost()) / 100.0;
                temp += (target - temp) * (DT as f32 / 15.0);
                let wave = ripple * ((t as f32 / 7.0).sin() + 0.5 * (t as f32 / 31.0).sin());
                c.step(t, (temp + wave).round());
                let d = (i16::from(c.boost()) - i16::from(last)).signum() as i8;
                if t > 1800.0 && d != 0 && dir != 0 && d != dir {
                    reversals += 1;
                }
                if d != 0 {
                    dir = d;
                }
                last = c.boost();
            }
            assert_eq!(
                reversals, 0,
                "hot {hot} cool {cool} ripple {ripple}: fan pumps"
            );
        }
    }

    fn load(w: f32) -> Load {
        Load {
            cpu_w: Some(w),
            gpu_active: false,
        }
    }

    #[test]
    fn predictive_keeps_speed_while_load_lasts() {
        let cfg = ControllerConfig {
            predictive: true,
            ..ControllerConfig::default()
        };
        let mut c = Controller::new(cfg, 50.0);
        let mut t = 0.0;
        // 125 W at 90 °C: learns about 0.44 °C/W.
        for _ in 0..300 {
            t += DT;
            c.step_with(t, 90.0, load(125.0));
        }
        let high = c.boost();
        assert_eq!(high, 45);
        assert!(c.load_continues());
        // Temperature dips (fan caught up) but the load continues.
        for _ in 0..150 {
            t += DT;
            c.step_with(t, 80.0, load(125.0));
        }
        assert_eq!(c.boost(), high, "load continues, speed kept");
        // Load ends: it may go down, but slowly.
        for _ in 0..150 {
            t += DT;
            c.step_with(t, 70.0, load(8.0));
        }
        assert!(!c.load_continues());
        let b = c.boost();
        assert!(b < high && b > 20, "slow descent: {b}");
    }

    #[test]
    fn predictive_without_load_data_acts_like_plain_but_slower() {
        let cfg = ControllerConfig {
            predictive: true,
            ..ControllerConfig::default()
        };
        let mut c = Controller::new(cfg, 50.0);
        let mut t = 0.0;
        run(&mut c, &mut t, 200.0, 90.0);
        run(&mut c, &mut t, 180.0, 70.0); // 60 s past hold: 60/12 = 5 steps
        assert!((39..=41).contains(&c.boost()), "{}", c.boost());
    }

    #[test]
    fn mode_switch_follows_new_curve_within_ten_seconds() {
        let mut c = Controller::new(ControllerConfig::for_mode(2), 50.0);
        let mut t = 0.0;
        run(&mut c, &mut t, 300.0, 80.0);
        let high = c.boost();
        assert!(high > 20, "{high}");
        c.set_config(ControllerConfig::for_mode(0));
        assert_eq!(c.mode(), Mode::Custom);
        run(&mut c, &mut t, 10.0, 80.0);
        assert_eq!(c.boost(), FanCurve::for_mode(0).boost_at(80.0));
        c.set_config(ControllerConfig::for_mode(2));
        run(&mut c, &mut t, 10.0, 80.0);
        assert_eq!(c.boost(), FanCurve::for_mode(2).boost_at(80.0));
        run(&mut c, &mut t, 10.0, 70.0);
        assert_eq!(c.boost(), high, "temperature descent still holds");
    }

    #[test]
    fn gmode_returns_to_curve_immediately() {
        let cfg = ControllerConfig::for_mode(1);
        let mut controller = Controller::new(cfg, 80.0);
        let action = controller.full_speed(70.0);
        assert_eq!(action.profile, Some(ThermalProfile::Custom));
        assert_eq!(action.boost, Some(100));
        assert_eq!(
            controller.step(2.0, 70.0).boost,
            Some(FanCurve::for_mode(1).boost_at(70.0))
        );
        assert_eq!(controller.step(4.0, 95.0).boost, Some(100));
    }

    #[test]
    fn emergency_is_immediate() {
        let mut c = Controller::new(ControllerConfig::default(), 50.0);
        let a = c.step(2.0, 97.0);
        assert_eq!(a.boost, Some(100));
        assert_eq!(a.profile, Some(ThermalProfile::Custom));
        assert_eq!(a.event, Some(Event::Emergency));
    }
}
