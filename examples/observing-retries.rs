//! Log scheduled retries before waiting and report the terminal failure once.
//!
//! Run with `cargo run --example observing-retries`.
use core::time::Duration;
use relentless::{clock::VirtualClock, retry, wait};
use std::io;

const FIRST_WAIT: Duration = Duration::from_secs(1);
const BUDGET: Duration = Duration::from_millis(1_500);

fn main() {
    let ping = || Err::<(), _>(io::Error::other("control plane unavailable"));
    let (result, stats) = retry(|_| ping())
        .wait(wait::exponential(FIRST_WAIT))
        .timeout(BUDGET)
        .on_retry(|event| {
            if let Err(error) = event.outcome {
                eprintln!(
                    "attempt {} failed ({error}), retry scheduled in {:?}",
                    event.attempt, event.delay
                );
            }
        })
        .clock(VirtualClock::new())
        .call_with_stats();

    // The second delay is clamped to 500 ms. The third attempt reaches
    // both the default attempt limit and the timeout.
    assert_eq!(stats.total_wait, BUDGET);
    if let Err(error) = result {
        if let Some(cause) = stats.exhaustion_cause {
            eprintln!(
                "gave up after {} attempts ({cause}, {:?} elapsed, {:?} requested backoff): {error}",
                stats.attempts, stats.total_elapsed, stats.total_wait
            );
        } else {
            eprintln!("{error}");
        }
    }
}
