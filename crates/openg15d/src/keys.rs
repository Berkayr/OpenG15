//! Read-only evdev G key listener and diagnostic probe.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use crate::Shared;
use openg15_core::features::Command;

const KEY_PERFORMANCE: u16 = 701;
const EV_KEY: u16 = 1;
const RESCAN: Duration = Duration::from_secs(10);
const DEBOUNCE: Duration = Duration::from_millis(300);

fn performance_bitmap(bitmap: &str, word_bits: usize) -> bool {
    let code = usize::from(KEY_PERFORMANCE);
    // Sysfs prints machine words from most significant to least significant.
    bitmap
        .split_whitespace()
        .rev()
        .nth(code / word_bits)
        .and_then(|word| u64::from_str_radix(word, 16).ok())
        .is_some_and(|word| word & (1 << (code % word_bits)) != 0)
}

fn allowed(name: &str) -> bool {
    matches!(name, "Dell WMI hotkeys" | "Dell Privacy Driver") || name.starts_with("Alienware")
}

#[derive(Debug, PartialEq, Eq)]
struct Device {
    path: PathBuf,
    performance_only: bool,
}

fn devices(sys: &Path, dev: &Path, service: bool) -> io::Result<Vec<Device>> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(sys)? {
        let entry = entry?;
        let file_name = entry.file_name();
        let Some(number) = file_name
            .to_str()
            .and_then(|name| name.strip_prefix("event"))
        else {
            continue;
        };
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let performance = fs::read_to_string(entry.path().join("device/capabilities/key"))
            .is_ok_and(|s| performance_bitmap(&s, usize::BITS as usize));
        let dedicated = !service
            && fs::read_to_string(entry.path().join("device/name"))
                .is_ok_and(|name| allowed(name.trim()));
        if performance || dedicated {
            paths.push(Device {
                path: dev.join(file_name),
                performance_only: performance,
            });
        }
    }
    paths.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(paths)
}

fn key_name(code: u16) -> &'static str {
    match code {
        113 => "KEY_MUTE",
        114 => "KEY_VOLUMEDOWN",
        115 => "KEY_VOLUMEUP",
        148 => "KEY_PROG1",
        149 => "KEY_PROG2",
        161 => "KEY_EJECTCD",
        202 => "KEY_PROG3",
        203 => "KEY_PROG4",
        224 => "KEY_BRIGHTNESSDOWN",
        225 => "KEY_BRIGHTNESSUP",
        227 => "KEY_SWITCHVIDEOMODE",
        228 => "KEY_KBDILLUMTOGGLE",
        229 => "KEY_KBDILLUMDOWN",
        230 => "KEY_KBDILLUMUP",
        236 => "KEY_BATTERY",
        238 => "KEY_WLAN",
        248 => "KEY_MICMUTE",
        431 => "KEY_DISPLAYTOGGLE",
        594 => "KEY_EPRIVACY_SCREEN_ON",
        595 => "KEY_EPRIVACY_SCREEN_OFF",
        KEY_PERFORMANCE => "KEY_PERFORMANCE",
        _ => "KEY_UNKNOWN",
    }
}

struct Input {
    path: PathBuf,
    file: File,
    performance_only: bool,
}

fn open_device(device: &Device) -> io::Result<Input> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&device.path)?;
    // Recheck the opened descriptor: an event number can be recycled during enumeration.
    let mut bits = [0u8; 96];
    // EVIOCGBIT(EV_KEY, 96) on Linux's generic ioctl ABI (x86-64 and AArch64).
    const KEY_BITS: u32 = 0x8060_4521;
    // SAFETY: bits has the writable size encoded in the request.
    let len = unsafe { libc::ioctl(file.as_raw_fd(), KEY_BITS as _, bits.as_mut_ptr()) };
    let code = usize::from(KEY_PERFORMANCE);
    let performance = len > (code / 8) as i32 && bits[code / 8] & (1 << (code % 8)) != 0;
    if device.performance_only && !performance {
        return Err(io::Error::other("G key device changed during enumeration"));
    }
    if !performance {
        let mut name = [0u8; 256];
        const EVIOCGNAME: u32 = 0x8100_4506;
        // SAFETY: name provides the writable bytes encoded in the request.
        let length = unsafe { libc::ioctl(file.as_raw_fd(), EVIOCGNAME as _, name.as_mut_ptr()) };
        if length <= 0
            || !allowed(
                String::from_utf8_lossy(&name[..(length as usize).min(name.len())])
                    .trim_end_matches('\0'),
            )
        {
            return Err(io::Error::other("hotkey device changed during enumeration"));
        }
    }
    Ok(Input {
        path: device.path.clone(),
        file,
        performance_only: performance,
    })
}

fn poll_events(
    inputs: &mut [Input],
    timeout: Duration,
    mut key: impl FnMut(u16, i32) -> io::Result<()>,
) -> io::Result<()> {
    let mut polls: Vec<_> = inputs
        .iter()
        .map(|input| libc::pollfd {
            fd: input.file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();
    // SAFETY: polls points to initialized descriptors for the duration of poll.
    if unsafe {
        libc::poll(
            polls.as_mut_ptr(),
            polls.len() as libc::nfds_t,
            timeout.as_millis() as i32,
        )
    } < 0
    {
        let err = io::Error::last_os_error();
        return if err.kind() == io::ErrorKind::Interrupted {
            Ok(())
        } else {
            Err(err)
        };
    }
    for (input, poll) in inputs.iter_mut().zip(polls) {
        if poll.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
            return Err(io::Error::other("hotkey device disconnected"));
        }
        if poll.revents & libc::POLLIN == 0 {
            continue;
        }
        let mut bytes = [0u8; std::mem::size_of::<libc::input_event>()];
        match input.file.read(&mut bytes) {
            Ok(n) if n == bytes.len() => {
                // SAFETY: input_event has integer fields and bytes has exactly its size.
                let event = unsafe { bytes.as_ptr().cast::<libc::input_event>().read_unaligned() };
                if event.type_ == EV_KEY
                    && (!input.performance_only || event.code == KEY_PERFORMANCE)
                {
                    key(event.code, event.value)?;
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e),
            _ => return Err(io::Error::other("incomplete hotkey event")),
        }
    }
    Ok(())
}

fn scan(service: bool, mut previous: Vec<Input>) -> io::Result<Vec<Input>> {
    Ok(devices(
        Path::new("/sys/class/input"),
        Path::new("/dev/input"),
        service,
    )?
    .iter()
    .filter_map(|device| {
        // Retain live descriptors so a key press queued during a rescan is not lost.
        let index = previous.iter().position(|input| {
            input.path == device.path
                && input
                    .file
                    .metadata()
                    .ok()
                    .zip(fs::metadata(&device.path).ok())
                    .is_some_and(|(old, new)| old.dev() == new.dev() && old.ino() == new.ino())
        });
        index
            .map(|i| previous.swap_remove(i))
            .or_else(|| open_device(device).ok())
    })
    .collect())
}

#[derive(Default)]
struct Debounce(Option<Instant>);

impl Debounce {
    fn press(&mut self, value: i32, now: Instant) -> bool {
        if value != 1
            || self
                .0
                .is_some_and(|last| now.duration_since(last) < DEBOUNCE)
        {
            return false;
        }
        self.0 = Some(now);
        true
    }
}

pub struct Watch {
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub fn watch(shared: Arc<Mutex<Shared>>) -> Watch {
    let stop = Arc::new(AtomicBool::new(false));
    let signal = stop.clone();
    let worker = std::thread::spawn(move || {
        let mut debounce = Debounce::default();
        let mut inputs = Vec::new();
        while !signal.load(Ordering::SeqCst) {
            inputs = scan(true, inputs).unwrap_or_default();
            let start = Instant::now();
            while start.elapsed() < RESCAN && !signal.load(Ordering::SeqCst) {
                let result = poll_events(&mut inputs, Duration::from_millis(100), |code, value| {
                    if code == KEY_PERFORMANCE && debounce.press(value, Instant::now()) {
                        let mut sh = shared.lock().unwrap_or_else(|e| e.into_inner());
                        let command = Command::GMode(!sh.gmode);
                        if let Err(e) = sh.feature_request(command) {
                            eprintln!("openg15d: G key: {e}");
                        }
                    }
                    Ok(())
                });
                if result.is_err() {
                    inputs.clear();
                    // Avoid a tight reopen loop when a device repeatedly fails.
                    std::thread::sleep(Duration::from_millis(100));
                    break;
                }
            }
        }
    });
    Watch {
        stop,
        worker: Some(worker),
    }
}

pub fn run(args: &[String]) -> io::Result<()> {
    let seconds = match args {
        [] => 20,
        [flag, value] if flag == "--seconds" => value
            .parse::<u32>()
            .map_err(|_| io::Error::other("invalid --seconds"))?,
        _ => return Err(io::Error::other("usage: openg15d keys [--seconds N]")),
    };
    // SAFETY: geteuid has no arguments or side effects.
    if unsafe { libc::geteuid() } != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "keys requires root",
        ));
    }
    let mut inputs = scan(false, Vec::new())?;
    let mut output = io::stdout().lock();
    let start = Instant::now();
    while let Some(remaining) = Duration::from_secs(seconds.into()).checked_sub(start.elapsed()) {
        poll_events(
            &mut inputs,
            remaining.min(Duration::from_secs(1)),
            |code, value| {
                writeln!(
                    output,
                    "code={} name={} value={}",
                    code,
                    key_name(code),
                    value
                )?;
                output.flush()
            },
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bitmap(bits: usize) -> String {
        let code = usize::from(KEY_PERFORMANCE);
        format!("{:x}{}", 1u64 << (code % bits), " 0".repeat(code / bits))
    }

    #[test]
    fn bitmap_and_enumeration() {
        for bits in [32, 64] {
            let map = bitmap(bits);
            assert!(performance_bitmap(&map, bits));
            assert!(performance_bitmap(&format!("0 0 {map}"), bits));
            assert!(!performance_bitmap("ffffffff ffffffff", bits));
            assert!(!performance_bitmap(
                &format!("0{}", " 0".repeat(701 / bits)),
                bits
            ));
        }
        let root = std::env::temp_dir().join(format!("openg15-keys-{}", std::process::id()));
        for (event, name, perf) in [
            ("event0", "AT Translated Set 2 keyboard", true),
            ("event1", "Dell WMI hotkeys", false),
            ("event2", "Virtual keyboard", false),
            ("mouse0", "Dell WMI hotkeys", true),
        ] {
            let path = root.join(event).join("device");
            fs::create_dir_all(path.join("capabilities")).unwrap();
            fs::write(path.join("name"), name).unwrap();
            fs::write(
                path.join("capabilities/key"),
                if perf {
                    bitmap(usize::BITS as usize)
                } else {
                    "0".into()
                },
            )
            .unwrap();
        }
        let dev = Path::new("/dev/input");
        let service = devices(&root, dev, true).unwrap();
        assert_eq!(
            service,
            [Device {
                path: dev.join("event0"),
                performance_only: true
            }]
        );
        assert_eq!(devices(&root, dev, false).unwrap().len(), 2);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn performance_only_and_debounce() {
        use std::os::fd::OwnedFd;
        use std::os::unix::net::UnixStream;
        let (reader, mut writer) = UnixStream::pair().unwrap();
        reader.set_nonblocking(true).unwrap();
        let mut inputs = [Input {
            path: PathBuf::new(),
            file: File::from(OwnedFd::from(reader)),
            performance_only: true,
        }];
        let mut bytes = [0u8; std::mem::size_of::<libc::input_event>()];
        let offset = std::mem::offset_of!(libc::input_event, type_);
        let mut got = Vec::new();
        for (kind, code, value) in [
            (0u16, 0u16, 0i32),
            (EV_KEY, 30, 1),
            (EV_KEY, KEY_PERFORMANCE, 1),
            (EV_KEY, KEY_PERFORMANCE, 2),
            (EV_KEY, KEY_PERFORMANCE, 0),
        ] {
            bytes[offset..offset + 2].copy_from_slice(&kind.to_ne_bytes());
            bytes[offset + 2..offset + 4].copy_from_slice(&code.to_ne_bytes());
            bytes[offset + 4..offset + 8].copy_from_slice(&value.to_ne_bytes());
            writer.write_all(&bytes).unwrap();
            poll_events(&mut inputs, Duration::from_millis(20), |code, value| {
                got.push((code, value));
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(
            got,
            [
                (KEY_PERFORMANCE, 1),
                (KEY_PERFORMANCE, 2),
                (KEY_PERFORMANCE, 0)
            ]
        );
        let mut debounce = Debounce::default();
        let t = Instant::now();
        assert!(!debounce.press(0, t));
        assert!(debounce.press(1, t));
        assert!(!debounce.press(1, t + Duration::from_millis(299)));
        assert!(!debounce.press(2, t + DEBOUNCE));
        assert!(debounce.press(1, t + DEBOUNCE));
    }
}
