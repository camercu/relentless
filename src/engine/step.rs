//! The shared decision step for both retry engines.
//!
//! Both drivers use [`step`] to classify each outcome, evaluate the stop and
//! timeout conditions, and choose the delay. The drivers invoke the operation
//! and perform any wait.

use super::error::RetryError;
use super::stats::{ExhaustionCause, RetryStats, StopReason};
use crate::decision::{Decide, Verdict};
use crate::policy::RetryPolicy;
use crate::state::RetryState;
use crate::stop::Stop;
use crate::wait::Wait;
use core::time::Duration;

/// The loop's running cursor at the moment an attempt completes — the state
/// each driver tracks across attempts. Bundled so [`step`] names these values at
/// every call site rather than taking four same-shaped positionals.
#[derive(Clone, Copy)]
pub(crate) struct Progress {
    /// 1-indexed number of the attempt that just completed.
    pub attempt: u32,
    /// Wall-clock time elapsed when the attempt completed.
    pub elapsed: Duration,
    /// The delay applied before this attempt (`None` on the first).
    pub previous_delay: Option<Duration>,
    /// Running total of applied waits, before this attempt's (if any).
    pub total_wait: Duration,
}

/// What a completed attempt tells the driving loop to do next.
pub(crate) enum Step<R, A, O> {
    /// The loop terminates with this result and stats.
    Done {
        result: Result<R, RetryError<A, O>>,
        stats: RetryStats,
    },
    /// The loop schedules another attempt after sleeping `delay`. `total_wait`
    /// is the running total *including* `delay`; the caller still owns advancing
    /// the attempt counter and recording `delay` as the previous delay.
    Continue {
        delay: Duration,
        total_wait: Duration,
        /// The retry outcome retained for a possible wait failure.
        last: O,
    },
}

/// Processes one completed attempt's `outcome`.
///
/// Classifies the outcome, then either returns [`Step::Done`] (on return,
/// abort, or exhaustion) or computes the next backoff and returns
/// [`Step::Continue`]. A pure function of its arguments: it performs no I/O and
/// reads no clock. The caller supplies the operation call and the sleep — the
/// only parts that differ between the sync and async engines.
pub(crate) fn step<C, S, W, O>(
    progress: Progress,
    outcome: O,
    policy: &RetryPolicy<S, W, C>,
) -> Step<C::R, C::A, O>
where
    C: Decide<O>,
    S: Stop,
    W: Wait,
{
    let RetryPolicy {
        stop,
        wait,
        classifier,
        timeout,
    } = policy;
    let timeout = *timeout;
    let Progress {
        attempt,
        elapsed: post_elapsed,
        previous_delay,
        total_wait,
    } = progress;

    let state = RetryState::for_attempt(attempt)
        .with_elapsed(post_elapsed)
        .with_previous_delay(previous_delay);

    let stats_for = |stop_reason, exhaustion_cause| RetryStats {
        attempts: attempt,
        total_elapsed: post_elapsed,
        total_wait,
        stop_reason,
        exhaustion_cause,
    };

    match classifier.decide(outcome) {
        Verdict::Return(value) => Step::Done {
            result: Ok(value),
            stats: stats_for(StopReason::Returned, None),
        },
        Verdict::Abort(last) => Step::Done {
            result: Err(RetryError::Aborted { last }),
            stats: stats_for(StopReason::Aborted, None),
        },
        Verdict::Retry(last) => {
            let timed_out = timeout.is_some_and(|t| post_elapsed >= t);
            let cause = match (stop.should_stop(&state), timed_out) {
                (true, true) => Some(ExhaustionCause::Both),
                (true, false) => Some(ExhaustionCause::StopStrategy),
                (false, true) => Some(ExhaustionCause::Timeout),
                (false, false) => None,
            };
            if cause.is_some() {
                return Step::Done {
                    result: Err(RetryError::Exhausted { last }),
                    stats: stats_for(StopReason::Exhausted, cause),
                };
            }

            // Only a retry that passes both stop checks needs a delay.
            let next_delay = wait.next_wait(&state);
            let delay = match timeout {
                Some(t) => next_delay.min(t.saturating_sub(post_elapsed)),
                None => next_delay,
            };
            Step::Continue {
                delay,
                total_wait: total_wait.saturating_add(delay),
                last,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decision::DefaultClassifier;
    use crate::{stop, wait};

    const DELAY: Duration = Duration::from_millis(10);
    type Res = Result<i32, &'static str>;

    fn policy<C, S, W>(
        classifier: C,
        stop: S,
        wait: W,
        timeout: Option<Duration>,
    ) -> RetryPolicy<S, W, C> {
        RetryPolicy {
            stop,
            wait,
            classifier,
            timeout,
        }
    }

    // A classifier that fails every outcome fatally, to reach the `Abort` arm
    // the default `Result` classifier never takes.
    struct AlwaysAbort;
    impl crate::decision::sealed::SealedDecide for AlwaysAbort {}
    impl Decide<Res> for AlwaysAbort {
        type R = i32;
        type A = &'static str;
        fn decide(&self, outcome: Res) -> Verdict<i32, &'static str, Res> {
            Verdict::Abort(outcome.unwrap_err())
        }
    }

    #[test]
    fn return_terminates_with_returned_stats() {
        let step = step(
            Progress {
                attempt: 1,
                elapsed: Duration::ZERO,
                previous_delay: None,
                total_wait: Duration::ZERO,
            },
            Ok::<i32, &str>(5),
            &policy(
                DefaultClassifier,
                stop::attempts(3),
                wait::fixed(DELAY),
                None,
            ),
        );
        match step {
            Step::Done { result, stats } => {
                assert_eq!(result.unwrap(), 5);
                assert_eq!(stats.stop_reason, StopReason::Returned);
                assert_eq!(stats.attempts, 1);
                assert_eq!(stats.total_wait, Duration::ZERO);
            }
            Step::Continue { .. } => panic!("expected Done, got Continue"),
        }
    }

    #[test]
    fn abort_terminates_with_aborted_stats() {
        let step = step(
            Progress {
                attempt: 2,
                elapsed: DELAY,
                previous_delay: Some(DELAY),
                total_wait: DELAY,
            },
            Err::<i32, &str>("fatal"),
            &policy(AlwaysAbort, stop::attempts(5), wait::fixed(DELAY), None),
        );
        match step {
            Step::Done { result, stats } => {
                assert_eq!(result.unwrap_err(), RetryError::Aborted { last: "fatal" });
                assert_eq!(stats.stop_reason, StopReason::Aborted);
                assert_eq!(stats.attempts, 2);
                // No new wait on a terminal attempt.
                assert_eq!(stats.total_wait, DELAY);
            }
            Step::Continue { .. } => panic!("expected Done, got Continue"),
        }
    }

    #[test]
    fn retry_continues_and_adds_delay_to_total_wait() {
        let step = step(
            Progress {
                attempt: 2,
                elapsed: Duration::ZERO,
                previous_delay: Some(DELAY),
                total_wait: DELAY,
            },
            Err::<i32, &str>("again"),
            &policy(
                DefaultClassifier,
                stop::attempts(5),
                wait::fixed(DELAY),
                None,
            ),
        );
        match step {
            Step::Continue {
                delay,
                total_wait,
                last,
            } => {
                assert_eq!(delay, DELAY);
                assert_eq!(total_wait, DELAY + DELAY);
                assert_eq!(last, Err("again"));
            }
            Step::Done { .. } => panic!("expected Continue, got Done"),
        }
    }

    #[test]
    fn retry_exhausts_when_stop_fires() {
        let step = step(
            Progress {
                attempt: 1,
                elapsed: Duration::ZERO,
                previous_delay: None,
                total_wait: Duration::ZERO,
            },
            Err::<i32, &str>("last"),
            &policy(
                DefaultClassifier,
                stop::attempts(1),
                wait::fixed(DELAY),
                None,
            ),
        );
        match step {
            Step::Done { result, stats } => {
                assert_eq!(
                    result.unwrap_err(),
                    RetryError::Exhausted { last: Err("last") }
                );
                assert_eq!(stats.stop_reason, StopReason::Exhausted);
                assert_eq!(stats.exhaustion_cause, Some(ExhaustionCause::StopStrategy));
                assert_eq!(stats.total_wait, Duration::ZERO);
            }
            Step::Continue { .. } => panic!("expected Done, got Continue"),
        }
    }

    #[test]
    fn retry_clamps_delay_to_remaining_timeout_budget() {
        let elapsed = Duration::from_millis(5);
        let step = step(
            Progress {
                attempt: 1,
                elapsed,
                previous_delay: None,
                total_wait: Duration::ZERO,
            },
            Err::<i32, &str>("again"),
            &policy(
                DefaultClassifier,
                stop::attempts(5),
                wait::fixed(DELAY), // 10ms, larger than the 3ms budget below
                Some(Duration::from_millis(8)),
            ),
        );
        match step {
            Step::Continue {
                delay, total_wait, ..
            } => {
                assert_eq!(delay, Duration::from_millis(3));
                assert_eq!(total_wait, Duration::from_millis(3));
            }
            Step::Done { .. } => panic!("expected Continue, got Done"),
        }
    }
}
