//! Node's `JobRotation`: a job that works through every project, budget or other item, and stops at its
//! deadline, visits them in the order of their keys from just after the one its last run
//! started last, round to the first and on - so a run cut short is carried on by the next,
//! and the last items are reached too. Where it is kept, as Node keeps it: the cache's
//! `job-rotation-cursor-<job>`, moved before an item's work, so an item that brings the
//! worker down is passed over by the next run, not tried first for ever. A cursor that cannot
//! be read or kept starts the run from the top, which costs nothing but the order.

use crate::execution::JobDeadline;
use ou_cache::CacheBackend;
use std::collections::HashSet;
use std::time::Duration;

/// The namespace of the cursors (`JOB_ROTATION_CURSOR_NAMESPACE`).
pub const CURSOR_NAMESPACE: &str = "job-rotation-cursor";

/// Longer than any job's period (`JOB_ROTATION_CURSOR_TTL_SECONDS`).
pub const CURSOR_TTL: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// The key a job's cursor is kept under (`GlobalCache`'s `<namespace>-<key>`).
pub fn cursor_key(job_name: &str) -> String {
    format!("{CURSOR_NAMESPACE}-{job_name}")
}

/// `keyedEntries`: the items with their keys, in the order given - each key once, for the
/// first item with it; an item with no key is left out.
pub fn keyed_entries<T>(items: Vec<T>, key_of: impl Fn(&T) -> Option<String>) -> Vec<(String, T)> {
    let mut seen: HashSet<String> = HashSet::with_capacity(items.len());
    let mut entries: Vec<(String, T)> = Vec::with_capacity(items.len());
    for item in items {
        let Some(key) = key_of(&item).filter(|key| !key.is_empty()) else {
            continue;
        };
        if seen.insert(key.clone()) {
            entries.push((key, item));
        }
    }
    entries
}

/// `orderForRotation`: the items by key, from the first key after `start_after` to the last,
/// then from the first.
pub fn order_for_rotation<T>(
    items: Vec<T>,
    key_of: impl Fn(&T) -> Option<String>,
    start_after: Option<&str>,
) -> Vec<(String, T)> {
    let mut sorted = keyed_entries(items, key_of);
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let Some(start_after) = start_after.filter(|key| !key.is_empty()) else {
        return sorted;
    };
    // Every key is after it (0), or none is: from the top.
    match sorted
        .iter()
        .position(|(key, _)| key.as_str() > start_after)
    {
        Some(start) if start > 0 => {
            sorted.rotate_left(start);
            sorted
        }
        _ => sorted,
    }
}

/// `readCursor`: where the job's last run was; none when it cannot be read.
pub async fn read_cursor(cache: &dyn CacheBackend, job_name: &str) -> Option<String> {
    match cache.get(&cursor_key(job_name)).await {
        Ok(cursor) => cursor,
        Err(err) => {
            tracing::warn!(
                "{job_name}: where its last run stopped could not be read, so this run starts from the top: {err}"
            );
            None
        }
    }
}

/// One run's way through its items (`JobRotationRun`).
pub struct RotationRun<'a> {
    cache: &'a dyn CacheBackend,
    job_name: &'a str,
    cursor_save_failed: bool,
    /// The items whose work was started.
    pub started: u64,
    /// Whether the deadline stopped the run before its last item.
    pub stopped_at_deadline: bool,
}

impl std::fmt::Debug for RotationRun<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RotationRun")
            .field("job_name", &self.job_name)
            .field("started", &self.started)
            .field("stopped_at_deadline", &self.stopped_at_deadline)
            .finish_non_exhaustive()
    }
}

impl<'a> RotationRun<'a> {
    /// A run of `job_name` keeping its place in `cache`.
    pub fn new(cache: &'a dyn CacheBackend, job_name: &'a str) -> Self {
        Self {
            cache,
            job_name,
            cursor_save_failed: false,
            started: 0,
            stopped_at_deadline: false,
        }
    }

    /// `begin`: before the work of the item of `key` - false once the deadline has passed,
    /// to start no more; otherwise the cursor is moved to it and it is counted.
    pub async fn begin(&mut self, key: &str, deadline: &JobDeadline) -> bool {
        if deadline.has_passed() {
            self.stopped_at_deadline = true;
            return false;
        }
        self.go_on_after(key).await;
        self.started += 1;
        true
    }

    /// Has the next run go on after the item of `key`: the last one started, unless the run
    /// passed items by that are to have their turn first.
    pub async fn go_on_after(&mut self, key: &str) {
        if let Err(err) = self
            .cache
            .set(&cursor_key(self.job_name), key.to_string(), CURSOR_TTL)
            .await
        {
            // Once a run: the items are worked through all the same.
            if !self.cursor_save_failed {
                tracing::warn!(
                    "{}: where this run is could not be kept, so the next run may start from the top: {err}",
                    self.job_name
                );
            }
            self.cursor_save_failed = true;
        }
    }

    /// `finish`: after the last item, or the first not started.
    pub fn finish(&self, total: usize) {
        if self.stopped_at_deadline {
            tracing::warn!(
                "{}: started {} of {total} before its deadline passed; its next run carries on with the rest.",
                self.job_name,
                self.started
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::DeadlineReason;
    use async_trait::async_trait;
    use ou_cache::{CacheError, LocalCacheBackend};

    #[derive(Debug)]
    struct FailingCache;

    #[async_trait]
    impl CacheBackend for FailingCache {
        async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
            Err(CacheError::Backend("cache down".into()))
        }
        async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), CacheError> {
            Err(CacheError::Backend("cache down".into()))
        }
        async fn delete(&self, _key: &str) -> Result<(), CacheError> {
            Err(CacheError::Backend("cache down".into()))
        }
    }

    fn keys(entries: &[(String, u32)]) -> Vec<&str> {
        entries.iter().map(|(key, _)| key.as_str()).collect()
    }

    #[test]
    fn items_are_visited_from_just_after_the_last_one_started() {
        let items = vec![3, 1, 2, 2, 0];
        let key_of = |item: &u32| (*item != 0).then(|| format!("k{item}"));
        assert_eq!(
            keys(&order_for_rotation(items.clone(), key_of, None)),
            ["k1", "k2", "k3"]
        );
        assert_eq!(
            keys(&order_for_rotation(items.clone(), key_of, Some("k1"))),
            ["k2", "k3", "k1"]
        );
        assert_eq!(
            keys(&order_for_rotation(items.clone(), key_of, Some("k3"))),
            ["k1", "k2", "k3"]
        );
        assert_eq!(
            keys(&order_for_rotation(items.clone(), key_of, Some("k0"))),
            ["k1", "k2", "k3"]
        );
        assert_eq!(
            keys(&order_for_rotation(items, key_of, Some("k15"))),
            ["k2", "k3", "k1"]
        );
    }

    #[tokio::test]
    async fn a_run_keeps_its_place_and_stops_at_its_deadline() {
        let cache = LocalCacheBackend::new(10);
        let mut run = RotationRun::new(&cache, "Cloud:Test");
        assert!(format!("{run:?}").contains("Cloud:Test"));
        assert!(run.begin("k1", &JobDeadline::none()).await);
        assert!(run.begin("k2", &JobDeadline::none()).await);
        assert_eq!(
            read_cursor(&cache, "Cloud:Test").await.as_deref(),
            Some("k2")
        );
        let passed = JobDeadline::none();
        passed.end(DeadlineReason::Timeout("time is up".to_string()));
        assert!(!run.begin("k3", &passed).await);
        assert!(run.stopped_at_deadline);
        assert_eq!(run.started, 2);
        assert_eq!(
            read_cursor(&cache, "Cloud:Test").await.as_deref(),
            Some("k2")
        );
        run.finish(3);
        run.go_on_after("k1").await;
        assert_eq!(
            read_cursor(&cache, "Cloud:Test").await.as_deref(),
            Some("k1")
        );
        assert_eq!(run.started, 2);

        // Failing cache degrades gracefully: read_cursor returns None and begin still proceeds.
        let bad = FailingCache;
        assert_eq!(read_cursor(&bad, "Cloud:Test").await, None);
        let mut bad_run = RotationRun::new(&bad, "Cloud:Test");
        assert!(bad_run.begin("k1", &JobDeadline::none()).await);
        assert!(bad_run.begin("k2", &JobDeadline::none()).await);
        bad_run.finish(2);
    }
}
