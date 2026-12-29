//! Minutes each app spent on a GPU that stayed awake, per hour, kept beside the history.
use crate::history::{now, open_history};
use openg15_core::ipc::{GpuApps, decode, encode, gpu::valid_process_name};
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

/// The same 30 days as the minute history.
const KEPT_HOURS: u64 = 30 * 24;
const SHOWN: usize = 5;
static LOG: Mutex<Option<Log>> = Mutex::new(None);

struct Log {
    path: PathBuf,
    /// By hour since the Unix epoch, then app.
    minutes: BTreeMap<(u64, String), u8>,
    changed: bool,
}

impl Log {
    fn open(path: PathBuf) -> io::Result<Self> {
        let mut text = String::new();
        match open_history(&path, false) {
            Ok(mut file) => {
                file.read_to_string(&mut text)?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let minutes = text
            .lines()
            .filter_map(|line| {
                let mut words = line.split(' ');
                let hour = words.next()?.parse().ok()?;
                let minutes = words.next()?.parse().ok().filter(|m| *m <= 60)?;
                let app = decode(words.next()?).ok()?;
                valid_process_name(&app).then_some(((hour, app), minutes))
            })
            .collect();
        Ok(Self {
            path,
            minutes,
            changed: false,
        })
    }

    fn add(&mut self, apps: Vec<String>, time: u64) {
        let hour = time / 3600;
        self.minutes
            .retain(|(old, _), _| old + KEPT_HOURS > hour || old > &hour);
        for app in apps {
            let minutes = self.minutes.entry((hour, app)).or_default();
            *minutes = (*minutes + 1).min(60);
            self.changed = true;
        }
    }

    /// The current hour and the 23 before it.
    fn last_day(&self, time: u64) -> GpuApps {
        let hour = time / 3600;
        let mut sums = BTreeMap::<&str, u16>::new();
        for ((at, app), minutes) in &self.minutes {
            if *at <= hour && at + 24 > hour {
                *sums.entry(app).or_default() += u16::from(*minutes);
            }
        }
        let mut apps: Vec<_> = sums.into_iter().map(|(app, m)| (app.into(), m)).collect();
        apps.sort_by_key(|(_, minutes)| std::cmp::Reverse(*minutes));
        apps.truncate(SHOWN);
        GpuApps(apps)
    }

    fn save(&mut self) -> io::Result<()> {
        if !self.changed {
            return Ok(());
        }
        let text: String = self
            .minutes
            .iter()
            .map(|((hour, app), minutes)| format!("{hour} {minutes} {}\n", encode(app)))
            .collect();
        // Opened like the history, so that only the service can read the app names.
        let mut file = open_history(&self.path, true)?;
        file.set_len(0)?;
        file.write_all(text.as_bytes())?;
        self.changed = false;
        Ok(())
    }
}

fn log() -> MutexGuard<'static, Option<Log>> {
    LOG.lock().unwrap_or_else(|e| e.into_inner())
}

/// Record in a separate thread: a stuck driver must not hold up fan control.
pub fn start(root: &Path, path: PathBuf) -> io::Result<()> {
    *log() = Some(Log::open(path)?);
    let root = root.to_owned();
    std::thread::spawn(move || {
        let mut slept = None;
        let mut minutes = 0u64;
        loop {
            std::thread::sleep(Duration::from_secs(60));
            minutes += 1;
            // The driver is asked without the lock, which `reply` and `save` need.
            if let Some(apps) = crate::gpu::apps_if_kept_awake(&root, &mut slept)
                && let Some(log) = log().as_mut()
            {
                log.add(apps, now());
            }
            // shortcut: a crash loses up to ten minutes; save every minute if that matters.
            if minutes.is_multiple_of(10) {
                save();
            }
        }
    });
    Ok(())
}

pub fn save() {
    if let Some(Err(e)) = log().as_mut().map(Log::save) {
        eprintln!("openg15d: GPU app history: {e}");
    }
}

pub fn reply() -> String {
    log()
        .as_ref()
        .map_or_else(GpuApps::default, |log| log.last_day(now()))
        .reply()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hours_are_summed_kept_for_30_days_and_survive_a_restart() {
        let path = std::env::temp_dir().join(format!("openg15-gpu-apps-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let start = 480_000 * 3600;
        let mut log = Log::open(path.clone()).unwrap();
        for minute in 0..90 {
            log.add(vec!["blender".into()], start + minute * 60);
        }
        let end = start + 90 * 60;
        log.add(vec!["my app: 1".into(), "blender".into()], end);
        let day = |apps: &[(&str, u16)]| {
            GpuApps(apps.iter().map(|(app, m)| ((*app).into(), *m)).collect())
        };
        assert_eq!(log.last_day(end), day(&[("blender", 91), ("my app: 1", 1)]));
        log.save().unwrap();
        // A torn line is skipped.
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str("480001 7");
        std::fs::write(&path, text).unwrap();
        let mut log = Log::open(path.clone()).unwrap();
        assert_eq!(log.last_day(end), day(&[("blender", 91), ("my app: 1", 1)]));
        // The first hour leaves the day before the second one does.
        assert_eq!(
            log.last_day(start + 24 * 3600),
            day(&[("blender", 31), ("my app: 1", 1)])
        );
        assert_eq!(log.last_day(start + 25 * 3600), day(&[]));
        log.add(vec!["obs".into()], start + KEPT_HOURS * 3600);
        assert!(!log.minutes.contains_key(&(480_000, "blender".into())));
        assert!(log.minutes.contains_key(&(480_001, "blender".into())));
        for n in 0..9 {
            log.add(vec![format!("app{n}")], end);
        }
        assert_eq!(log.last_day(end).0.len(), SHOWN);
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::remove_file(&path).unwrap();
            log.save().unwrap();
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::remove_file(path).unwrap();
    }
}
