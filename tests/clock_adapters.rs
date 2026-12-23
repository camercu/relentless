//! Behavior tests for the runtime clock adapters (ADR-0005).
//!
//! Each adapter pairs a coherent `now` source with its runtime's wait, so the
//! read seam and the wait seam come from one value.

mod common;

#[cfg(feature = "tokio-clock")]
mod tokio_clock {
    use core::time::Duration;
    use relentless::clock::{AsyncClock, Clock, TokioClock};

    const WAIT: Duration = Duration::from_millis(50);
    const YEAR: Duration = Duration::from_secs(86_400 * 365);

    /// The headline coherence win: under `tokio::time::pause`, one value
    /// supplies both `now` and the wait, so awaited waits are visible to the
    /// read seam without wiring two matching sources.
    #[tokio::test(start_paused = true)]
    async fn paused_time_wait_advances_now_coherently() {
        let clock = TokioClock::new();
        let before = clock.now();

        clock.wait_async(WAIT).await;

        let advanced = clock.now().saturating_sub(before);
        assert!(
            advanced >= WAIT,
            "paused-time wait must advance the same clock the read seam uses \
             (advanced {advanced:?})"
        );
    }

    /// GIVEN a wait longer than `tokio::time::Instant` can represent
    /// WHEN it is awaited under paused time
    /// THEN it completes early at Tokio's far-future ceiling instead of
    ///      advancing `now()` by the requested duration — the one place the
    ///      `Clock` contract's "advance by at least the waited duration"
    ///      cannot hold. Characterized here so the rustdoc ceiling and the
    ///      runtime cannot drift apart silently.
    #[tokio::test(start_paused = true)]
    async fn a_wait_past_the_representable_ceiling_completes_early() {
        let clock = TokioClock::new();
        let before = clock.now();

        clock.wait_async(Duration::MAX).await;

        let advanced = clock.now().saturating_sub(before);
        assert!(
            advanced < Duration::MAX,
            "expected saturation below the requested duration"
        );
        assert!(
            advanced > YEAR * 20,
            "expected Tokio's multi-decade ceiling, advanced {advanced:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn now_is_monotonically_nondecreasing() {
        let clock = TokioClock::new();
        let first = clock.now();
        let second = clock.now();
        assert!(second >= first);
    }

    /// A shared reference is itself an `AsyncClock` (blanket impl), so a
    /// caller can inject `&clock` and keep the handle.
    #[tokio::test(start_paused = true)]
    async fn a_shared_reference_is_itself_an_async_clock() {
        async fn takes_async_clock<C: AsyncClock>(clock: C) {
            clock.wait_async(WAIT).await;
        }
        let clock = TokioClock::new();
        let before = clock.now();
        takes_async_clock(&clock).await;
        assert!(clock.now().saturating_sub(before) >= WAIT);
    }
}

#[cfg(feature = "futures-timer-clock")]
mod futures_timer_clock {
    use crate::common::block_on;
    use core::time::Duration;
    use relentless::clock::{AsyncClock, Clock, FuturesTimerClock};

    const WAIT: Duration = Duration::from_millis(10);

    #[test]
    fn wait_advances_now_by_at_least_the_requested_duration() {
        let clock = FuturesTimerClock::new();
        let before = clock.now();

        block_on(clock.wait_async(WAIT));

        assert!(clock.now().saturating_sub(before) >= WAIT);
    }

    /// Regression (SPEC 15.5): building a wait for a saturated duration must
    /// not panic. `futures-timer` < 3.0.4 overflowed `Instant + Duration`
    /// inside `Delay::new` for durations near `Duration::MAX`.
    #[test]
    fn building_a_max_duration_wait_does_not_panic() {
        let clock = FuturesTimerClock::new();
        let _wait = clock.wait_async(Duration::MAX);
        // Deliberately never awaited: a ~584-year wait never completes.
    }
}

#[cfg(feature = "embassy-clock")]
mod embassy_clock {
    use core::sync::atomic::{AtomicU64, Ordering};
    use core::task::{Context, Waker};
    use core::time::Duration;
    use relentless::clock::{AsyncClock, Clock, EmbassyClock};

    // A nonzero origin makes adding the largest relative delay overflow.
    struct TickDriver(AtomicU64);
    embassy_time_driver::time_driver_impl!(static DRIVER: TickDriver = TickDriver(AtomicU64::new(1)));

    impl embassy_time_driver::Driver for TickDriver {
        fn now(&self) -> u64 {
            self.0.load(Ordering::Relaxed)
        }

        fn schedule_wake(&self, at: u64, _: &Waker) {
            assert_eq!(at, u64::MAX);
        }
    }

    #[test]
    fn elapsed_time_tracks_the_driver_from_the_clock_origin() {
        let clock = EmbassyClock::new();
        assert_eq!(clock.now(), Duration::ZERO);
        DRIVER.0.fetch_add(embassy_time::TICK_HZ, Ordering::Relaxed);
        assert_eq!(clock.now(), Duration::from_secs(1));
    }

    #[test]
    fn saturated_delay_schedules_the_last_representable_tick() {
        let mut wait = core::pin::pin!(EmbassyClock::new().wait_async(Duration::MAX));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(wait.as_mut().poll(&mut cx).is_pending());
    }
}

/// Smoke tests: each runtime clock adapter satisfies the async engine's bound.
#[cfg(feature = "tokio-clock")]
#[test]
fn tokio_clock_adapter_is_available() {
    let policy = relentless::RetryPolicy::new().stop(relentless::stop::attempts(1));
    let result: relentless::RetryResult<i32, &str> = crate::common::block_on(
        policy
            .retry_async(|_| async { Ok::<i32, &str>(crate::common::ARBITRARY_VALUE) })
            .clock(relentless::clock::TokioClock::new())
            .call(),
    );
    assert_eq!(result, Ok(crate::common::ARBITRARY_VALUE));
}

#[cfg(all(feature = "embassy-clock", target_os = "none"))]
#[test]
fn embassy_clock_adapter_is_available() {
    let policy = relentless::RetryPolicy::new().stop(relentless::stop::attempts(1));
    let result: relentless::RetryResult<i32, &str> = crate::common::block_on(
        policy
            .retry_async(|_| async { Ok::<i32, &str>(crate::common::ARBITRARY_VALUE) })
            .clock(relentless::clock::EmbassyClock::new())
            .call(),
    );
    assert_eq!(result, Ok(crate::common::ARBITRARY_VALUE));
}

#[cfg(all(feature = "gloo-timers-clock", target_arch = "wasm32"))]
#[test]
fn gloo_clock_adapter_is_available() {
    fn zero_now() -> core::time::Duration {
        core::time::Duration::ZERO
    }
    let policy = relentless::RetryPolicy::new().stop(relentless::stop::attempts(1));
    let result: relentless::RetryResult<i32, &str> = crate::common::block_on(
        policy
            .retry_async(|_| async { Ok::<i32, &str>(crate::common::ARBITRARY_VALUE) })
            .clock(relentless::clock::GlooClock::with_now(zero_now))
            .call(),
    );
    assert_eq!(result, Ok(crate::common::ARBITRARY_VALUE));
}

#[cfg(feature = "futures-timer-clock")]
#[test]
fn futures_timer_clock_adapter_is_available() {
    let policy = relentless::RetryPolicy::new().stop(relentless::stop::attempts(1));
    let result: relentless::RetryResult<i32, &str> = crate::common::block_on(
        policy
            .retry_async(|_| async { Ok::<i32, &str>(crate::common::ARBITRARY_VALUE) })
            .clock(relentless::clock::FuturesTimerClock::new())
            .call(),
    );
    assert_eq!(result, Ok(crate::common::ARBITRARY_VALUE));
}
