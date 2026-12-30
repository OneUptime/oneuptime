//! The doctor's latest answer, kept (#12786; Node's
//! `StoredInstallationHealthAnswer`).
//!
//! Every answer of the doctor asks every datastore: ClickHouse's parts and
//! disks, PostgreSQL's connections, every queue. Fine for one admin; not for
//! a page left open on a wall screen, many tabs, or a script polling it. So
//! the Workers' check (`InstanceHealth:RecordFindings`) keeps its answer in
//! Valkey, and the Admin Dashboard's `GET /api/admin/health/doctor` serves it
//! while it is younger than 5 minutes. Its `checkedAt` is when it was
//! checked, so the card says how old it is.
//!
//! "Re-check" asks for a live answer (`?live=true`): it runs every check
//! again, unless an answer younger than 15 seconds is there, and concurrent
//! asks of one server share one run. Either way the new answer is kept for
//! the next reader.
//!
//! A kept answer older than 5 minutes - the Workers stopped, or Valkey lost
//! it - is never served: the doctor checks live, so an old all-clear is never
//! shown as today's. `npm run doctor` and `diagnose.sh` ask with a POST,
//! which always checks live. A kept answer carries no address proof: only
//! the POST's does.
//!
//! The banner on a master admin's pages counts what it found
//! ([`read_health_finding_counts`], Node's `InstallationHealthCounts`), from
//! the kept answer alone, while it is younger than 15 minutes.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures::future::{BoxFuture, FutureExt, Shared};
use ou_cache::CacheBackend;
use parking_lot::Mutex;
use serde_json::{json, Value};

/// Where the answer is kept (`instance-health` / `latest-doctor-answer`).
pub const STORED_ANSWER_KEY: &str = "instance-health-latest-doctor-answer";

/// Kept an hour: older than 5 minutes it is not served, and nothing reads it
/// after that but the next answer, which replaces it.
pub const STORED_ANSWER_KEPT_FOR: Duration = Duration::from_secs(60 * 60);

/// How long a read or a write of the kept answer is waited for (#13111):
/// inside the live check's 3-second ping deadline. Past it, a read is none
/// and a write is no longer waited for
/// (`INSTALLATION_HEALTH_STORED_ANSWER_DEADLINE_IN_MS`).
pub const STORED_ANSWER_DEADLINE: Duration = Duration::from_millis(2_000);

/// The kept answer is served while it is younger than this
/// (`INSTALLATION_HEALTH_STORED_ANSWER_MAX_AGE_IN_SECONDS`: one check's interval).
pub const STORED_ANSWER_MAX_AGE_SECONDS: f64 = 5.0 * 60.0;

/// "Re-check" runs every check again, unless an answer this young is there
/// (`INSTALLATION_HEALTH_LIVE_CHECK_MIN_INTERVAL_IN_SECONDS`).
pub const LIVE_CHECK_MIN_INTERVAL_SECONDS: f64 = 15.0;

/// The banner counts an answer no older than this: three checks missed say
/// nothing (`INSTALLATION_HEALTH_COUNTS_MAX_AGE_IN_SECONDS`).
pub const COUNTS_MAX_AGE_SECONDS: f64 = 15.0 * 60.0;

/// Servers' clocks differ by a little: an answer checked up to this far in
/// the future is fresh (`CLOCK_SKEW_ALLOWED_IN_SECONDS`).
const CLOCK_SKEW_ALLOWED_SECONDS: f64 = 60.0;

/// Whether `value` is an answer of OneUptime Health as far as the readers
/// read it: when it was checked, and its findings and checks.
fn is_answer(value: &Value) -> bool {
    value.get("checkedAt").is_some_and(Value::is_string)
        && value.get("findings").is_some_and(Value::is_array)
        && value.get("checked").is_some_and(Value::is_array)
}

/// Keeps `answer` for the next reader, without its address proof, within
/// [`STORED_ANSWER_DEADLINE`]. Never fails: keeping is best effort
/// (`storeInstallationHealthAnswer`).
pub async fn store_answer(cache: &dyn CacheBackend, answer: &Value) {
    let mut kept = answer.clone();
    if let Some(kept) = kept.as_object_mut() {
        kept.insert("addressProof".to_string(), Value::Null);
    }
    let write = cache.set(STORED_ANSWER_KEY, kept.to_string(), STORED_ANSWER_KEPT_FOR);
    match tokio::time::timeout(STORED_ANSWER_DEADLINE, write).await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            tracing::debug!(error = %err, "OneUptime Health: could not keep the doctor's answer.");
        }
        Err(_) => {
            tracing::debug!("OneUptime Health: could not keep the doctor's answer in time.");
        }
    }
}

/// The answer kept last, or none: none kept, not an answer, or Valkey not
/// answering within [`STORED_ANSWER_DEADLINE`]
/// (`readStoredInstallationHealthAnswer`).
pub async fn read_stored_answer(cache: &dyn CacheBackend) -> Option<Value> {
    let raw = match tokio::time::timeout(STORED_ANSWER_DEADLINE, cache.get(STORED_ANSWER_KEY)).await
    {
        Ok(Ok(raw)) => raw?,
        Ok(Err(err)) => {
            tracing::debug!(error = %err, "OneUptime Health: could not read the kept doctor's answer.");
            return None;
        }
        Err(_) => {
            tracing::debug!("OneUptime Health: could not read the kept doctor's answer in time.");
            return None;
        }
    };
    serde_json::from_str::<Value>(&raw).ok().filter(is_answer)
}

/// How old `answer` is at `now`, in seconds; none when its `checkedAt` is no
/// time. Below zero when a server whose clock is ahead checked it
/// (`getInstallationHealthAnswerAgeInSeconds`).
pub fn answer_age_seconds(answer: &Value, now: DateTime<Utc>) -> Option<f64> {
    let checked_at = DateTime::parse_from_rfc3339(answer.get("checkedAt")?.as_str()?)
        .ok()?
        .with_timezone(&Utc);
    // Milliseconds, as Node counts them.
    Some((now - checked_at).num_milliseconds() as f64 / 1000.0)
}

/// Whether `answer` is younger than `max_age` seconds at `now`, or checked a
/// little ahead of this server's clock.
fn is_fresh(answer: &Value, now: DateTime<Utc>, max_age: f64) -> bool {
    answer_age_seconds(answer, now)
        .is_some_and(|age| age > -CLOCK_SKEW_ALLOWED_SECONDS && age < max_age)
}

/// The live check running now in this process, which concurrent asks share.
type LiveRun = Shared<BoxFuture<'static, Value>>;

/// One live check at a time in this process: concurrent asks share it, and
/// once it is over the next ask runs its own (`runLive`).
#[derive(Clone, Default)]
pub struct LiveAnswers {
    running: Arc<Mutex<Option<LiveRun>>>,
}

impl std::fmt::Debug for LiveAnswers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveAnswers")
            .field("is_running", &self.running.lock().is_some())
            .finish()
    }
}

impl LiveAnswers {
    /// The answer of the live check running now, or of `check_live`, run
    /// now and kept in `cache` for the next reader, which this one does not
    /// wait for (#13111).
    async fn run<F, Fut>(&self, cache: Option<Arc<dyn CacheBackend>>, check_live: F) -> Value
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Value> + Send + 'static,
    {
        let run = {
            let mut running = self.running.lock();
            match running.as_ref() {
                Some(run) => run.clone(),
                None => {
                    let live = check_live();
                    let slot = Arc::clone(&self.running);
                    let run = async move {
                        let answer = live.await;
                        if let Some(cache) = cache {
                            let kept = answer.clone();
                            ou_runtime::requests::spawn(async move {
                                store_answer(cache.as_ref(), &kept).await
                            });
                        }
                        // Over: the next ask runs its own.
                        *slot.lock() = None;
                        answer
                    }
                    .boxed()
                    .shared();
                    *running = Some(run.clone());
                    run
                }
            }
        };
        run.await
    }
}

/// The answer for the Admin Dashboard's GET (`getInstallationHealthAnswerForReader`):
/// the kept one while it is younger than 5 minutes - 15 seconds when a live
/// one is asked for - else a live one, which is kept.
pub async fn answer_for_reader<F, Fut>(
    cache: Option<Arc<dyn CacheBackend>>,
    live: &LiveAnswers,
    is_live_asked: bool,
    now: DateTime<Utc>,
    check_live: F,
) -> Value
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Value> + Send + 'static,
{
    let max_age = if is_live_asked {
        LIVE_CHECK_MIN_INTERVAL_SECONDS
    } else {
        STORED_ANSWER_MAX_AGE_SECONDS
    };
    if let Some(cache) = cache.as_deref() {
        if let Some(kept) = read_stored_answer(cache)
            .await
            .filter(|kept| is_fresh(kept, now, max_age))
        {
            return kept;
        }
    }
    live.run(cache, check_live).await
}

/// What `answer` found, counted for the banner (`countInstallationHealthFindings`):
/// how many to fix and to watch, the first to fix, and when it was checked.
pub fn health_finding_counts(answer: &Value) -> Value {
    let mut fix_count = 0_usize;
    let mut warn_count = 0_usize;
    let mut worst_title: Option<&str> = None;
    for finding in answer
        .get("findings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match finding.get("level").and_then(Value::as_str) {
            Some("fix") => {
                // The first to fix, as listed (`toFix[0]?.title || null`).
                if fix_count == 0 {
                    worst_title = finding
                        .get("title")
                        .and_then(Value::as_str)
                        .filter(|title| !title.is_empty());
                }
                fix_count += 1;
            }
            Some("warn") => warn_count += 1,
            _ => {}
        }
    }
    json!({
        "fixCount": fix_count,
        "warnCount": warn_count,
        "worstTitle": worst_title,
        "checkedAt": answer.get("checkedAt"),
    })
}

/// The counts of the kept answer, or none: none kept, older than 15
/// minutes, from a clock far ahead, or Valkey away (`readInstallationHealthCounts`).
pub async fn read_health_finding_counts(
    cache: &dyn CacheBackend,
    now: DateTime<Utc>,
) -> Option<Value> {
    let answer = read_stored_answer(cache).await?;
    let age = answer_age_seconds(&answer, now)?;
    (-CLOCK_SKEW_ALLOWED_SECONDS..=COUNTS_MAX_AGE_SECONDS)
        .contains(&age)
        .then(|| health_finding_counts(&answer))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::{CacheError, LocalCacheBackend};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-16T12:00:00.000Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or(DateTime::UNIX_EPOCH)
    }

    fn seconds_before(seconds: i64) -> String {
        (now() - chrono::Duration::seconds(seconds))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    }

    fn answer_checked_at(checked_at: &str) -> Value {
        json!({
            "checkedAt": checked_at,
            "checked": ["postgres"],
            "unchecked": [],
            "findings": [],
            "addressProof": null,
        })
    }

    fn cache() -> Arc<dyn CacheBackend> {
        Arc::new(LocalCacheBackend::new(100))
    }

    async fn keep_raw(cache: &Arc<dyn CacheBackend>, raw: &str) {
        let _ = cache
            .set(STORED_ANSWER_KEY, raw.to_string(), STORED_ANSWER_KEPT_FOR)
            .await;
    }

    /// Waits for the answer a live check kept, which its ask does not wait for.
    async fn wait_kept(cache: &Arc<dyn CacheBackend>) {
        for _ in 0..100 {
            let kept = read_stored_answer(cache.as_ref()).await;
            if kept.map(|kept| kept["checkedAt"].clone()) == Some(json!(seconds_before(0))) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// A live check that counts how often it ran.
    fn counted(runs: &Arc<AtomicUsize>) -> impl FnOnce() -> BoxFuture<'static, Value> {
        let runs = Arc::clone(runs);
        move || {
            async move {
                runs.fetch_add(1, Ordering::SeqCst);
                answer_checked_at(&now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
            }
            .boxed()
        }
    }

    #[tokio::test]
    async fn it_is_kept_without_its_address_proof_and_a_value_that_is_no_answer_is_none() {
        let cache = cache();
        let mut answer = answer_checked_at(&seconds_before(10));
        answer["addressProof"] = json!("proof");
        store_answer(cache.as_ref(), &answer).await;
        assert_eq!(
            read_stored_answer(cache.as_ref()).await,
            Some(answer_checked_at(&seconds_before(10)))
        );
        keep_raw(&cache, "{not json").await;
        assert_eq!(read_stored_answer(cache.as_ref()).await, None);
        keep_raw(&cache, r#"{"findings": "none"}"#).await;
        assert_eq!(read_stored_answer(cache.as_ref()).await, None);
    }

    #[test]
    fn its_age_is_from_when_it_was_checked() {
        assert_eq!(
            answer_age_seconds(&answer_checked_at(&seconds_before(90)), now()),
            Some(90.0)
        );
        assert_eq!(
            answer_age_seconds(&answer_checked_at("not a time"), now()),
            None
        );
    }

    #[tokio::test]
    async fn the_kept_one_is_served_while_young_and_else_a_live_one_which_is_kept() {
        let cache = cache();
        let live = LiveAnswers::default();
        let runs = Arc::new(AtomicUsize::new(0));
        let ask = |is_live: bool| {
            answer_for_reader(
                Some(Arc::clone(&cache)),
                &live,
                is_live,
                now(),
                counted(&runs),
            )
        };

        // Younger than 5 minutes: no datastore is asked.
        store_answer(cache.as_ref(), &answer_checked_at(&seconds_before(4 * 60))).await;
        assert_eq!(ask(false).await["checkedAt"], json!(seconds_before(4 * 60)));
        assert_eq!(runs.load(Ordering::SeqCst), 0);

        // Older: checked live, and kept for the next reader.
        store_answer(
            cache.as_ref(),
            &answer_checked_at(&seconds_before(5 * 60 + 1)),
        )
        .await;
        assert_eq!(ask(false).await["checkedAt"], json!(seconds_before(0)));
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        wait_kept(&cache).await;
        assert_eq!(
            read_stored_answer(cache.as_ref())
                .await
                .map(|kept| kept["checkedAt"].clone()),
            Some(json!(seconds_before(0)))
        );

        // Re-check: live, unless an answer is only seconds old.
        store_answer(cache.as_ref(), &answer_checked_at(&seconds_before(10))).await;
        assert_eq!(ask(true).await["checkedAt"], json!(seconds_before(10)));
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        store_answer(cache.as_ref(), &answer_checked_at(&seconds_before(20))).await;
        assert_eq!(ask(true).await["checkedAt"], json!(seconds_before(0)));
        assert_eq!(runs.load(Ordering::SeqCst), 2);
        wait_kept(&cache).await;

        // A clock a little ahead is fresh; far ahead, it is checked again.
        store_answer(cache.as_ref(), &answer_checked_at(&seconds_before(-30))).await;
        assert_eq!(ask(false).await["checkedAt"], json!(seconds_before(-30)));
        store_answer(
            cache.as_ref(),
            &answer_checked_at(&seconds_before(-10 * 60)),
        )
        .await;
        assert_eq!(ask(false).await["checkedAt"], json!(seconds_before(0)));
        assert_eq!(runs.load(Ordering::SeqCst), 3);
        wait_kept(&cache).await;

        // None kept, or no cache at all: live.
        let _ = cache.delete(STORED_ANSWER_KEY).await;
        assert_eq!(ask(false).await["checkedAt"], json!(seconds_before(0)));
        assert_eq!(
            answer_for_reader(None, &live, false, now(), counted(&runs)).await["checkedAt"],
            json!(seconds_before(0))
        );
        assert_eq!(runs.load(Ordering::SeqCst), 5);
    }

    #[tokio::test]
    async fn asks_at_the_same_time_share_one_live_check() {
        let live = LiveAnswers::default();
        let runs = Arc::new(AtomicUsize::new(0));
        let (finish, finished) = tokio::sync::oneshot::channel::<()>();
        let slow = {
            let runs = Arc::clone(&runs);
            move || {
                async move {
                    runs.fetch_add(1, Ordering::SeqCst);
                    let _ = finished.await;
                    answer_checked_at(&seconds_before(0))
                }
                .boxed()
            }
        };
        let first = answer_for_reader(None, &live, true, now(), slow);
        let second = answer_for_reader(None, &live, true, now(), counted(&runs));
        let both = async { tokio::join!(first, second) };
        let release = async {
            tokio::task::yield_now().await;
            let _ = finish.send(());
        };
        let ((first, second), ()) = tokio::join!(both, release);
        assert_eq!(first, second);
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        // Once it is over, the next ask runs its own.
        answer_for_reader(None, &live, true, now(), counted(&runs)).await;
        assert_eq!(runs.load(Ordering::SeqCst), 2);
    }

    /// A Valkey that keeps its connection but does not answer (#13111).
    struct Stalled;

    #[async_trait::async_trait]
    impl CacheBackend for Stalled {
        async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
            std::future::pending().await
        }

        async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), CacheError> {
            std::future::pending().await
        }

        async fn delete(&self, _key: &str) -> Result<(), CacheError> {
            std::future::pending().await
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_valkey_that_does_not_answer_is_given_up_after_two_seconds() {
        let stalled: Arc<dyn CacheBackend> = Arc::new(Stalled);
        let started = tokio::time::Instant::now();
        assert_eq!(read_stored_answer(stalled.as_ref()).await, None);
        assert_eq!(started.elapsed(), STORED_ANSWER_DEADLINE);
        // Never fails the Workers' check.
        store_answer(stalled.as_ref(), &answer_checked_at(&seconds_before(10))).await;
        assert_eq!(started.elapsed(), STORED_ANSWER_DEADLINE * 2);
        assert_eq!(
            read_health_finding_counts(stalled.as_ref(), now()).await,
            None
        );
        // The GET checks live, and does not wait for the answer to be kept.
        let runs = Arc::new(AtomicUsize::new(0));
        let answer = answer_for_reader(
            Some(stalled),
            &LiveAnswers::default(),
            false,
            now(),
            counted(&runs),
        )
        .await;
        assert_eq!(answer["checkedAt"], json!(seconds_before(0)));
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert_eq!(started.elapsed(), STORED_ANSWER_DEADLINE * 4);
    }

    #[tokio::test]
    async fn the_banner_counts_what_a_young_answer_found() {
        let cache = cache();
        let mut answer = answer_checked_at(&seconds_before(10 * 60));
        answer["findings"] = json!([
            { "level": "warn", "title": "PostgreSQL is near its connection limit" },
            { "level": "fix", "title": "Background jobs are stuck" },
            { "level": "info", "title": "A newer release is out" },
            { "level": "fix", "title": "The disk is almost full" },
        ]);
        store_answer(cache.as_ref(), &answer).await;
        assert_eq!(
            read_health_finding_counts(cache.as_ref(), now()).await,
            Some(json!({
                "fixCount": 2,
                "warnCount": 1,
                "worstTitle": "Background jobs are stuck",
                "checkedAt": seconds_before(10 * 60),
            }))
        );
        // Nothing to fix: no title.
        assert_eq!(
            health_finding_counts(&answer_checked_at(&seconds_before(0)))["worstTitle"],
            Value::Null
        );
        // Three checks missed, or a clock far ahead: nothing.
        store_answer(cache.as_ref(), &answer_checked_at(&seconds_before(16 * 60))).await;
        assert_eq!(
            read_health_finding_counts(cache.as_ref(), now()).await,
            None
        );
        store_answer(cache.as_ref(), &answer_checked_at(&seconds_before(-2 * 60))).await;
        assert_eq!(
            read_health_finding_counts(cache.as_ref(), now()).await,
            None
        );
    }
}
