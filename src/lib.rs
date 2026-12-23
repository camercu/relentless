//! Retry and polling for Rust — with composable strategies, policy reuse, and
//! first-class support for polling workflows where `Ok(_)` doesn't always mean
//! "done."
//!
//! Most retry libraries handle the simple case well: call a function, retry on
//! error, back off. `relentless` handles that too, but it also handles the cases
//! those libraries make awkward:
//!
//! - **Classification, not just error-retry.** Each completed outcome is sorted
//!   into *return*, *retry*, or *abort* ([`Verdict`]), so polling
//!   (`Ok("pending")` means "keep going"), a sought-after `Err`, or a
//!   non-`Result` poll enum can drive the loop directly. Use
//!   [`.until(done)`](Retry::until) for polling and
//!   [`.decide(closure)`](Retry::decide) for full control.
//! - **Policy reuse**, where a single [`RetryPolicy`] captures your retry rules and
//!   gets shared across multiple call sites — no duplicated builder chains.
//! - **Strategy composition**, where
//!   `wait::fixed(50ms) + wait::exponential(100ms)` and
//!   `stop::attempts(5) | stop::elapsed(2s)` express complex behavior in one line.
//! - **Stats**, where a run reports how many attempts it took, how long it
//!   spent waiting, and why it stopped.
//!
//! All of this works in sync and async code, across `std`, `no_std`, and `wasm`
//! targets.
//!
//! # Quick start
//!
//! [`retry`] (and [`retry_async`] for futures) wraps an operation. Defaults: 3
//! attempts, exponential backoff from 100 ms, retry on any `Err`. The operation
//! receives a [`RetryState`] with the attempt number and elapsed time; ignore
//! it with `|_|`.
//!
//! ```
//! use relentless::retry;
//! use relentless::clock::VirtualClock;
//!
//! let result = retry(|state| {
//!     if state.attempt >= 2 { Ok(state.attempt) } else { Err("not yet") }
//! })
//! .clock(VirtualClock::new())
//! .call();
//!
//! assert_eq!(result.unwrap(), 2);
//! ```
//!
//! # Customizing retry behavior
//!
//! Builder methods control **when** to retry, **how long** to wait, and **when**
//! to stop. Import [`Wait`] for methods like `.cap()` and `.full_jitter()`,
//! or use `relentless::prelude::*` for all the strategy traits.
//!
//! ```
//! use core::time::Duration;
//! use relentless::clock::VirtualClock;
//! use relentless::{Wait, retry, stop, wait};
//!
//! let result = retry(|_| Err::<(), &str>("boom"))
//!     .when(|e| *e == "boom")
//!     .wait(
//!         wait::exponential(Duration::from_millis(100))
//!             .full_jitter()
//!             .cap(Duration::from_secs(5)),
//!     )
//!     .stop(stop::attempts(3))
//!     .clock(VirtualClock::new())
//!     .call();
//!
//! assert!(result.is_err());
//! ```
//!
//! To set a shared time budget across attempts and sleeps, add
//! [`.timeout(dur)`](Retry::timeout). It works alongside the stop strategy,
//! not through it, and is checked between attempts, never during one. See
//! [Cancellation] for the runtime-agnostic deadline pattern.
//!
//! [Cancellation]: #cancellation
//!
//! # Policy reuse
//!
//! [`RetryPolicy`] captures retry rules once. Compose wait strategies with `+`
//! and stop strategies with `|` or `&`. A shared wall-clock deadline can travel
//! with the policy too via [`.timeout(dur)`](RetryPolicy::timeout); a per-call
//! [`.timeout()`](Retry::timeout) on the built retry replaces it for that call.
//!
//! ```
//! use core::time::Duration;
//! use relentless::clock::VirtualClock;
//! use relentless::{RetryPolicy, stop, wait};
//!
//! let policy = RetryPolicy::new()
//!     .wait(
//!         wait::fixed(Duration::from_millis(50))
//!             + wait::exponential(Duration::from_millis(100)),
//!     )
//!     .stop(stop::attempts(5) | stop::elapsed(Duration::from_secs(30)));
//!
//! // Same policy, different operations.
//! let a = policy.retry(|_| Ok::<_, &str>("a")).clock(VirtualClock::new()).call();
//! let b = policy.retry(|_| Ok::<_, &str>("b")).clock(VirtualClock::new()).call();
//!
//! assert_eq!(a.unwrap(), "a");
//! assert_eq!(b.unwrap(), "b");
//! ```
//!
//! # Polling for a condition
//!
//! Use [`.until(done)`](Retry::until) to keep retrying until an `Ok` value
//! satisfies `done`. Where [`.when()`](Retry::when) tests the error,
//! `.until()` tests the value, and retries everything else.
//!
//! ```
//! use relentless::clock::VirtualClock;
//! use relentless::RetryPolicy;
//!
//! #[derive(Debug, PartialEq)]
//! enum Status { Pending, Done }
//!
//! let mut count = 0;
//! let result = RetryPolicy::new()
//!     .until(|s: &Status| *s == Status::Done)
//!     .retry(|_| {
//!         count += 1;
//!         Ok::<_, &str>(if count >= 2 { Status::Done } else { Status::Pending })
//!     })
//!     .clock(VirtualClock::new())
//!     .call();
//!
//! assert_eq!(result.unwrap(), Status::Done);
//! ```
//!
//! A probe with no error to carry can return `Option` (`None` retries,
//! `Some(v)` returns `v`) or `ControlFlow` (`Continue` retries, `Break(b)`
//! returns `b`) and skip `.until`: both classify themselves. See [`Outcome`].
//! A probe that can also fail hard returns `Result<Option<T>, E>` and passes
//! [`some_or_abort`] to `.decide`: `None` retries, `Err` aborts.
//!
//! ## Attempt-only loops
//!
//! N back-to-back attempts with no wait between them need no retry library.
//! Write a `for` loop.
//!
//! # Observing retries
//!
//! Use [`.on_retry()`](Retry::on_retry) to see **scheduled retries** before
//! waiting. Each [`RetryScheduled`] pairs the outcome chosen by the classifier
//! with the delay after timeout clamping. Terminal failures stay with the
//! caller. A failed wait or a dropped async future can prevent a scheduled
//! attempt from starting.
//!
//! ```
//! use relentless::{clock::VirtualClock, retry};
//! use std::io;
//!
//! let read = || Err::<(), _>(io::Error::from(io::ErrorKind::TimedOut));
//! let (result, stats) = retry(|_| read())
//!     .when(|error| error.kind() == io::ErrorKind::TimedOut)
//!     .on_retry(|event| {
//!         if let Err(error) = event.outcome {
//!             eprintln!("attempt {} failed ({error}), retry in {:?}", event.attempt, event.delay);
//!         }
//!     })
//!     .clock(VirtualClock::new())
//!     .call_with_stats();
//! if let Err(error) = result {
//!     eprintln!("{} after {} attempts ({error})", stats.stop_reason, stats.attempts);
//! }
//! ```
//!
//! To log a failed attempt **only when another attempt starts**, keep the
//! error in the operation closure. The next [`RetryState`] supplies the
//! previous delay after timeout clamping. This is the scheduled duration,
//! which can differ from the time actually spent waiting.
//!
//! ```
//! use core::time::Duration;
//! use relentless::{clock::VirtualClock, retry, wait};
//!
//! let mut previous = None;
//! let mut retries = Vec::new();
//! let result = retry(|state| {
//!     if let (Some(error), Some(delay)) = (previous.take(), state.previous_delay) {
//!         retries.push((error, delay));
//!     }
//!     let outcome = Err::<(), _>("busy");
//!     previous = outcome.as_ref().err().copied();
//!     outcome
//! })
//! .wait(wait::fixed(Duration::from_secs(2)))
//! .timeout(Duration::from_secs(1))
//! .clock(VirtualClock::new())
//! .call();
//!
//! assert_eq!(retries, [("busy", Duration::from_secs(1))]);
//! assert_eq!(result.unwrap_err().into_last_error(), Some("busy"));
//! ```
//!
//! For an owned error, save its formatted message instead. Handle the final
//! result once after the loop. [`RetryStats`] reports completed attempts,
//! requested backoff for completed waits and the [`StopReason`].
//!
//! ## Why retries ran out
//!
//! On [`StopReason::Exhausted`], [`RetryStats::exhaustion_cause`] identifies
//! the stop strategy, the timeout, or both. A run can hit its attempt limit
//! exactly at the deadline. The same elapsed time alone cannot tell you
//! whether another attempt would have been allowed.
//!
//! ```
//! use core::time::Duration;
//! use relentless::{ExhaustionCause, clock::VirtualClock, retry, stop, wait};
//!
//! let budget = Duration::from_secs(1);
//! let (_, stats) = retry(|_| Err::<(), _>("busy"))
//!     .stop(stop::attempts(2))
//!     .wait(wait::fixed(budget))
//!     .timeout(budget)
//!     .clock(VirtualClock::new())
//!     .call_with_stats();
//!
//! assert_eq!(stats.attempts, 2);
//! assert_eq!(stats.total_wait, budget);
//! assert_eq!(stats.exhaustion_cause, Some(ExhaustionCause::Both));
//! ```
//!
//! # Error handling
//!
//! The retry loop returns `Ok(R)` — the value the classifier accepted — on
//! success. On failure `.call()` and `.call_with_stats()` return a [`RetryError`]
//! with one of two variants:
//!
//! - `Exhausted { last }` — the stop strategy fired (or the timeout elapsed)
//!   while the classifier still wanted to retry. `last` is the final *whole*
//!   outcome (on the `Result` path a `Result<T, E>`, because polling with
//!   [`.until()`](Retry::until) can exhaust while the last outcome was an
//!   unaccepted `Ok`, e.g. a job stuck at `Pending`).
//! - `Aborted { last }` — the classifier rejected the outcome as fatal. On the
//!   `.when` path `last` is the bare error `E`. `.until` never aborts.
//!
//! With a [`FallibleSyncClock`], [`Retry::call_fallible`] and
//! [`Retry::call_fallible_with_stats`] wrap these errors in [`FallibleRetryError::Retry`].
//! If the wait fails, [`FallibleRetryError::WaitFailed`] carries the clock error
//! and the outcome the classifier chose to retry. No further attempt runs.
//!
//! If your caller needs to distinguish an abort from exhaustion, return
//! [`RetryResult<T, E>`](RetryResult) directly. It keeps the original error
//! and the reason the run stopped, without an `expect` or a conversion.
//!
//! ```
//! use relentless::{retry, RetryResult, SyncClock};
//! use std::io;
//!
//! fn fetch(
//!     mut read: impl FnMut() -> io::Result<String>,
//!     clock: impl SyncClock,
//! ) -> RetryResult<String, io::Error> {
//!     retry(|_| read())
//!         .when(|e| e.kind() == io::ErrorKind::TimedOut)
//!         .clock(clock)
//!         .call()
//! }
//! # let err = fetch(|| Err(io::ErrorKind::PermissionDenied.into()), relentless::clock::VirtualClock::new()).unwrap_err();
//! # assert_eq!(err.stop_reason(), relentless::StopReason::Aborted);
//! # assert_eq!(err.last_error().unwrap().kind(), io::ErrorKind::PermissionDenied);
//! ```
//!
//! If the caller only needs the underlying error, the following helpers
//! apply to `RetryError<E, Result<T, E>>`. [`RetryError::last_error`] borrows the
//! error and [`RetryError::into_last_error`] takes ownership. With the default
//! classifier or `.when`, every `Ok` returns immediately, so a failed run
//! always has an `E`. Polling with `.until` can exhaust on `Ok`, in which
//! case these helpers return `None`. For a custom classifier with a different
//! abort type, [`RetryError::into_last`] gives the whole outcome on exhaustion.
//!
//! ```
//! use relentless::{clock::VirtualClock, retry};
//!
//! let result: Result<(), &str> = retry(|_| Err::<(), _>("denied"))
//!     .when(|e| *e == "busy")
//!     .clock(VirtualClock::new())
//!     .call()
//!     .map_err(|e| e.into_last_error().expect("when returns every Ok"));
//! assert_eq!(result, Err("denied"));
//! ```
//!
//! To distinguish an abort from exhaustion, match the retry error directly.
//!
//! ```
//! use relentless::clock::VirtualClock;
//! use relentless::{retry, RetryError};
//!
//! match retry(|_| Err::<(), &str>("boom")).clock(VirtualClock::new()).call() {
//!     Ok(val) => println!("success: {val:?}"),
//!     Err(RetryError::Exhausted { last }) => println!("gave up: {last:?}"),
//!     Err(RetryError::Aborted { last }) => println!("aborted: {last}"),
//!     // `RetryError` is `#[non_exhaustive]`; match future variants here.
//!     Err(_) => {}
//! }
//! ```
//!
//! # Classifying an outcome three ways
//!
//! When an outcome has more than two meanings, [`.decide()`](Retry::decide)
//! sorts it directly into a [`Verdict`]. Here a job poll is three-way: `Done`
//! is the success value, `Failed` aborts, and `Pending` retries — no need to
//! encode "still working" as an error.
//!
//! ```
//! use relentless::clock::VirtualClock;
//! use relentless::{retry, stop, RetryError, Verdict};
//!
//! #[derive(Debug)]
//! enum Job {
//!     Pending,
//!     Done(String),   // the report we want
//!     Failed(String), // a terminal failure
//! }
//!
//! let mut polls = 0;
//! let report = retry(|_| {
//!     polls += 1;
//!     Ok::<_, &str>(if polls < 3 { Job::Pending } else { Job::Failed("disk full".into()) })
//! })
//! .decide(|outcome| match outcome {
//!     Ok(Job::Done(report)) => Verdict::Return(report),
//!     Ok(Job::Failed(why)) => Verdict::Abort(why),
//!     other => Verdict::Retry(other),
//! })
//! .stop(stop::attempts(20))
//! .clock(VirtualClock::new())
//! .call();
//!
//! assert!(matches!(report, Err(RetryError::Aborted { last }) if last == "disk full"));
//! ```
//!
//! A job stuck at `Pending` would exhaust after 20 attempts as
//! `Err(Exhausted { last: Ok(Job::Pending) })`.
//!
//! # Retrying for a specific outcome
//!
//! The classifier — not the `Result` variant — decides which outcome is
//! "success", so you can retry *until an error appears* and deliver that error
//! through `Ok`. Return [`Decision::Return`] for the outcome you are probing
//! for; there is no need to smuggle a found failure out through an error:
//!
//! ```
//! use relentless::clock::VirtualClock;
//! use relentless::{retry, stop, Decision};
//!
//! let mut attempts = 0;
//! let found = retry(|_| {
//!     attempts += 1;
//!     if attempts >= 3 { Err("crash") } else { Ok(()) }
//! })
//! .decide(|o| match o {
//!     Err(e) => Decision::Return(e), // the failure we sought is the success
//!     Ok(()) => Decision::Retry(o),
//! })
//! .stop(stop::attempts(10))
//! .clock(VirtualClock::new())
//! .call();
//!
//! assert_eq!(found.unwrap(), "crash");
//! ```
//!
//! # Cancellation
//!
//! - **Async:** dropping a retry future drops its pending operation or sleep.
//!   Use `Drop` for cleanup. Cancellation needs a chance to run. Zero delays
//!   yield, but an immediately ready operation and positive wait can repeat
//!   in a single poll. See the `async-cancel` example.
//! - **Sync:** check a flag in the operation and use [`.when()`](Retry::when)
//!   to exclude the cancellation error from retries. The default classifier
//!   retries every `Err`. See the `sync-cancel` example.
//! - **Both:** [`.timeout()`](Retry::timeout) checks the budget after each
//!   attempt. It cannot interrupt a running operation or sleep.
//!
//! # Custom wait strategies
//!
//! Implement [`Wait`] to build your own wait strategies. All combinators
//! ([`.cap()`](Wait::cap), [`.full_jitter()`](Wait::full_jitter),
//! [`.chain()`](Wait::chain), `+`) work on any `Wait` implementor.
//!
//! ```
//! use core::time::Duration;
//! use relentless::{RetryState, Wait, wait};
//!
//! struct CustomWait(Duration);
//!
//! impl Wait for CustomWait {
//!     fn next_wait(&self, _state: &RetryState) -> Duration {
//!         self.0
//!     }
//! }
//!
//! let strategy = CustomWait(Duration::from_millis(20))
//!     .cap(Duration::from_millis(15))
//!     .chain(wait::fixed(Duration::from_millis(50)), 2);
//!
//! let state = RetryState::for_attempt(3);
//! assert_eq!(strategy.next_wait(&state), Duration::from_millis(50));
//! ```
//!
//! # Feature flags
//!
//! | Flag | Purpose |
//! |------|---------|
//! | `std` (default) | [`clock::SystemClock`] default for sync retries (not on `wasm32-unknown-unknown`), `std::error::Error` on `RetryError` |
//! | `alloc` | Boxed policies, `clock::Recording` wait recorder |
//! | `tokio-clock` | `clock::TokioClock` async clock adapter (not on `wasm32-unknown-unknown`) |
//! | `embassy-clock` | `clock::EmbassyClock` async clock adapter (the application links the embassy time driver) |
//! | `gloo-timers-clock` | `clock::GlooClock` async clock adapter (wasm32; needs a caller-supplied now-source) |
//! | `futures-timer-clock` | `clock::FuturesTimerClock` async clock adapter (not on `wasm32-unknown-unknown`) |
//!
//! Async retry does not require `alloc`. Sync `std` builds default to
//! [`clock::SystemClock`], so `.clock(...)` is optional there, except on
//! `wasm32-unknown-unknown`, which has no OS clock. `std` itself still builds
//! on that target; pass a clock there and keep default features on.
//!
//! Every adapter above is an [`clock::AsyncClock`]. The only [`clock::SyncClock`]
//! implementors are [`clock::SystemClock`] (`std` only, not on
//! `wasm32-unknown-unknown`) and [`clock::VirtualClock`] (for tests), so a `no_std` *sync* retry implements
//! [`clock::Clock`] + [`clock::SyncClock`] over its own tick source — see the
//! [`clock`] module docs.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]
// A `pub` item inside a private module compiles clean and still shows up in
// public signatures and `where` bounds — where a consumer cannot name it and
// rustdoc renders it as a dead token. This lint is what turns that from a
// review question into a build failure.
#![warn(unreachable_pub)]

// Compile-test README code examples as doctests.
// Gated on `tokio-clock` because the async example uses `clock::TokioClock`.
#[cfg(all(doctest, feature = "tokio-clock"))]
#[doc = include_str!("../README.md")]
mod readme_doctests {}

#[cfg(feature = "alloc")]
extern crate alloc;

#[cfg(feature = "std")]
extern crate std;

pub mod clock;
mod decision;
mod engine;
mod policy;
mod state;
pub mod stop;
pub mod wait;

pub use clock::{AsyncClock, Clock, FallibleSyncClock, SyncClock};
pub use decision::{
    ClosureClassifier, Decision, DefaultClassifier, Outcome, Until, Verdict, When, some_or_abort,
};
// `Decide`/`IntoDecision` are sealed engine-facing classifier traits: users
// never implement them. `Decide` is documented because code generic over a
// configured builder names it in bounds (`C: Decide<O>`, `C::R`, `C::A`).
// `IntoDecision` only bounds the `.decide` argument, so it stays hidden to
// keep the surface on the names users write (`Decision`/`Verdict`/`Outcome`).
pub use decision::Decide;
#[doc(hidden)]
pub use decision::IntoDecision;
pub use engine::{
    ExhaustionCause, FallibleRetryError, Retry, RetryError, RetryResult, RetryScheduled,
    RetryStats, StopReason, retry, retry_async,
};
// The builder's type-state plumbing. You never write these to *use* the
// crate — you pass closures and `.await` or `.call()` the result — but they
// stand in the `where` bounds and return types of `Retry`, so
// storing a configured builder in a struct field, or returning one from a
// helper, means writing them out. Unreachable names there would be a dead end,
// and dead tokens on the crate's own entry-point pages.
pub use engine::{Async, Blocking, Observed, Operation};
// Sealed: the item bound on `Operation::Call`. Reachable because that bound is
// public, hidden because no consumer writes it.
#[doc(hidden)]
pub use engine::Attempt;
// The async builder future types: you `.await` `.call()` rather than naming
// them, so they are reachable (as the return type) but not featured.
#[doc(hidden)]
pub use engine::{AsyncRun, DropStats};
pub use policy::RetryPolicy;
pub use state::RetryState;
pub use stop::Stop;
pub use wait::Wait;

/// Commonly used traits, glob-imported to enable the builder DSL.
///
/// The combinator methods (`.cap()`, `.full_jitter()`, `.chain()` on [`Wait`];
/// `.or()`/`.and()` on [`Stop`]) are trait methods, so the trait must be in scope to call them. Glob-import this module
/// to bring them all in at once:
///
/// ```
/// use relentless::prelude::*;
/// use relentless::wait;
/// use core::time::Duration;
///
/// // `.full_jitter()` and `.cap()` resolve without naming `Wait`.
/// let _ = wait::exponential(Duration::from_millis(100))
///     .full_jitter()
///     .cap(Duration::from_secs(5));
/// ```
///
/// Operator composition (`+` on waits, `|`/`&` on stops) works without any
/// trait imports — the prelude is only needed for the method-form combinators
/// and implementing custom strategies.
///
/// Strategy constructors (`wait::exponential`, `stop::attempts`, …) are *not*
/// re-exported here; import them explicitly by name.
pub mod prelude {
    pub use crate::{AsyncClock, Clock, Stop, SyncClock, Wait};
}
