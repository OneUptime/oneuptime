//! Comprehensive behavioral & coverage tests for `ou-monitor` Batch M3:
//! - `snmp_rates.rs`, `snmp_tables.rs`, `snmp_transceivers.rs`
//! - `probe_step_gate.rs`, `probe_secrets.rs`, `probe_extras.rs`
//! - `snmp_trap_routing.rs`, `network_device_walk.rs`, `network_device_stale.rs`,
//!   `network_device_hydration.rs`, `probe_flow_syslog.rs`

use crate::snmp_traps::process_snmp_trap;
use chrono::{Duration as ChronoDuration, Utc};
use ou_base_api::InMemoryAuthResolver;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::testing::{fresh_clickhouse, TestingError};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig, ClickHouseError};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::{
    CoreDomainConfig, CoreDomainState, InMemoryCoreStore, MonitorRecord, MonitorStore,
};
use ou_monitor::criteria_types::{extra_check_on, monitor_type};
use ou_monitor::evaluator::{CoreStatusWriter, PgMonitorEvaluator};
use ou_monitor::monitor_keys::KeySecrets;
use ou_monitor::network_device_hydration::{
    build_snmp_monitor_config, build_snmp_v3_auth, hydrate_network_device_monitors,
    SnmpCredentialCarrier,
};
use ou_monitor::network_device_stale::{
    classify_stale_poll, probe_backlog_in_minutes, run_stale_poll_sweep, spell_of,
    stale_after_in_minutes, step_can_say_unreachable, StalePollDevice, StalePollProbe,
    StalePollState,
};
use ou_monitor::network_device_walk::{
    build_walk_metric_points, process_network_device_poll, WalkMetricPointsInput,
};
use ou_monitor::probe_extras::{
    pending_work_feature, ProbeAliveResponse, ProbeAuthCache, ProbePendingWorkHints,
    ProbeSchedulingLaneState, ProbeSchedulingMetrics, PROBE_AUTH_KEY_REVOKED_SENTINEL,
};
use ou_monitor::probe_flow_syslog::{
    build_network_flow_v1_rows, build_probe_syslog_logs, format_ch_datetime, format_ch_datetime64,
    format_ch_retention_date, map_syslog_facility, map_syslog_severity, syslog_facility_label,
    syslog_severity_label,
};
use ou_monitor::probe_secrets::{
    calls_totp_code_function, fill_secrets_in_request_body, load_secrets_for_monitors,
    monitor_access, populate_secrets_in_monitor_steps, read_totp_secret, referenced_secret_names,
    request_body_needs_any_body_capability, secret_type, steps_reference_secrets,
    DecryptedMonitorSecret, MonitorSecretCache,
};
use ou_monitor::probe_step_gate::{
    build_step_not_run, is_capability_declared, keep_steps_from_probes_too_old, probe_capability,
    ItemForProbeKind,
};
use ou_monitor::probe_store::StoredProbe;
use ou_monitor::receiving_coverage::ReceivingCoverage;
use ou_monitor::records::MonitorRecords;
use ou_monitor::snmp_rates::{
    attach_interface_rates, attach_oid_rates, build_rate_baseline_walk_log,
};
use ou_monitor::snmp_tables::{
    materialize_table_snapshots, merge_table_snapshots, resolve_effective_tables, to_walk_requests,
    MAX_STORED_TABLE_CELLS,
};
use ou_monitor::snmp_transceivers::{classify_transceiver_health, merge_transceiver_snapshot};
use ou_monitor::snmp_trap_routing::{
    build_snmp_trap_log_row, canonicalize_ip_or_host, enrich_trap_interface_name,
    filter_by_context_name, find_unmatched_trap_home, lookup_device_tiers_by_probe_and_source,
    lookup_device_tiers_by_project_and_source, parse_other_addresses, select_trap_devices,
    strip_trap_signers, DeviceTiers, TrapCandidateDevice,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

// ============================================================================
// 1. SNMP rates, tables, transceivers, step gate, secrets, extras (pure + async local)
// ============================================================================

#[tokio::test]
async fn snmp_rates_tables_transceivers_step_gate_secrets_and_extras() -> TestResult {
    let now = Utc::now();
    let prev_at = now - ChronoDuration::seconds(10);

    // --- snmp_rates ---
    let prev_walk = json!({
        "monitoredAt": prev_at.to_rfc3339(),
        "snmpResponse": {
            "interfaces": [
                {
                    "index": 1,
                    "inOctets": 1000,
                    "outOctets": 2000,
                    "inErrors": 1,
                    "outErrors": 2,
                    "fibreChannel": { "counters": { "crcErrors": 10, "bbCreditZero": 5 } }
                },
                {
                    "index": 2,
                    "inOctets": 5000,
                    "outOctets": 5000,
                    "inErrors": 2,
                    "outErrors": 3
                }
            ]
        },
        "oidCounters": {
            "readAt": prev_at.to_rfc3339(),
            "values": {
                "1.3.6.1.2.1.2.2.1.10.1": 1000.0,
                "1.3.6.1.2.1.2.2.1.16.1": 5000.0
            }
        }
    });

    let mut curr_snmp = json!({
        "interfaces": [
            {
                "index": 1,
                "inOctets": 2000,
                "outOctets": 4000,
                "speedInBitsPerSecond": 100_000,
                "fibreChannel": { "counters": { "crcErrors": 20, "bbCreditZero": 15 } }
            },
            {
                "index": 2,
                "inOctets": 4000, // counter wrap -> ignored
                "outOctets": 6000,
                "speed": 100_000,
                "inErrors": 7,
                "outErrors": 8
            },
            { "index": 99, "inOctets": 100 } // unmatched index
        ],
        "oidResponses": [
            { "oid": ".1.3.6.1.2.1.2.2.1.10.1", "type": "Counter64", "value": "1500", "ratePerSecond": 99999.0 },
            { "oid": "1.3.6.1.2.1.2.2.1.16.1", "type": "Counter32", "value": 4000 }, // wrapped -> no rate
            { "oid": "1.3.6.1.2.1.1.1.0", "type": "OctetString", "value": "Linux" }
        ]
    });

    attach_interface_rates(&mut curr_snmp, Some(&prev_walk), now);
    attach_oid_rates(&mut curr_snmp, Some(&prev_walk), now);
    assert_eq!(curr_snmp["interfaces"][0]["inBitsPerSecond"], json!(800.0));
    assert_eq!(
        curr_snmp["interfaces"][0]["outBitsPerSecond"],
        json!(1600.0)
    );
    assert_eq!(curr_snmp["interfaces"][0]["utilizationPercent"], json!(1.6));
    assert_eq!(curr_snmp["interfaces"][0]["errorsPerSecond"], json!(1.0));
    assert_eq!(curr_snmp["interfaces"][1]["errorsPerSecond"], json!(1.0));
    assert_eq!(curr_snmp["oidResponses"][0]["ratePerSecond"], json!(50.0));
    assert!(curr_snmp["oidResponses"][1].get("ratePerSecond").is_none());

    // Baseline walk log does not regress over a newer timestamp
    let baseline = build_rate_baseline_walk_log(&curr_snmp, Some(&prev_walk), now);
    assert!(baseline
        .pointer("/oidCounters/values/1.3.6.1.2.1.2.2.1.10.1")
        .is_some());
    let older_baseline = build_rate_baseline_walk_log(&curr_snmp, Some(&baseline), prev_at);
    assert_eq!(older_baseline["monitoredAt"], baseline["monitoredAt"]);
    // Zero/negative elapsed ignored cleanly
    let mut noop_snmp = curr_snmp.clone();
    attach_interface_rates(&mut noop_snmp, Some(&baseline), prev_at);
    attach_oid_rates(&mut noop_snmp, Some(&baseline), prev_at);

    // --- snmp_tables ---
    let defs = vec![
        json!({
            "key": "psu",
            "name": "Power Supplies",
            "maxRows": 64,
            "columns": [
                { "oid": ".1.2.3.1", "isRowLabel": true },
                { "oid": "1.2.3.2", "valueLabels": { "1": "ok", "2": "failed" }, "healthyValues": ["ok"] },
                { "oid": "1.2.3.3", "scale": 0.1, "offset": -5.0 }
            ]
        }),
        json!({
            "key": "fans",
            "columns": [{ "oid": "1.2.4.1" }]
        }),
        json!({ "key": "empty_cols", "columns": [] }),
    ];
    let walk_reqs = to_walk_requests(&defs);
    assert_eq!(walk_reqs.len(), 2);
    assert_eq!(walk_reqs[0]["maxRows"], json!(64));

    let raw_resp = json!({
        "tableResults": [
            {
                "key": "psu",
                "entries": [
                    { "oid": "1.2.3.1.1", "value": "PSU-A" },
                    { "oid": "1.2.3.2.1", "value": 1 },
                    { "oid": "1.2.3.3.1", "value": 550 }
                ]
            },
            {
                "key": "fans",
                "failureCause": "timeout",
                "rows": []
            }
        ]
    });
    let snaps = materialize_table_snapshots(&defs, &raw_resp);
    assert_eq!(snaps.len(), 2);
    assert_eq!(snaps[0]["rows"][0]["label"], json!("PSU-A"));
    assert_eq!(
        snaps[0]["rows"][0]["cells"]["1.2.3.2"]["isHealthy"],
        json!(true)
    );
    assert_eq!(
        snaps[0]["rows"][0]["cells"]["1.2.3.3"]["numeric"],
        json!(50.0)
    );

    let prev_snap = json!([{
        "key": "fans",
        "rows": [{ "index": "1", "label": "Fan-1", "cells": { "1.2.4.1": { "raw": "3000" } } }]
    }]);
    let merged = merge_table_snapshots(&snaps, Some(&prev_snap));
    // Failed table "fans" preserved its previous row!
    assert_eq!(merged[1]["rows"].as_array().map(Vec::len), Some(1));
    // Test MAX_STORED_TABLE_CELLS truncation guard
    let big_rows: Vec<Value> = (0..(MAX_STORED_TABLE_CELLS / 2 + 5))
        .map(|i| json!({ "index": i.to_string(), "cells": { "a": 1, "b": 2, "c": 3 } }))
        .collect();
    let capped = merge_table_snapshots(&[json!({ "key": "big", "rows": big_rows })], None);
    assert!(capped[0]["rows"].as_array().map(Vec::len).unwrap_or(0) < big_rows.len());

    // --- snmp_transceivers ---
    assert_eq!(
        classify_transceiver_health(&serde_json::Map::new(), Some(false)),
        "portDisabled"
    );
    assert_eq!(
        classify_transceiver_health(&serde_json::Map::new(), Some(true)),
        "notJudged"
    );
    // A4-T7-04: nested `thresholds` object + legacy flat fallback + active `faults` -> "alarm".
    let nested_warn_optic = json!({
        "measurements": {
            "temperature": {
                "thresholds": { "highAlarm": 80.0, "highWarning": 70.0 },
                "readings": [{ "value": 72.0 }]
            },
            "voltage": { "readings": [{ "value": 3.3 }] }
        }
    });
    assert_eq!(
        classify_transceiver_health(
            nested_warn_optic
                .as_object()
                .unwrap_or(&serde_json::Map::new()),
            Some(true)
        ),
        "warning"
    );
    let flat_alarm_optic = json!({
        "measurements": {
            "rxPower": { "lowAlarm": -15.0, "readings": [{ "value": -18.0 }] }
        }
    });
    assert_eq!(
        classify_transceiver_health(
            flat_alarm_optic
                .as_object()
                .unwrap_or(&serde_json::Map::new()),
            Some(true)
        ),
        "alarm"
    );
    let fault_optic = json!({
        "faults": ["rxLossOfSignal"],
        "measurements": {
            "rxPower": {
                "thresholds": { "highAlarm": 2.0, "lowAlarm": -15.0 },
                "readings": [{ "value": -4.0 }]
            }
        }
    });
    assert_eq!(
        classify_transceiver_health(
            fault_optic.as_object().unwrap_or(&serde_json::Map::new()),
            Some(true)
        ),
        "alarm"
    );
    // Admin-down port stays portDisabled even with active fault flags.
    assert_eq!(
        classify_transceiver_health(
            fault_optic.as_object().unwrap_or(&serde_json::Map::new()),
            Some(false)
        ),
        "portDisabled"
    );

    let today_str = now.date_naive().format("%Y-%m-%d").to_string();
    let old_day_str = (now - ChronoDuration::days(45))
        .date_naive()
        .format("%Y-%m-%d")
        .to_string();
    let prev_tx = json!([
        {
            "interfaceIndex": 1,
            "interfaceName": "Te1/1",
            "rxPowerHistory": [
                { "date": old_day_str, "avgDbm": -3.0, "sampleCount": 1 },
                { "date": today_str, "avgDbm": -4.0, "sampleCount": 1 }
            ]
        },
        {
            "interfaceIndex": 2,
            "interfaceName": "Te1/2",
            "missingPolls": 2,
            "health": "Healthy"
        },
        {
            "interfaceIndex": 3,
            "interfaceName": "Te1/3",
            "missingPolls": 1,
            "health": "Healthy"
        }
    ]);
    let mut tx_snmp = json!({
        "interfaces": [
            { "index": 1, "name": "Te1/1", "alias": "WAN", "adminStatus": "up" },
            { "index": 2, "name": "Te1/2", "isAdministrativelyUp": true },
            { "index": 3, "name": "Te1/3", "isAdministrativelyUp": false }
        ],
        "transceiverResults": [
            {
                "interfaceIndex": 1,
                "measurements": {
                    "rxPower": {
                        "thresholds": { "highAlarm": 2.0, "lowAlarm": -15.0 },
                        "readings": [{ "value": -6.0 }]
                    }
                }
            }
        ]
    });
    let merged_tx = merge_transceiver_snapshot(&mut tx_snmp, Some(&prev_tx), now);
    assert_eq!(merged_tx[0]["health"], json!("healthy"));
    // Legacy array migrated to canonical `{ firstDay, dailyAverageDbm, lastDaySamples }` object,
    // pruning days older than 30 days and folding today's second reading into the running average.
    assert_eq!(merged_tx[0]["rxPowerHistory"]["firstDay"], json!(today_str));
    assert_eq!(
        merged_tx[0]["rxPowerHistory"]["dailyAverageDbm"],
        json!([-5.0])
    );
    assert_eq!(merged_tx[0]["rxPowerHistory"]["lastDaySamples"], json!(2));
    assert_eq!(merged_tx[1]["health"], json!("notDetected"));
    assert_eq!(merged_tx[2]["health"], json!("portDisabled"));

    // A4-T7-03: materialize_table_snapshots reads SnmpTableResultRow.values (wire format from ou-probe).
    let probe_table_resp = json!({
        "tableResults": [{
            "key": "psu",
            "rows": [{
                "index": "1",
                "values": {
                    "1.3.6.1.4.1.9.9.13.1.5.1.2": "PSU-Alpha",
                    "1.3.6.1.4.1.9.9.13.1.5.1.3": 3
                }
            }]
        }]
    });
    let probe_table_defs = vec![json!({
        "key": "psu",
        "name": "Power Supplies",
        "columns": [
            { "oid": "1.3.6.1.4.1.9.9.13.1.5.1.2", "name": "Name", "isRowLabel": true },
            { "oid": "1.3.6.1.4.1.9.9.13.1.5.1.3", "name": "State", "healthyValues": ["1"] }
        ]
    })];
    let probe_snaps = materialize_table_snapshots(&probe_table_defs, &probe_table_resp);
    assert_eq!(probe_snaps.len(), 1);
    assert_eq!(probe_snaps[0]["rows"][0]["label"], json!("PSU-Alpha"));
    assert_eq!(
        probe_snaps[0]["rows"][0]["cells"]["1.3.6.1.4.1.9.9.13.1.5.1.3"]["isHealthy"],
        json!(false)
    );
    // Walk failed preserves previous state untouched
    let mut tx_fail = json!({ "transceiverWalkFailure": "timeout" });
    let preserved = merge_transceiver_snapshot(&mut tx_fail, Some(&prev_tx), now);
    assert_eq!(preserved.as_array().map(Vec::len), Some(3));

    // --- probe_step_gate ---
    assert!(is_capability_declared(
        &json!({ "probeCapabilities": [probe_capability::TOTP_CODES] }),
        probe_capability::TOTP_CODES
    ));
    let synth_not_run = build_step_not_run(
        Some("Synthetic Monitor"),
        &json!({ "id": "s1", "browserTypes": ["Chromium", "Firefox"], "screenSizeTypes": ["Desktop"] }),
        "m1",
        "p1",
        "pr1",
        now,
        "too old",
    );
    assert_eq!(
        synth_not_run["syntheticMonitorResponse"]
            .as_array()
            .map(Vec::len),
        Some(2)
    );
    let cc_not_run = build_step_not_run(
        Some("Custom JavaScript Code"),
        &json!({ "id": "s1" }),
        "m1",
        "p1",
        "pr1",
        now,
        "too old",
    );
    assert_eq!(
        cc_not_run["customCodeMonitorResponse"]["scriptError"],
        json!("too old")
    );
    let gated = keep_steps_from_probes_too_old(
        vec![json!({
            "_id": "m1", "projectId": "p1", "monitorType": "API",
            "monitorSteps": { "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [
                { "_type": "MonitorStep", "value": { "id": "s-arr", "requestBody": "[1,2,3]" } }
            ] } }
        })],
        "pr1",
        &json!({ "probeCapabilities": [] }),
        ItemForProbeKind::MonitorTest,
        now,
    );
    assert!(gated.items.is_empty());
    assert_eq!(gated.withheld_reports.len(), 1);
    assert_eq!(gated.withheld_reports[0].job_type, "monitor-test");

    // --- probe_secrets ---
    let totp_json = read_totp_secret(
        r#"{"secret":"JBSWY3DPEHPK3PXP","algorithm":"SHA-512","digits":8,"period":60}"#,
    );
    assert!(totp_json.is_some());
    assert!(!format!("{totp_json:?}").contains("JBSWY3DPEHPK3PXP"));
    assert!(read_totp_secret(
        r#"{"secret":"JBSWY3DPEHPK3PXP","algorithm":"MD5","digits":6,"period":30}"#
    )
    .is_none());
    assert!(read_totp_secret(
        r#"{"secret":"JBSWY3DPEHPK3PXP","algorithm":"SHA1","digits":7,"period":30}"#
    )
    .is_none());
    assert!(read_totp_secret(
        r#"{"secret":"JBSWY3DPEHPK3PXP","algorithm":"SHA1","digits":6,"period":0}"#
    )
    .is_none());

    assert!(calls_totp_code_function("const x = getTotpCode ('Mfa');"));
    assert!(!calls_totp_code_function("mygetTotpCode('Mfa')"));
    assert_eq!(
        referenced_secret_names("{{monitorSecrets.A}} {{monitorSecrets.A}} {{other}}"),
        vec!["A"]
    );
    assert!(request_body_needs_any_body_capability(
        Some("plain text"),
        Some("Text")
    ));
    assert!(request_body_needs_any_body_capability(Some("[1, 2]"), None));
    assert!(!request_body_needs_any_body_capability(
        Some(r#"{"a":1}"#),
        None
    ));
    assert!(request_body_needs_any_body_capability(
        Some("not-json"),
        None
    ));

    // JSON5 comments, escaped quotes, single quotes, unquoted placeholders, Text format
    let mut vals = BTreeMap::new();
    vals.insert("K".to_string(), "a'b\"c\nd".to_string());
    let mut filled = HashSet::new();
    let json5_body = "// line {{monitorSecrets.K}}\n/* block {{monitorSecrets.K}} */\n{'s': '\\\"{{monitorSecrets.K}}', raw: {{monitorSecrets.K}}}";
    let rendered = fill_secrets_in_request_body(json5_body, &vals, None, &mut filled);
    assert!(rendered.contains("// line {{monitorSecrets.K}}"));
    assert!(rendered.contains("/* block {{monitorSecrets.K}} */"));
    assert!(rendered.contains("\\'"));
    let text_rendered = fill_secrets_in_request_body(
        "hello {{monitorSecrets.K}}",
        &vals,
        Some("Text"),
        &mut filled,
    );
    assert!(text_rendered.contains("a'b\"c\nd"));

    let sec_list = vec![
        DecryptedMonitorSecret {
            id: Uuid::new_v4(),
            project_id: Uuid::new_v4(),
            name: "Tok".to_string(),
            secret_value: "val-123".to_string(),
            secret_type: secret_type::TEXT.to_string(),
            monitor_access: monitor_access::ALL_MONITORS.to_string(),
        },
        DecryptedMonitorSecret {
            id: Uuid::new_v4(),
            project_id: Uuid::new_v4(),
            name: "Otp".to_string(),
            secret_value: "JBSWY3DPEHPK3PXP".to_string(),
            secret_type: secret_type::TOTP.to_string(),
            monitor_access: monitor_access::ALL_MONITORS.to_string(),
        },
    ];
    assert!(!format!("{:?}", sec_list[0]).contains("val-123"));

    for (mtype, step_val) in [
        (
            "Website",
            json!({ "monitorDestination": "https://ex.com?t={{monitorSecrets.Tok}}", "tlsClientKey": "{{monitorSecrets.Tok}}" }),
        ),
        (
            "Port",
            json!({ "monitorDestination": "{{monitorSecrets.Tok}}" }),
        ),
        (
            "Synthetic Monitor",
            json!({ "customCode": "const a = {{monitorSecrets}}; const c = getTotpCode('Otp');" }),
        ),
        (
            "Network Device",
            json!({ "snmpMonitor": { "communityString": "{{monitorSecrets.Tok}}", "snmpV3Auth": { "authKey": "{{monitorSecrets.Tok}}", "privKey": "{{monitorSecrets.Tok}}" } } }),
        ),
        (
            "DNS",
            json!({ "dnsMonitor": { "hostname": "{{monitorSecrets.Tok}}", "queryName": "{{monitorSecrets.Tok}}" } }),
        ),
        (
            "Domain",
            json!({ "domainMonitor": { "domainName": "{{monitorSecrets.Tok}}" } }),
        ),
        (
            "DNSSEC",
            json!({ "dnssecMonitor": { "domainName": "{{monitorSecrets.Tok}}" } }),
        ),
        (
            "SQL Query",
            json!({ "sqlMonitor": { "password": "{{monitorSecrets.Tok}}", "query": "SELECT '{{monitorSecrets.Tok}}'" } }),
        ),
        (
            "Database",
            json!({ "databaseMonitor": { "password": "{{monitorSecrets.Tok}}" } }),
        ),
        (
            "External Status Page",
            json!({ "externalStatusPageMonitor": { "statusPageUrl": "https://st/{{monitorSecrets.Tok}}" } }),
        ),
        (
            "OtherType",
            json!({ "monitorDestination": "{{monitorSecrets.Tok}}" }),
        ),
    ] {
        let mut steps = json!({
            "_type": "MonitorSteps",
            "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": step_val }] }
        });
        assert!(steps_reference_secrets(&steps));
        populate_secrets_in_monitor_steps(&mut steps, Some(mtype), &sec_list, true);
        let s = &steps["value"]["monitorStepsInstanceArray"][0]["value"];
        assert!(
            s.to_string().contains("val-123"),
            "secret not populated for {mtype}"
        );
    }

    let secret_cache = MonitorSecretCache::new();
    secret_cache.invalidate_project(Uuid::new_v4());
    secret_cache.clear();

    // --- probe_extras: ProbeAuthCache, ProbePendingWorkHints, ProbeAliveResponse, ProbeSchedulingMetrics ---
    let shared_cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1024));
    let auth_cache = ProbeAuthCache::new(Some(Arc::clone(&shared_cache)));
    let _ = format!("{auth_cache:?}");
    let stored_probe = StoredProbe {
        id: Uuid::new_v4().to_string(),
        project_id: Some(Uuid::new_v4().to_string()),
        name: "P1".to_string(),
        description: None,
        is_global_probe: false,
        last_alive: None,
    };
    auth_cache.put_verified(&stored_probe, "probe-key-1").await;
    assert!(auth_cache
        .get_verified(&stored_probe.id, "probe-key-1")
        .await
        .is_some());
    assert!(auth_cache
        .get_verified(&stored_probe.id, "wrong-key")
        .await
        .is_none());
    auth_cache.clear_local();
    // Shared cache L2 hit repopulates L1
    assert!(auth_cache
        .get_verified(&stored_probe.id, "probe-key-1")
        .await
        .is_some());
    // Revoke writes sentinel and blocks subsequent put_verified
    auth_cache.revoke(&stored_probe.id).await;
    auth_cache.put_verified(&stored_probe, "probe-key-1").await;
    assert!(auth_cache
        .get_verified(&stored_probe.id, "probe-key-1")
        .await
        .is_none());
    auth_cache.clear_local();
    // L2 revoked sentinel returns None
    assert!(auth_cache
        .get_verified(&stored_probe.id, "probe-key-1")
        .await
        .is_none());
    let _ = PROBE_AUTH_KEY_REVOKED_SENTINEL;

    // Pending work hints: local-only & shared-backed
    let local_hints = ProbePendingWorkHints::default();
    let _ = format!("{local_hints:?}");
    let p1 = Uuid::new_v4().to_string();
    local_hints
        .mark_pending(&p1, pending_work_feature::MONITORS)
        .await;
    assert!(local_hints.get_hints(&p1).await.is_some());
    local_hints
        .record_poll_outcome(
            &p1,
            pending_work_feature::MONITORS,
            false,
            Some(now + ChronoDuration::seconds(5)),
            Some(now + ChronoDuration::minutes(1)),
        )
        .await;
    assert!(local_hints.get_hints_fresh(&p1).await.is_some());

    let shared_hints = ProbePendingWorkHints::new(Some(Arc::clone(&shared_cache)));
    shared_hints
        .mark_pending(&p1, pending_work_feature::VMWARE)
        .await;
    assert!(shared_hints.get_hints_fresh(&p1).await.is_some());
    assert!(shared_hints.get_hints(&p1).await.is_some());
    shared_hints
        .record_poll_outcome(&p1, pending_work_feature::VMWARE, true, Some(now), None)
        .await;

    let alive_resp = ProbeAliveResponse {
        pending_work: Some(BTreeMap::from([("monitors".to_string(), true)])),
        pending_work_due_at_ms: Some(BTreeMap::from([(
            "monitors".to_string(),
            now.timestamp_millis(),
        )])),
        raised_log_level: Some("DEBUG".to_string()),
        self_monitoring: Some(json!({ "enabled": true })),
    };
    let alive_json = alive_resp.to_json_value();
    assert_eq!(alive_json["raisedLogLevel"], json!("DEBUG"));

    let sched = ProbeSchedulingMetrics::new("replica-1").with_publisher(Arc::clone(&shared_cache));
    let _ = format!("{sched:?}");
    assert_eq!(sched.replica(), "replica-1");
    sched.observe(Arc::new(|_lane| ProbeSchedulingLaneState {
        running: 2,
        waiting: 1,
        max_concurrent_requests: 10,
    }));
    assert_eq!(sched.lane_state("monitors").running, 2);
    sched.record_slot_wait("monitors", 12.5);
    sched.record_refusal("monitors", true);
    sched.record_refusal("monitors", false);
    sched.record_reconnect_asked("monitors");
    let snap = sched.snapshot(now);
    assert_eq!(snap.replica, "replica-1");

    // --- snmp_trap_routing pure helpers ---
    assert_eq!(canonicalize_ip_or_host("[::ffff:10.0.0.1]"), "10.0.0.1");
    assert_eq!(canonicalize_ip_or_host("2001:0db8::1"), "2001:db8::1");
    assert_eq!(
        parse_other_addresses(Some("10.0.0.2, 10.0.0.3; host.local")),
        vec!["10.0.0.2", "10.0.0.3", "host.local"]
    );
    let dev_a = TrapCandidateDevice {
        id: Uuid::new_v4(),
        project_id: Uuid::new_v4(),
        name: "Sw-A".to_string(),
        hostname: "10.0.0.1".to_string(),
        other_addresses: None,
        snmp_v3_context_name: Some("ctx1".to_string()),
        snmp_engine_id: Some("0x80:00:1f:88:01".to_string()),
        vendor: Some("Cisco".to_string()),
        sys_object_id: None,
        sys_descr: None,
    };
    let dev_b = TrapCandidateDevice {
        id: Uuid::new_v4(),
        project_id: dev_a.project_id,
        name: "Sw-B".to_string(),
        hostname: "10.0.0.1".to_string(),
        other_addresses: None,
        snmp_v3_context_name: None,
        snmp_engine_id: Some("80001f8802".to_string()),
        vendor: None,
        sys_object_id: None,
        sys_descr: None,
    };
    assert!(!dev_a.vendor_text().is_empty());
    let tiers = DeviceTiers {
        by_hostname: vec![dev_a.clone(), dev_b.clone()],
        by_other_address: vec![],
        by_dns: vec![],
    };
    assert!(!tiers.is_empty());
    assert_eq!(filter_by_context_name(&tiers.by_hostname, "ctx1").len(), 1);
    assert_eq!(
        filter_by_context_name(&tiers.by_hostname, "unknown_ctx").len(),
        1
    ); // falls back to empty context dev_b
       // Authenticated v3 narrowing by signedBy.projectIds + engineId + signedBy.deviceIds
    let v3_trap = json!({
        "version": "3",
        "securityLevel": "authPriv",
        "engineId": "80001F8801",
        "signedBy": {
            "projectIds": [dev_a.project_id.to_string()],
            "deviceIds": [dev_a.id.to_string()]
        },
        "trapOid": "1.3.6.1.6.3.1.1.5.3",
        "securityName": "admin\x07user",
        "contextName": "ctx1",
        "varbinds": [{ "oid": "1.2.3", "value": "down" }]
    });
    let chosen = select_trap_devices(&tiers, &v3_trap);
    assert_eq!(chosen.len(), 1);
    assert_eq!(chosen[0].id, dev_a.id);
    assert!(strip_trap_signers(&v3_trap).get("signedBy").is_none());
    let mut ctrl_trap = v3_trap.clone();
    ctrl_trap["contextName"] = json!("ctx\x01");
    let log_row = build_snmp_trap_log_row(
        dev_a.project_id,
        Uuid::new_v4(),
        Some(&dev_a),
        &ctrl_trap,
        now,
    );
    assert_eq!(log_row.attributes["snmpTrap.contextName"], "ctx?");

    // --- network_device_stale pure classification (all 7 reason branches) ---
    let mut base_dev = StalePollDevice {
        id: Uuid::new_v4(),
        project_id: Uuid::new_v4(),
        name: "Core-1".to_string(),
        hostname: Some("10.1.1.1".to_string()),
        probe_id: Some(Uuid::new_v4()),
        polling_interval_in_minutes: Some(5),
        last_polled_at: Some(now - ChronoDuration::minutes(30)),
        created_at: now - ChronoDuration::days(1),
    };
    assert_eq!(stale_after_in_minutes(Some(1)), 10);
    assert_eq!(stale_after_in_minutes(Some(5)), 15);
    assert_eq!(spell_of(None), "gone");
    let cutoff = now - ChronoDuration::minutes(15);
    let backlog_cutoff = Some(now - ChronoDuration::minutes(40));
    let behind_probe = StalePollProbe {
        id: base_dev.probe_id.unwrap_or_else(Uuid::new_v4),
        name: "P-Behind".to_string(),
        connection_status: Some("connected".to_string()),
        last_alive: Some(now),
        device_polls_late_since: Some(now - ChronoDuration::minutes(20)),
        device_polls_last_late_at: Some(now),
        device_polls_last_late_due_at: Some(now - ChronoDuration::minutes(20)),
    };
    assert!(probe_backlog_in_minutes(&behind_probe).is_some());
    // WaitingForProbe
    assert_eq!(
        classify_stale_poll(&base_dev, Some(&behind_probe), now, cutoff, backlog_cutoff).state,
        StalePollState::WaitingForProbe
    );
    // Stale beyond backlog
    assert_eq!(
        classify_stale_poll(
            &base_dev,
            Some(&behind_probe),
            now,
            cutoff,
            Some(now - ChronoDuration::minutes(20))
        )
        .state,
        StalePollState::Stale
    );
    // Disconnected probe with & without last_alive
    let disc_probe = StalePollProbe {
        connection_status: Some("disconnected".to_string()),
        ..behind_probe.clone()
    };
    assert!(
        classify_stale_poll(&base_dev, Some(&disc_probe), now, cutoff, None)
            .reason
            .is_some_and(|r| r.contains("last alive"))
    );
    let disc_no_alive = StalePollProbe {
        last_alive: None,
        ..disc_probe
    };
    assert!(
        classify_stale_poll(&base_dev, Some(&disc_no_alive), now, cutoff, None)
            .reason
            .is_some_and(|r| r.contains("disconnected"))
    );
    // Connected normal probe & missing probe record
    let ok_probe = StalePollProbe {
        device_polls_late_since: None,
        ..behind_probe
    };
    assert!(
        classify_stale_poll(&base_dev, Some(&ok_probe), now, cutoff, None)
            .reason
            .is_some()
    );
    assert!(classify_stale_poll(&base_dev, None, now, cutoff, None)
        .reason
        .is_some());
    // Empty hostname & no probe_id
    base_dev.hostname = Some("  ".to_string());
    assert!(classify_stale_poll(&base_dev, None, now, cutoff, None)
        .reason
        .is_some_and(|r| r.contains("no hostname")));
    base_dev.probe_id = None;
    assert!(classify_stale_poll(&base_dev, None, now, cutoff, None)
        .reason
        .is_some_and(|r| r.contains("No probe")));
    // OnTime
    base_dev.last_polled_at = Some(now);
    assert_eq!(
        classify_stale_poll(&base_dev, None, now, cutoff, None).state,
        StalePollState::OnTime
    );
    assert!(step_can_say_unreachable(&json!({
        "monitorCriteria": { "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [{
            "_type": "MonitorCriteriaInstance", "value": { "filters": [{ "checkOn": extra_check_on::SNMP_IS_ONLINE, "filterType": "False" }] }
        }] } }
    })));

    // --- network_device_hydration pure helpers ---
    let v3_carrier = SnmpCredentialCarrier {
        snmp_version: Some("V3".to_string()),
        snmp_port: Some(161),
        snmp_v3_security_level: Some("authPriv".to_string()),
        snmp_v3_username: Some("netops".to_string()),
        snmp_v3_auth_protocol: Some("SHA256".to_string()),
        snmp_v3_auth_key: Some("auth-secret".to_string()),
        snmp_v3_priv_protocol: Some("AES".to_string()),
        snmp_v3_priv_key: Some("priv-secret".to_string()),
        ..SnmpCredentialCarrier::default()
    };
    assert!(v3_carrier.has_usable_credentials());
    assert!(!format!("{v3_carrier:?}").contains("auth-secret"));
    assert!(build_snmp_v3_auth(&v3_carrier).is_some());
    assert!(
        build_snmp_monitor_config("10.0.0.1", &v3_carrier, Vec::new(), true, Some("vrf-a"))
            .is_object()
    );

    // --- probe_flow_syslog pure helpers ---
    for sev in 0..=8u8 {
        let _ = map_syslog_severity(sev);
        let _ = syslog_severity_label(u16::from(sev));
    }
    for fac in 0..=25u8 {
        let _ = map_syslog_facility(fac);
        let _ = syslog_facility_label(u16::from(fac));
    }
    let _ = (
        format_ch_datetime(now),
        format_ch_datetime64(now),
        format_ch_retention_date(now, 7),
    );

    Ok(())
}

// ============================================================================
// 2. Live PG + ClickHouse: network_device_walk, snmp_trap_routing, stale sweep,
//    hydration, secrets loader, flow & syslog builders
// ============================================================================

struct TestCh {
    _clustered: Option<ou_testkit::TestClickHouseDatabase>,
    standalone: Option<(ClickHouseClient, String)>,
    client: ClickHouseClient,
}

impl TestCh {
    async fn open() -> Result<Option<Self>, Box<dyn Error + Send + Sync>> {
        match fresh_clickhouse().await {
            Ok(Some((guard, client))) => Ok(Some(Self {
                _clustered: Some(guard),
                standalone: None,
                client,
            })),
            Ok(None) => Ok(None),
            Err(TestingError::ClickHouse(ClickHouseError::Schema(msg)))
                if msg.contains("no cluster named") =>
            {
                let Ok(url) = std::env::var("OU_TEST_CLICKHOUSE_URL") else {
                    return Ok(None);
                };
                if url.trim().is_empty() {
                    return Ok(None);
                }
                let admin = ClickHouseClient::new(ClickHouseConfig::new(url.clone()))?;
                let db = format!("ou_cov_m3_{}", Uuid::new_v4().simple());
                admin
                    .execute(&format!("CREATE DATABASE IF NOT EXISTS {db}"))
                    .await?;
                let mut cfg = ClickHouseConfig::new(url);
                cfg.database = db.clone();
                let client = ClickHouseClient::new(cfg)?;
                for ddl in [
                    "CREATE TABLE MetricItemV3 (
                        _id String, createdAt DateTime, projectId String, primaryEntityId String,
                        primaryEntityType LowCardinality(Nullable(String)), name String,
                        metricPointType LowCardinality(Nullable(String)),
                        time DateTime64(9), timeUnixNano UInt64,
                        attributes Map(String, String), monitorStepId String,
                        value Nullable(Float64), retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, name, time)",
                    "CREATE TABLE LogItemV3 (
                        _id String, createdAt DateTime, projectId String, serviceId String,
                        time DateTime64(9), timeUnixNano UInt64,
                        severityText String, severityNumber Int32, body String,
                        attributes Map(String, String), attributeKeys Array(String),
                        retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, time)",
                ] {
                    client.execute(ddl).await?;
                }
                Ok(Some(Self {
                    _clustered: None,
                    standalone: Some((admin, db)),
                    client,
                }))
            }
            Err(e) => Err(Box::new(e)),
        }
    }
}

impl Drop for TestCh {
    fn drop(&mut self) {
        if let Some((admin, db)) = self.standalone.take() {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = admin
                        .execute(&format!("DROP DATABASE IF EXISTS {db}"))
                        .await;
                });
            }
        }
    }
}

#[tokio::test]
async fn snmp_walk_traps_stale_hydration_secrets_and_flows_live_pg_ch() -> TestResult {
    let Some((_pg_guard, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some(ch) = TestCh::open().await? else {
        return Ok(());
    };
    let now = Utc::now();

    let project_id = Uuid::new_v4();
    let op_id = Uuid::new_v4();
    let down_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt") VALUES ($1, 1, 'CovM3', $2, NOW(), NOW())"#)
        .bind(project_id)
        .bind(format!("covm3-{}", project_id.simple()))
        .execute(&pool)
        .await?;
    for (sid, name, is_op, is_off, prio) in [
        (op_id, "Operational", true, false, 1i16),
        (down_id, "Offline", false, true, 2i16),
    ] {
        sqlx::query(r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "isOfflineState", "priority", "createdAt", "updatedAt") VALUES ($1, 1, $2, $3, $4, '#00ff00', $5, $6, $7, NOW(), NOW())"#)
            .bind(sid).bind(project_id).bind(name).bind(format!("{}-{}", name.to_lowercase(), sid.simple()))
            .bind(is_op).bind(is_off).bind(prio)
            .execute(&pool).await?;
    }

    let probe_id = Uuid::new_v4();
    let global_probe_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Probe" ("_id", "version", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe", "connectionStatus", "lastAlive", "createdAt", "updatedAt") VALUES ($1, 1, $2, 'P-Proj', $3, $4, '1.0.0', false, 'connected', NOW(), NOW(), NOW()), ($5, 1, NULL, 'P-Glob', $6, $7, '1.0.0', true, 'connected', NOW(), NOW(), NOW())"#)
        .bind(probe_id).bind(project_id).bind(format!("pp-{}", probe_id.simple())).bind(Uuid::new_v4().to_string())
        .bind(global_probe_id).bind(format!("pg-{}", global_probe_id.simple())).bind(Uuid::new_v4().to_string())
        .execute(&pool).await?;

    // OID template + Site + CredentialProfile + NetworkDevice + NetworkInterface
    let tpl_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "NetworkDeviceOidTemplate" ("_id", "version", "projectId", "name", "slug", "tables", "createdAt", "updatedAt") VALUES ($1, 1, $2, 'Tpl', $3, $4, NOW(), NOW())"#)
        .bind(tpl_id).bind(project_id).bind(format!("tpl-{}", tpl_id.simple()))
        .bind(json!([{ "key": "psu", "columns": [{ "oid": "1.2.3.1", "isRowLabel": true }] }]))
        .execute(&pool).await?;

    let eff_tables = resolve_effective_tables(
        &pool,
        project_id,
        Some(tpl_id),
        Some(&json!([{ "key": "psu", "columns": [{ "oid": "1.2.3.9" }] }])),
    )
    .await;
    assert_eq!(eff_tables.len(), 1);

    let dev_id = Uuid::new_v4();
    let gone_dev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" (
               "_id", "version", "projectId", "probeId", "name", "slug", "hostname", "otherAddresses",
               "oidTemplateId", "snmpVersion", "snmpCommunityString", "pollingIntervalInMinutes",
               "isPollingEnabled", "lastPolledAt", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'Switch-1', $4, '10.10.10.1', '10.10.10.2', $5, 'v2c', 'public-ro', 5, true, $6, NOW(), NOW())"#,
    )
    .bind(dev_id)
    .bind(project_id)
    .bind(probe_id)
    .bind(format!("sw1-{}", dev_id.simple()))
    .bind(tpl_id)
    .bind(now - ChronoDuration::minutes(30))
    .execute(&pool)
    .await?;

    let mon_id = Uuid::new_v4();
    let mon_steps = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": {
            "id": "s-nd",
            "networkDeviceId": dev_id.to_string(),
            "monitorCriteria": { "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [{
                "_type": "MonitorCriteriaInstance", "value": {
                    "id": "c-off", "name": "Offline", "changeMonitorStatus": true, "monitorStatusId": down_id.to_string(),
                    "filters": [{ "checkOn": extra_check_on::SNMP_IS_ONLINE, "filterType": "False" }]
                }
            }] } }
        } }] }
    });
    sqlx::query(r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "createdAt", "updatedAt") VALUES ($1, 1, $2, 'ND-Mon', $3, $4, $5, $6, NOW(), NOW())"#)
        .bind(mon_id).bind(project_id).bind(format!("ndm-{}", mon_id.simple()))
        .bind(monitor_type::NETWORK_DEVICE).bind(op_id).bind(&mon_steps)
        .execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "MonitorNetworkDevice" ("_id", "version", "projectId", "monitorId", "networkDeviceId")
           VALUES ($1, 1, $2, $3, $4), ($5, 1, $2, $3, $6)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(mon_id)
    .bind(dev_id)
    .bind(Uuid::new_v4())
    .bind(gone_dev_id)
    .execute(&pool)
    .await?;

    // Hydrate network device monitor steps
    let key_secrets = KeySecrets::new("cov-m3-secret", None);
    let mut items_to_hydrate = vec![json!({
        "_id": mon_id.to_string(),
        "projectId": project_id.to_string(),
        "monitorType": monitor_type::NETWORK_DEVICE,
        "monitorSteps": mon_steps
    })];
    hydrate_network_device_monitors(&pool, &key_secrets, &mut items_to_hydrate).await?;

    // Load monitor secrets (All Monitors + Specific Monitors + Monitors With Labels)
    let label_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "createdAt", "updatedAt") VALUES ($1, 1, $2, 'Prod', $3, '#0000ff', NOW(), NOW())"#)
        .bind(label_id).bind(project_id).bind(format!("prod-{}", label_id.simple()))
        .execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
        .bind(mon_id)
        .bind(label_id)
        .execute(&pool)
        .await?;
    let sec_all = Uuid::new_v4();
    let sec_spec = Uuid::new_v4();
    let sec_lbl = Uuid::new_v4();
    for (sid, name, access) in [
        (sec_all, "S_ALL", monitor_access::ALL_MONITORS),
        (sec_spec, "S_SPEC", monitor_access::SPECIFIC_MONITORS),
        (sec_lbl, "S_LBL", monitor_access::MONITORS_WITH_LABELS),
    ] {
        sqlx::query(r#"INSERT INTO "MonitorSecret" ("_id", "version", "projectId", "name", "secretValue", "secretType", "monitorAccess", "createdAt", "updatedAt") VALUES ($1, 1, $2, $3, 'plain-val', 'Text', $4, NOW(), NOW())"#)
            .bind(sid).bind(project_id).bind(name).bind(access)
            .execute(&pool).await?;
    }
    sqlx::query(
        r#"INSERT INTO "MonitorSecretMonitor" ("monitorSecretId", "monitorId") VALUES ($1, $2)"#,
    )
    .bind(sec_spec)
    .bind(mon_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorSecretLabel" ("monitorSecretId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(sec_lbl)
    .bind(label_id)
    .execute(&pool)
    .await?;
    let sec_cache = MonitorSecretCache::new();
    let loaded = load_secrets_for_monitors(
        &pool,
        &key_secrets,
        Some(&sec_cache),
        &[mon_id],
        Some(project_id),
    )
    .await?;
    assert_eq!(loaded.get(&mon_id).map(Vec::len), Some(3));
    // Cached second hit
    let loaded2 = load_secrets_for_monitors(
        &pool,
        &key_secrets,
        Some(&sec_cache),
        &[mon_id],
        Some(project_id),
    )
    .await?;
    assert_eq!(loaded2.get(&mon_id).map(Vec::len), Some(3));

    // Setup PgMonitorEvaluator
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let core_store = Arc::new(InMemoryCoreStore::new());
    core_store
        .upsert_monitor(MonitorRecord {
            id: mon_id.to_string(),
            project_id: project_id.to_string(),
            name: "ND-Mon".to_string(),
            monitor_type: monitor_type::NETWORK_DEVICE.to_string(),
            current_monitor_status_id: op_id.to_string(),
            is_active: true,
            is_monitoring_off: false,
            ..MonitorRecord::default()
        })
        .await?;
    let core = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        Arc::new(InMemoryAuthResolver::new("covm3-jwt")),
        core_store,
    ));
    let evaluator = PgMonitorEvaluator::new(
        pool.clone(),
        Arc::new(CoreStatusWriter::new(core)),
        MonitorRecords::new(pool.clone(), service, &EnvSource::new()),
        Arc::new(LocalCacheBackend::new(1024)),
    );

    // Run stale poll sweep (hits stale device + gone device, then deduplicates on pass 2)
    let cov = ReceivingCoverage::new(pool.clone());
    let dedupe_cache = LocalCacheBackend::new(1024);
    let sweep1 =
        run_stale_poll_sweep(&pool, &evaluator, &cov, Some(&dedupe_cache), now, 30).await?;
    assert!(sweep1.devices_checked >= 1);
    assert!(sweep1.monitors_evaluated >= 1);
    let sweep2 =
        run_stale_poll_sweep(&pool, &evaluator, &cov, Some(&dedupe_cache), now, 30).await?;
    assert!(sweep2.deduplicated >= 1);

    // Process full network device walk (interfaces + unmonitored pruning + tables + transceivers + CH metrics)
    let walk_report = json!({
        "networkDeviceId": dev_id.to_string(),
        "pollMode": "snmp",
        "pingResponse": { "isOnline": true, "avgRttMs": 4.2, "packetLossPercent": 0.0 },
        "snmpResponse": {
            "isOnline": true,
            "responseTimeInMs": 15.0,
            "systemInfo": {
                "sysDescr": "Cisco IOS XE 17.9",
                "sysObjectId": "1.3.6.1.4.1.9.1.1",
                "sysName": "sw-1.corp",
                "sysLocation": "Rack-A"
            },
            "interfaces": [
                {
                    "index": 1, "name": "Gi0/1", "alias": "Uplink",
                    "adminStatus": "up", "operStatus": "up",
                    "macAddress": "aa-bb-cc-dd-ee-ff",
                    "inOctets": 10000, "outOctets": 20000, "speed": 1_000_000_000,
                    "utilizationPercent": 12.0, "errorsPerSecond": 0.0,
                    "fibreChannel": { "ratesPerSecond": { "crcErrors": 0.0 } }
                },
                {
                    "index": 2, "name": "Gi0/2", "isAdministrativelyUp": true, "isOperationallyUp": false,
                    "macAddress": "00:00:00:00:00:00"
                }
            ],
            "oidResponses": [{ "oid": "1.3.6.1.2.1.1.3.0", "type": "Counter32", "value": 12345 }],
            "tableResults": [{ "key": "psu", "rows": [{ "index": "1", "cells": { "1.2.3.1": "PSU-1" } }] }],
            "transceiverResults": [{ "interfaceIndex": 1, "measurements": { "rxPower": { "highAlarm": 2.0, "lowAlarm": -15.0, "readings": [{ "value": -5.0 }] } } }],
            "lldpNeighbors": [{ "localPort": "Gi0/1", "remoteChassisId": "aa:bb:cc:dd:ee:01", "remoteSystemName": "core-sw" }],
            "cdpNeighbors": [{ "localPort": "Gi0/1", "deviceId": "core-sw" }]
        }
    });
    let walk_res = process_network_device_poll(
        &pool,
        Some(&ch.client),
        &evaluator,
        probe_id,
        walk_report.clone(),
        now,
        None,
    )
    .await?;
    assert!(walk_res.inventory_updated);
    assert!(walk_res.interfaces_upserted >= 2);
    assert!(walk_res.metric_points_written > 0);
    // No hardware table names the maker, but the object identifier does.
    let vendor: Option<String> =
        sqlx::query_scalar(r#"SELECT "vendor" FROM "NetworkDevice" WHERE "_id" = $1"#)
            .bind(dev_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(vendor.as_deref(), Some("Cisco"));
    // Out-of-order older poll skipped
    let ooo_res = process_network_device_poll(
        &pool,
        None,
        &evaluator,
        probe_id,
        walk_report.clone(),
        now - ChronoDuration::minutes(5),
        None,
    )
    .await?;
    assert!(ooo_res.skipped_out_of_order);
    let _pts = build_walk_metric_points(&WalkMetricPointsInput {
        project_id,
        device_id: dev_id,
        device_name: "Switch-1",
        probe_id,
        is_online: true,
        report: &walk_report,
        time: now,
        retention_days: 7,
    });

    // 3-tier trap lookup + interface enrichment (linkDown + RMON) + unmatched trap home + process_snmp_trap
    let t_probe = lookup_device_tiers_by_probe_and_source(&pool, probe_id, "10.10.10.2").await?;
    assert_eq!(t_probe.by_other_address.len(), 1);
    let t_proj = lookup_device_tiers_by_project_and_source(&pool, project_id, "10.10.10.1").await?;
    assert_eq!(t_proj.by_hostname.len(), 1);

    let mut link_trap = json!({
        "sourceIpAddress": "10.10.10.1",
        "trapOid": "1.3.6.1.6.3.1.1.5.3",
        "varbinds": [{ "oid": "1.3.6.1.2.1.2.2.1.1.1", "value": 1 }]
    });
    enrich_trap_interface_name(&pool, dev_id, &mut link_trap).await;
    assert_eq!(link_trap["interfaceName"], json!("Gi0/1"));

    let mut rmon_trap = json!({
        "trapOid": "1.3.6.1.2.1.16.0.1",
        "varbinds": [{ "oid": "1.3.6.1.2.1.16.3.1.1.3.1", "value": "1.3.6.1.2.1.2.2.1.14.1" }]
    });
    enrich_trap_interface_name(&pool, dev_id, &mut rmon_trap).await;
    assert_eq!(rmon_trap["interfaceName"], json!("Gi0/1"));

    assert_eq!(
        find_unmatched_trap_home(&pool, probe_id, &json!({})).await?,
        Some(project_id)
    );
    assert_eq!(
        find_unmatched_trap_home(
            &pool,
            global_probe_id,
            &json!({ "signedBy": { "projectIds": [project_id.to_string()] } }),
        )
        .await?,
        None
    );

    let trap_proc =
        process_snmp_trap(&pool, Some(&ch.client), &evaluator, probe_id, link_trap).await?;
    assert_eq!(trap_proc.matched_device_ids, vec![dev_id]);

    // Flows & Syslog builders (project probe + global probe with billing enabled for is_non_public_ip)
    let flow_inputs = [
        json!({
            "exporterIpAddress": "10.10.10.1",
            "sourceIpAddress": "192.168.1.5",
            "destinationIpAddress": "8.8.8.8",
            "sourcePort": 54321,
            "destinationPort": 443,
            "protocolNumber": 6,
            "octets": 1024,
            "packets": 10,
            "samplingRate": 1,
            "flowStartAt": (now + ChronoDuration::hours(2)).to_rfc3339(),
            "flowEndAt": (now + ChronoDuration::hours(1)).to_rfc3339()
        }),
        json!({
            "exporterIpAddress": "198.51.100.99",
            "sourceIpAddress": "fe80::1",
            "destinationIpAddress": "2001:4860:4860::8888",
            "octets": 512,
            "packets": 4
        }),
    ];
    let flows = build_network_flow_v1_rows(
        &pool,
        probe_id,
        Some(project_id),
        &flow_inputs,
        Some(&json!({ "192.168.1.5": "workstation-1", "fe80::1": "link-local-host" })),
        now,
        false,
    )
    .await;
    assert_eq!(flows.len(), 2);
    let global_flows = build_network_flow_v1_rows(
        &pool,
        probe_id,
        None,
        &flow_inputs,
        Some(&json!({ "192.168.1.5": "workstation-1", "fe80::1": "link-local-host" })),
        now,
        true,
    )
    .await;
    assert_eq!(global_flows.len(), 1);

    let syslogs = build_probe_syslog_logs(
        &pool,
        probe_id,
        Some(project_id),
        &[json!({
            "sourceIpAddress": "10.10.10.1",
            "facility": 16,
            "severity": 6,
            "message": "BGP neighbor down",
            "hostname": "sw-1",
            "appName": "bgpd",
            "raw": "<134>1 2026-06-15T12:00:00Z sw-1 bgpd 100 - - BGP neighbor down",
            "receivedAt": now.to_rfc3339()
        })],
        now,
    )
    .await;
    assert_eq!(syslogs.len(), 1);

    Ok(())
}
