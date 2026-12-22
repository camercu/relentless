use crate::state::RetryState;
use core::time::Duration;

use super::Wait;

/// A wait strategy that returns the same duration on every attempt.
///
/// Created by [`fixed`].
///
/// # Examples
///
/// ```
/// use relentless::wait;
/// use relentless::Wait;
/// use core::time::Duration;
///
/// let w = wait::fixed(Duration::from_millis(100));
/// # let state = relentless::RetryState::for_attempt(1);
/// assert_eq!(w.next_wait(&state), Duration::from_millis(100));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaitFixed {
    duration: Duration,
}

/// Creates a wait strategy that waits a fixed duration between attempts.
#[must_use]
pub const fn fixed(dur: Duration) -> WaitFixed {
    WaitFixed { duration: dur }
}

impl Wait for WaitFixed {
    fn next_wait(&self, _state: &RetryState) -> Duration {
        self.duration
    }
}

/// A linearly increasing wait strategy.
///
/// Created by [`linear`]. The wait after attempt `n` is
/// `initial + (n - 1) * increment`. Overflow saturates at [`Duration::MAX`].
///
/// # Examples
///
/// ```
/// use relentless::wait;
/// use relentless::Wait;
/// use core::time::Duration;
///
/// let w = wait::linear(Duration::from_millis(100), Duration::from_millis(50));
/// # let state = relentless::RetryState::for_attempt(3);
/// // 100ms + (3-1)*50ms = 200ms
/// assert_eq!(w.next_wait(&state), Duration::from_millis(200));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaitLinear {
    initial: Duration,
    increment: Duration,
}

/// Creates a linearly increasing wait strategy.
#[must_use]
pub const fn linear(initial: Duration, increment: Duration) -> WaitLinear {
    WaitLinear { initial, increment }
}

impl Wait for WaitLinear {
    fn next_wait(&self, state: &RetryState) -> Duration {
        let multiplier = state.attempt.saturating_sub(1);
        let step = saturating_duration_mul(self.increment, multiplier);
        self.initial.saturating_add(step)
    }
}

/// An exponentially increasing wait strategy.
///
/// Created by [`exponential`]. The wait after attempt `n` is
/// `initial * base^(n-1)` where `base` defaults to `2.0`. Overflow saturates
/// at [`Duration::MAX`].
///
/// Use [`.base(f)`](WaitExponential::base) to change the multiplier and
/// [`.cap(max)`](super::Wait::cap) to clamp the result.
///
/// # Examples
///
/// ```
/// use relentless::wait;
/// use relentless::Wait;
/// use core::time::Duration;
///
/// let w = wait::exponential(Duration::from_millis(100));
/// # let state = relentless::RetryState::for_attempt(3);
/// // 100ms * 2^2 = 400ms
/// assert_eq!(w.next_wait(&state), Duration::from_millis(400));
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WaitExponential {
    initial: Duration,
    base: f64,
}

const DEFAULT_EXPONENTIAL_BASE: f64 = 2.0;

/// Produces an exponentially increasing strategy: `initial * 2^(n-1)`.
///
/// Use [`.base(f)`](WaitExponential::base) to change the multiplier from `2`.
/// Overflow saturates at [`Duration::MAX`].
#[must_use]
pub const fn exponential(initial: Duration) -> WaitExponential {
    WaitExponential {
        initial,
        base: DEFAULT_EXPONENTIAL_BASE,
    }
}

impl WaitExponential {
    /// Changes the exponential base from the default of `2.0`.
    ///
    /// Non-finite values (`NaN`, `Infinity`) are clamped to `1.0`.
    /// Values below `1.0` are clamped to `1.0` without panicking. A base of
    /// `1.0` produces a constant delay equal to `initial` on every attempt.
    #[must_use]
    pub fn base(mut self, base: f64) -> Self {
        self.base = clamp_exponential_base(base);
        self
    }
}

impl Wait for WaitExponential {
    fn next_wait(&self, state: &RetryState) -> Duration {
        let exponent = state.attempt.saturating_sub(1);
        let nanos = self.initial.as_nanos();
        let scaled = match (self.base, exponent) {
            (_, 0) | (MIN_EXPONENTIAL_BASE, _) => return self.initial,
            // Keep integer nanoseconds exact even above f64's precision limit.
            (DEFAULT_EXPONENTIAL_BASE, _) => {
                let factor = 1_u128.checked_shl(exponent).unwrap_or(u128::MAX);
                nanos.saturating_mul(factor)
            }
            // Float casts saturate on overflow and map 0 * infinity to zero.
            (base, _) => (nanos as f64 * pow_nonnegative_f64(base, exponent)) as u128,
        };
        duration_from_nanos_saturating(scaled)
    }
}

// Duration and exponent arithmetic shared by the strategies above: every
// operation saturates instead of overflowing or panicking.

/// The minimum allowed exponential base (values below this are clamped).
const MIN_EXPONENTIAL_BASE: f64 = 1.0;

fn clamp_exponential_base(base: f64) -> f64 {
    if !base.is_finite() {
        return MIN_EXPONENTIAL_BASE;
    }
    f64::max(base, MIN_EXPONENTIAL_BASE)
}

fn saturating_duration_mul(dur: Duration, mul: u32) -> Duration {
    dur.checked_mul(mul).unwrap_or(Duration::MAX)
}

fn duration_from_nanos_saturating(nanos: u128) -> Duration {
    const NANOS_PER_SEC: u128 = 1_000_000_000;
    let nanos = nanos.min(Duration::MAX.as_nanos());
    Duration::new(
        (nanos / NANOS_PER_SEC) as u64,
        (nanos % NANOS_PER_SEC) as u32,
    )
}

/// Exponentiation by squaring for custom bases above one. Overflow produces infinity.
fn pow_nonnegative_f64(base: f64, exponent: u32) -> f64 {
    let mut result = 1.0;
    let mut factor = base;
    let mut remaining = exponent;

    loop {
        if remaining & 1 == 1 {
            result *= factor;
        }
        remaining >>= 1;
        if remaining == 0 {
            return result;
        }
        factor *= factor;
    }
}
