//! The Embassy-backed async clock.

use super::{AsyncClock, Clock, ticks};
use core::time::Duration;

/// An [`AsyncClock`] backed by [`embassy_time`]'s tick clock and timer.
///
/// Both [`embassy_time::Instant`] and [`embassy_time::Timer`] use the linked
/// time driver. Waits round up to whole ticks and deadlines saturate at
/// the last representable tick.
/// This crate selects no driver: the application links one, as
/// embassy requires (on a host, enable `embassy-time`'s `std` feature).
#[derive(Debug, Clone, Copy)]
pub struct EmbassyClock {
    origin: embassy_time::Instant,
}

impl EmbassyClock {
    /// Creates a clock anchored at the current embassy instant.
    #[must_use]
    pub fn new() -> Self {
        Self {
            origin: embassy_time::Instant::now(),
        }
    }
}

impl Default for EmbassyClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for EmbassyClock {
    fn now(&self) -> Duration {
        ticks::elapsed(self.origin.elapsed().as_ticks(), embassy_time::TICK_HZ)
    }
}

impl AsyncClock for EmbassyClock {
    type Wait = embassy_time::Timer;

    fn wait_async(&self, dur: Duration) -> Self::Wait {
        let deadline = embassy_time::Instant::now().saturating_add(to_embassy_duration(dur));
        embassy_time::Timer::at(deadline)
    }
}

fn to_embassy_duration(dur: Duration) -> embassy_time::Duration {
    embassy_time::Duration::from_ticks(ticks::for_wait(dur, embassy_time::TICK_HZ))
}

#[cfg(test)]
mod tests {
    use super::to_embassy_duration;
    use core::time::Duration;

    const ARBITRARY_MICROS: u64 = 1_500;

    #[test]
    fn positive_fraction_after_a_whole_second_needs_another_tick() {
        let requested = Duration::new(1, 1);
        assert!(to_embassy_duration(requested).as_ticks() > embassy_time::TICK_HZ);
    }

    #[test]
    fn to_embassy_duration_preserves_micros() {
        assert_eq!(
            to_embassy_duration(Duration::from_micros(ARBITRARY_MICROS)),
            embassy_time::Duration::from_micros(ARBITRARY_MICROS)
        );
    }

    /// Embassy counts ticks in a `u64`; larger core durations must clamp to
    /// Embassy's maximum rather than truncate or panic. (Regression: clamping
    /// *microseconds* to `u64::MAX` still panicked, because Embassy's
    /// `from_micros` ceiling-division overflows at that input.)
    #[test]
    fn to_embassy_duration_saturates_at_embassy_max() {
        assert_eq!(
            to_embassy_duration(Duration::MAX),
            embassy_time::Duration::MAX
        );
    }

    proptest::proptest! {
        /// The conversion is total: no core `Duration` may panic it, at any
        /// tick rate. (The regression above lived exactly at this edge.)
        #[test]
        fn to_embassy_duration_never_panics(secs in proptest::prelude::any::<u64>(), nanos in 0..1_000_000_000_u32) {
            let _ = to_embassy_duration(Duration::new(secs, nanos));
        }
    }
}
