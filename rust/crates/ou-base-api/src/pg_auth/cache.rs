//! The caches `PgAuthResolver` keeps, as Node's `InMemoryTTLCache` keeps them, and the
//! lookups whose concurrent misses share one read (Node's in-flight promises).

use futures::future::{BoxFuture, FutureExt, Shared};
use ou_db_pg::DbError;
use ou_runtime::faults::caught;
use ou_runtime::requests::spawn;
use parking_lot::Mutex;
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// A bounded map whose entries run out (`InMemoryTTLCache`): an entry is served until the
/// moment its lifetime ends, and a full cache drops its oldest entry for a new one.
#[derive(Debug)]
pub(crate) struct TtlCache<V> {
    max_entries: usize,
    entries: HashMap<String, Entry<V>>,
    by_age: BTreeMap<u64, String>,
    next_age: u64,
}

#[derive(Debug)]
struct Entry<V> {
    value: V,
    expires_at_ms: i64,
    age: u64,
}

impl<V: Clone> TtlCache<V> {
    pub(crate) fn new(max_entries: usize) -> Self {
        Self {
            max_entries,
            entries: HashMap::new(),
            by_age: BTreeMap::new(),
            next_age: 0,
        }
    }

    /// The entry under `key`, unless it has run out by `now_ms`.
    pub(crate) fn get(&mut self, key: &str, now_ms: i64) -> Option<V> {
        let expires_at_ms = self.entries.get(key)?.expires_at_ms;
        if now_ms > expires_at_ms {
            self.delete(key);
            return None;
        }
        self.entries.get(key).map(|entry| entry.value.clone())
    }

    /// Keeps `value` under `key` for `ttl_ms` from `now_ms`.
    pub(crate) fn set(&mut self, key: &str, value: V, ttl_ms: i64, now_ms: i64) {
        self.delete(key);
        if self.entries.len() >= self.max_entries {
            if let Some((_, oldest)) = self.by_age.pop_first() {
                self.entries.remove(&oldest);
            }
        }
        let age = self.next_age;
        self.next_age += 1;
        self.by_age.insert(age, key.to_string());
        self.entries.insert(
            key.to_string(),
            Entry {
                value,
                expires_at_ms: now_ms.saturating_add(ttl_ms),
                age,
            },
        );
    }

    pub(crate) fn delete(&mut self, key: &str) {
        if let Some(entry) = self.entries.remove(key) {
            self.by_age.remove(&entry.age);
        }
    }

    /// Drops every entry `drop` names, by its key and value.
    pub(crate) fn delete_where(&mut self, drop: impl Fn(&str, &V) -> bool) {
        let doomed: Vec<String> = self
            .entries
            .iter()
            .filter(|(key, entry)| drop(key, &entry.value))
            .map(|(key, _)| key.clone())
            .collect();
        for key in doomed {
            self.delete(&key);
        }
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.by_age.clear();
    }
}

/// A [`TtlCache`] of what is read elsewhere. What a read found that began before something was
/// forgotten is not kept after it: it may be the very thing that was forgotten.
#[derive(Debug)]
pub(crate) struct ReadThrough<V> {
    inner: Mutex<Remembered<V>>,
}

#[derive(Debug)]
struct Remembered<V> {
    values: TtlCache<V>,
    /// How many times something was forgotten.
    forgotten: u64,
}

/// When a read began, for [`ReadThrough::keep`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Begun(u64);

impl<V: Clone> ReadThrough<V> {
    pub(crate) fn new(max_entries: usize) -> Self {
        Self {
            inner: Mutex::new(Remembered {
                values: TtlCache::new(max_entries),
                forgotten: 0,
            }),
        }
    }

    /// The value under `key`, unless it has run out by `now_ms`.
    pub(crate) fn get(&self, key: &str, now_ms: i64) -> Option<V> {
        self.inner.lock().values.get(key, now_ms)
    }

    /// Begins a read whose result [`Self::keep`] is to keep: to be called before anything of it
    /// is read.
    pub(crate) fn begin(&self) -> Begun {
        Begun(self.inner.lock().forgotten)
    }

    /// Keeps what the read that `begun` found under `key` for `ttl_ms` from `now_ms`, unless
    /// something was forgotten meanwhile.
    pub(crate) fn keep(&self, begun: Begun, key: &str, value: V, ttl_ms: i64, now_ms: i64) {
        let mut inner = self.inner.lock();
        if inner.forgotten == begun.0 {
            inner.values.set(key, value, ttl_ms, now_ms);
        }
    }

    /// Forgets `key`.
    pub(crate) fn forget(&self, key: &str) {
        let mut inner = self.inner.lock();
        inner.forgotten += 1;
        inner.values.delete(key);
    }

    /// Forgets every entry `drop` names, by its key.
    pub(crate) fn forget_keys(&self, drop: impl Fn(&str) -> bool) {
        let mut inner = self.inner.lock();
        inner.forgotten += 1;
        inner.values.delete_where(|key, _| drop(key));
    }

    /// Forgets everything.
    pub(crate) fn clear(&self) {
        let mut inner = self.inner.lock();
        inner.forgotten += 1;
        inner.values.clear();
    }
}

type Load<V> = Shared<BoxFuture<'static, Result<V, DbError>>>;

/// A read under way, and who asked first (`tag`: the person a session lookup is for).
struct Flight<V> {
    id: u64,
    tag: String,
    load: Load<V>,
}

/// A cache whose misses are read once however many ask together, and whose reads count only
/// while nothing forgot their key meanwhile: what a read started before a change found is
/// never kept after it (Node's lookups, each kept only while still the current one). A read goes
/// on to its end when whoever asked for it has left.
pub(crate) struct LoadingCache<V> {
    cache: Arc<Mutex<TtlCache<V>>>,
    flights: Arc<Mutex<HashMap<String, Flight<V>>>>,
    next_flight: AtomicU64,
}

impl<V> std::fmt::Debug for LoadingCache<V> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadingCache").finish_non_exhaustive()
    }
}

impl<V: Clone + Send + Sync + 'static> LoadingCache<V> {
    pub(crate) fn new(max_entries: usize) -> Self {
        Self {
            cache: Arc::new(Mutex::new(TtlCache::new(max_entries))),
            flights: Arc::default(),
            next_flight: AtomicU64::new(0),
        }
    }

    /// The value under `key`: kept, or being read, or read now by `load` and kept for as long
    /// as `ttl_ms` says (`None`: not kept). `tag` names who asks, for `forget_tagged`.
    pub(crate) async fn get_or_load<F>(
        &self,
        key: &str,
        tag: &str,
        now_ms: impl Fn() -> i64 + Send + 'static,
        ttl_ms: impl Fn(&V) -> Option<i64> + Send + 'static,
        load: F,
    ) -> Result<V, DbError>
    where
        F: Future<Output = Result<V, DbError>> + Send + 'static,
    {
        if let Some(value) = self.cache.lock().get(key, now_ms()) {
            return Ok(value);
        }
        let shared = {
            let mut flights = self.flights.lock();
            match flights.get(key) {
                Some(flight) => flight.load.clone(),
                None => {
                    let id = self.next_flight.fetch_add(1, Ordering::Relaxed);
                    let shared = self
                        .to_its_end(id, key.to_string(), now_ms, ttl_ms, load)
                        .boxed()
                        .shared();
                    flights.insert(
                        key.to_string(),
                        Flight {
                            id,
                            tag: tag.to_string(),
                            load: shared.clone(),
                        },
                    );
                    // Only those who wait for it would move it on: once they left, it would stop
                    // where it is, with the connection to PostgreSQL it has.
                    spawn(shared.clone());
                    shared
                }
            }
        };
        shared.await
    }

    /// The read `id` of `key` by `load`, which ends the flight and keeps what it found.
    fn to_its_end(
        &self,
        id: u64,
        key: String,
        now_ms: impl Fn() -> i64 + Send + 'static,
        ttl_ms: impl Fn(&V) -> Option<i64> + Send + 'static,
        load: impl Future<Output = Result<V, DbError>> + Send + 'static,
    ) -> impl Future<Output = Result<V, DbError>> + Send + 'static {
        let (cache, flights) = (Arc::clone(&self.cache), Arc::clone(&self.flights));
        async move {
            let result = caught(load)
                .await
                .unwrap_or_else(|panicked| Err(DbError::Database(panicked.to_string())));
            let mut flights = flights.lock();
            if flights.get(&key).is_some_and(|flight| flight.id == id) {
                flights.remove(&key);
                if let Ok(value) = &result {
                    if let Some(ttl) = ttl_ms(value) {
                        cache.lock().set(&key, value.clone(), ttl, now_ms());
                    }
                }
            }
            result
        }
    }

    /// What is kept under `key` and not run out, and who asked for a read of it under way.
    pub(crate) fn known(&self, key: &str, now_ms: i64) -> (Option<V>, Option<String>) {
        let kept = self.cache.lock().get(key, now_ms);
        let asker = self
            .flights
            .lock()
            .get(key)
            .map(|flight| flight.tag.clone());
        (kept, asker)
    }

    /// Keeps `value` under `key`, in place of what was kept or being read.
    pub(crate) fn put(&self, key: &str, value: V, ttl_ms: i64, now_ms: i64) {
        self.flights.lock().remove(key);
        self.cache.lock().set(key, value, ttl_ms, now_ms);
    }

    /// Forgets `key`, and the read of it under way.
    pub(crate) fn forget(&self, key: &str) {
        self.flights.lock().remove(key);
        self.cache.lock().delete(key);
    }

    /// Forgets every key `drop` names, kept or being read.
    pub(crate) fn forget_keys(&self, drop: impl Fn(&str) -> bool) {
        self.flights.lock().retain(|key, _| !drop(key));
        self.cache.lock().delete_where(|key, _| drop(key));
    }

    /// Forgets the kept values `drop` names, and the reads under way `tag` asked for.
    pub(crate) fn forget_tagged(&self, tag: &str, drop: impl Fn(&V) -> bool) {
        self.flights.lock().retain(|_, flight| flight.tag != tag);
        self.cache.lock().delete_where(|_, value| drop(value));
    }

    /// Forgets everything.
    pub(crate) fn clear(&self) {
        self.flights.lock().clear();
        self.cache.lock().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::sync::oneshot;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn an_entry_is_served_until_its_lifetime_ends_and_not_after() {
        let mut cache: TtlCache<u32> = TtlCache::new(10);
        cache.set("a", 1, 100, 1_000);
        assert_eq!(cache.get("a", 1_100), Some(1));
        assert_eq!(cache.get("a", 1_101), None);
        assert_eq!(cache.get("a", 1_000), None, "run out, it is gone");
        assert_eq!(cache.get("b", 1_000), None);
    }

    #[test]
    fn a_full_cache_drops_its_oldest_entry_and_setting_again_renews_an_entry() {
        let mut cache: TtlCache<u32> = TtlCache::new(2);
        cache.set("a", 1, 100, 0);
        cache.set("b", 2, 100, 0);
        cache.set("a", 3, 100, 0);
        cache.set("c", 4, 100, 0);
        assert_eq!(
            cache.get("b", 0),
            None,
            "b is the oldest once a is set again"
        );
        assert_eq!(cache.get("a", 0), Some(3));
        assert_eq!(cache.get("c", 0), Some(4));
        cache.delete("a");
        cache.delete("a");
        assert_eq!(cache.get("a", 0), None);
        // A cache that keeps nothing has nothing to drop.
        let mut none: TtlCache<u32> = TtlCache::new(0);
        none.set("a", 1, 100, 0);
        assert_eq!(none.get("a", 0), Some(1));
    }

    #[test]
    fn entries_are_dropped_by_key_and_value_or_all_at_once() {
        let mut cache: TtlCache<u32> = TtlCache::new(10);
        cache.set("a:1", 1, 100, 0);
        cache.set("a:2", 2, 100, 0);
        cache.set("b:1", 3, 100, 0);
        cache.delete_where(|key, value| key.starts_with("a:") && *value == 2);
        assert_eq!(cache.get("a:1", 0), Some(1));
        assert_eq!(cache.get("a:2", 0), None);
        cache.clear();
        assert_eq!(cache.get("a:1", 0), None);
        assert_eq!(cache.get("b:1", 0), None);
    }

    #[test]
    fn what_a_read_found_is_kept_only_when_nothing_was_forgotten_since_it_began() {
        let cache: ReadThrough<u32> = ReadThrough::new(10);
        let begun = cache.begin();
        cache.keep(begun, "a", 1, 100, 0);
        assert_eq!(cache.get("a", 100), Some(1));
        assert_eq!(cache.get("a", 101), None, "run out");

        // Each way to forget: what was read before it is not kept after it.
        let forgets: [fn(&ReadThrough<u32>); 3] = [
            |cache| cache.forget("a"),
            |cache| cache.forget_keys(|key| key == "a"),
            ReadThrough::clear,
        ];
        for forget in forgets {
            cache.keep(cache.begin(), "a", 2, 100, 0);
            let begun = cache.begin();
            forget(&cache);
            assert_eq!(cache.get("a", 0), None, "forgotten");
            cache.keep(begun, "a", 2, 100, 0);
            assert_eq!(cache.get("a", 0), None, "read before it was forgotten");
            cache.keep(cache.begin(), "a", 3, 100, 0);
            assert_eq!(cache.get("a", 0), Some(3), "read after it");
        }
        // Only what is named goes.
        cache.keep(cache.begin(), "b", 4, 100, 0);
        cache.forget("a");
        cache.forget_keys(|key| key.starts_with('a'));
        assert_eq!(cache.get("b", 0), Some(4));
    }

    fn now() -> i64 {
        0
    }

    /// The answer a read gives: what is sent, or a failure once the sender is gone.
    async fn answer(sent: oneshot::Receiver<u32>) -> Result<u32, DbError> {
        sent.await
            .map_err(|dropped| DbError::Database(dropped.to_string()))
    }

    /// Every read below goes through here, so all of them are one `get_or_load`.
    async fn read(
        cache: Arc<LoadingCache<u32>>,
        key: &'static str,
        ttl_ms: Option<i64>,
        sent: oneshot::Receiver<u32>,
    ) -> Result<u32, DbError> {
        cache
            .get_or_load(key, "asker", now, move |_| ttl_ms, answer(sent))
            .await
    }

    /// A read of `key` under way, waiting for what is sent.
    async fn read_under_way(
        cache: &Arc<LoadingCache<u32>>,
        key: &'static str,
        ttl_ms: Option<i64>,
    ) -> Result<
        (
            oneshot::Sender<u32>,
            tokio::task::JoinHandle<Result<u32, DbError>>,
        ),
        Box<dyn std::error::Error>,
    > {
        let (send, sent) = oneshot::channel();
        let reading = tokio::spawn(read(cache.clone(), key, ttl_ms, sent));
        tokio::time::timeout(Duration::from_secs(10), async {
            while cache.known(key, 0).1.is_none() {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        Ok((send, reading))
    }

    async fn finished(
        reading: tokio::task::JoinHandle<Result<u32, DbError>>,
    ) -> Result<Result<u32, DbError>, Box<dyn std::error::Error>> {
        Ok(tokio::time::timeout(Duration::from_secs(10), reading).await??)
    }

    #[tokio::test]
    async fn reads_are_shared_kept_forgotten_and_failed_as_node_keeps_its_lookups() -> TestResult {
        let cache = Arc::new(LoadingCache::new(10));
        assert!(format!("{cache:?}").contains("LoadingCache"));

        // Two asking together share one read, and what it found is kept.
        let (send, first) = read_under_way(&cache, "shared", Some(1_000)).await?;
        assert_eq!(cache.known("shared", 0), (None, Some("asker".to_string())));
        let (_unused, unsent) = oneshot::channel();
        let second = tokio::spawn(read(cache.clone(), "shared", Some(1_000), unsent));
        tokio::task::yield_now().await;
        send.send(7).map_err(|_| "the read was dropped")?;
        assert_eq!(finished(first).await??, 7);
        assert_eq!(finished(second).await??, 7);
        assert_eq!(cache.known("shared", 0), (Some(7), None));
        // Kept, it is served without a read.
        let (_unused, unsent) = oneshot::channel();
        assert_eq!(read(cache.clone(), "shared", Some(1_000), unsent).await?, 7);

        // A read whose key was forgotten meanwhile answers, and is not kept.
        let (send, overtaken) = read_under_way(&cache, "overtaken", Some(1_000)).await?;
        cache.forget("overtaken");
        send.send(1).map_err(|_| "the read was dropped")?;
        assert_eq!(finished(overtaken).await??, 1);
        assert_eq!(cache.known("overtaken", 0), (None, None));

        // What its lifetime says not to keep is not kept; a failed read keeps nothing.
        let (send, unkept) = read_under_way(&cache, "unkept", None).await?;
        send.send(2).map_err(|_| "the read was dropped")?;
        assert_eq!(finished(unkept).await??, 2);
        let (send, failed) = read_under_way(&cache, "failed", Some(1_000)).await?;
        drop(send);
        assert!(finished(failed).await?.is_err());
        assert_eq!(cache.known("unkept", 0), (None, None));
        assert_eq!(cache.known("failed", 0), (None, None));
        Ok(())
    }

    /// Whoever asked may be gone before the answer: a client that hung up, a limit that ran out.
    #[tokio::test]
    async fn a_read_whose_asker_left_still_ends() -> TestResult {
        let cache = Arc::new(LoadingCache::new(10));
        let becomes = async |key: &'static str, known: (Option<u32>, Option<String>)| {
            tokio::time::timeout(Duration::from_secs(10), async {
                while cache.known(key, 0) != known {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .map_err(|_| format!("{key} is {:?}", cache.known(key, 0)))
        };
        let leaves = async |reading: tokio::task::JoinHandle<Result<u32, DbError>>| {
            reading.abort();
            reading.await.is_err_and(|left| left.is_cancelled())
        };

        // What it found is kept for the next to ask.
        let (send, kept) = read_under_way(&cache, "kept", Some(1_000)).await?;
        assert!(leaves(kept).await);
        send.send(7).map_err(|_| "the read was dropped")?;
        becomes("kept", (Some(7), None)).await?;

        // Nobody asks again: nothing of it stays, whatever became of it.
        let (send, unkept) = read_under_way(&cache, "unkept", None).await?;
        assert!(leaves(unkept).await);
        send.send(2).map_err(|_| "the read was dropped")?;
        becomes("unkept", (None, None)).await?;
        let (send, failed) = read_under_way(&cache, "failed", Some(1_000)).await?;
        assert!(leaves(failed).await);
        drop(send);
        becomes("failed", (None, None)).await?;

        // One that was forgotten meanwhile is not kept either.
        let (send, overtaken) = read_under_way(&cache, "overtaken", Some(1_000)).await?;
        assert!(leaves(overtaken).await);
        cache.put("overtaken", 9, 1_000, 0);
        send.send(1).map_err(|_| "the read was dropped")?;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(cache.known("overtaken", 0), (Some(9), None));
        Ok(())
    }

    #[tokio::test]
    async fn a_read_that_panics_fails_and_is_read_again() -> TestResult {
        let cache = LoadingCache::new(10);
        async fn bug() -> Result<u32, DbError> {
            std::panic::resume_unwind(Box::new("a bug"))
        }
        let failed = cache.get_or_load("key", "", now, |_| Some(1_000), bug());
        assert!(failed.await.is_err());
        let found = cache.get_or_load("key", "", now, |_| Some(1_000), async { Ok(4) });
        assert_eq!(found.await?, 4);
        Ok(())
    }

    #[tokio::test]
    async fn what_is_kept_or_being_read_is_forgotten_by_key_by_tag_and_all_at_once() -> TestResult {
        let cache = Arc::new(LoadingCache::new(10));
        cache.put("a:kept", 1, 1_000, 0);
        cache.put("b:kept", 2, 1_000, 0);
        let (send, reading) = read_under_way(&cache, "a:read", Some(1_000)).await?;
        cache.forget_keys(|key| key.starts_with("a:"));
        assert_eq!(cache.known("a:kept", 0), (None, None));
        assert_eq!(cache.known("a:read", 0), (None, None));
        assert_eq!(cache.known("b:kept", 0).0, Some(2));
        send.send(3).map_err(|_| "the read was dropped")?;
        assert_eq!(finished(reading).await??, 3);
        assert_eq!(
            cache.known("a:read", 0),
            (None, None),
            "its read was forgotten"
        );

        let (send, reading) = read_under_way(&cache, "c:read", Some(1_000)).await?;
        cache.forget_tagged("asker", |value| *value == 2);
        assert_eq!(cache.known("b:kept", 0), (None, None));
        assert_eq!(cache.known("c:read", 0), (None, None));
        send.send(4).map_err(|_| "the read was dropped")?;
        assert_eq!(finished(reading).await??, 4);

        cache.put("d", 5, 1_000, 0);
        cache.clear();
        assert_eq!(cache.known("d", 0), (None, None));
        Ok(())
    }
}
