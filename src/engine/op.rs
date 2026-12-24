//! The operation abstraction shared by the blocking and async builders.
//!
//! A builder stores its operation behind [`Operation`]: `retry(|state| ...)`
//! takes an `FnMut(RetryState) -> O`, and `retry_async` its async twin. The op-anchored classifier methods bound
//! `F: Operation<M, Output = O>`, which — through the blanket impls — still
//! pins `O` to the closure's output, so inline classifiers keep inferring with
//! no annotations.

use crate::state::RetryState;
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll};
use core::time::Duration;
pub(super) use sealed::Dispatch;

/// A retry scheduled by the engine, before the wait starts.
///
/// Passed to [`Retry::on_retry`](crate::Retry::on_retry). The observer can
/// inspect the outcome without cloning it or holding it across the wait.
#[derive(Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct RetryScheduled<'a, O> {
    /// One-based number of the attempt that just completed.
    pub attempt: u32,
    /// Time since the run began, sampled after the operation and before classification.
    pub elapsed: Duration,
    /// Requested backoff after timeout clamping. May be zero.
    pub delay: Duration,
    /// The value the classifier returned in [`Verdict::Retry`](crate::Verdict::Retry).
    /// A poll can retry an `Ok` value, and a classifier can replace the outcome.
    pub outcome: &'a O,
}

// Copying a borrowed event does not require copying its outcome.
impl<O> Copy for RetryScheduled<'_, O> {}

impl<O> Clone for RetryScheduled<'_, O> {
    fn clone(&self) -> Self {
        *self
    }
}

/// An operation paired with its [`on_retry`](crate::Retry::on_retry) observer.
///
/// This occupies the operation slot of [`Retry`](crate::Retry). Helpers
/// generic over [`Operation`] accept both plain and observed operations.
#[derive(Debug)]
pub struct Observed<F, H> {
    pub(super) op: F,
    pub(super) observer: H,
}

/// Mode marker: the execution blocks the calling thread while it waits.
///
/// Chosen by the entry point: [`retry`](crate::retry) and
/// [`RetryPolicy::retry`](crate::RetryPolicy::retry) start a `Blocking` execution.
/// Never constructed; it only selects which `Operation` and clock a builder
/// needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Blocking {}

/// Mode marker: the execution is a future that awaits its waits.
///
/// Chosen by the entry point: [`retry_async`](crate::retry_async) and
/// [`RetryPolicy::retry_async`](crate::RetryPolicy::retry_async) start an
/// `Async` execution. Never constructed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Async {}

// The items here are `pub` because public signatures mention them, and in a
// private module so no other crate can name them: that is what seals
// `Operation` and `Attempt`.
#[allow(unreachable_pub)]
mod sealed {
    use super::{Async, Attempt, Blocking, Operation, RetryScheduled};
    use crate::state::RetryState;
    use core::future::Future;

    /// Restricts [`Attempt`] to its two blanket impls.
    pub trait Sealed<M> {}
    impl<T> Sealed<Blocking> for T {}
    impl<F: Future> Sealed<Async> for F {}

    // A generic Operation bound exposes supertrait methods even when this
    // module is private. Only the drivers can supply this token.
    pub struct Dispatch;

    /// Only closures and the per-run observer adapter can drive attempts.
    pub trait SealedOp<M> {
        fn notify_retry(
            &mut self,
            _: Dispatch,
            _event: RetryScheduled<'_, <Self as Operation<M>>::Output>,
        ) where
            Self: Sized + Operation<M>,
        {
        }
    }
    impl<M, R: Attempt<M>, F: FnMut(RetryState) -> R> SealedOp<M> for F {}

    /// Names the token `poll_attempt` takes in each mode.
    pub trait Mode {
        type Token;
    }
    // Uninhabited: no blocking attempt can ever be polled.
    impl Mode for Blocking {
        type Token = core::convert::Infallible;
    }
    // Polling an async attempt is polling its future, so anyone may do it.
    impl Mode for Async {
        type Token = ();
    }
}

/// What one call of an [`Operation`] yields in mode `M`: the outcome itself in
/// [`Blocking`] mode, or a future of it in [`Async`] mode.
///
/// Sealed: every type implements `Attempt<Blocking>` with itself as `Output`,
/// and every future implements `Attempt<Async>` with the future's output. It
/// appears in bounds only as the item bound on [`Operation::Call`]; consumer
/// code never names it.
///
/// No other crate can add a mode or an implementation:
///
/// ```compile_fail
/// use core::pin::Pin;
/// use core::task::{Context, Poll};
/// use relentless::{Async, Attempt};
///
/// struct NotAFuture;
///
/// impl Attempt<Async> for NotAFuture {
///     type Output = ();
///     fn poll_attempt(self: Pin<&mut Self>, _: &mut Context<'_>, _: ()) -> Poll<()> {
///         Poll::Ready(())
///     }
/// }
/// ```
pub trait Attempt<M>: sealed::Sealed<M> {
    /// The outcome the attempt produces.
    type Output;

    // The `M: Mode` bound sits on the method, not the trait, so code generic
    // over the mode can name `Attempt<M>` (and `Operation<M>`) without it.
    #[doc(hidden)]
    fn poll_attempt(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        token: <M as sealed::Mode>::Token,
    ) -> Poll<Self::Output>
    where
        M: sealed::Mode;
}

impl<T> Attempt<Blocking> for T {
    type Output = T;

    fn poll_attempt(
        self: Pin<&mut T>,
        _cx: &mut Context<'_>,
        token: core::convert::Infallible,
    ) -> Poll<T> {
        match token {}
    }
}

impl<F: Future> Attempt<Async> for F {
    type Output = F::Output;

    fn poll_attempt(self: Pin<&mut F>, cx: &mut Context<'_>, _token: ()) -> Poll<F::Output> {
        self.poll(cx)
    }
}

/// The operation a builder retries, in mode `M` ([`Blocking`] or [`Async`]).
///
/// Implemented for `FnMut(RetryState) -> R` closures and their [`Observed`]
/// wrappers. Name it in the bounds of code generic over a configured builder:
///
/// - `F: Operation<Blocking, Output = O>` to run a blocking builder;
/// - `F: Operation<Async, Output = O>` to await an async one.
///
/// To require a `Send` retry future, add `Call: Send` and bound every other
/// builder parameter `Send` as well — the operation itself, the classifier,
/// the stop and wait strategies, and the clock with its wait
/// future: `F: Operation<Async, Output = O, Call: Send> + Send,
/// C: Decide<O> + Send, Cl: AsyncClock<Wait: Send> + Send`, and so on.
///
/// A struct field that stores the async retry future repeats the future's own
/// bounds, `F: Operation<Async>` and `Cl: AsyncClock`.
///
/// A closure that returns a future implements both modes, which is why the
/// entry point chooses the mode rather than inferring it.
///
/// # Examples
///
/// A helper that finishes any configured blocking builder:
///
/// ```
/// use relentless::clock::VirtualClock;
/// use relentless::stop::Stop;
/// use relentless::wait::Wait;
/// use relentless::{Blocking, Decide, Operation, Retry, RetryError, SyncClock, retry};
///
/// fn finish<F, C, S, W, Cl, O>(
///     builder: Retry<Blocking, F, C, S, W, Cl>,
/// ) -> Result<C::R, RetryError<C::A, O>>
/// where
///     F: Operation<Blocking, Output = O>,
///     C: Decide<O>,
///     S: Stop,
///     W: Wait,
///     Cl: SyncClock,
/// {
///     builder.call()
/// }
///
/// let builder = retry(|_| Ok::<u32, &str>(1)).clock(VirtualClock::new());
/// assert_eq!(finish(builder), Ok(1));
/// ```
///
/// The trait is sealed. Callers supply closures at the entry points:
///
/// ```compile_fail
/// use relentless::{Blocking, Operation, RetryState};
///
/// struct Ping;
///
/// impl Operation<Blocking> for Ping {
///     type Output = Result<(), ()>;
///     type Call = Result<(), ()>;
///     fn call_op(&mut self, _state: RetryState) -> Self::Call {
///         Ok(())
///     }
/// }
/// ```
///
/// A generic helper can run an attempt, but only the engine can dispatch
/// a retry notification:
///
/// ```compile_fail
/// use relentless::{Blocking, Operation, RetryScheduled};
///
/// fn replay<F: Operation<Blocking>>(op: &mut F, event: RetryScheduled<'_, F::Output>) {
///     op.notify_retry(event);
/// }
/// ```
pub trait Operation<M>: sealed::SealedOp<M> {
    /// The outcome an attempt produces.
    ///
    /// An associated type, so `F: Operation<M>` determines the outcome as
    /// `FnMut(..) -> O` does; classifier closures infer their parameter from it.
    type Output;
    /// What running the operation once returns: the outcome itself in
    /// `Blocking` mode, a future of it in `Async` mode.
    type Call: Attempt<M, Output = Self::Output>;
    /// Runs one attempt, given the current retry state.
    fn call_op(&mut self, state: RetryState) -> Self::Call;
}

impl<M, R, F> Operation<M> for F
where
    F: FnMut(RetryState) -> R,
    R: Attempt<M>,
{
    type Output = R::Output;
    type Call = R;
    fn call_op(&mut self, state: RetryState) -> R {
        (self)(state)
    }
}

impl<M, F, H> sealed::SealedOp<M> for Observed<F, H>
where
    F: Operation<M>,
    H: FnMut(RetryScheduled<'_, F::Output>),
{
    fn notify_retry(
        &mut self,
        _: Dispatch,
        event: RetryScheduled<'_, <Self as Operation<M>>::Output>,
    ) {
        (self.observer)(event);
    }
}

impl<M, F, H> Operation<M> for Observed<F, H>
where
    F: Operation<M>,
    H: FnMut(RetryScheduled<'_, F::Output>),
{
    type Output = F::Output;
    type Call = F::Call;

    fn call_op(&mut self, state: RetryState) -> Self::Call {
        self.op.call_op(state)
    }
}

/// Turns a blocking call result into its outcome.
///
/// An identity function the compiler needs: the blocking driver holds an
/// `F::Call` and must hand on an `F::Output`. With `A` unbounded here the
/// blanket impl normalizes the return type to `A`; at the call site the item
/// bound on [`Operation::Call`] normalizes it to `F::Output`. Assigning the
/// call result directly is rejected as a type mismatch.
pub(crate) fn ready_outcome<A>(attempt: A) -> <A as Attempt<Blocking>>::Output {
    attempt
}
