//! Cross-platform monotonic clock and async sleep helpers (native `tokio` + browser `gloo-timers`).

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    static EPOCH: OnceLock<Instant> = OnceLock::new();

    pub fn now_ms() -> f64 {
        EPOCH.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0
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

    pub async fn sleep_ms(ms: u32) {
        gloo_timers::future::TimeoutFuture::new(ms).await;
    }
}

pub use imp::{now_ms, sleep_ms};
