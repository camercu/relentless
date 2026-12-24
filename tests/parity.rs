//! Sync/async differential parity suite.
//!
//! The sync and async execution paths are deliberately duplicated source files
//! wrapping one shared state machine. This suite replaces the manual
//! "audit all four paths for drift" rule with an executable check: every
//! scenario runs through both engines on a `VirtualClock` and the full
//! observable traces — result, the state each attempt receives, scheduled retries, sleeps,
//! stats — must be identical.

#![cfg(feature = "alloc")]

mod common;

use common::block_on;
use core::time::Duration;
use std::format;
use std::string::String;
use std::sync::{Arc, Mutex};
use std::vec::Vec;

use proptest::prelude::{Strategy, any, prop_assert_eq, proptest};
#[cfg(feature = "alloc")]
use relentless::clock::Recording;
use relentless::clock::VirtualClock;
use relentless::{ExhaustionCause, RetryStats, StopReason, retry, retry_async, stop, wait};

const ARBITRARY_ERROR: &str = "boom";

#[derive(Debug, PartialEq)]
struct Scheduled {
    attempt: u32,
    elapsed: Duration,
    delay: Duration,
    outcome: Result<u32, &'static str>,
}

impl From<relentless::RetryScheduled<'_, Result<u32, &'static str>>> for Scheduled {
    fn from(event: relentless::RetryScheduled<'_, Result<u32, &'static str>>) -> Self {
        Self {
            attempt: event.attempt,
            elapsed: event.elapsed,
            delay: event.delay,
            outcome: *event.outcome,
        }
    }
}

/// Everything observable about one execution, rendered comparable.
#[derive(Debug, PartialEq)]
struct Trace {
    result: String,
    attempt_log: Vec<String>,
    scheduled: Vec<Scheduled>,
    sleeps: Vec<Duration>,
    stats: RetryStats,
}

/// One scripted retry run: per-attempt outcomes plus policy configuration.
#[derive(Clone)]
struct Scenario {
    /// Outcome per attempt; attempts beyond the script repeat its last entry.
    script: Vec<Result<u32, &'static str>>,
    max_attempts: u32,
    wait: WaitKind,
    timeout: Option<Duration>,
    /// `Some(e)` marks error `e` non-retryable (classifier abort).
    reject_error: Option<&'static str>,
    /// `Some(v)` polls until `Ok(v)` via `.until(...)` instead of `.when(...)`.
    until_ok: Option<u32>,
}

impl Scenario {
    fn new(script: Vec<Result<u32, &'static str>>, max_attempts: u32, wait: WaitKind) -> Self {
        Self {
            script,
            max_attempts,
            wait,
            timeout: None,
            reject_error: None,
            until_ok: None,
        }
    }

    fn outcome_for(&self, attempt: u32) -> Result<u32, &'static str> {
        let index = usize::min(attempt as usize - 1, self.script.len() - 1);
        self.script[index]
    }
}

#[derive(Clone, Copy, Debug)]
enum WaitKind {
    Fixed(Duration),
    Linear(Duration, Duration),
    Exponential(Duration),
    ExponentialCapped(Duration, Duration),
}

impl WaitKind {
    fn build(self) -> Box<dyn relentless::Wait + Send> {
        match self {
            WaitKind::Fixed(dur) => Box::new(wait::fixed(dur)),
            WaitKind::Linear(initial, step) => Box::new(wait::linear(initial, step)),
            WaitKind::Exponential(initial) => Box::new(wait::exponential(initial)),
            WaitKind::ExponentialCapped(initial, cap) => {
                Box::new(relentless::Wait::cap(wait::exponential(initial), cap))
            }
        }
    }
}

type StateLog = Arc<Mutex<Vec<String>>>;

/// Records the `RetryState` an attempt receives.
fn log(attempt_log: &StateLog, state: &relentless::RetryState) {
    attempt_log
        .lock()
        .expect("state log poisoned")
        .push(format!(
            "{}:{:?}:{:?}",
            state.attempt, state.elapsed, state.previous_delay
        ));
}

fn run_sync(scenario: &Scenario) -> Trace {
    let clock = Recording::new(VirtualClock::new());
    let attempt_log: StateLog = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&attempt_log);

    let mut scheduled = Vec::new();
    let scenario_run = scenario.clone();
    let exec = retry(move |state| {
        log(&seen, &state);
        scenario_run.outcome_for(state.attempt)
    })
    .on_retry(|event| scheduled.push(Scheduled::from(event)))
    .stop(stop::attempts(scenario.max_attempts))
    .wait(scenario.wait.build())
    .clock(&clock);

    let (result, stats): (relentless::RetryResult<u32, &str>, RetryStats) =
        match (scenario.reject_error, scenario.until_ok) {
            (Some(rejected), None) => exec.when(move |e: &&str| *e != rejected).call_with_stats(),
            (None, Some(target)) => exec.until(move |v: &u32| *v == target).call_with_stats(),
            (None, None) => match scenario.timeout {
                Some(dur) => exec.timeout(dur).call_with_stats(),
                None => exec.call_with_stats(),
            },
            (Some(_), Some(_)) => unreachable!("scenarios use either reject or until, not both"),
        };

    Trace {
        result: format!("{result:?}"),
        attempt_log: attempt_log.lock().expect("state log poisoned").clone(),
        scheduled,
        sleeps: clock.waits(),
        stats,
    }
}

fn run_async(scenario: &Scenario) -> Trace {
    let clock = Recording::new(VirtualClock::new());
    let attempt_log: StateLog = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&attempt_log);

    let mut scheduled = Vec::new();
    let scenario_run = scenario.clone();
    let exec = retry_async(move |state| {
        log(&seen, &state);
        let outcome = scenario_run.outcome_for(state.attempt);
        core::future::ready(outcome)
    })
    .on_retry(|event| scheduled.push(Scheduled::from(event)))
    .stop(stop::attempts(scenario.max_attempts))
    .wait(scenario.wait.build())
    .clock(&clock);

    let (result, stats): (relentless::RetryResult<u32, &str>, RetryStats) =
        match (scenario.reject_error, scenario.until_ok) {
            (Some(rejected), None) => {
                block_on(exec.when(move |e: &&str| *e != rejected).call_with_stats())
            }
            (None, Some(target)) => {
                block_on(exec.until(move |v: &u32| *v == target).call_with_stats())
            }
            (None, None) => match scenario.timeout {
                Some(dur) => block_on(exec.timeout(dur).call_with_stats()),
                None => block_on(exec.call_with_stats()),
            },
            (Some(_), Some(_)) => unreachable!("scenarios use either reject or until, not both"),
        };

    Trace {
        result: format!("{result:?}"),
        attempt_log: attempt_log.lock().expect("state log poisoned").clone(),
        scheduled,
        sleeps: clock.waits(),
        stats,
    }
}

#[track_caller]
fn assert_parity(scenario: &Scenario) {
    let sync_trace = run_sync(scenario);
    let async_trace = run_async(scenario);
    assert_eq!(
        sync_trace.stats.exhaustion_cause.is_some(),
        sync_trace.stats.stop_reason == StopReason::Exhausted
    );
    assert_eq!(sync_trace.scheduled, async_trace.scheduled);
    assert_eq!(
        sync_trace.scheduled.len(),
        sync_trace.stats.attempts as usize - 1
    );
    for (attempt, event) in (1..sync_trace.stats.attempts).zip(&sync_trace.scheduled) {
        assert_eq!(event.attempt, attempt);
        assert_eq!(event.outcome, scenario.outcome_for(attempt));
    }
    // Field-by-field so a failure names the diverged dimension directly.
    assert_eq!(
        sync_trace.result, async_trace.result,
        "sync/async result diverged"
    );
    assert_eq!(
        sync_trace.attempt_log, async_trace.attempt_log,
        "sync/async attempt states diverged"
    );
    assert_eq!(
        sync_trace.sleeps, async_trace.sleeps,
        "sync/async sleep sequences diverged"
    );
    assert_eq!(
        sync_trace.stats, async_trace.stats,
        "sync/async stats diverged"
    );
}

/// GIVEN an operation succeeding on attempt 3 with exponential backoff
/// WHEN it runs through the sync and async engines on virtual clocks
/// THEN the full traces (result, attempt states, sleeps, stats) are identical
#[test]
fn parity_success_after_failures() {
    let scenario = Scenario::new(
        vec![Err(ARBITRARY_ERROR), Err(ARBITRARY_ERROR), Ok(7)],
        5,
        WaitKind::Exponential(Duration::from_millis(100)),
    );

    let trace = run_sync(&scenario);
    assert_eq!(trace.sleeps.len(), 2, "guard: scenario must actually sleep");
    assert_parity(&scenario);
}

/// GIVEN an operation that never succeeds and a 3-attempt budget
/// WHEN the stop strategy fires (Exhausted) in both engines
/// THEN the traces are identical
#[test]
fn parity_exhausted_by_attempts() {
    let scenario = Scenario::new(
        vec![Err(ARBITRARY_ERROR)],
        3,
        WaitKind::Linear(Duration::from_millis(10), Duration::from_millis(5)),
    );

    let trace = run_sync(&scenario);
    assert!(
        trace.result.contains("Exhausted"),
        "guard: stop must fire; got {}",
        trace.result
    );
    assert_parity(&scenario);
}

/// GIVEN a single-attempt budget (boundary: no sleeps possible)
/// WHEN the only attempt fails in both engines
/// THEN the traces are identical
#[test]
fn parity_single_attempt() {
    let scenario = Scenario::new(
        vec![Err(ARBITRARY_ERROR)],
        1,
        WaitKind::Fixed(Duration::from_millis(10)),
    );
    assert_parity(&scenario);
}

/// GIVEN a zero-duration wait (boundary: sleeps requested but empty)
/// WHEN retries run in both engines
/// THEN the traces are identical
#[test]
fn parity_zero_wait() {
    let scenario = Scenario::new(
        vec![Err(ARBITRARY_ERROR), Ok(1)],
        3,
        WaitKind::Fixed(Duration::ZERO),
    );
    assert_eq!(run_sync(&scenario).scheduled[0].delay, Duration::ZERO);
    assert_parity(&scenario);
}

/// GIVEN a classifier aborting on a specific error on attempt 2
/// WHEN both engines terminate as Aborted
/// THEN the traces are identical
#[test]
fn parity_aborted_by_classifier() {
    let mut scenario = Scenario::new(
        vec![Err("transient"), Err(ARBITRARY_ERROR)],
        5,
        WaitKind::Fixed(Duration::from_millis(10)),
    );
    scenario.reject_error = Some(ARBITRARY_ERROR);

    let trace = run_sync(&scenario);
    assert!(
        trace.result.contains("Aborted"),
        "guard: classifier must abort; got {}",
        trace.result
    );
    assert_parity(&scenario);
}

/// GIVEN an `.until(...)` polling run where Ok values stay "pending" until attempt 3
/// WHEN both engines poll to completion
/// THEN the traces are identical
#[test]
fn parity_until_polling() {
    let mut scenario = Scenario::new(
        vec![Ok(1), Ok(2), Ok(7)],
        5,
        WaitKind::ExponentialCapped(Duration::from_millis(100), Duration::from_millis(150)),
    );
    scenario.until_ok = Some(7);

    let trace = run_sync(&scenario);
    assert_eq!(trace.sleeps.len(), 2, "guard: polling must sleep twice");
    assert_parity(&scenario);
}

/// The scheduling decision uses the post-operation clock sample. Time spent
/// observing it must neither change the requested delay nor cancel the retry.
#[test]
fn observer_sees_operation_time_and_the_delay_that_will_be_used() {
    let clock = VirtualClock::new();
    let work = common::ARBITRARY_DELAY;
    let remaining = work * 2;
    let budget = work + remaining;
    let operation = |_| {
        clock.advance(work);
        None::<()>
    };
    let observe = |event: relentless::RetryScheduled<'_, Option<()>>| {
        assert_eq!(event.elapsed, work);
        assert_eq!(event.delay, remaining);
        clock.advance(budget);
    };

    let policy = relentless::RetryPolicy::new()
        .wait(wait::fixed(budget))
        .timeout(budget);
    let sync_run = policy
        .retry(operation)
        .on_retry(observe)
        .clock(&clock)
        .call_with_stats();
    let async_run = block_on(
        policy
            .retry_async(|state| core::future::ready(operation(state)))
            .on_retry(observe)
            .clock(&clock)
            .call_with_stats(),
    );

    assert_eq!(sync_run, async_run);
    let (_, stats) = sync_run;
    assert_eq!(stats.attempts, 2);
    assert_eq!(stats.total_wait, remaining);
    assert_eq!(stats.total_elapsed, work * 2 + budget + stats.total_wait);
    assert_eq!(stats.exhaustion_cause, Some(ExhaustionCause::Timeout));
}

/// The last attempt finishes at the same instant in every case.
/// Only the engine knows which checks fired.
#[test]
fn parity_exhaustion_cause_at_the_same_elapsed_time() {
    let delay = common::ARBITRARY_DELAY;
    for (attempt_limit, budget, cause) in [
        (2, delay * 2, ExhaustionCause::StopStrategy),
        (3, delay, ExhaustionCause::Timeout),
        (2, delay, ExhaustionCause::Both),
    ] {
        let mut scenario = Scenario::new(
            vec![Err(ARBITRARY_ERROR)],
            attempt_limit,
            WaitKind::Fixed(delay),
        );
        scenario.timeout = Some(budget);
        let stats = run_sync(&scenario).stats;
        assert_eq!(stats.attempts, 2);
        assert_eq!(stats.total_elapsed, delay);
        assert_eq!(stats.exhaustion_cause, Some(cause));
        assert_parity(&scenario);
    }
}

/// GIVEN a timeout budget driven by the virtual clock, with sleep clamping
/// WHEN both engines exhaust the budget
/// THEN the traces (including the clamped final sleep) are identical
#[test]
fn parity_timeout_clamps_final_sleep() {
    let mut scenario = Scenario::new(
        vec![Err(ARBITRARY_ERROR)],
        10,
        WaitKind::Fixed(Duration::from_millis(100)),
    );
    scenario.timeout = Some(Duration::from_millis(250));

    let trace = run_sync(&scenario);
    assert_eq!(trace.stats.exhaustion_cause, Some(ExhaustionCause::Timeout));
    let last = trace
        .scheduled
        .last()
        .expect("retry at the budget boundary");
    assert_eq!(last.elapsed, Duration::from_millis(200));
    assert_eq!(last.delay, Duration::from_millis(50));
    assert_eq!(
        trace.sleeps.last(),
        Some(&Duration::from_millis(50)),
        "guard: final sleep must clamp to remaining budget"
    );
    assert_parity(&scenario);
}

proptest! {
    /// Random scripts, budgets, waits, and timeouts: the two engines must
    /// stay trace-identical everywhere, not just at hand-picked points.
    /// Failing cases persist under `proptest-regressions/` for deterministic
    /// replay.
    #[test]
    fn parity_holds_for_random_scenarios(
        script in proptest::collection::vec(
            any::<bool>().prop_map(|ok| if ok { Ok(1_u32) } else { Err(ARBITRARY_ERROR) }),
            1..6,
        ),
        max_attempts in 1..6_u32,
        wait_millis in 0..300_u64,
        wait_kind in 0..4_u8,
        timeout_millis in proptest::option::of(0..500_u64),
    ) {
        let base = Duration::from_millis(wait_millis);
        let wait = match wait_kind {
            0 => WaitKind::Fixed(base),
            1 => WaitKind::Linear(base, Duration::from_millis(wait_millis / 2)),
            2 => WaitKind::Exponential(base),
            _ => WaitKind::ExponentialCapped(base, Duration::from_millis(wait_millis.saturating_mul(2))),
        };
        let mut scenario = Scenario::new(script, max_attempts, wait);
        scenario.timeout = timeout_millis.map(Duration::from_millis);

        let sync_trace = run_sync(&scenario);
        let async_trace = run_async(&scenario);
        prop_assert_eq!(sync_trace, async_trace);
    }
}
