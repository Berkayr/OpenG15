//! Thermal profiles as the Linux `platform_profile` interface names them.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThermalProfile {
    LowPower,
    Quiet,
    Cool,
    Balanced,
    BalancedPerformance,
    Performance,
    /// Firmware stays out of the way; fan boost is set by software.
    Custom,
}

impl ThermalProfile {
    pub const ALL: [Self; 7] = [
        Self::LowPower,
        Self::Quiet,
        Self::Cool,
        Self::Balanced,
        Self::BalancedPerformance,
        Self::Performance,
        Self::Custom,
    ];

    /// Name used in `/sys/class/platform-profile/*/profile`.
    pub fn sysfs_name(self) -> &'static str {
        match self {
            Self::LowPower => "low-power",
            Self::Quiet => "quiet",
            Self::Cool => "cool",
            Self::Balanced => "balanced",
            Self::BalancedPerformance => "balanced-performance",
            Self::Performance => "performance",
            Self::Custom => "custom",
        }
    }

    pub fn from_sysfs(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|p| p.sysfs_name() == name.trim())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sysfs_names_round_trip() {
        for p in ThermalProfile::ALL {
            assert_eq!(ThermalProfile::from_sysfs(p.sysfs_name()), Some(p));
        }
        assert_eq!(
            ThermalProfile::from_sysfs("balanced\n"),
            Some(ThermalProfile::Balanced)
        );
        assert_eq!(ThermalProfile::from_sysfs("turbo"), None);
    }
}
