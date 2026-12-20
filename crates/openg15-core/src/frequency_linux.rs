//! CPU frequency ownership and crash recovery, keyed by shared cpufreq policy.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const CPU: &str = "sys/devices/system/cpu";
const RAPL: &str = "sys/class/powercap/intel-rapl:0/constraint_0_power_limit_uw";

fn number(path: &Path) -> io::Result<u64> {
    positive(fs::read_to_string(path)?.trim())
}

fn wait_for_cap(path: &Path, target: u64) -> io::Result<()> {
    // cpufreq applies QoS changes through a workqueue; an immediate read can show the old cap.
    let deadline = Instant::now() + Duration::from_millis(100);
    loop {
        std::thread::sleep(Duration::from_millis(5));
        if number(path)? == target {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(io::Error::other("CPU frequency cap readback differs"));
        }
    }
}

fn positive(text: &str) -> io::Result<u64> {
    text.parse().ok().filter(|n| *n > 0).ok_or_else(invalid)
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid CPU frequency recovery data",
    )
}

fn boot(root: &Path) -> String {
    fs::read_to_string(root.join("proc/sys/kernel/random/boot_id"))
        .unwrap_or_else(|_| "-".into())
        .trim()
        .into()
}

fn indexed(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|s| !s.is_empty() && s.len() <= 10 && s.bytes().all(|b| b.is_ascii_digit()))
}

fn policy_name(name: &str) -> bool {
    name.strip_prefix("cpufreq/")
        .is_some_and(|n| indexed(n, "policy"))
        || name
            .strip_suffix("/cpufreq")
            .is_some_and(|n| indexed(n, "cpu"))
}

fn policies(root: &Path) -> BTreeSet<String> {
    let base = root.join(CPU);
    let Ok(canonical) = base.canonicalize() else {
        return BTreeSet::new();
    };
    fs::read_dir(base)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            if !indexed(entry.file_name().to_str()?, "cpu") {
                return None;
            }
            if fs::read_to_string(entry.path().join("online")).is_ok_and(|s| s.trim() == "0") {
                return None;
            }
            let path = entry.path().join("cpufreq").canonicalize().ok()?;
            let name = path.strip_prefix(&canonical).ok()?.to_str()?;
            (policy_name(name) && path.join("scaling_max_freq").exists()).then(|| name.to_owned())
        })
        .collect()
}

fn save(path: &Path, text: &str) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".tmp");
    crate::storage::replace(path, Path::new(&tmp), text, true)
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => fs::File::open(
            path.parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new(".")),
        )?
        .sync_all(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

// Only the interrupted transition format owned PL1. A two-field reference was observational.
pub fn recover_rapl(root: &Path, state: &Path) -> io::Result<()> {
    let path = state.with_extension("rapl-firmware");
    match fs::read_to_string(&path) {
        Ok(text) => {
            match text.split_whitespace().collect::<Vec<_>>().as_slice() {
                [pl1, pl2] => {
                    positive(pl1)?;
                    positive(pl2)?;
                }
                [pl1, pl2, previous, target, saved_boot] => {
                    let original = positive(pl1)?.min(positive(pl2)?);
                    let previous = positive(previous)?;
                    let target = positive(target)?;
                    if *saved_boot == boot(root) {
                        let limit = root.join(RAPL);
                        let current = number(&limit)?;
                        if current == previous || current == target {
                            fs::write(limit, original.to_string())?;
                        }
                    }
                }
                _ => return Err(invalid()),
            }
            remove(&path)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    remove(&state.with_file_name("power-managed"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Owned {
    original: u64,
    previous: u64,
    target: u64,
    foreign: bool,
}

pub struct Frequency {
    root: PathBuf,
    path: PathBuf,
    boot: String,
    entries: BTreeMap<String, Owned>,
    preset: u8,
}

impl Frequency {
    pub fn new(root: &Path, state: &Path) -> io::Result<Self> {
        recover_rapl(root, state)?;
        let path = state.with_extension("cpufreq");
        let boot = boot(root);
        let mut entries = BTreeMap::new();
        match fs::read_to_string(&path) {
            Ok(text) => {
                let mut lines = text.lines();
                if lines.next() == Some(boot.as_str()) {
                    for line in lines {
                        let fields: Vec<_> = line.split_whitespace().collect();
                        let [name, original, previous, target, foreign] = fields.as_slice() else {
                            return Err(invalid());
                        };
                        let entry = Owned {
                            original: positive(original)?,
                            previous: positive(previous)?,
                            target: positive(target)?,
                            foreign: match *foreign {
                                "0" => false,
                                "1" => true,
                                _ => return Err(invalid()),
                            },
                        };
                        if !policy_name(name) || entries.insert((*name).into(), entry).is_some() {
                            return Err(invalid());
                        }
                    }
                } else {
                    // Frequency caps are volatile across boots.
                    remove(&path)?;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Ok(Self {
            root: root.into(),
            path,
            boot,
            entries,
            preset: 1,
        })
    }

    pub fn available(&self) -> bool {
        let policies = policies(&self.root);
        !policies.is_empty()
            && policies.iter().all(|name| {
                let path = self.root.join(CPU).join(name);
                number(&path.join("cpuinfo_max_freq")).is_ok()
                    && fs::OpenOptions::new()
                        .write(true)
                        .open(path.join("scaling_max_freq"))
                        .is_ok()
            })
    }

    pub fn conflicts(&self) -> Vec<&str> {
        self.entries
            .iter()
            .filter_map(|(name, entry)| {
                let conflict = entry.foreign
                    || number(&self.root.join(CPU).join(name).join("scaling_max_freq"))
                        .is_ok_and(|current| current != entry.previous && current != entry.target);
                conflict.then_some(name.as_str())
            })
            .collect()
    }

    fn record(&mut self, name: &str, entry: Option<Owned>) -> io::Result<()> {
        let mut next = self.entries.clone();
        match entry {
            Some(e) => {
                next.insert(name.into(), e);
            }
            None => {
                next.remove(name);
            }
        }
        if next == self.entries {
            return Ok(());
        }
        if next.is_empty() {
            remove(&self.path)?;
        } else {
            let mut text = format!("{}\n", self.boot);
            for (name, entry) in &next {
                text.push_str(&format!(
                    "{name} {} {} {} {}\n",
                    entry.original,
                    entry.previous,
                    entry.target,
                    u8::from(entry.foreign)
                ));
            }
            save(&self.path, &text)?;
        }
        self.entries = next;
        Ok(())
    }

    fn reconcile_policy(&mut self, name: &str, preset: u8) -> io::Result<()> {
        let path = self.root.join(CPU).join(name);
        let limit = path.join("scaling_max_freq");
        let current = number(&limit)?;
        let mut entry = match self.entries.get(name).copied() {
            Some(e) => e,
            None if preset == 1 => return Ok(()),
            None => Owned {
                original: current,
                previous: current,
                target: current,
                foreign: false,
            },
        };
        if entry.foreign {
            return Ok(());
        }
        if current != entry.previous && current != entry.target {
            entry.foreign = true;
            return self.record(name, Some(entry));
        }
        let target = match preset {
            0 => number(&path.join("cpuinfo_max_freq"))?.min(3_000_000),
            1 => entry.original,
            2 => number(&path.join("cpuinfo_max_freq"))?,
            _ => return Err(invalid()),
        };
        let pending = (entry.previous != entry.target).then_some(entry.target);
        if current != target || pending.is_some() {
            // Preserve a possibly queued value when rolling back an interrupted transition.
            entry.previous = if current == target {
                pending.unwrap_or(current)
            } else {
                current
            };
            entry.target = target;
            self.record(name, Some(entry))?;
            let observed = number(&limit)?;
            if observed != current && pending != Some(observed) {
                entry.foreign = true;
                return self.record(name, Some(entry));
            }
            fs::write(&limit, target.to_string())?;
            wait_for_cap(&limit, target)?;
        }
        entry.previous = target;
        entry.target = target;
        self.record(name, (preset != 1).then_some(entry))
    }

    fn reconcile(&mut self, preset: u8) -> io::Result<()> {
        if preset == 1 && self.entries.values().all(|e| e.foreign) {
            return Ok(());
        }
        let online = policies(&self.root);
        let mut result = Ok(());
        for name in &online {
            result = result.and(self.reconcile_policy(name, preset));
        }
        if preset == 1 {
            let offline: Vec<_> = self
                .entries
                .iter()
                .filter(|(name, entry)| {
                    !entry.foreign
                        && !online.contains(*name)
                        && self
                            .root
                            .join(CPU)
                            .join(name)
                            .join("scaling_max_freq")
                            .exists()
                })
                .map(|(name, _)| name.clone())
                .collect();
            // Some offline policies keep a usable interface. Others must wait for hotplug;
            // retain their journal entries and report pending recovery at shutdown/uninstall.
            for name in offline {
                let _ = self.reconcile_policy(&name, preset);
            }
        }
        result
    }

    pub fn set(&mut self, preset: u8) -> io::Result<()> {
        if preset > 2 {
            return Err(invalid());
        }
        if let Err(e) = self.reconcile(preset) {
            if let Err(rollback) = self.reconcile(self.preset) {
                return Err(io::Error::other(format!(
                    "{e}; CPU frequency rollback failed: {rollback}"
                )));
            }
            return Err(e);
        }
        self.preset = preset;
        Ok(())
    }

    pub fn follow(&mut self) -> io::Result<()> {
        self.reconcile(self.preset)
    }

    pub fn restore(&mut self) -> io::Result<()> {
        self.preset = 1;
        self.reconcile(1)?;
        if self.entries.values().any(|e| !e.foreign) {
            return Err(io::Error::other(
                "CPU frequency recovery pending for offline policies",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        root: PathBuf,
        state: PathBuf,
    }

    impl Fake {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("openg15-freq-{name}-{}", std::process::id()));
            fs::create_dir_all(&root).unwrap();
            let state = root.join("settings");
            let fake = Self { root, state };
            fake.write("proc/sys/kernel/random/boot_id", "boot1");
            fake
        }
        fn write(&self, path: &str, value: &str) {
            let path = self.root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, value).unwrap();
        }
        fn cpu(&self, cpu: u32, policy: u32, max: u64, initial: u64) {
            use std::os::unix::fs::symlink;
            let name = format!("{CPU}/cpufreq/policy{policy}");
            self.write(&format!("{name}/cpuinfo_max_freq"), &max.to_string());
            self.write(&format!("{name}/scaling_max_freq"), &initial.to_string());
            let path = self.root.join(CPU).join(format!("cpu{cpu}"));
            fs::create_dir_all(&path).unwrap();
            symlink(format!("../cpufreq/policy{policy}"), path.join("cpufreq")).unwrap();
        }
        fn limit(&self, policy: u32) -> PathBuf {
            self.root
                .join(CPU)
                .join(format!("cpufreq/policy{policy}/scaling_max_freq"))
        }
        fn read(&self, policy: u32) -> u64 {
            number(&self.limit(policy)).unwrap()
        }
        fn frequency(&self) -> Frequency {
            Frequency::new(&self.root, &self.state).unwrap()
        }
    }
    impl Drop for Fake {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.root).unwrap();
        }
    }

    #[test]
    fn presets_shared_policies_hotplug_and_foreign_writer() {
        let fake = Fake::new("presets");
        fake.cpu(0, 0, 5_200_000, 4_800_000);
        fake.cpu(1, 0, 5_200_000, 4_800_000);
        fake.cpu(2, 2, 2_500_000, 2_300_000);
        fake.write(&format!("{CPU}/cpu2/online"), "0");
        let mut f = fake.frequency();
        assert!(f.available());
        f.set(0).unwrap();
        assert_eq!(fake.read(0), 3_000_000);
        assert_eq!(fake.read(2), 2_300_000);
        assert_eq!(f.entries.len(), 1);
        fake.write(&format!("{CPU}/cpu2/online"), "1");
        f.follow().unwrap();
        assert_eq!(fake.read(2), 2_500_000);
        f.set(1).unwrap();
        assert_eq!(fake.read(0), 4_800_000);
        assert_eq!(fake.read(2), 2_300_000);
        assert!(!f.path.exists());
        f.set(2).unwrap();
        assert_eq!(fake.read(0), 5_200_000);
        fs::write(fake.limit(0), "4000000").unwrap();
        assert_eq!(f.conflicts(), ["cpufreq/policy0"]);
        f.follow().unwrap();
        assert_eq!(f.conflicts(), ["cpufreq/policy0"]);
        f.set(0).unwrap();
        assert_eq!(fake.read(0), 4_000_000);
        fake.write(&format!("{CPU}/cpu2/online"), "0");
        f.set(1).unwrap();
        assert_eq!(fake.read(2), 2_300_000);
        fake.write(&format!("{CPU}/cpu2/online"), "1");
        f.set(0).unwrap();
        fake.write(&format!("{CPU}/cpu2/online"), "0");
        let policy = fake.limit(2).parent().unwrap().to_owned();
        let unavailable = fake.root.join("offline-policy");
        fs::rename(&policy, &unavailable).unwrap();
        assert!(f.restore().is_err());
        fs::rename(unavailable, policy).unwrap();
        fake.write(&format!("{CPU}/cpu2/online"), "1");
        f.follow().unwrap();
        f.restore().unwrap();
        assert_eq!(fake.read(0), 4_000_000);
        assert_eq!(fake.read(2), 2_300_000);
        assert_eq!(fake.frequency().conflicts(), ["cpufreq/policy0"]);
    }

    #[test]
    fn waits_for_asynchronous_cpufreq_readback() {
        let fake = Fake::new("readback");
        fake.cpu(0, 0, 5_200_000, 4_800_000);
        let path = fake.limit(0);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(20));
                let tmp = path.with_extension("tmp");
                fs::write(&tmp, "3000000").unwrap();
                fs::rename(tmp, &path).unwrap();
            });
            wait_for_cap(&path, 3_000_000).unwrap();
        });
    }

    #[test]
    fn failed_transition_rolls_back_and_journal_failure_prevents_writes() {
        let fake = Fake::new("rollback");
        fake.cpu(0, 0, 5_200_000, 4_800_000);
        fake.cpu(1, 1, 3_900_000, 3_700_000);
        let mut f = fake.frequency();
        fake.write(
            &format!("{CPU}/cpufreq/policy1/cpuinfo_max_freq"),
            "invalid",
        );
        assert!(f.set(0).is_err());
        assert_eq!(fake.read(0), 4_800_000);
        assert_eq!(fake.read(1), 3_700_000);
        assert!(!f.path.exists());
        fake.write(
            &format!("{CPU}/cpufreq/policy1/cpuinfo_max_freq"),
            "3900000",
        );
        fs::create_dir(fake.root.join("settings.cpufreq.tmp")).unwrap();
        assert!(f.set(2).is_err());
        assert_eq!(fake.read(0), 4_800_000);
        assert_eq!(fake.read(1), 3_700_000);
    }

    #[test]
    fn interrupted_write_recovery_and_new_boot() {
        let fake = Fake::new("crash");
        fake.cpu(0, 0, 5_200_000, 4_800_000);
        let mut f = fake.frequency();
        f.set(0).unwrap();
        // Simulate interruption on either side of the next write.
        let name = "cpufreq/policy0";
        let entry = Owned {
            original: 4_800_000,
            previous: 3_000_000,
            target: 5_200_000,
            foreign: false,
        };
        for current in [3_000_000, 5_200_000] {
            f.record(name, Some(entry)).unwrap();
            fs::write(fake.limit(0), current.to_string()).unwrap();
            let mut restarted = fake.frequency();
            restarted.restore().unwrap();
            assert_eq!(fake.read(0), 4_800_000);
            f = fake.frequency();
        }
        f.set(0).unwrap();
        fake.write("proc/sys/kernel/random/boot_id", "boot2");
        fs::write(fake.limit(0), "4200000").unwrap();
        fake.frequency().restore().unwrap();
        assert_eq!(fake.read(0), 4_200_000);
    }

    #[test]
    fn legacy_rapl_recovery_is_same_boot_and_one_time() {
        let fake = Fake::new("rapl");
        let legacy = fake.state.with_extension("rapl-firmware");
        fake.write(RAPL, "55000000");
        fs::write(&legacy, "85000000 191000000\n115000000 55000000 boot1\n").unwrap();
        fake.write("power-managed", "firmware");
        fake.frequency();
        assert_eq!(number(&fake.root.join(RAPL)).unwrap(), 85_000_000);
        assert!(!legacy.exists());
        assert!(!fake.root.join("power-managed").exists());
        fake.write(RAPL, "75000000");
        fake.frequency();
        assert_eq!(number(&fake.root.join(RAPL)).unwrap(), 75_000_000);
        for text in [
            "85000000 191000000\n",
            "85000000 191000000\n55000000 115000000 oldboot\n",
            "85000000 191000000\n55000000 115000000 boot1\n",
        ] {
            fs::write(&legacy, text).unwrap();
            fake.frequency();
            assert_eq!(number(&fake.root.join(RAPL)).unwrap(), 75_000_000);
            assert!(!legacy.exists());
        }
    }
}
