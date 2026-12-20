pub mod gpu_monitor;
pub use gpu_monitor::{GpuMonitor, GpuTelemetry};

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::SystemInformation::GetSystemInfo;
use windows::Win32::System::SystemInformation::SYSTEM_INFO;
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

/// High-resolution monotonic clock backed by Windows QueryPerformanceCounter.
#[derive(Debug, Clone, Copy)]
pub struct QpcClock {
    freq: i64,
    start: i64,
}

impl Default for QpcClock {
    fn default() -> Self {
        Self::new()
    }
}

impl QpcClock {
    pub fn new() -> Self {
        let mut freq = 1i64;
        let mut start = 0i64;
        unsafe {
            let _ = QueryPerformanceFrequency(&mut freq);
            let _ = QueryPerformanceCounter(&mut start);
        }
        Self {
            freq: freq.max(1),
            start,
        }
    }

    #[inline]
    pub fn now_raw(&self) -> i64 {
        let mut now = 0i64;
        unsafe {
            let _ = QueryPerformanceCounter(&mut now);
        }
        now
    }

    /// Elapsed time since clock creation in 100-nanosecond ticks.
    #[inline]
    pub fn elapsed_100ns(&self) -> u64 {
        let delta = self.now_raw().saturating_sub(self.start) as u128;
        ((delta * 10_000_000) / self.freq as u128) as u64
    }

    /// Elapsed time since clock creation in microseconds.
    #[inline]
    pub fn elapsed_us(&self) -> u64 {
        let delta = self.now_raw().saturating_sub(self.start) as u128;
        ((delta * 1_000_000) / self.freq as u128) as u64
    }
}

/// RAII guard enabling 1 ms Windows scheduler timer resolution during active capture sessions.
/// Prevents Windows' default 15.6 ms sleep quantization from dropping frames at 60/120 FPS.
pub struct HighResTimerGuard;

impl HighResTimerGuard {
    pub fn acquire() -> Self {
        unsafe {
            let _ = timeBeginPeriod(1);
        }
        Self
    }
}

impl Drop for HighResTimerGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = timeEndPeriod(1);
        }
    }
}

/// Shared lock-free capture/encode counters.
#[derive(Debug, Default)]
pub struct PerfCounters {
    pub captured_frames: AtomicU64,
    pub encoded_frames: AtomicU64,
    pub dropped_frames: AtomicU64,
    pub bytes_written: AtomicU64,
}

impl PerfCounters {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn reset(&self) {
        self.captured_frames.store(0, Ordering::Relaxed);
        self.encoded_frames.store(0, Ordering::Relaxed);
        self.dropped_frames.store(0, Ordering::Relaxed);
        self.bytes_written.store(0, Ordering::Relaxed);
    }
}

/// Process resource usage snapshot.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessMetrics {
    pub working_set_mb: f64,
    pub cpu_percent: f64,
}

/// Samples current process RAM working set and CPU utilization without spawning threads.
pub struct ProcessSampler {
    last_proc_100ns: u64,
    last_wall_100ns: u64,
    num_cpus: f64,
    clock: QpcClock,
}

impl Default for ProcessSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessSampler {
    pub fn new() -> Self {
        let mut sys = SYSTEM_INFO::default();
        unsafe {
            GetSystemInfo(&mut sys);
        }
        let clock = QpcClock::new();
        Self {
            last_proc_100ns: current_process_cpu_100ns(),
            last_wall_100ns: clock.elapsed_100ns(),
            num_cpus: sys.dwNumberOfProcessors.max(1) as f64,
            clock,
        }
    }

    pub fn sample(&mut self) -> ProcessMetrics {
        let working_set_mb = current_working_set_bytes() as f64 / (1024.0 * 1024.0);
        let now_proc = current_process_cpu_100ns();
        let now_wall = self.clock.elapsed_100ns();
        let d_proc = now_proc.saturating_sub(self.last_proc_100ns);
        let d_wall = now_wall.saturating_sub(self.last_wall_100ns);
        let cpu_percent = if d_wall > 0 {
            ((d_proc as f64 / d_wall as f64) * 100.0 / self.num_cpus).clamp(0.0, 100.0)
        } else {
            0.0
        };
        self.last_proc_100ns = now_proc;
        self.last_wall_100ns = now_wall;
        ProcessMetrics {
            working_set_mb,
            cpu_percent,
        }
    }
}

pub fn current_working_set_bytes() -> usize {
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    unsafe {
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, cb).is_ok() {
            counters.WorkingSetSize
        } else {
            0
        }
    }
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

fn current_process_cpu_100ns() -> u64 {
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    unsafe {
        if GetProcessTimes(
            GetCurrentProcess(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
        .is_ok()
        {
            filetime_to_u64(kernel) + filetime_to_u64(user)
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_is_monotonic() {
        let clock = QpcClock::new();
        let a = clock.elapsed_us();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let b = clock.elapsed_us();
        assert!(b >= a);
    }

    #[test]
    fn working_set_is_nonzero() {
        let bytes = current_working_set_bytes();
        assert!(bytes > 0);
    }
}
