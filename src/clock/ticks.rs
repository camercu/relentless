//! Conversions for timers that count whole ticks.

use core::time::Duration;

const NANOS_PER_SECOND: u128 = 1_000_000_000;

/// Round once, after scaling, so a positive delay never becomes zero.
pub(super) fn for_wait(duration: Duration, hz: u64) -> u64 {
    let ticks = duration
        .as_nanos()
        .saturating_mul(u128::from(hz))
        .div_ceil(NANOS_PER_SECOND);
    u64::try_from(ticks).unwrap_or(u64::MAX)
}

/// Split off whole seconds so even the last tick fits at a slow tick rate.
#[cfg(any(test, feature = "embassy-clock"))]
pub(super) fn elapsed(ticks: u64, hz: u64) -> Duration {
    let nanos = u128::from(ticks % hz) * NANOS_PER_SECOND / u128::from(hz);
    Duration::new(ticks / hz, nanos as u32)
}

#[cfg(test)]
mod tests {
    use super::{elapsed, for_wait};
    use core::time::Duration;

    const MILLIS_PER_SECOND: u64 = 1_000;

    #[test]
    fn millisecond_timers_round_up_only_partial_ticks() {
        assert_eq!(for_wait(Duration::ZERO, MILLIS_PER_SECOND), 0);
        assert_eq!(for_wait(Duration::from_nanos(1), MILLIS_PER_SECOND), 1);
        assert_eq!(for_wait(Duration::from_millis(1), MILLIS_PER_SECOND), 1);
        assert_eq!(
            for_wait(Duration::from_nanos(1_000_001), MILLIS_PER_SECOND),
            2
        );
        assert_eq!(for_wait(Duration::MAX, MILLIS_PER_SECOND), u64::MAX);
    }

    #[test]
    fn elapsed_preserves_submicrosecond_ticks_and_large_second_counts() {
        const TWO_MHZ: u64 = 2_000_000;
        assert_eq!(elapsed(TWO_MHZ + 1, TWO_MHZ), Duration::new(1, 500));
        assert_eq!(elapsed(u64::MAX, 1), Duration::from_secs(u64::MAX));
    }
}
