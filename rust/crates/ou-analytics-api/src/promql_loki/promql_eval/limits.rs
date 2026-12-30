//! How much a query may take of the server: the samples it holds, and the time it is worked on
//! (`PROMQL_DEFAULT_MAX_SAMPLES` and `PROMQL_DEFAULT_TIMEOUT_MS` of Node's `PromQLEngine.ts`).

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::PromEvalError;

/// The most samples a query may read, hold of its subqueries, or answer.
const MAX_SAMPLES: usize = 5_000_000;

/// How long a query may be worked on, once its samples are read.
const MAX_TIME: Duration = Duration::from_secs(30);

/// How many samples are worked through between two looks at the clock.
const SAMPLES_BETWEEN_LOOKS: usize = 50_000;

const TOO_MANY_SAMPLES: &str = "The query needs more than 5,000,000 samples. Shorten the time \
     range, add label matchers, or use a larger step.";

const TOOK_TOO_LONG: &str = "The query took longer than 30 seconds. Shorten the time range, add \
     label matchers, or aggregate fewer series.";

/// Samples, counted by all who gather them at once.
#[derive(Debug, Default)]
pub(in crate::promql_loki) struct SampleCount(AtomicUsize);

impl SampleCount {
    /// Checks whether adding `more` samples would exceed [`MAX_SAMPLES`] without mutating the count.
    pub(in crate::promql_loki) fn check_additional(
        &self,
        more: usize,
    ) -> Result<(), PromEvalError> {
        let before = self.0.load(Ordering::Relaxed);
        if before.saturating_add(more) > MAX_SAMPLES {
            return Err(PromEvalError::Execution(TOO_MANY_SAMPLES.to_string()));
        }
        Ok(())
    }

    /// Counts `more` samples, refused once they are too many for one query.
    pub(in crate::promql_loki) fn add(&self, more: usize) -> Result<(), PromEvalError> {
        let before = self.0.fetch_add(more, Ordering::Relaxed);
        if before.saturating_add(more) > MAX_SAMPLES {
            return Err(PromEvalError::Execution(TOO_MANY_SAMPLES.to_string()));
        }
        Ok(())
    }
}

/// The time a query is still worked on: up to its limit, or until whoever asked has gone.
#[derive(Debug)]
pub(in crate::promql_loki) struct WorkTime {
    until: Instant,
    is_abandoned: Arc<AtomicBool>,
    since_look: Cell<usize>,
}

impl WorkTime {
    pub(super) fn of(limit: Duration, is_abandoned: Arc<AtomicBool>) -> Self {
        Self {
            until: Instant::now() + limit,
            is_abandoned,
            since_look: Cell::new(0),
        }
    }

    /// A part of this time: `limit` from now on, and no longer than all of it.
    pub(in crate::promql_loki) fn at_most(&self, limit: Duration) -> Self {
        Self {
            until: self.until.min(Instant::now() + limit),
            is_abandoned: Arc::clone(&self.is_abandoned),
            since_look: Cell::new(0),
        }
    }

    /// To be called for every `samples` worked through: an error once the time is over.
    pub(in crate::promql_loki) fn spend(&self, samples: usize) -> Result<(), PromEvalError> {
        let since_look = self.since_look.get().saturating_add(samples);
        if since_look < SAMPLES_BETWEEN_LOOKS {
            self.since_look.set(since_look);
            return Ok(());
        }
        self.since_look.set(0);
        self.check()
    }

    /// An error once the time is over: for what takes long itself.
    pub(in crate::promql_loki) fn check(&self) -> Result<(), PromEvalError> {
        if self.is_abandoned.load(Ordering::Relaxed) || Instant::now() >= self.until {
            return Err(PromEvalError::Timeout(TOOK_TOO_LONG.to_string()));
        }
        Ok(())
    }
}

/// What `work` makes of the samples of a query. It may take seconds, so it runs on a thread that
/// serves no other requests, and ends at its time limit.
pub(in crate::promql_loki) async fn work_out<T: Send + 'static>(
    work: impl FnOnce(&WorkTime) -> Result<T, PromEvalError> + Send + 'static,
) -> Result<T, PromEvalError> {
    let asker = Asker::default();
    let is_abandoned = Arc::clone(&asker.is_gone);
    let worked = tokio::task::spawn_blocking(move || work(&WorkTime::of(MAX_TIME, is_abandoned)));
    worked.await.map_err(|error| {
        PromEvalError::Internal(format!("A query's thread ended before its answer: {error}"))
    })?
}

/// Whoever waits for an answer. They may close the page before it is there.
#[derive(Default)]
struct Asker {
    is_gone: Arc<AtomicBool>,
}

impl Drop for Asker {
    fn drop(&mut self) {
        self.is_gone.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_are_refused_past_five_million_whoever_reads_them() {
        let samples = SampleCount::default();
        assert!(samples.add(4_999_999).is_ok());
        assert!(samples.add(1).is_ok());
        let refused = samples.add(1).map_err(|error| error.to_string());
        assert_eq!(refused, Err(TOO_MANY_SAMPLES.to_string()));
    }

    #[test]
    fn a_query_ends_at_its_time_limit() {
        let time = WorkTime::of(Duration::ZERO, Arc::default());
        assert!(time.spend(SAMPLES_BETWEEN_LOOKS - 1).is_ok());
        assert!(matches!(
            time.spend(1),
            Err(PromEvalError::Timeout(told)) if told == TOOK_TOO_LONG
        ));
        let time = WorkTime::of(MAX_TIME, Arc::default());
        assert!(time.at_most(Duration::ZERO).check().is_err());
        assert!(time.spend(SAMPLES_BETWEEN_LOOKS).is_ok());
    }

    #[tokio::test]
    async fn nobody_waits_for_a_query_and_it_ends() -> Result<(), Box<dyn std::error::Error>> {
        let (started, begins) = tokio::sync::oneshot::channel();
        let (ended, ends) = tokio::sync::oneshot::channel();
        let asked = tokio::spawn(work_out(move |time| {
            let _ = started.send(());
            let end = loop {
                if let Err(end) = time.spend(SAMPLES_BETWEEN_LOOKS) {
                    break end;
                }
            };
            let _ = ended.send(());
            Err::<(), _>(end)
        }));
        begins.await?;
        asked.abort();
        // Long before its thirty seconds are over.
        tokio::time::timeout(Duration::from_secs(10), ends).await??;
        Ok(())
    }
}
