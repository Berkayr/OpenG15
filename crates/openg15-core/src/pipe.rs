//! Local Windows named-pipe transport with bounded asynchronous I/O.
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Security::{Authorization::*, *};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::{IO::*, Pipes::*, Threading::*};
use windows::core::{PCWSTR, w};

use crate::ipc::{MAX_LINE_BYTES as LIMIT, MAX_REPLY_BYTES, Request};

pub const TIMEOUT: Duration = Duration::from_secs(2);
// FILE_APPEND_DATA shares its bit with FILE_CREATE_PIPE_INSTANCE.
const CLIENT_ACCESS: u32 = 0x0012_019b;
const INSTANCES: u32 = 4;

// BIOS transactions may include several synchronous WMI operations and rollback.
fn reply_deadline(line: &str, deadline: Instant) -> Instant {
    if matches!(Request::parse(line), Ok(Request::Feature(command)) if command.bios_write()) {
        Instant::now() + Duration::from_secs(30)
    } else {
        deadline
    }
}

fn invalid_line() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "expected a newline within the line limit",
    )
}

fn operation(
    handle: HANDLE,
    deadline: Instant,
    start: impl FnOnce(&mut OVERLAPPED) -> windows::core::Result<()>,
) -> io::Result<usize> {
    // SAFETY: this unnamed event is exclusively owned by the operation.
    let event = unsafe { CreateEventW(None, true, false, PCWSTR::null())? };
    // SAFETY: the successful call returned a valid owned event handle.
    let event = unsafe { OwnedHandle::from_raw_handle(event.0) };
    let mut overlapped = OVERLAPPED {
        hEvent: HANDLE(event.as_raw_handle()),
        ..Default::default()
    };
    match start(&mut overlapped) {
        Ok(()) => {}
        Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => return Ok(0),
        Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
            let ms = deadline
                .saturating_duration_since(Instant::now())
                .as_millis() as u32;
            // SAFETY: the event stays alive until the operation completes.
            let wait = unsafe { WaitForSingleObject(overlapped.hEvent, ms) };
            if wait != WAIT_OBJECT_0 {
                // SAFETY: cancel and drain the outstanding operation before releasing its buffers.
                unsafe {
                    let _ = CancelIoEx(handle, Some(&overlapped));
                    let mut transferred = 0;
                    let _ = GetOverlappedResult(handle, &overlapped, &mut transferred, true);
                }
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "named pipe deadline",
                ));
            }
        }
        Err(e) => return Err(e.into()),
    }
    let mut transferred = 0;
    // SAFETY: the operation has completed and the OVERLAPPED and event are still alive.
    unsafe { GetOverlappedResult(handle, &overlapped, &mut transferred, false)? };
    Ok(transferred as usize)
}

fn read(handle: HANDLE, buffer: &mut [u8], deadline: Instant) -> io::Result<usize> {
    operation(handle, deadline, |overlapped| {
        // SAFETY: operation waits for completion or cancellation before buffer and OVERLAPPED can be dropped.
        unsafe { ReadFile(handle, Some(buffer), None, Some(overlapped)) }
    })
}

fn read_line(handle: HANDLE, deadline: Instant, limit: usize) -> io::Result<String> {
    let mut buffer = vec![0; limit];
    let mut used = 0;
    while used < limit && Instant::now() < deadline {
        let n = read(handle, &mut buffer[used..], deadline)?;
        if n == 0 {
            break;
        }
        used += n;
        if let Some(end) = buffer[..used].iter().position(|&b| b == b'\n') {
            return String::from_utf8(buffer[..=end].to_vec()).map_err(|_| invalid_line());
        }
    }
    Err(invalid_line())
}

fn write_line(handle: HANDLE, line: &str, deadline: Instant, limit: usize) -> io::Result<()> {
    let bytes = line.as_bytes();
    if bytes.len() > limit || !line.ends_with('\n') {
        return Err(invalid_line());
    }
    let mut written = 0;
    while written < bytes.len() && Instant::now() < deadline {
        let n = operation(handle, deadline, |overlapped| {
            // SAFETY: operation keeps the byte slice and OVERLAPPED alive through completion.
            unsafe { WriteFile(handle, Some(&bytes[written..]), None, Some(overlapped)) }
        })?;
        if n == 0 {
            break;
        }
        written += n;
    }
    if written != bytes.len() {
        return Err(io::Error::new(
            io::ErrorKind::WriteZero,
            "incomplete named pipe reply",
        ));
    }
    Ok(())
}

pub fn request(path: &Path, line: &str) -> io::Result<String> {
    let deadline = Instant::now() + TIMEOUT;
    let pipe = loop {
        match std::fs::OpenOptions::new()
            .access_mode(CLIENT_ACCESS)
            .custom_flags(FILE_FLAG_OVERLAPPED.0)
            .security_qos_flags(SECURITY_IDENTIFICATION.0)
            .open(path)
        {
            Ok(pipe) => break pipe,
            // A previous list or settings transaction may still be disconnecting.
            Err(e)
                if e.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32)
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(e),
        }
    };
    let handle = HANDLE(pipe.as_raw_handle());
    if path == Path::new(crate::ipc::SOCKET) {
        verify_owner(handle)?;
    }
    write_line(handle, line, deadline, LIMIT)?;
    read_line(handle, reply_deadline(line, deadline), MAX_REPLY_BYTES)
}

fn verify_owner(handle: HANDLE) -> io::Result<()> {
    let mut owner = PSID::default();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: the owner SID is part of the descriptor returned by GetSecurityInfo.
    let status = unsafe {
        GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            Some(&mut descriptor),
        )
    };
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status.0 as i32));
    }
    // SAFETY: the SID is valid until the descriptor is freed.
    let trusted = unsafe {
        let trusted = !owner.0.is_null()
            && (IsWellKnownSid(owner, WinLocalSystemSid).as_bool()
                || IsWellKnownSid(owner, WinBuiltinAdministratorsSid).as_bool());
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        trusted
    };
    if !trusted {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "untrusted OpenG15 pipe owner",
        ));
    }
    Ok(())
}

pub struct Server(OwnedHandle);

impl Server {
    pub fn create(path: &Path) -> io::Result<Self> {
        Self::instance(path, true)
    }

    pub fn pool(path: &Path) -> io::Result<Vec<Self>> {
        let mut instances = vec![Self::create(path)?];
        for _ in 1..INSTANCES {
            instances.push(Self::instance(path, false)?);
        }
        Ok(instances)
    }

    fn instance(path: &Path, first: bool) -> io::Result<Self> {
        let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: the API allocates the descriptor from the constant local-only access policy.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                if path == Path::new(crate::ipc::SOCKET) {
                    w!("O:BAD:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x12019b;;;AU)")
                } else {
                    w!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x12019b;;;AU)")
                },
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )?;
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        // SAFETY: name and security attributes remain alive through CreateNamedPipeW.
        let handle = unsafe {
            CreateNamedPipeW(
                PCWSTR(name.as_ptr()),
                PIPE_ACCESS_DUPLEX
                    | FILE_FLAG_OVERLAPPED
                    | if first {
                        FILE_FLAG_FIRST_PIPE_INSTANCE
                    } else {
                        FILE_FLAGS_AND_ATTRIBUTES(0)
                    },
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_REJECT_REMOTE_CLIENTS,
                INSTANCES,
                MAX_REPLY_BYTES as u32,
                LIMIT as u32,
                2000,
                Some(&attributes),
            )
        };
        let result = if handle == INVALID_HANDLE_VALUE {
            Err(io::Error::last_os_error())
        } else {
            // SAFETY: CreateNamedPipeW returned a valid owned handle.
            Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle.0) }))
        };
        // SAFETY: CreateNamedPipeW copied the descriptor allocated by the conversion API.
        unsafe {
            let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        }
        result
    }

    pub fn serve(&self, answer: impl FnOnce(&str) -> String) -> io::Result<()> {
        let handle = HANDLE(self.0.as_raw_handle());
        let connected = operation(handle, Instant::now() + TIMEOUT, |overlapped| {
            // SAFETY: the pipe and OVERLAPPED remain valid through completion.
            unsafe { ConnectNamedPipe(handle, Some(overlapped)) }
        });
        let result = connected.and_then(|_| {
            let deadline = Instant::now() + TIMEOUT;
            let line = read_line(handle, deadline, LIMIT)?;
            let deadline = reply_deadline(&line, deadline);
            let reply = answer(&line);
            write_line(handle, &reply, deadline, MAX_REPLY_BYTES)?;
            // Wait for the client to close so disconnect cannot discard an unread reply.
            let _ = read(handle, &mut [0], deadline.min(Instant::now() + TIMEOUT));
            Ok(())
        });
        // SAFETY: all overlapped operations have completed; the handle can serve another client.
        unsafe {
            let _ = DisconnectNamedPipe(handle);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;

    fn name(suffix: &str) -> PathBuf {
        PathBuf::from(format!(
            r"\\.\pipe\openg15-test-{}-{suffix}",
            std::process::id()
        ))
    }

    #[test]
    fn only_bios_writes_extend_the_reply_deadline() {
        let now = Instant::now();
        let deadline = now + TIMEOUT;
        for line in ["caps\n", "info\n", "get\n", "charge start=95 stop=99\n"] {
            assert_eq!(reply_deadline(line, deadline), deadline);
        }
        for line in [
            "charge mode=standard\n",
            "charge start=50 stop=60\n",
            "kbd-timeout ac=5s batt=Never\n",
            "fnlock on\n",
            "kbd level=2\n",
        ] {
            assert!(reply_deadline(line, deadline) >= now + Duration::from_secs(30));
        }
    }

    #[test]
    fn local_pipe_round_trip() {
        let path = name("round-trip");
        let server = Server::create(&path).unwrap();
        assert!(Server::create(&path).is_err());
        let worker = std::thread::spawn(move || {
            server
                .serve(|line| {
                    assert_eq!(line, "get\n");
                    "ok mode=1\n".into()
                })
                .unwrap();
            server
                .serve(|line| {
                    assert_eq!(line, "modes\n");
                    format!("ok modes {}\n", "x".repeat(1024))
                })
                .unwrap();
        });
        assert_eq!(request(&path, "get\n").unwrap(), "ok mode=1\n");
        assert_eq!(
            request(&path, "modes\n").unwrap(),
            format!("ok modes {}\n", "x".repeat(1024))
        );
        worker.join().unwrap();
    }

    #[test]
    fn rejects_request_without_newline_within_limit() {
        let path = name("limit");
        let server = Server::create(&path).unwrap();
        let worker = std::thread::spawn(move || {
            let error = server
                .serve(|_| panic!("oversized request reached dispatch"))
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        });
        let mut client = std::fs::OpenOptions::new()
            .access_mode(CLIENT_ACCESS)
            .open(&path)
            .unwrap();
        client.write_all(&[b'x'; LIMIT]).unwrap();
        worker.join().unwrap();
    }
}
