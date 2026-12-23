//! What a completed execution reports: its statistics and why it ended.

use core::time::Duration;

/// Aggregate statistics for a completed retry execution.
///
/// Returned alongside the result by `.call_with_stats()` or `.call_fallible_with_stats()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryStats {
    /// The total number of attempts executed.
    pub attempts: u32,
    /// Elapsed time sampled after the last operation, before classification,
    /// or after a failed blocking wait.
    pub total_elapsed: Duration,
    /// Cumulative requested wait duration after timeout clamping. A failed
    /// blocking wait is excluded, but its time appears in `total_elapsed`.
    pub total_wait: Duration,
    /// The reason the retry loop terminated.
    pub stop_reason: StopReason,
    /// Which checks prevented another retry. Present exactly when
    /// [`stop_reason`](Self::stop_reason) is [`StopReason::Exhausted`].
    pub exhaustion_cause: Option<ExhaustionCause>,
}

/// Which limits prevented a retry after the final attempt.
///
/// The stop strategy includes the default attempt limit or any strategy
/// supplied to [`stop`](crate::Retry::stop), including [`stop::elapsed`](crate::stop::elapsed).
/// Only a [`timeout`](crate::Retry::timeout) set on the policy or builder
/// counts as a timeout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExhaustionCause {
    /// The stop strategy fired and the timeout was absent or still had time left.
    StopStrategy,
    /// The timeout elapsed while the stop strategy allowed another attempt.
    Timeout,
    /// The stop strategy fired and the timeout had elapsed at the same check.
    Both,
}

impl core::fmt::Display for ExhaustionCause {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::StopStrategy => "stop strategy",
            Self::Timeout => "timeout",
            Self::Both => "stop strategy and timeout",
        })
    }
}

/// Why the retry loop terminated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum StopReason {
    /// The classifier returned an outcome — the loop succeeded with `Ok(R)`.
    Returned,
    /// The classifier aborted — the loop returned
    /// [`RetryError::Aborted`](crate::engine::RetryError::Aborted).
    Aborted,
    /// The stop strategy, timeout, or both prevented another retry.
    /// See [`RetryStats::exhaustion_cause`] for the cause.
    Exhausted,
    /// A fallible blocking clock failed during a wait.
    WaitFailed,
}

impl core::fmt::Display for StopReason {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            StopReason::Returned => f.write_str("returned"),
            StopReason::Aborted => f.write_str("aborted"),
            StopReason::Exhausted => f.write_str("retries exhausted"),
            StopReason::WaitFailed => f.write_str("retry wait failed"),
        }
    }
}
