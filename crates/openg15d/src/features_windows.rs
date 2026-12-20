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

type WriteRequest = (Command, Instant, mpsc::Sender<io::Result<()>>);
const WRITE_TIMEOUT: Duration = Duration::from_secs(29);
const BIOS_SCAN_INTERVAL: Duration = Duration::from_secs(5 * 60);

#[derive(Default)]
pub struct Features {
    battery: BatteryInfo,
    bios: BiosFeatures,
    pending: bool,
    requests: Option<mpsc::SyncSender<WriteRequest>>,
    write_in_flight: bool,
}

impl Features {
    fn queue(
        &mut self,
        command: Command,
        reply: mpsc::Sender<io::Result<()>>,
    ) -> Result<(), String> {
        if self.write_in_flight {
            return Err("BIOS worker busy".into());
        }
        self.requests
            .as_ref()
            .ok_or("feature unavailable")?
            .try_send((command, Instant::now() + WRITE_TIMEOUT, reply))
            .map_err(|_| "BIOS worker unavailable")?;
        self.write_in_flight = true;
        Ok(())
    }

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
    let (sender, receiver) = mpsc::sync_channel::<WriteRequest>(1);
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
                Ok((command, deadline, reply)) => {
                    if STOP.load(Ordering::SeqCst) {
                        break;
                    }
                    let result = if Instant::now() >= deadline {
                        Err(io::ErrorKind::TimedOut.into())
                    } else {
                        apply_bios(&mut cache, &command)
                    };
                    next_bios = Instant::now() + BIOS_SCAN_INTERVAL;
                    let Some(shared) = shared.upgrade() else {
                        break;
                    };
                    let mut sh = shared.lock().unwrap_or_else(|e| e.into_inner());
                    sh.windows_features.bios = cache.features().clone();
                    sh.windows_features.write_in_flight = false;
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
    let (reply, result) = mpsc::channel();
    {
        let mut sh = shared.lock().unwrap_or_else(|e| e.into_inner());
        sh.windows_features.queue(command, reply)?;
    }
    // The WMI call may not be cancellable. Never enqueue another transaction until
    // the worker finishes, even after the caller's reply deadline expires.
    result
        .recv_timeout(WRITE_TIMEOUT)
        .map_err(|e| format!("BIOS worker: {e}"))?
        .map_err(|e| e.to_string())?;
    let sh = shared.lock().unwrap_or_else(|e| e.into_inner());
    Ok(ipc::reply(sh.data.settings, &sh.live))
}

#[cfg(test)]
#[test]
fn timed_out_client_cannot_queue_another_bios_write() {
    let (sender, receiver) = mpsc::sync_channel(1);
    let mut features = Features {
        requests: Some(sender),
        ..Default::default()
    };
    let (reply, result) = mpsc::channel();
    features.queue(Command::FnLock(true), reply).unwrap();
    let (_, deadline, reply) = receiver.try_recv().unwrap();
    assert!(deadline > Instant::now());
    drop(result);
    assert!(reply.send(Ok(())).is_err());
    let (next, _) = mpsc::channel();
    assert!(features.queue(Command::FnLock(false), next).is_err());
    assert!(receiver.try_recv().is_err());
    features.write_in_flight = false;
    let (next, _) = mpsc::channel();
    features.queue(Command::FnLock(false), next).unwrap();
    assert!(receiver.try_recv().is_ok());
}
