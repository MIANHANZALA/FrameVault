pub mod gpu_monitor;
pub use gpu_monitor::{GpuMonitor, GpuTelemetry};

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
use windows::Win32::System::Threading::{
    CreateWaitableTimerExW, GetCurrentProcess, GetProcessTimes, SetWaitableTimer,
    WaitForSingleObject, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS,
};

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

/// High-resolution waitable timer wrapper using `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`.
/// Sleeps with sub-millisecond accuracy at ~0% CPU instead of continuous busy-spinning.
pub struct HiResWaiter {
    handle: Option<HANDLE>,
}

unsafe impl Send for HiResWaiter {}

impl Default for HiResWaiter {
    fn default() -> Self {
        Self::new()
    }
}

impl HiResWaiter {
    pub fn new() -> Self {
        let handle = unsafe {
            CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
            .ok()
        };
        Self { handle }
    }

    /// Sleeps for `duration_100ns` using the high-resolution waitable timer (relative wait).
    pub fn wait_100ns(&self, duration_100ns: u64) {
        if duration_100ns == 0 {
            return;
        }
        if let Some(h) = self.handle {
            // Negative value denotes relative time in 100-nanosecond intervals.
            let due_time = -(duration_100ns.min(i64::MAX as u64) as i64);
            unsafe {
                if SetWaitableTimer(h, &due_time, 0, None, None, false).is_ok() {
                    let _ = WaitForSingleObject(h, 20);
                    return;
                }
            }
        }
        let us = (duration_100ns / 10).max(1);
        if us >= 1000 {
            std::thread::sleep(std::time::Duration::from_micros(us));
        } else {
            std::thread::yield_now();
        }
    }
}

impl Drop for HiResWaiter {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    }
}

/// Result of checking wait time against the next frame deadline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaceWait {
    /// Target deadline reached — capture/encode immediately.
    Ready,
    /// More than ~2 ms remain; safe to block in DXGI `AcquireNextFrame(ms)`.
    DxgiWaitMs(u32),
    /// Sub-2 ms remain; already waited with high-res waitable timer / bounded micro-spin.
    WaitedPrecision,
}

/// Drift-free frame pacer anchored to exact `10_000_000 / fps` 100ns ticks.
/// Eliminates cumulative truncation drift at 120, 144, 165, and 240 FPS.
pub struct FramePacer {
    fps: u64,
    anchor_100ns: u64,
    frame_index: u64,
    waiter: HiResWaiter,
}

impl FramePacer {
    pub fn new(fps: u32, now_100ns: u64) -> Self {
        Self {
            fps: u64::from(fps.max(1)),
            anchor_100ns: now_100ns,
            frame_index: 0,
            waiter: HiResWaiter::new(),
        }
    }

    #[inline]
    pub fn interval_100ns(&self) -> u64 {
        10_000_000 / self.fps
    }

    #[inline]
    pub fn next_target_100ns(&self) -> u64 {
        self.anchor_100ns + (self.frame_index.saturating_mul(10_000_000)) / self.fps
    }

    pub fn reset(&mut self, now_100ns: u64) {
        self.anchor_100ns = now_100ns;
        self.frame_index = 0;
    }

    /// Waits without continuous CPU spinning until the next frame deadline approaches.
    /// Returns `DxgiWaitMs(ms)` when far enough away to wait in DXGI directly.
    pub fn pace(&self, clock: &QpcClock) -> PaceWait {
        let now = clock.elapsed_100ns();
        let target = self.next_target_100ns();
        if now >= target {
            return PaceWait::Ready;
        }
        let rem_100ns = target - now;
        if rem_100ns >= 20_000 {
            // >= 2.0 ms remaining: leave 1 ms headroom so we wake before the deadline.
            let ms = ((rem_100ns / 10_000).saturating_sub(1)).clamp(1, 6) as u32;
            return PaceWait::DxgiWaitMs(ms);
        }
        if rem_100ns >= 3_500 {
            // 0.35 ms – 2.0 ms remaining: sleep with high-resolution waitable timer (~0% CPU).
            self.waiter.wait_100ns(rem_100ns.saturating_sub(2_000));
            return PaceWait::WaitedPrecision;
        }
        // Final < 0.35 ms bounded micro-spin for exact 120/144/165/240 Hz frame cadence.
        while clock.elapsed_100ns() < target {
            std::hint::spin_loop();
        }
        PaceWait::Ready
    }

    /// Advances the frame schedule after emitting a frame.
    /// If stalled behind by more than 2 intervals, re-anchors to `now_100ns` and returns the
    /// number of missed frames (never silently hides stalls).
    pub fn advance(&mut self, now_100ns: u64) -> u64 {
        let target = self.next_target_100ns();
        let interval = self.interval_100ns().max(1);
        if now_100ns > target.saturating_add(interval * 2) {
            let missed = ((now_100ns - target) / interval).saturating_sub(1);
            self.anchor_100ns = now_100ns;
            self.frame_index = 1;
            missed
        } else {
            self.frame_index = self.frame_index.saturating_add(1);
            0
        }
    }
}

/// Shared lock-free capture/encode/latency counters.
#[derive(Debug, Default)]
pub struct PerfCounters {
    pub captured_frames: AtomicU64,
    pub encoded_frames: AtomicU64,
    pub dropped_frames: AtomicU64,
    pub duplicated_frames: AtomicU64,
    pub total_latency_us: AtomicU64,
    pub latency_samples: AtomicU64,
    pub max_latency_us: AtomicU64,
    pub bytes_written: AtomicU64,
}

impl PerfCounters {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn record_latency_us(&self, us: u64) {
        self.total_latency_us.fetch_add(us, Ordering::Relaxed);
        self.latency_samples.fetch_add(1, Ordering::Relaxed);
        let mut prev = self.max_latency_us.load(Ordering::Relaxed);
        while us > prev {
            match self.max_latency_us.compare_exchange_weak(
                prev,
                us,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(cur) => prev = cur,
            }
        }
    }

    pub fn avg_latency_ms(&self) -> f64 {
        let n = self.latency_samples.load(Ordering::Relaxed);
        if n == 0 {
            0.0
        } else {
            (self.total_latency_us.load(Ordering::Relaxed) as f64 / n as f64) / 1000.0
        }
    }

    pub fn max_latency_ms(&self) -> f64 {
        self.max_latency_us.load(Ordering::Relaxed) as f64 / 1000.0
    }

    pub fn reset(&self) {
        self.captured_frames.store(0, Ordering::Relaxed);
        self.encoded_frames.store(0, Ordering::Relaxed);
        self.dropped_frames.store(0, Ordering::Relaxed);
        self.duplicated_frames.store(0, Ordering::Relaxed);
        self.total_latency_us.store(0, Ordering::Relaxed);
        self.latency_samples.store(0, Ordering::Relaxed);
        self.max_latency_us.store(0, Ordering::Relaxed);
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

    #[test]
    fn frame_pacer_has_zero_cumulative_drift_at_240fps() {
        let mut pacer = FramePacer::new(240, 0);
        for i in 0..2400u64 {
            let expected = (i * 10_000_000) / 240;
            assert_eq!(pacer.next_target_100ns(), expected);
            let missed = pacer.advance(expected);
            assert_eq!(missed, 0);
        }
        // 2400 frames at 240 FPS == exactly 10.000 seconds (100_000_000 100ns ticks).
        assert_eq!(pacer.next_target_100ns(), 100_000_000);
    }

    #[test]
    fn frame_pacer_reanchors_and_reports_missed_frames_on_stall() {
        let mut pacer = FramePacer::new(240, 0);
        let interval = pacer.interval_100ns();
        let missed = pacer.advance(interval * 5);
        assert!(missed >= 3);
        assert!(pacer.next_target_100ns() > interval * 5);
    }
}
