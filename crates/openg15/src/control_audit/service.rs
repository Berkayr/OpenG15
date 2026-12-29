use super::{Command, Configuration, CustomMode, Live, Request, TIMEOUTS, ipc};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
#[cfg(not(windows))]
use std::time::Duration;

struct FakeService {
    data: Configuration,
    lines: Vec<String>,
    charge: (u8, u8, bool),
    preset: u8,
    level: u8,
    on_ac: Option<bool>,
    ac: String,
    batt: String,
    fnlock: bool,
    gmode: bool,
    dboost_available: bool,
    dboost_on: bool,
    power_unplug: bool,
    kbd_unplug: bool,
    gmode_unplug: bool,
    charge_once: bool,
    windows: bool,
    pending: bool,
    password: bool,
    unsupported: bool,
}

impl Default for FakeService {
    fn default() -> Self {
        let mut data = Configuration::default();
        data.modes.insert(
            7,
            CustomMode {
                name: "Audit mode".into(),
                icon: "🌙".into(),
                points: vec![(40, 0), (65, 20), (90, 60)],
            },
        );
        Self {
            data,
            lines: vec![],
            charge: (75, 80, false),
            preset: 1,
            level: 1,
            on_ac: Some(true),
            ac: "30s".into(),
            batt: "10s".into(),
            fnlock: false,
            gmode: false,
            dboost_available: true,
            dboost_on: false,
            power_unplug: false,
            kbd_unplug: false,
            gmode_unplug: false,
            charge_once: false,
            windows: false,
            pending: false,
            password: false,
            unsupported: false,
        }
    }
}

impl FakeService {
    fn reply(&mut self, line: &str) -> String {
        self.lines.push(line.into());
        let req = match Request::parse(line) {
            Ok(req) => req,
            Err(e) => return format!("err {e}\n"),
        };
        if self.unsupported {
            return match req {
                Request::Get => format!(
                    "{}\n",
                    ipc::unsupported_reply(false, "Missing Alienware driver")
                ),
                Request::Feature(Command::Caps) => format!(
                    "{}\n",
                    ipc::unsupported_reply(true, "Missing Alienware driver")
                ),
                _ => "err hardware unsupported\n".into(),
            };
        }
        if let Request::History(range) = req {
            return format!("{}\n", super::super::history::demo(range).reply());
        }
        if req == Request::GpuApps {
            return format!("{}\n", super::super::history::demo_gpu_apps().reply());
        }
        if req == Request::Gpu {
            let gpu = if self.windows {
                ipc::GpuReadings::default()
            } else {
                super::super::demo_gpu()
            };
            return format!("{}\n", gpu.reply());
        }
        if let Some(reply) = self.data.list_reply(&req) {
            return format!("{reply}\n");
        }
        if let Request::Feature(cmd) = req {
            match cmd {
                Command::Caps => {
                    return format!(
                        "ok caps health=1 charge={1} power=1 kbd={1} timeout={1} fnlock={1} gmode=1 acopts={0} battopts={0}{2}{3}\n",
                        TIMEOUTS.join(","),
                        u8::from(!self.password),
                        if self.password {
                            " bioswhy=password"
                        } else {
                            ""
                        },
                        if self.windows || !self.dboost_available {
                            String::new()
                        } else {
                            format!(
                                " dboost=1 dbooston={} dboostactive={}",
                                u8::from(self.dboost_on),
                                u8::from(self.dboost_on && self.on_ac == Some(true))
                            )
                        }
                    );
                }
                Command::Info => {
                    let power = if self.windows {
                        let (ac, dc) = match self.preset {
                            0 => (3000, 3000),
                            1 => (4500, 4100),
                            _ => (0, 0),
                        };
                        format!("freqac={ac} freqdc={dc} pl1=- pl2=- watts=-")
                    } else {
                        "pl1=85000000 pl2=191000000 watts=38".into()
                    };
                    return format!(
                        "ok info health=94 cycles=126 capacity=78 ac={} start={} stop={} standard={} {power} preset={} level={} timeoutac={} timeoutbatt={} fnlock={} pending={} gmode={} gmodeunplug={}{}\n",
                        self.on_ac.map_or("-", |on| if on { "1" } else { "0" }),
                        self.charge.0,
                        self.charge.1,
                        u8::from(self.charge.2),
                        self.preset,
                        self.level,
                        self.ac,
                        self.batt,
                        if self.fnlock { "Enabled" } else { "Disabled" },
                        u8::from(self.pending),
                        u8::from(self.gmode),
                        u8::from(self.gmode_unplug),
                        if self.windows {
                            String::new()
                        } else {
                            format!(
                                " powerunplug={} kbdunplug={}{}",
                                u8::from(self.power_unplug),
                                u8::from(self.kbd_unplug),
                                if self.charge_once || !self.charge.2 {
                                    format!(" chargeonce={}", u8::from(self.charge_once))
                                } else {
                                    String::new()
                                }
                            )
                        }
                    );
                }
                command if self.password && command.bios_write() => {
                    return "err BIOS password state prevents writes\n".into();
                }
                Command::Charge(start, stop) => self.charge = (start, stop, false),
                Command::Standard => self.charge.2 = true,
                Command::Power(n) => self.preset = n,
                Command::Keyboard(n) => self.level = n,
                Command::ChargeOnce(on) => {
                    if self.windows {
                        return "err feature unavailable\n".into();
                    }
                    self.charge_once = on;
                }
                Command::PowerUnplug(on) => {
                    if self.windows {
                        return "err feature unavailable\n".into();
                    }
                    self.power_unplug = on;
                }
                Command::KeyboardUnplug(on) => {
                    if self.windows {
                        return "err feature unavailable\n".into();
                    }
                    self.kbd_unplug = on;
                }
                Command::Timeout(ac, batt) => {
                    self.ac = ac;
                    self.batt = batt;
                    self.pending |= self.windows;
                }
                Command::FnLock(on) => {
                    self.fnlock = on;
                    self.pending |= self.windows;
                }
                Command::GMode(on) => self.gmode = on,
                Command::GModeUnplug(on) => self.gmode_unplug = on,
                Command::DynamicBoost(on) => {
                    if self.windows || !self.dboost_available {
                        return "err feature unavailable\n".into();
                    }
                    self.dboost_on = on;
                }
            }
        } else if let Err(e) = self.data.execute(req) {
            return format!("err {e}\n");
        }
        let live = Live {
            active: if self.gmode {
                2
            } else {
                self.data.settings.mode
            },
            boost: if self.gmode { 100 } else { 0 },
            custom: self.gmode,
            why: if self.gmode {
                "gmode".into()
            } else {
                String::new()
            },
            conflict: "nbfc".into(),
            cpu: Some(52),
            gpu: Some(45),
            rpm: Some(2100),
            ..Live::default()
        };
        format!("{}\n", ipc::reply(self.data.settings, &live))
    }
}

pub(super) struct Connection {
    pub(super) path: PathBuf,
    service: Arc<Mutex<FakeService>>,
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Connection {
    pub(super) fn new() -> Self {
        static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        #[cfg(not(windows))]
        let path = std::env::temp_dir().join(format!(
            "openg15-control-audit-{}-{id}.sock",
            std::process::id()
        ));
        #[cfg(windows)]
        let path = PathBuf::from(format!(
            r"\\.\pipe\openg15-control-audit-{}-{id}",
            std::process::id()
        ));
        let service = Arc::new(Mutex::new(FakeService::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (shared, stopping) = (service.clone(), stop.clone());
        #[cfg(not(windows))]
        let worker = {
            use std::io::{BufRead, BufReader, Write};
            use std::os::unix::net::UnixListener;
            let listener = UnixListener::bind(&path).unwrap();
            listener.set_nonblocking(true).unwrap();
            std::thread::spawn(move || {
                while !stopping.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let mut line = String::new();
                            BufReader::new(&stream).read_line(&mut line).unwrap();
                            stream
                                .write_all(shared.lock().unwrap().reply(&line).as_bytes())
                                .unwrap();
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(1))
                        }
                        Err(e) => panic!("fake service: {e}"),
                    }
                }
            })
        };
        #[cfg(windows)]
        let worker = {
            let server = openg15_core::pipe::Server::create(&path).unwrap();
            std::thread::spawn(move || {
                while !stopping.load(Ordering::SeqCst) {
                    if let Err(e) = server.serve(|line| shared.lock().unwrap().reply(line)) {
                        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
                    }
                }
            })
        };
        Self {
            path,
            service,
            stop,
            worker: Some(worker),
        }
    }

    pub(super) fn reset(
        &self,
        smart: bool,
        gmode: bool,
        fnlock: bool,
        battery: bool,
        windows: bool,
    ) {
        let mut service = FakeService::default();
        service.data.settings.auto = smart;
        service.data.battery = if battery { 100 } else { 0 };
        service.gmode = gmode;
        service.fnlock = fnlock;
        service.windows = windows;
        *self.service.lock().unwrap() = service;
    }

    pub(super) fn remove_dboost(&self) {
        self.service.lock().unwrap().dboost_available = false;
    }

    pub(super) fn set_ac(&self, on_ac: Option<bool>) {
        self.service.lock().unwrap().on_ac = on_ac;
    }

    pub(super) fn set_unsupported(&self) {
        self.service.lock().unwrap().unsupported = true;
    }

    pub(super) fn lock_bios(&self) {
        self.service.lock().unwrap().password = true;
    }

    pub(super) fn take_lines(&self) -> Vec<String> {
        std::mem::take(&mut self.service.lock().unwrap().lines)
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.worker.take().unwrap().join().unwrap();
        #[cfg(not(windows))]
        std::fs::remove_file(&self.path).unwrap();
    }
}
