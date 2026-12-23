//! The blocking driver.
//!
//! A [`Blocking`] [`Retry`] runs the shared decision core in a loop that
//! sleeps on a [`SyncClock`]. The async driver lives in `async_engine`.

use super::builder::Retry;
use super::elapsed::Elapsed;
use super::op::{Blocking, Dispatch, Operation, RetryScheduled, ready_outcome};
use super::step::{Progress, Step, step};
use super::{FallibleRetryError, RetryError, RetryStats, StopReason};
use crate::clock::{Clock, FallibleSyncClock, SyncClock, SystemClock};
use crate::decision::{Decide, DefaultClassifier};
use crate::policy::RetryPolicy;
use crate::state::RetryState;
use crate::stop::{Stop, StopAfterAttempts};
use crate::wait::{Wait, WaitExponential};
use core::{convert::Infallible, time::Duration};

/// Default builder returned by [`retry`].
type DefaultRetry<F> =
    Retry<Blocking, F, DefaultClassifier, StopAfterAttempts, WaitExponential, SystemClock>;

/// Begins a classifier-driven retry from an operation.
///
/// The operation receives the [`RetryState`] (attempt number, elapsed time,
/// previous delay); ignore it with `|_|`. Defaults: `stop::attempts(3)`,
/// `wait::exponential(100ms)`, the default classifier, and
/// [`SystemClock`]. Without `std`, and on `wasm32-unknown-unknown` (no OS
/// clock), `.clock(...)` must be set before `.call()`.
///
/// For an operation that returns a future, use
/// [`retry_async`](crate::retry_async). Passed here, the future itself becomes
/// the outcome, which the default classifier cannot classify.
pub fn retry<F, O>(op: F) -> DefaultRetry<F>
where
    F: FnMut(RetryState) -> O,
{
    Retry::from_policy(op, RetryPolicy::new())
}

impl<F, C, S, W, Cl, O> Retry<Blocking, F, C, S, W, Cl>
where
    F: Operation<Blocking, Output = O>,
    C: Decide<O>,
    S: Stop,
    W: Wait,
    Cl: SyncClock,
{
    /// Drives the retry loop to completion.
    ///
    /// Returns `Ok(value)` on the classifier's first
    /// [`Verdict::Return`](crate::decision::Verdict::Return),
    /// `Err(RetryError::Aborted { .. })` on a
    /// [`Verdict::Abort`](crate::decision::Verdict::Abort), and
    /// `Err(RetryError::Exhausted { .. })` when the stop strategy fires (or the
    /// timeout is exceeded) while the classifier still wants to retry.
    ///
    /// # Errors
    ///
    /// Returns [`RetryError`] on abort or exhaustion.
    ///
    /// # Panics
    ///
    /// Panics, in debug builds only, if the injected [`Clock`](crate::clock::Clock) reports an
    /// elapsed reading below one it already reported — a violation of
    /// [`Clock::now`](crate::clock::Clock::now)'s monotonicity precondition. Release builds clamp
    /// instead, so a broken clock cannot un-spend the timeout budget either
    /// way; the assertion exists to surface the broken clock in its
    /// implementor's own tests. No clock shipped with this crate can trigger
    /// it.
    pub fn call(self) -> Result<C::R, RetryError<C::A, O>> {
        self.call_with_stats().0
    }

    /// Drives the retry loop and returns both the result and the
    /// [`RetryStats`]. On exhaustion, [`RetryStats::exhaustion_cause`] identifies
    /// the stop strategy, timeout, or both.
    ///
    /// # Errors
    ///
    /// Returns [`RetryError`] on abort or exhaustion.
    ///
    /// # Panics
    ///
    /// Panics, in debug builds only, if the injected [`Clock`](crate::clock::Clock) reports an
    /// elapsed reading below one it already reported — see
    /// [`call`](Self::call).
    #[expect(clippy::type_complexity, reason = "builder type-state parameters")]
    pub fn call_with_stats(self) -> (Result<C::R, RetryError<C::A, O>>, RetryStats) {
        let (result, stats) = self.run_with_wait(|clock, delay, last| {
            drop(last);
            clock.wait(delay);
            Ok::<_, (Infallible, O)>(())
        });
        (
            result.map_err(|error| match error {
                FallibleRetryError::Retry(error) => error,
                FallibleRetryError::WaitFailed { source, .. } => match source {},
            }),
            stats,
        )
    }
}

impl<F, C, S, W, Cl, O> Retry<Blocking, F, C, S, W, Cl>
where
    F: Operation<Blocking, Output = O>,
    C: Decide<O>,
    S: Stop,
    W: Wait,
    Cl: FallibleSyncClock,
{
    /// Runs with a blocking clock whose wait can fail.
    ///
    /// The driver holds the classifier's `Verdict::Retry` outcome during each
    /// wait so it can return it on failure. Release resources such as lock
    /// guards before returning an outcome if they must be free during backoff.
    ///
    /// # Errors
    /// Returns [`FallibleRetryError`] on abort, exhaustion, or wait failure.
    /// A wait failure retains the last outcome and prevents another attempt.
    ///
    /// # Panics
    /// Panics in debug builds if the injected clock moves backwards.
    pub fn call_fallible(self) -> Result<C::R, FallibleRetryError<C::A, O, Cl::Error>> {
        self.call_fallible_with_stats().0
    }

    /// Runs with a fallible blocking clock and returns the result and stats.
    ///
    /// As with [`call_fallible`](Self::call_fallible), the driver holds the
    /// retry outcome and its resources until the wait finishes.
    /// A failed wait contributes any elapsed time to `total_elapsed`. It
    /// adds neither an attempt nor a completed wait to the stats and leaves
    /// [`RetryStats::exhaustion_cause`] empty.
    ///
    /// # Errors
    /// Returns [`FallibleRetryError`] on abort, exhaustion, or wait failure.
    ///
    /// # Panics
    /// Panics in debug builds if the injected clock moves backwards.
    #[expect(clippy::type_complexity, reason = "builder type-state parameters")]
    pub fn call_fallible_with_stats(
        self,
    ) -> (
        Result<C::R, FallibleRetryError<C::A, O, Cl::Error>>,
        RetryStats,
    ) {
        self.run_with_wait(|clock, delay, last| {
            clock.try_wait(delay).map_err(|source| (source, last))
        })
    }
}

impl<F, C, S, W, Cl, O> Retry<Blocking, F, C, S, W, Cl>
where
    F: Operation<Blocking, Output = O>,
    C: Decide<O>,
    S: Stop,
    W: Wait,
    Cl: Clock,
{
    #[expect(clippy::type_complexity, reason = "builder type-state parameters")]
    fn run_with_wait<E>(
        mut self,
        mut wait: impl FnMut(&Cl, Duration, O) -> Result<(), (E, O)>,
    ) -> (Result<C::R, FallibleRetryError<C::A, O, E>>, RetryStats) {
        let mut elapsed = Elapsed::start(&self.clock);

        let mut attempt: u32 = 1;
        let mut previous_delay: Option<Duration> = None;
        let mut total_wait = Duration::ZERO;

        loop {
            // One clock read for the before-attempt state and the operation.
            let before_state = RetryState::for_attempt(attempt)
                .with_elapsed(elapsed.read(&self.clock))
                .with_previous_delay(previous_delay);
            let outcome = ready_outcome(self.op.call_op(before_state));

            // Elapsed is re-read after the operation so stop and wait see the time the attempt actually took.
            let post_elapsed = elapsed.read(&self.clock);

            match step(
                Progress {
                    attempt,
                    elapsed: post_elapsed,
                    previous_delay,
                    total_wait,
                },
                outcome,
                &self.policy,
            ) {
                Step::Done { result, stats } => {
                    return (result.map_err(FallibleRetryError::Retry), stats);
                }
                Step::Continue {
                    delay,
                    total_wait: running,
                    last,
                } => {
                    self.op.notify_retry(
                        Dispatch,
                        RetryScheduled {
                            attempt,
                            elapsed: post_elapsed,
                            delay,
                            outcome: &last,
                        },
                    );
                    if delay.is_zero() {
                        drop(last);
                    } else if let Err((source, last)) = wait(&self.clock, delay, last) {
                        return (
                            Err(FallibleRetryError::WaitFailed { source, last }),
                            RetryStats {
                                attempts: attempt,
                                total_elapsed: elapsed.read(&self.clock),
                                total_wait,
                                stop_reason: StopReason::WaitFailed,
                                exhaustion_cause: None,
                            },
                        );
                    }
                    total_wait = running;
                    previous_delay = Some(delay);
                    attempt = attempt.saturating_add(1);
                }
            }
        }
    }
}
