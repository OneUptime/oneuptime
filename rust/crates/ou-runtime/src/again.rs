//! What is done again until it works: a write that says what was already done elsewhere, or a read
//! that nothing was done before.

use std::fmt::Display;
use std::future::Future;
use std::time::Duration;

use crate::job_places::WaitsOutside;

/// How long each try but the first waits after the one before it: about a minute in all.
const WAITS: [Duration; 8] = [
    Duration::from_millis(250),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(15),
    Duration::from_secs(15),
    Duration::from_secs(15),
];

/// Does `work` until it works, for about a minute: what it fails with in the end. `what` names it
/// in the log.
pub async fn until_it_works<T, E, F>(what: &str, mut work: impl FnMut() -> F) -> Result<T, E>
where
    E: Display,
    F: Future<Output = Result<T, E>>,
{
    for wait in WAITS {
        match work().await {
            Ok(done) => return Ok(done),
            Err(error) => tracing::warn!(what, %error, "a step failed, and is tried again"),
        }
        tokio::time::sleep(wait).outside().await;
    }
    work().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[tokio::test(start_paused = true)]
    async fn a_step_is_tried_again_for_a_minute() {
        let tries = &Cell::new(0);
        let works_at = |number: usize| {
            tries.set(0);
            until_it_works("a test", move || {
                tries.set(tries.get() + 1);
                let done = if tries.get() == number {
                    Ok(number)
                } else {
                    Err("no answer")
                };
                async move { done }
            })
        };
        assert_eq!(works_at(1).await, Ok(1));
        assert_eq!(works_at(3).await, Ok(3));
        assert_eq!(works_at(10).await, Err("no answer"));
        assert_eq!(tries.get(), 9);
    }
}
