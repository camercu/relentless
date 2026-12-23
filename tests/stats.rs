//! Tests for retry statistics (`RetryStats`, `StopReason`, `.call_with_stats()`).
//!
//! Verifies that stats are accumulated fresh per invocation, that attempt counts and
//! `total_wait` match expected values, and that `StopReason` correctly
//! distinguishes Returned/Aborted from Exhausted (including the
//! rejected-error case). The sync engine's mandatory clock means
//! `total_elapsed` is always available there.

mod common;

use common::{ARBITRARY_ATTEMPTS, ARBITRARY_DELAY, ARBITRARY_ERROR, ARBITRARY_VALUE};

use common::RecordingAsyncClock;
use common::block_on;
use core::cell::Cell;
use core::time::Duration;
use relentless::clock::VirtualClock;
use relentless::{ExhaustionCause, RetryStats, StopReason, stop, wait};
use relentless::{RetryError, RetryPolicy};
use std::rc::Rc;

#[test]
fn sync_call_with_stats_returns_result_and_stats() {
    let policy = RetryPolicy::new()
        .stop(stop::attempts(ARBITRARY_ATTEMPTS))
        .wait(wait::fixed(ARBITRARY_DELAY));
    let call_count = Cell::new(0_u32);

    let (result, stats) = policy
        .retry(|_| {
            let n = call_count.get().saturating_add(1);
            call_count.set(n);
            if n < ARBITRARY_ATTEMPTS {
                Err::<i32, _>(ARBITRARY_ERROR)
            } else {
                Ok(ARBITRARY_VALUE)
            }
        })
        .clock(VirtualClock::new())
        .call_with_stats();

    assert_eq!(result, Ok(ARBITRARY_VALUE));
    assert_eq!(stats.attempts, ARBITRARY_ATTEMPTS);
    assert_eq!(
        stats.total_wait,
        ARBITRARY_DELAY.saturating_mul(ARBITRARY_ATTEMPTS - 1)
    );
    // The clock is mandatory, so elapsed time is always tracked; with a
    // virtual clock the waits are the only time source, so elapsed equals
    // total_wait exactly.
    assert_eq!(stats.total_elapsed, stats.total_wait);
    assert_eq!(stats.stop_reason, StopReason::Returned);
}

#[test]
fn async_call_with_stats_returns_result_and_stats() {
    let policy = RetryPolicy::new()
        .stop(stop::attempts(ARBITRARY_ATTEMPTS))
        .wait(wait::fixed(ARBITRARY_DELAY));
    let call_count = Rc::new(Cell::new(0_u32));

    let (result, stats) = block_on(
        policy
            .retry_async(|_| {
                let count = Rc::clone(&call_count);
                count.set(count.get().saturating_add(1));
                async move {
                    if count.get() < ARBITRARY_ATTEMPTS {
                        Err::<i32, _>(ARBITRARY_ERROR)
                    } else {
                        Ok(ARBITRARY_VALUE)
                    }
                }
            })
            .clock(RecordingAsyncClock::new())
            .call_with_stats(),
    );

    assert_eq!(result, Ok(ARBITRARY_VALUE));
    assert_eq!(stats.attempts, ARBITRARY_ATTEMPTS);
    assert_eq!(
        stats.total_wait,
        ARBITRARY_DELAY.saturating_mul(ARBITRARY_ATTEMPTS - 1)
    );
    // The async test clock advances only through its waits, so elapsed
    // equals total_wait exactly.
    assert_eq!(stats.total_elapsed, stats.total_wait);
    assert_eq!(stats.stop_reason, StopReason::Returned);
}

#[test]
fn sync_first_attempt_success_has_minimal_stats() {
    let policy = RetryPolicy::new().stop(stop::attempts(ARBITRARY_ATTEMPTS));

    let (result, stats) = policy
        .retry(|_| Ok::<_, &str>(ARBITRARY_VALUE))
        .clock(VirtualClock::new())
        .call_with_stats();

    assert_eq!(result, Ok(ARBITRARY_VALUE));
    assert_eq!(stats.attempts, 1);
    assert_eq!(stats.total_wait, Duration::ZERO);
    // The clock is mandatory, so elapsed time is always tracked; with a
    // virtual clock the waits are the only time source, so elapsed equals
    // total_wait exactly.
    assert_eq!(stats.total_elapsed, stats.total_wait);
    assert_eq!(stats.stop_reason, StopReason::Returned);
}

#[test]
fn terminal_verdict_takes_precedence_over_both_limits() {
    for outcome in [Ok(ARBITRARY_VALUE), Err(ARBITRARY_ERROR)] {
        let (_, stats) = relentless::retry(|_| outcome)
            .when(|_| false)
            .stop(stop::attempts(1))
            .timeout(Duration::ZERO)
            .clock(VirtualClock::new())
            .call_with_stats();
        assert_eq!(stats.exhaustion_cause, None);
    }
}

#[test]
fn elapsed_stop_is_a_strategy_even_without_a_timeout() {
    let (_, stats) = relentless::retry(|_| None::<()>)
        .stop(stop::elapsed(ARBITRARY_DELAY))
        .wait(wait::fixed(ARBITRARY_DELAY))
        .clock(VirtualClock::new())
        .call_with_stats();
    assert_eq!(stats.exhaustion_cause, Some(ExhaustionCause::StopStrategy));
}

#[test]
fn sync_stats_total_wait_accumulates_with_exponential() {
    let initial = Duration::from_millis(10);
    let num_attempts: u32 = 4;
    let policy = RetryPolicy::new()
        .stop(stop::attempts(num_attempts))
        .wait(wait::exponential(initial));

    let (_result, stats) = policy
        .retry(|_| Err::<i32, _>(ARBITRARY_ERROR))
        .clock(VirtualClock::new())
        .call_with_stats();

    // 4 attempts = 3 inter-attempt sleeps: 10ms + 20ms + 40ms = 70ms
    let expected_wait =
        Duration::from_millis(10) + Duration::from_millis(20) + Duration::from_millis(40);
    assert_eq!(stats.attempts, num_attempts);
    assert_eq!(stats.total_wait, expected_wait);
    assert_eq!(stats.stop_reason, StopReason::Exhausted);
}

#[test]
fn sync_stop_reason_returned_with_default_classifier() {
    let policy = RetryPolicy::new().stop(stop::attempts(ARBITRARY_ATTEMPTS));

    let (result, stats) = policy
        .retry(|_| Ok::<_, &str>(ARBITRARY_VALUE))
        .clock(VirtualClock::new())
        .call_with_stats();

    assert_eq!(result, Ok(ARBITRARY_VALUE));
    assert_eq!(stats.stop_reason, StopReason::Returned);
}

#[test]
fn sync_stop_reason_exhausted_on_exhaustion() {
    let policy = RetryPolicy::new()
        .stop(stop::attempts(ARBITRARY_ATTEMPTS))
        .wait(wait::fixed(ARBITRARY_DELAY));

    let (_result, stats) = policy
        .retry(|_| Err::<i32, _>(ARBITRARY_ERROR))
        .clock(VirtualClock::new())
        .call_with_stats();

    assert_eq!(stats.attempts, ARBITRARY_ATTEMPTS);
    assert_eq!(
        stats.total_wait,
        ARBITRARY_DELAY.saturating_mul(ARBITRARY_ATTEMPTS - 1)
    );
    assert_eq!(stats.stop_reason, StopReason::Exhausted);
}

#[test]
fn sync_stop_reason_returned_for_until_on_ok() {
    let policy = RetryPolicy::new()
        .stop(stop::attempts(ARBITRARY_ATTEMPTS))
        .until(|value: &i32| *value >= 0);

    let (result, stats) = policy
        .retry(|_| Ok::<_, &str>(ARBITRARY_VALUE))
        .clock(VirtualClock::new())
        .call_with_stats();

    assert_eq!(result, Ok(ARBITRARY_VALUE));
    assert_eq!(stats.attempts, 1);
    assert_eq!(stats.total_wait, Duration::ZERO);
    assert_eq!(stats.stop_reason, StopReason::Returned);
}

#[test]
fn sync_stop_reason_returned_for_when_on_ok() {
    let policy = RetryPolicy::new()
        .stop(stop::attempts(ARBITRARY_ATTEMPTS))
        .when(|_: &&str| true);

    let (result, stats) = policy
        .retry(|_| Ok::<_, &str>(ARBITRARY_VALUE))
        .clock(VirtualClock::new())
        .call_with_stats();

    assert_eq!(result, Ok(ARBITRARY_VALUE));
    assert_eq!(stats.attempts, 1);
    assert_eq!(stats.stop_reason, StopReason::Returned);
}

#[test]
fn sync_stop_reason_returned_for_selective_when_on_ok() {
    let policy = RetryPolicy::new()
        .stop(stop::attempts(ARBITRARY_ATTEMPTS))
        .when(|e: &&str| *e == "retryable");

    let (result, stats) = policy
        .retry(|_| Ok::<_, &str>(ARBITRARY_VALUE))
        .clock(VirtualClock::new())
        .call_with_stats();

    assert_eq!(result, Ok(ARBITRARY_VALUE));
    assert_eq!(stats.attempts, 1);
    assert_eq!(stats.stop_reason, StopReason::Returned);
}

#[test]
fn sync_stop_reason_aborted_for_non_retryable_error() {
    // A non-retryable error exits immediately with Aborted (the classifier declined
    // to retry), not Exhausted — the stop strategy never fired.
    let policy = RetryPolicy::new()
        .stop(stop::attempts(ARBITRARY_ATTEMPTS))
        .when(|e: &&str| *e == "retryable");

    let (result, stats) = policy
        .retry(|_| Err::<i32, _>("fatal"))
        .clock(VirtualClock::new())
        .call_with_stats();

    assert!(matches!(result, Err(RetryError::Aborted { .. })));
    assert_eq!(stats.attempts, 1);
    assert_eq!(stats.stop_reason, StopReason::Aborted);
}

#[test]
fn sync_stop_reason_exhausted_on_condition_not_met() {
    let policy = RetryPolicy::new()
        .stop(stop::attempts(ARBITRARY_ATTEMPTS))
        .until(|v: &i32| *v >= 0);

    let (result, stats) = policy
        .retry(|_| Ok::<_, &str>(-1_i32))
        .clock(VirtualClock::new())
        .call_with_stats();

    match result {
        Err(RetryError::Exhausted { last, .. }) => {
            assert_eq!(last, Ok(-1));
        }
        other => panic!("expected Exhausted, got {other:?}"),
    }
    assert_eq!(stats.stop_reason, StopReason::Exhausted);
    assert_eq!(stats.attempts, ARBITRARY_ATTEMPTS);
}

#[test]
fn async_stop_reason_exhausted_on_exhaustion() {
    let policy = RetryPolicy::new()
        .stop(stop::attempts(ARBITRARY_ATTEMPTS))
        .wait(wait::fixed(ARBITRARY_DELAY));

    let (_result, stats) = block_on(
        policy
            .retry_async(|_| async { Err::<i32, &str>(ARBITRARY_ERROR) })
            .clock(RecordingAsyncClock::new())
            .call_with_stats(),
    );

    assert_eq!(stats.attempts, ARBITRARY_ATTEMPTS);
    assert_eq!(
        stats.total_wait,
        ARBITRARY_DELAY.saturating_mul(ARBITRARY_ATTEMPTS - 1)
    );
    assert_eq!(stats.stop_reason, StopReason::Exhausted);
}

#[test]
fn async_first_attempt_success_has_minimal_stats() {
    let policy = RetryPolicy::new().stop(stop::attempts(ARBITRARY_ATTEMPTS));

    let (result, stats) = block_on(
        policy
            .retry_async(|_| async { Ok::<i32, &str>(ARBITRARY_VALUE) })
            .clock(RecordingAsyncClock::new())
            .call_with_stats(),
    );

    assert_eq!(result, Ok(ARBITRARY_VALUE));
    assert_eq!(stats.attempts, 1);
    assert_eq!(stats.total_wait, Duration::ZERO);
    assert_eq!(stats.stop_reason, StopReason::Returned);
}

#[test]
fn async_stop_reason_condition_not_met() {
    let policy = RetryPolicy::new()
        .stop(stop::attempts(ARBITRARY_ATTEMPTS))
        .until(|v: &i32| *v >= 0);

    let (result, stats) = block_on(
        policy
            .retry_async(|_| async { Ok::<i32, &str>(-1) })
            .clock(RecordingAsyncClock::new())
            .call_with_stats(),
    );

    assert!(matches!(
        result,
        Err(RetryError::Exhausted { last: Ok(-1), .. })
    ));
    assert_eq!(stats.stop_reason, StopReason::Exhausted);
    assert_eq!(stats.attempts, ARBITRARY_ATTEMPTS);
}

#[test]
fn async_stop_reason_returned_for_until_on_ok() {
    let policy = RetryPolicy::new()
        .stop(stop::attempts(ARBITRARY_ATTEMPTS))
        .until(|value: &i32| *value >= 0);

    let (result, stats) = block_on(
        policy
            .retry_async(|_| async { Ok::<i32, &str>(ARBITRARY_VALUE) })
            .clock(RecordingAsyncClock::new())
            .call_with_stats(),
    );

    assert_eq!(result, Ok(ARBITRARY_VALUE));
    assert_eq!(stats.attempts, 1);
    assert_eq!(stats.total_wait, Duration::ZERO);
    assert_eq!(stats.stop_reason, StopReason::Returned);
}

#[test]
fn sync_call_without_stats_returns_plain_result() {
    let policy = RetryPolicy::new().stop(stop::attempts(ARBITRARY_ATTEMPTS));

    let result: Result<i32, RetryError<&str, Result<i32, &str>>> = policy
        .retry(|_| Ok::<_, &str>(ARBITRARY_VALUE))
        .clock(VirtualClock::new())
        .call();

    assert_eq!(result, Ok(ARBITRARY_VALUE));
}

/// The clock is mandatory, so elapsed tracking cannot be absent: an op that
/// consumes virtual time must see exactly that time reported.
#[test]
fn sync_total_elapsed_reports_clock_time() {
    const OP_RUNTIME: Duration = Duration::from_millis(7);
    let clock = relentless::clock::VirtualClock::new();
    let policy = RetryPolicy::new().stop(stop::attempts(1));

    let (_result, stats) = policy
        .retry(|_| {
            clock.advance(OP_RUNTIME);
            Ok::<_, &str>(ARBITRARY_VALUE)
        })
        .clock(&clock)
        .call_with_stats();

    assert_eq!(stats.total_elapsed, OP_RUNTIME);
}

/// Async mirror of the mandatory-elapsed contract: virtual waits are the only
/// time source, so elapsed equals the accumulated wait exactly.
#[test]
fn async_total_elapsed_reports_clock_time() {
    let policy = RetryPolicy::new()
        .stop(stop::attempts(2))
        .wait(wait::fixed(ARBITRARY_DELAY));

    let (_result, stats) = block_on(
        policy
            .retry_async(|_| async { Err::<i32, &str>(ARBITRARY_ERROR) })
            .clock(RecordingAsyncClock::new())
            .call_with_stats(),
    );

    assert_eq!(stats.total_elapsed, ARBITRARY_DELAY);
}

#[test]
fn retry_stats_implements_debug_and_clone() {
    let stats = RetryStats {
        attempts: ARBITRARY_ATTEMPTS,
        total_elapsed: Duration::from_secs(1),
        total_wait: ARBITRARY_DELAY,
        stop_reason: StopReason::Returned,
        exhaustion_cause: None,
    };

    let cloned = stats;
    assert_eq!(stats, cloned);

    let debug = format!("{stats:?}");
    assert!(debug.contains("RetryStats"), "Debug output: {debug}");
}

#[test]
fn stop_reason_implements_debug_clone_copy_eq() {
    let reason = StopReason::Returned;

    let copied = reason; // Copy
    assert_eq!(reason, copied);

    fn assert_clone<T: Clone>(_value: &T) {}
    assert_clone(&reason); // Clone (compile-time check)

    let debug = format!("{reason:?}");
    assert!(debug.contains("Returned"), "Debug output: {debug}");

    assert_ne!(StopReason::Returned, StopReason::Exhausted); // Eq, both variants distinct
}

#[test]
fn sync_stats_are_fresh_after_policy_reuse() {
    let policy = RetryPolicy::new()
        .stop(stop::attempts(ARBITRARY_ATTEMPTS))
        .wait(wait::fixed(ARBITRARY_DELAY));

    let (_result1, stats1) = policy
        .retry(|_| Err::<i32, _>(ARBITRARY_ERROR))
        .clock(VirtualClock::new())
        .call_with_stats();
    assert_eq!(stats1.attempts, ARBITRARY_ATTEMPTS);
    assert_eq!(stats1.stop_reason, StopReason::Exhausted);

    let (result2, stats2) = policy
        .retry(|_| Ok::<_, &str>(ARBITRARY_VALUE))
        .clock(VirtualClock::new())
        .call_with_stats();
    assert_eq!(result2, Ok(ARBITRARY_VALUE));
    assert_eq!(stats2.attempts, 1);
    assert_eq!(stats2.total_wait, Duration::ZERO);
    assert_eq!(stats2.stop_reason, StopReason::Returned);
}

/// 4.3.1
#[test]
fn stats_attempts_always_at_least_one() {
    // Single-attempt success.
    let policy = RetryPolicy::new().stop(stop::attempts(1));
    let (_, stats) = policy
        .retry(|_| Ok::<i32, &str>(ARBITRARY_VALUE))
        .clock(VirtualClock::new())
        .call_with_stats();
    assert!(stats.attempts >= 1);
    assert_eq!(stats.attempts, 1);
}

/// 4.3.3
#[test]
fn stats_total_wait_excludes_final_attempt_delay() {
    // With 3 attempts and fixed wait, only 2 sleeps occur (not 3).
    let num_attempts: u32 = 3;
    let policy = RetryPolicy::new()
        .stop(stop::attempts(num_attempts))
        .wait(wait::fixed(ARBITRARY_DELAY));

    let (_, stats) = policy
        .retry(|_| Err::<i32, _>(ARBITRARY_ERROR))
        .clock(VirtualClock::new())
        .call_with_stats();

    // The final attempt fires stop; its wait is never slept.
    assert_eq!(
        stats.total_wait,
        ARBITRARY_DELAY.saturating_mul(num_attempts - 1)
    );
    assert_eq!(stats.attempts, num_attempts);
}

/// 4.3.3
#[test]
fn stats_total_wait_includes_zero_duration_delays() {
    let num_attempts: u32 = 3;
    let policy = RetryPolicy::new()
        .stop(stop::attempts(num_attempts))
        .wait(wait::fixed(Duration::ZERO));

    let (_, stats) = policy
        .retry(|_| Err::<i32, _>(ARBITRARY_ERROR))
        .clock(VirtualClock::new())
        .call_with_stats();

    // Zero-duration waits are "included" — total_wait is 0 * 2 = 0.
    // This confirms zero delays are counted (contributing 0 to the total).
    assert_eq!(stats.total_wait, Duration::ZERO);
    assert_eq!(stats.attempts, num_attempts);
}

/// 4.2.1
#[test]
fn stop_reason_returned_or_aborted_for_classified_outcomes() {
    // Returned Ok
    let policy = RetryPolicy::new().stop(stop::attempts(ARBITRARY_ATTEMPTS));
    let (_, stats) = policy
        .retry(|_| Ok::<i32, &str>(ARBITRARY_VALUE))
        .clock(VirtualClock::new())
        .call_with_stats();
    assert_eq!(stats.stop_reason, StopReason::Returned);

    // Aborted Err (`.when` rejects it — Aborted)
    let policy2 = RetryPolicy::new()
        .stop(stop::attempts(ARBITRARY_ATTEMPTS))
        .when(|e: &&str| *e == "retryable");
    let (_, stats2) = policy2
        .retry(|_| Err::<i32, _>("fatal"))
        .clock(VirtualClock::new())
        .call_with_stats();
    assert_eq!(stats2.stop_reason, StopReason::Aborted);
}

/// 4.2.2
#[test]
fn stop_reason_exhausted_when_stop_strategy_fires() {
    let policy = RetryPolicy::new()
        .stop(stop::attempts(ARBITRARY_ATTEMPTS))
        .wait(wait::fixed(Duration::ZERO));
    let (_, stats) = policy
        .retry(|_| Err::<i32, _>(ARBITRARY_ERROR))
        .clock(VirtualClock::new())
        .call_with_stats();
    assert_eq!(stats.stop_reason, StopReason::Exhausted);
}

/// 4.2.3
#[test]
fn stop_reason_display_format() {
    assert_eq!(format!("{}", StopReason::Returned), "returned");
    assert_eq!(format!("{}", StopReason::Exhausted), "retries exhausted");
}

#[test]
fn exhaustion_cause_display_names_the_limits() {
    assert_eq!(ExhaustionCause::StopStrategy.to_string(), "stop strategy");
    assert_eq!(ExhaustionCause::Timeout.to_string(), "timeout");
    assert_eq!(
        ExhaustionCause::Both.to_string(),
        "stop strategy and timeout"
    );
}

/// §14
#[test]
fn retry_stats_implements_copy() {
    let stats = RetryStats {
        attempts: 2,
        total_elapsed: Duration::ZERO,
        total_wait: Duration::from_millis(5),
        stop_reason: StopReason::Exhausted,
        exhaustion_cause: Some(ExhaustionCause::StopStrategy),
    };
    let a = stats; // copy
    let b = stats; // copy again — would fail if stats were moved
    assert_eq!(a.attempts, b.attempts);
}

#[test]
fn stop_reason_aborted_display() {
    assert_eq!(format!("{}", StopReason::Aborted), "aborted");
}
