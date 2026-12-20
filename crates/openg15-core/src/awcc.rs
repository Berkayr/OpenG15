//! Dell AWCC WMI argument encoding and result decoding.
use crate::ThermalProfile;

pub const CUSTOM: u8 = 0;
pub const GMODE: u8 = 0xab;
pub const USTT_BALANCED: u8 = 0xa0;
pub const BALANCED: u8 = 0x97;
pub const FAN_IDS: std::ops::RangeInclusive<u8> = 0x31..=0x63;
// Unverified current thermal mode query.
pub const CURRENT_MODE: u32 = 0x0b;

pub fn mode_arg(mode: u8) -> u32 {
    (u32::from(mode) << 8) | 1
}

pub fn boost_arg(fan: u8, boost: u8) -> u32 {
    (u32::from(boost.min(100)) << 16) | (u32::from(fan) << 8) | 2
}

pub fn sensor_count_arg(fan: u8) -> u32 {
    (u32::from(fan) << 8) | 1
}

pub fn sensor_arg(fan: u8, index: u8) -> u32 {
    (u32::from(index) << 16) | (u32::from(fan) << 8) | 2
}

pub fn temperature_arg(sensor: u8) -> u32 {
    (u32::from(sensor) << 8) | 4
}

// Unverified RPM command, from tcc-g15.
pub fn rpm_arg(fan: u8) -> u32 {
    (u32::from(fan) << 8) | 5
}

// AWCC get-boost operation (also used by the Linux alienware-wmi driver).
pub fn read_boost_arg(fan: u8) -> u32 {
    (u32::from(fan) << 8) | 0x0c
}

pub fn result(raw: u32) -> Option<u32> {
    (raw != u32::MAX).then_some(raw)
}

pub fn temperature(raw: u32) -> Option<f32> {
    (1..120).contains(&raw).then_some(raw as f32)
}

pub fn profile(raw: u32) -> Option<ThermalProfile> {
    match raw {
        0 => Some(ThermalProfile::Custom),
        0xa0 | 0x97 => Some(ThermalProfile::Balanced),
        0x96 | 0xa3 => Some(ThermalProfile::Quiet),
        0x98 | 0xa1 => Some(ThermalProfile::BalancedPerformance),
        0x99 | 0xa4 | 0xab => Some(ThermalProfile::Performance),
        0xa2 => Some(ThermalProfile::Cool),
        0xa5 => Some(ThermalProfile::LowPower),
        _ => None,
    }
}

pub fn sensor_label(id: u8) -> String {
    match id {
        0x01 => "CPU".into(),
        0x06 => "GPU".into(),
        _ => format!("Sensor {id:#04x}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_reference_calls() {
        assert_eq!(mode_arg(USTT_BALANCED), 0xa001);
        assert_eq!(mode_arg(BALANCED), 0x9701);
        assert_eq!(mode_arg(CUSTOM), 1);
        assert_eq!(mode_arg(GMODE), 0xab01);
        assert_eq!(boost_arg(0x32, 100), 0x643202);
        assert_eq!(boost_arg(0x32, 255), boost_arg(0x32, 100));
        assert_eq!(sensor_count_arg(0x31), 0x3101);
        assert_eq!(sensor_arg(0x31, 2), 0x023102);
        assert_eq!(temperature_arg(6), 0x604);
        assert_eq!(rpm_arg(0x63), 0x6305);
        assert_eq!(read_boost_arg(0x32), 0x320c);
    }

    #[test]
    fn decodes_values() {
        assert_eq!(result(u32::MAX), None);
        assert_eq!(result(0), Some(0));
        assert_eq!(temperature(95), Some(95.0));
        assert_eq!(temperature(120), None);
        assert_eq!(temperature(0), None);
        assert_eq!(profile(0xa0), Some(ThermalProfile::Balanced));
        assert_eq!(profile(0x97), Some(ThermalProfile::Balanced));
        assert_eq!(profile(0), Some(ThermalProfile::Custom));
        assert_eq!(profile(0x96), Some(ThermalProfile::Quiet));
        assert_eq!(profile(0xa1), Some(ThermalProfile::BalancedPerformance));
        assert_eq!(profile(0xab), Some(ThermalProfile::Performance));
        assert_eq!(profile(0xa2), Some(ThermalProfile::Cool));
        assert_eq!(profile(0xa5), Some(ThermalProfile::LowPower));
        assert_eq!(profile(u32::MAX), None);
    }
}
