//! Node's `IngestSnapshotThrottle`: how often the inventories' metric mirrors write a
//! row whose identity has not changed.
//!
//! Each row an ingest would write is keyed by its entity (`<parent>:<name>`) and a
//! fingerprint of what identifies it. A row this process wrote, or saw another claim,
//! within the window is left out; otherwise every process claims it in Valkey with a
//! compare-and-set of its fingerprint (the key `ingest-snapshot-throttle-<namespace>:
//! <entity>`, shared with Node's servers), and only the claimant writes it. A changed
//! fingerprint is always due. Without Valkey (or when it fails) every row is due, and
//! this process's own memory holds what it wrote. A failed write releases its claims,
//! so the next batch writes the rows again.
//!
//! The window is `INGEST_SNAPSHOT_THROTTLE_MS` (60 s by default, `0` turns the
//! throttle off), set once per process by [`configure`]; until then the throttle is
//! off, as Node's was under its tests.

use super::js::{js_number, js_number_to_json, js_string_cmp};
use crate::ttl_cache::TtlCache;
use chrono::{DateTime, Utc};
use fred::prelude::{Client, ClientLike, KeysInterface, LuaInterface};
use fred::types::{ClusterHash, CustomCommand};
use ou_cache::ValkeyCacheBackend;
use parking_lot::{Mutex, RwLock};
use rand::Rng;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fmt;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

/// `DEFAULT_INGEST_SNAPSHOT_THROTTLE_MS`: the window when the setting is not set.
pub const DEFAULT_INGEST_SNAPSHOT_THROTTLE_MS: u64 = 60 * 1000;

/// The setting the window is read from.
pub const INGEST_SNAPSHOT_THROTTLE_ENV: &str = "INGEST_SNAPSHOT_THROTTLE_MS";

/// The Valkey namespace of the claims (`REDIS_NAMESPACE`).
pub const SNAPSHOT_THROTTLE_NAMESPACE: &str = "ingest-snapshot-throttle";

const MAX_L1_ENTRIES: usize = 100_000;

/// `SET_STRING_IF_CHANGED_SCRIPT`: claims a key unless it already holds the value.
const SET_STRING_IF_CHANGED_SCRIPT: &str = "if redis.call('GET', KEYS[1]) == ARGV[1] then return 0 else redis.call('SET', KEYS[1], ARGV[1], 'EX', ARGV[2]) return 1 end";

static GLOBAL: LazyLock<RwLock<Option<SnapshotThrottle>>> = LazyLock::new(|| RwLock::new(None));

/// Sets this process's throttle: its window (`0` is off) and the Valkey its claims are
/// shared through. Called once, when the ingest is built.
pub fn configure(window_ms: u64, valkey: Option<Arc<ValkeyCacheBackend>>) {
    *GLOBAL.write() = Some(SnapshotThrottle::new(window_ms, valkey));
}

/// `getThrottleMs`: the window `INGEST_SNAPSHOT_THROTTLE_MS` sets. Unset or blank is
/// the default; text that is not a positive number turns the throttle off.
pub fn throttle_ms_from_setting(raw: Option<&str>) -> u64 {
    let Some(raw) = raw.filter(|raw| !raw.trim().is_empty()) else {
        return DEFAULT_INGEST_SNAPSHOT_THROTTLE_MS;
    };
    let parsed = js_number(raw);
    if !parsed.is_finite() || parsed <= 0.0 {
        return 0;
    }
    parsed.floor() as u64
}

/// `getWindowForStaleThresholdMs`: a third of a stale threshold, so a row is written
/// at least three times before the sweep would take it.
pub fn window_for_stale_threshold_ms(stale_minutes: f64) -> u64 {
    if !stale_minutes.is_finite() || stale_minutes <= 0.0 {
        return 0;
    }
    ((stale_minutes * 60.0 * 1000.0) / 3.0).floor() as u64
}

/// One part of what a row's fingerprint is made of.
#[derive(Debug, Clone, Copy)]
pub enum FingerprintPart<'a> {
    /// `null` / `undefined`.
    Null,
    /// A string.
    Text(&'a str),
    /// A number.
    Number(f64),
    /// A boolean.
    Bool(bool),
    /// A `Date` (to the millisecond, as JavaScript holds one).
    Date(DateTime<Utc>),
    /// A JSON value: an object's keys are taken in sorted order.
    Json(&'a Value),
}

impl<'a> From<Option<&'a str>> for FingerprintPart<'a> {
    fn from(value: Option<&'a str>) -> Self {
        value.map_or(Self::Null, Self::Text)
    }
}

impl From<Option<DateTime<Utc>>> for FingerprintPart<'_> {
    fn from(value: Option<DateTime<Utc>>) -> Self {
        value.map_or(Self::Null, Self::Date)
    }
}

impl From<Option<bool>> for FingerprintPart<'_> {
    fn from(value: Option<bool>) -> Self {
        value.map_or(Self::Null, Self::Bool)
    }
}

impl From<Option<f64>> for FingerprintPart<'_> {
    fn from(value: Option<f64>) -> Self {
        value.map_or(Self::Null, Self::Number)
    }
}

impl<'a> From<Option<&'a Value>> for FingerprintPart<'a> {
    fn from(value: Option<&'a Value>) -> Self {
        value.map_or(Self::Null, Self::Json)
    }
}

/// `computeFingerprint`: the first 24 hex digits of the SHA-256 of the parts written
/// as Node's `canonicalize` writes them.
pub fn compute_fingerprint(parts: &[FingerprintPart<'_>]) -> String {
    let mut canonical = String::from("[");
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            canonical.push(',');
        }
        canonicalize_part(*part, &mut canonical);
    }
    canonical.push(']');
    let digest = hex::encode(Sha256::digest(canonical.as_bytes()));
    digest[..24].to_string()
}

fn canonicalize_part(part: FingerprintPart<'_>, out: &mut String) {
    match part {
        FingerprintPart::Null => out.push_str("null"),
        FingerprintPart::Text(text) => push_json_string(text, out),
        FingerprintPart::Number(number) => out.push_str(&js_number_to_json(number)),
        FingerprintPart::Bool(flag) => out.push_str(if flag { "true" } else { "false" }),
        FingerprintPart::Date(at) => {
            out.push_str("D:");
            out.push_str(&at.timestamp_millis().to_string());
        }
        FingerprintPart::Json(value) => canonicalize_json(value, out),
    }
}

fn canonicalize_json(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => {
            out.push_str(&js_number_to_json(number.as_f64().unwrap_or(f64::NAN)));
        }
        Value::String(text) => push_json_string(text, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                canonicalize_json(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| js_string_cmp(a, b));
            out.push('{');
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                push_json_string(key, out);
                out.push(':');
                if let Some(item) = map.get(key) {
                    canonicalize_json(item, out);
                }
            }
            out.push('}');
        }
    }
}

// `JSON.stringify(text)`: serde_json escapes a Rust string as JavaScript does.
fn push_json_string(text: &str, out: &mut String) {
    out.push_str(&serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string()));
}

/// `GlobalCache.withJitter`: a TTL lengthened by up to a quarter, so claims made
/// together do not all lapse together.
pub fn with_jitter(seconds: u64) -> u64 {
    if seconds == 0 {
        return 0;
    }
    let factor = 1.0 + rand::thread_rng().gen::<f64>() * 0.25;
    (seconds as f64 * factor).ceil() as u64
}

fn claim_seconds(window_ms: u64) -> u64 {
    with_jitter(window_ms.div_ceil(1000).max(1))
}

fn claim_seen_l1(window_ms: u64) -> Duration {
    Duration::from_millis((window_ms / 2).max(1))
}

fn cache_key(namespace: &str, entity_key: &str) -> String {
    format!("{namespace}:{entity_key}")
}

fn valkey_key(cache_key: &str) -> String {
    format!("{SNAPSHOT_THROTTLE_NAMESPACE}-{cache_key}")
}

/// The throttle: its window, its Valkey, and what this process wrote or saw claimed.
#[derive(Clone)]
pub struct SnapshotThrottle {
    window_ms: u64,
    valkey: Option<Arc<ValkeyCacheBackend>>,
    l1: Arc<Mutex<TtlCache<String>>>,
}

impl fmt::Debug for SnapshotThrottle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SnapshotThrottle")
            .field("window_ms", &self.window_ms)
            .field("has_valkey", &self.valkey.is_some())
            .finish_non_exhaustive()
    }
}

impl SnapshotThrottle {
    /// A throttle of `window_ms` (`0` is off), its claims shared through `valkey`.
    pub fn new(window_ms: u64, valkey: Option<Arc<ValkeyCacheBackend>>) -> Self {
        Self {
            window_ms,
            valkey,
            l1: Arc::new(Mutex::new(TtlCache::new(MAX_L1_ENTRIES))),
        }
    }

    /// A throttle that lets every row through.
    pub fn disabled() -> Self {
        Self::new(0, None)
    }

    /// This process's throttle, as [`configure`] set it (off until then).
    pub fn global() -> Self {
        GLOBAL.read().clone().unwrap_or_else(Self::disabled)
    }

    /// The window, `0` when the throttle is off.
    pub fn window_ms(&self) -> u64 {
        self.window_ms
    }

    /// `getWindowMs`: off stays off; otherwise a caller's own window, else the
    /// throttle's.
    fn window_for(&self, window_ms: Option<u64>) -> u64 {
        if self.window_ms == 0 {
            return 0;
        }
        match window_ms {
            Some(window) if window > 0 => window,
            _ => self.window_ms,
        }
    }

    /// `filterDueItems`: the items to write now, keyed by `entity_key` within
    /// `namespace` and compared by `fingerprint`.
    pub async fn filter_due<T>(
        &self,
        namespace: &str,
        items: Vec<T>,
        entity_key: impl Fn(&T) -> String,
        fingerprint: impl Fn(&T) -> String,
    ) -> SnapshotSelection<T> {
        self.filter_due_in(namespace, None, items, entity_key, fingerprint)
            .await
    }

    /// [`Self::filter_due`] with a window of the caller's own (Node's `windowMs`), for
    /// a mirror whose rows are swept on a threshold of their own.
    pub async fn filter_due_within<T>(
        &self,
        namespace: &str,
        window_ms: u64,
        items: Vec<T>,
        entity_key: impl Fn(&T) -> String,
        fingerprint: impl Fn(&T) -> String,
    ) -> SnapshotSelection<T> {
        self.filter_due_in(namespace, Some(window_ms), items, entity_key, fingerprint)
            .await
    }

    async fn filter_due_in<T>(
        &self,
        namespace: &str,
        window_ms: Option<u64>,
        items: Vec<T>,
        entity_key: impl Fn(&T) -> String,
        fingerprint: impl Fn(&T) -> String,
    ) -> SnapshotSelection<T> {
        let window_ms = self.window_for(window_ms);
        if window_ms == 0 || items.is_empty() {
            return SnapshotSelection {
                due: items,
                claims: Vec::new(),
                window_ms: 0,
                throttle: self.clone(),
            };
        }

        // This process's memory first: a row it wrote, or saw claimed, costs nothing.
        let mut candidates: Vec<(T, String, String)> = Vec::new();
        {
            let now = Instant::now();
            let mut l1 = self.l1.lock();
            for item in items {
                let key = cache_key(namespace, &entity_key(&item));
                let print = fingerprint(&item);
                if l1.get(&key, now).as_deref() == Some(print.as_str()) {
                    continue;
                }
                candidates.push((item, key, print));
            }
        }

        let claimed = self.claim_all(window_ms, &candidates).await;
        let mut due = Vec::new();
        let mut claims = Vec::new();
        {
            let now = Instant::now();
            let mut l1 = self.l1.lock();
            for (index, (item, key, print)) in candidates.into_iter().enumerate() {
                if claimed
                    .as_ref()
                    .is_none_or(|claimed| claimed.get(index) == Some(&true))
                {
                    due.push(item);
                    claims.push((key, print));
                } else {
                    l1.set(&key, print, claim_seen_l1(window_ms), now);
                }
            }
        }

        SnapshotSelection {
            due,
            claims,
            window_ms,
            throttle: self.clone(),
        }
    }

    // `claimAll` through `GlobalCache.setStringsIfChanged`: whether each candidate was
    // claimed, or `None` (every one due) when Valkey is not there or fails.
    async fn claim_all<T>(
        &self,
        window_ms: u64,
        candidates: &[(T, String, String)],
    ) -> Option<Vec<bool>> {
        if candidates.is_empty() {
            return Some(Vec::new());
        }
        let client = self
            .valkey
            .as_ref()
            .map(|valkey| valkey.client())
            .filter(|client| client.is_connected())?;
        set_strings_if_changed(client, window_ms, candidates).await
    }

    fn mark_written(&self, claims: &[(String, String)], window_ms: u64) {
        let now = Instant::now();
        let mut l1 = self.l1.lock();
        for (key, print) in claims {
            l1.set(key, print.clone(), Duration::from_millis(window_ms), now);
        }
    }

    async fn release_all(&self, claims: &[(String, String)]) {
        if claims.is_empty() {
            return;
        }
        {
            let mut l1 = self.l1.lock();
            for (key, _) in claims {
                l1.delete(key);
            }
        }
        let Some(client) = self
            .valkey
            .as_ref()
            .map(|valkey| valkey.client())
            .filter(|client| client.is_connected())
        else {
            return;
        };
        let pipeline = client.pipeline();
        for (key, _) in claims {
            let _: Result<(), fred::prelude::Error> = pipeline.del(valkey_key(key)).await;
        }
        // Best effort: the next batch claims the rows again either way.
        let _ = pipeline.try_all::<i64>().await;
    }
}

// One EVAL of the compare-and-claim script for one candidate, a pipeline of them for
// more (each declaring only its own key, as Valkey Cluster needs).
async fn set_strings_if_changed<T>(
    client: &Client,
    window_ms: u64,
    candidates: &[(T, String, String)],
) -> Option<Vec<bool>> {
    if let [(_, key, print)] = candidates {
        let set: i64 = client
            .eval(
                SET_STRING_IF_CHANGED_SCRIPT,
                vec![valkey_key(key)],
                vec![print.clone(), claim_seconds(window_ms).to_string()],
            )
            .await
            .ok()?;
        return Some(vec![set == 1]);
    }
    let pipeline = client.pipeline();
    for (_, key, print) in candidates {
        let key = valkey_key(key);
        let command = CustomCommand::new_static(
            "EVAL",
            ClusterHash::Custom(fred::util::redis_keyslot(key.as_bytes())),
            false,
        );
        let () = pipeline
            .custom(
                command,
                vec![
                    SET_STRING_IF_CHANGED_SCRIPT.to_string(),
                    "1".to_string(),
                    key,
                    print.clone(),
                    claim_seconds(window_ms).to_string(),
                ],
            )
            .await
            .ok()?;
    }
    let mut claimed = Vec::with_capacity(candidates.len());
    for result in pipeline.try_all::<i64>().await {
        claimed.push(result.ok()? == 1);
    }
    Some(claimed)
}

/// The rows a [`SnapshotThrottle`] let through, and their claims.
pub struct SnapshotSelection<T> {
    /// The items to write now.
    pub due: Vec<T>,
    claims: Vec<(String, String)>,
    window_ms: u64,
    throttle: SnapshotThrottle,
}

impl<T> fmt::Debug for SnapshotSelection<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SnapshotSelection")
            .field("due", &self.due.len())
            .field("claims", &self.claims.len())
            .field("window_ms", &self.window_ms)
            .finish()
    }
}

impl<T> SnapshotSelection<T> {
    /// The rows were written: this process leaves them out for the window.
    pub fn commit(&self) {
        if self.window_ms == 0 {
            return;
        }
        self.throttle.mark_written(&self.claims, self.window_ms);
    }

    /// The write failed: its claims are let go, so the next batch writes the rows.
    pub async fn release(&self) {
        self.throttle.release_all(&self.claims).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    #[test]
    fn reads_the_window_as_node_did() {
        assert_eq!(throttle_ms_from_setting(None), 60_000);
        assert_eq!(throttle_ms_from_setting(Some("  ")), 60_000);
        assert_eq!(throttle_ms_from_setting(Some("1500.9")), 1500);
        assert_eq!(throttle_ms_from_setting(Some("0")), 0);
        assert_eq!(throttle_ms_from_setting(Some("-5")), 0);
        assert_eq!(throttle_ms_from_setting(Some("soon")), 0);
        assert_eq!(window_for_stale_threshold_ms(15.0), 300_000);
        assert_eq!(window_for_stale_threshold_ms(0.0), 0);
    }

    #[test]
    fn fingerprints_as_node_canonicalize_does() {
        // Node: IngestSnapshotThrottle.computeFingerprint(["abc123", null,
        // {"b": "2", "a": "1"}, new Date(1790298619057)]) hashes
        // ["abc123",null,{"a":"1","b":"2"},D:1790298619057].
        let labels = json!({"b": "2", "a": "1"});
        let at = Utc.timestamp_millis_opt(1_790_298_619_057).single();
        let print = compute_fingerprint(&[
            FingerprintPart::Text("abc123"),
            FingerprintPart::Null,
            FingerprintPart::Json(&labels),
            at.into(),
        ]);
        let expected = hex::encode(Sha256::digest(
            br#"["abc123",null,{"a":"1","b":"2"},D:1790298619057]"#,
        ));
        assert_eq!(print, expected[..24]);
        assert_eq!(
            compute_fingerprint(&[FingerprintPart::Number(4.0)]).len(),
            24
        );
        assert_ne!(
            compute_fingerprint(&[FingerprintPart::Number(4.0)]),
            compute_fingerprint(&[FingerprintPart::Text("4")])
        );
    }

    #[tokio::test]
    async fn an_off_throttle_lets_every_row_through() {
        let throttle = SnapshotThrottle::disabled();
        let selection = throttle
            .filter_due(
                "docker-container",
                vec![1, 2],
                |n| n.to_string(),
                |_| "x".into(),
            )
            .await;
        assert_eq!(selection.due, vec![1, 2]);
        selection.commit();
        let again = throttle
            .filter_due(
                "docker-container",
                vec![1, 2],
                |n| n.to_string(),
                |_| "x".into(),
            )
            .await;
        assert_eq!(again.due, vec![1, 2]);
    }

    #[tokio::test]
    async fn without_valkey_a_written_row_waits_for_the_window_unless_it_changed() {
        let throttle = SnapshotThrottle::new(60_000, None);
        let first = throttle
            .filter_due(
                "docker-container",
                vec![("h:a", "1"), ("h:b", "1")],
                |r| r.0.into(),
                |r| r.1.into(),
            )
            .await;
        assert_eq!(first.due.len(), 2);
        first.commit();
        let second = throttle
            .filter_due(
                "docker-container",
                vec![("h:a", "1"), ("h:b", "2")],
                |r| r.0.into(),
                |r| r.1.into(),
            )
            .await;
        assert_eq!(second.due, vec![("h:b", "2")]);
        // A failed write lets go of its claims: the row is due again.
        second.release().await;
        let third = throttle
            .filter_due(
                "docker-container",
                vec![("h:b", "2")],
                |r| r.0.into(),
                |r| r.1.into(),
            )
            .await;
        assert_eq!(third.due, vec![("h:b", "2")]);
        // Another namespace is another row.
        let other = throttle
            .filter_due(
                "podman-container",
                vec![("h:a", "1")],
                |r| r.0.into(),
                |r| r.1.into(),
            )
            .await;
        assert_eq!(other.due.len(), 1);
        // A caller's own window counts only while the throttle is on.
        assert_eq!(throttle.window_for(Some(5_000)), 5_000);
        assert_eq!(SnapshotThrottle::disabled().window_for(Some(5_000)), 0);
    }
}
