use super::{MISSING, Record};

const DAY: u64 = 86_400;
const BASELINE: u64 = 14 * DAY;
const LOADED_MINUTES: usize = 60;
const IDLE_MINUTES: usize = 15;
const LOAD_W10: u16 = 350;
const IDLE_W10: u16 = 150;
const REFERENCE_W: f64 = 35.0;
const WARNING_C: f64 = 5.0;
const CLASSES: usize = openg15_core::ipc::MAX_MODES as usize + 1;

#[derive(Clone, Copy, Default)]
struct Samples {
    count: usize,
    temperature: f64,
    power: f64,
}

impl Samples {
    fn add(&mut self, r: &Record) {
        self.count += 1;
        self.temperature += f64::from(r.cpu);
        self.power += f64::from(r.watts10) / 10.0;
    }
}

#[derive(Clone, Copy, Default)]
struct Window {
    idle: Samples,
    loaded: Samples,
}

impl Window {
    fn rise_at_reference(self) -> Option<f64> {
        if self.idle.count < IDLE_MINUTES || self.loaded.count < LOADED_MINUTES {
            return None;
        }
        let idle = self.idle.temperature / self.idle.count as f64;
        let idle_w = self.idle.power / self.idle.count as f64;
        let load = self.loaded.temperature / self.loaded.count as f64;
        let load_w = self.loaded.power / self.loaded.count as f64;
        let degrees_per_watt = (load - idle) / (load_w - idle_w);
        Some(degrees_per_watt * (REFERENCE_W - idle_w))
    }
}

fn collect(records: &[Record], start: u64, end: u64) -> [Window; CLASSES] {
    let mut classes = [Window::default(); CLASSES];
    let mut previous: Option<&Record> = None;
    let mut streak = 0;
    for r in records.iter().filter(|r| r.time >= start && r.time < end) {
        if r.ac != 1 || r.cpu > 125 || r.watts10 == MISSING || usize::from(r.mode) >= CLASSES {
            streak = 0;
            previous = None;
            continue;
        }
        let class = &mut classes[usize::from(r.mode)];
        if r.watts10 <= IDLE_W10 {
            class.idle.add(r);
        }
        if r.watts10 >= LOAD_W10 {
            streak = if previous.is_some_and(|p| {
                p.mode == r.mode
                    && p.watts10 >= LOAD_W10
                    && p.sequence.checked_add(1) == Some(r.sequence)
                    && r.time
                        .checked_sub(p.time)
                        .is_some_and(|dt| (45..=75).contains(&dt))
            }) {
                streak + 1
            } else {
                1
            };
            if streak >= 3 {
                class.loaded.add(r);
            }
        } else {
            streak = 0;
        }
        previous = Some(r);
    }
    classes
}

/// Compare the first 14 days of retained history with up to the latest 14
/// non-overlapping days. Compare only the best-sampled matching fan class.
/// Normalize temperature above each window's idle baseline to 35 W.
pub(super) fn cooling(records: &[Record], end: u64) -> Option<u16> {
    let oldest = end.saturating_sub(30 * DAY);
    let first = records
        .iter()
        .filter(|r| r.time >= oldest && r.time <= end)
        .map(|r| r.time)
        .min()?;
    let split = first + BASELINE;
    if end <= split {
        return None;
    }
    let base = collect(records, first, split);
    let recent = collect(
        records,
        split.max(end.saturating_sub(BASELINE)),
        end.saturating_add(1),
    );
    let (_, rise) = base
        .into_iter()
        .zip(recent)
        .filter_map(|(a, b)| {
            let rise = b.rise_at_reference()? - a.rise_at_reference()?;
            Some((a.loaded.count.min(b.loaded.count), rise))
        })
        .max_by_key(|(count, _)| *count)?;
    Some(if rise >= WARNING_C {
        rise.round() as u16
    } else {
        0
    })
}
