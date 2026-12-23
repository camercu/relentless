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

    // The second delay is clamped to the remaining 500 ms.
    assert_eq!(stats.total_wait, BUDGET);
    if let Err(error) = result {
        eprintln!("gave up after {} attempts: {error}", stats.attempts);
    }
}
