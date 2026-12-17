/// Wall time is injected for cache/backoff tests. Process deadlines use monotonic Instant.
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> i64;
    /// Injected clocks can advance both timelines together or override this independently.
    fn monotonic_ms(&self) -> i64 {
        self.now_ms()
    }
}

pub struct SystemClock;
impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        crate::accounts::now_ms()
    }
    fn monotonic_ms(&self) -> i64 {
        use std::{sync::OnceLock, time::Instant};
        static START: OnceLock<Instant> = OnceLock::new();
        START
            .get_or_init(Instant::now)
            .elapsed()
            .as_millis()
            .min(i64::MAX as u128) as i64
    }
}
