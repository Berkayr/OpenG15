use crate::Shared;
use openg15_core::ipc::{self, Request};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[cfg(not(windows))]
const CLIENTS: usize = 4;
// The UI sends about three requests per second; leave room for several sessions and the CLI.
const BURST: u32 = 40;
const REFILL: Duration = Duration::from_millis(50);
// Ordinary requests take milliseconds; a short wait keeps concurrent UI/CLI polls from failing
// while a stuck driver still cannot queue work without bound (at most CLIENTS waiters).
const LOCK_WAIT: Duration = Duration::from_millis(1500);

struct Budget {
    available: u32,
    last: Instant,
}

impl Budget {
    fn take(&mut self, now: Instant) -> bool {
        let elapsed = now.duration_since(self.last).as_millis() / REFILL.as_millis();
        if elapsed > 0 {
            self.available = self
                .available
                .saturating_add(elapsed.min(u128::from(BURST)) as u32)
                .min(BURST);
            self.last = if elapsed >= u128::from(BURST) {
                now
            } else {
                self.last + REFILL * elapsed as u32
            };
        }
        if self.available == 0 {
            return false;
        }
        self.available -= 1;
        true
    }
}

// Keep hardware transactions serialized, without queueing behind a blocked driver.
fn limited(handle: impl Fn(&str) -> String) -> impl Fn(&str) -> String {
    let budget = Mutex::new(Budget {
        available: BURST,
        last: Instant::now(),
    });
    move |line| {
        let start = Instant::now();
        let mut budget = loop {
            if let Ok(budget) = budget.try_lock() {
                break budget;
            }
            if start.elapsed() >= LOCK_WAIT {
                return "err service busy\n".into();
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        if !budget.take(Instant::now()) {
            return "err request rate exceeded\n".into();
        }
        handle(line)
    }
}

#[cfg(not(windows))]
#[path = "transport/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "transport/windows.rs"]
mod platform;
pub use platform::listen;

#[cfg(all(test, not(windows)))]
pub use platform::serve_one;

pub(super) fn serve(line: &str, shared: &Mutex<Shared>) -> String {
    serve_request(line, |req| {
        if let Request::History(range) = req {
            let path = shared
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .state
                .with_file_name("history");
            return crate::history::reply(&path, range)
                .map(|reply| reply.reply())
                .map_err(|e| format!("history unavailable: {e}"));
        }
        if req == Request::Gpu {
            return Ok(crate::gpu::read().reply());
        }
        if req == Request::GpuApps {
            #[cfg(target_os = "linux")]
            return Ok(crate::gpu_apps::reply());
            #[cfg(not(target_os = "linux"))]
            return Ok(openg15_core::ipc::GpuApps::default().reply());
        }
        #[cfg(target_os = "linux")]
        if let Request::Feature(command) = &req {
            use openg15_core::features::Command;
            if matches!(command, Command::Caps | Command::DynamicBoost(_)) {
                let mut sh = shared.lock().unwrap_or_else(|e| e.into_inner());
                let supported = sh.features.is_some();
                let root = std::path::Path::new("/");
                if let Command::DynamicBoost(on) = command {
                    if !supported {
                        return Err("feature unavailable".into());
                    }
                    drop(sh);
                    crate::dboost::set(root, *on)?;
                    let sh = shared.lock().unwrap_or_else(|e| e.into_inner());
                    return Ok(ipc::reply(sh.data.settings, &sh.live));
                }
                let mut caps = sh.request(req)?;
                drop(sh);
                if supported {
                    caps.push_str(&crate::dboost::caps(root));
                }
                return Ok(caps);
            }
        }
        #[cfg(windows)]
        if let Request::Feature(command) = &req
            && command.bios_write()
        {
            return crate::features_windows::request(shared, command.clone());
        }
        shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .request(req)
    })
}

pub(super) fn serve_unsupported(line: &str, reason: &str) -> String {
    use openg15_core::features::Command;
    serve_request(line, |req| match req {
        Request::Get => Ok(ipc::unsupported_reply(false, reason)),
        Request::Feature(Command::Caps) => Ok(ipc::unsupported_reply(true, reason)),
        _ => Err("hardware unsupported".into()),
    })
}

fn serve_request(line: &str, handle: impl FnOnce(Request) -> Result<String, String>) -> String {
    if !line.ends_with('\n') || line.len() > ipc::MAX_LINE_BYTES {
        return "err request must end within 256 bytes\n".into();
    }
    let result = Request::parse(line).and_then(handle);
    let answer = result.unwrap_or_else(|e| format!("err {}", e.replace(['\r', '\n'], " ")));
    let limit = if answer.starts_with("ok modes ")
        || answer.starts_with("ok rules ")
        || answer.starts_with("ok gpu ")
        || answer.starts_with("ok info ")
        || answer.starts_with("ok history ")
    {
        ipc::MAX_REPLY_BYTES
    } else {
        ipc::MAX_LINE_BYTES
    };
    if answer.len() >= limit {
        return "err response exceeds limit\n".into();
    }
    format!("{answer}\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn concurrent_request_waits_briefly_instead_of_failing() {
        let handle = super::limited(|_| {
            std::thread::sleep(Duration::from_millis(50));
            "ok\n".into()
        });
        let replies = std::thread::scope(|scope| {
            let a = scope.spawn(|| handle("get"));
            let b = scope.spawn(|| handle("get"));
            [a.join().unwrap(), b.join().unwrap()]
        });
        assert_eq!(replies, ["ok\n", "ok\n"]);
    }

    #[test]
    fn request_budget_bounds_floods_and_recovers() {
        let now = Instant::now();
        let mut budget = Budget {
            available: BURST,
            last: now,
        };
        for _ in 0..BURST {
            assert!(budget.take(now));
        }
        for _ in 0..10000 {
            assert!(!budget.take(now));
        }
        assert!(budget.take(now + REFILL));
        assert!(!budget.take(now + REFILL));
    }

    #[test]
    fn gpu_uses_the_bounded_list_reply_limit() {
        let gpu = ipc::GpuReadings {
            state: ipc::GpuState::On,
            apps: Some(vec!["a long app name".repeat(16); 100]),
            ..Default::default()
        };
        let reply = serve_request("gpu\n", |req| {
            assert_eq!(req, Request::Gpu);
            Ok(gpu.reply())
        });
        assert!(reply.len() > ipc::MAX_LINE_BYTES && reply.len() <= ipc::MAX_REPLY_BYTES);
        assert!(ipc::GpuReadings::parse(&reply).unwrap().apps_partial);
        assert!(
            serve_request("gpu x\n", |_| panic!("invalid request dispatched")).starts_with("err")
        );
    }

    #[test]
    fn info_reply_may_exceed_the_request_limit() {
        // A G15 5530 reports every optional field.
        let info = "ok info health=93 cycles=134 capacity=100 status=Not_charging ac=1 start=75 stop=80 standard=0 pl1=85000000 pl2=191000000 level=2 timeoutac=1m timeoutbatt=1m fnlock=Enabled pending=1 freqconflict=0 chargeonce=0 kbdunplug=0 powerunplug=0 preset=1 watts=133.8 gmode=0";
        assert!(info.len() > ipc::MAX_LINE_BYTES);
        assert_eq!(
            serve_request("info\n", |_| Ok(info.into())),
            format!("{info}\n")
        );
    }

    #[test]
    fn history_uses_the_bounded_list_reply_limit() {
        use ipc::{HistoryPoint, HistoryRange, HistoryReply};
        let full = HistoryReply {
            range: HistoryRange::Month,
            end: 2_000_000_000,
            cooling: Some(5),
            watts10: Some(10000),
            rpm: Some(65534),
            points: (0..ipc::history::BUCKETS as u16)
                .map(|index| HistoryPoint {
                    index,
                    cpu: Some([125; 3]),
                    gpu: Some([125; 3]),
                    asleep_percent: 100,
                    watts10: Some(10000),
                    rpm: Some(65534),
                })
                .collect(),
        };
        let line = serve_request("history range=30d\n", |req| {
            assert_eq!(req, Request::History(HistoryRange::Month));
            Ok(full.reply())
        });
        assert!(line.len() > ipc::MAX_LINE_BYTES && line.len() <= ipc::MAX_REPLY_BYTES);
        assert_eq!(HistoryReply::parse(&line).unwrap(), full);
    }

    #[test]
    fn unsupported_service_only_reports_detection_failure() {
        let reason = "Required fan interface missing";
        let get = serve_unsupported("get\n", reason);
        let (_, live) = ipc::parse_reply(&get).unwrap();
        assert!(live.unsupported);
        assert_eq!(live.why, reason);
        let caps = serve_unsupported("caps\n", reason);
        assert_eq!(openg15_core::features::fields(&caps)["ctl"], "unsupported");
        for request in [
            "set mode=2\n",
            "charge start=50 stop=60\n",
            "fnlock on\n",
            "modes\n",
            "rules\n",
            "info\n",
        ] {
            assert_eq!(
                serve_unsupported(request, reason),
                "err hardware unsupported\n"
            );
        }
        assert!(serve_unsupported("get", reason).starts_with("err"));
    }
}
