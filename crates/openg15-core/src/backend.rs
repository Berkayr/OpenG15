use std::io;

use crate::ThermalProfile;

/// One labelled reading from a hardware sensor.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub label: String,
    pub value: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    /// °C, from the thermal sensors (CPU, GPU and other sensors).
    pub temps: Vec<Reading>,
    /// NVIDIA runtime power state, when known. Suspended GPUs have no temperature.
    pub gpu_awake: Option<bool>,
    /// rpm, per fan.
    pub fans: Vec<Reading>,
    pub profile: Option<ThermalProfile>,
    /// Current fan boost per fan (0–100), if the driver exposes it.
    pub boost: Vec<u8>,
}

impl Snapshot {
    /// Hottest sensor, the value the fan controller works on.
    pub fn hottest_c(&self) -> Option<f32> {
        self.temps.iter().map(|r| r.value).reduce(f32::max)
    }
}

/// Input when no temperature is known: above the controller's emergency threshold.
const UNREADABLE_C: f32 = 99.0;
/// Consecutive missed CPU readings before the sensor counts as hot.
const CPU_MISSES: u8 = 3;

/// Turns snapshots into the controller's input and notices a CPU sensor that stops answering.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FanInput {
    last_cpu_c: Option<f32>,
    missed: u8,
}

impl FanInput {
    /// The temperature for this tick. Only a CPU sensor that has worked before can be lost:
    /// a sleeping GPU has no reading, and some machines report no CPU sensor at all.
    pub fn read(&mut self, snapshot: &Snapshot, resumed: bool) -> f32 {
        let hottest = snapshot.hottest_c();
        if let Some(cpu) = snapshot.temps.iter().find(|r| r.label == "CPU") {
            self.last_cpu_c = Some(cpu.value);
            self.missed = 0;
        } else if let Some(last) = self.last_cpu_c {
            // Drivers can need a moment after sleep, so misses from before it do not count.
            if resumed && !self.cpu_lost() {
                self.missed = 0;
            }
            self.missed = self.missed.saturating_add(1);
            return if self.cpu_lost() {
                UNREADABLE_C
            } else {
                hottest.map_or(last, |c| c.max(last))
            };
        }
        hottest.unwrap_or(UNREADABLE_C)
    }

    pub fn cpu_lost(&self) -> bool {
        self.missed >= CPU_MISSES
    }
}

/// Hardware operations used by the shared thermal controller.
pub trait Backend {
    fn snapshot(&self) -> Snapshot;
    fn set_profile(&self, profile: ThermalProfile) -> io::Result<()>;
    fn set_boost(&self, boost: u8) -> io::Result<()>;

    fn restore_defaults(&self) -> io::Result<()> {
        // Attempt both operations even if the first fails.
        let profile = self.set_profile(ThermalProfile::Balanced);
        let boost = self.set_boost(0);
        profile.and(boost)
    }
}

#[cfg(not(windows))]
impl Backend for crate::linux::LinuxBackend {
    fn snapshot(&self) -> Snapshot {
        self.snapshot()
    }

    fn set_profile(&self, profile: ThermalProfile) -> io::Result<()> {
        self.set_profile(profile)
    }

    fn set_boost(&self, boost: u8) -> io::Result<()> {
        self.set_boost(boost)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Controller, ControllerConfig};
    use std::cell::Cell;

    struct FailingProfile(Cell<bool>);

    impl Backend for FailingProfile {
        fn snapshot(&self) -> Snapshot {
            Snapshot::default()
        }
        fn set_profile(&self, p: ThermalProfile) -> io::Result<()> {
            assert_eq!(p, ThermalProfile::Balanced);
            Err(io::Error::other("profile failed"))
        }
        fn set_boost(&self, boost: u8) -> io::Result<()> {
            assert_eq!(boost, 0);
            self.0.set(true);
            Ok(())
        }
    }

    #[test]
    fn release_attempts_boost_even_if_profile_fails() {
        let backend = FailingProfile(Cell::new(false));
        assert!(backend.restore_defaults().is_err());
        assert!(backend.0.get());
    }

    fn temps(readings: &[(&str, f32)]) -> Snapshot {
        Snapshot {
            temps: readings
                .iter()
                .map(|&(label, value)| Reading {
                    label: label.into(),
                    value,
                })
                .collect(),
            ..Snapshot::default()
        }
    }

    #[test]
    fn a_lost_cpu_sensor_holds_its_last_value_then_counts_as_hot() {
        let mut input = FanInput::default();
        let gpu_only = temps(&[("GPU", 30.0)]);
        assert_eq!(
            input.read(&temps(&[("CPU", 80.0), ("GPU", 30.0)]), false),
            80.0
        );
        assert_eq!(input.read(&gpu_only, false), 80.0);
        // A hotter sensor still wins while the last CPU value is held.
        assert_eq!(input.read(&temps(&[("GPU", 85.0)]), false), 85.0);
        assert!(!input.cpu_lost());
        for _ in 0..300 {
            assert_eq!(input.read(&gpu_only, false), 99.0);
            assert!(input.cpu_lost());
        }
        assert_eq!(input.read(&temps(&[("CPU", 50.0)]), false), 50.0);
        assert!(!input.cpu_lost());
        assert_eq!(input.read(&gpu_only, false), 50.0);
    }

    #[test]
    fn a_missing_gpu_or_a_cpu_sensor_never_seen_is_not_a_fault() {
        let mut input = FanInput::default();
        assert_eq!(input.read(&Snapshot::default(), false), 99.0);
        for _ in 0..5 {
            assert_eq!(input.read(&temps(&[("GPU", 40.0)]), false), 40.0);
        }
        assert!(!input.cpu_lost());
        input.read(&temps(&[("CPU", 60.0), ("GPU", 70.0)]), false);
        for _ in 0..5 {
            assert_eq!(input.read(&temps(&[("CPU", 45.0)]), false), 45.0);
        }
        assert!(!input.cpu_lost());
    }

    #[test]
    fn resume_restarts_the_count_but_keeps_a_known_fault() {
        let mut input = FanInput::default();
        let none = Snapshot::default();
        input.read(&temps(&[("CPU", 60.0)]), false);
        assert_eq!(input.read(&none, false), 60.0);
        assert_eq!(input.read(&none, false), 60.0);
        assert_eq!(input.read(&none, true), 60.0);
        assert_eq!(input.read(&none, false), 60.0);
        assert_eq!(input.read(&none, false), 99.0);
        assert_eq!(input.read(&none, true), 99.0);
        assert!(input.cpu_lost());
    }

    #[test]
    fn the_fan_runs_full_while_the_cpu_sensor_is_lost_and_slows_down_gradually() {
        let mut input = FanInput::default();
        let mut controller = Controller::new(ControllerConfig::default(), 50.0);
        let mut now = 0.0;
        let mut tick = |snapshot: &Snapshot| {
            now += 2.0;
            controller.step(now, input.read(snapshot, false));
            controller.boost()
        };
        let good = temps(&[("CPU", 50.0), ("GPU", 30.0)]);
        let lost = temps(&[("GPU", 30.0)]);
        assert_eq!(tick(&good), 0);
        assert_eq!(tick(&lost), 0);
        assert_eq!(tick(&lost), 0);
        assert_eq!(tick(&lost), 100);
        assert_eq!(tick(&lost), 100);
        let mut previous = 100;
        // The usual hold applies first, then one step at a time.
        for _ in 0..55 {
            assert_eq!(tick(&good), 100);
        }
        for _ in 0..600 {
            let boost = tick(&good);
            assert!(previous - boost <= 1, "{previous} -> {boost}");
            previous = boost;
        }
        assert_eq!(previous, 0);
    }
}
