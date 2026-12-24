//! How a job that pages people goes through many rows: in the order of their ids, a page at a
//! time, and a few rows of a page at the same time (Node's `forEachWithConcurrency`). A job whose
//! time ran out before it had been through them all goes on there when it runs next, and comes
//! round to the rows before it afterwards: rows that take long do not take the others' turn.

use futures::future::BoxFuture;
use futures::stream::{FuturesUnordered, StreamExt};
use ou_cache::CacheBackend;
use std::time::Duration;
use uuid::Uuid;

/// How many rows are worked on at the same time (`POLICY_RUN_CONCURRENCY`,
/// `USER_LOG_CONCURRENCY`).
const AT_ONCE: usize = 8;

/// How long the row a job stopped after is kept.
const STOPPED_AFTER_KEPT_FOR: Duration = Duration::from_secs(60 * 60);

/// A round through all the rows.
pub(super) struct Round<'a> {
    cache: &'a dyn CacheBackend,
    key: String,
    /// The row the job stopped after when it ran last, which this round began after.
    began_after: Option<Uuid>,
    after: Option<Uuid>,
    up_to: Option<Uuid>,
}

impl<'a> Round<'a> {
    /// The round of `job` that begins now, or goes on where the last one stopped.
    pub(super) async fn begin(cache: &'a dyn CacheBackend, job: &str) -> Self {
        let key = format!("on-call-job-stopped-after-{job}");
        let began_after = match cache.get(&key).await {
            Ok(kept) => kept.and_then(|id| Uuid::parse_str(&id).ok()),
            Err(error) => {
                tracing::debug!(%error, "Could not read where {job} stopped; it begins at the start");
                None
            }
        };
        Self {
            cache,
            key,
            began_after,
            after: began_after,
            up_to: None,
        }
    }

    /// Where the rows that come next are: after the first id, up to the second.
    pub(super) fn next(&self) -> (Option<Uuid>, Option<Uuid>) {
        (self.after, self.up_to)
    }

    /// The job worked on the first `begun` of the rows `ids`, a page of up to `page_size`.
    /// Whether it goes on: not once it has been through all rows, nor when its time ran out
    /// before it had begun them all.
    pub(super) async fn goes_on(&mut self, ids: &[Uuid], begun: usize, page_size: usize) -> bool {
        if begun < ids.len() || ids.len() >= page_size {
            self.after = ids[..begun].last().copied().or(self.after);
        }
        if begun < ids.len() {
            self.keep(self.after).await;
            return false;
        }
        if ids.len() >= page_size {
            return true;
        }
        if self.began_after.is_some() && self.up_to.is_none() {
            // It began part way: the rows before are left.
            self.after = None;
            self.up_to = self.began_after;
            return true;
        }
        self.keep(None).await;
        false
    }

    /// Keeps the row the job stopped after; with none it begins at the start when it runs next.
    async fn keep(&self, stopped_after: Option<Uuid>) {
        let kept = match stopped_after {
            Some(row) => {
                let row = row.to_string();
                self.cache.set(&self.key, row, STOPPED_AFTER_KEPT_FOR).await
            }
            None if self.began_after.is_some() => self.cache.delete(&self.key).await,
            None => return,
        };
        if let Err(error) = kept {
            tracing::warn!(%error, "Could not keep where a job stopped");
        }
    }
}

/// Works on the rows of one page in their order, a few at the same time, and begins no more once
/// the job's time ran out. What each gave: as many as were begun.
pub(super) async fn work_on<R>(
    rows: Vec<BoxFuture<'_, R>>,
    has_passed: &(dyn Fn() -> bool + Sync),
) -> Vec<R> {
    let mut rows = rows.into_iter();
    let mut under_way = FuturesUnordered::new();
    let mut done = Vec::new();
    loop {
        while under_way.len() < AT_ONCE && !has_passed() {
            let Some(row) = rows.next() else { break };
            under_way.push(row);
        }
        match under_way.next().await {
            Some(gave) => done.push(gave),
            None => return done,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;
    use tokio::time::sleep;

    /// Goes through the rows 1 to 10, three a page, until `time` rows are done.
    async fn run_of_job(cache: &LocalCacheBackend, time: usize) -> Vec<Uuid> {
        let mut round = Round::begin(cache, "a-job").await;
        let mut done = Vec::new();
        loop {
            let (after, up_to) = round.next();
            let page: Vec<Uuid> = rows(1..=10)
                .into_iter()
                .filter(|row| after.is_none_or(|after| *row > after))
                .filter(|row| up_to.is_none_or(|up_to| *row <= up_to))
                .take(3)
                .collect();
            let begun = page.len().min(time - done.len());
            done.extend(&page[..begun]);
            if !round.goes_on(&page, begun, 3).await {
                return done;
            }
        }
    }

    fn rows(numbers: impl IntoIterator<Item = u128>) -> Vec<Uuid> {
        numbers.into_iter().map(Uuid::from_u128).collect()
    }

    #[tokio::test]
    async fn a_job_whose_time_ran_out_goes_on_where_it_stopped() {
        let cache = LocalCacheBackend::new(100);
        assert_eq!(run_of_job(&cache, 4).await, rows(1..=4));
        assert_eq!(run_of_job(&cache, 4).await, rows(5..=8));
        // Round the end, and on from there.
        assert_eq!(run_of_job(&cache, 4).await, rows([9, 10, 1, 2]));
        assert_eq!(run_of_job(&cache, 4).await, rows(3..=6));
        // With time for all of them it goes through each once, and begins at the start then.
        assert_eq!(run_of_job(&cache, 20).await, rows((7..=10).chain(1..=6)));
        assert_eq!(run_of_job(&cache, 20).await, rows(1..=10));
    }

    fn slow_rows(count: usize) -> Vec<BoxFuture<'static, usize>> {
        (0..count)
            .map(|row| -> BoxFuture<'static, usize> {
                Box::pin(async move {
                    sleep(Duration::from_millis(50)).await;
                    row
                })
            })
            .collect()
    }

    #[tokio::test]
    async fn several_rows_are_worked_on_at_the_same_time() {
        let began = Instant::now();
        let mut done = work_on(slow_rows(24), &|| false).await;
        done.sort_unstable();
        assert_eq!(done, (0..24).collect::<Vec<_>>());
        assert!(began.elapsed() < Duration::from_millis(600), "one by one");
    }

    #[tokio::test]
    async fn none_is_begun_once_the_time_ran_out() {
        let asked = AtomicUsize::new(0);
        let has_passed = || asked.fetch_add(1, Ordering::SeqCst) >= 3;
        let mut done = work_on(slow_rows(24), &has_passed).await;
        done.sort_unstable();
        assert_eq!(done, [0, 1, 2]);
        assert_eq!(work_on(slow_rows(5), &|| true).await, [0usize; 0]);
    }
}
