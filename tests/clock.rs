//! Behavior tests for the unified clock abstraction (ADR-0005).
//!
//! One injected value owns both the read seam (`Clock::now`) and the wait seam
//! (`SyncClock::wait` / `AsyncClock::wait_async`), so elapsed time and waits
//! can never desync.

mod common;

use common::{ARBITRARY_ATTEMPTS, ARBITRARY_DELAY, RecordingClock};

use core::cell::Cell;
use core::future::Future;
use core::pin::pin;
use core::task::{Context, Poll, Waker};
use core::time::Duration;

#[cfg(feature = "alloc")]
use relentless::clock::Recording;
use relentless::clock::{AsyncClock, Clock, SyncClock, VirtualClock};
use relentless::{RetryPolicy, stop, wait};

const ARBITRARY_DURATION: Duration = Duration::from_millis(10);

/// Polls `future` once with a no-op waker.
fn poll_once<F: Future>(future: &mut core::pin::Pin<&mut F>) -> Poll<F::Output> {
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    future.as_mut().poll(&mut cx)
}

#[test]
fn virtual_clock_starts_at_time_zero() {
    let clock = VirtualClock::new();
    assert_eq!(clock.now(), Duration::ZERO);
}

#[test]
fn sync_wait_advances_now_by_exactly_the_requested_duration() {
    let clock = VirtualClock::new();
    clock.wait(ARBITRARY_DURATION);
    assert_eq!(clock.now(), ARBITRARY_DURATION);
    clock.wait(ARBITRARY_DURATION);
    assert_eq!(clock.now(), ARBITRARY_DURATION * 2);
}

#[test]
fn advance_moves_now() {
    let clock = VirtualClock::new();
    clock.advance(ARBITRARY_DURATION);
    assert_eq!(clock.now(), ARBITRARY_DURATION);
}

#[test]
fn async_wait_advances_on_first_poll_not_at_creation() {
    let clock = VirtualClock::new();
    let future = (&clock).wait_async(ARBITRARY_DURATION);
    // Building the future must not advance time: the engine may race or cancel
    // the wait before ever polling it (ADR-0005 open item: poll-time advance).
    assert_eq!(clock.now(), Duration::ZERO);

    let mut future = pin!(future);
    assert_eq!(poll_once(&mut future), Poll::Ready(()));
    assert_eq!(clock.now(), ARBITRARY_DURATION);
}

#[test]
fn async_wait_advances_exactly_once_across_polls() {
    let clock = VirtualClock::new();
    let mut future = pin!((&clock).wait_async(ARBITRARY_DURATION));
    assert_eq!(poll_once(&mut future), Poll::Ready(()));
    assert_eq!(poll_once(&mut future), Poll::Ready(()));
    assert_eq!(clock.now(), ARBITRARY_DURATION);
}

#[test]
fn dropping_an_unpolled_async_wait_does_not_advance_time() {
    let clock = VirtualClock::new();
    drop((&clock).wait_async(ARBITRARY_DURATION));
    assert_eq!(clock.now(), Duration::ZERO);
}

#[test]
fn sync_and_async_waits_flow_through_the_same_now() {
    let clock = VirtualClock::new();
    clock.wait(ARBITRARY_DURATION);
    let mut future = pin!((&clock).wait_async(ARBITRARY_DURATION));
    assert_eq!(poll_once(&mut future), Poll::Ready(()));
    assert_eq!(clock.now(), ARBITRARY_DURATION * 2);
}

#[test]
fn virtual_time_saturates_at_duration_max() {
    let clock = VirtualClock::new();
    clock.advance(Duration::MAX);
    clock.wait(ARBITRARY_DURATION);
    assert_eq!(clock.now(), Duration::MAX);
}

#[test]
fn a_shared_reference_is_itself_a_sync_clock() {
    // `&VirtualClock` satisfies the same bounds as an owned clock, so a test
    // can hand the engine a borrow and keep the handle for assertions.
    fn takes_sync_clock<C: SyncClock>(clock: C) -> Duration {
        clock.wait(ARBITRARY_DURATION);
        clock.now()
    }
    let clock = VirtualClock::new();
    assert_eq!(takes_sync_clock(&clock), ARBITRARY_DURATION);
    assert_eq!(clock.now(), ARBITRARY_DURATION);
}

#[cfg(feature = "std")]
mod system_clock {
    use super::*;
    use relentless::clock::SystemClock;

    #[test]
    fn now_is_monotonically_nondecreasing() {
        let clock = SystemClock;
        let first = clock.now();
        let second = clock.now();
        assert!(second >= first);
    }

    #[test]
    fn wait_blocks_for_at_least_the_requested_duration() {
        // `thread::sleep` guarantees an at-least bound, so this cannot flake.
        let clock = SystemClock;
        let before = clock.now();
        clock.wait(ARBITRARY_DURATION);
        assert!(clock.now().saturating_sub(before) >= ARBITRARY_DURATION);
    }
}

/// A `Clock` that violates the documented monotonicity precondition: `now()`
/// alternates between zero and [`SAWTOOTH_PEAK`] on successive reads.
///
/// Not contrived — the most obvious hand-written clock reads wall time
/// (`SystemTime::now()`), which an NTP step or a VM resume moves backwards.
/// Each engine reads the clock twice per attempt, so an alternating clock puts
/// every stop/timeout check on the low phase.
struct SawtoothClock {
    high: Cell<bool>,
}

const SAWTOOTH_PEAK: Duration = Duration::from_secs(10);
/// Well under `SAWTOOTH_PEAK`, so a single honest reading exceeds it.
const SAWTOOTH_TIMEOUT: Duration = Duration::from_secs(1);
/// Escape hatch so a regression fails the test instead of hanging it.
const RUNAWAY_ATTEMPTS: u32 = 1_000;

impl SawtoothClock {
    /// Starts on the peak so the *next* read — the engine's baseline — is
    /// zero. A baseline taken at the peak would leave every later reading
    /// below it, which no amount of engine bookkeeping can recover from.
    fn new() -> Self {
        Self {
            high: Cell::new(true),
        }
    }
}

impl Clock for SawtoothClock {
    fn now(&self) -> Duration {
        let high = !self.high.get();
        self.high.set(high);
        if high { SAWTOOTH_PEAK } else { Duration::ZERO }
    }
}

impl SyncClock for SawtoothClock {
    fn wait(&self, _dur: Duration) {}
}

/// GIVEN a `Clock` whose `now()` moves backwards between reads
/// WHEN a retry loop bounded only by `.timeout()` runs against it
/// THEN the timeout still fires: the engine remembers the highest elapsed
///      reading, so a backwards jump cannot un-spend the budget and turn a
///      bounded retry into an unbounded one.
///
/// In a debug build the engine's `debug_assert!` catches the broken clock
/// first and panics, which is the diagnostic half of the same fix; the
/// clamping half is what keeps a release build bounded. One test covers both
/// because only the profile decides which one is reached.
#[test]
#[cfg_attr(
    debug_assertions,
    should_panic(expected = "monotonically non-decreasing")
)]
fn a_backwards_clock_cannot_un_spend_the_timeout_budget() {
    let clock = SawtoothClock::new();
    let attempts = Cell::new(0_u32);

    let result = relentless::retry(|_| {
        attempts.set(attempts.get() + 1);
        if attempts.get() >= RUNAWAY_ATTEMPTS {
            return Ok(());
        }
        Err::<(), &str>("boom")
    })
    .stop(relentless::stop::never())
    .timeout(SAWTOOTH_TIMEOUT)
    .clock(&clock)
    .call();

    assert!(
        matches!(result, Err(relentless::RetryError::Exhausted { .. })),
        "the timeout must fire; got {result:?} after {} attempts",
        attempts.get()
    );
    // The sawtooth sequence is deterministic, so the exhaustion point is too:
    // the first post-attempt reading is already the peak, well past the
    // budget. Pinning it catches an off-by-one in the timeout comparison that
    // the variant check alone would let through.
    assert_eq!(
        attempts.get(),
        1,
        "the budget is spent by the first reading"
    );
}

impl AsyncClock for SawtoothClock {
    type Wait = core::future::Ready<()>;

    fn wait_async(&self, _dur: Duration) -> Self::Wait {
        core::future::ready(())
    }
}

/// The async driver keeps its elapsed baseline in a pinned field rather than a
/// local, so it is separate code from the sync driver's and needs its own
/// proof. Same clock, same guarantee, same debug/release split.
#[test]
#[cfg_attr(
    debug_assertions,
    should_panic(expected = "monotonically non-decreasing")
)]
fn a_backwards_clock_cannot_un_spend_the_async_timeout_budget() {
    let clock = SawtoothClock::new();
    let attempts = Cell::new(0_u32);

    let mut future = pin!(
        relentless::retry_async(|_| {
            attempts.set(attempts.get() + 1);
            let bail = attempts.get() >= RUNAWAY_ATTEMPTS;
            async move {
                if bail {
                    Ok(())
                } else {
                    Err::<(), &str>("boom")
                }
            }
        })
        .stop(relentless::stop::never())
        .timeout(SAWTOOTH_TIMEOUT)
        .clock(&clock)
        .call()
    );

    let result = loop {
        if let Poll::Ready(result) = poll_once(&mut future) {
            break result;
        }
    };

    assert!(
        matches!(result, Err(relentless::RetryError::Exhausted { .. })),
        "the timeout must fire; got {result:?} after {} attempts",
        attempts.get()
    );
    assert_eq!(
        attempts.get(),
        1,
        "the budget is spent by the first reading"
    );
}

/// Engine-level acceptance: the retry engines driven end-to-end by a
/// `VirtualClock`, exactly as a consumer testing their own retry policies
/// would — deterministic backoff assertions with no real sleeping.
#[cfg(feature = "alloc")]
mod engine_integration {
    use super::*;
    use crate::common::block_on;
    use relentless::{retry, retry_async, stop, wait};
    use std::vec;

    const INITIAL_BACKOFF: Duration = Duration::from_millis(100);

    /// GIVEN exponential backoff from 100ms and a 3-attempt budget
    /// WHEN an always-failing operation runs against a `VirtualClock`
    /// THEN the recorded waits are exactly the backoff schedule (1→2, 2→3)
    #[test]
    fn records_exponential_backoff_schedule() {
        let clock = Recording::new(VirtualClock::new());

        let result = retry(|_| Err::<(), &str>("boom"))
            .wait(wait::exponential(INITIAL_BACKOFF))
            .stop(stop::attempts(3))
            .clock(&clock)
            .call();

        assert!(result.is_err());
        assert_eq!(
            clock.waits(),
            vec![Duration::from_millis(100), Duration::from_millis(200)]
        );
    }

    /// GIVEN a fresh `VirtualClock`
    /// WHEN a retried operation waits through it
    /// THEN virtual time advances by the sum of the waits
    #[test]
    fn waiting_advances_virtual_time() {
        let clock = VirtualClock::new();

        let _ = retry(|_| Err::<(), &str>("boom"))
            .wait(wait::exponential(INITIAL_BACKOFF))
            .stop(stop::attempts(3))
            .clock(&clock)
            .call();

        assert_eq!(clock.now(), Duration::from_millis(300));
    }

    /// GIVEN a 250ms timeout budget and a fixed 100ms wait, both on one clock
    /// WHEN the operation never succeeds
    /// THEN the run terminates deterministically with the final wait clamped
    ///      to the remaining budget
    #[test]
    fn timeout_runs_deterministically_on_virtual_time() {
        let clock = Recording::new(VirtualClock::new());

        let result = retry(|_| Err::<(), &str>("boom"))
            .wait(wait::fixed(Duration::from_millis(100)))
            .stop(stop::never())
            .clock(&clock)
            .timeout(Duration::from_millis(250))
            .call();

        assert!(result.is_err());
        assert_eq!(
            clock.waits(),
            vec![
                Duration::from_millis(100),
                Duration::from_millis(100),
                Duration::from_millis(50)
            ]
        );
    }

    /// GIVEN a zero-delay strategy over a multi-attempt budget
    /// WHEN an always-failing operation runs against a `VirtualClock`
    /// THEN `waits()` stays empty — it counts performed sleeps, not
    ///      inter-attempt gaps, so the natural
    ///      `waits().len() == attempts - 1` does not hold
    ///
    /// The engine behaviour underneath (SPEC 3.2.8 skips the clock entirely
    /// for a zero delay) is pinned by `wait.rs::zero_duration_sleep_is_skipped`
    /// on more feature configurations than this test runs on. What is pinned
    /// *here* is the recorder's side of it, which is what
    /// `VirtualClock::waits`'s rustdoc promises.
    #[test]
    fn zero_delay_records_no_waits() {
        let clock = Recording::new(VirtualClock::new());

        let result = retry(|_| Err::<(), &str>("boom"))
            .wait(wait::fixed(Duration::ZERO))
            .stop(stop::attempts(4))
            .clock(&clock)
            .call();

        assert!(result.is_err());
        assert_eq!((clock.waits(), clock.now()), (vec![], Duration::ZERO));
    }

    /// GIVEN an operation that succeeds on the first attempt
    /// WHEN it runs against a `VirtualClock`
    /// THEN no waits are recorded and virtual time stays at zero
    #[test]
    fn first_attempt_success_records_nothing() {
        let clock = Recording::new(VirtualClock::new());

        let result = retry(|_| Ok::<_, &str>(42)).clock(&clock).call();

        assert_eq!(result.unwrap(), 42);
        assert_eq!((clock.waits(), clock.now()), (vec![], Duration::ZERO));
    }

    /// GIVEN an operation that advances the clock manually (simulating slow
    ///       attempts)
    /// WHEN the elapsed budget is exceeded inside the operation with no waits
    /// THEN the stop strategy fires on virtual elapsed time
    #[test]
    fn manual_advance_consumes_elapsed_budget() {
        let clock = VirtualClock::new();

        let result = retry(|_| {
            clock.advance(Duration::from_millis(100));
            Err::<(), &str>("boom")
        })
        .wait(wait::fixed(Duration::ZERO))
        .stop(stop::elapsed(Duration::from_millis(250)))
        .clock(&clock)
        .call();

        assert!(result.is_err());
        assert_eq!(clock.now(), Duration::from_millis(300));
    }

    /// GIVEN the async engine waiting through the same virtual clock type
    /// WHEN an always-failing operation runs
    /// THEN the recorded waits match the sync engine's schedule
    #[test]
    fn async_engine_records_backoff_schedule() {
        let clock = Recording::new(VirtualClock::new());

        let result = block_on(
            retry_async(|_| core::future::ready(Err::<(), &str>("boom")))
                .wait(wait::exponential(INITIAL_BACKOFF))
                .stop(stop::attempts(3))
                .clock(&clock)
                .call(),
        );

        assert!(result.is_err());
        assert_eq!(
            clock.waits(),
            vec![Duration::from_millis(100), Duration::from_millis(200)]
        );
    }
}

#[test]
fn shared_references_forward_both_clock_seams() {
    // `&&VirtualClock` reaches the blanket `&C` impls rather than the direct
    // `&VirtualClock` one.
    let clock = VirtualClock::new();
    let by_ref = &clock;
    let nested = &by_ref;

    common::block_on(AsyncClock::wait_async(&nested, ARBITRARY_DURATION));
    assert_eq!(Clock::now(&nested), ARBITRARY_DURATION);
    SyncClock::wait(&nested, ARBITRARY_DURATION);
    assert_eq!(clock.now(), ARBITRARY_DURATION * 2);
}

#[test]
fn clock_receives_computed_delay() {
    let clock = RecordingClock::new();
    let policy = RetryPolicy::new()
        .stop(stop::attempts(ARBITRARY_ATTEMPTS))
        .wait(wait::fixed(ARBITRARY_DELAY));

    let _ = policy.retry(|_| Err::<i32, _>("fail")).clock(&clock).call();

    let durations = clock.waits();
    // The wait is injected between attempts, not after the last one.
    assert_eq!(durations.len(), (ARBITRARY_ATTEMPTS - 1) as usize);
    for d in &durations {
        assert_eq!(*d, ARBITRARY_DELAY);
    }
}

#[cfg(feature = "alloc")]
mod recording {
    use super::{ARBITRARY_DURATION, poll_once};
    use core::pin::pin;
    use core::time::Duration;
    use relentless::clock::{AsyncClock, Clock, Recording, SyncClock, VirtualClock};

    #[test]
    fn a_sync_wait_is_recorded() {
        let clock = Recording::new(VirtualClock::new());
        clock.wait(ARBITRARY_DURATION);
        assert_eq!(clock.waits(), vec![ARBITRARY_DURATION]);
    }

    #[test]
    fn a_sync_wait_reaches_the_inner_clock() {
        let clock = Recording::new(VirtualClock::new());
        clock.wait(ARBITRARY_DURATION);
        assert_eq!(clock.now(), ARBITRARY_DURATION);
    }

    #[test]
    fn waits_are_recorded_in_request_order() {
        let clock = Recording::new(VirtualClock::new());
        clock.wait(Duration::from_millis(1));
        clock.wait(Duration::from_millis(2));
        assert_eq!(
            clock.waits(),
            vec![Duration::from_millis(1), Duration::from_millis(2)]
        );
    }

    #[test]
    fn an_unpolled_async_wait_is_not_recorded() {
        let clock = Recording::new(VirtualClock::new());
        drop((&clock).wait_async(ARBITRARY_DURATION));
        assert_eq!(clock.waits(), Vec::new());
    }

    #[test]
    fn overlapping_waits_keep_request_order_across_both_modes() {
        let clock = Recording::new(VirtualClock::new());
        let first = ARBITRARY_DURATION * 2;
        let second = ARBITRARY_DURATION;
        let mut earlier = pin!((&clock).wait_async(first));
        let mut later = pin!((&clock).wait_async(second));
        clock.wait(first + second);
        assert!(poll_once(&mut later).is_ready());
        assert_eq!(clock.waits(), [second, first + second]);
        assert!(poll_once(&mut earlier).is_ready());
        assert_eq!(clock.waits(), [first, second, first + second]);
    }

    #[cfg(feature = "tokio-clock")]
    #[tokio::test(start_paused = true)]
    async fn dropping_a_retry_during_a_pending_wait_leaves_no_record() {
        use relentless::{clock::TokioClock, retry_async};

        let clock = Recording::new(TokioClock::new());
        let mut scheduled = 0;
        let mut calls = 0;
        {
            let mut run = pin!(
                retry_async(|_| {
                    calls += 1;
                    core::future::ready(None::<()>)
                })
                .clock(&clock)
                .on_retry(|_| scheduled += 1)
                .call()
            );
            assert!(poll_once(&mut run).is_pending());
            assert!(poll_once(&mut run).is_pending());
        }
        assert_eq!(scheduled, 1);
        assert_eq!(calls, 1);
        assert!(clock.waits().is_empty());
    }

    #[test]
    fn a_completed_async_wait_is_recorded_once() {
        let clock = Recording::new(VirtualClock::new());
        let mut future = pin!((&clock).wait_async(ARBITRARY_DURATION));
        assert!(poll_once(&mut future).is_ready());
        assert!(poll_once(&mut future).is_ready());
        assert_eq!(clock.waits(), vec![ARBITRARY_DURATION]);
    }

    #[test]
    fn a_completed_async_wait_reaches_the_inner_clock() {
        let clock = Recording::new(VirtualClock::new());
        let mut future = pin!((&clock).wait_async(ARBITRARY_DURATION));
        assert!(poll_once(&mut future).is_ready());
        assert_eq!(clock.now(), ARBITRARY_DURATION);
    }
}
