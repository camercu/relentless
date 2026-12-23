//! The `gloo-timers`-backed async clock (wasm32 only).

use super::{AsyncClock, Clock, ticks};
use core::time::Duration;

/// An [`AsyncClock`] pairing `gloo-timers` waits with a caller-supplied `now`
/// source (wasm32 only).
///
/// Wasm has no `std::time::Instant`, so the monotonic reader must be supplied
/// explicitly — e.g. a closure over a `web_sys` `Performance` handle whose
/// `performance.now()` reading is converted to a [`Duration`]. The supplied
/// function must be monotonically non-decreasing and must observe real time
/// passing during the `gloo` waits, or `timeout`/`stop::elapsed` will
/// misbehave. Waits round up to whole milliseconds, capped at `i32::MAX` ms.
#[derive(Debug, Clone, Copy)]
pub struct GlooClock<F = fn() -> Duration> {
    now: F,
}

impl<F: Fn() -> Duration> GlooClock<F> {
    /// Creates a clock waiting through `gloo-timers` and reading `now` —
    /// any `Fn() -> Duration`, including closures capturing state.
    #[must_use]
    pub fn with_now(now: F) -> Self {
        Self { now }
    }
}

impl<F: Fn() -> Duration> Clock for GlooClock<F> {
    fn now(&self) -> Duration {
        (self.now)()
    }
}

impl<F: Fn() -> Duration> AsyncClock for GlooClock<F> {
    type Wait = gloo_timers::future::TimeoutFuture;

    fn wait_async(&self, dur: Duration) -> Self::Wait {
        gloo_timers::future::TimeoutFuture::new(timeout_millis(dur))
    }
}

// Values above i32::MAX reach JS setTimeout as negative delays, which can
// fire immediately. Round up to milliseconds before applying that ceiling.
fn timeout_millis(dur: Duration) -> u32 {
    const MILLIS_PER_SECOND: u64 = 1_000;
    const MAX_TIMEOUT_MILLIS: u64 = i32::MAX as u64;
    ticks::for_wait(dur, MILLIS_PER_SECOND).min(MAX_TIMEOUT_MILLIS) as u32
}

#[cfg(test)]
mod tests {
    use super::{Clock, GlooClock, timeout_millis};
    use core::cell::Cell;
    use core::time::Duration;

    #[test]
    fn reads_the_supplied_clock_on_each_call() {
        let now = Cell::new(Duration::ZERO);
        let clock = GlooClock::with_now(|| now.get());
        assert_eq!(clock.now(), Duration::ZERO);
        now.set(Duration::from_millis(1));
        assert_eq!(clock.now(), now.get());
    }

    #[test]
    fn rounds_partial_milliseconds_up_and_caps_at_the_js_limit() {
        assert_eq!(timeout_millis(Duration::ZERO), 0);
        assert_eq!(timeout_millis(Duration::from_nanos(1)), 1);
        assert_eq!(timeout_millis(Duration::from_millis(1)), 1);
        assert_eq!(timeout_millis(Duration::from_nanos(1_000_001)), 2);
        assert_eq!(timeout_millis(Duration::MAX), i32::MAX as u32);
    }
}
