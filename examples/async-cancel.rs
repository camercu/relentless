//! Demonstrates cancellation of an async retry loop.
//!
//! Dropping the retry future stops the loop, including a pending operation
//! or sleep. The operation owns cleanup of any external effects.
//!
//! The retry builder's `.timeout(dur)` checks the budget after each attempt
//! and clamps the next delay. A Tokio timeout can also cancel a pending
//! attempt or wait. Both depend on the operation returning control to the
//! executor. Neither can preempt a blocking call inside a poll.
//!
//! Three cancellation patterns are shown:
//!
//! 1. `tokio::time::timeout` — cancel a pending future on timeout.
//! 2. `tokio::select!` with a `CancellationToken` — idiomatic structured
//!    shutdown for services; a single token can be shared across many tasks.
//! 3. `tokio::select!` with a oneshot channel — ad-hoc signal from a
//!    spawned task; generalises to `ctrl_c`, broadcast receivers, etc.
//!
//! Run: `cargo run --example async-cancel --features tokio-clock`
// The crate lints OS-clock calls so its own code stays wasm-safe; this native
// example uses them freely.
#![expect(clippy::disallowed_methods, reason = "native example")]

use core::time::Duration;
use relentless::clock::TokioClock;
use relentless::{RetryError, retry_async, stop, wait};
use tokio_util::sync::CancellationToken;

/// Simulates a flaky network call: takes 40 ms per attempt and never succeeds.
async fn flaky_network_call(attempt: u32) -> Result<String, String> {
    tokio::time::sleep(Duration::from_millis(40)).await; // simulate I/O latency
    Err(format!("attempt {attempt}: connection refused"))
}

#[tokio::main]
async fn main() {
    // ── Pattern 1: tokio::time::timeout ────────────────────────────────────
    //
    // At 40 ms per attempt with a 50 ms pause, the 120 ms timer usually
    // expires during the second attempt. Scheduling can shift that point.

    let result = tokio::time::timeout(
        Duration::from_millis(120),
        retry_async(|state| flaky_network_call(state.attempt))
            .stop(stop::attempts(10))
            .wait(wait::fixed(Duration::from_millis(50)))
            .clock(TokioClock::new())
            .call(),
    )
    .await;

    match result {
        Ok(Ok(val)) => println!("pattern 1 — success: {val}"),
        Ok(Err(RetryError::Exhausted { last })) => {
            println!("pattern 1 — retries exhausted, last: {last:?}");
        }
        Ok(Err(e)) => println!("pattern 1 — rejected: {e:?}"),
        Err(_elapsed) => println!("pattern 1 — deadline exceeded"),
    }

    // ── Pattern 2: CancellationToken ───────────────────────────────────────
    //
    // `CancellationToken` from `tokio-util` is the idiomatic way to propagate
    // structured shutdown across an async service. A single token can be
    // cloned and shared across many tasks; calling `.cancel()` on any clone
    // wakes all `.cancelled()` futures simultaneously.
    //
    // This is the right pattern when:
    //   - Multiple retry loops or tasks need to stop together (e.g., on
    //     SIGTERM or a health-check failure).
    //   - You want to cancel from anywhere in the call tree without threading
    //     a channel sender through every layer.

    let token = CancellationToken::new();

    // Simulate a shutdown signal arriving after 120 ms (e.g., from a signal
    // handler or a supervisor task that detected a fatal condition).
    tokio::spawn({
        let token = token.clone();
        async move {
            tokio::time::sleep(Duration::from_millis(120)).await;
            token.cancel(); // wakes all `.cancelled()` futures on this token
        }
    });

    tokio::select! {
        result = retry_async(|state| flaky_network_call(state.attempt))
            .stop(stop::attempts(10))
            .wait(wait::fixed(Duration::from_millis(50)))
            .clock(TokioClock::new()).call() =>
        {
            match result {
                Ok(val) => println!("pattern 2 — success: {val}"),
                Err(e) => println!("pattern 2 — retries exhausted: {e:?}"),
            }
        }
        // token.cancelled() resolves once token.cancel() is called on any clone.
        // The retry future is dropped here; nothing further runs.
        () = token.cancelled() => {
            println!("pattern 2 — cancellation token fired");
        }
    }

    // ── Pattern 3: tokio::select! with a oneshot channel ───────────────────
    //
    // Races the retry future against any async signal. A oneshot channel is
    // used here, but the same arms work with tokio::signal::ctrl_c(),
    // broadcast::Receiver::recv(), or any other async signal source.
    //
    // Unlike pattern 2, the cancellation trigger is a one-shot event from a
    // specific source rather than a shared, cloneable shutdown token. Use this
    // when the cancel signal originates from a single place (e.g., a peer
    // closing a connection, or a user-initiated abort from a request handler).

    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();

    // Simulate an external shutdown signal arriving after 120 ms.
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(120)).await;
        let _ = shutdown_tx.send(());
        // The spawned task exits here; the channel is closed automatically.
    });

    tokio::select! {
        result = retry_async(|state| flaky_network_call(state.attempt))
            .stop(stop::attempts(10))
            .wait(wait::fixed(Duration::from_millis(50)))
            .clock(TokioClock::new()).call() =>
        {
            match result {
                Ok(val) => println!("pattern 3 — success: {val}"),
                Err(e) => println!("pattern 3 — retries exhausted: {e:?}"),
            }
        }
        _ = shutdown_rx => {
            // The retry future is dropped here; nothing further runs.
            println!("pattern 3 — shutdown signal received");
        }
    }
}
