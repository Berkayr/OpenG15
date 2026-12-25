//! Linux backend: Dell/Alienware sysfs (hwmon, platform_profile, RAPL).
//!
//! Every path is relative to a root (normally `/`), so tests run against a
//! fake tree. Only kernel interfaces are used; nothing talks to the EC directly.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::profile::ThermalProfile;

pub use crate::backend::{Reading, Snapshot};

pub fn on_ac(root: &Path) -> Option<bool> {
    let entries = fs::read_dir(root.join("sys/class/power_supply")).ok()?;
    let mut offline = false;
    for entry in entries.flatten() {
        let path = entry.path();
        let kind = read_trim(&path.join("type")).unwrap_or_default();
        // UCSI reports system USB-C chargers separately from the barrel-port Mains supply.
        let system_usb =
            kind.starts_with("USB") && read_trim(&path.join("scope")).is_ok_and(|s| s == "System");
        if kind != "Mains" && !system_usb {
            continue;
        }
        match fs::read_to_string(path.join("online"))
            .as_deref()
            .map(str::trim)
        {
            Ok("1") => return Some(true),
            Ok("0") => offline = true,
            _ => {}
        }
    }
    offline.then_some(false)
}

/// Charge of the main battery in percent.
pub fn battery_charge(root: &Path) -> Option<u8> {
    read_trim(&root.join("sys/class/power_supply/BAT0/capacity"))
        .ok()?
        .parse()
        .ok()
}

/// Current clock of the fastest CPU core in MHz (cpufreq, read-only).
pub fn cpu_clock_mhz(root: &Path) -> Option<u32> {
    fs::read_dir(root.join("sys/devices/system/cpu/cpufreq"))
        .ok()?
        .flatten()
        .filter_map(|policy| {
            read_trim(&policy.path().join("scaling_cur_freq"))
                .ok()?
                .parse::<u32>()
                .ok()
        })
        .max()
        .map(|khz| khz / 1000)
}

/// CPU package power from the RAPL energy counter (needs root to read).
#[derive(Debug)]
pub struct Rapl {
    energy: PathBuf,
    max_range: u64,
    last: Option<(u64, f64)>,
}

impl Rapl {
    pub fn detect(root: &Path) -> io::Result<Self> {
        let dir = root.join("sys/class/powercap/intel-rapl:0");
        let max_range = read_trim(&dir.join("max_energy_range_uj"))?
            .parse()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let energy = dir.join("energy_uj");
        read_trim(&energy)?;
        Ok(Self {
            energy,
            max_range,
            last: None,
        })
    }

    /// Average watts since the previous call (`None` on the first call).
    pub fn watts(&mut self, now_s: f64) -> Option<f32> {
        let e: u64 = read_trim(&self.energy).ok()?.parse().ok()?;
        let prev = self.last.replace((e, now_s))?;
        let dt = now_s - prev.1;
        if dt <= 0.0 {
            return None;
        }
        // The counter wraps at max_energy_range_uj.
        let de = if e >= prev.0 {
            e - prev.0
        } else {
            e + self.max_range - prev.0
        };
        Some((de as f64 / 1e6 / dt) as f32)
    }
}

/// `true` when the PCI device is runtime-suspended (e.g. an idle dGPU in
/// D3cold). Querying it then (NVML, nvidia-smi) would wake it up.
pub fn pci_suspended(root: &Path, bdf: &str) -> bool {
    read_trim(&root.join(format!("sys/bus/pci/devices/{bdf}/power/runtime_status")))
        .is_ok_and(|s| s == "suspended")
}

/// The NVIDIA display functions under `root`. Empty if there is none.
pub fn nvidia_gpus(root: &Path) -> Vec<String> {
    let Ok(dir) = std::fs::read_dir(root.join("sys/bus/pci/devices")) else {
        return Vec::new();
    };
    let mut out: Vec<String> = dir
        .flatten()
        .filter(|e| {
            read_trim(&e.path().join("vendor")).is_ok_and(|v| v == "0x10de")
                && read_trim(&e.path().join("class")).is_ok_and(|c| c.starts_with("0x03"))
        })
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    out.sort();
    out
}

/// `Some(true)` when an NVIDIA GPU is awake, `Some(false)` when all are
/// runtime-suspended, `None` when there is no NVIDIA GPU. Reads sysfs only,
/// so it never wakes the GPU.
pub fn nvidia_awake(root: &Path) -> Option<bool> {
    let gpus = nvidia_gpus(root);
    let states = gpus
        .iter()
        .map(|b| {
            read_trim(&root.join(format!("sys/bus/pci/devices/{b}/power/runtime_status"))).ok()
        })
        .collect::<Vec<_>>();
    if states.iter().any(|s| s.as_deref() == Some("active")) {
        Some(true)
    } else if !states.is_empty() && states.iter().all(|s| s.as_deref() == Some("suspended")) {
        Some(false)
    } else {
        None
    }
}

#[derive(Debug)]
pub struct LinuxBackend {
    root: PathBuf,
    hwmon: PathBuf,
    profile_file: PathBuf,
}

fn read_trim(p: &Path) -> io::Result<String> {
    Ok(fs::read_to_string(p)?.trim().to_owned())
}

fn not_found(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, what.to_owned())
}

/// Finds `/sys/class/hwmon/hwmonN` whose `name` equals `name`.
pub fn find_hwmon(root: &Path, name: &str) -> io::Result<PathBuf> {
    let dir = root.join("sys/class/hwmon");
    let mut entries: Vec<_> = fs::read_dir(&dir)?.flatten().map(|e| e.path()).collect();
    entries.sort();
    entries
        .into_iter()
        .find(|h| read_trim(&h.join("name")).is_ok_and(|n| n == name))
        .ok_or_else(|| not_found(&format!("no hwmon device named '{name}'")))
}

/// Finds the `platform_profile` handler called `name` (e.g. `alienware-wmi`).
pub fn find_profile(root: &Path, name: &str) -> io::Result<PathBuf> {
    let dir = root.join("sys/class/platform-profile");
    fs::read_dir(&dir)?
        .flatten()
        .map(|e| e.path())
        .find(|p| read_trim(&p.join("name")).is_ok_and(|n| n == name))
        .map(|p| p.join("profile"))
        .ok_or_else(|| not_found(&format!("no platform profile handler named '{name}'")))
}

/// Reads `<kind>N_input` with its `<kind>N_label`, sorted by index.
fn labelled(hwmon: &Path, kind: &str, scale: f32, skip_gpu: bool) -> Vec<Reading> {
    let mut out: Vec<(u32, Reading)> = Vec::new();
    let Ok(entries) = fs::read_dir(hwmon) else {
        return Vec::new();
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(idx) = name
            .strip_prefix(kind)
            .and_then(|r| r.strip_suffix("_input"))
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let label = read_trim(&hwmon.join(format!("{kind}{idx}_label")))
            .unwrap_or_else(|_| format!("{kind}{idx}"));
        if skip_gpu && label == "GPU" {
            continue;
        }
        let Ok(raw) = read_trim(&e.path()).and_then(|v| {
            v.parse::<f32>()
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
        }) else {
            continue;
        };
        out.push((
            idx,
            Reading {
                label,
                value: raw / scale,
            },
        ));
    }
    out.sort_by_key(|(i, _)| *i);
    out.into_iter().map(|(_, r)| r).collect()
}

impl LinuxBackend {
    /// Detects the Alienware WMI driver under `root`.
    pub fn detect(root: &Path) -> io::Result<Self> {
        Ok(Self {
            root: root.to_owned(),
            hwmon: find_hwmon(root, "alienware_wmi").map_err(|e| {
                io::Error::new(e.kind(), format!("/sys/class/hwmon (alienware_wmi): {e}"))
            })?,
            profile_file: {
                let profile = find_profile(root, "alienware-wmi").and_then(|path| {
                    fs::metadata(&path)?;
                    Ok(path)
                });
                profile.map_err(|e| {
                    io::Error::new(
                        e.kind(),
                        format!("/sys/class/platform-profile (alienware-wmi): {e}"),
                    )
                })?
            },
        })
    }

    fn boost_files(&self) -> Vec<PathBuf> {
        (1..=4)
            .map(|i| self.hwmon.join(format!("fan{i}_boost")))
            .filter(|p| p.exists())
            .collect()
    }

    pub fn snapshot(&self) -> Snapshot {
        let gpu_awake = nvidia_awake(&self.root);
        Snapshot {
            temps: labelled(&self.hwmon, "temp", 1000.0, gpu_awake == Some(false)),
            gpu_awake,
            fans: labelled(&self.hwmon, "fan", 1.0, false),
            profile: read_trim(&self.profile_file)
                .ok()
                .and_then(|p| ThermalProfile::from_sysfs(&p)),
            boost: self
                .boost_files()
                .iter()
                .filter_map(|p| read_trim(p).ok()?.parse().ok())
                .collect(),
        }
    }

    /// Profiles the firmware accepts (`choices` next to `profile`).
    pub fn choices(&self) -> Vec<ThermalProfile> {
        let Some(dir) = self.profile_file.parent() else {
            return Vec::new();
        };
        read_trim(&dir.join("choices"))
            .map(|c| {
                c.split_whitespace()
                    .filter_map(ThermalProfile::from_sysfs)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The alienware-wmi driver maps performance to G-Mode on its G-series quirk models.
    pub fn firmware_gmode(&self) -> bool {
        let dmi = self.root.join("sys/class/dmi/id");
        let vendor = read_trim(&dmi.join("sys_vendor")).unwrap_or_default();
        let model = read_trim(&dmi.join("product_name")).unwrap_or_default();
        let known = match vendor.as_str() {
            "Dell Inc." => ["Dell G15", "Dell G16", "G3", "G5"]
                .iter()
                .any(|name| model.contains(name)),
            "Alienware" => {
                [
                    "Alienware 16 Area-51",
                    "Alienware 16X Aurora",
                    "Alienware 18 Area-51",
                    "Alienware 16 Aurora",
                    "Alienware m16 R1",
                    "Alienware m18",
                    "Alienware x16",
                ]
                .iter()
                .any(|name| model.contains(name))
                    && !model.contains("m16 R1 AMD")
            }
            _ => false,
        };
        known && self.choices().contains(&ThermalProfile::Performance)
    }

    /// Writes the profile only if it differs (each write makes the EC re-plan).
    pub fn set_profile(&self, p: ThermalProfile) -> io::Result<()> {
        if read_trim(&self.profile_file).ok().as_deref() == Some(p.sysfs_name()) {
            return Ok(());
        }
        fs::write(&self.profile_file, p.sysfs_name())
    }

    pub fn set_boost(&self, boost: u8) -> io::Result<()> {
        let files = self.boost_files();
        if files.is_empty() {
            return Err(not_found("fan*_boost"));
        }
        for f in files {
            fs::write(f, boost.min(100).to_string())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_root() -> PathBuf {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("openg15-test-{}-{n}", std::process::id()));
        let w = |p: &str, v: &str| {
            let f = root.join(p);
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(f, v).unwrap();
        };
        w("sys/class/hwmon/hwmon1/name", "nvme\n");
        w("sys/class/hwmon/hwmon1/temp1_input", "40000\n");
        let aw = "sys/class/hwmon/hwmon5";
        w(&format!("{aw}/name"), "alienware_wmi\n");
        w(&format!("{aw}/temp1_input"), "52000\n");
        w(&format!("{aw}/temp1_label"), "CPU\n");
        w(&format!("{aw}/temp2_input"), "30000\n");
        w(&format!("{aw}/temp2_label"), "GPU\n");
        w(&format!("{aw}/fan1_input"), "2140\n");
        w(&format!("{aw}/fan1_label"), "CPU Fan\n");
        w(&format!("{aw}/fan1_boost"), "0\n");
        w(&format!("{aw}/fan2_boost"), "0\n");
        let pp = "sys/class/platform-profile/platform-profile-0";
        w(&format!("{pp}/name"), "alienware-wmi\n");
        w(&format!("{pp}/profile"), "balanced\n");
        w(
            &format!("{pp}/choices"),
            "low-power quiet balanced balanced-performance performance custom\n",
        );
        w(
            "sys/class/platform-profile/platform-profile-1/name",
            "dell-pc\n",
        );
        root
    }

    #[test]
    fn cpu_clock_is_the_fastest_readable_policy() {
        let root = fake_root();
        assert_eq!(cpu_clock_mhz(&root), None);
        for (policy, khz) in [
            ("policy0", "800000\n"),
            ("policy1", "4899999\n"),
            ("policy2", "x\n"),
        ] {
            let dir = root.join("sys/devices/system/cpu/cpufreq").join(policy);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("scaling_cur_freq"), khz).unwrap();
        }
        assert_eq!(cpu_clock_mhz(&root), Some(4899));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reads_and_writes_fake_tree() {
        let root = fake_root();
        let b = LinuxBackend::detect(&root).unwrap();
        let s = b.snapshot();
        assert_eq!(s.temps.len(), 2);
        assert_eq!(
            s.temps[0],
            Reading {
                label: "CPU".into(),
                value: 52.0
            }
        );
        assert_eq!(s.hottest_c(), Some(52.0));
        assert_eq!(s.fans[0].value, 2140.0);
        assert_eq!(s.profile, Some(ThermalProfile::Balanced));
        assert_eq!(s.boost, vec![0, 0]);
        assert_eq!(b.choices().len(), 6);

        b.set_profile(ThermalProfile::Custom).unwrap();
        b.set_boost(150).unwrap();
        let s = b.snapshot();
        assert_eq!(s.profile, Some(ThermalProfile::Custom));
        assert_eq!(s.boost, vec![100, 100]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gmode_requires_a_known_quirk_and_performance_choice() {
        let root = fake_root();
        let b = LinuxBackend::detect(&root).unwrap();
        assert!(!b.firmware_gmode());
        let dmi = root.join("sys/class/dmi/id");
        fs::create_dir_all(&dmi).unwrap();
        fs::write(dmi.join("sys_vendor"), "Dell Inc.").unwrap();
        fs::write(dmi.join("product_name"), "Dell G15 5530").unwrap();
        assert!(b.firmware_gmode());
        fs::write(b.profile_file.with_file_name("choices"), "balanced custom").unwrap();
        assert!(!b.firmware_gmode());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rapl_watts_handle_wraparound() {
        let root = fake_root();
        let dir = root.join("sys/class/powercap/intel-rapl:0");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("max_energy_range_uj"), "1000000000\n").unwrap();
        fs::write(dir.join("energy_uj"), "999000000\n").unwrap();
        let mut r = Rapl::detect(&root).unwrap();
        assert_eq!(r.watts(0.0), None);
        fs::write(dir.join("energy_uj"), "79000000\n").unwrap(); // wrapped: +80 J
        assert_eq!(r.watts(2.0), Some(40.0));
        let pci = root.join("sys/bus/pci/devices/0000:01:00.0/power");
        fs::create_dir_all(&pci).unwrap();
        fs::write(pci.join("runtime_status"), "suspended\n").unwrap();
        assert!(pci_suspended(&root, "0000:01:00.0"));
        assert!(!pci_suspended(&root, "0000:02:00.0"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn missing_driver_is_an_error() {
        let root = fake_root();
        let profile = root.join("sys/class/platform-profile/platform-profile-0/profile");
        fs::remove_file(profile).unwrap();
        let error = LinuxBackend::detect(&root).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(
            error
                .to_string()
                .contains("/sys/class/platform-profile (alienware-wmi)")
        );
        fs::remove_dir_all(root.join("sys/class/hwmon/hwmon5")).unwrap();
        let error = LinuxBackend::detect(&root).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(
            error
                .to_string()
                .contains("/sys/class/hwmon (alienware_wmi)")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn nvidia_awake_reads_runtime_status_only() {
        let root = fake_root();
        assert_eq!(nvidia_awake(&root), None);
        let w = |p: &str, v: &str| {
            let f = root.join(p);
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(f, v).unwrap();
        };
        let gpu = "sys/bus/pci/devices/0000:01:00.0";
        w(&format!("{gpu}/vendor"), "0x10de\n");
        w(&format!("{gpu}/class"), "0x030000\n");
        w(&format!("{gpu}/power/runtime_status"), "suspended\n");
        let audio = "sys/bus/pci/devices/0000:01:00.1";
        w(&format!("{audio}/vendor"), "0x10de\n");
        w(&format!("{audio}/class"), "0x040300\n");
        assert_eq!(nvidia_gpus(&root), vec!["0000:01:00.0".to_string()]);
        assert_eq!(nvidia_awake(&root), Some(false));
        w("sys/class/hwmon/hwmon5/temp1_input", "25000\n");
        let b = LinuxBackend::detect(&root).unwrap();
        let asleep = b.snapshot();
        assert_eq!(asleep.gpu_awake, Some(false));
        assert_eq!(asleep.temps.len(), 1);
        assert_eq!(asleep.hottest_c(), Some(25.0));
        w(&format!("{gpu}/power/runtime_status"), "active\n");
        assert_eq!(nvidia_awake(&root), Some(true));
        let awake = b.snapshot();
        assert_eq!(awake.gpu_awake, Some(true));
        assert_eq!(awake.hottest_c(), Some(30.0));
        assert_eq!(awake.temps.len(), 2);
        fs::remove_dir_all(&root).ok();
    }
}

/// Bound systemd IPC even when a unit or the service manager stops responding.
pub fn systemctl(root: &std::path::Path, seconds: u32) -> std::process::Command {
    let mut command = std::process::Command::new("/usr/bin/timeout");
    command
        .arg("--kill-after=1s")
        .arg(format!("{seconds}s"))
        .arg(root.join("usr/bin/systemctl"));
    command
}

#[cfg(test)]
#[test]
fn systemctl_has_a_bounded_execution_time() {
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    let root =
        std::env::temp_dir().join(format!("openg15-systemctl-timeout-{}", std::process::id()));
    fs::create_dir_all(root.join("usr/bin")).unwrap();
    let executable = root.join("usr/bin/systemctl");
    fs::write(&executable, "#!/bin/sh\nsleep 30\n").unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let start = Instant::now();
    assert!(!systemctl(&root, 1).output().unwrap().status.success());
    assert!(start.elapsed() < Duration::from_secs(4));
    fs::remove_dir_all(root).unwrap();
}
