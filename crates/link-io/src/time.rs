//! Cross-platform monotonic clock, wall clock and async sleep helpers (native `tokio` + browser `gloo-timers`).

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use std::sync::OnceLock;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    static EPOCH: OnceLock<Instant> = OnceLock::new();

    /// Monotonic milliseconds since first use (for intervals only).
    pub fn now_ms() -> f64 {
        EPOCH.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0
    }

    /// Wall-clock milliseconds since the Unix epoch (for timestamps kept across sessions).
    pub fn unix_ms() -> f64 {
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64() * 1000.0)
    }

    pub async fn sleep_ms(ms: u32) {
        tokio::time::sleep(Duration::from_millis(ms as u64)).await;
    }
}

#[cfg(target_arch = "wasm32")]
mod imp {
    pub fn now_ms() -> f64 {
        js_sys::Date::now()
    }

    pub fn unix_ms() -> f64 {
        js_sys::Date::now()
    }

    pub async fn sleep_ms(ms: u32) {
        gloo_timers::future::TimeoutFuture::new(ms).await;
    }
}

pub use imp::{now_ms, sleep_ms, unix_ms};
