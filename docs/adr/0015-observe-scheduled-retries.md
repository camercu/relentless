# 15. Observe scheduled retries

Date: 2026-12-23

## Status

Accepted. Amends [ADR-0012](0012-remove-observer-hooks.md),
[ADR-0011](0011-bounded-call-type-on-operation.md) and
[ADR-0013](0013-remove-closure-extension-traits.md).

## Context

A DDNS client wants to log a transient error and its backoff before a long
wait. A wrapped operation sees the original error before classification.
A wrapped wait strategy sees the proposed delay before timeout clamping.
Logging at the start of the next attempt requires saving the previous
message and leaves the journal silent during the wait.

## Decision

Offer one synchronous `.on_retry()` observer on each execution. Both drivers
pass a `RetryScheduled` event when the shared step returns `Continue`. At
that point the engine owns the classified outcome and knows the clamped
delay. It can lend the outcome to the observer, including when polling
retries an `Ok` value. The decision step stays pure and private.

Pair the closure and its observer in `Observed<F, H>`, an implementation
of the sealed `Operation` trait. Only a plain operation closure accepts
the setter. Callers needing multiple actions can perform them in one
closure. The policy stays shareable and the observer can borrow local state.

## Consequences

- Existing generic helpers can still drive any builder using the same
  `Operation` bound. An unobserved run stores only the original operation.
- The observer runs inline before waiting or yielding, including when
  the delay is zero. Its own cost can extend the run past the deadline.
- A failed blocking wait or a cancelled future can leave a scheduling
  event without a following attempt. Count actual attempts in the operation
  or use the terminal statistics.
