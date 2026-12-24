//! What the probe keeps of certificate revocation between checks, as the TS probe's
//! `CertificateRevocationChecker` did (#12306).
//!
//! - An OCSP responder's answer for a certificate is kept until the issuer's next update, an
//!   hour at most and a minute at least. At most 10,000 are kept.
//! - A CRL is kept as long. After that it is asked for again by what its server named the
//!   copy it sent (`ETag`, `Last-Modified`): unchanged, it is kept for another while, neither
//!   downloaded nor read again. At most 2,000 are kept, within `PROBE_CRL_CACHE_MAX_MB`. When
//!   they do not fit, the one used longest ago goes first, and the probe says so at most once
//!   an hour.
//! - A lookup that got no answer is remembered for 5 minutes before it is tried again.
//! - A check that needs a lookup already under way waits for it. A lookup the check stops
//!   waiting for runs on, and fills the cache for the next check.
//!
//! `probe.certificate_revocation.cache.lookup.count` counts each lookup, by cache (`ocsp`,
//! `crl`) and result (`hit`, `miss`, `not_modified`, `joined`).
//! `probe.certificate_revocation.crl_cache.size` and `.bytes` read the CRLs kept.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use ou_runtime::app_metrics::probe;
use ou_runtime::faults::{self, Panicked};
use parking_lot::Mutex;
use tokio::sync::watch;

use super::answer::RevocationAnswer;
use super::crl::VerifiedCrl;

/// The most an answer is reused: a certificate revoked while it is in service is caught
/// within an hour.
pub(crate) const MAX_ANSWER_CACHE_TIME: Duration = Duration::from_secs(60 * 60);
/// The least an answer is reused.
pub(crate) const MIN_ANSWER_CACHE_TIME: Duration = Duration::from_secs(60);
/// How long a lookup that got no answer is remembered before it is tried again.
pub(crate) const FAILED_LOOKUP_RETRY_AFTER: Duration = Duration::from_secs(5 * 60);
/// How often, at most, the probe says that the CRLs do not fit.
pub(crate) const CRL_CACHE_FULL_WARNING_INTERVAL: Duration = Duration::from_secs(60 * 60);
/// `PROBE_CRL_CACHE_MAX_MB` when it is not set.
pub(crate) const DEFAULT_CRL_CACHE_MAX_MB: u64 = 64;

const MAX_CACHED_OCSP_ANSWERS: usize = 10_000;
const MAX_CACHED_CRLS: usize = 2_000;
/// What a CRL that could not be used is counted at: its problem, and the entry.
const UNUSABLE_CRL_BYTES: usize = 1024;

/// A map whose entries expire, holding at most `max_entries` and, by the size each is
/// given, at most `max_total_size` in all. Reading a current entry makes it the most
/// recently used, and when a new entry would not fit, the entry used longest ago goes first:
/// a probe whose CRLs do not all fit keeps those it uses most.
#[derive(Debug)]
pub(crate) struct ExpiringCache<T> {
    entries: HashMap<String, Kept<T>>,
    by_use: BTreeMap<u64, String>,
    uses: u64,
    total_size: usize,
    max_entries: usize,
    max_total_size: usize,
}

#[derive(Debug)]
struct Kept<T> {
    value: T,
    expires_at: Instant,
    size: usize,
    used: u64,
}

impl<T: Clone> ExpiringCache<T> {
    pub(crate) fn new(max_entries: usize, max_total_size: usize) -> Self {
        Self {
            entries: HashMap::new(),
            by_use: BTreeMap::new(),
            uses: 0,
            total_size: 0,
            max_entries: max_entries.max(1),
            max_total_size,
        }
    }

    /// A current entry's value, now the most recently used. An entry past its time is let
    /// go of.
    pub(crate) fn get(&mut self, key: &str, now: Instant) -> Option<T> {
        if self.entries.get(key)?.expires_at <= now {
            self.remove(key);
            return None;
        }
        self.touch(key);
        self.entries.get(key).map(|kept| kept.value.clone())
    }

    /// An entry, current or past its time (`true`), which is kept: a CRL past its time is
    /// asked for again by what its server named it. Only a current entry is made the most
    /// recently used.
    pub(crate) fn lookup(&mut self, key: &str, now: Instant) -> Option<(T, bool)> {
        let kept = self.entries.get(key)?;
        let is_expired = kept.expires_at <= now;
        let value = kept.value.clone();
        if !is_expired {
            self.touch(key);
        }
        Some((value, is_expired))
    }

    /// Keeps `value`, counted at `size`, until `expires_at`. Answers the values still current
    /// that were let go of to make room, and `value` itself when it alone is over the budget
    /// and is not kept: what the next lookup of each will have to fetch again.
    pub(crate) fn set(
        &mut self,
        key: &str,
        value: T,
        size: usize,
        expires_at: Instant,
        now: Instant,
    ) -> Vec<T> {
        self.remove(key);
        if size > self.max_total_size {
            return vec![value];
        }
        let mut let_go_early = Vec::new();
        while !self.entries.is_empty()
            && (self.entries.len() >= self.max_entries
                || self.total_size.saturating_add(size) > self.max_total_size)
        {
            let Some(oldest) = self.by_use.first_key_value().map(|(_, key)| key.clone()) else {
                break;
            };
            let removed = self.remove(&oldest);
            if let Some(kept) = removed.filter(|kept| kept.expires_at > now) {
                let_go_early.push(kept.value);
            }
        }
        self.uses += 1;
        self.by_use.insert(self.uses, key.to_string());
        self.entries.insert(
            key.to_string(),
            Kept {
                value,
                expires_at,
                size,
                used: self.uses,
            },
        );
        self.total_size = self.total_size.saturating_add(size);
        let_go_early
    }

    /// How many entries are kept, current or past their time.
    pub(crate) fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// What the entries kept hold in all, by the size each was given.
    pub(crate) fn total_size(&self) -> usize {
        self.total_size
    }

    /// Holds the entries to `max_total_size` from the next one kept.
    fn set_max_total_size(&mut self, max_total_size: usize) {
        self.max_total_size = max_total_size;
    }

    /// Moves an entry to the newest end, where it is let go of last.
    fn touch(&mut self, key: &str) {
        self.uses += 1;
        let uses = self.uses;
        if let Some(kept) = self.entries.get_mut(key) {
            self.by_use.remove(&kept.used);
            kept.used = uses;
            self.by_use.insert(uses, key.to_string());
        }
    }

    fn remove(&mut self, key: &str) -> Option<Kept<T>> {
        let kept = self.entries.remove(key)?;
        self.by_use.remove(&kept.used);
        self.total_size = self.total_size.saturating_sub(kept.size);
        Some(kept)
    }
}

/// How long an answer is kept: until the issuer's next update, an hour at most and a minute
/// at least. A lookup that got no answer is kept 5 minutes.
pub(crate) fn cache_time(
    next_update: Option<DateTime<Utc>>,
    is_answer: bool,
    now: DateTime<Utc>,
) -> Duration {
    if !is_answer {
        return FAILED_LOOKUP_RETRY_AFTER;
    }
    next_update
        .map_or(MAX_ANSWER_CACHE_TIME, |next| {
            (next - now).to_std().unwrap_or(Duration::ZERO)
        })
        .clamp(MIN_ANSWER_CACHE_TIME, MAX_ANSWER_CACHE_TIME)
}

/// What a CRL's server named the copy it sent, to ask whether it has changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Validators {
    /// Its `ETag`.
    pub(crate) etag: Option<String>,
    /// Its `Last-Modified`.
    pub(crate) last_modified: Option<String>,
}

impl Validators {
    pub(crate) fn is_empty(&self) -> bool {
        self.etag.is_none() && self.last_modified.is_none()
    }
}

/// A CRL kept: its issuer's, or what kept it from being used.
#[derive(Debug, Clone)]
pub(super) enum KeptCrl {
    /// Published and signed by its certificates' issuer, with what its server named it.
    Verified {
        crl: Arc<VerifiedCrl>,
        validators: Validators,
    },
    /// Not downloaded, not readable or not the issuer's, and why.
    Unusable(String),
}

impl KeptCrl {
    fn retained_bytes(&self) -> usize {
        match self {
            Self::Verified { crl, .. } => crl.retained_bytes(),
            Self::Unusable(_) => UNUSABLE_CRL_BYTES,
        }
    }
}

/// What asking a CRL's server came to.
#[derive(Debug)]
pub(super) enum CrlDownload {
    /// The CRL, the issuer's own, with what its server named it.
    Verified(VerifiedCrl, Validators),
    /// Unchanged since the copy it was asked about (`304 Not Modified`).
    NotModified,
    /// No CRL that can be used, and why.
    Failed(String),
}

/// Lookups under way, by key: what each will answer.
type UnderWay<T> = HashMap<String, watch::Receiver<Option<T>>>;

/// The probe's revocation caches, and the lookups under way.
#[derive(Debug)]
pub(crate) struct RevocationCaches {
    ocsp: Mutex<ExpiringCache<RevocationAnswer>>,
    crls: Mutex<ExpiringCache<KeptCrl>>,
    ocsp_lookups: Mutex<UnderWay<RevocationAnswer>>,
    crl_downloads: Mutex<UnderWay<KeptCrl>>,
    max_mb: AtomicU64,
    last_full_warning: Mutex<Option<Instant>>,
    gauges_observed: AtomicBool,
    /// How far tests have moved this cache's clock on.
    #[cfg(test)]
    skipped: Mutex<Duration>,
}

fn megabytes(mb: u64) -> usize {
    usize::try_from(mb.max(1).saturating_mul(1024 * 1024)).unwrap_or(usize::MAX)
}

impl RevocationCaches {
    /// Caches whose CRLs take at most `max_mb` megabytes.
    pub(crate) fn new(max_mb: u64) -> Arc<Self> {
        Arc::new(Self {
            ocsp: Mutex::new(ExpiringCache::new(MAX_CACHED_OCSP_ANSWERS, usize::MAX)),
            crls: Mutex::new(ExpiringCache::new(MAX_CACHED_CRLS, megabytes(max_mb))),
            ocsp_lookups: Mutex::new(HashMap::new()),
            crl_downloads: Mutex::new(HashMap::new()),
            max_mb: AtomicU64::new(max_mb.max(1)),
            last_full_warning: Mutex::new(None),
            gauges_observed: AtomicBool::new(false),
            #[cfg(test)]
            skipped: Mutex::new(Duration::ZERO),
        })
    }

    /// Holds the CRLs to `max_mb` megabytes (`PROBE_CRL_CACHE_MAX_MB`, at least 1).
    pub(crate) fn set_max_mb(&self, max_mb: u64) {
        self.max_mb.store(max_mb.max(1), Ordering::Relaxed);
        self.crls.lock().set_max_total_size(megabytes(max_mb));
    }

    /// The megabytes the CRLs are held to.
    pub(crate) fn max_mb(&self) -> u64 {
        self.max_mb.load(Ordering::Relaxed)
    }

    /// Reads the CRLs kept as `probe.certificate_revocation.crl_cache.size` and `.bytes`,
    /// from the first check on, as the TS probe did.
    pub(crate) fn observe_gauges(self: &Arc<Self>) {
        if self.gauges_observed.swap(true, Ordering::Relaxed) {
            return;
        }
        let size = Arc::downgrade(self);
        probe::CERTIFICATE_REVOCATION_CRL_CACHE_SIZE.observe(move || {
            size.upgrade()
                .map(|caches| vec![(caches.crls.lock().entry_count() as f64, Vec::new())])
                .unwrap_or_default()
        });
        let bytes = Arc::downgrade(self);
        probe::CERTIFICATE_REVOCATION_CRL_CACHE_BYTES.observe(move || {
            bytes
                .upgrade()
                .map(|caches| vec![(caches.crls.lock().total_size() as f64, Vec::new())])
                .unwrap_or_default()
        });
    }

    fn now(&self) -> Instant {
        Instant::now() + self.skipped()
    }

    /// The time answers are judged at.
    pub(super) fn now_utc(&self) -> DateTime<Utc> {
        let now = Utc::now();
        chrono::Duration::from_std(self.skipped()).map_or(now, |skipped| now + skipped)
    }

    /// How far tests have moved this cache's clock on.
    #[cfg(test)]
    fn skipped(&self) -> Duration {
        *self.skipped.lock()
    }

    #[cfg(not(test))]
    fn skipped(&self) -> Duration {
        Duration::ZERO
    }

    /// Moves this cache's clock on by `by`.
    #[cfg(test)]
    pub(crate) fn skip(&self, by: Duration) {
        *self.skipped.lock() += by;
    }

    /// The answer of OCSP lookup `key`: kept, the one of a lookup under way, or `ask`ed in a
    /// task of its own. A lookup not done within `wait` is left to finish and fill the cache,
    /// and is `None` here.
    pub(super) async fn ocsp_answer<F, Fut>(
        self: &Arc<Self>,
        key: String,
        ask: F,
        wait: Duration,
    ) -> Option<RevocationAnswer>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = RevocationAnswer> + Send + 'static,
    {
        let answer = {
            let mut lookups = self.ocsp_lookups.lock();
            let kept = self.ocsp.lock().get(&key, self.now());
            if let Some(answer) = kept {
                count("ocsp", "hit");
                return Some(answer);
            }
            if let Some(answer) = lookups.get(&key) {
                count("ocsp", "joined");
                answer.clone()
            } else {
                count("ocsp", "miss");
                let (tell, answer) = watch::channel(None);
                lookups.insert(key.clone(), answer.clone());
                let caches = Arc::clone(self);
                let asked = ask();
                tokio::spawn(async move {
                    let answer = faults::caught(asked)
                        .await
                        .unwrap_or_else(|panicked| RevocationAnswer::NoAnswer(not_read(&panicked)));
                    let keep_for =
                        cache_time(answer.next_update(), answer.is_answer(), caches.now_utc());
                    {
                        let mut lookups = caches.ocsp_lookups.lock();
                        let now = caches.now();
                        caches
                            .ocsp
                            .lock()
                            .set(&key, answer.clone(), 0, now + keep_for, now);
                        lookups.remove(&key);
                    }
                    let _ = tell.send(Some(answer));
                });
                answer
            }
        };
        waited_for(answer, wait).await
    }

    /// The CRL of `key`: kept and current, the one of a download under way, or downloaded by
    /// `download` in a task of its own. A CRL read before and past its time is asked for
    /// again by what its server named it (`download` is given that): unchanged, it is kept for
    /// another while. A download not done within `wait` is left to finish and fill the cache,
    /// and is `None` here.
    pub(super) async fn crl<F, Fut>(
        self: &Arc<Self>,
        key: String,
        download: F,
        wait: Duration,
    ) -> Option<KeptCrl>
    where
        F: FnOnce(Option<Validators>) -> Fut,
        Fut: Future<Output = CrlDownload> + Send + 'static,
    {
        let crl = {
            let mut downloads = self.crl_downloads.lock();
            let kept = self.crls.lock().lookup(&key, self.now());
            if let Some((crl, false)) = &kept {
                count("crl", "hit");
                return Some(crl.clone());
            }
            match downloads.get(&key) {
                Some(pending) => {
                    count("crl", "joined");
                    pending.clone()
                }
                None => {
                    // A CRL read before, past its time, that its server named.
                    let to_revalidate = kept.and_then(|(crl, _)| match &crl {
                        KeptCrl::Verified { validators, .. } if !validators.is_empty() => {
                            Some((crl.clone(), validators.clone()))
                        }
                        _ => None,
                    });
                    let (tell, crl) = watch::channel(None);
                    downloads.insert(key.clone(), crl.clone());
                    let caches = Arc::clone(self);
                    let answer = download(to_revalidate.as_ref().map(|(_, named)| named.clone()));
                    tokio::spawn(async move {
                        let answer = faults::caught(answer)
                            .await
                            .unwrap_or_else(|panicked| CrlDownload::Failed(not_read(&panicked)));
                        let (next, result) = match (answer, to_revalidate) {
                            (CrlDownload::Verified(crl, validators), _) => {
                                let crl = Arc::new(crl);
                                (KeptCrl::Verified { crl, validators }, "miss")
                            }
                            (CrlDownload::NotModified, Some((kept, _))) => (kept, "not_modified"),
                            // Unchanged is only an answer to asking whether it changed.
                            (CrlDownload::NotModified, None) => {
                                (KeptCrl::Unusable("answered HTTP 304".to_string()), "miss")
                            }
                            (CrlDownload::Failed(problem), _) => {
                                (KeptCrl::Unusable(problem), "miss")
                            }
                        };
                        count("crl", result);
                        caches.keep_crl(&key, next.clone());
                        let _ = tell.send(Some(next));
                    });
                    crl
                }
            }
        };
        waited_for(crl, wait).await
    }

    /// Keeps a CRL until its issuer's next update, an hour at most, or one that could not be
    /// used for 5 minutes, and ends its download.
    fn keep_crl(&self, key: &str, crl: KeptCrl) {
        let keep_for = match &crl {
            KeptCrl::Verified { crl, .. } => cache_time(crl.next_update, true, self.now_utc()),
            KeptCrl::Unusable(_) => cache_time(None, false, self.now_utc()),
        };
        let size = crl.retained_bytes();
        let let_go_early = {
            let mut downloads = self.crl_downloads.lock();
            let now = self.now();
            let let_go_early = self.crls.lock().set(key, crl, size, now + keep_for, now);
            downloads.remove(key);
            let_go_early
        };
        if let_go_early
            .iter()
            .any(|crl| matches!(crl, KeptCrl::Verified { .. }))
        {
            self.warn_crls_do_not_fit();
        }
    }

    /// Says, at most once an hour, that the CRLs the monitors use do not fit in
    /// `PROBE_CRL_CACHE_MAX_MB`: one still current was let go of to make room, or one was too
    /// large to keep at all, so it is downloaded again before it is due. Answers whether it
    /// said so.
    pub(crate) fn warn_crls_do_not_fit(&self) -> bool {
        let now = self.now();
        {
            let mut last = self.last_full_warning.lock();
            if last.is_some_and(|at| {
                now.saturating_duration_since(at) < CRL_CACHE_FULL_WARNING_INTERVAL
            }) {
                return false;
            }
            *last = Some(now);
        }
        tracing::warn!(
            "Certificate revocation: the CRLs this probe's monitors use do not fit in the {} MB it keeps them in, so some are downloaded again before they are due. Set PROBE_CRL_CACHE_MAX_MB higher to keep them all.",
            self.max_mb()
        );
        true
    }

    /// The CRLs kept now, and what they take.
    #[cfg(test)]
    pub(crate) fn crl_cache_use(&self) -> (usize, usize) {
        let crls = self.crls.lock();
        (crls.entry_count(), crls.total_size())
    }
}

/// What a lookup under way answers, waiting at most `wait`.
async fn waited_for<T: Clone>(mut answer: watch::Receiver<Option<T>>, wait: Duration) -> Option<T> {
    let waited = tokio::time::timeout(wait, answer.wait_for(Option::is_some)).await;
    match waited {
        Ok(Ok(answer)) => (*answer).clone(),
        _ => None,
    }
}

/// The problem of a lookup that `panicked`, an error in the probe's own code, ended: worded to
/// follow the source's name.
fn not_read(panicked: &Panicked) -> String {
    let why = panicked.with_place();
    tracing::error!("Certificate revocation: a lookup was ended by {why}");
    "could not be read because of an error in OneUptime's own code, which is in the probe's log"
        .to_string()
}

/// Counts a lookup in `probe.certificate_revocation.cache.lookup.count`.
fn count(cache: &str, result: &str) {
    probe::CERTIFICATE_REVOCATION_CACHE_LOOKUP_COUNT
        .add(1.0, &[("cache", cache), ("result", result)]);
}

/// The probe's caches. `PROBE_CRL_CACHE_MAX_MB` is applied when its monitors are set up.
pub(crate) fn caches() -> &'static Arc<RevocationCaches> {
    static CACHES: OnceLock<Arc<RevocationCaches>> = OnceLock::new();
    CACHES.get_or_init(|| RevocationCaches::new(DEFAULT_CRL_CACHE_MAX_MB))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn later(now: Instant, minutes: u64) -> Instant {
        now + Duration::from_secs(minutes * 60)
    }

    #[test]
    fn the_entry_used_longest_ago_goes_first_when_a_new_one_does_not_fit() {
        let now = Instant::now();
        let mut cache: ExpiringCache<&str> = ExpiringCache::new(3, 100);
        assert!(cache.set("a", "A", 40, later(now, 60), now).is_empty());
        assert!(cache.set("b", "B", 40, later(now, 60), now).is_empty());
        // Reading `a` makes `b` the one used longest ago.
        assert_eq!(cache.get("a", now), Some("A"));
        assert_eq!(cache.set("c", "C", 40, later(now, 60), now), vec!["B"]);
        assert_eq!(cache.get("b", now), None);
        assert_eq!((cache.entry_count(), cache.total_size()), (2, 80));

        // A value past its time that is let go of is not one let go of early.
        assert!(cache.set("d", "D", 10, now, now).is_empty());
        assert_eq!(cache.set("e", "E", 10, later(now, 60), now), vec!["A"]);
        assert_eq!(cache.entry_count(), 3);
        // Reading `c` makes `d` the one used longest ago. It goes now, by count, and as it is
        // past its time, that is not early.
        assert_eq!(cache.get("c", now), Some("C"));
        assert!(cache.set("f", "F", 5, later(now, 60), now).is_empty());
        assert_eq!(cache.lookup("d", now), None);

        // A value larger than the whole budget is not kept, and lets nothing go.
        assert_eq!(
            cache.set("big", "BIG", 101, later(now, 60), now),
            vec!["BIG"]
        );
        assert_eq!(cache.get("big", now), None);
        assert_eq!(cache.entry_count(), 3);
    }

    #[test]
    fn an_entry_past_its_time_is_looked_up_but_not_got() {
        let now = Instant::now();
        let mut cache: ExpiringCache<&str> = ExpiringCache::new(10, usize::MAX);
        cache.set("old", "OLD", 0, later(now, 1), now);
        cache.set("new", "NEW", 0, later(now, 60), now);
        let then = later(now, 2);
        assert_eq!(cache.lookup("new", then), Some(("NEW", false)));
        assert_eq!(cache.lookup("old", then), Some(("OLD", true)));
        // Looking up `old` past its time did not make it the most recently used.
        assert_eq!(
            cache.by_use.values().next_back().map(String::as_str),
            Some("new")
        );
        assert_eq!(cache.get("old", then), None);
        assert_eq!(cache.lookup("old", then), None);
    }

    #[test]
    fn an_answer_is_kept_until_the_issuers_next_update_within_a_minute_and_an_hour() {
        let now = Utc::now();
        let minutes = |m: i64| Some(now + chrono::Duration::minutes(m));
        assert_eq!(cache_time(None, false, now), Duration::from_secs(5 * 60));
        assert_eq!(
            cache_time(minutes(30), false, now),
            Duration::from_secs(5 * 60)
        );
        assert_eq!(cache_time(None, true, now), Duration::from_secs(60 * 60));
        assert_eq!(
            cache_time(minutes(10), true, now),
            Duration::from_secs(10 * 60)
        );
        assert_eq!(
            cache_time(minutes(180), true, now),
            Duration::from_secs(60 * 60)
        );
        assert_eq!(cache_time(minutes(0), true, now), Duration::from_secs(60));
        assert_eq!(cache_time(minutes(-10), true, now), Duration::from_secs(60));
    }

    fn panics<T>() -> T {
        std::panic::resume_unwind(Box::new("index out of bounds"))
    }

    #[tokio::test]
    async fn a_lookup_that_an_error_in_the_probe_s_code_ended_is_asked_again_later() {
        let caches = RevocationCaches::new(1);
        let wait = Duration::from_secs(5);
        let not_read = "could not be read because of an error in OneUptime's own code, which is \
                        in the probe's log";
        let not_revoked = RevocationAnswer::NotRevoked { next_update: None };
        let ocsp = |answer: Option<RevocationAnswer>| {
            let ask = move || async move { answer.unwrap_or_else(panics) };
            caches.ocsp_answer("responder".to_string(), ask, wait)
        };
        let unread = RevocationAnswer::NoAnswer(not_read.to_string());
        assert_eq!(ocsp(None).await, Some(unread.clone()));
        // Kept for a while, as any other problem is.
        assert_eq!(ocsp(Some(not_revoked.clone())).await, Some(unread));

        let crl = |answer: Option<CrlDownload>| {
            let download = move |_| async move { answer.unwrap_or_else(panics) };
            caches.crl("list".to_string(), download, wait)
        };
        let problem_of = |crl: Option<KeptCrl>| match crl {
            Some(KeptCrl::Unusable(problem)) => problem,
            _ => String::new(),
        };
        assert_eq!(problem_of(crl(None).await), not_read);

        caches.skip(Duration::from_secs(6 * 60));
        assert_eq!(ocsp(Some(not_revoked.clone())).await, Some(not_revoked));
        let refused = CrlDownload::Failed("answered HTTP 503".to_string());
        assert_eq!(problem_of(crl(Some(refused)).await), "answered HTTP 503");
    }

    #[test]
    fn the_probe_says_at_most_once_an_hour_that_its_crls_do_not_fit() {
        let caches = RevocationCaches::new(64);
        assert!(caches.warn_crls_do_not_fit());
        caches.skip(Duration::from_secs(59 * 60));
        assert!(!caches.warn_crls_do_not_fit());
        caches.skip(Duration::from_secs(60));
        assert!(caches.warn_crls_do_not_fit());
    }

    fn crl_of(serial_bytes: usize) -> KeptCrl {
        KeptCrl::Verified {
            crl: Arc::new(VerifiedCrl::listing(&[&vec![1; serial_bytes]])),
            validators: Validators::default(),
        }
    }

    #[test]
    fn a_crl_still_current_let_go_of_to_make_room_is_warned_about() {
        let caches = RevocationCaches::new(1);
        caches.crls.lock().set_max_total_size(2000);
        caches.keep_crl("unusable", KeptCrl::Unusable("no".to_string()));
        assert_eq!(caches.crl_cache_use(), (1, 1024));
        // An unusable CRL let go of to make room is not warned about.
        caches.keep_crl("a", crl_of(500));
        assert_eq!(caches.crl_cache_use(), (1, 1024 + 500 + 16));
        assert!(caches.last_full_warning.lock().is_none());
        // One that could be used, still current, is.
        caches.keep_crl("b", crl_of(500));
        assert!(caches.last_full_warning.lock().is_some());
        assert_eq!(caches.crl_cache_use(), (1, 1024 + 500 + 16));
    }

    #[test]
    fn the_crls_are_held_to_at_least_one_megabyte() {
        let caches = RevocationCaches::new(0);
        assert_eq!(caches.max_mb(), 1);
        caches.set_max_mb(256);
        assert_eq!(caches.max_mb(), 256);
        assert_eq!(caches.crls.lock().max_total_size, 256 * 1024 * 1024);
    }
}
