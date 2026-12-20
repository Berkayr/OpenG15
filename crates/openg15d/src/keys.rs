//! Read-only probe for Dell's dedicated hotkey devices.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn allowed(name: &str) -> bool {
    matches!(name, "Dell WMI hotkeys" | "Dell Privacy Driver") || name.starts_with("Alienware")
}

fn devices(sys: &Path, dev: &Path) -> io::Result<Vec<PathBuf>> {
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
        if fs::read_to_string(entry.path().join("device/name"))
            .is_ok_and(|name| allowed(name.trim()))
        {
            paths.push(dev.join(file_name));
        }
    }
    paths.sort();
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
        // The numeric code is always retained for unrecognized device-specific keys.
        _ => "KEY_UNKNOWN",
    }
}

fn open_device(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    // Recheck the opened descriptor in case event numbers changed during enumeration.
    let mut name = [0u8; 256];
    // EVIOCGNAME(256) on Linux's generic ioctl ABI (including x86-64 and AArch64).
    const EVIOCGNAME: u32 = 0x8100_4506;
    // SAFETY: name provides the 256 writable bytes encoded in the ioctl request.
    let length = unsafe { libc::ioctl(file.as_raw_fd(), EVIOCGNAME as _, name.as_mut_ptr()) };
    if length <= 0
        || !allowed(
            String::from_utf8_lossy(&name[..(length as usize).min(name.len())])
                .trim_end_matches('\0'),
        )
    {
        return Err(io::Error::other("hotkey device changed during enumeration"));
    }
    Ok(file)
}

fn probe(files: &mut [File], duration: Duration, mut output: impl Write) -> io::Result<()> {
    let start = Instant::now();
    let mut polls: Vec<_> = files
        .iter()
        .map(|file| libc::pollfd {
            fd: file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();
    let mut bytes = [0u8; std::mem::size_of::<libc::input_event>()];
    while let Some(remaining) = duration.checked_sub(start.elapsed()) {
        let timeout = remaining.as_millis().min(1000) as i32;
        // SAFETY: polls points to initialized descriptors for the duration of poll.
        if unsafe { libc::poll(polls.as_mut_ptr(), polls.len() as libc::nfds_t, timeout) } < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        for (file, poll) in files.iter_mut().zip(&mut polls) {
            if poll.revents & libc::POLLIN != 0 {
                match file.read(&mut bytes) {
                    Ok(n) if n == bytes.len() => {
                        // SAFETY: input_event has integer fields and bytes has exactly its size.
                        let event =
                            unsafe { bytes.as_ptr().cast::<libc::input_event>().read_unaligned() };
                        if event.type_ == 1 {
                            // EV_KEY
                            writeln!(
                                output,
                                "code={} name={} value={}",
                                event.code,
                                key_name(event.code),
                                event.value
                            )?;
                            output.flush()?;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e),
                    _ => return Err(io::Error::other("incomplete hotkey event")),
                }
            }
            if poll.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                poll.fd = -1;
            }
        }
    }
    Ok(())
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
    let mut files = devices(Path::new("/sys/class/input"), Path::new("/dev/input"))?
        .iter()
        .map(|path| open_device(path))
        .collect::<io::Result<Vec<_>>>()?;
    probe(
        &mut files,
        Duration::from_secs(seconds.into()),
        io::stdout().lock(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumeration_uses_names_before_opening_and_events_are_key_only() {
        use std::os::fd::OwnedFd;
        use std::os::unix::net::UnixStream;
        let root = std::env::temp_dir().join(format!("openg15-keys-{}", std::process::id()));
        let sys = root.join("sys");
        let dev = root.join("dev");
        for (event, name) in [
            ("event0", "AT Translated Set 2 keyboard"),
            ("event1", "Dell WMI hotkeys"),
            ("event2", "Dell Privacy Driver"),
            ("event3", "Alienware special"),
            ("event4", "Dell USB Keyboard"),
            ("mouse0", "Dell WMI hotkeys"),
        ] {
            let path = sys.join(event).join("device");
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join("name"), name).unwrap();
        }
        assert_eq!(
            devices(&sys, &dev).unwrap(),
            [dev.join("event1"), dev.join("event2"), dev.join("event3")]
        );
        fs::remove_dir_all(&root).unwrap();
        let (reader, mut writer) = UnixStream::pair().unwrap();
        reader.set_nonblocking(true).unwrap();
        let mut files = [File::from(OwnedFd::from(reader))];
        let mut event = [0u8; std::mem::size_of::<libc::input_event>()];
        let offset = std::mem::offset_of!(libc::input_event, type_);
        event[offset..offset + 2].copy_from_slice(&0u16.to_ne_bytes()); // EV_SYN
        writer.write_all(&event).unwrap();
        event[offset..offset + 2].copy_from_slice(&1u16.to_ne_bytes()); // EV_KEY
        event[offset + 2..offset + 4].copy_from_slice(&431u16.to_ne_bytes());
        event[offset + 4..offset + 8].copy_from_slice(&1i32.to_ne_bytes());
        writer.write_all(&event).unwrap();
        let mut output = Vec::new();
        probe(&mut files, Duration::from_millis(20), &mut output).unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "code=431 name=KEY_DISPLAYTOGGLE value=1\n"
        );
    }

    #[test]
    fn only_dedicated_devices_are_allowed() {
        for name in [
            "Dell WMI hotkeys",
            "Dell Privacy Driver",
            "Alienware hotkeys",
        ] {
            assert!(allowed(name));
        }
        for name in [
            "AT Translated Set 2 keyboard",
            "Dell USB Keyboard",
            "Dell WMI hotkeys keyboard",
            "Virtual keyboard",
        ] {
            assert!(!allowed(name));
        }
        assert_eq!(key_name(431), "KEY_DISPLAYTOGGLE");
        assert_eq!(key_name(240), "KEY_UNKNOWN");
    }
}
