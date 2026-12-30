//! Telling a probe that work is waiting for it, and recording what its polls found
//! (Node's `ProbePendingWorkHints` and `ProbePendingWorkState`, #11745, #12300): the
//! hint `POST /alive` and `POST /probe/pending-work` answer from, so an idle probe polls
//! a feature within seconds rather than waiting for its fallback poll, and an empty poll
//! that started before work was saved can never clear that work.
//!
//! Stored under `probe-pending-work:<lowercase probe id>` as a JSON object with:
//! - `flags`: `{ <feature>: true | false }`
//! - `dueAtMs`: `{ <feature>: <epoch ms> }` (only for features with no work waiting)
//! - `workAtMs`: `{ <feature>: <epoch ms> }` (start time of the last poll that found work)
//! - `emptyAtMs`: `{ <feature>: <epoch ms> }` (start time of the last poll that found nothing)
//! - `markedAtMs`: `{ <feature>: <epoch ms> }` (mark time plus [`MARK_PENDING_MARGIN_MS`])
//!
//! When backed by Valkey, writes run through atomic Lua scripts so concurrent
//! `mark_pending` and `record_poll_outcome` calls across replicas never clobber one
//! another's fields.

use chrono::{DateTime, Utc};
use fred::prelude::LuaInterface;
use ou_cache::CacheBackend;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// The hint's key prefix (`PROBE_PENDING_WORK_KEY_PREFIX`).
pub const PROBE_PENDING_WORK_KEY_PREFIX: &str = "probe-pending-work:";

/// How long a hint is kept (`PROBE_PENDING_WORK_TTL_SECONDS`).
pub const PROBE_PENDING_WORK_TTL: Duration = Duration::from_secs(5 * 60);

/// How long a write may take before it is given up (`VALKEY_OP_TIMEOUT_MS`): a hint is never
/// worth holding up the work that marks it.
const PROBE_PENDING_WORK_OP_TIMEOUT: Duration = Duration::from_millis(250);

/// How far past the moment work is marked its mark reaches (`MARK_PENDING_MARGIN_MS`, #12300).
///
/// A poll that started before the work was saved finds none, and its empty outcome may land
/// after the mark; it must not clear the mark. Only a poll that started after the mark clears
/// it, because that poll's claim saw the work. The 5-second margin tolerates clock skew
/// between server replicas.
pub const MARK_PENDING_MARGIN_MS: i64 = 5 * 1000;

/// Atomic Valkey Lua script for [`mark_pending_at`]: updates `flags[feature] = true`,
/// removes `dueAtMs[feature]`, and advances `markedAtMs[feature]` while leaving
/// `workAtMs`, `emptyAtMs`, and all other features intact.
const MARK_PENDING_LUA: &str = r#"
local raw = redis.call('GET', KEYS[1])
local ok, state = false, nil
if raw then
  ok, state = pcall(cjson.decode, raw)
end
if not ok or type(state) ~= 'table' then
  state = {}
end
local function ensure_map(key)
  local m = state[key]
  if type(m) ~= 'table' or next(m) == nil or #m > 0 then
    return {}
  end
  return m
end
local feature = ARGV[1]
local mark = tonumber(ARGV[2])
local ttl = tonumber(ARGV[3])
local flags = ensure_map('flags')
local due = ensure_map('dueAtMs')
local work_at = ensure_map('workAtMs')
local empty_at = ensure_map('emptyAtMs')
local marked_at = ensure_map('markedAtMs')
flags[feature] = true
due[feature] = nil
local prev_mark = tonumber(marked_at[feature])
if not prev_mark or mark > prev_mark then
  marked_at[feature] = mark
end
local out = { flags = flags }
if next(due) ~= nil then out.dueAtMs = due end
if next(work_at) ~= nil then out.workAtMs = work_at end
if next(empty_at) ~= nil then out.emptyAtMs = empty_at end
if next(marked_at) ~= nil then out.markedAtMs = marked_at end
local encoded = cjson.encode(out)
redis.call('SET', KEYS[1], encoded, 'EX', ttl)
return encoded
"#;

/// Atomic Valkey Lua script for [`record_poll_outcome`]: records a poll's start time and
/// outcome matching `ProbePendingWorkState.getPollOutcomeFields` + `read`, so an empty poll
/// that started before a mark or later work poll never clears pending work.
const RECORD_POLL_OUTCOME_LUA: &str = r#"
local raw = redis.call('GET', KEYS[1])
local ok, state = false, nil
if raw then
  ok, state = pcall(cjson.decode, raw)
end
if not ok or type(state) ~= 'table' then
  state = {}
end
local function ensure_map(key)
  local m = state[key]
  if type(m) ~= 'table' or next(m) == nil or #m > 0 then
    return {}
  end
  return m
end
local feature = ARGV[1]
local has_work = ARGV[2] == '1'
local started_at = tonumber(ARGV[3])
local next_due = tonumber(ARGV[4])
local ttl = tonumber(ARGV[5])
local flags = ensure_map('flags')
local due = ensure_map('dueAtMs')
local work_at = ensure_map('workAtMs')
local empty_at = ensure_map('emptyAtMs')
local marked_at = ensure_map('markedAtMs')
if has_work then
  flags[feature] = true
  work_at[feature] = started_at
  due[feature] = nil
else
  empty_at[feature] = started_at
  local w = tonumber(work_at[feature])
  local m = tonumber(marked_at[feature])
  local still_has_work = (w and w > started_at) or (m and m > started_at)
  if still_has_work then
    flags[feature] = true
    due[feature] = nil
  else
    flags[feature] = false
    if next_due then
      due[feature] = next_due
    else
      due[feature] = nil
    end
  end
end
local out = { flags = flags }
if next(due) ~= nil then out.dueAtMs = due end
if next(work_at) ~= nil then out.workAtMs = work_at end
if next(empty_at) ~= nil then out.emptyAtMs = empty_at end
if next(marked_at) ~= nil then out.markedAtMs = marked_at end
local encoded = cjson.encode(out)
redis.call('SET', KEYS[1], encoded, 'EX', ttl)
return encoded
"#;

/// The features a probe polls for (`ProbePendingWorkFeature`).
pub mod feature {
    /// A subnet discovery scan to sweep.
    pub const DISCOVERY_SCANS: &str = "discoveryScans";
    /// A network device to poll.
    pub const NETWORK_DEVICES: &str = "networkDevices";
    /// A network device diagnostic to run.
    pub const NETWORK_DEVICE_DIAGNOSTICS: &str = "networkDeviceDiagnostics";
    /// A packet capture to take.
    pub const PACKET_CAPTURES: &str = "packetCaptures";
    /// A monitor test to run.
    pub const MONITOR_TESTS: &str = "monitorTests";
    /// A monitor to check.
    pub const MONITORS: &str = "monitors";
    /// A vCenter to collect, or test.
    pub const VMWARE: &str = "vmware";
    /// An XCP-ng pool to collect, or test.
    pub const XCP_NG: &str = "xcpNg";
    /// A storage array to collect, or test.
    pub const STORAGE_ARRAY: &str = "storageArray";
    /// A host to collect, or test.
    pub const HOST_COLLECTION: &str = "hostCollection";
    /// OpenStack work: a collection, or a connection test.
    pub const OPENSTACK_WORK: &str = "openStackWork";
    /// An OpenStack cloud check.
    pub const OPENSTACK_CHECKS: &str = "openStackChecks";
    /// A data security content scan.
    pub const DATA_SECURITY: &str = "dataSecurity";
    /// A data observability table-health collection.
    pub const DATA_OBSERVABILITY: &str = "dataObservability";
}

/// Snapshot of a probe's pending-work hints (`ProbePendingWork` + `ProbePendingWorkState`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbePendingWork {
    #[serde(default)]
    pub flags: BTreeMap<String, bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub due_at_ms: BTreeMap<String, i64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub work_at_ms: BTreeMap<String, i64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub empty_at_ms: BTreeMap<String, i64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub marked_at_ms: BTreeMap<String, i64>,
}

impl ProbePendingWork {
    /// Parses a stored JSON hint into [`ProbePendingWork`], returning `None` if malformed.
    pub fn from_json_str(raw: &str) -> Option<Self> {
        serde_json::from_str::<Self>(raw).ok()
    }

    /// Marks `feature` pending as of `marked_at_ms` (`ProbePendingWorkState.getMarkPendingFields`).
    ///
    /// Writes the flag and `markedAtMs = marked_at_ms + MARK_PENDING_MARGIN_MS` without touching
    /// `workAtMs` or `emptyAtMs`, and clears any due time for `feature`.
    pub fn apply_mark_pending(&mut self, feature: &str, marked_at_ms: i64) {
        let mark = marked_at_ms.saturating_add(MARK_PENDING_MARGIN_MS);
        let entry = self.marked_at_ms.entry(feature.to_string()).or_insert(mark);
        if mark > *entry {
            *entry = mark;
        }
        self.flags.insert(feature.to_string(), true);
        self.due_at_ms.remove(feature);
    }

    /// Applies one poll outcome started at `poll_started_at_ms`
    /// (`ProbePendingWorkState.getPollOutcomeFields` + `read`).
    ///
    /// When `has_work` is `false`, keeps `feature` pending if work was marked pending
    /// (`markedAtMs > poll_started_at_ms`) or found by a later poll
    /// (`workAtMs > poll_started_at_ms`), never writing a due time while work is pending.
    pub fn apply_poll_outcome(
        &mut self,
        feature: &str,
        has_work: bool,
        poll_started_at_ms: i64,
        next_due_at_ms: Option<i64>,
    ) {
        if has_work {
            self.flags.insert(feature.to_string(), true);
            self.work_at_ms
                .insert(feature.to_string(), poll_started_at_ms);
            self.due_at_ms.remove(feature);
            return;
        }

        self.empty_at_ms
            .insert(feature.to_string(), poll_started_at_ms);

        let work_is_later = self
            .work_at_ms
            .get(feature)
            .copied()
            .is_some_and(|at| at > 0 && at > poll_started_at_ms);
        let mark_is_later = self
            .marked_at_ms
            .get(feature)
            .copied()
            .is_some_and(|at| at > 0 && at > poll_started_at_ms);
        let still_has_work = work_is_later || mark_is_later;

        self.flags.insert(feature.to_string(), still_has_work);
        if still_has_work {
            self.due_at_ms.remove(feature);
        } else if let Some(due) = next_due_at_ms.filter(|&ms| ms > 0) {
            self.due_at_ms.insert(feature.to_string(), due);
        } else {
            self.due_at_ms.remove(feature);
        }
    }

    /// Computes effective `flags` and `due_at_ms` matching `ProbePendingWorkState.read`:
    /// a feature has work waiting when its flag is `true` or when `workAtMs` or `markedAtMs`
    /// is later than `emptyAtMs`, and only features with no work waiting keep a due time.
    pub fn resolved(&self) -> Self {
        let mut features: BTreeSet<&str> = BTreeSet::new();
        for key in self
            .flags
            .keys()
            .chain(self.work_at_ms.keys())
            .chain(self.empty_at_ms.keys())
            .chain(self.marked_at_ms.keys())
        {
            features.insert(key.as_str());
        }

        let mut out = Self {
            work_at_ms: self.work_at_ms.clone(),
            empty_at_ms: self.empty_at_ms.clone(),
            marked_at_ms: self.marked_at_ms.clone(),
            ..Self::default()
        };

        for feature in features {
            let flag = self.flags.get(feature).copied();
            let work_at = self.work_at_ms.get(feature).copied().filter(|&ms| ms > 0);
            let empty_at = self.empty_at_ms.get(feature).copied().filter(|&ms| ms > 0);
            let marked_at = self.marked_at_ms.get(feature).copied().filter(|&ms| ms > 0);

            let is_later_than_empty =
                |at: Option<i64>| at.is_some_and(|t| empty_at.is_none_or(|e| t > e));

            let has_work = flag == Some(true)
                || is_later_than_empty(work_at)
                || is_later_than_empty(marked_at);

            out.flags.insert(feature.to_string(), has_work);
            if !has_work {
                if let Some(due) = self.due_at_ms.get(feature).copied().filter(|&ms| ms > 0) {
                    out.due_at_ms.insert(feature.to_string(), due);
                }
            }
        }

        out
    }

    /// Returns `true` when no feature has any recorded state.
    pub fn is_empty(&self) -> bool {
        self.flags.is_empty()
            && self.work_at_ms.is_empty()
            && self.empty_at_ms.is_empty()
            && self.marked_at_ms.is_empty()
    }
}

/// The hint's key for `probe_id`.
pub fn key_for(probe_id: &str) -> String {
    format!(
        "{PROBE_PENDING_WORK_KEY_PREFIX}{}",
        probe_id.trim().to_ascii_lowercase()
    )
}

/// `hint` (the stored JSON, if any) with `feature` marked pending as of `marked_at_ms`.
pub fn with_feature_pending_at(hint: Option<&str>, feature: &str, marked_at_ms: i64) -> Value {
    let mut state = hint
        .and_then(ProbePendingWork::from_json_str)
        .unwrap_or_default();
    state.apply_mark_pending(feature, marked_at_ms);
    serde_json::to_value(state).unwrap_or_else(|_| json!({ "flags": { feature: true } }))
}

/// Marks `feature` pending for `probe_id` as of now. Never fails: a probe not told finds
/// the work at its fallback poll, so a cache that cannot be reached is only logged.
pub async fn mark_pending(cache: &dyn CacheBackend, probe_id: &str, feature: &str) {
    mark_pending_at(cache, probe_id, feature, Utc::now()).await;
}

/// Marks `feature` pending for `probe_id` as of `marked_at`.
pub async fn mark_pending_at(
    cache: &dyn CacheBackend,
    probe_id: &str,
    feature: &str,
    marked_at: DateTime<Utc>,
) {
    if probe_id.trim().is_empty() {
        return;
    }
    let key = key_for(probe_id);
    let marked_at_ms = marked_at.timestamp_millis();
    let marked_until_ms = marked_at_ms.saturating_add(MARK_PENDING_MARGIN_MS);
    let ttl_secs = PROBE_PENDING_WORK_TTL.as_secs().to_string();

    let written = tokio::time::timeout(PROBE_PENDING_WORK_OP_TIMEOUT * 4, async {
        if let Some(valkey) = cache.as_valkey() {
            let _: String = valkey
                .client()
                .eval(
                    MARK_PENDING_LUA,
                    vec![key.clone()],
                    vec![feature.to_string(), marked_until_ms.to_string(), ttl_secs],
                )
                .await
                .map_err(|err| ou_cache::CacheError::Backend(err.to_string()))?;
            Ok::<(), ou_cache::CacheError>(())
        } else {
            let stored = cache.get(&key).await.ok().flatten();
            let hint = with_feature_pending_at(stored.as_deref(), feature, marked_at_ms);
            cache
                .set(&key, hint.to_string(), PROBE_PENDING_WORK_TTL)
                .await
        }
    })
    .await;
    match written {
        Ok(Ok(())) => {}
        Ok(Err(err)) => tracing::debug!(
            probe_id,
            feature,
            error = %err,
            "could not tell the probe work is waiting"
        ),
        Err(_) => tracing::debug!(
            probe_id,
            feature,
            "telling the probe work is waiting took too long"
        ),
    }
}

/// Records one poll's outcome for `(probe_id, feature)` started at `poll_started_at`
/// (`ProbePendingWorkHints.recordPollOutcome`). Never fails; best-effort fail-open.
pub async fn record_poll_outcome(
    cache: &dyn CacheBackend,
    probe_id: &str,
    feature: &str,
    has_work: bool,
    poll_started_at: DateTime<Utc>,
    next_due_at: Option<DateTime<Utc>>,
) {
    if probe_id.trim().is_empty() {
        return;
    }
    let key = key_for(probe_id);
    let poll_started_at_ms = poll_started_at.timestamp_millis();
    let next_due_at_ms = next_due_at.map(|due| due.timestamp_millis());
    let ttl_secs = PROBE_PENDING_WORK_TTL.as_secs().to_string();

    let written = tokio::time::timeout(PROBE_PENDING_WORK_OP_TIMEOUT, async {
        if let Some(valkey) = cache.as_valkey() {
            let _: String = valkey
                .client()
                .eval(
                    RECORD_POLL_OUTCOME_LUA,
                    vec![key.clone()],
                    vec![
                        feature.to_string(),
                        if has_work { "1" } else { "0" }.to_string(),
                        poll_started_at_ms.to_string(),
                        next_due_at_ms.map(|ms| ms.to_string()).unwrap_or_default(),
                        ttl_secs,
                    ],
                )
                .await
                .map_err(|err| ou_cache::CacheError::Backend(err.to_string()))?;
            Ok::<(), ou_cache::CacheError>(())
        } else {
            let stored = cache.get(&key).await.ok().flatten();
            let mut state = stored
                .as_deref()
                .and_then(ProbePendingWork::from_json_str)
                .unwrap_or_default();
            state.apply_poll_outcome(feature, has_work, poll_started_at_ms, next_due_at_ms);
            if let Ok(serialized) = serde_json::to_string(&state) {
                cache.set(&key, serialized, PROBE_PENDING_WORK_TTL).await?;
            }
            Ok::<(), ou_cache::CacheError>(())
        }
    })
    .await;
    match written {
        Ok(Ok(())) => {}
        Ok(Err(err)) => tracing::debug!(
            probe_id,
            feature,
            error = %err,
            "could not record probe poll outcome"
        ),
        Err(_) => tracing::debug!(
            probe_id,
            feature,
            "recording probe poll outcome took too long"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;

    /// `hint` (the stored JSON, if any) with `feature` marked pending now.
    fn with_feature_pending(hint: Option<&str>, feature: &str) -> Value {
        with_feature_pending_at(hint, feature, Utc::now().timestamp_millis())
    }

    #[test]
    fn a_feature_marked_pending_keeps_the_others_drops_its_due_time_and_sets_mark_margin() {
        let stored = r#"{"flags":{"monitors":false,"discoveryScans":false},"dueAtMs":{"discoveryScans":5,"monitors":9}}"#;
        let updated = with_feature_pending_at(Some(stored), feature::DISCOVERY_SCANS, 100_000);
        assert_eq!(
            updated,
            json!({
                "flags": {"monitors": false, "discoveryScans": true},
                "dueAtMs": {"monitors": 9},
                "markedAtMs": {"discoveryScans": 100_000 + MARK_PENDING_MARGIN_MS},
            })
        );
        assert_eq!(
            with_feature_pending_at(None, feature::DISCOVERY_SCANS, 50_000),
            json!({
                "flags": {"discoveryScans": true},
                "markedAtMs": {"discoveryScans": 50_000 + MARK_PENDING_MARGIN_MS},
            })
        );
        assert_eq!(
            with_feature_pending_at(Some("not json"), feature::PACKET_CAPTURES, 20_000),
            json!({
                "flags": {"packetCaptures": true},
                "markedAtMs": {"packetCaptures": 20_000 + MARK_PENDING_MARGIN_MS},
            })
        );
    }

    #[test]
    fn empty_poll_started_before_mark_or_within_margin_does_not_clear_it() {
        let mut state = ProbePendingWork::default();
        state.apply_mark_pending(feature::PACKET_CAPTURES, 100_000);

        // Poll started before the mark: its empty answer must not clear pending work or store dueAt.
        state.apply_poll_outcome(feature::PACKET_CAPTURES, false, 99_000, Some(400_000));
        let resolved = state.resolved();
        assert_eq!(resolved.flags.get(feature::PACKET_CAPTURES), Some(&true));
        assert!(!resolved.due_at_ms.contains_key(feature::PACKET_CAPTURES));

        // Poll started inside the 5-second clock-skew margin also keeps the feature pending.
        state.apply_poll_outcome(
            feature::PACKET_CAPTURES,
            false,
            100_000 + MARK_PENDING_MARGIN_MS - 1,
            Some(400_000),
        );
        assert_eq!(
            state.resolved().flags.get(feature::PACKET_CAPTURES),
            Some(&true)
        );

        // Poll started after the mark + margin saw the work and clears it.
        state.apply_poll_outcome(
            feature::PACKET_CAPTURES,
            false,
            100_000 + MARK_PENDING_MARGIN_MS + 1,
            Some(400_000),
        );
        let cleared = state.resolved();
        assert_eq!(cleared.flags.get(feature::PACKET_CAPTURES), Some(&false));
        assert_eq!(
            cleared.due_at_ms.get(feature::PACKET_CAPTURES),
            Some(&400_000)
        );
    }

    #[test]
    fn empty_poll_landing_after_a_later_work_poll_does_not_hide_it() {
        let mut state = ProbePendingWork::default();
        state.apply_poll_outcome(feature::VMWARE, true, 5_000, None);
        state.apply_poll_outcome(feature::VMWARE, false, 4_000, Some(90_000));
        let resolved = state.resolved();
        assert_eq!(resolved.flags.get(feature::VMWARE), Some(&true));
        assert!(!resolved.due_at_ms.contains_key(feature::VMWARE));

        // A later empty poll clears it and records its due time.
        state.apply_poll_outcome(feature::VMWARE, false, 6_000, Some(90_000));
        let resolved = state.resolved();
        assert_eq!(resolved.flags.get(feature::VMWARE), Some(&false));
        assert_eq!(resolved.due_at_ms.get(feature::VMWARE), Some(&90_000));
    }

    #[test]
    fn work_poll_started_before_mark_does_not_replace_the_mark() {
        // Matches Node's ProbePendingWorkState.test.ts:
        // mark(100_000) -> poll(true, 99_500) -> poll(false, 99_800) stays true,
        // then poll(false, 100_000 + margin + 1) clears it.
        let mut state = ProbePendingWork::default();
        state.apply_mark_pending(feature::VMWARE, 100_000);
        state.apply_poll_outcome(feature::VMWARE, true, 99_500, None);
        state.apply_poll_outcome(feature::VMWARE, false, 99_800, None);
        assert_eq!(state.resolved().flags.get(feature::VMWARE), Some(&true));

        state.apply_poll_outcome(
            feature::VMWARE,
            false,
            100_000 + MARK_PENDING_MARGIN_MS + 1,
            None,
        );
        assert_eq!(state.resolved().flags.get(feature::VMWARE), Some(&false));
    }

    #[test]
    fn work_poll_landing_after_later_empty_poll_and_legacy_flags_still_work() {
        let mut state = ProbePendingWork::default();
        state.apply_poll_outcome(feature::VMWARE, false, 5_000, Some(60_000));
        state.apply_poll_outcome(feature::VMWARE, true, 4_000, None);
        assert_eq!(state.resolved().flags.get(feature::VMWARE), Some(&true));

        // Legacy flags-only JSON reads cleanly.
        let legacy =
            ProbePendingWork::from_json_str(r#"{"flags":{"vmware":false,"monitorTests":true}}"#)
                .unwrap_or_default()
                .resolved();
        assert_eq!(legacy.flags.get(feature::VMWARE), Some(&false));
        assert_eq!(legacy.flags.get(feature::MONITOR_TESTS), Some(&true));

        // A mark alone, with no flag entry, reads as pending.
        let mark_only =
            ProbePendingWork::from_json_str(r#"{"markedAtMs":{"packetCaptures":100000}}"#)
                .unwrap_or_default()
                .resolved();
        assert_eq!(mark_only.flags.get(feature::PACKET_CAPTURES), Some(&true));
    }

    #[tokio::test]
    async fn the_hint_is_written_under_the_probes_own_key() {
        let cache = LocalCacheBackend::new(8);
        let at = DateTime::from_timestamp_millis(1_700_000_000_000).unwrap_or_else(Utc::now);
        mark_pending_at(&cache, " AB-Probe ", feature::DISCOVERY_SCANS, at).await;
        let written = cache
            .get("probe-pending-work:ab-probe")
            .await
            .ok()
            .flatten();
        assert_eq!(
            written
                .as_deref()
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok()),
            Some(json!({
                "flags": {"discoveryScans": true},
                "markedAtMs": {"discoveryScans": 1_700_000_000_000_i64 + MARK_PENDING_MARGIN_MS},
            }))
        );
        mark_pending(&cache, "", feature::DISCOVERY_SCANS).await;
        // Exercise is_empty, with_feature_pending, and record_poll_outcome (blank & active probe)
        assert!(ProbePendingWork::default().is_empty());
        let pending_now = with_feature_pending(None, feature::MONITORS);
        assert_eq!(pending_now["flags"][feature::MONITORS], json!(true));
        record_poll_outcome(&cache, "", feature::MONITORS, false, at, None).await;
        record_poll_outcome(
            &cache,
            "ab-probe",
            feature::DISCOVERY_SCANS,
            false,
            DateTime::from_timestamp_millis(1_700_000_020_000).unwrap_or(at),
            Some(DateTime::from_timestamp_millis(1_700_000_120_000).unwrap_or(at)),
        )
        .await;
        let after_poll = cache
            .get("probe-pending-work:ab-probe")
            .await
            .ok()
            .flatten()
            .and_then(|raw| ProbePendingWork::from_json_str(&raw));
        assert!(after_poll.is_some_and(|s| !s.is_empty()));
    }
}
