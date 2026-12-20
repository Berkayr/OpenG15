//! Cache firmware readings and serialize BIOS writes on the existing WMI worker.
use crate::{SCAN_INTERVAL, STOP, Shared, power_windows};
use openg15_core::{
    feature_windows::{BiosCache, BiosFeatures},
    features::{BatteryInfo, Command},
    ipc,
    windows::{apply_bios, read_battery, read_bios},
};
use std::{
    io,
    path::Path,
    sync::{Arc, Mutex, atomic::Ordering, mpsc},
    time::{Duration, Instant},
};

type WriteRequest = (Command, mpsc::Sender<io::Result<()>>);
const BIOS_SCAN_INTERVAL: Duration = Duration::from_secs(5 * 60);

#[derive(Default)]
pub struct Features {
    battery: BatteryInfo,
    bios: BiosFeatures,
    pending: bool,
    requests: Option<mpsc::Sender<WriteRequest>>,
}

impl Features {
    pub fn caps(&self, state: &Path) -> String {
        format!(
            "ok caps health={} {} power={} gmode=1",
            u8::from(self.battery.available()),
            self.bios.caps(),
            u8::from(power_windows::info(state).is_ok())
        )
    }

    pub fn info(&self, state: &Path, gmode: bool) -> String {
        let frequency = power_windows::info(state).map_or_else(
            |_| "freqac=- freqdc=- preset=-1".into(),
            |((ac, dc), preset)| format!("freqac={ac} freqdc={dc} preset={preset}"),
        );
        format!(
            "ok info {} {} watts=- gmode={} {}",
            self.battery.fields(),
            self.bios.info(self.pending),
            u8::from(gmode),
            frequency
        )
    }
}

pub fn start(shared: &Arc<Mutex<Shared>>) {
    let (sender, receiver) = mpsc::channel::<WriteRequest>();
    shared
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .windows_features
        .requests = Some(sender);
    let shared = Arc::downgrade(shared);
    // WMI can block. Never hold the controller's lock across a COM call.
    std::thread::spawn(move || {
        let mut cache = BiosCache::default();
        let mut next_battery = Instant::now();
        let mut next_bios = next_battery;
        while !STOP.load(Ordering::SeqCst) {
            if Instant::now() >= next_battery {
                let battery = read_battery();
                let Some(shared) = shared.upgrade() else {
                    break;
                };
                shared
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .windows_features
                    .battery = battery;
                next_battery = Instant::now() + SCAN_INTERVAL;
            }
            if Instant::now() >= next_bios {
                if let Err(e) = read_bios(&mut cache) {
                    eprintln!("openg15d: refresh BIOS attributes: {e}");
                }
                let Some(shared) = shared.upgrade() else {
                    break;
                };
                shared
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .windows_features
                    .bios = cache.features().clone();
                next_bios = Instant::now() + BIOS_SCAN_INTERVAL;
            }
            match receiver.recv_timeout(
                next_battery
                    .min(next_bios)
                    .saturating_duration_since(Instant::now()),
            ) {
                Ok((command, reply)) => {
                    if STOP.load(Ordering::SeqCst) {
                        break;
                    }
                    let result = apply_bios(&mut cache, &command);
                    next_bios = Instant::now() + BIOS_SCAN_INTERVAL;
                    let Some(shared) = shared.upgrade() else {
                        break;
                    };
                    let mut sh = shared.lock().unwrap_or_else(|e| e.into_inner());
                    sh.windows_features.bios = cache.features().clone();
                    if result.is_ok()
                        && matches!(command, Command::Timeout(..) | Command::FnLock(_))
                    {
                        sh.windows_features.pending = true;
                    }
                    let _ = reply.send(result);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });
}

pub fn request(shared: &Mutex<Shared>, command: Command) -> Result<String, String> {
    let sender = shared
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .windows_features
        .requests
        .clone()
        .ok_or_else(|| "feature unavailable".to_owned())?;
    let (reply, result) = mpsc::channel();
    sender
        .send((command, reply))
        .map_err(|_| "BIOS worker unavailable".to_owned())?;
    result
        .recv()
        .map_err(|_| "BIOS worker unavailable".to_owned())?
        .map_err(|e| e.to_string())?;
    let sh = shared.lock().unwrap_or_else(|e| e.into_inner());
    Ok(ipc::reply(sh.data.settings, &sh.live))
}
