//! Lightweight background NVIDIA GPU telemetry monitor.
//!
//! Uses dynamically loaded `nvml.dll` (zero `nvidia-smi` process spawning) for overall GPU,
//! NVENC encode, video decode, and dedicated VRAM metrics, plus Windows PDH
//! `\GPU Engine(*engtype_3D)\Utilization Percentage` counters filtered to the NVIDIA
//! adapter LUID (so Optimus Intel UHD 3D activity is never mixed in) and split into total
//! vs FrameVault-process usage.

use libloading::Library;
use std::ffi::{c_char, c_void, CStr};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::LUID;

const NVML_SUCCESS: i32 = 0;
const STALE_AFTER: Duration = Duration::from_secs(5);
const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NvmlUtilization {
    gpu: u32,
    memory: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NvmlMemory {
    total: u64,
    free: u64,
    used: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PdhFmtCountervalueDouble {
    c_status: u32,
    double_value: f64,
}

#[repr(C)]
struct PdhFmtCountervalueItemW {
    sz_name: *mut u16,
    fmt_value: PdhFmtCountervalueDouble,
}

type NvmlDevice = *mut c_void;
type FnNvmlInitV2 = unsafe extern "C" fn() -> i32;
type FnNvmlShutdown = unsafe extern "C" fn() -> i32;
type FnNvmlDeviceGetHandleByIndexV2 = unsafe extern "C" fn(u32, *mut NvmlDevice) -> i32;
type FnNvmlDeviceGetName = unsafe extern "C" fn(NvmlDevice, *mut c_char, u32) -> i32;
type FnNvmlDeviceGetUtilizationRates =
    unsafe extern "C" fn(NvmlDevice, *mut NvmlUtilization) -> i32;
type FnNvmlDeviceGetEncoderUtilization =
    unsafe extern "C" fn(NvmlDevice, *mut u32, *mut u32) -> i32;
type FnNvmlDeviceGetDecoderUtilization =
    unsafe extern "C" fn(NvmlDevice, *mut u32, *mut u32) -> i32;
type FnNvmlDeviceGetMemoryInfo = unsafe extern "C" fn(NvmlDevice, *mut NvmlMemory) -> i32;

type PdhHandle = *mut c_void;
type FnPdhOpenQueryW = unsafe extern "system" fn(*const u16, usize, *mut PdhHandle) -> u32;
type FnPdhAddEnglishCounterW =
    unsafe extern "system" fn(PdhHandle, *const u16, usize, *mut PdhHandle) -> u32;
type FnPdhCollectQueryData = unsafe extern "system" fn(PdhHandle) -> u32;
type FnPdhGetFormattedCounterArrayW =
    unsafe extern "system" fn(PdhHandle, u32, *mut u32, *mut u32, *mut u8) -> u32;
type FnPdhCloseQuery = unsafe extern "system" fn(PdhHandle) -> u32;

const PDH_FMT_DOUBLE: u32 = 0x0000_0200;
const PDH_MORE_DATA: u32 = 0x8000_07D2;

/// Latest GPU telemetry snapshot. Unsupported or unavailable metrics are `None` (rendered as `N/A`).
#[derive(Debug, Clone, Default)]
pub struct GpuTelemetry {
    pub gpu_name: Option<String>,
    pub gpu_total_pct: Option<u32>,
    pub gpu_3d_total_pct: Option<f64>,
    pub gpu_3d_app_pct: Option<f64>,
    pub encode_pct: Option<u32>,
    pub decode_pct: Option<u32>,
    pub vram_used_mb: Option<u64>,
    pub vram_total_mb: Option<u64>,
    pub nvml_available: bool,
    pub updated_at: Option<Instant>,
}

impl GpuTelemetry {
    pub fn is_stale(&self) -> bool {
        match self.updated_at {
            Some(t) => t.elapsed() > STALE_AFTER,
            None => true,
        }
    }

    pub fn compact_name(&self) -> String {
        match &self.gpu_name {
            Some(name) => name
                .trim_start_matches("NVIDIA GeForce ")
                .trim_start_matches("NVIDIA ")
                .to_string(),
            None => "NVIDIA GPU (N/A)".to_string(),
        }
    }
}

struct NvmlClient {
    _lib: Library,
    device: NvmlDevice,
    gpu_name: Option<String>,
    fn_shutdown: FnNvmlShutdown,
    fn_util_rates: Option<FnNvmlDeviceGetUtilizationRates>,
    fn_enc_util: Option<FnNvmlDeviceGetEncoderUtilization>,
    fn_dec_util: Option<FnNvmlDeviceGetDecoderUtilization>,
    fn_mem_info: Option<FnNvmlDeviceGetMemoryInfo>,
}

impl NvmlClient {
    fn open() -> Option<Self> {
        let lib = unsafe {
            Library::new("nvml.dll")
                .or_else(|_| Library::new(r"C:\Program Files\NVIDIA Corporation\NVSMI\nvml.dll"))
                .ok()?
        };
        unsafe {
            let fn_init: FnNvmlInitV2 = *lib.get::<FnNvmlInitV2>(b"nvmlInit_v2\0").ok()?;
            let fn_shutdown: FnNvmlShutdown = *lib.get::<FnNvmlShutdown>(b"nvmlShutdown\0").ok()?;
            if fn_init() != NVML_SUCCESS {
                return None;
            }
            let fn_get_handle: FnNvmlDeviceGetHandleByIndexV2 =
                match lib.get(b"nvmlDeviceGetHandleByIndex_v2\0") {
                    Ok(s) => *s,
                    Err(_) => {
                        let _ = fn_shutdown();
                        return None;
                    }
                };
            let mut device: NvmlDevice = std::ptr::null_mut();
            if fn_get_handle(0, &mut device) != NVML_SUCCESS || device.is_null() {
                let _ = fn_shutdown();
                return None;
            }

            let gpu_name = lib
                .get::<FnNvmlDeviceGetName>(b"nvmlDeviceGetName\0")
                .ok()
                .and_then(|f| {
                    let mut buf = [0i8; 96];
                    if f(device, buf.as_mut_ptr(), buf.len() as u32) == NVML_SUCCESS {
                        Some(CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned())
                    } else {
                        None
                    }
                });

            let fn_util_rates = lib
                .get::<FnNvmlDeviceGetUtilizationRates>(b"nvmlDeviceGetUtilizationRates\0")
                .ok()
                .map(|s| *s);
            let fn_enc_util = lib
                .get::<FnNvmlDeviceGetEncoderUtilization>(b"nvmlDeviceGetEncoderUtilization\0")
                .ok()
                .map(|s| *s);
            let fn_dec_util = lib
                .get::<FnNvmlDeviceGetDecoderUtilization>(b"nvmlDeviceGetDecoderUtilization\0")
                .ok()
                .map(|s| *s);
            let fn_mem_info = lib
                .get::<FnNvmlDeviceGetMemoryInfo>(b"nvmlDeviceGetMemoryInfo\0")
                .ok()
                .map(|s| *s);

            Some(Self {
                _lib: lib,
                device,
                gpu_name,
                fn_shutdown,
                fn_util_rates,
                fn_enc_util,
                fn_dec_util,
                fn_mem_info,
            })
        }
    }

    fn sample(&self, out: &mut GpuTelemetry) {
        out.nvml_available = true;
        out.gpu_name = self.gpu_name.clone();
        unsafe {
            out.gpu_total_pct = self.fn_util_rates.and_then(|f| {
                let mut u = NvmlUtilization::default();
                if f(self.device, &mut u) == NVML_SUCCESS {
                    Some(u.gpu.min(100))
                } else {
                    None
                }
            });
            out.encode_pct = self.fn_enc_util.and_then(|f| {
                let mut util = 0u32;
                let mut period = 0u32;
                if f(self.device, &mut util, &mut period) == NVML_SUCCESS {
                    Some(util.min(100))
                } else {
                    None
                }
            });
            out.decode_pct = self.fn_dec_util.and_then(|f| {
                let mut util = 0u32;
                let mut period = 0u32;
                if f(self.device, &mut util, &mut period) == NVML_SUCCESS {
                    Some(util.min(100))
                } else {
                    None
                }
            });
            if let Some(f) = self.fn_mem_info {
                let mut mem = NvmlMemory::default();
                if f(self.device, &mut mem) == NVML_SUCCESS {
                    out.vram_used_mb = Some(mem.used / (1024 * 1024));
                    out.vram_total_mb = Some(mem.total / (1024 * 1024));
                } else {
                    out.vram_used_mb = None;
                    out.vram_total_mb = None;
                }
            }
        }
    }
}

impl Drop for NvmlClient {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.fn_shutdown)();
        }
    }
}

struct PdhGpu3dClient {
    _lib: Library,
    query: PdhHandle,
    counter: PdhHandle,
    fn_collect: FnPdhCollectQueryData,
    fn_get_array: FnPdhGetFormattedCounterArrayW,
    fn_close: FnPdhCloseQuery,
    luid_token: String,
    pid_token: String,
    scratch: Vec<u8>,
}

impl PdhGpu3dClient {
    fn open(nvidia_luid: Option<LUID>) -> Option<Self> {
        let lib = unsafe { Library::new("pdh.dll").ok()? };
        unsafe {
            let fn_open: FnPdhOpenQueryW = *lib.get::<FnPdhOpenQueryW>(b"PdhOpenQueryW\0").ok()?;
            let fn_add: FnPdhAddEnglishCounterW = *lib
                .get::<FnPdhAddEnglishCounterW>(b"PdhAddEnglishCounterW\0")
                .ok()?;
            let fn_collect: FnPdhCollectQueryData = *lib
                .get::<FnPdhCollectQueryData>(b"PdhCollectQueryData\0")
                .ok()?;
            let fn_get_array: FnPdhGetFormattedCounterArrayW = *lib
                .get::<FnPdhGetFormattedCounterArrayW>(b"PdhGetFormattedCounterArrayW\0")
                .ok()?;
            let fn_close: FnPdhCloseQuery = *lib.get::<FnPdhCloseQuery>(b"PdhCloseQuery\0").ok()?;

            let mut query: PdhHandle = std::ptr::null_mut();
            if fn_open(std::ptr::null(), 0, &mut query) != 0 || query.is_null() {
                return None;
            }
            let path: Vec<u16> = r"\GPU Engine(*engtype_3D)\Utilization Percentage"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut counter: PdhHandle = std::ptr::null_mut();
            if fn_add(query, path.as_ptr(), 0, &mut counter) != 0 || counter.is_null() {
                let _ = fn_close(query);
                return None;
            }
            // Prime baseline sample for rate counters.
            let _ = fn_collect(query);

            let luid_token = nvidia_luid
                .map(|l| format!("luid_0x{:08x}_0x{:08x}", l.HighPart, l.LowPart))
                .unwrap_or_default();
            let pid_token = format!("pid_{}_", std::process::id());

            Some(Self {
                _lib: lib,
                query,
                counter,
                fn_collect,
                fn_get_array,
                fn_close,
                luid_token,
                pid_token,
                scratch: vec![0u8; 64 * 1024],
            })
        }
    }

    fn sample(&mut self) -> (Option<f64>, Option<f64>) {
        unsafe {
            if (self.fn_collect)(self.query) != 0 {
                return (None, None);
            }
            let mut buf_size = self.scratch.len() as u32;
            let mut item_count = 0u32;
            let mut status = (self.fn_get_array)(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut buf_size,
                &mut item_count,
                self.scratch.as_mut_ptr(),
            );
            if status == PDH_MORE_DATA {
                self.scratch.resize(buf_size as usize + 4096, 0);
                buf_size = self.scratch.len() as u32;
                status = (self.fn_get_array)(
                    self.counter,
                    PDH_FMT_DOUBLE,
                    &mut buf_size,
                    &mut item_count,
                    self.scratch.as_mut_ptr(),
                );
            }
            if status != 0 || item_count == 0 {
                return (None, None);
            }

            let items = std::slice::from_raw_parts(
                self.scratch.as_ptr() as *const PdhFmtCountervalueItemW,
                item_count as usize,
            );
            let mut total = 0.0f64;
            let mut app = 0.0f64;
            let mut matched_any = false;
            for item in items {
                if item.sz_name.is_null() {
                    continue;
                }
                let mut len = 0usize;
                while *item.sz_name.add(len) != 0 {
                    len += 1;
                }
                let name = String::from_utf16_lossy(std::slice::from_raw_parts(item.sz_name, len))
                    .to_ascii_lowercase();
                if !self.luid_token.is_empty() && !name.contains(&self.luid_token) {
                    continue;
                }
                matched_any = true;
                let v = item.fmt_value.double_value;
                if v.is_finite() && v > 0.0 {
                    total += v;
                    if name.contains(&self.pid_token) {
                        app += v;
                    }
                }
            }
            if !matched_any {
                return (None, None);
            }
            (Some(total.clamp(0.0, 100.0)), Some(app.clamp(0.0, 100.0)))
        }
    }
}

impl Drop for PdhGpu3dClient {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.fn_close)(self.query);
        }
    }
}

/// Non-blocking background GPU telemetry monitor updating approximately once per second.
pub struct GpuMonitor {
    shared: Arc<Mutex<GpuTelemetry>>,
    stop: Arc<(Mutex<bool>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl GpuMonitor {
    pub fn start(nvidia_luid: Option<LUID>) -> Self {
        let shared = Arc::new(Mutex::new(GpuTelemetry::default()));
        let stop = Arc::new((Mutex::new(false), Condvar::new()));

        let sh = Arc::clone(&shared);
        let st = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("fv-gpu-monitor".into())
            .spawn(move || {
                let mut nvml = NvmlClient::open();
                let mut pdh = PdhGpu3dClient::open(nvidia_luid);

                loop {
                    let mut snap = GpuTelemetry::default();
                    if let Some(ref client) = nvml {
                        client.sample(&mut snap);
                    } else {
                        nvml = NvmlClient::open();
                    }
                    if let Some(ref mut p) = pdh {
                        let (t3d, a3d) = p.sample();
                        snap.gpu_3d_total_pct = t3d;
                        snap.gpu_3d_app_pct = a3d;
                    }
                    snap.updated_at = Some(Instant::now());

                    if let Ok(mut guard) = sh.lock() {
                        *guard = snap;
                    }

                    let (lock, cvar) = &*st;
                    if let Ok(guard) = lock.lock() {
                        let (guard, _) = cvar
                            .wait_timeout_while(guard, SAMPLE_INTERVAL, |stopped| !*stopped)
                            .unwrap_or_else(|e| e.into_inner());
                        if *guard {
                            break;
                        }
                    } else {
                        break;
                    }
                }
            })
            .ok();

        Self {
            shared,
            stop,
            thread,
        }
    }

    /// Returns the latest telemetry snapshot without blocking the UI or capture thread.
    pub fn snapshot(&self) -> GpuTelemetry {
        self.shared.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

impl Drop for GpuMonitor {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.stop;
        if let Ok(mut guard) = lock.lock() {
            *guard = true;
            cvar.notify_all();
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}
