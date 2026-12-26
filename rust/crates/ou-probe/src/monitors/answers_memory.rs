//! What the answers to a probe's checks hold in memory together, from reading one until its
//! result waits to be sent.
//!
//! A probe makes hundreds of checks at the same time. Each holds a little at once, which is all
//! that most answers need, and takes the rest from what all of them share. When nothing is left
//! there, the check asks its target again as soon as others have given back what they hold. One
//! that gets no memory in its time says nothing: nobody knows what its target answers.

use ou_runtime::shared_memory::{AllHeld, MemoryShare, SharedMemory};
use std::cell::RefCell;
use std::future::Future;
use std::mem;
use std::time::Duration;

/// 1 MB for each check at once, and 512 MB for all together beyond that.
static OF_ALL_CHECKS: SharedMemory = SharedMemory::of_megabytes(1, 512);

/// How often an answer is there at the same time: as it arrived, and as the text of the result.
const COPIES: usize = 2;

/// What one check holds.
struct OfCheck {
    of_all: &'static SharedMemory,
    share: MemoryShare,
    /// What the answers to its earlier steps need.
    kept: usize,
    /// What it needs with the answer to the step that runs.
    needed: usize,
    /// What it needs in all and did not get.
    missing: Option<usize>,
}

impl OfCheck {
    fn hold(&mut self, bytes: usize, most: usize) -> Result<(), AllHeld> {
        let with = |answer: usize| self.kept.saturating_add(answer.saturating_mul(COPIES));
        let (needed, at_most) = (with(bytes), with(most));
        if needed <= self.needed {
            return Ok(());
        }
        if let Err(all_held) = self.share.hold_at_least(needed) {
            self.missing = Some(at_most);
            return Err(all_held);
        }
        self.needed = needed;
        Ok(())
    }
}

tokio::task_local! {
    static HELD: RefCell<OfCheck>;
}

/// `f` with what the check that runs holds, if one does.
fn with_held<T>(f: impl FnOnce(&mut OfCheck) -> T) -> Option<T> {
    HELD.try_with(|held| f(&mut held.borrow_mut())).ok()
}

/// Runs `check`. The answers it reads count until it has ended.
pub(crate) fn counted<F: Future>(check: F) -> impl Future<Output = F::Output> {
    counted_in(&OF_ALL_CHECKS, check)
}

pub(super) fn counted_in<F: Future>(
    of_all: &'static SharedMemory,
    check: F,
) -> impl Future<Output = F::Output> {
    let held = OfCheck {
        of_all,
        share: of_all.share(),
        kept: 0,
        needed: 0,
        missing: None,
    };
    HELD.scope(RefCell::new(held), check)
}

/// The check that runs starts its next step. What it has read before is kept for its result.
pub(super) fn start_step() {
    with_held(|held| {
        held.kept = held.needed;
        held.missing = None;
    });
}

/// Holds the memory for an answer of which `bytes` have arrived, and which may have `most`.
///
/// # Errors
/// When the answers to other checks hold it.
pub(super) fn hold(bytes: usize, most: usize) -> Result<(), AllHeld> {
    with_held(|held| held.hold(bytes, most)).unwrap_or(Ok(()))
}

/// Whether there was no memory for an answer to the step that runs.
pub(super) fn is_short() -> bool {
    with_held(|held| held.missing.is_some()).unwrap_or_default()
}

/// Waits until there is memory for the answer that there was none for, at most `longest`. Answers
/// whether there is: its target can be asked again then.
pub(super) async fn wait_for_it(longest: Duration) -> bool {
    let taken = with_held(|held| {
        let missing = held.missing?;
        let none = held.of_all.share();
        Some((mem::replace(&mut held.share, none), missing))
    });
    let Some((mut share, missing)) = taken.flatten() else {
        return false;
    };
    let is_there = share.hold(missing, longest).await.is_ok();
    with_held(|held| {
        held.share = share;
        if is_there {
            held.needed = missing;
            held.missing = None;
        }
    });
    is_there
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::website_api::{execute_http_monitor, HttpMonitorRequestConfig, Refusal};
    use crate::test_support::{loopback_ssrf_policy, serve, BoxError};
    use axum::routing::get;
    use axum::Router;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    const MIB: usize = 1024 * 1024;

    /// 1 MiB for each check, and 8 MiB for all of a test's own together.
    fn memory() -> &'static SharedMemory {
        Box::leak(Box::new(SharedMemory::of_megabytes(1, 8)))
    }

    /// A check of a website that answers with 3 MiB, and how often it was asked.
    async fn large_website() -> Result<(HttpMonitorRequestConfig, Arc<AtomicUsize>), BoxError> {
        let asked = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&asked);
        let answer = move || async move {
            counted.fetch_add(1, Ordering::SeqCst);
            "x".repeat(3 * MIB)
        };
        let address = serve(Router::new().route("/", get(answer))).await?;
        let url = format!("http://{address}/");
        let mut config = HttpMonitorRequestConfig::website(url, false, loopback_ssrf_policy());
        config.max_response_bytes = 5 * MIB;
        Ok((config, asked))
    }

    /// The answers to other checks that hold all that is shared.
    fn all_held(all: &'static SharedMemory) -> Result<[MemoryShare; 2], AllHeld> {
        let mut others = [all.share(), all.share()];
        for other in &mut others {
            other.hold_at_least(9 * MIB)?;
        }
        Ok(others)
    }

    #[tokio::test]
    async fn an_answer_that_does_not_fit_is_asked_for_again_when_others_were_sent(
    ) -> Result<(), BoxError> {
        let all = memory();
        let others = all_held(all)?;
        let (config, asked) = large_website().await?;
        let sends_the_others = async {
            while !is_short() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            drop(others);
        };
        let both = async {
            start_step();
            let (outcome, ()) = tokio::join!(execute_http_monitor(&config), sends_the_others);
            (outcome, is_short())
        };
        let (outcome, is_short) = counted_in(all, both).await;
        assert!(outcome.is_online && !is_short, "{}", outcome.failure_cause);
        assert_eq!(outcome.response_body.map(|body| body.len()), Some(3 * MIB));
        // To its target it was one more request, and to the monitor's page no attempt that failed.
        assert_eq!(
            (asked.load(Ordering::SeqCst), outcome.total_attempts),
            (2, 1)
        );
        // The check has ended: what it held is free again.
        all_held(all)?;
        Ok(())
    }

    #[tokio::test]
    async fn an_answer_without_memory_is_not_waited_for_longer_than_its_time(
    ) -> Result<(), BoxError> {
        let all = memory();
        let _others = all_held(all)?;
        let (mut config, asked) = large_website().await?;
        config.timeout = Duration::from_millis(300);
        config.retries = 3;
        let check = async { (execute_http_monitor(&config).await, is_short()) };
        let (outcome, is_short) = counted_in(all, check).await;
        assert!(!outcome.is_online && is_short);
        assert_eq!(outcome.refusal, Some(Refusal::NoMemory));
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[tokio::test]
    async fn the_answers_to_all_steps_of_a_check_count() {
        let check = async {
            let mut needed = Vec::new();
            for answer in [2 * MIB, MIB] {
                start_step();
                // Another attempt at a step takes the place of the one before.
                hold(answer, 5 * MIB)?;
                hold(answer / 2, 5 * MIB)?;
                needed.extend(with_held(|held| held.needed));
            }
            Ok::<_, AllHeld>(needed)
        };
        let needed = counted_in(memory(), check).await;
        assert_eq!(needed, Ok(vec![4 * MIB, 6 * MIB]));
    }
}
