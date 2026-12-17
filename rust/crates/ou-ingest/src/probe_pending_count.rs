//! The pending count a probe's autoscaler reads (Node's `ProbePendingCount.ts`, #7920, #14741).
//!
//! KEDA scales a probe's replicas on how many of its monitors are due: `/monitor/pending-count`,
//! which it reads through the probe's `/metrics/queue-size`. What it does with an answer that
//! does not come is as bad as a wrong one: it gives up after three seconds, and after three
//! failed reads in a row the Helm chart's ScaledObject falls back to one replica. And an answer
//! of 0 scales the probe down.
//!
//! So a count takes a slot of the work lane, as any request for work does, and when this server
//! is too busy to count in time - the lane refuses it, or it takes longer than
//! [`ANSWER_WITHIN`] - the probe is told the last count any `app` server made for it in the last
//! [`KEPT_FOR`], never 0: a busy spell keeps the fleet the size it was. A count that runs late
//! still finishes, and is kept for the next read.
//!
//! The last count is kept in the cache the `app` servers share, so whichever of them the next
//! read lands on has it. With none to give, the read waits for its own count.

use crate::probe_scheduling::{ProbeSchedulingLane, ProbeSchedulingLimiter, SchedulingRefusal};
use ou_cache::CacheBackend;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

/// The longest a read waits for a fresh count while there is a last one
/// (`PENDING_COUNT_ANSWER_WITHIN_MS`).
pub const ANSWER_WITHIN: Duration = Duration::from_secs(2);

/// How long a count is kept to answer busy reads with (`LAST_PENDING_COUNT_KEPT_FOR_SECONDS`).
pub const KEPT_FOR: Duration = Duration::from_secs(15 * 60);

/// Why there is no count to answer with, not even a last one.
#[derive(Debug)]
pub enum PendingCountFailure<E> {
    /// The lane is busy.
    Busy(SchedulingRefusal),
    /// The count itself failed.
    Failed(E),
}

/// The counts made for each probe lately, where every `app` server finds them.
#[derive(Clone, Default)]
pub struct PendingCounts {
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for PendingCounts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingCounts")
            .field("has_cache", &self.cache.is_some())
            .finish()
    }
}

impl PendingCounts {
    /// Counts kept in `cache`.
    pub fn kept_in(cache: Arc<dyn CacheBackend>) -> Self {
        Self { cache: Some(cache) }
    }

    /// What `probe_id` is answered: `count`'s answer when it comes in time, else the last count
    /// kept. A failure only when there is none.
    pub async fn get<F, E>(
        &self,
        limiter: &Arc<ProbeSchedulingLimiter>,
        probe_id: &str,
        count: F,
    ) -> Result<i64, PendingCountFailure<E>>
    where
        F: Future<Output = Result<i64, E>> + Send + 'static,
        E: std::fmt::Display + Send + 'static,
    {
        let last = self.last(probe_id).await;
        let counting = {
            let (counts, limiter) = (self.clone(), Arc::clone(limiter));
            let probe_id = probe_id.to_string();
            // With a last count to give, a read waits no longer for a slot than it may take at all.
            let max_wait = last.map(|_| ANSWER_WITHIN);
            async move {
                let key = format!("{probe_id}:pending-count");
                let slot = limiter
                    .acquire_within(ProbeSchedulingLane::Work, &key, max_wait)
                    .await
                    .map_err(PendingCountFailure::Busy)?;
                let fresh = count.await.map_err(PendingCountFailure::Failed)?;
                drop(slot);
                counts.keep(&probe_id, fresh).await;
                Ok(fresh)
            }
        };
        let Some(last) = last else {
            return counting.await;
        };
        // A task of its own, so a count that comes too late for this read is made for the next.
        let failure = match tokio::time::timeout(ANSWER_WITHIN, tokio::spawn(counting)).await {
            Ok(Ok(Ok(fresh))) => return Ok(fresh),
            Ok(Ok(Err(PendingCountFailure::Busy(refusal)))) => refusal.to_string(),
            Ok(Ok(Err(PendingCountFailure::Failed(error)))) => error.to_string(),
            Ok(Err(stopped)) => stopped.to_string(),
            Err(_) => "it takes too long".to_string(),
        };
        tracing::debug!(
            probe_id,
            last,
            reason = %failure,
            "a probe's pending count could not be made in time; it is told its last count"
        );
        Ok(last)
    }

    /// The last count kept for `probe_id`, or `None`: never kept, expired or out of reach.
    async fn last(&self, probe_id: &str) -> Option<i64> {
        let cache = self.cache.as_ref()?;
        match cache.get(&key_of(probe_id)).await {
            // Digits only, as it is written: a made-up 0 would scale the probe down.
            Ok(kept) => kept
                .filter(|kept| !kept.is_empty() && kept.bytes().all(|byte| byte.is_ascii_digit()))
                .and_then(|kept| kept.parse().ok()),
            Err(error) => {
                tracing::debug!(probe_id, %error, "a probe's last pending count could not be read");
                None
            }
        }
    }

    /// Keeps `count` for busy reads, as well as it can.
    async fn keep(&self, probe_id: &str, count: i64) {
        let Some(cache) = self.cache.as_ref() else {
            return;
        };
        let kept = cache
            .set(&key_of(probe_id), count.to_string(), KEPT_FOR)
            .await;
        if let Err(error) = kept {
            tracing::debug!(probe_id, %error, "a probe's pending count could not be kept");
        }
    }
}

/// Where a probe's last count is (`GlobalCache`'s `probe-pending-count` namespace).
fn key_of(probe_id: &str) -> String {
    format!("probe-pending-count-{probe_id}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;

    type TestResult = Result<(), PendingCountFailure<String>>;

    const PROBE: &str = "a-probe";

    /// A server that runs one request for work at once, and its counts.
    fn server(
        cache: Option<Arc<LocalCacheBackend>>,
    ) -> (Arc<ProbeSchedulingLimiter>, PendingCounts) {
        let counts = cache.map_or_else(PendingCounts::default, |cache| {
            PendingCounts::kept_in(cache)
        });
        (Arc::new(ProbeSchedulingLimiter::new(1, 1, 1)), counts)
    }

    async fn counted(answer: i64) -> Result<i64, String> {
        Ok(answer)
    }

    #[tokio::test(start_paused = true)]
    async fn a_busy_server_answers_with_the_last_count_and_never_with_0() -> TestResult {
        let cache = Arc::new(LocalCacheBackend::new(10));
        let (limiter, counts) = server(Some(Arc::clone(&cache)));
        assert_eq!(counts.get(&limiter, PROBE, counted(7)).await?, 7);

        // Its one slot is taken: the count cannot start in time, on this server or another.
        let slot = limiter.try_acquire(ProbeSchedulingLane::Work);
        assert!(slot.is_some());
        assert_eq!(counts.get(&limiter, PROBE, counted(9)).await?, 7);
        let (other, elsewhere) = server(Some(cache));
        let others_slot = other.try_acquire(ProbeSchedulingLane::Work);
        assert_eq!(elsewhere.get(&other, PROBE, counted(9)).await?, 7);
        drop((slot, others_slot));

        // Free again, it counts. A probe with nothing due is told so.
        assert_eq!(counts.get(&limiter, PROBE, counted(0)).await?, 0);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn a_count_that_fails_or_runs_late_is_answered_with_the_last_one() -> TestResult {
        let (limiter, counts) = server(Some(Arc::new(LocalCacheBackend::new(10))));
        assert_eq!(counts.get(&limiter, PROBE, counted(7)).await?, 7);
        let failing = async { Err::<i64, _>("the database is away".to_string()) };
        assert_eq!(counts.get(&limiter, PROBE, failing).await?, 7);

        let slow = async {
            tokio::time::sleep(ANSWER_WITHIN * 2).await;
            Ok::<_, String>(11)
        };
        assert_eq!(counts.get(&limiter, PROBE, slow).await?, 7);
        // It went on, and the next read has what it found.
        tokio::time::sleep(ANSWER_WITHIN * 2).await;
        let failing = async { Err::<i64, _>("the database is away".to_string()) };
        assert_eq!(counts.get(&limiter, PROBE, failing).await?, 11);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn with_no_last_count_a_read_waits_for_its_own_and_says_why_there_is_none() -> TestResult
    {
        for cache in [None, Some(Arc::new(LocalCacheBackend::new(10)))] {
            let (limiter, counts) = server(cache);
            let slow = async {
                tokio::time::sleep(ANSWER_WITHIN * 2).await;
                Ok::<_, String>(11)
            };
            assert_eq!(counts.get(&limiter, PROBE, slow).await?, 11);
        }
        let (limiter, counts) = server(None);
        let _slot = limiter.try_acquire(ProbeSchedulingLane::Work);
        let busy = counts.get(&limiter, PROBE, counted(9)).await;
        assert!(
            matches!(busy, Err(PendingCountFailure::Busy(_))),
            "{busy:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn what_is_no_count_is_not_answered() -> TestResult {
        let cache = Arc::new(LocalCacheBackend::new(10));
        let (limiter, counts) = server(Some(Arc::clone(&cache)));
        for kept in ["", "-1", "seven", " 7"] {
            let set = cache.set(&key_of(PROBE), kept.to_string(), KEPT_FOR).await;
            assert!(set.is_ok());
            let failing = async { Err::<i64, _>("the database is away".to_string()) };
            let answer = counts.get(&limiter, PROBE, failing).await;
            assert!(
                matches!(answer, Err(PendingCountFailure::Failed(_))),
                "{kept:?}: {answer:?}"
            );
        }
        Ok(())
    }
}
