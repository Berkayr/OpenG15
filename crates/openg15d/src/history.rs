//! A fixed-slot journal. Each slot contains its own sequence and checksum, so
//! recovery needs no separately updated header or full-file rewrite.
mod trend;

use openg15_core::ipc::{HistoryPoint, HistoryRange, HistoryReply, Live, history::BUCKETS};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const CAPACITY: usize = 30 * 1440;
const SIZE: usize = 24;
const UNKNOWN: u8 = 255;
const ASLEEP: u8 = 254;
const MISSING: u16 = u16::MAX;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Record {
    sequence: u32,
    time: u64,
    cpu: u8,
    gpu: u8,
    watts10: u16,
    rpm: u16,
    mode: u8,
    ac: u8,
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(target_os = "linux")]
pub fn thread_cpu_ns() -> u64 {
    let mut value = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: clock_gettime initializes a valid timespec.
    if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut value) } == 0 {
        value.tv_sec as u64 * 1_000_000_000 + value.tv_nsec as u64
    } else {
        0
    }
}

fn checksum(bytes: &[u8]) -> u32 {
    // FNV-1a detects partial writes without an additional dependency.
    bytes.iter().fold(0x811c9dc5, |hash, &byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x01000193)
    })
}

impl Record {
    fn encode(self) -> [u8; SIZE] {
        let mut bytes = [0; SIZE];
        bytes[..4].copy_from_slice(&self.sequence.to_le_bytes());
        bytes[4..12].copy_from_slice(&self.time.to_le_bytes());
        bytes[12] = self.cpu;
        bytes[13] = self.gpu;
        bytes[14..16].copy_from_slice(&self.watts10.to_le_bytes());
        bytes[16..18].copy_from_slice(&self.rpm.to_le_bytes());
        bytes[18] = self.mode;
        bytes[19] = self.ac;
        let hash = checksum(&bytes[..20]);
        bytes[20..].copy_from_slice(&hash.to_le_bytes());
        bytes
    }

    fn decode(bytes: &[u8], slot: usize, capacity: usize) -> Option<Self> {
        let sequence = u32::from_le_bytes(bytes[..4].try_into().ok()?);
        if sequence as usize % capacity != slot
            || checksum(&bytes[..20]) != u32::from_le_bytes(bytes[20..].try_into().ok()?)
        {
            return None;
        }
        Some(Self {
            sequence,
            time: u64::from_le_bytes(bytes[4..12].try_into().ok()?),
            cpu: bytes[12],
            gpu: bytes[13],
            watts10: u16::from_le_bytes(bytes[14..16].try_into().ok()?),
            rpm: u16::from_le_bytes(bytes[16..18].try_into().ok()?),
            mode: bytes[18],
            ac: bytes[19],
        })
    }
}

fn read_records(file: &mut File, capacity: usize) -> io::Result<Vec<Record>> {
    file.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    file.take((capacity * SIZE) as u64)
        .read_to_end(&mut bytes)?;
    let mut records: Vec<_> = bytes
        .as_chunks::<SIZE>()
        .0
        .iter()
        .enumerate()
        .filter_map(|(slot, b)| Record::decode(b, slot, capacity))
        .collect();
    records.sort_unstable_by_key(|r| r.sequence);
    Ok(records)
}

fn chronological(records: Vec<Record>, end: u64) -> Vec<Record> {
    let mut latest = 0u64;
    records
        .into_iter()
        .filter(|r| {
            if r.time > end || r.time.saturating_add(300) < latest {
                return false;
            }
            latest = latest.max(r.time);
            true
        })
        .collect()
}

pub struct Ring {
    file: File,
    sequence: u32,
    capacity: usize,
}

pub fn open_history(path: &Path, write: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(write)
        .create(write)
        .truncate(false);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other("history must be a regular file"));
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err(io::Error::other("history must have one link"));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::{fs::MetadataExt, io::AsRawHandle};
        use windows::Win32::{Foundation::HANDLE, Storage::FileSystem::*};
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: file and output buffer are valid.
        unsafe {
            GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info)?;
        }
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 || info.nNumberOfLinks != 1
        {
            return Err(io::Error::other(
                "history must have one link and no reparse point",
            ));
        }
    }
    Ok(file)
}

impl Ring {
    pub fn open(path: &Path) -> io::Result<Self> {
        Self::open_with_capacity(path, CAPACITY)
    }

    fn open_with_capacity(path: &Path, capacity: usize) -> io::Result<Self> {
        let mut file = open_history(path, true)?;
        if file.metadata()?.len() > (capacity * SIZE) as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "history exceeds ring capacity",
            ));
        }
        let sequence = read_records(&mut file, capacity)?
            .last()
            .map_or(Some(0), |r| r.sequence.checked_add(1))
            .ok_or_else(|| io::Error::other("history sequence exhausted"))?;
        Ok(Self {
            file,
            sequence,
            capacity,
        })
    }

    fn append(&mut self, mut record: Record) -> io::Result<()> {
        let next = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| io::Error::other("history sequence exhausted"))?;
        record.sequence = self.sequence;
        let offset = self.sequence as usize % self.capacity * SIZE;
        self.file.seek(SeekFrom::Start(offset as u64))?;
        self.file.write_all(&record.encode())?;
        self.sequence = next;
        Ok(())
    }

    pub fn sample(
        &mut self,
        live: &Live,
        watts: Option<f32>,
        mode: u8,
        ac: Option<bool>,
    ) -> io::Result<()> {
        let temp = |v: Option<u32>| v.filter(|&t| t <= 125).map_or(UNKNOWN, |t| t as u8);
        self.append(Record {
            sequence: 0,
            time: now(),
            cpu: temp(live.cpu),
            gpu: if live.gpu_asleep {
                ASLEEP
            } else {
                temp(live.gpu)
            },
            watts10: watts
                .filter(|w| w.is_finite() && *w >= 0.0 && *w <= 1000.0)
                .map_or(MISSING, |w| (w * 10.0).round() as u16),
            rpm: live
                .rpm
                .and_then(|r| u16::try_from(r).ok())
                .unwrap_or(MISSING),
            mode,
            ac: ac.map_or(2, u8::from),
        })
    }
}

#[derive(Default, Clone, Copy)]
struct Stats {
    min: u16,
    max: u16,
    sum: u64,
    count: u64,
}
impl Stats {
    fn add(&mut self, value: u16) {
        self.min = if self.count == 0 {
            value
        } else {
            self.min.min(value)
        };
        self.max = self.max.max(value);
        self.sum += u64::from(value);
        self.count += 1;
    }
    fn avg(self) -> Option<u16> {
        (self.count != 0).then(|| ((self.sum + self.count / 2) / self.count) as u16)
    }
    fn combine(self, other: Self) -> Self {
        Self {
            min: if self.count == 0 {
                other.min
            } else if other.count == 0 {
                self.min
            } else {
                self.min.min(other.min)
            },
            max: self.max.max(other.max),
            sum: self.sum + other.sum,
            count: self.count + other.count,
        }
    }
    fn band(self) -> Option<[u16; 3]> {
        Some([self.min, self.avg()?, self.max])
    }
}

#[derive(Default, Clone, Copy)]
struct Bucket {
    cpu: Stats,
    gpu: Stats,
    watts: Stats,
    rpm: Stats,
    asleep: Stats,
}
impl Bucket {
    fn add(&mut self, r: &Record) {
        if r.cpu <= 125 {
            self.cpu.add(r.cpu.into());
        }
        if r.gpu <= 125 {
            self.gpu.add(r.gpu.into());
        }
        self.asleep.add(if r.gpu == ASLEEP { 100 } else { 0 });
        if r.watts10 != MISSING {
            self.watts.add(r.watts10);
        }
        if r.rpm != MISSING {
            self.rpm.add(r.rpm);
        }
    }
}

fn summarize(records: &[Record], end: u64, range: HistoryRange) -> HistoryReply {
    let start = end.saturating_sub(range.seconds());
    let mut buckets = [Bucket::default(); BUCKETS];
    for r in records.iter().filter(|r| r.time >= start && r.time <= end) {
        let index = ((r.time - start) / range.bucket_seconds()).min(BUCKETS as u64 - 1) as usize;
        buckets[index].add(r);
    }
    let points = buckets
        .iter()
        .enumerate()
        .filter(|(_, b)| b.asleep.count > 0)
        .map(|(index, b)| HistoryPoint {
            index: index as u16,
            cpu: b.cpu.band(),
            gpu: b.gpu.band(),
            asleep_percent: b.asleep.avg().unwrap_or_default(),
            watts10: b.watts.avg(),
            rpm: b.rpm.avg(),
        })
        .collect();
    HistoryReply {
        range,
        end,
        cooling: trend::cooling(records, end),
        watts10: buckets
            .iter()
            .map(|b| b.watts)
            .reduce(Stats::combine)
            .and_then(Stats::avg),
        rpm: buckets
            .iter()
            .map(|b| b.rpm)
            .reduce(Stats::combine)
            .and_then(Stats::avg),
        points,
    }
}

pub fn reply(path: &Path, range: HistoryRange) -> io::Result<HistoryReply> {
    let end = now();
    let records = match open_history(path, false) {
        Ok(mut file) => chronological(read_records(&mut file, CAPACITY)?, end),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e),
    };
    Ok(summarize(&records, end, range))
}

#[cfg(test)]
mod tests;
