use super::probe_status::*;
use super::template_sync::*;
use super::*;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::CacheBackend;
use serde_json::json;

use ou_cache::LocalCacheBackend;

#[tokio::test]
async fn probe_downtime_grace_suppresses_disconnects_after_missed_tick_and_respects_cooldown() {
    let cache = LocalCacheBackend::new(64);
    // First tick after restart/downtime finds no ticked-recently key -> starts grace and returns false.
    assert!(!can_mark_probes_disconnected_in_cache(&cache, 180).await);
    // Immediate next tick while grace key is still alive -> stays false.
    assert!(!can_mark_probes_disconnected_in_cache(&cache, 180).await);
    // Once grace expires (remove grace key, keep ticked-recently) -> disconnects allowed.
    let _ = cache
        .delete(&format!("{PROBE_GRACE_NAMESPACE}-disconnect-grace"))
        .await;
    assert!(can_mark_probes_disconnected_in_cache(&cache, 180).await);
    // If another tick gap happens inside cooldown -> cooldown blocks restarting grace so
    // disconnects still proceed instead of suppressing detection forever.
    let _ = cache
        .delete(&format!("{PROBE_GRACE_NAMESPACE}-ticked-recently"))
        .await;
    assert!(can_mark_probes_disconnected_in_cache(&cache, 180).await);
}

#[test]
fn receiving_silence_cutoff_walks_past_outage_and_reconnect_grace() {
    let base = DateTime::parse_from_rfc3339("2026-04-15T12:00:00Z")
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());
    // No ledger rows -> plain 3 minutes ago.
    assert_eq!(
        compute_receiving_silence_cutoff_from_periods(&[], &[], 3, base),
        base - ChronoDuration::minutes(3)
    );
    // Outage from 11:45 to 11:57 (12 min down), resumed at 11:57 -> 2 min reconnect grace
    // (11:57..11:59), only 1 min of receiving time since (11:59..12:00), so cutoff must walk
    // back across the outage to 11:43!
    let periods = vec![
        (
            base - ChronoDuration::minutes(60),
            base - ChronoDuration::minutes(15),
        ),
        (base - ChronoDuration::minutes(3), base),
    ];
    let cutoff = compute_receiving_silence_cutoff_from_periods(&periods, &[], 3, base);
    assert_eq!(cutoff, base - ChronoDuration::minutes(17));
}

#[test]
fn worker_template_step_sync_preserves_targets_and_do_not_sync_fields() {
    // 1. Network Device monitor keeps its own networkDeviceId.
    let tpl_nd = json!({
        "monitorStepsInstanceArray": [{
            "id": "step-1",
            "networkDeviceMonitor": { "networkDeviceId": "tpl-dev", "snmpVersion": "v3" }
        }]
    });
    let cur_nd = json!({
        "monitorStepsInstanceArray": [{
            "id": "step-1",
            "networkDeviceMonitor": { "networkDeviceId": "real-router-9", "snmpVersion": "v2c" }
        }]
    });
    let synced_nd = worker_build_synced_steps("Network Device", &tpl_nd, Some(&cur_nd), None)
        .unwrap_or_default();
    assert_eq!(
        synced_nd["monitorStepsInstanceArray"][0]["networkDeviceMonitor"]["networkDeviceId"],
        "real-router-9"
    );
    assert_eq!(
        synced_nd["monitorStepsInstanceArray"][0]["networkDeviceMonitor"]["snmpVersion"],
        "v3"
    );

    // 2. Device-provisioned Website monitor keeps device host while taking template path/port.
    let tpl_web = json!({
        "monitorStepsInstanceArray": [{
            "id": "step-1",
            "monitorDestination": { "_type": "URL", "value": "https://device:8443/health?token={{monitorSecrets.ApiKey}}" }
        }]
    });
    let cur_web = json!({
        "monitorStepsInstanceArray": [{
            "id": "step-1",
            "monitorDestination": { "_type": "URL", "value": "http://10.0.5.9/old" }
        }]
    });
    let synced_web =
        worker_build_synced_steps("Website", &tpl_web, Some(&cur_web), Some("dev-123"))
            .unwrap_or_default();
    assert_eq!(
        synced_web["monitorStepsInstanceArray"][0]["monitorDestination"]["value"],
        "https://10.0.5.9:8443/health?token={{monitorSecrets.ApiKey}}"
    );

    // 3. Custom fields overlay keeps monitor values where template has blanks and keeps false/0.
    let overlaid = worker_overlay_custom_fields(
        Some(&json!({ "ci": "SRV-42", "vendor": "Old", "flag": true })),
        Some(&json!({ "ci": "  ", "vendor": "Cisco", "flag": false, "retries": 0, "tags": [] })),
    )
    .unwrap_or_default();
    assert_eq!(overlaid["ci"], "SRV-42");
    assert_eq!(overlaid["vendor"], "Cisco");
    assert_eq!(overlaid["flag"], false);
    assert_eq!(overlaid["retries"], 0);
    assert!(overlaid.get("tags").is_none());

    // 4. Clearing criteria keeps destination intact and removes all criteria instances.
    let with_criteria = json!({
        "monitorStepsInstanceArray": [{
            "id": "s1",
            "monitorDestination": "10.1.2.3",
            "monitorCriteria": {
                "monitorCriteriaInstanceArray": [{
                    "id": "crit-1",
                    "incidents": [{ "id": "inc-tpl-1", "autoResolveIncident": true }]
                }]
            }
        }]
    });
    let cleared = worker_clear_monitor_criteria(&with_criteria);
    assert_eq!(
        cleared["monitorStepsInstanceArray"][0]["monitorDestination"],
        "10.1.2.3"
    );
    assert_eq!(
        cleared["monitorStepsInstanceArray"][0]["monitorCriteria"]["monitorCriteriaInstanceArray"],
        json!([])
    );
    let (rem_inc, _rem_alert) =
        worker_extract_removed_auto_resolve(Some(&with_criteria), Some(&cleared));
    assert_eq!(rem_inc.get("crit-1"), Some(&vec!["inc-tpl-1".to_string()]));
}
