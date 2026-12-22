//! A clock wrapper that records every wait it performs.

use super::{AsyncClock, Clock, SyncClock};
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll};
use core::time::Duration;
use pin_project_lite::pin_project;

/// Wraps a clock and records each wait the engine performs, in request order.
///
/// Reads and waits pass through to the wrapped clock unchanged, so wrapping
/// never alters timing. Use it in tests to assert a backoff schedule:
///
/// ```
/// use core::time::Duration;
/// use relentless::clock::{Recording, VirtualClock};
/// use relentless::{retry, stop, wait};
///
/// let clock = Recording::new(VirtualClock::new());
/// let _ = retry(|_| Err::<(), &str>("busy"))
///     .stop(stop::attempts(3))
///     .wait(wait::fixed(Duration::from_millis(10)))
///     .clock(&clock)
///     .call();
/// assert_eq!(clock.waits(), [Duration::from_millis(10); 2]);
/// ```
///
/// A shared borrow (`&Recording<C>`) is an [`AsyncClock`] whenever `&C` is
/// one. Async waits appear only after completion, in the order they were
/// requested. Dropping a pending wait leaves no entry.
///
/// Only available with the `alloc` feature: the record is a `Vec` that grows
/// by one entry per wait.
#[derive(Debug, Default)]
pub struct Recording<C> {
    inner: C,
    next_request: Cell<u64>,
    waits: RefCell<Vec<(u64, Duration)>>,
}

impl<C> Recording<C> {
    /// Wraps `inner` with an empty record.
    #[must_use]
    pub const fn new(inner: C) -> Self {
        Self {
            inner,
            next_request: Cell::new(0),
            waits: RefCell::new(Vec::new()),
        }
    }

    /// Returns every wait performed so far, in request order.
    ///
    /// The engine skips the clock for a zero delay, so zero-delay waits are
    /// absent and the count is of performed sleeps, not of gaps between
    /// attempts. The returned `Vec` is a snapshot.
    #[must_use]
    pub fn waits(&self) -> Vec<Duration> {
        let mut waits = self.waits.borrow_mut();
        waits.sort_unstable_by_key(|&(request, _)| request);
        waits.iter().map(|&(_, dur)| dur).collect()
    }

    // Reserve only a number, so cancelled waits never grow the log.
    fn request_id(&self) -> u64 {
        let id = self.next_request.get();
        self.next_request.set(id.wrapping_add(1));
        id
    }

    /// Returns the wrapped clock.
    #[must_use]
    pub fn inner(&self) -> &C {
        &self.inner
    }
}

impl<C: Clock> Clock for Recording<C> {
    fn now(&self) -> Duration {
        self.inner.now()
    }
}

impl<C: SyncClock> SyncClock for Recording<C> {
    fn wait(&self, dur: Duration) {
        let request = self.request_id();
        self.inner.wait(dur);
        self.waits.borrow_mut().push((request, dur));
    }
}

impl<'clock, C> AsyncClock for &'clock Recording<C>
where
    C: Clock,
    &'clock C: AsyncClock,
{
    type Wait = RecordingWait<'clock, <&'clock C as AsyncClock>::Wait>;

    fn wait_async(&self, dur: Duration) -> Self::Wait {
        RecordingWait {
            entry: Some((self.request_id(), dur)),
            inner: (&self.inner).wait_async(dur),
            waits: &self.waits,
        }
    }
}

pin_project! {
    /// Future returned by [`Recording`]'s [`AsyncClock::wait_async`]: the wrapped
    /// clock's wait future, recorded once it completes.
    #[derive(Debug)]
    #[must_use = "futures do nothing unless polled"]
    pub struct RecordingWait<'clock, W> {
        #[pin]
        inner: W,
        waits: &'clock RefCell<Vec<(u64, Duration)>>,
        entry: Option<(u64, Duration)>,
    }
}

impl<W: Future<Output = ()>> Future for RecordingWait<'_, W> {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = self.project();
        let polled = this.inner.poll(cx);
        if polled.is_ready() {
            if let Some(entry) = this.entry.take() {
                this.waits.borrow_mut().push(entry);
            }
        }
        polled
    }
}
