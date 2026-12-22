//! Log each retry as it starts and the terminal failure once on exit.
//!
//! Run with `cargo run --example observing-retries`.
use core::time::Duration;
use relentless::{clock::VirtualClock, retry, wait};
use std::io;

const FIRST_WAIT: Duration = Duration::from_secs(1);
const BUDGET: Duration = Duration::from_millis(1_500);

fn main() {
    let ping = || Err::<(), _>(io::Error::other("control plane unavailable"));
    let mut previous = None;
    let (result, stats) = retry(|state| {
        if let (Some((attempt, message)), Some(delay)) = (previous.take(), state.previous_delay) {
            eprintln!(
                "attempt {attempt} failed ({message}), retrying now after a scheduled {delay:?}"
            );
        }
        // Save the message so the original error can move into the classifier.
        ping().inspect_err(|error| previous = Some((state.attempt, error.to_string())))
    })
    .wait(wait::exponential(FIRST_WAIT))
    .timeout(BUDGET)
    .clock(VirtualClock::new())
    .call_with_stats();

    // The second delay is clamped to the remaining 500 ms.
    assert_eq!(stats.total_wait, BUDGET);
    if let Err(error) = result {
        eprintln!("gave up after {} attempts: {error}", stats.attempts);
    }
}
