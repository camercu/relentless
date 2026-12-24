# relentless specification

This document is the normative behavior and public-API contract for
`relentless`. It defines what the crate guarantees at runtime and which items
are part of the supported surface. It does not prescribe internal file layout,
development workflow, or historical migration steps.

## 1. Overview

`relentless` is a Rust library for retrying fallible operations and polling for
conditions. It models retries with three composable parts:

- a **classifier**: how each outcome is sorted into return / retry / abort
- `Wait`: how long to wait between attempts
- `Stop`: when to stop retrying

The classifier consumes each outcome **by value** and returns a three-way
[`Verdict`](#34-classifier), so the retry decision is independent of `Result`
semantics — a sought-after `Err`, a non-`Result` poll enum, or a search state
can each drive the loop directly. The common `Result` case retries on any `Err`
by default; `.decide(...)` installs a custom classifier, and `.when(f)` /
`.until(f)` are `Result`-shaped shortcuts over it.

The same model applies to sync and async execution. Policies are reusable, the clock
and stats are configured per execution, and the crate supports `std`,
`no_std`, `wasm32`, and embedded-oriented environments.

Polling for a condition is expressed with `.until(f)` ("retry until the `Ok`
value satisfies `f`"); retrying selected errors with `.when(f)` ("retry the
error while `f` holds"). Both set the classifier slot. See Classifier for
details.

## 2. Support matrix

The crate is `#![no_std]` unconditionally. Feature flags add capabilities on
top of that base.

|Capability                              |`core` only|`alloc`|`std`|
|----------------------------------------|-----------|-------|-----|
|`Stop`, `Wait`, classifier, state types |yes        |yes    |yes  |
|Sync retry with explicit `.clock(...)`  |yes        |yes    |yes  |
|Sync retry with the default `SystemClock`|no        |no     |yes  |
|Async retry with explicit `.clock(...)` |yes        |yes    |yes  |
|Free functions `retry`, `retry_async`   |yes        |yes    |yes  |
|`VirtualClock`                          |yes        |yes    |yes  |
|`Recording` (wait recorder)             |no         |yes    |yes  |
|`std::error::Error` on `RetryError`     |no         |no     |yes  |

Runtime clock adapters are feature-gated separately (see 12.1):

- `tokio-clock`: `clock::TokioClock` (not on `wasm32-unknown-unknown`)
- `embassy-clock`: `clock::EmbassyClock`
- `gloo-timers-clock`: `clock::GlooClock` on `wasm32`
- `futures-timer-clock`: `clock::FuturesTimerClock` (not on
  `wasm32-unknown-unknown`)

`alloc` is not required for async retry itself. Within the clock module it
gates only `Recording`, the wait recorder (see 12.5).

## 3. Core abstractions

The public model centers on the classifier plus the `Stop`, `Wait`, and clock
traits, and a reusable policy type. The strategy traits (`Stop`, `Wait`, and
the clock family) use `&self` receivers; the engine-facing
classifier trait (`Decide`) also uses `&self`, so one classifier serves every
attempt. Strategies that need internal mutation use interior mutability
(`Cell`, `AtomicUsize`).

> The uniform `&self` model means strategies are trivially shareable,
> cloneable, and object-safe without requiring wrapper types or `Arc`.

### 3.1 Stop

`Stop` decides whether the retry loop should terminate after a completed
attempt. Composition methods are provided directly on the trait with
`where Self: Sized` bounds, following the `Iterator` pattern.

```rust
pub trait Stop {
    fn should_stop(&self, state: &RetryState) -> bool;

    fn or<S: Stop>(self, other: S) -> stop::StopAny<Self, S>
    where Self: Sized { ... }

    fn and<S: Stop>(self, other: S) -> stop::StopAll<Self, S>
    where Self: Sized { ... }
}
```

**3.1.1** `should_stop` uses `&self` and `&RetryState`; not generic over T or E.

**3.1.2** The `|` operator is equivalent to `.or()` and `&` is equivalent to `.and()`. Both sides are always evaluated (no short-circuit) so that stateful strategies receive every `should_stop` call.

Built-in strategies:

- `stop::attempts(n: u32) -> StopAfterAttempts`
- `stop::elapsed(dur: Duration) -> StopAfterElapsed`
- `stop::never() -> StopNever`

Stop semantics:

- `stop::attempts(n)` treats `n` as the maximum number of completed attempts
- **3.1.3** `attempts` fires when `state.attempt >= n`; `n = 1` means "run at most one attempt"
- **3.1.4** `attempts(0)` panics at runtime and fails to compile in a const
  context
- **3.1.4.1** The leaf constructors `attempts`, `elapsed`, `never`, `fixed`,
  `linear` and `exponential` are `const fn`, so a strategy can be a `const`
  item. Combinators and `RetryPolicy` builder methods are not: they drop the
  value they replace, which a `const fn` cannot do for a generic type
- **3.1.5** `stop::elapsed(dur)` fires when `state.elapsed >= dur`
- **3.1.6** `stop::never()` always returns false

### 3.2 Wait

`Wait` returns the delay that should be applied before the next attempt.
Composition and builder methods are provided directly on the trait with
`where Self: Sized` bounds.

```rust
pub trait Wait {
    fn next_wait(&self, state: &RetryState) -> Duration;

    fn cap(self, max: Duration) -> wait::WaitCapped<Self>
    where Self: Sized { ... }

    fn jitter(self, max_jitter: Duration) -> wait::Jittered<Self>
    where Self: Sized { ... }

    fn full_jitter(self) -> wait::Jittered<Self>
    where Self: Sized { ... }

    fn equal_jitter(self) -> wait::Jittered<Self>
    where Self: Sized { ... }

    fn chain<W: Wait>(self, other: W, after: u32) -> wait::WaitChain<Self, W>
    where Self: Sized { ... }

    fn add<W: Wait>(self, other: W) -> wait::WaitCombine<Self, W>
    where Self: Sized { ... }
}
```

Built-in strategies:

- `wait::fixed(dur: Duration) -> WaitFixed`
- `wait::linear(initial: Duration, increment: Duration) -> WaitLinear`
- `wait::exponential(initial: Duration) -> WaitExponential`
- `wait::decorrelated_jitter(base: Duration) -> Jittered<WaitFixed>`

Built-in wait semantics:

- **3.2.2** `fixed(dur)` always returns `dur`
- **3.2.3** `linear(initial, increment)` returns
  `initial + (attempt - 1) * increment` with saturating arithmetic
- **3.2.4** `exponential(initial)` returns `initial * 2^(attempt - 1)` with saturating
  arithmetic; `.base(f: f64)` changes the exponential multiplier from the
  default `2.0` — values below `1.0` (including non-finite values) are clamped
  to `1.0`; a base of `1.0` produces a constant delay equal to `initial` on
  every attempt
- **3.2.5** `.chain(other, after)` uses the first strategy when `attempt <= after`, then
  uses `other` when `attempt > after`; when `after` is `0`, the first strategy
  is never consulted
- **3.2.6** the second strategy in `.chain(...)` receives the original global
  `RetryState` unchanged; attempt counting is not rebased at the switch point
- **3.2.7** `.add(other)` combines two strategies by summing their outputs. Equivalent to
  the `+` operator. `(a + b).next_wait(state)` returns
  `a.next_wait(state) + b.next_wait(state)` with saturating arithmetic.

**3.2.1** Wait strategies only compute `Duration`. They do not sleep directly.

**3.2.8** **Zero-duration sleep rule.** When a wait strategy returns `Duration::ZERO`
(or any other mechanism reduces the delay to zero), sleep is skipped entirely —
no sleep call is made, and no clock wait is recorded. This makes
`wait::fixed(Duration::ZERO)` a valid "no delay" strategy for tight polling
loops. All other loop behavior (classification, stop checks) proceeds normally. This
rule is referenced by the Timeout section and the loop pseudocode (step 8).

**3.2.8.1** The sync engine simply proceeds to the next attempt. The async
engine additionally performs a **cooperative yield**: it wakes its own waker
and returns `Poll::Pending`, so the next attempt runs on a later poll. Skipping
the sleep must not mean skipping the yield — a future that never returns
`Pending` owns its executor thread until the whole retry loop finishes, so
timers cannot fire and `select!`, `tokio::time::timeout` and task cancellation
are all defeated; on a current-thread runtime, co-tenant tasks never run again.
The cost is one extra poll per attempt, which is what a "tight polling loop"
must pay to remain a cooperative one. `.timeout()` is checked from inside the
loop and so escapes either way, but only after burning a full core.

### 3.3 Jitter strategies

Three jitter strategies are decorator methods on the `Wait` trait that
transform the inner strategy's output. One is a standalone constructor that
computes delays independently.

In these formulas, `random(lower, upper)` samples an inclusive range in
nanoseconds. The offset from `lower` is capped at `u64::MAX` nanoseconds
(about 585 years). If `upper <= lower` the result is `lower`. Modulo
reduction can bias the distribution toward smaller offsets.

**Additive jitter** (`.jitter(max_jitter)`) adds a random duration in
`[0, max_jitter]` to the inner strategy's output.

```text
output = base + random(0, max_jitter)
```

**3.3.1** Additive jitter output = `base + random(0, max_jitter)`.

**Full jitter** (`.full_jitter()`): replaces the inner strategy's output with
a random value between zero and the computed base. This is the "Full Jitter"
strategy from the [AWS Architecture Blog][aws-jitter]. It produces the lowest total client
work under contention.

```text
output = random(0, base)
```

**3.3.2** Full jitter output = `random(0, base)`.

**Equal jitter** (`.equal_jitter()`): keeps half the computed base and jitters
the other half. This is the "Equal Jitter" strategy from the [AWS Architecture
Blog][aws-jitter]. It guarantees a minimum delay of `base / 2` while still spreading
requests.

```text
output = base / 2 + random(0, base / 2)
```

**3.3.3** Equal jitter output = `base / 2 + random(0, base / 2)`.

**3.3.4** Cloning any `Jittered<W>` strategy (additive, full, or equal jitter) produces
a decorrelated copy — the clone uses a fresh PRNG stream and diverges
immediately, generating a different jitter sequence from the original.
Caveat: instance/clone decorrelation relies on an atomic nonce counter and is
unavailable on targets without pointer-width atomic read-modify-write ops
(e.g. `thumbv6m`); there, default-configured instances and clones share one
stream. Use `.with_nonce(n)` to decorrelate manually on such targets.

**Decorrelated jitter** (`wait::decorrelated_jitter(base)`): a `Jittered`
strategy (over `wait::fixed(base)`) where each delay is random between `base`
and three times the previous delay. This is the "Decorrelated Jitter" strategy
from the [AWS Architecture Blog][aws-jitter]. The feedback (the previous delay)
is read from `RetryState::previous_delay`, so the strategy carries no
per-attempt state of its own (only its PRNG) and is freely shareable across
reused policies.

```text
output = random(base, previous_delay * 3)
```

**3.3.5** Decorrelated jitter output = `random(base, previous_delay * 3)`; on
the first attempt `previous_delay` is `None`, so the output is
`random(base, base * 3)`. Decorrelated jitter composes with `.cap(max)` to bound
the maximum delay.

Because the feedback lives in `RetryState`, the strategy is stateless apart from
its PRNG. **3.3.6** Cloning assigns a fresh PRNG stream so two copies diverge
immediately.

**3.3.7** All jitter strategy types support `.with_seed(u64)` and `.with_nonce(u64)`
for reproducible sequences. `.with_seed(s)` alone fully pins the sequence: it
sets the seed and re-derives the instance nonce from it, replacing any prior
nonce. `.with_nonce(n)` decorrelates same-seed instances; call it after
`.with_seed`, which resets the nonce. Cloning still assigns a fresh nonce
(3.3.4), so a clone diverges from its seeded original.

**3.3.8** Decorators apply in the order written. Each wraps the one before it
and sees only that strategy's output, so `.cap(max)` bounds what it encloses
and nothing outside it. The two orderings are different strategies:

```rust
// Jitter the base, then bound the total: delays are <= 30s.
wait::exponential(Duration::from_millis(100))
    .jitter(Duration::from_secs(5))
    .cap(Duration::from_secs(30))

// Bound the growth, then spread on top: delays are <= 35s.
wait::exponential(Duration::from_millis(100))
    .cap(Duration::from_secs(30))
    .jitter(Duration::from_secs(5))
```

**3.3.8.1** Prefer the second form when the point of the jitter is to
desynchronise clients. Capping *after* additive jitter pins the delay at `max`
for every attempt whose base has reached `max` — with exponential growth that is
every attempt past the first few, so the jitter stops spreading anything at
exactly the point a sustained outage has every client retrying together. Capping
*first* keeps the spread: the delay is `max + random(0, j)`.

**3.3.8.2** This applies only to additive `.jitter(j)`, which can only push a
value up. `.full_jitter()` and `.equal_jitter()` draw at or below the base
(`random(0, base)` and `base/2 + random(0, base/2)`), so a preceding cap bounds
them without collapsing them, and `.cap(max).full_jitter()` spreads over
`[0, max]`.

**3.3.8.3** Ordering is the whole mechanism, so it behaves identically however
the call is spelled — method-call syntax, a generic `W: Wait` bound,
`Box<dyn Wait>`, or UFCS. Nothing rewrites a composition based on the types
involved.

### 3.4 Classifier

The classifier sorts each completed outcome into a three-way `Verdict`. It
consumes the outcome **by value**, so the retry decision is independent of
`Result` semantics.

```rust
pub enum Decision<R, O>   { Return(R), Retry(O) }            // no-abort
pub enum Verdict<R, A, O> { Return(R), Retry(O), Abort(A) }  // abort-capable
```

`O` is the whole outcome the operation produces; `R` is delivered to the caller
on success (`Ok(R)`); `A` is the payload projected on abort. `Decision` has no
abort type parameter (the common case); `Verdict` adds an `Abort(A)` arm. The
sealed `IntoDecision<O>` trait unifies them, so one `.decide` method accepts a
closure returning either.

**3.4.1 Verdict outcomes.**

|verdict     |terminal?|result                                 |
|------------|---------|---------------------------------------|
|`Return(r)` |yes      |`Ok(r)`                                |
|`Abort(a)`  |yes      |`Err(RetryError::Aborted { last: a })` |
|`Retry(o)`  |no       |retry, subject to the stop strategy    |

When the classifier returns `Retry` but the stop strategy fires (or the timeout
elapses), the loop terminates with `RetryError::Exhausted { last: o }`.

**Outcome trait (owned types).**

```rust
pub trait Outcome { type Return; type Abort; fn classify(self) -> Verdict<..>; }
```

- **3.4.2** A blanket `impl<T, E> Outcome for Result<T, E>` is the default path:
  `Ok(v)` → `Return(v)`, any `Err` → `Retry` (`Abort = E`, never produced on the
  default path). A blanket `impl<T> Outcome for Option<T>` covers the canonical
  two-state poll: `Some(v)` → `Return(v)`, `None` → `Retry` (`Abort =
  Infallible`, so exhaustion yields `RetryError::Exhausted { last: None }`). A
  blanket `impl<B, C> Outcome for ControlFlow<B, C>` covers loop control:
  `Break(b)` → `Return(b)`, `Continue(_)` → `Retry` (`Abort = Infallible`), so
  an error carried in `Break(Err(e))` is a `Return` with
  `StopReason::Returned`. Under the `Result` impl, `Result<Option<T>, E>`
  returns `Ok(None)` on the first attempt; 3.4.15 classifies that shape. A
  type you own may implement `Outcome` to classify itself with no `.decide` at
  the call site. The orphan rule reserves `Result`, `Option`, and `ControlFlow`
  for their blanket impls; use `.decide` or a newtype for custom classification.
  The rationale for which standard types receive a blanket impl (and which are
  deferred) is [ADR-0007](adr/0007-blanket-outcome-impls-for-std-types.md).

**Installing a classifier.** The classifier slot is set by, in last-wins order:

- **3.4.3** default — `DefaultClassifier` delegates to `O: Outcome`.
- **3.4.4** `.decide(c)` — a closure `Fn(O) -> impl IntoDecision<O>` (returning
  `Decision` or `Verdict`). On the op-first builders the bound is op-anchored,
  so an inline closure's parameter infers with no annotation; policy-first
  `.decide` defers the bound and needs one parameter annotation.
- **3.4.5** `.when(f)` / `.until(f)` — `Result`-shaped shortcuts (below).

**Shortcuts (`.when` / `.until`).** Each takes a plain closure over one side of
a `Result<T, E>` outcome. On the op-first builders the bound is op-anchored, so
the closure's parameter infers with no annotation; policy-first shortcuts need
one, as policy-first `.decide` does.

- **3.4.6** `.when(f: Fn(&E) -> bool)` tests the error. `Ok(v)` → `Return(v)`;
  `Err(e)` with `f(&e)` → `Retry`; any other `Err(e)` → `Abort(e)` (the bare
  error).
- **3.4.7** `.until(f: Fn(&T) -> bool)` tests the `Ok` value. `Ok(v)` with
  `f(&v)` → `Return(v)`; any other outcome, every `Err` included, → `Retry`. It
  never aborts. Its abort type stays `E`, so both shortcuts yield
  `RetryResult<T, E>`.
- **3.4.8** Rules over the whole outcome — a fatal error during polling, a
  sought-after error, a retried `Ok` — use `.decide`.

`.when(|e| e.is_transient())` reads "retry when transient";
`.until(|s| s.is_ready())` reads "retry until ready."

- **3.4.9**–**3.4.13** (retired with the `Predicate` trait and its factories;
  numbers retained as tombstones so later numbering is stable)

**3.4.14** The engine-facing `Decide<O>` trait (the installed classifier) is
sealed — users never implement it; `Outcome` is the user-implementable trait for
owned outcome types.

**3.4.15** `some_or_abort(o: Result<Option<T>, E>) -> Verdict<T, E,
Result<Option<T>, E>>` is a classifier function for `.decide`: `Ok(Some(v))` →
`Return(v)`, `Ok(None)` → `Retry`, `Err(e)` → `Abort(e)`. It installs through
`.decide(some_or_abort)` on both op-first and policy-first paths with no
annotation. Its only retried outcome is `Ok(None)`, so exhaustion yields
`Exhausted { last: Ok(None) }` (4.1.2), whose `last_error()` is `None` (4.1.6).

### 3.5 Clock

One injected clock value owns both time seams: the read seam (`now()`) and the
inter-attempt wait. Capability is split into sibling traits over a read-only
base (ADR-0005):

```rust
pub trait Clock {
    fn now(&self) -> Duration;
}

pub trait SyncClock: Clock {
    fn wait(&self, dur: Duration);
}

pub trait FallibleSyncClock: Clock {
    type Error;
    fn try_wait(&self, dur: Duration) -> Result<(), Self::Error>;
}

pub trait AsyncClock: Clock {
    type Wait: Future<Output = ()>;
    fn wait_async(&self, dur: Duration) -> Self::Wait;
}
```

**3.5.1** `call` and `call_with_stats` on blocking builders require
`SyncClock`. The fallible blocking methods require `FallibleSyncClock`.
Async methods require `AsyncClock`. Each capability is checked at compile time.

**3.5.2** `SyncClock` and `AsyncClock` are siblings, not a supertrait chain: an
async-only runtime clock is not forced to carry a blocking wait, and vice
versa. A dual-capability clock (e.g. `VirtualClock`) implements both.

**3.5.3** The traits are not sealed; third parties implement them for their
own runtimes. Implementors must uphold the coherence contract: `now()` is
monotonically non-decreasing, and a completed wait is reflected in subsequent
`now()` readings. The type system cannot force the advance for arbitrary
implementations; it is a per-impl contract (structural for the shipped
`VirtualClock`, whose reads and waits share one cell; guaranteed by the OS for
real clocks). The engines defend against a broken `now()` anyway — see
**11.1.1.1**.

**3.5.4** All clock traits are blanket-implemented for `&C` where `C`
implements them, so a caller can inject `&clock` and keep the handle for
assertions. Additionally, `&VirtualClock` implements `AsyncClock` directly
(its wait future borrows the clock; the owned `VirtualClock` implements only
the sync capability, so the direct impl does not overlap the blanket).

**3.5.5** `AsyncClock::Wait` is an owned, named future. The wait must take
effect when the future is polled, not when it is created: the engine may build
a wait future and drop it unpolled (cancellation), and an unpolled wait must
not advance time.

**3.5.6** A fallible clock reports time spent in a wait through `now()`,
including any time spent before a failure. The driver calls `try_wait`
only for nonzero delays.

### 3.6 State types

The crate exposes read-only state passed to the operation and strategies.

**3.6.1** `RetryState` (for `Stop`, `Wait` and the operation) is a
`#[non_exhaustive]` struct with public fields for read access.
`RetryState::for_attempt(attempt)` (plus `with_*` setters) constructs one for
tests and custom strategies, and `debug_assert!`s `attempt >= 1`.

> Public fields on `#[non_exhaustive]` structs are a deliberate choice for
> ergonomic read access. `#[non_exhaustive]` prevents construction outside the
> crate while allowing field reads. Field and variant names are part of the
> stable API surface.

```rust
/// Shared state for Stop, Wait, and the operation.
pub struct RetryState {
    /// 1-indexed attempt number. For the operation, this is the attempt
    /// about to start. For `Stop` and `Wait`, this
    /// is the just-completed attempt.
    pub attempt: u32,
    /// Wall-clock time since retry execution started, read from the
    /// injected clock. Zero in hand-constructed states until set.
    pub elapsed: Duration,
    /// The delay applied before this attempt (the previous inter-attempt sleep,
    /// after cap/timeout clamping), or `None` on the first attempt. Wait
    /// strategies use this for feedback backoff (e.g. decorrelated jitter).
    pub previous_delay: Option<Duration>,
}
```

Constructor signatures:

```rust
impl RetryState {
    // `elapsed` defaults to zero and `previous_delay` to `None`; set them
    // via the `with_*` setters.
    pub fn for_attempt(attempt: u32) -> Self;
    pub fn with_elapsed(self, elapsed: Duration) -> Self;
    pub fn with_previous_delay(self, previous_delay: Option<Duration>) -> Self;
}
```

`RetryState` usage across contexts:

|Context              |`attempt`             |`elapsed`|`previous_delay`                     |
|---------------------|----------------------|---------|-------------------------------------|
|User operation       |about-to-start attempt|available|delay before this attempt (`None` on first)|
|`Wait::next_wait`    |just-completed attempt|available|delay before the just-completed attempt|
|`Stop::should_stop`  |just-completed attempt|available|delay before the just-completed attempt|

**3.6.4** The operation receives `RetryState` by value (it is `Copy`). **3.6.5**
The numeric value of `attempt` is the same across all three contexts within a
single loop iteration — the semantic distinction is whether the attempt has run
yet.

> Passing by value avoids lifetime entanglement between the state and async
> futures produced by the operation.

Field meanings:

- `attempt` is 1-indexed for completed or about-to-start attempts
- **3.6.6** `elapsed` is a plain `Duration`: the clock is mandatory, so the
  engines always supply a reading. Hand-constructed states (custom strategy
  tests) default it to zero until `with_elapsed` is called

## 4. Error types

### 4.1 RetryError

The classifier decides each outcome's fate (§3.4). A `Return` verdict yields
`Ok(R)` directly; the two failure modes are `RetryError`. **4.1.1** An `Abort`
verdict yields `RetryError::Aborted { last: A }` (on the `.when`/`.until` path,
`A` is the bare error `E`). **4.1.2** A `Retry` verdict that the stop strategy
(or timeout) cuts short yields `RetryError::Exhausted { last: O }`.
Here `o` is the value the classifier returns in `Retry(o)`. A custom
classifier can transform the operation outcome. Both exhaustion and a
failed blocking wait (§6.4.6) retain that value.

```rust
#[non_exhaustive]
pub enum RetryError<A, O> {
    /// The classifier aborted; `last` is the projected abort payload.
    Aborted { last: A },
    /// The stop strategy fired while the classifier still wanted to retry;
    /// `last` is the final whole outcome.
    Exhausted { last: O },
}
```

`RetryError` is `#[non_exhaustive]`; downstream exhaustive matches must include a
wildcard arm. On the default / `.when` / `.until` path the outcome is
`Result<T, E>` and aborts carry the bare error, so the type is
`RetryError<E, Result<T, E>>`, and `RetryResult<T, E>` aliases
`Result<T, RetryError<E, Result<T, E>>>`.

**4.1.3** The following are outcome-agnostic — available for all `A, O`,
including `Option` outcomes and self-classifying `Outcome` types:

- `stop_reason() -> StopReason` (`Aborted`/`Exhausted`)
- **4.1.4** `last() -> Option<&O>`: the final whole outcome — `Some` for
  `Exhausted`, `None` for `Aborted` (which stores only the projected abort
  payload)
- **4.1.5** `into_last() -> Option<O>`: consuming version

The remaining accessors are `Result`-shaped, provided on
`RetryError<E, Result<T, E>>` since they project the error out of the outcome:

- **4.1.6** `last_error() -> Option<&E>`: `Some` for `Aborted`, and for
  `Exhausted` when the last outcome is `Err`; `None` otherwise
- **4.1.7** `into_last_error() -> Option<E>`: consuming version

**4.1.9** Display: `RetryError<A, Result<T, E>>` implements `Display` when
`A: Display` and `E: Display`. The abort type need not equal `E`: a `Decision`
classifier (abort type `Infallible`) or a `Verdict` aborting with its own error
type keeps `Display`. Output is lowercase without trailing punctuation, `{variant}:
{error}`: `retries exhausted: connection refused`, `aborted: invalid argument`.
The `Option` shape `RetryError<Infallible, Option<T>>` and the `ControlFlow`
shape `RetryError<Infallible, ControlFlow<B, C>>` also implement `Display`
(unconditionally): their only reachable terminus is `Exhausted`, rendered
`retries exhausted` with no outcome detail (there is no error to report).

**4.1.10** It implements `std::error::Error` when `std` is active and
`A, E: std::error::Error + 'static`, `T: fmt::Debug + 'static`. An abort payload
that is not an error type (e.g. `String`) gives up `Error`, and with it `?`
into `Box<dyn Error>`. The `Option` shape
`RetryError<Infallible, Option<T>>` (when `std` and `T: fmt::Debug`) and the
`ControlFlow` shape `RetryError<Infallible, ControlFlow<B, C>>` (when `std` and
`B, C: fmt::Debug`) implement it with no `source` — the abort arm is uninhabited
and an exhausted outcome carries no error.

### 4.2 StopReason

Stop reasons include classification, exhaustion, and blocking wait failure.

```rust
#[non_exhaustive]
pub enum StopReason {
    /// The classifier returned an outcome — the loop succeeded with `Ok(R)`.
    Returned,
    /// The classifier aborted — the loop returned `RetryError::Aborted`.
    Aborted,
    /// The stop strategy, timeout, or both prevented another retry.
    Exhausted,
    /// A fallible blocking clock failed during a wait.
    WaitFailed,
}
```

**4.2.1** `Returned` for a `Return` verdict; `Aborted` for an `Abort` verdict.

**4.2.2** `Exhausted` when the stop strategy (or timeout) fired while the
classifier still wanted to retry.

**4.2.3** `StopReason` implements `Display` with lowercase labels
`"returned"`, `"aborted"`, `"retries exhausted"`, and `"retry wait failed"`.

**4.2.4** `StopReason` is `#[non_exhaustive]`; downstream matches must include a
wildcard arm.

See §7.1 for all exits, including a failed blocking wait.

### 4.3 RetryStats

```rust
pub struct RetryStats {
    /// Completed attempts. Always >= 1.
    pub attempts: u32,
    /// Elapsed time sampled after the last operation or a failed wait.
    pub total_elapsed: Duration,
    /// Sum of requested delays after clamping for completed waits.
    pub total_wait: Duration,
    /// Why the retry loop terminated.
    pub stop_reason: StopReason,
    /// Which checks ended an exhausted run.
    pub exhaustion_cause: Option<ExhaustionCause>,
}

pub enum ExhaustionCause {
    StopStrategy,
    Timeout,
    Both,
}
```

**4.3.1** `attempts` is always ≥ 1.

**4.3.2** `total_elapsed` is always present: the injected clock is mandatory,
so elapsed tracking cannot be absent.

**4.3.3** `total_wait` sums the requested delays of completed waits after
timeout clamping. Zero delays contribute zero. The clock measures elapsed
time separately, after each operation before classification and again if
a blocking wait fails.

**4.3.4** `stop_reason` matches the termination reason.

**4.3.5** A failed blocking wait does not increment `attempts` or
`total_wait`. `total_elapsed` includes any time spent in the failed wait.

**4.3.6** `exhaustion_cause` is `Some` exactly when `stop_reason` is
`Exhausted`. On the final `Retry` verdict the engine records the result of
the stop strategy and the configured timeout check at the same boundary.
It evaluates the strategy once, even if the timeout has elapsed.

|Stop strategy fired|Timeout reached|Cause|`Display`|
|---|---|---|---|
|Yes|No or absent|`StopStrategy`|stop strategy|
|No|Yes|`Timeout`|timeout|
|Yes|Yes|`Both`|stop strategy and timeout|

An explicit `stop::elapsed` belongs to the stop strategy, as does any
composition of stop conditions. Only `.timeout()` on the policy or builder
counts as a timeout. Return, abort and wait failure always report `None`,
even at or past the deadline.

## 5. Policy model

`RetryPolicy<S, W, C>` stores owned stop, wait, and classifier values.
**5.8** `RetryPolicy` carries no trait bounds on the struct definition. Bounds appear
only on `impl` blocks.

> This follows the Rust API guideline C-STRUCT-BOUNDS and ensures that adding
> derived traits is never a breaking change.

Construction:

```rust
impl RetryPolicy<StopAfterAttempts, WaitExponential, DefaultClassifier> {
    pub fn new() -> Self { ... }
}

impl Default for RetryPolicy<StopAfterAttempts, WaitExponential, DefaultClassifier> {
    fn default() -> Self { Self::new() }
}
```

**5.1** `new()` creates a ready-to-run policy with bounded retries: `attempts(3)`,
`exponential(100ms)`, and the default classifier (retry on any `Err`). Because
`DefaultClassifier` classifies every `O: Outcome`, neither `T` nor `E` is fixed
by `new()` — they are inferred at the call site when the operation is provided.

**5.2** `Default::default()` delegates to `new()`.

Builder methods:

- `.when(f) -> RetryPolicy<S, W, When<F>>`, with `When<F>: Decide<Result<T, E>>`
  when `F: Fn(&E) -> bool`
- `.until(f) -> RetryPolicy<S, W, Until<F>>`, with `Until<F>: Decide<Result<T, E>>`
  when `F: Fn(&T) -> bool`
- `.decide(c) -> RetryPolicy<S, W, ClosureClassifier<C>>` — policy-first, so the
  closure's parameter needs one annotation (no op to anchor inference on)
- `.wait(w: impl Wait) -> RetryPolicy<S, W2, C>`
- `.stop(s: impl Stop) -> RetryPolicy<S2, W, C>`
- `.timeout(dur: Duration) -> RetryPolicy<S, W, C>` — captures a wall-clock
  deadline (an `Option<Duration>` field, not a type parameter) that seeds every
  built retry; see 5.10
- `.boxed() -> RetryPolicy<Box<dyn Stop + Send + 'static>, Box<dyn Wait + Send + 'static>, C>`
  with `alloc` — erases stop and wait only; the classifier `C` is left intact so
  a default-classifier policy stays reusable across operations with different
  `(T, E)`
- `.boxed_local() -> RetryPolicy<Box<dyn Stop + 'static>, Box<dyn Wait + 'static>, C>`
  with `alloc` — same as `.boxed()` but without `Send` bounds; for policies
  that remain on a single thread

**5.3** `.stop()`, `.wait()`, `.when()`, `.until()`, `.decide()` each consume and return a new `RetryPolicy` with a changed type parameter.

**5.4** `.when(p)`, `.until(p)`, and `.decide(c)` all set the classifier slot
(last-wins; they do not compose). `.when(p)` stores `When<P>`; `.until(p)` stores
`Until<P>`; `.decide(c)` stores `ClosureClassifier<C>`.

> This follows the same type-level composition pattern as `StopAny`,
> `WaitCapped`, and other combinator types. `When`/`Until`/`ClosureClassifier`
> are opaque classifier wrappers — users install them via the builder methods.

**5.7** `RetryPolicy` is `Clone` when its components are `Clone`. Because all trait
methods use `&self`, policies are freely shareable. `RetryPolicy<S, W, C>` is a
pure composition of three strategy types with no other internal state. The only
built-in strategy with interior state is `Jittered` (its PRNG), which uses an
atomic and stays `Sync` on targets with 64-bit atomics (see §10).

**5.5** `.boxed()` requires `S: Stop + Send + 'static`, `W: Wait + Send + 'static`;
erases stop and wait to `Box<dyn...+Send+'static>`. The classifier is **not**
erased: it is left as the generic parameter `C`. The default classifier
classifies every `O: Outcome`, so a default-classifier boxed policy is reused
across operations with different success and error types; erasing the classifier
would pin it to one `(T, E)`.

**5.6** `.boxed_local()` requires no `Send` bounds; erases stop and wait to
`Box<dyn...+'static>`, leaving the classifier as `C`.

**5.9** `RetryPolicy::retry`/`retry_async` borrow the policy by `&self` and lend
its stop/wait/classifier to the builder as shared references (`Stop`, `Wait`,
and `Decide` are implemented for `&T`), so a boxed policy stays reusable without
being `Clone`.

**5.10** `.timeout(dur)` stores `Some(dur)` in the policy's `Option<Duration>`
timeout field (default `None`), which `.retry`/`.retry_async` copy into every
built retry as its initial timeout. A builder `.timeout(dur)` **replaces** the
seeded value for that call (last-wins, not the tighter of the two): a call site
may loosen or tighten the policy's deadline, and a loose builder timeout lets the
loop run past the policy's budget. The timeout is a plain field, not a type
parameter, so it does not change `RetryPolicy`'s arity or its `.boxed`/`Clone`
story; it carries through every strategy combinator unchanged.

## 6. Execution model

`RetryPolicy::retry(op)` borrows `&self` and returns a `Retry<Blocking, …>`
builder that holds the policy's stop, wait, and classifier as shared
references. The operation receives `RetryState` by value on each invocation.
`RetryPolicy::retry_async(op)` is the async twin, returning a
`Retry<Async, …>` builder whose operation returns a future.

`Retry<M, F, C, S, W, Cl>` is the single builder type for every entry path and
both modes. The mode marker `M` (`Blocking` or `Async`) is fixed by the entry
point. The policy path starts from borrowed strategies, and the free-function
path owns them. Every builder exposes strategy overrides
(`.stop`/`.wait`/`.when`/`.until`/`.decide`), `.clock`, `.timeout` and a per-run
`.on_retry` observer (§8).
The mode and clock capabilities determine which terminal methods are
available (§6.4–6.5). A strategy override on a policy-borrowed builder
replaces the borrowed slot for that call only, leaving the policy unchanged.

Because `Stop`, `Wait`, `Decide`, and the clocks all use `&self`, multiple
concurrent retry loops can share the same policy without cloning. Jittered
strategies keep their PRNG state in an atomic (on targets with 64-bit atomics),
so this holds for jittered policies too; concurrent loops interleave draws from
one PRNG stream.

### 6.1 Free function entry points

Free functions provide an alternative entry point that does not require
constructing a `RetryPolicy` first. **6.1.1** They use the same defaults as
`RetryPolicy::new()`: `attempts(3)`, `exponential(100ms)`, and the default
classifier (retry on any `Err`).

```rust
/// Sync retry with default configuration; the operation may return any
/// outcome `O` (the default classifier requires `O: Outcome` at `.call()`).
pub fn retry<F, O>(op: F) -> Retry<Blocking, ...>
where F: FnMut(RetryState) -> O;

/// Async retry with default configuration.
pub fn retry_async<F, Fut, O>(op: F) -> Retry<Async, ...>
where F: FnMut(RetryState) -> Fut, Fut: Future<Output = O>;
```

**6.1.2** Free functions accept `FnMut(RetryState) -> ...`, giving the operation access
to attempt number and elapsed time.

### 6.2 Extension traits (retired)

**6.2.1**, **6.2.2** (retired with the `RetryExt` and `AsyncRetryExt` extension
traits; numbers retained as tombstones so later numbering is stable). A
no-argument operation ignores the state: `retry(|_| op())`,
`retry_async(|_| op())`.

### 6.3 Builder method signatures

The `Retry` builder is generic over the mode `M`, the operation `F`, the
classifier `C`, `S: Stop`, `W: Wait`, and a clock (`SyncClock` for `Blocking`,
`AsyncClock` for `Async`). Each setter is defined once for both modes. At `.call()` the classifier
must satisfy `C: Decide<O>` for the operation's outcome type `O`.

#### Strategy overrides

**6.3.1** Strategy overrides are available on every `Retry`
builder, whether it owns its strategies (free-function path) or
borrows them from a policy. On a policy-borrowed builder an override replaces
the borrowed slot with an owned value for that call only.

- `.when(f: Fn(&E) -> bool) -> Retry<F, When<F2>, S, W, ...>` — op-anchored
- `.until(f: Fn(&T) -> bool) -> Retry<F, Until<F2>, S, W, ...>` — op-anchored
- `.decide(c) -> Retry<F, ClosureClassifier<C>, S, W, ...>` — op-anchored, so an
  inline closure infers with no annotation
- `.wait(w: impl Wait) -> Retry<F, C, S, W2, ...>`
- `.stop(s: impl Stop) -> Retry<F, C, S2, W, ...>`

#### Timing

- **6.3.2** `.clock(c)` — injects the clock that supplies both elapsed time
  and the inter-attempt wait. Terminal methods require `SyncClock`,
  `FallibleSyncClock` or `AsyncClock` according to §3.5.1. The last
  call to `.clock` wins. Always available, including `no_std` without
  `alloc`.
- **6.3.3** (retired — the boxed-closure elapsed clock was superseded by
  `.clock(...)`; number retained as a tombstone so later numbering is stable)
- `.timeout(dur: Duration)` — sets a wall-clock deadline for the entire retry
  execution, including all attempts and all waits (see Timeout)

See Elapsed time and Timeout for detailed semantics.

### 6.4 Sync execution

**6.4.1** For `.call()` and `.call_with_stats()` on sync builders, `.clock(...)` is:

- optional with `std` (defaults to `clock::SystemClock`: a process-global
  monotonic `Instant` anchor for `now()`, `std::thread::sleep` for the wait)
- required without `std`, and on `wasm32-unknown-unknown` even with `std`;
  omitting it is a compile error (`SystemClock` implements no clock capability
  there, so `.call()` is not available; see 11.1.2.1)

Terminal execution:

- **6.4.2** `.call() -> Result<R, RetryError<A, O>>`: executes the retry loop and
  returns the result. On the default / `.when` / `.until` path this is
  `RetryResult<T, E>`.
- **6.4.3** `.call_with_stats() -> (Result<R, RetryError<A, O>>, RetryStats)`:
  executes the same loop and returns the result paired with its stats.

**6.4.4** Both are terminal: they consume the builder, so configure everything
before calling either.

The sync loop performs these steps:

```text
attempt = 1
loop:
    1.  (retired: the before-attempt hook was removed)
    2.  Call the user operation with RetryState { attempt, elapsed,
        previous_delay }; it yields an outcome O.
    3.  (retired: the after-attempt hook was removed)
    4.  Classify the outcome into a Verdict:
          Return(r) → return Ok(r).
          Abort(a)  → return Err(Aborted { last: a }).
          Retry(o)  → continue below.
    5.  Evaluate the stop strategy; a configured timeout whose deadline the
        elapsed time has met or exceeded also counts as a stop. (See Timeout.)
        If it fires: return Err(Exhausted { last: o }).
    6.  Compute the proposed delay via Wait::next_wait.
    7.  If a timeout is configured, clamp delay to max(0, timeout - elapsed).
        Notify the observer, if present, with attempt, elapsed, delay and &o.
    8.  If delay > zero, wait for it via the clock; if it is zero, skip the
        clock (and, on the async path, yield cooperatively) per 3.2.8.
        On wait failure, terminate per 6.4.6. Otherwise pass the applied
        delay to the next attempt as `previous_delay`.
    9.  attempt += 1, continue to step 2.
```

**6.4.5** A blocking builder with a `FallibleSyncClock` exposes
`call_fallible` and `call_fallible_with_stats`. They consume the builder and
use the same classification, stop, and delay rules as the blocking loop.
They wrap abort and exhaustion in `FallibleRetryError::Retry`.

**6.4.6** If `try_wait` fails, the driver returns
`FallibleRetryError::WaitFailed { source, last }`, with the typed clock
error and the outcome returned by the classifier in `Retry(o)`. The driver
keeps this outcome and any resources it owns alive during `try_wait`.
After a failed wait the operation never runs again. Statistics report
`StopReason::WaitFailed`.

### 6.5 Async execution

**6.5.1** Async execution always requires `.clock(...)` before `.call()` is
available. The crate never auto-selects an async runtime; there is no default
async clock (`SystemClock`, the initial type-state, implements `AsyncClock`
nowhere, so the bound rejects it at compile time).

Terminal execution:

- **6.5.2** The async `Retry::call` consumes the builder and returns a future with
  `Output = Result<R, RetryError<A, O>>` (`RetryResult<T, E>` on the `Result`
  path). The builder itself does not implement `Future`/`IntoFuture`.
- **6.5.3** The async `Retry::call_with_stats` returns a future with
  `Output = (Result<R, RetryError<A, O>>, RetryStats)`.

**6.5.4** Both are terminal: they consume the builder. Both returned futures
are `#[must_use]`: discarding one without awaiting it warns, since the
operation never runs.

The async builder is terminated with `.call()`, which returns a single-use
`Future`:

- the builder itself does **not** implement `Future`; you must call `.call()`
  (mirroring the synchronous `.call()`) and `.await` the returned future
- **6.5.5** polling the returned future after completion always panics

The async loop uses the same transition order as sync execution.

### 6.6 Statistics

Retry execution always tracks statistics internally. The cost is one `u32`
counter, two `Duration` accumulators, a `StopReason` and an optional
`ExhaustionCause`. Recording the cause needs no additional clock reads or
allocations.

Statistics are accessed via:

- `.call_with_stats()` (sync) or `.call_with_stats().await` (async): returns
  the result paired with `RetryStats`
- `.call_fallible_with_stats()` pairs the fallible blocking result with
  `RetryStats`, including on wait failure.

## 7. Termination semantics

The classifier, stop strategy, timeout or a failed blocking wait can end a run.

### 7.1 Termination table

|Final condition           |Return value                 |`StopReason`|
|--------------------------|-----------------------------|------------|
|Classifier returns `Return`|`Ok(r)`                     |`Returned`  |
|Classifier returns `Abort`|`Err(RetryError::Aborted)`   |`Aborted`   |
|`Retry` cut short by stop or timeout |`Err(RetryError::Exhausted)` |`Exhausted` |
|Blocking wait fails |`Err(FallibleRetryError::WaitFailed)` |`WaitFailed` |

Fallible blocking calls wrap either `RetryError` in `FallibleRetryError::Retry`.

### 7.2 Additional guarantees

- **7.2.1**, **7.2.2** (retired with the after-attempt hook; numbers retained
  as tombstones so later numbering is stable)
- **7.2.3** classification always happens before stop evaluation
- **7.2.4** the driver consults the wait strategy only for a `Retry`
  verdict that passes the stop and timeout checks. The wait can still
  fail or the caller can cancel the async run.
- **7.2.5** `Exhausted` carries `last: O` — on the `Result` path callers match on
  the inner `Result` to distinguish exhausted-error from unmet-condition cases
- `RetryResult<T, E>` is `Result<T, RetryError<E, Result<T, E>>>`
- **7.2.6** `RetryStats::attempts` is always the number of completed attempts (>= 1)

## 8. Observing retries

**8.1** A builder accepts one `.on_retry(f)` per execution in either mode,
including without `alloc`. The synchronous `FnMut(RetryScheduled<'_, O>)`
receives a borrowed view of the scheduling decision. It runs exactly once
after a retry passes the stop and timeout checks and the delay is clamped,
before any wait or cooperative yield. Zero delays count. Return, abort and
exhaustion produce no event. There is no callback on drop.

- `attempt` is the one-based number of the attempt just completed.
- `elapsed` is the post-operation sample used for the stop check.
- `delay` is the requested delay after clamping. Observer time does not
  trigger a second clock read or a new scheduling decision.
- `outcome` borrows the value in `Verdict::Retry`, which can differ from
  the original operation result and need not be an error.

A failed blocking wait or a dropped async future can prevent the scheduled
attempt from starting. For other observation points use the following.

- At the start of each attempt the operation receives `RetryState` (§3.6).
  To log only retries that start, save the preceding error message in the
  operation closure and pair it with `previous_delay` at the next attempt.
  That delay includes timeout clamping.
- To observe every outcome, inspect it before returning from the operation.
- On exit the caller receives the result and can request statistics (§6.6).
- Before a wait a `Wait` wrapper sees the proposed delay before timeout
  clamping (§11.4).

**8.2**–**8.8** (retired with the hooks; numbers retained as tombstones so
later numbering is stable)

## 9. Cancellation guidance

The crate does not provide a built-in cancellation mechanism. Async callers use
standard Rust future cancellation; sync callers use `.timeout()` or in-closure
checks.

### 9.1 Async cancellation

Dropping the retry future at any `.await` point cleanly terminates the retry
loop. Standard patterns work as expected:

```rust
// Timeout
tokio::time::timeout(Duration::from_secs(30),
    retry_async(|_| fetch_data()).clock(TokioClock::new()).call()
).await??;

// Select
tokio::select! {
    result = retry_async(|_| fetch_data()).clock(TokioClock::new()).call() => {
        handle(result?);
    }
    _ = shutdown_signal() => {
        log::info!("cancelled");
    }
}
```

A zero delay yields to the executor. If an operation and its positive wait
both complete immediately, one poll can run multiple attempts. Bound these
loops because a competing timeout cannot cancel a poll in progress.

When the retry future is dropped, nothing further runs: there is no
completion callback. Callers who need guaranteed cleanup should use `Drop`
impls on their own types, held by the operation or its caller.

### 9.2 Sync cancellation

For deadline-based cancellation, use `.timeout(dur)`:

```rust
retry(|_| fetch_data())
    .timeout(Duration::from_secs(30))
    .call()?;
```

For flag-based cancellation (e.g., Ctrl-C), check the flag inside the
operation closure:

```rust
let cancelled = Arc::new(AtomicBool::new(false));

// Set `cancelled` from a signal handler or another thread.

retry(|_| {
    if cancelled.load(Ordering::Relaxed) {
        return Err(MyError::Cancelled);
    }
    do_work()
})
.when(|error| !matches!(error, MyError::Cancelled))
.stop(stop::attempts(100))
.call()?;
```

The flag is observed at the next attempt. Excluding `Cancelled` from
retries makes it terminal (`RetryError::Aborted`). The default classifier
would retry it until another stop condition fired. A blocking operation
or sleep already in progress must return before the flag can be checked.
Use operation-specific timeouts where a blocking call may hang.

## 10. Thread safety

Async execution types (`Retry<Async, …>`, `AsyncRun`) are `Send` when all of the
following are `Send`:

- the operation closure and any retry observer
- the operation's returned `Future`
- the classifier, the stop strategy, and the wait strategy
- the clock and its `AsyncClock::Wait` future

The outcome type is not on the list: the retry future never holds an outcome
across a wait, so a `!Send` `T` or `E` does not make it `!Send`.

A builder from `RetryPolicy::retry_async` borrows the policy's classifier, stop
strategy, and wait strategy. A shared reference is `Send` only when its target
is `Sync`, so on that path those three must be `Sync`.

**10.1** Async execution types are `Send` when the operation, its observer (if any), its future, the classifier, the stop and wait strategies, and the clock and its `AsyncClock::Wait` are `Send`. When the classifier and strategies are borrowed from a `RetryPolicy`, each must be `Sync`.

**10.2** Async execution types are `!Send` otherwise. The crate never adds
unconditional `Send` bounds on public trait definitions (`Stop`, `Wait`,
`Clock`, `SyncClock`, `FallibleSyncClock`, `AsyncClock`). Concrete execution types
derive `Send`/`Sync` from their components via standard auto-trait rules.

Sync execution types are `Send` when their components are `Send`. No `Sync`
bound is required on any execution type because execution is driven by a single
owner (`.call()` for sync, `Future::poll()` for async).

**10.3** The crate includes compile-time tests asserting that `RetryPolicy` with default
type parameters is `Send + Sync`, that `Retry<Async, …>` is `Send` when all
components are `Send`, and that `Retry<Blocking, …>` is `Send` when all
components are `Send`.

**10.4** `Jittered<W>` is `Send + Sync` when `W` is: its PRNG state is a single
atomic (`AtomicU64`) on targets with 64-bit atomics. On targets without
64-bit atomics it falls back to `Cell`-based state and is `!Sync` there.

## 11. Elapsed time, clocks, and timeout

### 11.1 Elapsed time

Elapsed time is read from the injected clock (see 3.5) — the same value that
performs the inter-attempt waits, so the elapsed readings and the recorded
waits cannot disagree.

**11.1.1** `Clock::now()` returns a monotonic timestamp — a `Duration` since an
arbitrary fixed origin (e.g., system boot, program start, or hardware timer
origin). The library captures a baseline reading when execution starts and
computes elapsed time as `now() - baseline` on each subsequent read. For sync
executions, execution starts when `.call()` is invoked; for async executions,
at the first poll of the future `.call()` returns. Idle time between
configuring a builder and starting execution never consumes the elapsed
budget.

**11.1.1.1** Monotonicity is a precondition the type system cannot enforce, so
the engines do not depend on it for boundedness: each retains the highest
elapsed reading seen and never reports less. A clock that moves backwards
therefore cannot refund a spent `.timeout()` or `stop::elapsed` budget, which
would otherwise turn a bounded retry into an unbounded one. Debug builds
additionally `debug_assert!` the non-decrease, so a violating clock surfaces
in the implementor's own tests. A clock that never advances is a different
case and remains unbounded by construction — nothing observable distinguishes
it from a genuinely fast execution.

**11.1.2** With `std`, the sync default is `clock::SystemClock`, which anchors
a process-global `std::time::Instant` and reports `now()` relative to it.
Because the anchor is only ever subtracted from a baseline read from the same
clock, its absolute origin is irrelevant. There is no async default clock.

**11.1.2.1** On `wasm32-unknown-unknown`, `SystemClock` implements no clock
trait even with `std`: that target has no OS clock, and `Instant::now` panics
there at runtime. A sync `.call()` that relies on the default therefore fails
to compile on that target instead of panicking. Supply a clock explicitly
(e.g. `VirtualClock` in tests).

Because a clock is mandatory on every execution, elapsed time is always
available: the engines never produce `elapsed = None`. Statistics do not force
additional timing work beyond what the chosen clock already provides.

### 11.2 Hazard: non-advancing clock

The former hazard class "elapsed-based stop without a clock" is dissolved:
`now()` is mandatory on every clock, so a `timeout` or `stop::elapsed` can no
longer be configured without a time source (ADR-0005).

The residual hazard is a clock whose `now()` does not advance (a constant
reader, or a buggy custom implementation whose wait does not move `now()`).
Against such a clock, elapsed time pins at zero and `stop::elapsed(dur)` /
`.timeout(dur)` never fire; if either is the sole stop condition the retry
loop is unbounded. To stay bounded regardless, combine elapsed-based stops
with `stop::attempts(n)`:

```rust
stop::elapsed(Duration::from_secs(30)).or(stop::attempts(100))
```

The advance contract is per-implementation (see 3.5.3); the shipped clocks
uphold it structurally (`VirtualClock`) or via the OS/runtime scheduler.

### 11.3 Hazard: elapsed-based stop does not account for upcoming sleep

`stop::elapsed(dur)` fires when elapsed time at attempt completion meets or
exceeds `dur`. The retry loop may schedule a sleep that pushes total wall-clock time
well beyond the threshold. For example, `stop::elapsed(Duration::from_secs(30))`
will not prevent a retry sequence from running for 45 seconds total if the
elapsed check passes at 28 seconds and the next sleep is 17 seconds.

Users who need a wall-clock deadline should use `.timeout(dur)` instead of
or in addition to `stop::elapsed(dur)`.

### 11.4 Timeout

`.timeout(dur)` on the execution builder sets a wall-clock deadline for the
entire retry execution. The deadline may also be seeded from the policy
(`RetryPolicy::timeout`, 5.10); a builder `.timeout(dur)` replaces the seeded
value for that call. It combines two behaviors:

1. **11.4.1** Implicitly OR's `stop::elapsed(dur)` into the effective stop strategy at
   execution time, so the stop check fires once elapsed time meets or exceeds
   the deadline. The OR is applied to whatever stop strategy is in effect at
   execution time — whether set on the policy, overridden on the builder via
   `.stop()`, or the default. For example,
   `.stop(stop::attempts(5)).timeout(Duration::from_secs(30))` produces an
   effective stop of `stop::attempts(5).or(stop::elapsed(30s))`.
1. **11.4.2** After computing the proposed wait (step 6), clamp it to the
   remaining budget (step 7) with `delay = min(delay, timeout - elapsed)`.
   A completed wait leads to another attempt even if the wait consumed
   the remaining budget.

**11.4.3** When the clamped delay is zero, sleep is skipped entirely per the zero-duration
sleep rule defined in the Wait section.

**11.4.4** A timeout that prevents another retry ends the run with
`StopReason::Exhausted`. The cause is `ExhaustionCause::Timeout` when the
stop strategy would have allowed another attempt, or `ExhaustionCause::Both`
when it also fired (§4.3.6).

Timeout reads elapsed time from the mandatory clock, so it always has a time
source; the only way it can silently misbehave is a non-advancing clock
(see 11.2).

**11.4.5** The timeout cannot interrupt a running attempt or wait. The
engine samples elapsed time immediately after the operation, before
classification. Time in the classifier, strategies and retry observer,
scheduling delays, oversleep and the final attempt can all extend wall
time past the budget.

**11.4.6** (retired — the debug assertion for a timeout without a clock was
deleted along with the state it guarded; a clockless timeout is no longer
representable. Number retained as a tombstone so later numbering is stable.)

**11.4.7** `Duration::ZERO` is a valid budget, not a "disabled" sentinel.
Because the boundary is `>=` and elapsed is measured from the first attempt, a
zero deadline permits exactly one attempt. A `Retry` verdict then exhausts.
There is no infinite/disabled value — omit `.timeout` for an unbounded
deadline.

## 12. Feature-gated APIs

The crate exposes feature-gated helpers in these areas.

### 12.1 Runtime clock adapters

The `clock` module exports one `AsyncClock` implementor per runtime feature,
each pairing a coherent `now()` source with that runtime's timer:

- `clock::TokioClock` with `tokio-clock` — `tokio::time::Instant` +
  `tokio::time::sleep`; coherent under `tokio::time::pause`. Not on
  `wasm32-unknown-unknown`, where `Instant::now` panics: there the type has
  no constructor and implements no clock trait, so using it fails to compile
- `clock::EmbassyClock` with `embassy-clock` — `embassy_time::Instant` +
  `embassy_time::Timer` (requires a linked embassy time driver; no
  `relentless` feature selects one, so `std` does not enable
  `embassy-time/std` and adds no embassy crates to a lockfile)
- `clock::GlooClock` with `gloo-timers-clock` on `wasm32` — `gloo-timers`
  waits paired with a caller-supplied now-source (`GlooClock::with_now`,
  any `Fn() -> Duration` including capturing closures), because wasm has no
  `std::time::Instant`
- `clock::FuturesTimerClock` with `futures-timer-clock` —
  `std::time::Instant` + `futures_timer::Delay`. Not on
  `wasm32-unknown-unknown`, where `Instant::now` panics: there the type has
  no constructor and implements no clock trait, so using it fails to compile

All are constructed with `new()` (and `Default`) except `GlooClock`, whose
now-source is explicit. Callers may always implement the clock traits for
their own runtime instead.

### 12.2 Jitter

Decorator methods on `Wait`:

- `.jitter(max_jitter)` — additive jitter with the sampling limits in §3.3
- `.full_jitter()` — random in `[0, base]`
- `.equal_jitter()` — `base/2 + random(0, base/2)`

Standalone constructor:

- `wait::decorrelated_jitter(base: Duration) -> Jittered<WaitFixed>` —
  random in `[base, previous_delay * 3]`

Exported types: `Jittered`.

All jitter types support `.with_seed(u64)` and `.with_nonce(u64)` for
reproducible sequences; `.with_seed` alone fully pins the sequence (see 3.3.7).

### 12.3 Boxed policies

With `alloc`:

`.boxed()` on `RetryPolicy` requires `S: Stop + Send + 'static`,
`W: Wait + Send + 'static` and returns
`RetryPolicy<Box<dyn Stop + Send + 'static>, Box<dyn Wait + Send + 'static>, P>`.
Only stop and wait are erased; the classifier `P` is preserved so a
default-classifier policy remains reusable across different `(T, E)`.

`.boxed_local()` on `RetryPolicy` requires `S: Stop + 'static`,
`W: Wait + 'static` (no `Send` bounds) and returns
`RetryPolicy<Box<dyn Stop + 'static>, Box<dyn Wait + 'static>, P>`.
Use this when the policy does not need to cross thread boundaries.

> Object safety is satisfied because `Stop` and `Wait` each have a single
> non-generic method with an `&self`
> receiver. Composition methods are gated behind `where Self: Sized` and are
> not available on trait objects, which is correct.

No public type aliases are provided for boxed policy types. Users who need to
name the type can write it explicitly or use `impl` return types.

### 12.4 Virtual clock

`clock::VirtualClock` never sleeps and reads no wall time. It is always
available (no feature gate, `no_std`-clean, every target) and implements the
clock traits directly, so it is injected via `.clock(...)` like any other
clock. It is for deterministic tests. Its state is one `Duration` and never
grows.

- **12.4.1** `VirtualClock::new()` is a `const fn` and starts at virtual time
  zero. `Default` is equivalent to `new()`.
- **12.4.2** Waits advance virtual time by exactly the requested duration
  instead of sleeping. `Clock::now()` reads the very cell the waits advance —
  one cell, one writer — so the read seam and the wait seam cannot desync even
  by an implementation bug. (This dissolves the former documented misuse of
  wiring an elapsed clock and a sleeper from different instances; there is no
  longer a second seam to mismatch.)
- **12.4.3** An owned `VirtualClock` is a `SyncClock`; a shared borrow
  (`&VirtualClock`) is additionally an `AsyncClock` whose wait future advances
  time on its first poll (an unpolled, dropped wait leaves time untouched).
  Tests inject `&clock` and keep the handle for assertions.
- **12.4.4** `.advance(dur)` adds `dur` to virtual time without a wait
  (simulates time passing inside an attempt). All time arithmetic saturates at
  `Duration::MAX`.
- **12.4.5** Elapsed time under a `VirtualClock` counts the waits and any
  `.advance` calls, never the time an attempt really took. To assert a
  backoff schedule, wrap the clock in `Recording` (12.5).
- **12.4.6** All methods take `&self` via interior mutability (`Cell`); the
  clock is neither `Sync` nor intended to cross threads. Multi-threaded
  executors need a user-provided lock-based clock. (A lock-based `Sync`
  variant was considered and declined: `Cell` keeps the clock `no_std`-clean
  and dependency-free, and the hand-rolled pattern is small; revisit on real
  demand.)

### 12.5 Recording waits

`clock::Recording<C>` (feature `alloc`) wraps any clock and records each wait
it performs, so a test can assert a backoff schedule against any clock.

- **12.5.1** `Recording::new(inner)` starts with an empty record. `now()`
  and waits pass through to `inner` unchanged; wrapping never alters timing.
- **12.5.2** `Recording<C>` is a `SyncClock` when `C` is; a sync wait is
  recorded after the inner wait returns.
- **12.5.3** `&Recording<C>` is an `AsyncClock` when `&C` is. An async wait is
  recorded once, when its future completes; a wait dropped before completion
  is not recorded.
- **12.5.4** `.waits()` returns the recorded waits in request order, as a
  snapshot. The engine never waits for `Duration::ZERO`, so zero delays never
  appear. `.inner()` returns the wrapped clock.

## 13. Public API surface

The following items are part of the supported surface for new code.

### 13.1 Crate root exports

Types:

- `RetryPolicy`
- `RetryError`, `FallibleRetryError`, `RetryResult`
- `RetryStats`, `StopReason`, `ExhaustionCause`, `RetryScheduled`
- `RetryState`
- `Retry` (the builder, both modes), `AsyncRun`,
  `DropStats` (the async builder futures)
- classifier vocabulary: `Decision`, `Verdict`, `DefaultClassifier`,
  `ClosureClassifier`, `When`, `Until`
- builder type-state plumbing, named only when spelling out a configured
  builder's type or bounds: `Blocking`, `Async` (mode markers) and
  `Observed<F, H>` (operation paired with its per-run observer)

Traits:

- `Stop` (includes `.or()`, `.and()` as provided methods)
- `Wait` (includes `.cap()`, `.chain()`, `.add()`, `.jitter()`,
  `.full_jitter()`, `.equal_jitter()` as provided methods)
- `Outcome` (user-implementable for owned outcome types); `Decide`,
  `IntoDecision` (sealed engine-facing classifier traits, named only in bounds)
- `Clock`, `SyncClock`, `FallibleSyncClock`, `AsyncClock` (re-exported from `clock`)
- `Operation<M>` (sealed; implemented by closures and `Observed`, named
  only in bounds as `Operation<Blocking, Output = O>` or
  `Operation<Async, Output = O>`); `Attempt<M>` (sealed, hidden, the item
  bound on `Operation::Call`)

Free functions:

- `retry`
- `retry_async`
- `some_or_abort` (a classifier for `.decide`, see 3.4.15)

### 13.2 Module exports

`stop` module:

- constructors: `attempts`, `elapsed`, `never`
- types: `StopAfterAttempts`, `StopAfterElapsed`, `StopNever`, `StopAny`,
  `StopAll`

`wait` module:

- constructors: `fixed`, `linear`, `exponential`
- types: `WaitFixed`, `WaitLinear`, `WaitExponential`, `WaitCapped`,
  `WaitChain`, `WaitCombine`
- jitter: `decorrelated_jitter` constructor;
  `Jittered` type

`clock` module:

- traits: `Clock`, `SyncClock`, `FallibleSyncClock`, `AsyncClock`
- types: `SystemClock`, `VirtualClock`, `VirtualWait`
- `alloc`-gated types: `Recording`, `RecordingWait` (see 12.5)
- feature-gated adapter types: `TokioClock`, `EmbassyClock`, `GlooClock`,
  `FuturesTimerClock` (see 12.1)

### 13.3 Combinator type opacity

Combinator and classifier-wrapper types (`StopAny`, `StopAll`, `WaitCapped`,
`WaitChain`, `WaitCombine`, `Jittered`, and the
classifier wrappers `When`, `Until`, `ClosureClassifier`) are **exposed but
unstable**: they are `pub` for technical reasons (they appear in the return
types of composition and classifier-installing methods), but users should not
name them in function signatures. Use `impl Stop`, `impl Wait`, or the
builder methods instead.

> Combinator type names and their generic parameters may change in minor
> releases.

## 14. Standard trait implementations

All public types implement `Debug` (C-DEBUG). Types implement `Clone`, `Copy`,
`PartialEq`, `Eq`, `Hash`, and `Default` when all their components support it.
Composite types derive traits conditionally on their type parameters.

|Type                   |`Clone`|`Copy`|`PartialEq`|`Eq`|`Hash`|`Default`|`Display` |
|-----------------------|-------|------|-----------|----|------|---------|----------|
|`RetryState`           |yes    |yes   |yes        |—   |—     |—        |—         |
|`RetryScheduled<'a,O>`  |yes    |yes   |O          |O   |O     |—        |—         |
|`RetryStats`           |yes    |yes   |yes        |yes |—     |—        |—         |
|`StopReason`           |yes    |yes   |yes        |yes |yes   |—        |yes       |
|`ExhaustionCause`      |yes    |yes   |yes        |yes |yes   |—        |yes       |
|`RetryError<A,O>`      |A,O    |—     |A,O        |A,O |—     |—        |†         |
|`FallibleRetryError<A,O,E>`|A,O,E|—|A,O,E|A,O,E|—|—|‡|
|All stop strategy types|yes    |yes   |yes        |yes |—     |—        |—         |
|All wait strategy types|yes    |yes   |yes        |*   |—     |—        |—         |
|Combinator types (A,B) |A,B    |—     |—          |—   |—     |—        |—         |

Cells with type names (e.g. "T,E" or "F" or "A,B") indicate the trait is
implemented conditionally when those components implement the trait.

\* `WaitExponential` implements `PartialEq` but not `Eq` because it contains
an `f64` field (the exponential base). All other wait strategy types implement
both `PartialEq` and `Eq`.

† `RetryError`'s `Display` (and `std::error::Error`) are provided on the
`Result` shape `RetryError<A, Result<T, E>>`, when `A, E: Display` (respectively
`A, E: Error + 'static`, `T: Debug + 'static`), and on the `Infallible`-abort
shapes `RetryError<Infallible, Option<T>>` and
`RetryError<Infallible, ControlFlow<B, C>>` (unconditionally for `Display`; for
`Error` when `std` is active and the outcome's payloads are `Debug`).
`last`/`into_last`/`stop_reason` are outcome-agnostic and available for every
shape.

‡ `FallibleRetryError<A, O, E>` implements `Display` when `RetryError<A, O>`
and `E` do. With `std` it implements `Error` when both implement `Error + 'static`
and `A` and `O` implement `Debug`. The source is the wrapped retry error or
the clock error. `last` and `into_last` return `None` only for aborts.

`RetryStats` and `StopReason` do not implement `Default` because there is no
meaningful default `StopReason`.

## 15. Panic inventory

The following conditions cause a panic. Saturating arithmetic is used throughout
wait computation — overflow produces `Duration::MAX`, not a panic.

- **15.1** `stop::attempts(0)` panics unconditionally
- **15.2** Polling the async retry future after it has returned `Poll::Ready` panics
- **15.3** `RetryState::for_attempt(0)` panics in debug builds only, via
  `debug_assert!`; release builds construct an attempt-0 state
- **15.4** A `Clock` whose `now()` reports an elapsed reading below one it
  already reported panics in debug builds only, via `debug_assert!`, from
  inside `.call()` on either driver; release builds clamp instead (11.1.1.1).
  The condition is a violation of the `Clock::now` precondition, so it is
  reachable only through a consumer-supplied clock — no shipped clock can
  trigger it

**15.5** No other public constructor or method panics; saturating arithmetic is
used throughout.

**15.6** Every panic above carries a `# Panics` section in rustdoc. Only 15.1 is
enforced by `clippy::missing_panics_doc` (the crate runs clippy pedantic under
`-D warnings`); the lint ignores `debug_assert!` and does not look below the
public function, so 15.2, 15.3 and 15.4 are all maintained by hand — verified by
deleting each section and confirming the lint stays silent. Their sections live
on `RetryState::for_attempt` (15.3); on the async `Retry::call`,
`Retry::call_with_stats` and `AsyncRun` (15.2); and on all terminal
methods (including fallible blocking calls) and `AsyncRun` (15.4).

## 16. Compatibility guarantees

The crate guarantees the following project-wide properties.

- **16.1** MSRV is Rust `1.85.0`
- **16.2** the crate forbids `unsafe` with `#![forbid(unsafe_code)]`
- **16.3** `Duration` is always `core::time::Duration`
- **16.4** `RetryError` implements `Display` when `A: Display` and `E: Display`
- **16.5** `RetryError::stop_reason()` is always available regardless of type parameter
  bounds
- **16.6** `RetryError` implements `std::error::Error` when `std` is active and
  `A, E: std::error::Error + 'static`, `T: fmt::Debug + 'static`
- **16.7** all public items have rustdoc examples using `?` for error handling
- **16.8** license is dual MIT OR Apache-2.0

## 17. Testing strategy

Each test file covers the spec section it corresponds to. Requirement numbers
appear in test comments as traceability anchors (e.g., `/// 3.1.4`).

| Test file | Spec sections covered |
|---|---|
| `tests/stop.rs` | §3.1 |
| `tests/wait.rs` | §3.2 |
| `tests/jitter.rs` | §3.3 |
| `tests/when_until.rs` | §3.4, §5.4, §7.2 |
| `tests/clock.rs`, `tests/clock_adapters.rs` | §3.5, §12.1, §12.4 |
| `tests/state.rs` | §3.6 |
| `tests/error.rs` | §4.1, §4.2 |
| `tests/fallible_wait.rs` | §3.5, §4, §6.4, §7 |
| `tests/stats.rs` | §4.3, §7 |
| `tests/policy.rs` | §5, §6.1–6.5, §11 |
| `tests/builder.rs` | §6.1–6.3, §6.6 |
| `tests/outcome.rs` | §3.4 |
| `tests/some_or_abort.rs` | §3.4.15 |
| `tests/elapsed.rs` | §11.1 |
| `tests/timeout.rs` | §11.1, §11.4 |
| `tests/nameable_surface.rs` | §13 |
| `tests/defaults.rs` | §3.5.2, §6.1 |
| `tests/allocation.rs` | §12.3 |
| `tests/trait_impls.rs` | §14 |
| `tests/composition.rs` | §3.1–3.3 (seeded property tests) |
| `tests/async_no_alloc.rs` | §2 (no_std/no_alloc async compilation) |

**Seeded property tests.** `tests/composition.rs` verifies that `Stop` and
`Wait` composition obeys boolean and arithmetic algebra across 1,024
random samples per test. The seed is read from `RELENTLESS_PROPTEST_SEED` at
runtime; if absent, a random seed is generated and printed on failure for
reproduction.

**Compile-fail guarantees.** Source doctests check invalid constant attempt
limits, sealed traits and the clock requirement for async execution.
Policy-borrowing builders support per-call strategy overrides (§6.3.1).

**no_std coverage.** `tests/async_no_alloc.rs` verifies that async retry
compiles and runs without `std` or `alloc`. The §2 support matrix is the
authoritative reference for which features require which capability tier.

[aws-jitter]: https://aws.amazon.com/blogs/architecture/exponential-backoff-and-jitter/
