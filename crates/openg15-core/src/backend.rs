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
}
