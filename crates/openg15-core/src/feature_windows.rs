//! Dell BIOS feature policy, shared by the WMI backend and hardware-free tests.
use crate::features::{Command, TIMEOUTS};
use std::{
    collections::BTreeMap,
    io,
    time::{Duration, Instant},
};

pub(crate) const MODE: &str = "PrimaryBattChargeCfg";
pub(crate) const START: &str = "CustomChargeStart";
pub(crate) const STOP: &str = "CustomChargeStop";
pub(crate) const AC: &str = "KbdBacklightTimeoutAc";
pub(crate) const BATT: &str = "KbdBacklightTimeoutBatt";
pub(crate) const KBD: &str = "KeyboardIllumination";
const LEVELS: [&str; 3] = ["Disabled", "Dim", "Bright"];
pub(crate) const FN: &str = "FnLock";

#[derive(Clone, Debug)]
pub(crate) enum Attribute {
    Enumeration {
        current: String,
        options: Vec<String>,
    },
    Integer {
        current: u32,
        min: u32,
        max: u32,
        step: u32,
    },
}

impl Attribute {
    fn current(&self) -> String {
        match self {
            Self::Enumeration { current, .. } => current.clone(),
            Self::Integer { current, .. } => current.to_string(),
        }
    }

    fn accepts(&self, value: &str) -> bool {
        match self {
            Self::Enumeration { options, .. } => options.iter().any(|o| o == value),
            Self::Integer { min, max, step, .. } => value.parse::<u32>().is_ok_and(|v| {
                (*min..=*max).contains(&v) && *step > 0 && (v - min).is_multiple_of(*step)
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Security {
    #[default]
    Unknown,
    Clear,
    Locked,
}

pub(crate) fn password_query(name: &str) -> String {
    format!("SELECT IsPasswordSet FROM PasswordObject WHERE NameId = '{name}'")
}

impl Security {
    pub(crate) fn from_flags(admin: Option<bool>, system: Option<bool>) -> Self {
        match (admin, system) {
            (Some(true), _) | (_, Some(true)) => Self::Locked,
            (Some(false), Some(false)) => Self::Clear,
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Default)]
pub struct BiosFeatures {
    pub(crate) security: Security,
    pub(crate) keyboard_pending: bool,
    pub(crate) attributes: BTreeMap<&'static str, Attribute>,
}

pub(crate) trait AttributeStore {
    fn snapshot(&mut self) -> io::Result<BiosFeatures>;
    fn set(&mut self, name: &str, value: &str) -> io::Result<()>;
}

#[derive(Default)]
pub struct BiosCache {
    features: BiosFeatures,
    refreshed: Option<Instant>,
}

impl BiosCache {
    pub fn features(&self) -> &BiosFeatures {
        &self.features
    }

    pub(crate) fn update(&mut self, snapshot: io::Result<BiosFeatures>) -> io::Result<()> {
        match snapshot {
            Ok(features) => {
                self.features = features;
                self.refreshed = Some(Instant::now());
                Ok(())
            }
            Err(e) => {
                // Preserve readback but require a successful refresh before another write.
                self.features.security = Security::Unknown;
                self.refreshed = None;
                Err(e)
            }
        }
    }

    pub(crate) fn refresh(&mut self, store: &mut impl AttributeStore) -> io::Result<()> {
        self.update(store.snapshot())
    }

    pub(crate) fn apply(
        &mut self,
        store: &mut impl AttributeStore,
        command: &Command,
    ) -> io::Result<()> {
        if self
            .refreshed
            .is_none_or(|t| t.elapsed() > Duration::from_secs(60))
        {
            self.refresh(store)?;
        }
        let result = self.features.apply(store, command);
        if let Err(e) = self.refresh(store) {
            eprintln!("openg15d: refresh BIOS attributes: {e}");
        }
        result
    }
}

impl BiosFeatures {
    fn accepts(&self, name: &str, value: &str) -> bool {
        self.attributes
            .get(name)
            .is_some_and(|attr| attr.accepts(value))
    }

    fn current(&self, name: &str) -> Option<String> {
        let attr = self.attributes.get(name)?;
        let current = attr.current();
        attr.accepts(&current).then_some(current)
    }

    fn charge(&self) -> bool {
        self.security == Security::Clear
            && self.current(MODE).is_some()
            && self.accepts(MODE, "Standard")
            && self.accepts(MODE, "Custom")
            && [START, STOP].iter().all(|name| {
                matches!(self.attributes.get(name), Some(Attribute::Integer { .. }))
                    && self.current(name).is_some()
            })
    }

    fn timeout_options(&self, name: &str) -> Vec<&'static str> {
        TIMEOUTS
            .into_iter()
            .filter(|v| self.accepts(name, v))
            .collect()
    }

    fn timeout(&self) -> bool {
        self.security == Security::Clear
            && [AC, BATT].iter().all(|name| {
                self.current(name)
                    .is_some_and(|v| TIMEOUTS.contains(&v.as_str()))
                    && !self.timeout_options(name).is_empty()
            })
    }

    fn fnlock(&self) -> bool {
        self.security == Security::Clear
            && self
                .current(FN)
                .is_some_and(|v| matches!(v.as_str(), "Enabled" | "Disabled"))
            && self.accepts(FN, "Enabled")
            && self.accepts(FN, "Disabled")
    }

    fn keyboard(&self) -> bool {
        self.security == Security::Clear
            && self.keyboard_level().is_some()
            && LEVELS.iter().all(|value| self.accepts(KBD, value))
    }

    fn keyboard_level(&self) -> Option<usize> {
        let current = self.current(KBD)?;
        LEVELS.iter().position(|value| *value == current)
    }

    pub fn caps(&self) -> String {
        format!(
            "charge={} kbd={} timeout={} fnlock={} acopts={} battopts={}{}",
            u8::from(self.charge()),
            u8::from(self.keyboard()),
            u8::from(self.timeout()),
            u8::from(self.fnlock()),
            self.timeout_options(AC).join(","),
            self.timeout_options(BATT).join(","),
            if self.security == Security::Locked {
                " bioswhy=password"
            } else {
                ""
            }
        )
    }

    pub fn info(&self, pending: bool) -> String {
        let number = |name| {
            self.current(name)
                .filter(|v| v.parse::<u32>().is_ok())
                .unwrap_or_else(|| "-".into())
        };
        let timeout = |name| {
            self.current(name)
                .filter(|v| TIMEOUTS.contains(&v.as_str()))
                .unwrap_or_else(|| "-".into())
        };
        format!(
            "start={} stop={} standard={} pl1=- pl2=- level={} timeoutac={} timeoutbatt={} fnlock={} pending={}",
            number(START),
            number(STOP),
            u8::from(self.current(MODE).as_deref() == Some("Standard")),
            self.keyboard_level().map_or("-".into(), |n| n.to_string()),
            timeout(AC),
            timeout(BATT),
            self.current(FN)
                .filter(|v| matches!(v.as_str(), "Enabled" | "Disabled"))
                .unwrap_or_else(|| "-".into()),
            u8::from(pending || self.keyboard_pending),
        )
    }

    pub(crate) fn apply(
        &self,
        store: &mut impl AttributeStore,
        command: &Command,
    ) -> io::Result<()> {
        let invalid = || io::Error::other("unsupported BIOS feature or value");
        if self.security != Security::Clear {
            return Err(io::Error::other("BIOS password state prevents writes"));
        }
        let writes = match command {
            Command::Standard if self.charge() => vec![(MODE, "Standard".into())],
            Command::Charge(start, stop)
                if self.charge()
                    && (50..=95).contains(start)
                    && (55..=100).contains(stop)
                    && *stop >= *start + 5 =>
            {
                let a = (START, start.to_string());
                let b = (STOP, stop.to_string());
                let current_start = self
                    .current(START)
                    .and_then(|v| v.parse::<u32>().ok())
                    .ok_or_else(invalid)?;
                let [first, second] = if u32::from(*stop) < current_start {
                    [a, b]
                } else {
                    [b, a]
                };
                vec![(MODE, "Custom".into()), first, second]
            }
            Command::Timeout(ac, batt)
                if self.timeout()
                    && TIMEOUTS.contains(&ac.as_str())
                    && TIMEOUTS.contains(&batt.as_str()) =>
            {
                vec![(AC, ac.clone()), (BATT, batt.clone())]
            }
            Command::Keyboard(level) if self.keyboard() => {
                vec![(
                    KBD,
                    LEVELS
                        .get(usize::from(*level))
                        .ok_or_else(invalid)?
                        .to_string(),
                )]
            }
            Command::FnLock(on) if self.fnlock() => {
                vec![(FN, if *on { "Enabled" } else { "Disabled" }.into())]
            }
            _ => return Err(invalid()),
        };
        if writes
            .iter()
            .any(|(name, value)| !self.accepts(name, value))
        {
            return Err(invalid());
        }
        let old = writes
            .iter()
            .map(|(name, _)| self.current(name).ok_or_else(invalid))
            .collect::<io::Result<Vec<_>>>()?;
        for (i, (name, value)) in writes.iter().enumerate() {
            if let Err(e) = store.set(name, value) {
                let mut rollback_failed = false;
                for j in (0..i).rev() {
                    if let Err(error) = store.set(writes[j].0, &old[j]) {
                        rollback_failed = true;
                        eprintln!("openg15d: restore {}: {error}", writes[j].0);
                    }
                }
                return if rollback_failed {
                    Err(io::Error::other(format!("{e}; BIOS rollback failed")))
                } else {
                    Err(e)
                };
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeStore {
        template: BiosFeatures,
        attributes: BTreeMap<&'static str, String>,
        writes: Vec<(String, String)>,
        fail_at: Option<usize>,
        snapshots: usize,
        fail_snapshot_at: Option<usize>,
    }

    impl FakeStore {
        fn new(features: &BiosFeatures) -> Self {
            Self {
                template: features.clone(),
                attributes: features
                    .attributes
                    .iter()
                    .map(|(&name, value)| (name, value.current()))
                    .collect(),
                writes: Vec::new(),
                fail_at: None,
                snapshots: 0,
                fail_snapshot_at: None,
            }
        }
    }

    impl AttributeStore for FakeStore {
        fn snapshot(&mut self) -> io::Result<BiosFeatures> {
            self.snapshots += 1;
            if self.fail_snapshot_at == Some(self.snapshots) {
                return Err(io::Error::other("WMI unavailable"));
            }
            let mut features = self.template.clone();
            for (name, attribute) in &mut features.attributes {
                let value = &self.attributes[name];
                match attribute {
                    Attribute::Enumeration { current, .. } => *current = value.clone(),
                    Attribute::Integer { current, .. } => *current = value.parse().unwrap(),
                }
            }
            Ok(features)
        }

        fn set(&mut self, name: &str, value: &str) -> io::Result<()> {
            self.writes.push((name.into(), value.into()));
            if self.fail_at == Some(self.writes.len()) {
                return Err(io::Error::other("Status 1"));
            }
            *self.attributes.get_mut(name).unwrap() = value.into();
            Ok(())
        }
    }

    fn features(start: u32, stop: u32) -> BiosFeatures {
        let enumeration = |current: &str, options: &[&str]| Attribute::Enumeration {
            current: current.into(),
            options: options.iter().map(|v| (*v).into()).collect(),
        };
        BiosFeatures {
            security: Security::Clear,
            keyboard_pending: false,
            attributes: BTreeMap::from([
                (
                    MODE,
                    enumeration(
                        "Custom",
                        &["Adaptive", "Standard", "Express", "PrimAcUse", "Custom"],
                    ),
                ),
                (
                    START,
                    Attribute::Integer {
                        current: start,
                        min: 50,
                        max: 95,
                        step: 1,
                    },
                ),
                (
                    STOP,
                    Attribute::Integer {
                        current: stop,
                        min: 55,
                        max: 100,
                        step: 1,
                    },
                ),
                (AC, enumeration("1m", &TIMEOUTS)),
                (BATT, enumeration("1m", &["5s", "1m", "Never"])),
                (FN, enumeration("Enabled", &["Enabled", "Disabled"])),
                (KBD, enumeration("Bright", &LEVELS)),
            ]),
        }
    }

    #[test]
    fn caps_and_info_match_firmware_values() {
        let features = features(75, 80);
        assert_eq!(
            features.caps(),
            "charge=1 kbd=1 timeout=1 fnlock=1 acopts=5s,10s,15s,30s,1m,5m,15m,Never battopts=5s,1m,Never"
        );
        assert_eq!(
            features.info(false),
            "start=75 stop=80 standard=0 pl1=- pl2=- level=2 timeoutac=1m timeoutbatt=1m fnlock=Enabled pending=0"
        );
        assert!(features.info(true).ends_with("pending=1"));
        let mut features = features;
        features.keyboard_pending = true;
        assert!(features.info(false).ends_with("pending=1"));
    }

    #[test]
    fn keyboard_levels_use_cached_firmware_options_and_readback() {
        let mut features = features(75, 80);
        let mut store = FakeStore::new(&features);
        let mut cache = BiosCache::default();
        cache.refresh(&mut store).unwrap();
        for (level, value) in LEVELS.into_iter().enumerate() {
            cache
                .apply(&mut store, &Command::Keyboard(level as u8))
                .unwrap();
            assert_eq!(store.attributes[KBD], value);
            assert_eq!(cache.features().keyboard_level(), Some(level));
        }
        assert_eq!(store.snapshots, 4);
        store.fail_at = Some(4);
        assert!(cache.apply(&mut store, &Command::Keyboard(0)).is_err());
        assert_eq!(cache.features().keyboard_level(), Some(2));
        features.attributes.remove(KBD);
        assert!(features.caps().contains("kbd=0"));
        assert!(features.apply(&mut store, &Command::Keyboard(1)).is_err());
    }

    #[test]
    fn password_queries_and_states() {
        assert_eq!(
            password_query("Admin"),
            "SELECT IsPasswordSet FROM PasswordObject WHERE NameId = 'Admin'"
        );
        assert_eq!(
            password_query("System"),
            "SELECT IsPasswordSet FROM PasswordObject WHERE NameId = 'System'"
        );
        for admin in [None, Some(false), Some(true)] {
            for system in [None, Some(false), Some(true)] {
                let expected = if [admin, system].contains(&Some(true)) {
                    Security::Locked
                } else if [admin, system] == [Some(false), Some(false)] {
                    Security::Clear
                } else {
                    Security::Unknown
                };
                assert_eq!(Security::from_flags(admin, system), expected);
            }
        }
    }

    #[test]
    fn fresh_cache_reads_and_writes() {
        let mut store = FakeStore::new(&features(75, 80));
        let mut cache = BiosCache::default();
        cache.refresh(&mut store).unwrap();
        for _ in 0..3 {
            assert!(cache.features().caps().contains("charge=1"));
            assert!(cache.features().info(false).contains("start=75 stop=80"));
        }
        assert_eq!(store.snapshots, 1);
        cache.apply(&mut store, &Command::Charge(50, 60)).unwrap();
        assert_eq!(store.snapshots, 2);
        assert!(cache.features().info(false).contains("start=50 stop=60"));
        cache.apply(&mut store, &Command::FnLock(false)).unwrap();
        assert_eq!(store.snapshots, 3);
        assert!(cache.features().info(true).contains("fnlock=Disabled"));
    }

    #[test]
    fn stale_cache_refreshes_before_validating_and_after_writing() {
        let mut store = FakeStore::new(&features(75, 80));
        let mut cache = BiosCache::default();
        cache.refresh(&mut store).unwrap();
        store.attributes.insert(START, "90".into());
        store.attributes.insert(STOP, "95".into());
        cache.refreshed = Some(Instant::now() - Duration::from_secs(61));
        cache.apply(&mut store, &Command::Charge(75, 80)).unwrap();
        assert_eq!(store.snapshots, 3);
        assert_eq!(store.writes[1].0, START);
        assert_eq!(store.writes[2].0, STOP);
        assert!(cache.features().info(false).contains("start=75 stop=80"));
    }

    #[test]
    fn failed_refresh_retains_readback_and_requires_revalidation() {
        let mut store = FakeStore::new(&features(75, 80));
        let mut cache = BiosCache::default();
        store.fail_snapshot_at = Some(1);
        assert!(cache.apply(&mut store, &Command::FnLock(false)).is_err());
        assert!(store.writes.is_empty());
        cache.refresh(&mut store).unwrap();
        let old = cache.features().info(false);
        store.fail_snapshot_at = Some(3);
        cache.apply(&mut store, &Command::FnLock(false)).unwrap();
        assert_eq!(store.attributes[FN], "Disabled");
        assert_eq!(cache.features().info(false), old);
        assert!(cache.features().caps().contains("fnlock=0"));
        assert!(cache.refreshed.is_none());
        store.fail_snapshot_at = Some(4);
        assert!(cache.apply(&mut store, &Command::FnLock(true)).is_err());
        assert_eq!(store.writes.len(), 1);
        cache.apply(&mut store, &Command::FnLock(false)).unwrap();
        assert_eq!(store.snapshots, 6);
        assert!(cache.features().info(false).contains("fnlock=Disabled"));
        assert!(cache.features().caps().contains("fnlock=1"));
    }

    #[test]
    fn cache_refreshes_after_a_failed_transaction() {
        let mut store = FakeStore::new(&features(75, 80));
        let mut cache = BiosCache::default();
        cache.refresh(&mut store).unwrap();
        let old = cache.features().info(false);
        store.fail_at = Some(3);
        assert!(cache.apply(&mut store, &Command::Charge(50, 60)).is_err());
        assert_eq!(store.snapshots, 2);
        assert_eq!(cache.features().info(false), old);
    }

    #[test]
    fn preset_mapping_and_write_order() {
        let features = features(75, 80);
        let mut store = FakeStore::new(&features);
        features.apply(&mut store, &Command::Standard).unwrap();
        assert_eq!(store.writes, [(MODE.into(), "Standard".into())]);
        for (command, order) in [
            (Command::Charge(50, 60), [MODE, START, STOP]),
            (Command::Charge(95, 100), [MODE, STOP, START]),
            (Command::Charge(75, 80), [MODE, STOP, START]),
        ] {
            let mut store = FakeStore::new(&features);
            features.apply(&mut store, &command).unwrap();
            assert_eq!(
                store
                    .writes
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .collect::<Vec<_>>(),
                order
            );
            let Command::Charge(start, stop) = command else {
                unreachable!()
            };
            assert_eq!(store.attributes[MODE], "Custom");
            assert_eq!(store.attributes[START], start.to_string());
            assert_eq!(store.attributes[STOP], stop.to_string());
        }
    }

    #[test]
    fn rolls_back_charge_and_keyboard_failures() {
        let mut features = features(75, 80);
        if let Attribute::Enumeration { current, .. } = features.attributes.get_mut(MODE).unwrap() {
            *current = "Standard".into();
        }
        for command in [
            Command::Charge(50, 60),
            Command::Charge(95, 100),
            Command::Timeout("Never".into(), "5s".into()),
        ] {
            let mut store = FakeStore::new(&features);
            let old = store.attributes.clone();
            let n = if matches!(command, Command::Charge(..)) {
                3
            } else {
                2
            };
            for i in 1..=n {
                store.fail_at = Some(i);
                store.writes.clear();
                assert!(features.apply(&mut store, &command).is_err());
                assert_eq!(store.attributes, old);
                assert_eq!(store.writes.len(), i + i - 1);
                let names: Vec<_> = store.writes.iter().map(|(name, _)| name).collect();
                assert!(names[..i - 1].iter().eq(names[i..].iter().rev()));
            }
        }
        let mut store = FakeStore::new(&features);
        features
            .apply(&mut store, &Command::Timeout("Never".into(), "5s".into()))
            .unwrap();
        features.apply(&mut store, &Command::FnLock(false)).unwrap();
        assert_eq!(store.attributes[AC], "Never");
        assert_eq!(store.attributes[BATT], "5s");
        assert_eq!(store.attributes[FN], "Disabled");
    }

    #[test]
    fn password_missing_attributes_and_invalid_values_prevent_writes() {
        let mut features = features(75, 80);
        for security in [Security::Locked, Security::Unknown] {
            features.security = security;
            let caps = features.caps();
            assert!(caps.starts_with("charge=0 kbd=0 timeout=0 fnlock=0"));
            assert_eq!(
                caps.contains("bioswhy=password"),
                security == Security::Locked
            );
            let mut store = FakeStore::new(&features);
            for command in [
                Command::Standard,
                Command::Charge(50, 60),
                Command::Timeout("5s".into(), "Never".into()),
                Command::FnLock(false),
                Command::Keyboard(1),
            ] {
                assert!(features.apply(&mut store, &command).is_err());
            }
            assert!(store.writes.is_empty());
        }
        features.security = Security::Clear;
        // A firmware can report a narrower range or a larger increment than the protocol.
        features.attributes.insert(
            STOP,
            Attribute::Integer {
                current: 80,
                min: 60,
                max: 90,
                step: 5,
            },
        );
        let mut store = FakeStore::new(&features);
        for command in [
            Command::Charge(49, 80),
            Command::Charge(75, 79),
            Command::Charge(75, 95),
            Command::Charge(75, 81),
            Command::Charge(50, 55),
            Command::Timeout("5s".into(), "10s".into()),
            Command::Keyboard(3),
        ] {
            assert!(features.apply(&mut store, &command).is_err(), "{command}");
        }
        assert!(store.writes.is_empty());
        features.attributes.remove(FN);
        assert!(features.caps().contains("fnlock=0"));
        assert!(features.apply(&mut store, &Command::FnLock(false)).is_err());
        assert!(store.writes.is_empty());
    }
}
