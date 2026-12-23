use std::fmt;

pub const BUCKETS: usize = 240;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HistoryRange {
    #[default]
    Day,
    Week,
    Month,
}

impl HistoryRange {
    pub const ALL: [Self; 3] = [Self::Day, Self::Week, Self::Month];

    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "24h" => Ok(Self::Day),
            "7d" => Ok(Self::Week),
            "30d" => Ok(Self::Month),
            _ => Err("invalid history range".into()),
        }
    }

    pub fn seconds(self) -> u64 {
        match self {
            Self::Day => 86_400,
            Self::Week => 7 * 86_400,
            Self::Month => 30 * 86_400,
        }
    }

    pub fn bucket_seconds(self) -> u64 {
        self.seconds() / BUCKETS as u64
    }
}

impl fmt::Display for HistoryRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Day => "24h",
            Self::Week => "7d",
            Self::Month => "30d",
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HistoryPoint {
    pub index: u16,
    pub cpu: Option<[u16; 3]>,
    pub gpu: Option<[u16; 3]>,
    pub asleep_percent: u16,
    pub watts10: Option<u16>,
    pub rpm: Option<u16>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistoryReply {
    pub range: HistoryRange,
    pub end: u64,
    /// None = insufficient data, zero = normal, positive = estimated rise at 35 W.
    pub cooling: Option<u16>,
    pub watts10: Option<u16>,
    pub rpm: Option<u16>,
    pub points: Vec<HistoryPoint>,
}

#[cfg(target_os = "linux")]
pub fn local_time(seconds: u64) -> Option<String> {
    let seconds = libc::time_t::try_from(seconds).ok()?;
    // SAFETY: localtime_r writes a tm to the supplied storage on success.
    unsafe {
        let mut time = std::mem::MaybeUninit::<libc::tm>::uninit();
        if libc::localtime_r(&seconds, time.as_mut_ptr()).is_null() {
            return None;
        }
        let time = time.assume_init();
        Some(format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            i64::from(time.tm_year) + 1900,
            time.tm_mon + 1,
            time.tm_mday,
            time.tm_hour,
            time.tm_min
        ))
    }
}

#[cfg(windows)]
pub fn local_time(seconds: u64) -> Option<String> {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTimeEx};

    // FILETIME counts 100 ns intervals since 1601-01-01 UTC.
    let ticks = seconds
        .checked_add(11_644_473_600)?
        .checked_mul(10_000_000)?;
    let file_time = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    // SAFETY: all pointers refer to initialized structures; None selects the local time zone.
    unsafe {
        FileTimeToSystemTime(&file_time, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTimeEx(None, &utc, &mut local).ok()?;
    }
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute
    ))
}

fn number(value: Option<u16>) -> String {
    value.map_or_else(|| "-".into(), |v| v.to_string())
}

fn temperature(value: Option<[u16; 3]>) -> String {
    value.map_or_else(|| "-,-,-".into(), |[a, b, c]| format!("{a},{b},{c}"))
}

impl HistoryReply {
    pub fn reply(&self) -> String {
        use std::fmt::Write;
        let mut line = format!(
            "ok history range={} end={} cooling={} power={} rpm={} points=",
            self.range,
            self.end,
            number(self.cooling),
            number(self.watts10),
            number(self.rpm)
        );
        for p in &self.points {
            if !line.ends_with('=') {
                line.push('|');
            }
            write!(
                line,
                "{},{},{},{},{},{}",
                p.index,
                temperature(p.cpu),
                temperature(p.gpu),
                p.asleep_percent,
                number(p.watts10),
                number(p.rpm)
            )
            .expect("writing to a String");
        }
        line
    }

    pub fn parse(line: &str) -> Result<Self, String> {
        if line.len() > super::MAX_REPLY_BYTES {
            return Err("history reply too large".into());
        }
        let mut fields = line
            .trim_end()
            .strip_prefix("ok history ")
            .ok_or("invalid history reply")?
            .split(' ');
        let range = HistoryRange::parse(field(fields.next(), "range=")?)?;
        let end = field(fields.next(), "end=")?
            .parse()
            .map_err(|_| "invalid history time")?;
        let cooling = optional(field(fields.next(), "cooling=")?)?;
        let watts10 = optional(field(fields.next(), "power=")?)?;
        let rpm = optional(field(fields.next(), "rpm=")?)?;
        let encoded = field(fields.next(), "points=")?;
        if fields.next().is_some() {
            return Err("unexpected history field".into());
        }
        let mut points = Vec::<HistoryPoint>::new();
        for row in encoded.split('|').filter(|_| !encoded.is_empty()) {
            let mut values = row.split(',');
            let index = required(&mut values)?;
            let cpu = read_temperature(&mut values)?;
            let gpu = read_temperature(&mut values)?;
            let asleep_percent = required(&mut values)?;
            let watts10 = optional(values.next().ok_or("missing history power")?)?;
            let rpm = optional(values.next().ok_or("missing history rpm")?)?;
            if usize::from(index) >= BUCKETS
                || points.last().is_some_and(|p| p.index >= index)
                || asleep_percent > 100
                || values.next().is_some()
            {
                return Err("invalid history point".into());
            }
            points.push(HistoryPoint {
                index,
                cpu,
                gpu,
                asleep_percent,
                watts10,
                rpm,
            });
        }
        Ok(Self {
            range,
            end,
            cooling,
            watts10,
            rpm,
            points,
        })
    }
}

fn field<'a>(value: Option<&'a str>, prefix: &str) -> Result<&'a str, String> {
    value
        .and_then(|v| v.strip_prefix(prefix))
        .ok_or_else(|| "missing history field".into())
}

fn optional(value: &str) -> Result<Option<u16>, String> {
    if value == "-" {
        Ok(None)
    } else {
        value
            .parse()
            .map(Some)
            .map_err(|_| "invalid history number".into())
    }
}

fn required<'a>(values: &mut impl Iterator<Item = &'a str>) -> Result<u16, String> {
    optional(values.next().ok_or("missing history number")?)?
        .ok_or_else(|| "missing history value".into())
}

fn read_temperature<'a>(
    values: &mut impl Iterator<Item = &'a str>,
) -> Result<Option<[u16; 3]>, String> {
    let a = optional(values.next().ok_or("missing minimum")?)?;
    let b = optional(values.next().ok_or("missing average")?)?;
    let c = optional(values.next().ok_or("missing maximum")?)?;
    match (a, b, c) {
        (None, None, None) => Ok(None),
        (Some(a), Some(b), Some(c)) if a <= b && b <= c && c <= 125 => Ok(Some([a, b, c])),
        _ => Err("invalid temperature band".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::Request;

    #[test]
    fn history_protocol_is_bounded_and_round_trips() {
        for range in HistoryRange::ALL {
            let req = Request::History(range);
            assert_eq!(Request::parse(&req.to_string()), Ok(req));
            let reply = HistoryReply {
                range,
                end: u64::MAX,
                cooling: Some(u16::MAX),
                watts10: Some(u16::MAX),
                rpm: Some(u16::MAX),
                points: (0..BUCKETS as u16)
                    .map(|index| HistoryPoint {
                        index,
                        cpu: Some([125; 3]),
                        gpu: Some([125; 3]),
                        asleep_percent: 100,
                        watts10: Some(u16::MAX),
                        rpm: Some(u16::MAX),
                    })
                    .collect(),
            };
            let line = reply.reply() + "\n";
            assert!(line.len() <= super::super::MAX_REPLY_BYTES);
            assert_eq!(HistoryReply::parse(&line), Ok(reply));
        }
        assert!(Request::parse("history range=1d").is_err());
        assert!(Request::parse("history range=24h extra").is_err());
        assert!(
            HistoryReply::parse(
                "ok history range=24h end=0 cooling=- power=- rpm=- points=240,-,-,-,-,-,-,0,-,-"
            )
            .is_err()
        );
    }
}
