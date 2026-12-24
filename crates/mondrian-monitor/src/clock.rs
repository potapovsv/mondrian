use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockTime {
    pub timestamp: SystemTime,
    pub monotonic: Duration,
}

pub trait Clock: Send + Sync + 'static {
    fn now(&self) -> ClockTime;
}

#[derive(Debug)]
pub struct SystemClock {
    start: Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now(&self) -> ClockTime {
        ClockTime {
            timestamp: SystemTime::now(),
            monotonic: self.start.elapsed(),
        }
    }
}

#[derive(Debug)]
pub struct ManualClock {
    now: Mutex<ClockTime>,
}

impl ManualClock {
    pub fn new(start: SystemTime) -> Self {
        Self {
            now: Mutex::new(ClockTime {
                timestamp: start,
                monotonic: Duration::ZERO,
            }),
        }
    }

    pub fn advance(&self, duration: Duration) {
        let mut now = self.now.lock().unwrap_or_else(|error| error.into_inner());
        now.timestamp += duration;
        now.monotonic += duration;
    }

    pub fn set(&self, time: ClockTime) {
        *self.now.lock().unwrap_or_else(|error| error.into_inner()) = time;
    }
}

impl Default for ManualClock {
    fn default() -> Self {
        Self::new(SystemTime::UNIX_EPOCH)
    }
}

impl Clock for ManualClock {
    fn now(&self) -> ClockTime {
        *self.now.lock().unwrap_or_else(|error| error.into_inner())
    }
}
