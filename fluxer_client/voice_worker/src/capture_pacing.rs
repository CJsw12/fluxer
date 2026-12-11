//! Screen-capture pacing helpers (core98): a deadline-based frame clock with a high-resolution
//! sleep, the capture thread priority and the optional per-second stats line.
//!
//! `std::thread::sleep` on Windows wakes on the system timer tick (about 15.6 ms), so a 33 ms
//! interval became 31 or 47 ms and 60 fps could never be reached. A high-resolution waitable timer
//! (Windows 10 1803+) wakes within about 0.5 ms; without it the clock falls back to `sleep`.

use std::time::{Duration, Instant};

/// Sleeps until absolute deadlines so capture time does not push every later frame back.
pub struct FrameClock {
    interval: Duration,
    next: Instant,
    #[cfg(windows)]
    timer: Option<precise::Timer>,
}

impl FrameClock {
    pub fn new(interval: Duration) -> Self {
        Self {
            interval,
            next: Instant::now() + interval,
            #[cfg(windows)]
            timer: precise::Timer::new(),
        }
    }

    /// Waits for the next frame slot. A late frame resets the schedule instead of bursting.
    pub fn wait_next(&mut self) {
        let now = Instant::now();
        if let Some(remaining) = self.next.checked_duration_since(now) {
            self.sleep(remaining);
            self.next += self.interval;
        } else {
            self.next = now + self.interval;
        }
    }

    fn sleep(&self, remaining: Duration) {
        #[cfg(windows)]
        if let Some(timer) = &self.timer {
            timer.sleep(remaining);
            return;
        }
        std::thread::sleep(remaining);
    }
}

/// Raises the calling capture thread above normal so a busy game or encoder cannot starve it.
pub fn raise_capture_thread_priority() {
    #[cfg(windows)]
    precise::raise_current_thread();
}

/// Marks the whole worker above normal while a screen share runs (`false` restores normal).
pub fn set_share_process_priority(active: bool) {
    #[cfg(windows)]
    precise::set_process_priority(active);
    #[cfg(not(windows))]
    let _ = active;
}

/// Per-second capture stats, printed to stderr when `FLUXER_SHARE_STATS` is set.
pub struct CaptureStats {
    enabled: bool,
    window_start: Instant,
    frames: u32,
    convert_us: u64,
    push_us: u64,
    max_frame_us: u64,
    skipped: u32,
}

impl CaptureStats {
    pub fn new() -> Self {
        Self {
            enabled: std::env::var_os("FLUXER_SHARE_STATS").is_some(),
            window_start: Instant::now(),
            frames: 0,
            convert_us: 0,
            push_us: 0,
            max_frame_us: 0,
            skipped: 0,
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn record_frame(&mut self, convert: Duration, push: Duration) {
        self.frames += 1;
        self.convert_us += convert.as_micros() as u64;
        self.push_us += push.as_micros() as u64;
        self.max_frame_us = self.max_frame_us.max((convert + push).as_micros() as u64);
    }

    pub fn record_skip(&mut self) {
        self.skipped += 1;
    }

    /// Emits and resets the window once it is at least 5 s old.
    pub fn flush_if_due(&mut self) {
        if !self.enabled || self.window_start.elapsed() < Duration::from_secs(5) {
            return;
        }
        let secs = self.window_start.elapsed().as_secs_f64();
        let frames = self.frames.max(1);
        eprintln!(
            "share_stats: fps={:.1} skipped={} convert_ms_avg={:.2} push_ms_avg={:.2} frame_ms_max={:.2}",
            f64::from(self.frames) / secs,
            self.skipped,
            self.convert_us as f64 / 1000.0 / f64::from(frames),
            self.push_us as f64 / 1000.0 / f64::from(frames),
            self.max_frame_us as f64 / 1000.0,
        );
        *self = Self {
            enabled: true,
            window_start: Instant::now(),
            frames: 0,
            convert_us: 0,
            push_us: 0,
            max_frame_us: 0,
            skipped: 0,
        };
    }
}

#[cfg(windows)]
mod precise {
    use std::time::Duration;

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Threading::{
        ABOVE_NORMAL_PRIORITY_CLASS, CreateWaitableTimerExW, GetCurrentProcess, GetCurrentThread,
        INFINITE, NORMAL_PRIORITY_CLASS, SetPriorityClass, SetThreadPriority, SetWaitableTimer,
        THREAD_PRIORITY_ABOVE_NORMAL, WaitForSingleObject,
    };
    use windows::core::PCWSTR;

    const CREATE_WAITABLE_TIMER_HIGH_RESOLUTION: u32 = 0x0000_0002;
    const TIMER_ALL_ACCESS: u32 = 0x001F_0003;

    pub struct Timer(HANDLE);

    // The handle is only used from the capture thread that owns the clock.
    unsafe impl Send for Timer {}

    impl Timer {
        pub fn new() -> Option<Self> {
            // SAFETY: plain Win32 call; a failure (old Windows) returns Err and falls back to sleep.
            let handle = unsafe {
                CreateWaitableTimerExW(
                    None,
                    PCWSTR::null(),
                    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                    TIMER_ALL_ACCESS,
                )
            }
            .ok()?;
            Some(Self(handle))
        }

        pub fn sleep(&self, remaining: Duration) {
            // Negative due time = relative, in 100 ns units.
            let due = -i64::try_from(remaining.as_nanos() / 100).unwrap_or(i64::MAX);
            // SAFETY: the handle is a live waitable timer owned by `self`.
            unsafe {
                if SetWaitableTimer(self.0, &due, 0, None, None, false).is_ok() {
                    WaitForSingleObject(self.0, INFINITE);
                } else {
                    std::thread::sleep(remaining);
                }
            }
        }
    }

    impl Drop for Timer {
        fn drop(&mut self) {
            // SAFETY: closes the handle created in `new` exactly once.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    pub fn raise_current_thread() {
        // SAFETY: adjusts only the calling thread's priority.
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
        }
    }

    pub fn set_process_priority(active: bool) {
        let class = if active { ABOVE_NORMAL_PRIORITY_CLASS } else { NORMAL_PRIORITY_CLASS };
        // SAFETY: adjusts only this process's priority class.
        unsafe {
            let _ = SetPriorityClass(GetCurrentProcess(), class);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_clock_holds_the_interval_without_drifting() {
        let mut clock = FrameClock::new(Duration::from_millis(10));
        let start = Instant::now();
        for _ in 0..10 {
            clock.wait_next();
        }
        let took = start.elapsed();
        assert!(took >= Duration::from_millis(95), "ran too fast: {took:?}");
        assert!(took < Duration::from_millis(250), "drifted: {took:?}");
    }

    #[test]
    fn frame_clock_does_not_burst_after_a_late_frame() {
        let mut clock = FrameClock::new(Duration::from_millis(20));
        std::thread::sleep(Duration::from_millis(100));
        let start = Instant::now();
        clock.wait_next();
        clock.wait_next();
        assert!(start.elapsed() >= Duration::from_millis(15), "late frame must reschedule, not burst");
    }
}
