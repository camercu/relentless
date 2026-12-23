//! Fallible blocking clock contract.

use core::cell::Cell;
use core::time::Duration;

use relentless::{
    Clock, FallibleRetryError, FallibleSyncClock, RetryError, StopReason, Verdict, retry, stop,
    wait,
};

const DELAY: Duration = Duration::from_millis(10);

#[derive(Debug, PartialEq, Eq)]
struct WaitFailed {
    requested: Duration,
}

#[derive(Default)]
struct PortClock {
    now: Cell<Duration>,
    waits: Cell<u32>,
    fail_on: Option<u32>,
}

impl Clock for PortClock {
    fn now(&self) -> Duration {
        self.now.get()
    }
}

impl FallibleSyncClock for PortClock {
    type Error = WaitFailed;

    fn try_wait(&self, duration: Duration) -> Result<(), Self::Error> {
        let count = self.waits.get() + 1;
        self.waits.set(count);
        if self.fail_on == Some(count) {
            self.now.set(self.now.get() + duration / 2);
            return Err(WaitFailed {
                requested: duration,
            });
        }
        self.now.set(self.now.get() + duration);
        Ok(())
    }
}

#[test]
fn failed_wait_returns_the_typed_error_without_another_attempt() {
    let clock = PortClock {
        fail_on: Some(1),
        ..PortClock::default()
    };
    let mut attempts = 0;
    let (result, stats) = retry(|_| {
        attempts += 1;
        Err::<(), _>(String::from("busy"))
    })
    .wait(wait::fixed(DELAY))
    .clock(&clock)
    .call_fallible_with_stats();

    let error = result.unwrap_err();
    assert_eq!(error.stop_reason(), StopReason::WaitFailed);
    assert_eq!(error.stop_reason().to_string(), "retry wait failed");
    assert_eq!(error.last(), Some(&Err(String::from("busy"))));
    assert_eq!(
        error,
        FallibleRetryError::WaitFailed {
            source: WaitFailed { requested: DELAY },
            last: Err(String::from("busy")),
        }
    );
    assert_eq!(error.into_last(), Some(Err(String::from("busy"))));
    assert_eq!(attempts, 1);
    assert_eq!(clock.waits.get(), 1);
    assert_eq!(stats.attempts, 1);
    assert_eq!(stats.total_elapsed, DELAY / 2);
    assert_eq!(stats.total_wait, Duration::ZERO);
    assert_eq!(stats.stop_reason, StopReason::WaitFailed);
    assert_eq!(stats.exhaustion_cause, None);
}

#[test]
fn failed_wait_returns_the_outcome_chosen_by_the_classifier() {
    let clock = PortClock {
        fail_on: Some(1),
        ..PortClock::default()
    };
    let mut scheduled = 0;
    let error = retry(|_| Err::<(), _>("original"))
        .decide(|_| Verdict::<(), (), _>::Retry(Err("classified")))
        .on_retry(|event| {
            scheduled += 1;
            assert_eq!(clock.waits.get(), 0);
            assert_eq!(event.outcome, &Err("classified"));
            assert_eq!(event.delay, DELAY);
        })
        .wait(wait::fixed(DELAY))
        .clock(&clock)
        .call_fallible()
        .unwrap_err();
    assert_eq!(error.stop_reason(), StopReason::WaitFailed);
    assert_eq!(scheduled, 1);
    assert_eq!(error.into_last(), Some(Err("classified")));
}

#[test]
fn failed_wait_preserves_completed_waits_and_the_clamped_request() {
    let clock = PortClock {
        fail_on: Some(2),
        ..PortClock::default()
    };
    let budget = DELAY + DELAY / 2;
    let (result, stats) = retry(|state| Err::<(), _>(state.attempt))
        .wait(wait::fixed(DELAY))
        .timeout(budget)
        .clock(&clock)
        .call_fallible_with_stats();

    assert_eq!(
        result,
        Err(FallibleRetryError::WaitFailed {
            source: WaitFailed {
                requested: DELAY / 2
            },
            last: Err(2),
        })
    );
    assert_eq!(stats.attempts, 2);
    assert_eq!(stats.total_wait, DELAY);
    assert_eq!(stats.total_elapsed, DELAY + DELAY / 4);
}

#[test]
fn completed_waits_and_normal_policy_outcomes_keep_existing_semantics() {
    let clock = PortClock::default();
    let (result, stats) = retry(|state| {
        if state.attempt == 1 {
            Err("busy")
        } else {
            Ok(42)
        }
    })
    .wait(wait::fixed(DELAY))
    .clock(&clock)
    .call_fallible_with_stats();

    assert_eq!(result, Ok(42));
    assert_eq!(stats.attempts, 2);
    assert_eq!(stats.total_wait, DELAY);
    assert_eq!(stats.stop_reason, StopReason::Returned);

    let exhausted = retry(|_| Err::<(), _>("busy"))
        .stop(stop::attempts(1))
        .clock(&clock)
        .call_fallible()
        .unwrap_err();
    assert_eq!(exhausted.stop_reason(), StopReason::Exhausted);
    assert_eq!(exhausted.last(), Some(&Err("busy")));
    assert_eq!(
        exhausted,
        FallibleRetryError::Retry(RetryError::Exhausted { last: Err("busy") })
    );
    assert_eq!(exhausted.into_last(), Some(Err("busy")));

    let aborted = retry(|_| Err::<(), _>("fatal"))
        .when(|_| false)
        .clock(&clock)
        .call_fallible()
        .unwrap_err();
    assert_eq!(aborted.stop_reason(), StopReason::Aborted);
    assert_eq!(aborted.last(), None);
    assert_eq!(
        aborted,
        FallibleRetryError::Retry(RetryError::Aborted { last: "fatal" })
    );
    assert_eq!(aborted.into_last(), None);
    assert_eq!(clock.waits.get(), 1);
}

#[cfg(feature = "std")]
#[test]
fn wait_failure_reports_the_clock_error_as_its_source() {
    use std::{error::Error, io};

    let error = FallibleRetryError::<io::Error, Result<(), io::Error>, _>::WaitFailed {
        source: io::Error::other("timer interrupted"),
        last: Err(io::Error::other("busy")),
    };
    assert_eq!(error.to_string(), "retry wait failed: timer interrupted");
    let source = error.source().unwrap().downcast_ref::<io::Error>().unwrap();
    assert_eq!(source.to_string(), "timer interrupted");
}

#[cfg(feature = "std")]
#[test]
fn policy_failure_preserves_the_retry_error_chain() {
    use std::{error::Error, io};

    type PolicyError = RetryError<io::Error, Result<(), io::Error>>;
    let error = FallibleRetryError::<_, _, io::Error>::Retry(PolicyError::Aborted {
        last: io::Error::other("denied"),
    });
    assert_eq!(error.to_string(), "aborted: denied");
    let source = error
        .source()
        .unwrap()
        .downcast_ref::<PolicyError>()
        .unwrap();
    assert_eq!(source.source().unwrap().to_string(), "denied");
}

#[test]
fn zero_delays_do_not_call_a_fallible_clock() {
    let clock = PortClock {
        fail_on: Some(1),
        ..PortClock::default()
    };
    let result = retry(|_| Err::<(), _>("busy"))
        .stop(stop::attempts(2))
        .wait(wait::fixed(Duration::ZERO))
        .clock(&clock)
        .call_fallible();
    assert_eq!(
        result,
        Err(FallibleRetryError::Retry(RetryError::Exhausted {
            last: Err("busy")
        }))
    );
    assert_eq!(clock.waits.get(), 0);
}
