//! On-demand NVIDIA readings. No library or device handle survives a request.
use openg15_core::ipc::GpuReadings;

#[cfg(not(target_os = "linux"))]
pub fn read() -> GpuReadings {
    // Windows exposes the last device power state, not a verified runtime-PM guard.
    GpuReadings::default()
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use openg15_core::ipc::{GpuState, gpu::valid_process_name};
    use openg15_core::linux::nvidia_gpus;
    use std::cell::Cell;
    use std::collections::BTreeSet;
    use std::ffi::{CStr, CString, c_void};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::ptr;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    const SUCCESS: i32 = 0;
    type Device = *mut c_void;
    type Init = unsafe extern "C" fn() -> i32;
    type Shutdown = unsafe extern "C" fn() -> i32;
    type Handle = unsafe extern "C" fn(*const libc::c_char, *mut Device) -> i32;
    type Value<T> = unsafe extern "C" fn(Device, *mut T) -> i32;
    type Constraints = unsafe extern "C" fn(Device, *mut u32, *mut u32) -> i32;
    type Clock = unsafe extern "C" fn(Device, u32, *mut u32) -> i32;
    type Processes = unsafe extern "C" fn(Device, *mut u32, *mut ProcessInfo) -> i32;

    #[repr(C)]
    #[derive(Default)]
    struct Memory {
        total: u64,
        free: u64,
        used: u64,
    }

    #[repr(C)]
    struct MemoryV2 {
        version: u32,
        total: u64,
        reserved: u64,
        free: u64,
        used: u64,
    }

    impl Default for MemoryV2 {
        fn default() -> Self {
            Self {
                version: size_of::<Self>() as u32 | (2 << 24),
                total: 0,
                reserved: 0,
                free: 0,
                used: 0,
            }
        }
    }

    #[repr(C)]
    #[derive(Default)]
    struct Utilization {
        gpu: u32,
        memory: u32,
    }

    // nvmlProcessInfo_t used by the explicitly versioned v3 query functions.
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct ProcessInfo {
        pid: u32,
        used_gpu_memory: u64,
        gpu_instance_id: u32,
        compute_instance_id: u32,
    }

    struct PowerGuard {
        status: PathBuf,
        interrupted: Cell<bool>,
    }

    impl PowerGuard {
        fn state(&self) -> GpuState {
            match fs::read_to_string(&self.status).as_deref().map(str::trim) {
                Ok("active") => GpuState::On,
                Ok("suspended") => GpuState::Sleep,
                _ => GpuState::Unknown,
            }
        }

        fn call<T>(&self, f: impl FnOnce() -> T) -> Option<T> {
            if self.interrupted.get() || self.state() != GpuState::On {
                self.interrupted.set(true);
                return None;
            }
            Some(f())
        }
    }

    trait Symbols {
        // Caller specifies the exact C signature corresponding to the symbol.
        unsafe fn symbol<T: Copy>(&self, name: &CStr) -> Option<T>;
    }

    struct Library(*mut c_void);

    impl Library {
        fn open() -> Option<Self> {
            // SAFETY: the name is a NUL-terminated system driver library; the handle is owned.
            let handle = unsafe {
                libc::dlopen(
                    c"libnvidia-ml.so.1".as_ptr(),
                    libc::RTLD_NOW | libc::RTLD_LOCAL,
                )
            };
            (!handle.is_null()).then(|| Self(handle))
        }
    }

    impl Symbols for Library {
        unsafe fn symbol<T: Copy>(&self, name: &CStr) -> Option<T> {
            // SAFETY: the library remains loaded and the name is NUL-terminated.
            let symbol = unsafe { libc::dlsym(self.0, name.as_ptr()) };
            if symbol.is_null() {
                return None;
            }
            assert_eq!(size_of::<T>(), size_of::<*mut c_void>());
            // SAFETY: each caller supplies the corresponding C function-pointer type.
            Some(unsafe { std::mem::transmute_copy(&symbol) })
        }
    }

    impl Drop for Library {
        fn drop(&mut self) {
            // SAFETY: this is the unique owned library handle.
            unsafe { libc::dlclose(self.0) };
        }
    }

    struct Session<'a, L> {
        library: L,
        power: &'a PowerGuard,
        shutdown: Shutdown,
        device: Device,
    }

    impl<'a, L: Symbols> Session<'a, L> {
        fn open(
            power: &'a PowerGuard,
            bdf: &str,
            load: impl FnOnce() -> Option<L>,
        ) -> Option<Self> {
            let library = power.call(load)??;
            // SAFETY: these names and signatures match the NVML C API.
            let (init, shutdown, handle): (Init, Shutdown, Handle) = unsafe {
                (
                    library.symbol(c"nvmlInit_v2")?,
                    library.symbol(c"nvmlShutdown")?,
                    library.symbol(c"nvmlDeviceGetHandleByPciBusId_v2")?,
                )
            };
            // SAFETY: nvmlInit_v2 initializes lazily; the guard confirms the device is active.
            if power.call(|| unsafe { init() })? != SUCCESS {
                return None;
            }
            let mut session = Self {
                library,
                power,
                shutdown,
                device: ptr::null_mut(),
            };
            let bdf = CString::new(bdf).ok()?;
            // SAFETY: BDF is NUL-terminated and the output is a valid device pointer slot.
            if power.call(|| unsafe { handle(bdf.as_ptr(), &mut session.device) })? != SUCCESS
                || session.device.is_null()
            {
                return None;
            }
            Some(session)
        }

        fn value<T: Default>(&self, name: &CStr) -> Option<T> {
            // SAFETY: callers select the matching NVML output structure or integer type.
            let query: Value<T> = unsafe { self.library.symbol(name) }?;
            let mut value = T::default();
            // SAFETY: the session owns a valid NVML device and value is writable.
            (self
                .power
                .call(|| unsafe { query(self.device, &mut value) })?
                == SUCCESS)
                .then_some(value)
        }

        fn max_limit(&self) -> Option<u32> {
            // SAFETY: this API writes minimum and maximum power limits in milliwatts.
            let query: Constraints = unsafe {
                self.library
                    .symbol(c"nvmlDeviceGetPowerManagementLimitConstraints")
            }?;
            let (mut min, mut max) = (0, 0);
            // SAFETY: both output slots are writable and the device belongs to this session.
            let result = self
                .power
                .call(|| unsafe { query(self.device, &mut min, &mut max) })?;
            (result == SUCCESS && max > 0 && min <= max).then_some(max)
        }

        fn clock(&self) -> Option<u32> {
            // SAFETY: nvmlDeviceGetClockInfo has this signature; 0 is NVML_CLOCK_GRAPHICS.
            let query: Clock = unsafe { self.library.symbol(c"nvmlDeviceGetClockInfo") }?;
            let mut value = 0;
            // SAFETY: the device is valid and the output integer is writable.
            (self
                .power
                .call(|| unsafe { query(self.device, 0, &mut value) })?
                == SUCCESS)
                .then_some(value)
        }

        fn processes(&self, name: &CStr) -> Option<Vec<u32>> {
            // SAFETY: the v3 compute and graphics process functions use ProcessInfo.
            let query: Processes = unsafe { self.library.symbol(name) }?;
            // Bound memory use even if the driver reports an excessive process count.
            let mut entries = [ProcessInfo::default(); 256];
            let mut count = entries.len() as u32;
            // SAFETY: count is the actual capacity, and entries is writable for that many records.
            if self
                .power
                .call(|| unsafe { query(self.device, &mut count, entries.as_mut_ptr()) })?
                != SUCCESS
            {
                return None;
            }
            Some(
                entries
                    .get(..count as usize)?
                    .iter()
                    .map(|p| p.pid)
                    .collect(),
            )
        }
    }

    impl<L> Drop for Session<'_, L> {
        fn drop(&mut self) {
            // SAFETY: each successful init is paired with shutdown, including early exits.
            unsafe { (self.shutdown)() };
        }
    }

    fn process_name(root: &Path, pid: u32) -> Option<String> {
        let path = root.join("proc").join(pid.to_string());
        let name = fs::read_link(path.join("exe"))
            .ok()
            .and_then(|path| {
                path.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .or_else(|| {
                fs::read_to_string(path.join("comm"))
                    .ok()
                    .map(|s| s.trim_end_matches('\n').to_owned())
            })?;
        valid_process_name(&name).then_some(name)
    }

    fn app_names(
        root: &Path,
        compute: Option<Vec<u32>>,
        graphics: Option<Vec<u32>>,
    ) -> (Option<Vec<String>>, bool) {
        if compute.is_none() && graphics.is_none() {
            return (None, false);
        }
        let mut partial = compute.is_none() || graphics.is_none();
        let pids: BTreeSet<_> = compute.into_iter().chain(graphics).flatten().collect();
        let mut names = BTreeSet::new();
        for pid in pids {
            if let Some(name) = process_name(root, pid) {
                names.insert(name);
            } else {
                partial = true;
            }
        }
        (Some(names.into_iter().collect()), partial)
    }

    fn session_apps<L: Symbols>(root: &Path, session: Session<L>) -> (Option<Vec<String>>, bool) {
        let compute = session.processes(c"nvmlDeviceGetComputeRunningProcesses_v3");
        let graphics = session.processes(c"nvmlDeviceGetGraphicsRunningProcesses_v3");
        // Release NVML before walking /proc to minimize time holding the device.
        drop(session);
        app_names(root, compute, graphics)
    }

    fn sample(root: &Path, guard: &PowerGuard, bdf: &str) -> Option<GpuReadings> {
        sample_with(root, guard, bdf, Library::open)
    }

    fn sample_with<L: Symbols>(
        root: &Path,
        guard: &PowerGuard,
        bdf: &str,
        load: impl FnOnce() -> Option<L>,
    ) -> Option<GpuReadings> {
        let session = Session::open(guard, bdf, load)?;
        let power_mw = session.value(c"nvmlDeviceGetPowerUsage");
        let enforced_limit_mw = session
            .value(c"nvmlDeviceGetEnforcedPowerLimit")
            .filter(|&n| n > 0);
        let default_limit_mw = session
            .value(c"nvmlDeviceGetPowerManagementDefaultLimit")
            .filter(|&n| n > 0);
        let max_limit_mw = session.max_limit();
        let clock_event_reasons = session
            .value(c"nvmlDeviceGetCurrentClocksEventReasons")
            .or_else(|| session.value(c"nvmlDeviceGetCurrentClocksThrottleReasons"));
        let clock_mhz = session.clock();
        // V2 reports driver-reserved memory separately, matching nvidia-smi's used field.
        let vram = session
            .value::<MemoryV2>(c"nvmlDeviceGetMemoryInfo_v2")
            .map(|m| (m.used, m.total))
            // Legacy drivers expose only the combined allocation/reservation count.
            .or_else(|| {
                session
                    .value::<Memory>(c"nvmlDeviceGetMemoryInfo")
                    .map(|m| (m.used, m.total))
            })
            .filter(|&(used, total)| total >= 1024 * 1024 && used <= total)
            .map(|(used, total)| (used / 1024 / 1024, total / 1024 / 1024));
        let util = session
            .value::<Utilization>(c"nvmlDeviceGetUtilizationRates")
            .map(|u| u.gpu)
            .filter(|&u| u <= 100);
        let (apps, apps_partial) = session_apps(root, session);
        Some(GpuReadings {
            state: GpuState::On,
            power_mw,
            enforced_limit_mw,
            default_limit_mw,
            max_limit_mw,
            clock_event_reasons,
            clock_mhz,
            vram,
            util,
            apps,
            apps_partial,
            ..Default::default()
        })
    }

    fn read_with(
        root: &Path,
        acquire: impl FnOnce(&Path, &PowerGuard, &str) -> Option<GpuReadings>,
    ) -> GpuReadings {
        let gpus = nvidia_gpus(root);
        let [bdf] = gpus.as_slice() else {
            // shortcut: the laptop has one NVIDIA display function; multiple adapters need per-device replies.
            return GpuReadings {
                state: if gpus.is_empty() {
                    GpuState::None
                } else {
                    GpuState::Unknown
                },
                ..Default::default()
            };
        };
        let guard = PowerGuard {
            status: root
                .join("sys/bus/pci/devices")
                .join(bdf)
                .join("power/runtime_status"),
            interrupted: Cell::new(false),
        };
        let state = guard.state();
        if state != GpuState::On {
            return GpuReadings {
                state,
                ..Default::default()
            };
        }
        let readings = acquire(root, &guard, bdf);
        let state = guard.state();
        if state == GpuState::On && !guard.interrupted.get() {
            readings.unwrap_or(GpuReadings {
                state,
                ..Default::default()
            })
        } else {
            GpuReadings {
                state,
                ..Default::default()
            }
        }
    }

    /// Apps on a GPU that has not slept since the previous call. A card that slept in between
    /// is left alone, so these readings cannot be what keeps it awake.
    pub fn apps_if_kept_awake(root: &Path, slept: &mut Option<u64>) -> Option<Vec<String>> {
        apps_with(root, slept, Library::open)
    }

    fn apps_with<L: Symbols>(
        root: &Path,
        slept: &mut Option<u64>,
        load: impl FnOnce() -> Option<L>,
    ) -> Option<Vec<String>> {
        read_with(root, |root, guard, bdf| {
            let total = guard.status.with_file_name("runtime_suspended_time");
            let total = fs::read_to_string(total).ok()?.trim().parse().ok()?;
            if slept.replace(total) != Some(total) {
                return None;
            }
            let (apps, apps_partial) = session_apps(root, Session::open(guard, bdf, load)?);
            Some(GpuReadings {
                state: GpuState::On,
                apps,
                apps_partial,
                ..Default::default()
            })
        })
        .apps
    }

    #[derive(Default)]
    struct LowPowerLock {
        since: Option<Duration>,
        last: Option<Duration>,
    }

    impl LowPowerLock {
        fn update(&mut self, gpu: &GpuReadings, on_ac: Option<bool>, now: Duration) -> bool {
            let on_ac = gpu.state == GpuState::On && on_ac == Some(true);
            // Low draw is normal at idle, whereas a low enforced limit is an actual cap.
            let loaded = on_ac && gpu.util.is_some_and(|util| util >= 50);
            let below_half = |value: Option<u32>| {
                value
                    .zip(gpu.default_limit_mw)
                    .is_some_and(|(mw, default)| mw > 0 && u64::from(mw) * 2 < u64::from(default))
            };
            let immediate = on_ac && below_half(gpu.enforced_limit_mw);
            // NVML SW_POWER_CAP (0x4) and HW_POWER_BRAKE_SLOWDOWN (0x80).
            let throttled = loaded
                && below_half(gpu.power_mw)
                && gpu.clock_event_reasons.is_some_and(|mask| mask & 0x84 != 0);
            // Health polls every two seconds; gaps cannot establish continuous throttling.
            if !throttled
                || self
                    .last
                    .is_none_or(|last| now.saturating_sub(last) > Duration::from_secs(5))
            {
                self.since = None;
            }
            self.last = Some(now);
            if !throttled {
                return immediate;
            }
            let since = *self.since.get_or_insert(now);
            immediate || now.saturating_sub(since) > Duration::from_secs(30)
        }
    }

    pub fn read() -> GpuReadings {
        static START: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
        static LOCK: Mutex<LowPowerLock> = Mutex::new(LowPowerLock {
            since: None,
            last: None,
        });
        let mut detector = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = Path::new("/");
        let mut gpu = read_with(root, sample);
        gpu.low_power_lock = detector.update(&gpu, crate::automatic::on_ac(root), START.elapsed());
        gpu
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        struct Tree(PathBuf);
        impl Tree {
            fn new() -> Self {
                let root = std::env::temp_dir().join(format!(
                    "openg15-gpu-{}-{:?}",
                    std::process::id(),
                    std::thread::current().id()
                ));
                fs::create_dir_all(&root).unwrap();
                Self(root)
            }
            fn device(&self, bdf: &str, state: &str) -> PathBuf {
                let path = self.0.join("sys/bus/pci/devices").join(bdf);
                fs::create_dir_all(path.join("power")).unwrap();
                fs::write(path.join("vendor"), "0x10de\n").unwrap();
                fs::write(path.join("class"), "0x030200\n").unwrap();
                let status = path.join("power/runtime_status");
                fs::write(&status, state).unwrap();
                status
            }
        }
        impl Drop for Tree {
            fn drop(&mut self) {
                fs::remove_dir_all(&self.0).unwrap();
            }
        }

        thread_local! {
            static CALLS: std::cell::RefCell<Vec<&'static str>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        fn record(call: &'static str) {
            CALLS.with_borrow_mut(|calls| calls.push(call));
        }

        struct FakeLibrary {
            memory_v2: bool,
        }
        impl Drop for FakeLibrary {
            fn drop(&mut self) {
                record("unload");
            }
        }
        impl Symbols for FakeLibrary {
            unsafe fn symbol<T: Copy>(&self, name: &CStr) -> Option<T> {
                let ptr = match name.to_bytes() {
                    b"nvmlInit_v2" => fake_init as Init as *const (),
                    b"nvmlShutdown" => fake_shutdown as Shutdown as *const (),
                    b"nvmlDeviceGetHandleByPciBusId_v2" => fake_handle as Handle as *const (),
                    b"nvmlDeviceGetPowerUsage" => fake_power as Value<u32> as *const (),
                    b"nvmlDeviceGetEnforcedPowerLimit" => fake_enforced as Value<u32> as *const (),
                    b"nvmlDeviceGetPowerManagementDefaultLimit" => {
                        fake_default as Value<u32> as *const ()
                    }
                    b"nvmlDeviceGetPowerManagementLimitConstraints" => {
                        fake_constraints as Constraints as *const ()
                    }
                    b"nvmlDeviceGetCurrentClocksEventReasons" => {
                        fake_reasons as Value<u64> as *const ()
                    }
                    b"nvmlDeviceGetClockInfo" => fake_clock as Clock as *const (),
                    b"nvmlDeviceGetMemoryInfo_v2" if self.memory_v2 => {
                        fake_memory_v2 as Value<MemoryV2> as *const ()
                    }
                    b"nvmlDeviceGetMemoryInfo" => fake_memory as Value<Memory> as *const (),
                    b"nvmlDeviceGetUtilizationRates" => {
                        fake_util as Value<Utilization> as *const ()
                    }
                    b"nvmlDeviceGetComputeRunningProcesses_v3" => {
                        fake_compute as Processes as *const ()
                    }
                    b"nvmlDeviceGetGraphicsRunningProcesses_v3" => {
                        fake_graphics as Processes as *const ()
                    }
                    _ => return None,
                };
                // SAFETY: the test maps each symbol to the corresponding C signature.
                Some(unsafe { std::mem::transmute_copy(&ptr) })
            }
        }
        unsafe extern "C" fn fake_init() -> i32 {
            record("init");
            SUCCESS
        }
        unsafe extern "C" fn fake_shutdown() -> i32 {
            record("shutdown");
            SUCCESS
        }
        unsafe extern "C" fn fake_handle(bdf: *const libc::c_char, out: *mut Device) -> i32 {
            record("handle");
            // SAFETY: Session passes a valid C string and output pointer.
            if unsafe { CStr::from_ptr(bdf) } != c"0000:01:00.0" {
                return 1;
            }
            unsafe { *out = ptr::dangling_mut::<u8>().cast() };
            SUCCESS
        }
        unsafe extern "C" fn fake_power(_: Device, out: *mut u32) -> i32 {
            record("power");
            // SAFETY: Session passes a writable u32.
            unsafe { *out = 18500 };
            SUCCESS
        }
        unsafe extern "C" fn fake_enforced(_: Device, out: *mut u32) -> i32 {
            record("enforced");
            unsafe { *out = 115000 };
            SUCCESS
        }
        unsafe extern "C" fn fake_default(_: Device, out: *mut u32) -> i32 {
            record("default");
            unsafe { *out = 115000 };
            SUCCESS
        }
        unsafe extern "C" fn fake_constraints(_: Device, min: *mut u32, max: *mut u32) -> i32 {
            record("constraints");
            unsafe {
                *min = 5000;
                *max = 140000;
            }
            SUCCESS
        }
        unsafe extern "C" fn fake_reasons(_: Device, out: *mut u64) -> i32 {
            record("reasons");
            unsafe { *out = 0x4 };
            SUCCESS
        }
        unsafe extern "C" fn fake_clock(_: Device, domain: u32, out: *mut u32) -> i32 {
            record("clock");
            // SAFETY: Session passes a writable u32.
            unsafe { *out = 1725 };
            i32::from(domain != 0)
        }
        unsafe extern "C" fn fake_memory(_: Device, out: *mut Memory) -> i32 {
            record("memory");
            // SAFETY: Session passes a writable Memory structure.
            unsafe {
                *out = Memory {
                    total: 8188 << 20,
                    used: 1620 << 20,
                    free: 6568 << 20,
                }
            };
            SUCCESS
        }
        unsafe extern "C" fn fake_memory_v2(_: Device, out: *mut MemoryV2) -> i32 {
            record("memory_v2");
            // SAFETY: Session passes an initialized and writable MemoryV2 structure.
            if unsafe { (*out).version } != MemoryV2::default().version {
                return 1;
            }
            unsafe {
                *out = MemoryV2 {
                    total: 8188 << 20,
                    used: 1240 << 20,
                    reserved: 380 << 20,
                    free: 6568 << 20,
                    ..Default::default()
                }
            };
            SUCCESS
        }
        unsafe extern "C" fn fake_util(_: Device, out: *mut Utilization) -> i32 {
            record("util");
            // SAFETY: Session passes a writable Utilization structure.
            unsafe {
                *out = Utilization {
                    gpu: 24,
                    memory: 12,
                }
            };
            SUCCESS
        }
        unsafe extern "C" fn fake_compute(
            _: Device,
            count: *mut u32,
            out: *mut ProcessInfo,
        ) -> i32 {
            record("compute");
            // SAFETY: Session passes at least one writable record and its capacity.
            unsafe {
                *count = 1;
                (*out).pid = 1;
            }
            SUCCESS
        }
        unsafe extern "C" fn fake_graphics(
            _: Device,
            count: *mut u32,
            out: *mut ProcessInfo,
        ) -> i32 {
            record("graphics");
            // SAFETY: Session passes at least one writable record and its capacity.
            unsafe {
                *count = 1;
                (*out).pid = 2;
            }
            SUCCESS
        }

        #[test]
        fn low_power_lock_requires_ac_and_a_low_limit_or_continuous_throttling() {
            let mut detector = LowPowerLock::default();
            let mut gpu = GpuReadings {
                state: GpuState::On,
                util: Some(90),
                default_limit_mw: Some(115000),
                enforced_limit_mw: Some(25000),
                power_mw: Some(25000),
                ..Default::default()
            };
            let mut update = |gpu: &GpuReadings, ac, seconds| {
                detector.update(gpu, ac, Duration::from_secs(seconds))
            };
            assert!(update(&gpu, Some(true), 0));
            assert!(!update(&gpu, Some(false), 1));
            assert!(!update(&gpu, None, 2));
            gpu.util = Some(0);
            assert!(update(&gpu, Some(true), 3)); // The reported cap is low even at idle.
            gpu.enforced_limit_mw = Some(57500);
            assert!(!update(&gpu, Some(true), 4)); // Exactly half is not below half.
            gpu.enforced_limit_mw = Some(115000);
            gpu.clock_event_reasons = Some(0x4);
            for second in 5..=36 {
                assert!(!update(&gpu, Some(true), second));
            }
            gpu.util = Some(90);
            gpu.clock_event_reasons = None;
            assert!(!update(&gpu, Some(true), 37));
            for reason in [0x4, 0x80] {
                gpu.clock_event_reasons = Some(reason);
                let base = if reason == 0x4 { 40 } else { 100 };
                for second in base..=base + 30 {
                    assert!(!update(&gpu, Some(true), second));
                }
                assert!(update(&gpu, Some(true), base + 31));
                assert!(!update(&gpu, Some(true), base + 40));
            }
            gpu.power_mw = Some(100000);
            assert!(!update(&gpu, Some(true), 142));
            gpu.power_mw = Some(25000);
            gpu.state = GpuState::Sleep;
            assert!(!update(&gpu, Some(true), 144));
            gpu.state = GpuState::On;
            gpu.default_limit_mw = None;
            assert!(!update(&gpu, Some(true), 146));
        }

        #[test]
        fn fake_nvml_reads_all_fields_and_releases_session() {
            let tree = Tree::new();
            let status = tree.device("0000:01:00.0", "active");
            for (pid, name) in [(1, "blender"), (2, "gamescope")] {
                let proc = tree.0.join("proc").join(pid.to_string());
                fs::create_dir_all(&proc).unwrap();
                fs::write(proc.join("comm"), format!("{name}\n")).unwrap();
            }
            let read = |memory_v2| {
                read_with(&tree.0, |root, guard, bdf| {
                    sample_with(root, guard, bdf, || {
                        record("load");
                        Some(FakeLibrary { memory_v2 })
                    })
                })
            };
            assert_eq!(
                read(true),
                GpuReadings {
                    state: GpuState::On,
                    power_mw: Some(18500),
                    enforced_limit_mw: Some(115000),
                    default_limit_mw: Some(115000),
                    max_limit_mw: Some(140000),
                    clock_event_reasons: Some(4),
                    clock_mhz: Some(1725),
                    vram: Some((1240, 8188)),
                    util: Some(24),
                    apps: Some(vec!["blender".into(), "gamescope".into()]),
                    apps_partial: false,
                    ..Default::default()
                }
            );
            assert_eq!(
                CALLS.with_borrow_mut(std::mem::take),
                [
                    "load",
                    "init",
                    "handle",
                    "power",
                    "enforced",
                    "default",
                    "constraints",
                    "reasons",
                    "clock",
                    "memory_v2",
                    "util",
                    "compute",
                    "graphics",
                    "shutdown",
                    "unload"
                ]
            );
            assert_eq!(read(false).vram, Some((1620, 8188)));
            assert!(CALLS.with_borrow_mut(std::mem::take).contains(&"memory"));

            // The app list alone is read only when the card has not slept since the last call.
            let total = status.with_file_name("runtime_suspended_time");
            let mut slept = None;
            let mut apps = |suspended_ms: &str| {
                fs::write(&total, suspended_ms).unwrap();
                apps_with(&tree.0, &mut slept, || {
                    record("load");
                    Some(FakeLibrary { memory_v2: true })
                })
            };
            let names = Some(vec!["blender".to_owned(), "gamescope".to_owned()]);
            assert_eq!(apps("500\n"), None);
            assert!(CALLS.with_borrow(Vec::is_empty));
            assert_eq!(apps("500\n"), names);
            assert_eq!(
                CALLS.with_borrow_mut(std::mem::take),
                [
                    "load", "init", "handle", "compute", "graphics", "shutdown", "unload"
                ]
            );
            assert_eq!(apps("900\n"), None);
            fs::write(&status, "suspended").unwrap();
            assert_eq!(apps("900\n"), None);
            fs::write(&status, "active").unwrap();
            assert_eq!(apps(""), None);
            assert!(CALLS.with_borrow(Vec::is_empty));
            assert_eq!(apps("900\n"), names);
            CALLS.with_borrow_mut(Vec::clear);

            fs::write(status, "suspended").unwrap();
            assert_eq!(read(true).state, GpuState::Sleep);
            assert!(CALLS.with_borrow(Vec::is_empty));
        }

        #[test]
        fn fake_nvml_is_never_opened_when_asleep_or_unknown() {
            let tree = Tree::new();
            let read = || read_with(&tree.0, |_, _, _| panic!("NVML must not be opened"));
            assert_eq!(read().state, GpuState::None);
            let status = tree.device("0000:01:00.0", "suspended\n");
            assert_eq!(read().state, GpuState::Sleep);
            for state in ["suspending", "resuming", "unsupported", ""] {
                fs::write(&status, state).unwrap();
                assert_eq!(read().state, GpuState::Unknown);
            }
            fs::remove_file(&status).unwrap();
            assert_eq!(read().state, GpuState::Unknown);
            tree.device("0000:01:00.0", "active");
            tree.device("0000:02:00.0", "suspended");
            assert_eq!(read().state, GpuState::Unknown);
        }

        #[test]
        fn fake_nvml_stops_queries_on_transition_and_clears_readings() {
            let tree = Tree::new();
            let status = tree.device("0000:01:00.0", "active");
            let calls = Cell::new(0);
            let readings = read_with(&tree.0, |_, guard, bdf| {
                assert_eq!(bdf, "0000:01:00.0");
                let query = || {
                    guard.call(|| {
                        calls.set(calls.get() + 1);
                        12000
                    })
                };
                let power_mw = query();
                fs::write(&status, "suspended").unwrap();
                assert_eq!(query(), None);
                Some(GpuReadings {
                    state: GpuState::On,
                    power_mw,
                    ..Default::default()
                })
            });
            assert_eq!(calls.get(), 1);
            assert_eq!(
                readings,
                GpuReadings {
                    state: GpuState::Sleep,
                    ..Default::default()
                }
            );
            fs::write(&status, "active").unwrap();
            let readings = read_with(&tree.0, |_, guard, _| {
                guard.call(|| GpuReadings {
                    state: GpuState::On,
                    power_mw: Some(12000),
                    ..Default::default()
                })
            });
            assert_eq!(readings.power_mw, Some(12000));
            assert_eq!(read_with(&tree.0, |_, _, _| None).state, GpuState::On);
        }

        #[test]
        fn app_names_merge_graphics_and_compute_without_paths_or_arguments() {
            let tree = Tree::new();
            for (pid, exe) in [
                (1, "/opt/my game"),
                (2, "/usr/bin/blender"),
                (3, "/other/blender"),
            ] {
                let dir = tree.0.join("proc").join(pid.to_string());
                fs::create_dir_all(&dir).unwrap();
                std::os::unix::fs::symlink(exe, dir.join("exe")).unwrap();
                fs::write(dir.join("cmdline"), "private arguments").unwrap();
            }
            assert_eq!(
                app_names(&tree.0, Some(vec![1, 2]), Some(vec![2, 3])),
                (Some(vec!["blender".into(), "my game".into()]), false)
            );
            assert_eq!(
                app_names(&tree.0, Some(vec![2, 4]), None),
                (Some(vec!["blender".into()]), true)
            );
            assert_eq!(app_names(&tree.0, None, None), (None, false));
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux::{apps_if_kept_awake, read};
