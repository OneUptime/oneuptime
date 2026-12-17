//! Telling a probe that work is waiting for it (Node's `ProbePendingWorkHints.markPending`,
//! #11745, #12300): the hint `POST /alive` and `POST /probe/pending-work` answer from, so an
//! idle probe polls the feature within seconds rather than at its fallback poll.
//!
//! The hint is the one `ou_monitor::probe_extras::ProbePendingWorkHints` reads and writes (this
//! crate is below `ou-monitor`, so it writes it itself): a JSON object under
//! `probe-pending-work:<lowercase probe id>`, `{"flags": {<feature>: true|false}, "dueAtMs":
//! {<feature>: <ms>}}`, kept five minutes. Marking a feature pending sets its flag and drops
//! its due time; the probe's next poll of the feature records what it found.

use ou_cache::CacheBackend;
use serde_json::{json, Map, Value};
use std::time::Duration;

/// The hint's key prefix (`PROBE_PENDING_WORK_KEY_PREFIX`).
pub const PROBE_PENDING_WORK_KEY_PREFIX: &str = "probe-pending-work:";

/// How long a hint is kept (`PROBE_PENDING_WORK_TTL_SECONDS`).
pub const PROBE_PENDING_WORK_TTL: Duration = Duration::from_secs(5 * 60);

/// How long a write may take before it is given up (`VALKEY_OP_TIMEOUT_MS`): a hint is never
/// worth holding up the work that marks it.
const PROBE_PENDING_WORK_OP_TIMEOUT: Duration = Duration::from_millis(250);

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
}

/// The hint's key for `probe_id`.
pub fn key_for(probe_id: &str) -> String {
    format!(
        "{PROBE_PENDING_WORK_KEY_PREFIX}{}",
        probe_id.trim().to_ascii_lowercase()
    )
}

/// `hint` (the stored JSON, if any) with `feature` marked pending.
pub fn with_feature_pending(hint: Option<&str>, feature: &str) -> Value {
    let mut stored: Map<String, Value> = hint
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    let mut flags = stored
        .remove("flags")
        .and_then(|flags| flags.as_object().cloned())
        .unwrap_or_default();
    flags.insert(feature.to_string(), Value::Bool(true));
    let mut due = stored
        .remove("dueAtMs")
        .and_then(|due| due.as_object().cloned())
        .unwrap_or_default();
    due.remove(feature);
    let mut out = json!({ "flags": flags });
    if !due.is_empty() {
        out["dueAtMs"] = Value::Object(due);
    }
    out
}

/// Marks `feature` pending for `probe_id`. Never fails: a probe not told finds the work at its
/// fallback poll, so a cache that cannot be reached is only logged.
pub async fn mark_pending(cache: &dyn CacheBackend, probe_id: &str, feature: &str) {
    if probe_id.trim().is_empty() {
        return;
    }
    let key = key_for(probe_id);
    let written = tokio::time::timeout(PROBE_PENDING_WORK_OP_TIMEOUT * 4, async {
        let stored = cache.get(&key).await.ok().flatten();
        let hint = with_feature_pending(stored.as_deref(), feature);
        cache
            .set(&key, hint.to_string(), PROBE_PENDING_WORK_TTL)
            .await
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

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;

    #[test]
    fn a_feature_marked_pending_keeps_the_others_and_drops_its_due_time() {
        let stored = r#"{"flags":{"monitors":false,"discoveryScans":false},"dueAtMs":{"discoveryScans":5,"monitors":9}}"#;
        assert_eq!(
            with_feature_pending(Some(stored), feature::DISCOVERY_SCANS),
            json!({"flags": {"monitors": false, "discoveryScans": true}, "dueAtMs": {"monitors": 9}})
        );
        assert_eq!(
            with_feature_pending(None, feature::DISCOVERY_SCANS),
            json!({"flags": {"discoveryScans": true}})
        );
        assert_eq!(
            with_feature_pending(Some("not json"), feature::PACKET_CAPTURES),
            json!({"flags": {"packetCaptures": true}})
        );
    }

    #[tokio::test]
    async fn the_hint_is_written_under_the_probes_own_key() {
        let cache = LocalCacheBackend::new(8);
        mark_pending(&cache, " AB-Probe ", feature::DISCOVERY_SCANS).await;
        let written = cache
            .get("probe-pending-work:ab-probe")
            .await
            .ok()
            .flatten();
        assert_eq!(
            written
                .as_deref()
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok()),
            Some(json!({"flags": {"discoveryScans": true}}))
        );
        mark_pending(&cache, "", feature::DISCOVERY_SCANS).await;
    }
}
