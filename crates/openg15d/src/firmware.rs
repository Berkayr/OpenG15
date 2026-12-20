use std::io;
use std::time::Duration;

use openg15_core::backend::{Backend, Snapshot};
use openg15_core::{Action, ThermalProfile};

pub struct Firmware {
    profile: ThermalProfile,
    boost: u8,
    retry: bool,
    gmode: bool,
    last_log: Option<Duration>,
}

impl Firmware {
    pub fn new(retry: bool) -> Self {
        Self {
            profile: ThermalProfile::Balanced,
            boost: 0,
            retry,
            gmode: false,
            last_log: None,
        }
    }

    pub fn gmode(
        &mut self,
        backend: &impl Backend,
        snapshot: &Snapshot,
        resumed: bool,
    ) -> io::Result<()> {
        if !self.gmode
            || resumed
            || snapshot
                .profile
                .is_some_and(|p| p != ThermalProfile::Performance)
        {
            backend.set_profile(ThermalProfile::Performance)?;
        }
        self.gmode = true;
        Ok(())
    }

    pub fn tick(
        &mut self,
        backend: &impl Backend,
        snapshot: &Snapshot,
        mut action: Action,
        resumed: bool,
        now: Duration,
    ) -> io::Result<()> {
        let changed = snapshot.profile.is_some_and(|p| p != self.profile)
            || snapshot.boost.iter().any(|&b| b != self.boost);
        self.profile = action.profile.unwrap_or(self.profile);
        self.boost = action.boost.unwrap_or(self.boost);
        let leaving_gmode = std::mem::take(&mut self.gmode);
        if changed || resumed || self.retry || leaving_gmode {
            // Merge with this tick's decision so a correction cannot undo a new mode or boost.
            action.profile = Some(self.profile);
            action.boost = Some(self.boost);
        }
        self.retry = !super::apply(backend, action, false)?;
        if changed
            && !self.retry
            && self
                .last_log
                .is_none_or(|last| now - last >= Duration::from_secs(60))
        {
            eprintln!("openg15d: firmware changed profile/boost, re-applied");
            self.last_log = Some(now);
        }
        Ok(())
    }
}

pub struct Resume {
    offset: Option<Duration>,
}

impl Resume {
    pub fn new() -> Self {
        Self {
            offset: sleep_offset(),
        }
    }

    pub fn tick(&mut self) -> bool {
        self.update(sleep_offset())
    }

    fn update(&mut self, offset: Option<Duration>) -> bool {
        let Some(offset) = offset else {
            return false;
        };
        self.offset
            .replace(offset)
            .is_some_and(|previous| offset.saturating_sub(previous) > Duration::from_secs(5))
    }
}

#[cfg(not(windows))]
fn sleep_offset() -> Option<Duration> {
    let read = |clock| {
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: clock_gettime writes to the initialized timespec.
        if unsafe { libc::clock_gettime(clock, &mut time) } != 0 {
            return None;
        }
        Some(Duration::new(
            time.tv_sec.try_into().ok()?,
            time.tv_nsec.try_into().ok()?,
        ))
    };
    let monotonic = read(libc::CLOCK_MONOTONIC)?;
    let boottime = read(libc::CLOCK_BOOTTIME)?;
    Some(boottime.saturating_sub(monotonic))
}

#[cfg(windows)]
fn sleep_offset() -> Option<Duration> {
    use windows::Win32::System::SystemInformation::GetTickCount64;
    use windows::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTime;
    let mut unbiased = 0;
    // SAFETY: the clock query writes a u64 count in 100 ns units.
    if !unsafe { QueryUnbiasedInterruptTime(&mut unbiased) }.as_bool() {
        return None;
    }
    // SAFETY: GetTickCount64 has no arguments.
    let ticks = unsafe { GetTickCount64() };
    Some(Duration::from_millis(ticks).saturating_sub(Duration::from_micros(unbiased / 10)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    struct FakeBackend {
        profile: Cell<ThermalProfile>,
        boost: RefCell<Vec<u8>>,
        writes: Cell<usize>,
    }

    impl Backend for FakeBackend {
        fn snapshot(&self) -> Snapshot {
            Snapshot {
                profile: Some(self.profile.get()),
                boost: self.boost.borrow().clone(),
                ..Snapshot::default()
            }
        }

        fn set_profile(&self, profile: ThermalProfile) -> io::Result<()> {
            self.writes.set(self.writes.get() + 1);
            self.profile.set(profile);
            Ok(())
        }

        fn set_boost(&self, boost: u8) -> io::Result<()> {
            self.writes.set(self.writes.get() + 1);
            self.boost.borrow_mut().fill(boost);
            Ok(())
        }
    }

    #[test]
    fn repairs_drift_and_merges_current_decision() {
        let b = FakeBackend {
            profile: Cell::new(ThermalProfile::Balanced),
            boost: RefCell::new(vec![0, 0]),
            writes: Cell::new(0),
        };
        let mut firmware = Firmware::new(false);
        let mut tick = |action, resumed, now| {
            firmware
                .tick(&b, &b.snapshot(), action, resumed, Duration::from_secs(now))
                .unwrap();
        };
        tick(
            Action {
                profile: Some(ThermalProfile::Custom),
                boost: Some(40),
                ..Action::default()
            },
            false,
            2,
        );
        assert_eq!(b.writes.get(), 2);
        tick(Action::default(), false, 4);
        assert_eq!(b.writes.get(), 2);

        b.profile.set(ThermalProfile::Balanced);
        b.boost.borrow_mut().fill(0);
        tick(Action::default(), false, 6);
        assert_eq!(b.profile.get(), ThermalProfile::Custom);
        assert_eq!(*b.boost.borrow(), [40, 40]);
        assert_eq!(b.writes.get(), 4);
        tick(Action::default(), false, 8);
        assert_eq!(b.writes.get(), 4);

        b.boost.borrow_mut()[1] = 0;
        tick(
            Action {
                boost: Some(50),
                ..Action::default()
            },
            false,
            10,
        );
        assert_eq!(*b.boost.borrow(), [50, 50]);
        assert_eq!(b.writes.get(), 6);
        tick(Action::default(), true, 12);
        assert_eq!(b.writes.get(), 8);
        assert_eq!(firmware.last_log, Some(Duration::from_secs(6)));

        b.profile.set(ThermalProfile::Quiet);
        firmware
            .tick(
                &b,
                &b.snapshot(),
                Action::default(),
                false,
                Duration::from_secs(66),
            )
            .unwrap();
        assert_eq!(b.profile.get(), ThermalProfile::Custom);
        assert_eq!(firmware.last_log, Some(Duration::from_secs(66)));
    }

    #[test]
    fn firmware_gmode_never_writes_boost_and_restores_curve() {
        let b = FakeBackend {
            profile: Cell::new(ThermalProfile::Balanced),
            boost: RefCell::new(vec![0, 0]),
            writes: Cell::new(0),
        };
        let mut firmware = Firmware::new(false);
        let action = Action {
            profile: Some(ThermalProfile::Custom),
            boost: Some(40),
            ..Action::default()
        };
        firmware
            .tick(&b, &b.snapshot(), action, false, Duration::from_secs(2))
            .unwrap();
        firmware.gmode(&b, &b.snapshot(), false).unwrap();
        assert_eq!(b.profile.get(), ThermalProfile::Performance);
        assert_eq!(b.writes.get(), 3);
        b.boost.borrow_mut().fill(100);
        firmware.gmode(&b, &b.snapshot(), false).unwrap();
        assert_eq!(b.writes.get(), 3);
        firmware
            .tick(
                &b,
                &b.snapshot(),
                Action::default(),
                false,
                Duration::from_secs(6),
            )
            .unwrap();
        assert_eq!(b.profile.get(), ThermalProfile::Custom);
        assert_eq!(*b.boost.borrow(), [40, 40]);
        assert_eq!(b.writes.get(), 5);
    }

    #[test]
    fn resume_requires_more_than_five_seconds_of_added_sleep() {
        let mut detector = Resume { offset: None };
        let seconds = |value| Some(Duration::from_secs(value));
        assert!(!detector.update(seconds(10)));
        assert!(!detector.update(seconds(15)));
        assert!(!detector.update(None));
        assert!(detector.update(seconds(21)));
        assert!(!detector.update(seconds(21)));
        assert!(!detector.update(seconds(20)));
    }
}
