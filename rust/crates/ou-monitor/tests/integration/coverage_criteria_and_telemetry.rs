//! Comprehensive behavioral & coverage tests for `ou-monitor` Batch M2:
//! - `criteria/types/{mod,infra_and_network,telemetry}.rs`
//! - `criteria/{per_series,async_eval}.rs`
//! - `telemetry_monitor/{mod,queries,metric_queries,extra_monitors}.rs`

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_base_api::{
    AuthResolver, InMemoryAuthResolver, PgAuthResolver, PgAuthSettings, SubscriptionPlan,
};
use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_crypto::{decrypt_strict, ENCRYPTED_VALUE_PREFIX};
use ou_db_ch::testing::{fresh_clickhouse, TestingError};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig, ClickHouseError};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::{
    CoreDomainConfig, CoreDomainState, InMemoryCoreStore, MonitorRecord, MonitorStore,
};
use ou_jobs::PgJobQueue;
use ou_monitor::criteria::{
    filter_type, judge_step_async, AsyncJudgeContext, JudgedMonitor, NotJudged,
};
use ou_monitor::criteria_types::{
    compute_disk_usage_percent, extra_check_on, extra_filter_type, find_disk_metric,
    is_infrastructure_monitor_type, is_telemetry_monitor_type, judge_extended_filter, monitor_type,
    normalize_disk_path, normalize_snmp_oid, to_agent_disk_path,
};
use ou_monitor::evaluator::{CoreStatusWriter, PgMonitorEvaluator};
use ou_monitor::history::{
    CriteriaInEffect, MonitorSeriesReader, MonitorStepSeriesScope, SeriesSample, WindowAggregate,
    CRITERIA_FILTER_KEY_ATTRIBUTE, CRITERIA_FILTER_MATCH_METRIC_NAME,
};
use ou_monitor::ingest_jobs::IngestJob;
use ou_monitor::monitor_keys::{KeySecrets, MonitorKeys};
use ou_monitor::probe_flow_syslog::{
    format_ch_datetime, format_ch_datetime64, format_ch_retention_date,
};
use ou_monitor::receiving_coverage::ReceivingCoverage;
use ou_monitor::records::MonitorRecords;
use ou_monitor::telemetry_monitor::{
    build_workflow_trigger_email, normalize_probe_ids, register_probe_status_monitor_executor,
    register_server_monitor_executor, register_telemetry_monitor_executor,
    should_process_server_monitor, step_lookback_seconds, unwrap_server_monitor_payload,
    CheckServerOnlineStatusExecutor, IncomingEmailIngestJob, ProbeStatusMonitorEvaluator,
    ProbeStatusMonitorSweepExecutor, ServerMonitorIngestJob, TelemetryMonitorEvaluationJob,
    TelemetryMonitorEvaluator, TelemetryMonitorSweepExecutor,
};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobKind, JobSpec};
use ou_workers::cron::{WorkerJobContext, WorkerJobHandler};
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use ou_workers::PgQueueBackend;
use ou_workflow::{PgRunQueue, WorkflowQuotaCache};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::error::Error;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

fn filter(check_on: &str, ft: &str, val: Value) -> Map<String, Value> {
    obj(json!({ "checkOn": check_on, "filterType": ft, "value": val }))
}

fn judge_ext(
    mtype: &str,
    now: DateTime<Utc>,
    resp: &Value,
    f: &Map<String, Value>,
) -> Option<String> {
    judge_extended_filter(
        JudgedMonitor {
            monitor_type: mtype,
            now,
        },
        resp,
        f,
    )
    .ok()
    .flatten()
    .map(|found| found.to_string())
}

// ============================================================================
// 1. Criteria types: Custom JS, Synthetic, DNS, DNSSEC, NTP, Domain, SQL, DB, ExtStatus
// ============================================================================

#[test]
fn criteria_types_probed_monitors_exhaustive() {
    let now = DateTime::parse_from_rfc3339("2026-06-15T12:00:00Z")
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());

    // Helper predicate checks.
    assert!(is_infrastructure_monitor_type(monitor_type::KUBERNETES));
    assert!(!is_infrastructure_monitor_type(monitor_type::LOGS));
    assert!(is_telemetry_monitor_type(monitor_type::LLM));
    assert!(!is_telemetry_monitor_type(monitor_type::DNS));

    // Unsupported monitor type -> NotJudged.
    let err = judge_extended_filter(
        JudgedMonitor {
            monitor_type: "Manual",
            now,
        },
        &json!({}),
        &filter("Is Online", filter_type::TRUE, Value::Null),
    );
    assert!(matches!(err, Err(NotJudged(_))));

    // --- Custom JavaScript Code ---
    let cc_resp = json!({
        "isOnline": true,
        "isTimeout": true,
        "customCodeMonitorResponse": {
            "executionTimeInMs": 145.5,
            "scriptError": "ReferenceError: boom",
            "result": {
                "status": "degraded",
                "metrics": [{ "score": 92.5, "ok": true }],
                "deepOnly": { "leaf": "found-me" }
            }
        }
    });
    assert!(judge_ext(
        monitor_type::CUSTOM_JS_CODE,
        now,
        &cc_resp,
        &filter("Is Online", filter_type::TRUE, Value::Null)
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::CUSTOM_JS_CODE,
        now,
        &cc_resp,
        &filter("Is Request Timeout", filter_type::TRUE, Value::Null)
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::CUSTOM_JS_CODE,
        now,
        &cc_resp,
        &filter(
            extra_check_on::EXECUTION_TIME,
            filter_type::GREATER_THAN,
            json!(100)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::CUSTOM_JS_CODE,
        now,
        &cc_resp,
        &filter(
            extra_check_on::ERROR,
            extra_filter_type::IS_NOT_EMPTY,
            Value::Null
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::CUSTOM_JS_CODE,
        now,
        &cc_resp,
        &filter(
            extra_check_on::ERROR,
            extra_filter_type::STARTS_WITH,
            json!("Reference")
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::CUSTOM_JS_CODE,
        now,
        &cc_resp,
        &filter(
            extra_check_on::ERROR,
            extra_filter_type::ENDS_WITH,
            json!("boom")
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::CUSTOM_JS_CODE,
        now,
        &cc_resp,
        &filter(
            extra_check_on::ERROR,
            filter_type::NOT_CONTAINS,
            json!("timeout")
        )
    )
    .is_some());
    // Empty expected on Contains returns None.
    assert!(judge_ext(
        monitor_type::CUSTOM_JS_CODE,
        now,
        &cc_resp,
        &filter(extra_check_on::ERROR, filter_type::CONTAINS, json!(""))
    )
    .is_none());

    // Result value with dotted+bracketed path: numeric, bool, string, deep_find fallback, empty.
    let f_score = obj(json!({
        "checkOn": extra_check_on::RESULT_VALUE,
        "filterType": filter_type::GREATER_THAN_OR_EQUAL_TO,
        "value": "92.5",
        "customCodeMonitorOptions": { "resultValuePath": "metrics[0].score" }
    }));
    assert!(
        judge_ext(monitor_type::CUSTOM_JS_CODE, now, &cc_resp, &f_score)
            .is_some_and(|m| m.contains("metrics[0].score"))
    );

    let f_bool = obj(json!({
        "checkOn": extra_check_on::RESULT_VALUE,
        "filterType": filter_type::TRUE,
        "customCodeMonitorOptions": { "resultValuePath": "metrics[0].ok" }
    }));
    assert!(judge_ext(monitor_type::CUSTOM_JS_CODE, now, &cc_resp, &f_bool).is_some());

    let f_deep = obj(json!({
        "checkOn": extra_check_on::RESULT_VALUE,
        "filterType": filter_type::EQUAL_TO,
        "value": "found-me",
        "customCodeMonitorOptions": { "resultValuePath": "deepOnly.leaf" }
    }));
    assert!(judge_ext(monitor_type::CUSTOM_JS_CODE, now, &cc_resp, &f_deep).is_some());

    let f_missing = obj(json!({
        "checkOn": extra_check_on::RESULT_VALUE,
        "filterType": extra_filter_type::IS_EMPTY,
        "customCodeMonitorOptions": { "resultValuePath": "missing..path" }
    }));
    assert!(judge_ext(monitor_type::CUSTOM_JS_CODE, now, &cc_resp, &f_missing).is_some());
    assert!(judge_ext(
        monitor_type::CUSTOM_JS_CODE,
        now,
        &json!({ "customCodeMonitorResponse": {} }),
        &obj(json!({
            "checkOn": extra_check_on::RESULT_VALUE,
            "filterType": extra_filter_type::IS_EMPTY,
            "customCodeMonitorOptions": { "resultValuePath": "anything" }
        }))
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::CUSTOM_JS_CODE,
        now,
        &cc_resp,
        &filter("Unknown Check", filter_type::TRUE, Value::Null)
    )
    .is_none());

    // --- Synthetic Monitor (array + object + fallback) ---
    let synth_arr = json!({
        "isOnline": false,
        "isTimeout": true,
        "syntheticMonitorResponse": [
            { "browserType": "Chromium", "screenSizeType": "Desktop", "executionTimeInMS": 250.0, "result": 42 },
            { "browserType": "Firefox", "screenSizeType": "Mobile", "executionTimeInMS": 800.0 }
        ]
    });
    assert!(judge_ext(
        monitor_type::SYNTHETIC_MONITOR,
        now,
        &synth_arr,
        &filter("Is Online", filter_type::FALSE, Value::Null)
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::SYNTHETIC_MONITOR,
        now,
        &synth_arr,
        &filter(
            extra_check_on::SCREEN_SIZE_TYPE,
            filter_type::EQUAL_TO,
            json!("Mobile")
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::SYNTHETIC_MONITOR,
        now,
        &synth_arr,
        &filter(
            extra_check_on::BROWSER_TYPE,
            filter_type::EQUAL_TO,
            json!("Firefox")
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::SYNTHETIC_MONITOR,
        now,
        &json!({ "syntheticMonitorResponse": { "browserType": "Webkit", "screenSizeType": "Tablet" } }),
        &filter(extra_check_on::BROWSER_TYPE, filter_type::CONTAINS, json!("kit"))
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::SYNTHETIC_MONITOR,
        now,
        &json!({ "browserType": "Chrome" }),
        &filter(
            extra_check_on::BROWSER_TYPE,
            filter_type::EQUAL_TO,
            json!("Safari")
        )
    )
    .is_none());

    // --- DNS ---
    let dns_resp = json!({
        "isOnline": true,
        "isTimeout": false,
        "responseTimeInMs": 42.0,
        "dnsResponse": {
            "isOnline": true,
            "responseTimeInMs": 18.0,
            "isDnssecValid": true,
            "records": [
                { "type": "A", "value": "93.184.216.34" },
                { "type": "TXT", "value": "120" },
                "raw-string-record"
            ]
        }
    });
    assert!(judge_ext(
        monitor_type::DNS,
        now,
        &dns_resp,
        &filter(
            extra_check_on::DNS_IS_ONLINE,
            filter_type::TRUE,
            Value::Null
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::DNS,
        now,
        &dns_resp,
        &filter("Is Request Timeout", filter_type::FALSE, Value::Null)
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::DNS,
        now,
        &dns_resp,
        &filter(
            extra_check_on::DNS_RESPONSE_TIME,
            filter_type::LESS_THAN,
            json!(50)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::DNS,
        now,
        &dns_resp,
        &filter(
            extra_check_on::DNS_RECORD_EXISTS,
            filter_type::TRUE,
            Value::Null
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::DNS,
        now,
        &dns_resp,
        &filter(
            extra_check_on::DNSSEC_IS_VALID,
            filter_type::TRUE,
            Value::Null
        )
    )
    .is_some());
    // Numeric record match with type
    assert!(judge_ext(
        monitor_type::DNS,
        now,
        &dns_resp,
        &filter(
            extra_check_on::DNS_RECORD_VALUE,
            filter_type::GREATER_THAN,
            json!(100)
        )
    )
    .is_some_and(|m| m.contains("DNS record (TXT)")));
    // String record match with type & without type
    assert!(judge_ext(
        monitor_type::DNS,
        now,
        &dns_resp,
        &filter(
            extra_check_on::DNS_RECORD_VALUE,
            filter_type::CONTAINS,
            json!("raw-string")
        )
    )
    .is_some());
    // Empty records -> None
    assert!(judge_ext(
        monitor_type::DNS,
        now,
        &json!({ "dnsResponse": { "records": [] } }),
        &filter(
            extra_check_on::DNS_RECORD_VALUE,
            filter_type::CONTAINS,
            json!("x")
        )
    )
    .is_none());
    assert!(judge_ext(
        monitor_type::DNS,
        now,
        &dns_resp,
        &filter("Unknown", filter_type::TRUE, Value::Null)
    )
    .is_none());

    // --- DNSSEC (true & false branches for every checkOn) ---
    let dnssec_ok = json!({
        "isOnline": true,
        "dnssecResponse": {
            "domainName": "example.com",
            "isChainValid": true,
            "dnskeys": [{ "keyTag": 1234 }],
            "isParentDsPresent": true,
            "resolverConsensusAd": true,
            "isNameserverConsistent": true,
            "daysUntilSignatureExpiry": 14.0
        }
    });
    let dnssec_bad = json!({
        "isOnline": false,
        "dnssecResponse": {
            "domainName": "broken.example",
            "isChainValid": false,
            "dnskeys": [],
            "isParentDsPresent": false,
            "resolverConsensusAd": false,
            "isNameserverConsistent": false,
            "daysUntilSignatureExpiry": 2.0
        }
    });
    for co in [
        "Is Online",
        extra_check_on::DNSSEC_CHAIN_VALID,
        extra_check_on::DNSSEC_DNSKEY_EXISTS,
        extra_check_on::DNSSEC_DS_EXISTS,
        extra_check_on::DNSSEC_RESOLVER_CONSENSUS,
        extra_check_on::DNSSEC_NAMESERVER_CONSISTENT,
    ] {
        assert!(judge_ext(
            monitor_type::DNSSEC,
            now,
            &dnssec_ok,
            &filter(co, filter_type::TRUE, Value::Null)
        )
        .is_some());
        assert!(judge_ext(
            monitor_type::DNSSEC,
            now,
            &dnssec_ok,
            &filter(co, filter_type::FALSE, Value::Null)
        )
        .is_none());
        assert!(judge_ext(
            monitor_type::DNSSEC,
            now,
            &dnssec_bad,
            &filter(co, filter_type::FALSE, Value::Null)
        )
        .is_some());
        assert!(judge_ext(
            monitor_type::DNSSEC,
            now,
            &dnssec_bad,
            &filter(co, filter_type::TRUE, Value::Null)
        )
        .is_none());
    }
    assert!(judge_ext(
        monitor_type::DNSSEC,
        now,
        &dnssec_bad,
        &filter(
            extra_check_on::DNSSEC_SIGNATURE_EXPIRES_IN_DAYS,
            filter_type::LESS_THAN_OR_EQUAL_TO,
            json!(5)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::DNSSEC,
        now,
        &dnssec_ok,
        &filter("Unknown", filter_type::TRUE, Value::Null)
    )
    .is_none());

    // --- NTP (answered + kiss-o'-death stratum 0 -> 16 + unanswered gating) ---
    let ntp_ok = json!({
        "ntpResponse": {
            "isOnline": true,
            "isSynchronized": true,
            "stratum": 0,
            "clockOffsetInMs": -25.4,
            "responseTimeInMs": 12.0,
            "rootDispersionInMs": 5.5
        }
    });
    let ntp_down = json!({
        "ntpResponse": {
            "isOnline": false,
            "isSynchronized": false,
            "stratum": 2,
            "clockOffsetInMs": 100.0,
            "responseTimeInMs": 100.0,
            "rootDispersionInMs": 50.0
        }
    });
    assert!(judge_ext(
        monitor_type::NTP,
        now,
        &ntp_ok,
        &filter(
            extra_check_on::NTP_IS_ONLINE,
            filter_type::TRUE,
            Value::Null
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::NTP,
        now,
        &ntp_ok,
        &filter(
            extra_check_on::NTP_IS_SYNCHRONIZED,
            filter_type::TRUE,
            Value::Null
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::NTP,
        now,
        &ntp_ok,
        &filter(
            extra_check_on::NTP_STRATUM,
            filter_type::EQUAL_TO,
            json!(16)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::NTP,
        now,
        &ntp_ok,
        &filter(
            extra_check_on::NTP_CLOCK_OFFSET,
            filter_type::GREATER_THAN,
            json!(20)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::NTP,
        now,
        &ntp_ok,
        &filter(
            extra_check_on::NTP_RESPONSE_TIME,
            filter_type::LESS_THAN,
            json!(20)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::NTP,
        now,
        &ntp_ok,
        &filter(
            extra_check_on::NTP_ROOT_DISPERSION,
            filter_type::GREATER_THAN,
            json!(5)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::NTP,
        now,
        &ntp_ok,
        &filter("Unknown", filter_type::TRUE, Value::Null)
    )
    .is_none());
    // When unanswered, all secondary NTP checks return None.
    for co in [
        extra_check_on::NTP_IS_SYNCHRONIZED,
        extra_check_on::NTP_STRATUM,
        extra_check_on::NTP_CLOCK_OFFSET,
        extra_check_on::NTP_RESPONSE_TIME,
        extra_check_on::NTP_ROOT_DISPERSION,
    ] {
        assert!(judge_ext(
            monitor_type::NTP,
            now,
            &ntp_down,
            &filter(co, filter_type::GREATER_THAN, json!(0))
        )
        .is_none());
    }

    // --- Domain (date_at variants + all checkOns) ---
    for date_str in [
        "Mon, 20 Jul 2026 00:00:00 +0000",
        "2026-07-20 00:00:00 UTC",
        "2026-07-20T00:00:00 GMT",
        "20-Jul-2026 00:00:00",
        "2026-07-20",
        "20-Jul-2026",
        "2026.07.20",
        "2026/07/20",
    ] {
        let dom = json!({ "domainResponse": { "expiresDate": date_str } });
        assert!(
            judge_ext(
                monitor_type::DOMAIN,
                now,
                &dom,
                &filter(
                    extra_check_on::DOMAIN_EXPIRES_DAYS_IN,
                    filter_type::GREATER_THAN,
                    json!(10)
                )
            )
            .is_some(),
            "failed to parse domain date {date_str}"
        );
    }
    assert!(judge_ext(
        monitor_type::DOMAIN,
        now,
        &json!({ "domainResponse": { "expiresDate": "   " } }),
        &filter(
            extra_check_on::DOMAIN_EXPIRES_DAYS_IN,
            filter_type::LESS_THAN,
            json!(100)
        )
    )
    .is_none());
    assert!(judge_ext(
        monitor_type::DOMAIN,
        now,
        &json!({ "domainResponse": { "expiresDate": "not-a-date" } }),
        &filter(
            extra_check_on::DOMAIN_EXPIRES_DAYS_IN,
            filter_type::LESS_THAN,
            json!(100)
        )
    )
    .is_none());

    let dom_full = json!({
        "isOnline": true,
        "isTimeout": false,
        "domainResponse": {
            "expiresDate": "2026-01-01T00:00:00Z",
            "registrar": "Cloudflare, Inc.",
            "nameServers": ["ns1.cloudflare.com", "ns2.cloudflare.com"],
            "domainStatus": ["clientTransferProhibited", "ok"]
        }
    });
    assert!(judge_ext(
        monitor_type::DOMAIN,
        now,
        &dom_full,
        &filter("Is Online", filter_type::TRUE, Value::Null)
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::DOMAIN,
        now,
        &dom_full,
        &filter("Is Request Timeout", filter_type::FALSE, Value::Null)
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::DOMAIN,
        now,
        &dom_full,
        &filter(
            extra_check_on::DOMAIN_IS_EXPIRED,
            filter_type::TRUE,
            Value::Null
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::DOMAIN,
        now,
        &json!({ "domainResponse": { "isExpired": true } }),
        &filter(
            extra_check_on::DOMAIN_IS_EXPIRED,
            filter_type::TRUE,
            Value::Null
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::DOMAIN,
        now,
        &json!({ "domainResponse": { "isExpired": false, "expiresDate": "2027-01-01" } }),
        &filter(
            extra_check_on::DOMAIN_IS_EXPIRED,
            filter_type::FALSE,
            Value::Null
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::DOMAIN,
        now,
        &json!({ "domainResponse": { "isExpired": false } }),
        &filter(
            extra_check_on::DOMAIN_IS_EXPIRED,
            filter_type::FALSE,
            Value::Null
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::DOMAIN,
        now,
        &dom_full,
        &filter(
            extra_check_on::DOMAIN_REGISTRAR,
            filter_type::CONTAINS,
            json!("Cloudflare")
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::DOMAIN,
        now,
        &dom_full,
        &filter(
            extra_check_on::DOMAIN_NAME_SERVER,
            filter_type::CONTAINS,
            json!("ns2")
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::DOMAIN,
        now,
        &dom_full,
        &filter(
            extra_check_on::DOMAIN_STATUS_CODE,
            filter_type::EQUAL_TO,
            json!("ok")
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::DOMAIN,
        now,
        &dom_full,
        &filter(
            extra_check_on::DOMAIN_STATUS_CODE,
            filter_type::EQUAL_TO,
            json!("missing")
        )
    )
    .is_none());
    assert!(judge_ext(
        monitor_type::DOMAIN,
        now,
        &dom_full,
        &filter("Unknown", filter_type::TRUE, Value::Null)
    )
    .is_none());

    // --- SQL Query ---
    let sql_resp = json!({
        "sqlResponse": {
            "isOnline": true,
            "rowCount": 12,
            "responseTimeInMs": 45.0,
            "scalarValue": "42",
            "queryError": "deadlock detected"
        }
    });
    assert!(judge_ext(
        monitor_type::SQL_QUERY,
        now,
        &sql_resp,
        &filter(
            extra_check_on::SQL_IS_ONLINE,
            filter_type::TRUE,
            Value::Null
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::SQL_QUERY,
        now,
        &sql_resp,
        &filter(
            extra_check_on::SQL_QUERY_ROW_COUNT,
            filter_type::EQUAL_TO,
            json!(12)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::SQL_QUERY,
        now,
        &sql_resp,
        &filter(
            extra_check_on::SQL_QUERY_EXECUTION_TIME,
            filter_type::LESS_THAN,
            json!(100)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::SQL_QUERY,
        now,
        &sql_resp,
        &filter(
            extra_check_on::SQL_QUERY_SCALAR_VALUE,
            filter_type::GREATER_THAN,
            json!(40)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::SQL_QUERY,
        now,
        &json!({ "sqlQueryMonitorResponse": { "scalarValue": "healthy" } }),
        &filter(
            extra_check_on::SQL_QUERY_SCALAR_VALUE,
            filter_type::EQUAL_TO,
            json!("healthy")
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::SQL_QUERY,
        now,
        &sql_resp,
        &filter(
            extra_check_on::SQL_QUERY_ERROR,
            filter_type::CONTAINS,
            json!("deadlock")
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::SQL_QUERY,
        now,
        &sql_resp,
        &filter("Unknown", filter_type::TRUE, Value::Null)
    )
    .is_none());

    // --- Database ---
    let db_resp = json!({
        "databaseMonitorResponse": {
            "isOnline": true,
            "metrics": { "connections": 88.0 },
            "unavailableGroups": [
                "replication",
                { "group": "locks", "message": "permission denied" },
                { "error": "timeout" },
                { "reason": "unsupported" }
            ]
        }
    });
    assert!(judge_ext(
        monitor_type::DATABASE,
        now,
        &db_resp,
        &filter(
            extra_check_on::DATABASE_IS_ONLINE,
            filter_type::TRUE,
            Value::Null
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::DATABASE,
        now,
        &db_resp,
        &obj(json!({
            "checkOn": extra_check_on::DATABASE_METRIC,
            "filterType": filter_type::GREATER_THAN,
            "value": 80,
            "databaseMonitorOptions": { "metricType": "connections" }
        }))
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::DATABASE,
        now,
        &db_resp,
        &filter(
            extra_check_on::DATABASE_COLLECTION_ERROR,
            filter_type::CONTAINS,
            json!("locks: permission denied")
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::DATABASE,
        now,
        &json!({ "databaseResponse": { "connectionError": "auth failed" } }),
        &filter(
            extra_check_on::DATABASE_COLLECTION_ERROR,
            filter_type::CONTAINS,
            json!("auth failed")
        )
    )
    .is_none());
    assert!(judge_ext(
        monitor_type::DATABASE,
        now,
        &db_resp,
        &filter("Unknown", filter_type::TRUE, Value::Null)
    )
    .is_none());

    // --- External Status Page ---
    let ext_resp = json!({
        "externalStatusPageResponse": {
            "isOnline": true,
            "responseTimeInMs": 130.0,
            "overallStatus": "minor",
            "componentStatuses": [
                { "name": "API", "status": "operational" },
                { "name": "Billing", "status": "major_outage" }
            ],
            "activeIncidentCount": 2,
            "activeIncidentNames": ["DB lag", "Queue backlog"]
        }
    });
    assert!(judge_ext(
        monitor_type::EXTERNAL_STATUS_PAGE,
        now,
        &ext_resp,
        &filter(
            extra_check_on::EXT_STATUS_IS_ONLINE,
            filter_type::TRUE,
            Value::Null
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::EXTERNAL_STATUS_PAGE,
        now,
        &ext_resp,
        &filter(
            extra_check_on::EXT_STATUS_RESPONSE_TIME,
            filter_type::GREATER_THAN,
            json!(100)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::EXTERNAL_STATUS_PAGE,
        now,
        &ext_resp,
        &filter(
            extra_check_on::EXT_STATUS_OVERALL,
            filter_type::NOT_EQUAL_TO,
            json!("none")
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::EXTERNAL_STATUS_PAGE,
        now,
        &ext_resp,
        &filter(
            extra_check_on::EXT_STATUS_COMPONENT,
            filter_type::EQUAL_TO,
            json!("major_outage")
        )
    )
    .is_some_and(|m| m.contains("Billing")));
    assert!(judge_ext(
        monitor_type::EXTERNAL_STATUS_PAGE,
        now,
        &ext_resp,
        &filter(
            extra_check_on::EXT_STATUS_ACTIVE_INCIDENTS,
            filter_type::GREATER_THAN,
            json!(0)
        )
    )
    .is_some_and(|m| m.contains("Incidents:")));
    assert!(judge_ext(
        monitor_type::EXTERNAL_STATUS_PAGE,
        now,
        &json!({ "externalStatusPageResponse": { "activeIncidentCount": 1, "activeIncidentNames": ["Single outage"] } }),
        &filter(extra_check_on::EXT_STATUS_ACTIVE_INCIDENTS, filter_type::EQUAL_TO, json!(1))
    )
    .is_some_and(|m| m.contains("Incident:")));
    assert!(judge_ext(
        monitor_type::EXTERNAL_STATUS_PAGE,
        now,
        &json!({ "externalStatusPageResponse": { "activeIncidentCount": 0, "activeIncidentNames": [] } }),
        &filter(extra_check_on::EXT_STATUS_ACTIVE_INCIDENTS, filter_type::EQUAL_TO, json!(0))
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::EXTERNAL_STATUS_PAGE,
        now,
        &ext_resp,
        &filter("Unknown", filter_type::TRUE, Value::Null)
    )
    .is_none());
}

// ============================================================================
// 2. Criteria types: Server, Incoming Email, Network Device, Probe Status
// ============================================================================

#[test]
fn criteria_types_server_email_network_device_and_probe_status_exhaustive() {
    let now = DateTime::parse_from_rfc3339("2026-06-15T12:00:00Z")
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());

    // Disk helpers
    assert_eq!(normalize_disk_path(Some("/")), "/");
    assert_eq!(normalize_disk_path(Some("   ")), "/");
    assert_eq!(normalize_disk_path(Some("C:\\data\\")), "c:/data");
    assert_eq!(to_agent_disk_path(Some("c:\\")), "C:");
    assert_eq!(to_agent_disk_path(Some("/")), "/");
    assert_eq!(to_agent_disk_path(Some("/mnt/vol/")), "/mnt/vol");
    assert_eq!(normalize_snmp_oid(" .1.3.6.1 "), "1.3.6.1");

    let disks = vec![
        json!({ "diskPath": "/var", "device": "/dev/sda2", "percentFree": 25.0 }),
        json!({ "diskPath": "/data", "device": "/dev/sdb1", "used": 80.0, "total": 100.0 }),
        json!({ "diskPath": "/empty", "used": 10.0, "total": 0.0 }),
    ];
    assert!(find_disk_metric(&disks, Some("/dev/sdb1")).is_some());
    assert_eq!(compute_disk_usage_percent(&disks[0]), Some(75.0));
    assert_eq!(compute_disk_usage_percent(&disks[1]), Some(80.0));
    assert_eq!(compute_disk_usage_percent(&disks[2]), None);

    // --- Server ---
    let srv = json!({
        "requestReceivedAt": (now - ChronoDuration::minutes(5)).to_rfc3339(),
        "timeNow": now.to_rfc3339(),
        "basicInfrastructureMetrics": {
            "cpuMetrics": { "percentUsed": 77.0, "ioWaitPercent": 12.0 },
            "memoryMetrics": { "percentUsed": 81.5 },
            "loadMetrics": { "load1m": 3.5, "load5m": 2.5, "load15m": 1.5 },
            "diskMetrics": disks,
            "hostMetrics": { "numProcesses": 10 }
        },
        "processes": [
            { "name": "nginx", "command": "/usr/sbin/nginx -g daemon off;", "pid": 1234 }
        ]
    });
    assert!(judge_ext(
        monitor_type::SERVER,
        now,
        &srv,
        &filter("Is Online", filter_type::FALSE, Value::Null)
    )
    .is_some());
    // With evaluateOverTime minutes=10, 5m silence is still online!
    assert!(judge_ext(
        monitor_type::SERVER,
        now,
        &srv,
        &obj(json!({
            "checkOn": "Is Online",
            "filterType": filter_type::TRUE,
            "evaluateOverTime": true,
            "evaluateOverTimeOptions": { "timeValueInMinutes": 10 }
        }))
    )
    .is_none()); // judged_on_the_check rejects evaluateOverTime synchronously
    assert!(judge_ext(
        monitor_type::SERVER,
        now,
        &json!({}),
        &filter("Is Online", filter_type::FALSE, Value::Null)
    )
    .is_some());
    // onlyCheckRequestReceivedAt skips metrics
    assert!(judge_ext(
        monitor_type::SERVER,
        now,
        &json!({ "onlyCheckRequestReceivedAt": true, "basicInfrastructureMetrics": { "cpuMetrics": { "percentUsed": 99.0 } } }),
        &filter(extra_check_on::CPU_USAGE_PERCENT, filter_type::GREATER_THAN, json!(50))
    )
    .is_none());
    assert!(judge_ext(
        monitor_type::SERVER,
        now,
        &srv,
        &filter(
            extra_check_on::CPU_USAGE_PERCENT,
            filter_type::GREATER_THAN,
            json!(70)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::SERVER,
        now,
        &srv,
        &filter(
            extra_check_on::CPU_IO_WAIT_PERCENT,
            filter_type::GREATER_THAN,
            json!(10)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::SERVER,
        now,
        &srv,
        &filter(
            extra_check_on::MEMORY_USAGE_PERCENT,
            filter_type::GREATER_THAN,
            json!(80)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::SERVER,
        now,
        &srv,
        &filter(
            extra_check_on::SWAP_USAGE_PERCENT,
            filter_type::EQUAL_TO,
            json!(0)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::SERVER,
        now,
        &srv,
        &filter(
            extra_check_on::LOAD_AVERAGE_1M,
            filter_type::GREATER_THAN,
            json!(3)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::SERVER,
        now,
        &srv,
        &filter(
            extra_check_on::LOAD_AVERAGE_5M,
            filter_type::GREATER_THAN,
            json!(2)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::SERVER,
        now,
        &srv,
        &filter(
            extra_check_on::LOAD_AVERAGE_15M,
            filter_type::GREATER_THAN,
            json!(1)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::SERVER,
        now,
        &srv,
        &obj(json!({
            "checkOn": extra_check_on::DISK_USAGE_PERCENT,
            "filterType": filter_type::GREATER_THAN,
            "value": 78,
            "serverMonitorOptions": { "diskPath": "*" }
        }))
    )
    .is_some_and(|m| m.contains("/data")));
    assert!(judge_ext(
        monitor_type::SERVER,
        now,
        &srv,
        &obj(json!({
            "checkOn": extra_check_on::DISK_USAGE_PERCENT,
            "filterType": filter_type::GREATER_THAN,
            "value": 99,
            "serverMonitorOptions": { "diskPath": "*" }
        }))
    )
    .is_none());
    assert!(judge_ext(
        monitor_type::SERVER,
        now,
        &srv,
        &obj(json!({
            "checkOn": extra_check_on::DISK_USAGE_PERCENT,
            "filterType": filter_type::EQUAL_TO,
            "value": 75,
            "serverMonitorOptions": { "diskPath": "/dev/sda2" }
        }))
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::SERVER,
        now,
        &srv,
        &filter(
            extra_check_on::SERVER_PROCESS_NAME,
            extra_filter_type::IS_EXECUTING,
            json!("nginx")
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::SERVER,
        now,
        &srv,
        &filter(
            extra_check_on::SERVER_PROCESS_COMMAND,
            extra_filter_type::IS_EXECUTING,
            json!("/usr/sbin/nginx -g daemon off;")
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::SERVER,
        now,
        &srv,
        &filter(
            extra_check_on::SERVER_PROCESS_PID,
            extra_filter_type::IS_EXECUTING,
            json!(1234)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::SERVER,
        now,
        &srv,
        &filter(
            extra_check_on::SERVER_PROCESS_NAME,
            extra_filter_type::IS_NOT_EXECUTING,
            json!("missing-proc")
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::SERVER,
        now,
        &srv,
        &filter(
            extra_check_on::SERVER_PROCESS_NAME,
            extra_filter_type::IS_EXECUTING,
            json!("   ")
        )
    )
    .is_none());
    assert!(judge_ext(
        monitor_type::SERVER,
        now,
        &srv,
        &filter("Unknown Server Check", filter_type::TRUE, Value::Null)
    )
    .is_none());

    // --- Incoming Email ---
    let email_resp = json!({
        "emailReceivedAt": (now - ChronoDuration::minutes(10)).to_rfc3339(),
        "checkedAt": now.to_rfc3339(),
        "emailSubject": "Nightly Backup Failed",
        "emailFrom": "backup@example.com",
        "emailTo": "alerts@example.com",
        "emailBody": "Exit code 2"
    });
    assert!(judge_ext(
        monitor_type::INCOMING_EMAIL,
        now,
        &email_resp,
        &filter(
            extra_check_on::EMAIL_RECEIVED_AT,
            filter_type::RECEIVED_IN_MINUTES,
            json!(15)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::INCOMING_EMAIL,
        now,
        &email_resp,
        &filter(
            extra_check_on::EMAIL_RECEIVED_AT,
            filter_type::NOT_RECEIVED_IN_MINUTES,
            json!(5)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::INCOMING_EMAIL,
        now,
        &email_resp,
        &filter(
            extra_check_on::EMAIL_SUBJECT,
            filter_type::CONTAINS,
            json!("backup")
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::INCOMING_EMAIL,
        now,
        &email_resp,
        &filter(
            extra_check_on::EMAIL_FROM,
            filter_type::CONTAINS,
            json!("backup@")
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::INCOMING_EMAIL,
        now,
        &email_resp,
        &filter(
            extra_check_on::EMAIL_TO,
            filter_type::CONTAINS,
            json!("alerts@")
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::INCOMING_EMAIL,
        now,
        &email_resp,
        &filter(
            extra_check_on::EMAIL_BODY,
            filter_type::CONTAINS,
            json!("exit code 2")
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::INCOMING_EMAIL,
        now,
        &email_resp,
        &filter("Unknown", filter_type::TRUE, Value::Null)
    )
    .is_none());

    // --- Network Device ---
    let nd_resp = json!({
        "responseTimeInMs": 22.0,
        "pingResponse": { "packetLossPercent": 10.0, "avgRoundTripTimeInMs": 8.5 },
        "snmpResponse": {
            "walkSucceeded": true,
            "responseTimeInMs": 19.0,
            "oidResponses": [
                { "oid": ".1.3.6.1.2.1.1.3.0", "value": "500", "ratePerSecond": 42.5 },
                { "oid": "1.3.6.1.2.1.1.1.0", "value": "Cisco IOS" },
                { "oid": "1.3.6.1.2.1.1.9.0", "value": Value::Null }
            ],
            "interfaces": [
                {
                    "name": "Gi0/1",
                    "alias": "Uplink",
                    "isAdministrativelyUp": false,
                    "isOperationallyUp": false,
                    "utilizationPercent": 91.0,
                    "errorsPerSecond": 3.5,
                    "fibreChannel": { "ratesPerSecond": { "crcErrors": 4.2 } }
                },
                {
                    "name": "Gi0/2",
                    "operStatus": "down",
                    "utilizationPercent": 55.0,
                    "errorsPerSecond": 0.2
                },
                {
                    "name": "Gi0/3",
                    "isDown": true
                }
            ],
            "tables": [
                {
                    "key": "psu",
                    "columns": [
                        { "oid": "1.3.6.1.4.1.9.9.13.1.5.1.3", "healthyValues": ["1"] },
                        { "oid": "1.3.6.1.4.1.9.9.13.1.5.1.4" }
                    ],
                    "rows": [
                        {
                            "index": "1",
                            "label": "PSU-1",
                            "cells": {
                                "1.3.6.1.4.1.9.9.13.1.5.1.3": { "raw": "1", "display": "normal", "numeric": 1.0, "isHealthy": true },
                                "1.3.6.1.4.1.9.9.13.1.5.1.4": { "raw": "55", "display": "55C", "numeric": 55.0 }
                            }
                        },
                        {
                            "index": "2",
                            "label": "PSU-2",
                            "cells": {
                                "1.3.6.1.4.1.9.9.13.1.5.1.3": { "raw": "3", "display": "critical", "numeric": 3.0, "isHealthy": false },
                                "1.3.6.1.4.1.9.9.13.1.5.1.4": { "raw": "88", "display": "88C", "numeric": 88.0 }
                            }
                        }
                    ]
                },
                {
                    "key": "broken_tbl",
                    "failureCause": "SNMP timeout",
                    "rows": []
                }
            ],
            "transceivers": [
                {
                    "interfaceName": "Te1/1",
                    "isPresent": false,
                    "missingPolls": 3
                },
                {
                    "interfaceName": "Te1/2",
                    "isPresent": true,
                    "health": "PortDisabled"
                },
                {
                    "interfaceName": "Te1/3",
                    "isPresent": true,
                    "health": "Alarm",
                    "measurements": {
                        "rxPower": { "readings": [{ "value": -14.0 }, { "value": -12.0 }] },
                        "temperature": { "readings": [{ "value": 72.5 }] }
                    },
                    "rxPowerHistory": [
                        { "date": "2026-12-01", "avgDbm": -5.0 },
                        { "date": "2026-12-02", "averageDbm": -4.0 },
                        { "date": "2026-12-03", "avgDbm": -13.0 }
                    ]
                }
            ]
        }
    });

    assert!(judge_ext(
        monitor_type::NETWORK_DEVICE,
        now,
        &json!({ "isStalePoll": true }),
        &filter(
            extra_check_on::SNMP_IS_ONLINE,
            filter_type::FALSE,
            Value::Null
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::NETWORK_DEVICE,
        now,
        &json!({ "pingResponse": { "isOnline": true } }),
        &filter(
            extra_check_on::SNMP_IS_ONLINE,
            filter_type::TRUE,
            Value::Null
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::NETWORK_DEVICE,
        now,
        &nd_resp,
        &filter(
            extra_check_on::SNMP_RESPONSE_TIME,
            filter_type::LESS_THAN,
            json!(30)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::NETWORK_DEVICE,
        now,
        &nd_resp,
        &filter(
            extra_check_on::ICMP_IS_REACHABLE,
            filter_type::TRUE,
            Value::Null
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::NETWORK_DEVICE,
        now,
        &nd_resp,
        &filter(
            extra_check_on::ICMP_RESPONSE_TIME,
            filter_type::GREATER_THAN,
            json!(5)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::NETWORK_DEVICE,
        now,
        &nd_resp,
        &filter(
            extra_check_on::ICMP_PACKET_LOSS,
            filter_type::GREATER_THAN,
            json!(5)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::NETWORK_DEVICE,
        now,
        &nd_resp,
        &filter(
            extra_check_on::SNMP_WALK_SUCCEEDING,
            filter_type::TRUE,
            Value::Null
        )
    )
    .is_some());
    // OID exists, rate, numeric value (match + non-match short-circuit), string value
    assert!(judge_ext(
        monitor_type::NETWORK_DEVICE,
        now,
        &nd_resp,
        &obj(json!({
            "checkOn": extra_check_on::SNMP_OID_EXISTS, "filterType": filter_type::FALSE,
            "snmpMonitorOptions": { "oid": "1.3.6.1.2.1.1.9.0" }
        }))
    )
    .is_some());
    assert!(judge_ext(monitor_type::NETWORK_DEVICE, now, &nd_resp, &obj(json!({
        "checkOn": extra_check_on::SNMP_OID_RATE, "filterType": filter_type::GREATER_THAN, "value": 40,
        "snmpMonitorOptions": { "oid": "1.3.6.1.2.1.1.3.0" }
    }))).is_some());
    assert!(judge_ext(monitor_type::NETWORK_DEVICE, now, &nd_resp, &obj(json!({
        "checkOn": extra_check_on::SNMP_OID_VALUE, "filterType": filter_type::EQUAL_TO, "value": 500,
        "snmpMonitorOptions": { "oid": "1.3.6.1.2.1.1.3.0" }
    }))).is_some());
    assert!(judge_ext(monitor_type::NETWORK_DEVICE, now, &nd_resp, &obj(json!({
        "checkOn": extra_check_on::SNMP_OID_VALUE, "filterType": filter_type::GREATER_THAN, "value": 999,
        "snmpMonitorOptions": { "oid": "1.3.6.1.2.1.1.3.0" }
    }))).is_none());
    assert!(judge_ext(monitor_type::NETWORK_DEVICE, now, &nd_resp, &obj(json!({
        "checkOn": extra_check_on::SNMP_OID_VALUE, "filterType": filter_type::CONTAINS, "value": "Cisco",
        "snmpMonitorOptions": { "oid": "1.3.6.1.2.1.1.1.0" }
    }))).is_some());
    // Interface checks (admin-down Gi0/1 NOT down; Gi0/2 & Gi0/3 ARE down; util, errors, FC)
    assert!(judge_ext(
        monitor_type::NETWORK_DEVICE,
        now,
        &nd_resp,
        &obj(json!({
            "checkOn": extra_check_on::SNMP_INTERFACE_IS_DOWN, "filterType": filter_type::FALSE,
            "snmpMonitorOptions": { "interfaceName": "Uplink" }
        }))
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::NETWORK_DEVICE,
        now,
        &nd_resp,
        &obj(json!({
            "checkOn": extra_check_on::SNMP_INTERFACE_IS_DOWN, "filterType": filter_type::TRUE,
            "snmpMonitorOptions": { "interfaceName": "*" }
        }))
    )
    .is_some_and(|m| m.contains("Gi0/2") && m.contains("Gi0/3") && !m.contains("Gi0/1")));
    assert!(judge_ext(monitor_type::NETWORK_DEVICE, now, &nd_resp, &obj(json!({
        "checkOn": extra_check_on::SNMP_INTERFACE_UTILIZATION, "filterType": filter_type::GREATER_THAN, "value": 90,
        "snmpMonitorOptions": { "interfaceName": "*" }
    }))).is_some());
    assert!(judge_ext(monitor_type::NETWORK_DEVICE, now, &nd_resp, &obj(json!({
        "checkOn": extra_check_on::SNMP_INTERFACE_ERRORS, "filterType": filter_type::GREATER_THAN, "value": 3,
        "snmpMonitorOptions": { "interfaceName": "*" }
    }))).is_some());
    assert!(judge_ext(monitor_type::NETWORK_DEVICE, now, &nd_resp, &obj(json!({
        "checkOn": extra_check_on::SNMP_FIBRE_CHANNEL_COUNTER, "filterType": filter_type::GREATER_THAN, "value": 4,
        "snmpMonitorOptions": { "interfaceName": "Gi0/1", "fibreChannelCounter": "crcErrors" }
    }))).is_some());
    // Table checks: primary snapshot (failureCause skipped, row count, index: scope, unhealthy, numeric/string/negative cell)
    assert!(judge_ext(monitor_type::NETWORK_DEVICE, now, &nd_resp, &obj(json!({
        "checkOn": extra_check_on::SNMP_TABLE_ROW_COUNT, "filterType": filter_type::EQUAL_TO, "value": 0,
        "snmpMonitorOptions": { "tableKey": "broken_tbl" }
    }))).is_none());
    assert!(judge_ext(monitor_type::NETWORK_DEVICE, now, &nd_resp, &obj(json!({
        "checkOn": extra_check_on::SNMP_TABLE_ROW_COUNT, "filterType": filter_type::EQUAL_TO, "value": 1,
        "snmpMonitorOptions": { "tableKey": "psu", "tableRow": "index:2" }
    }))).is_some());
    assert!(judge_ext(
        monitor_type::NETWORK_DEVICE,
        now,
        &nd_resp,
        &obj(json!({
            "checkOn": extra_check_on::SNMP_TABLE_ROW_UNHEALTHY, "filterType": filter_type::TRUE,
            "snmpMonitorOptions": { "tableKey": "psu", "tableRow": "*" }
        }))
    )
    .is_some_and(|m| m.contains("PSU-2")));
    assert!(judge_ext(monitor_type::NETWORK_DEVICE, now, &nd_resp, &obj(json!({
        "checkOn": extra_check_on::SNMP_TABLE_VALUE, "filterType": filter_type::GREATER_THAN, "value": 80,
        "snmpMonitorOptions": { "tableKey": "psu", "tableRow": "PSU-2", "tableColumnOid": "1.3.6.1.4.1.9.9.13.1.5.1.4" }
    }))).is_some());
    assert!(judge_ext(monitor_type::NETWORK_DEVICE, now, &nd_resp, &obj(json!({
        "checkOn": extra_check_on::SNMP_TABLE_VALUE, "filterType": filter_type::NOT_EQUAL_TO, "value": 1,
        "snmpMonitorOptions": { "tableKey": "psu", "tableRow": "PSU-1", "tableColumnOid": "1.3.6.1.4.1.9.9.13.1.5.1.3" }
    }))).is_none());
    assert!(judge_ext(monitor_type::NETWORK_DEVICE, now, &nd_resp, &obj(json!({
        "checkOn": extra_check_on::SNMP_TABLE_VALUE, "filterType": filter_type::NOT_CONTAINS, "value": "normal",
        "snmpMonitorOptions": { "tableKey": "psu", "tableRow": "PSU-2", "tableColumnOid": "1.3.6.1.4.1.9.9.13.1.5.1.3" }
    }))).is_some());
    // Legacy map tables fallback
    let legacy_tbl = json!({
        "snmpResponse": {
            "tables": {
                "fans": [
                    { "isUnhealthy": true, "rpm": "1200" }
                ]
            }
        }
    });
    assert!(judge_ext(monitor_type::NETWORK_DEVICE, now, &legacy_tbl, &obj(json!({
        "checkOn": extra_check_on::SNMP_TABLE_ROW_COUNT, "filterType": filter_type::EQUAL_TO, "value": 1,
        "snmpMonitorOptions": { "tableKey": "fans" }
    }))).is_some());
    assert!(judge_ext(
        monitor_type::NETWORK_DEVICE,
        now,
        &legacy_tbl,
        &obj(json!({
            "checkOn": extra_check_on::SNMP_TABLE_ROW_UNHEALTHY, "filterType": filter_type::TRUE,
            "snmpMonitorOptions": { "tableKey": "fans" }
        }))
    )
    .is_some());
    assert!(judge_ext(monitor_type::NETWORK_DEVICE, now, &legacy_tbl, &obj(json!({
        "checkOn": extra_check_on::SNMP_TABLE_VALUE, "filterType": filter_type::EQUAL_TO, "value": 1200,
        "snmpMonitorOptions": { "tableKey": "fans", "tableColumnOid": "rpm" }
    }))).is_some());
    // Transceiver checks: not detected, alarm, warning, reading (min for <, max for >), rx drop
    assert!(judge_ext(monitor_type::NETWORK_DEVICE, now, &nd_resp, &obj(json!({
        "checkOn": extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED, "filterType": filter_type::TRUE,
        "snmpMonitorOptions": { "interfaceName": "*" }
    }))).is_some_and(|m| m.contains("Te1/1")));
    assert!(judge_ext(
        monitor_type::NETWORK_DEVICE,
        now,
        &nd_resp,
        &obj(json!({
            "checkOn": extra_check_on::SNMP_TRANSCEIVER_ALARM, "filterType": filter_type::TRUE,
            "snmpMonitorOptions": { "interfaceName": "*" }
        }))
    )
    .is_some_and(|m| m.contains("Te1/3")));
    assert!(judge_ext(
        monitor_type::NETWORK_DEVICE,
        now,
        &nd_resp,
        &obj(json!({
            "checkOn": extra_check_on::SNMP_TRANSCEIVER_WARNING, "filterType": filter_type::TRUE,
            "snmpMonitorOptions": { "interfaceName": "*" }
        }))
    )
    .is_some());
    assert!(judge_ext(monitor_type::NETWORK_DEVICE, now, &nd_resp, &obj(json!({
        "checkOn": extra_check_on::SNMP_TRANSCEIVER_READING, "filterType": filter_type::LESS_THAN, "value": -13.0,
        "snmpMonitorOptions": { "interfaceName": "*", "transceiverReading": "rxPower" }
    }))).is_some());
    assert!(judge_ext(monitor_type::NETWORK_DEVICE, now, &nd_resp, &obj(json!({
        "checkOn": extra_check_on::SNMP_TRANSCEIVER_READING, "filterType": filter_type::GREATER_THAN, "value": 70.0,
        "snmpMonitorOptions": { "interfaceName": "*", "transceiverReading": "temperature" }
    }))).is_some());
    assert!(judge_ext(monitor_type::NETWORK_DEVICE, now, &nd_resp, &obj(json!({
        "checkOn": extra_check_on::SNMP_TRANSCEIVER_RX_DROP, "filterType": filter_type::GREATER_THAN, "value": 9.0,
        "snmpMonitorOptions": { "interfaceName": "*" }
    }))).is_some());
    // Trap event isolation & varbind filters
    let trap_resp = json!({
        "snmpTrapResponse": {
            "trapOid": ".1.3.6.1.6.3.1.1.5.3",
            "varbinds": [
                { "oid": "1.3.6.1.2.1.2.2.1.2.1", "value": "eth0" },
                { "oid": "1.3.6.1.2.1.2.2.1.7.1", "value": "" }
            ]
        }
    });
    assert!(judge_ext(
        monitor_type::NETWORK_DEVICE,
        now,
        &trap_resp,
        &filter(
            extra_check_on::SNMP_IS_ONLINE,
            filter_type::TRUE,
            Value::Null
        )
    )
    .is_none());
    assert!(judge_ext(
        monitor_type::NETWORK_DEVICE,
        now,
        &trap_resp,
        &filter(
            extra_check_on::SNMP_TRAP_RECEIVED,
            filter_type::EQUAL_TO,
            json!("1.3.6.1.6.3.1.1.5.3")
        )
    )
    .is_some());
    for no_oid in [Value::Null, json!("  "), json!(" . ")] {
        for ft in [
            filter_type::NOT_EQUAL_TO,
            extra_filter_type::STARTS_WITH,
            extra_filter_type::ENDS_WITH,
        ] {
            let of_none = filter(extra_check_on::SNMP_TRAP_RECEIVED, ft, no_oid.clone());
            let judged = judge_ext(monitor_type::NETWORK_DEVICE, now, &trap_resp, &of_none);
            assert_eq!(judged, None, "{of_none:?}");
        }
    }
    assert!(judge_ext(
        monitor_type::NETWORK_DEVICE,
        now,
        &trap_resp,
        &obj(json!({
            "checkOn": extra_check_on::SNMP_TRAP_VARBIND, "filterType": extra_filter_type::IS_EMPTY,
            "snmpMonitorOptions": { "oid": "1.3.6.1.2.1.2.2.1.7" }
        }))
    )
    .is_some());
    assert!(judge_ext(monitor_type::NETWORK_DEVICE, now, &trap_resp, &obj(json!({
        "checkOn": extra_check_on::SNMP_TRAP_VARBIND, "filterType": extra_filter_type::IS_NOT_EMPTY,
        "snmpMonitorOptions": { "oid": "1.3.6.1.2.1.2.2.1.2" }
    }))).is_some());
    assert!(judge_ext(monitor_type::NETWORK_DEVICE, now, &trap_resp, &obj(json!({
        "checkOn": extra_check_on::SNMP_TRAP_VARBIND, "filterType": filter_type::NOT_EQUAL_TO, "value": "eth1",
        "snmpMonitorOptions": { "oid": "1.3.6.1.2.1.2.2.1.2" }
    }))).is_some());
    assert!(judge_ext(monitor_type::NETWORK_DEVICE, now, &trap_resp, &obj(json!({
        "checkOn": extra_check_on::SNMP_TRAP_VARBIND, "filterType": filter_type::NOT_CONTAINS, "value": "eth0",
        "snmpMonitorOptions": { "oid": "1.3.6.1.2.1.2.2.1.2" }
    }))).is_none());
    assert!(judge_ext(monitor_type::NETWORK_DEVICE, now, &trap_resp, &obj(json!({
        "checkOn": extra_check_on::SNMP_TRAP_VARBIND, "filterType": filter_type::CONTAINS, "value": "eth0"
    }))).is_some());
    assert!(judge_ext(
        monitor_type::NETWORK_DEVICE,
        now,
        &nd_resp,
        &filter("Unknown ND Check", filter_type::TRUE, Value::Null)
    )
    .is_none());

    // --- Probe Status ---
    let ps_resp = json!({
        "connectedProbesCount": 2,
        "disconnectedProbesCount": 1,
        "probes": [
            { "isConnected": true, "isBehind": true },
            { "isConnected": false, "isBehind": true }
        ]
    });
    assert!(judge_ext(
        monitor_type::PROBE_STATUS,
        now,
        &ps_resp,
        &filter(
            extra_check_on::CONNECTED_PROBES,
            filter_type::EQUAL_TO,
            json!(2)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::PROBE_STATUS,
        now,
        &ps_resp,
        &filter(
            extra_check_on::DISCONNECTED_PROBES,
            filter_type::EQUAL_TO,
            json!(1)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::PROBE_STATUS,
        now,
        &ps_resp,
        &filter(
            extra_check_on::PROBES_BEHIND,
            filter_type::EQUAL_TO,
            json!(1)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::PROBE_STATUS,
        now,
        &ps_resp,
        &filter("Unknown", filter_type::EQUAL_TO, json!(1))
    )
    .is_none());
}

// ============================================================================
// 3. Criteria types: Telemetry & Metrics (Logs, Traces, Exceptions, Profiles, Sec, LLM, Metrics)
// ============================================================================

#[test]
fn criteria_types_telemetry_and_metrics_exhaustive() {
    let now = DateTime::parse_from_rfc3339("2026-06-15T12:00:00Z")
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());

    // Logs & Traces (threshold + unrecognized)
    let log_resp = json!({ "logCount": 500 });
    assert!(judge_ext(
        monitor_type::LOGS,
        now,
        &log_resp,
        &filter(
            extra_check_on::LOG_COUNT,
            filter_type::GREATER_THAN,
            json!(499)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::LOGS,
        now,
        &log_resp,
        &filter("Unknown", filter_type::GREATER_THAN, json!(0))
    )
    .is_none());

    let trace_resp = json!({ "spanCount": 400 });
    assert!(judge_ext(
        monitor_type::TRACES,
        now,
        &trace_resp,
        &filter(
            extra_check_on::SPAN_COUNT,
            filter_type::LESS_THAN,
            json!(401)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::TRACES,
        now,
        &trace_resp,
        &filter("Unknown", filter_type::GREATER_THAN, json!(0))
    )
    .is_none());

    // Exceptions (all 8 checkOns + unrecognized)
    let ex_resp = json!({
        "exceptionCount": 250,
        "newExceptionCount": 4,
        "regressedExceptionCount": 2,
        "exceptionCountIncreasePercent": 150.0,
        "sessionsWithExceptionsPercent": 12.5,
        "sessionCount": 100,
        "installsWithExceptionsPercent": 8.0,
        "installCount": 50
    });
    for (co, thresh) in [
        (extra_check_on::EXCEPTION_COUNT, 100),
        (extra_check_on::NEW_EXCEPTION_COUNT, 3),
        (extra_check_on::REGRESSED_EXCEPTION_COUNT, 1),
        (extra_check_on::EXCEPTION_INCREASE_PERCENT, 100),
        (extra_check_on::SESSIONS_WITH_EXCEPTIONS_PERCENT, 10),
        (extra_check_on::SESSION_COUNT, 50),
        (extra_check_on::INSTALLS_WITH_EXCEPTIONS_PERCENT, 5),
        (extra_check_on::INSTALL_COUNT, 20),
    ] {
        assert!(judge_ext(
            monitor_type::EXCEPTIONS,
            now,
            &ex_resp,
            &filter(co, filter_type::GREATER_THAN, json!(thresh))
        )
        .is_some());
    }
    assert!(judge_ext(
        monitor_type::EXCEPTIONS,
        now,
        &ex_resp,
        &filter("Unknown", filter_type::GREATER_THAN, json!(0))
    )
    .is_none());

    // Profiles
    assert!(judge_ext(
        monitor_type::PROFILES,
        now,
        &json!({ "profileCount": 10 }),
        &filter(
            extra_check_on::PROFILE_COUNT,
            filter_type::GREATER_THAN,
            json!(5)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::PROFILES,
        now,
        &json!({ "functionShare": { "windowSampleCount": 0, "sharePercent": 90.0 } }),
        &filter(
            extra_check_on::PROFILE_FUNCTION_SHARE,
            filter_type::GREATER_THAN,
            json!(50)
        )
    )
    .is_none());
    assert!(judge_ext(
        monitor_type::PROFILES,
        now,
        &json!({ "functionShare": { "windowSampleCount": 50, "sharePercent": 65.0 } }),
        &filter(
            extra_check_on::PROFILE_FUNCTION_SHARE,
            filter_type::GREATER_THAN,
            json!(50)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::PROFILES,
        now,
        &json!({}),
        &filter("Unknown", filter_type::GREATER_THAN, json!(0))
    )
    .is_none());

    // Security Events & LLM
    assert!(judge_ext(
        monitor_type::SECURITY_EVENTS,
        now,
        &json!({ "securityEventCount": 9 }),
        &filter(
            extra_check_on::SECURITY_EVENT_COUNT,
            filter_type::GREATER_THAN,
            json!(5)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::SECURITY_EVENTS,
        now,
        &json!({}),
        &filter("Unknown", filter_type::GREATER_THAN, json!(0))
    )
    .is_none());

    let llm_resp =
        json!({ "llmBadAnswerPercent": 25.0, "llmBadAnswerCount": 5, "llmAnswerCount": 20 });
    assert!(judge_ext(
        monitor_type::LLM,
        now,
        &llm_resp,
        &filter(
            extra_check_on::LLM_BAD_ANSWER_PERCENT,
            filter_type::GREATER_THAN,
            json!(20)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::LLM,
        now,
        &llm_resp,
        &filter(
            extra_check_on::LLM_BAD_ANSWER_COUNT,
            filter_type::EQUAL_TO,
            json!(5)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::LLM,
        now,
        &llm_resp,
        &filter(
            extra_check_on::LLM_ANSWER_COUNT,
            filter_type::GREATER_THAN_OR_EQUAL_TO,
            json!(20)
        )
    )
    .is_some());
    assert!(judge_ext(
        monitor_type::LLM,
        now,
        &llm_resp,
        &filter("Unknown", filter_type::GREATER_THAN, json!(0))
    )
    .is_none());

    // Metrics: alias resolution (queryConfigs, formulaConfigs, metricResult alias fallback),
    // extraction (data, values, scalar, top-level value), Is Empty/Is Not Empty, NoDataPolicy,
    // Forecast (<3 vs >=3), WindowCoverage, all 6 agg types + unknown fallback.
    let start = now - ChronoDuration::minutes(10);
    let m_resp = json!({
        "startAndEndDate": { "startValue": start.to_rfc3339(), "endValue": now.to_rfc3339() },
        "dataPointIntervalMs": 60_000,
        "nativeUnitsByMetricName": { "net.bytes": "Bytes" },
        "metricViewConfig": {
            "queryConfigs": [{
                "metricAliasData": { "metricVariable": "a", "legendUnit": "MB" },
                "metricQueryData": { "filterData": { "metricName": "net.bytes", "aggregationType": "Sum" } }
            }],
            "formulaConfigs": [{
                "metricAliasData": { "metricVariable": "f1", "legendUnit": "GB" },
                "metricFormulaData": { "metricFormula": "$a / 1024" }
            }]
        },
        "metricResult": [
            {
                "alias": "a",
                "data": [
                    { "timestamp": (start + ChronoDuration::minutes(1)).to_rfc3339(), "value": 100.0 },
                    { "timestamp": (start + ChronoDuration::minutes(5)).timestamp_millis(), "value": 200.0 },
                    { "timestamp": (start + ChronoDuration::minutes(9)).timestamp_millis(), "value": 300.0 }
                ]
            },
            { "alias": "f1", "values": [1.0, 2.0, 3.0] },
            { "alias": "scalar_alias", "value": 42.0 }
        ]
    });

    assert!(judge_ext(
        monitor_type::METRICS,
        now,
        &m_resp,
        &filter("Unknown", filter_type::GREATER_THAN, json!(0))
    )
    .is_none());
    assert!(judge_ext(
        monitor_type::METRICS,
        now,
        &m_resp,
        &obj(json!({
            "checkOn": extra_check_on::METRIC_VALUE, "filterType": extra_filter_type::IS_NOT_EMPTY,
            "metricMonitorOptions": { "metricAlias": "$f1" }
        }))
    )
    .is_some());
    assert!(judge_ext(monitor_type::METRICS, now, &m_resp, &obj(json!({
        "checkOn": extra_check_on::METRIC_VALUE, "filterType": filter_type::EQUAL_TO, "value": 42,
        "metricMonitorOptions": { "metricAlias": "scalar_alias" }
    }))).is_some());
    assert!(judge_ext(
        monitor_type::METRICS,
        now,
        &json!({ "value": 7.5 }),
        &filter(
            extra_check_on::METRIC_VALUE,
            filter_type::EQUAL_TO,
            json!(7.5)
        )
    )
    .is_some());

    // Empty metric data: Is Empty + Trigger + Treat As Zero + Ignore
    let empty_m = json!({ "metricResult": [{ "alias": "a", "data": [] }] });
    assert!(judge_ext(
        monitor_type::METRICS,
        now,
        &empty_m,
        &filter(
            extra_check_on::METRIC_VALUE,
            extra_filter_type::IS_EMPTY,
            Value::Null
        )
    )
    .is_some());
    assert!(judge_ext(monitor_type::METRICS, now, &empty_m, &obj(json!({
        "checkOn": extra_check_on::METRIC_VALUE, "filterType": filter_type::GREATER_THAN, "value": 10,
        "metricMonitorOptions": { "onNoDataPolicy": "Trigger" }
    }))).is_some());
    assert!(judge_ext(monitor_type::METRICS, now, &empty_m, &obj(json!({
        "checkOn": extra_check_on::METRIC_VALUE, "filterType": filter_type::EQUAL_TO, "value": 0,
        "metricMonitorOptions": { "onNoDataPolicy": "Treat As Zero" }
    }))).is_some());
    assert!(judge_ext(monitor_type::METRICS, now, &empty_m, &obj(json!({
        "checkOn": extra_check_on::METRIC_VALUE, "filterType": filter_type::EQUAL_TO, "value": 0,
        "metricMonitorOptions": { "onNoDataPolicy": "Ignore" }
    }))).is_none());

    // Forecast (<3 timed points returns None; >=3 triggers Forecast Above)
    assert!(judge_ext(monitor_type::METRICS, now, &json!({
        "metricResult": [{ "alias": "a", "data": [{ "timestamp": start.to_rfc3339(), "value": 10.0 }] }]
    }), &obj(json!({
        "checkOn": extra_check_on::METRIC_VALUE, "filterType": extra_filter_type::FORECAST_ABOVE, "value": 50
    }))).is_none());
    assert!(judge_ext(monitor_type::METRICS, now, &m_resp, &obj(json!({
        "checkOn": extra_check_on::METRIC_VALUE, "filterType": extra_filter_type::FORECAST_ABOVE, "value": 400,
        "forecastOptions": { "horizonInHours": 1 }
    }))).is_some());

    // Every aggregation. The data points are up to four minutes apart, so "All Values" is judged
    // without the window here; one that does not exist is read as it is.
    let mut resp_without_window = m_resp.clone();
    if let Some(response) = resp_without_window.as_object_mut() {
        response.remove("startAndEndDate");
    }
    for (agg, thresh, matches) in [
        ("All Values", 50.0, true),
        ("Any Value", 250.0, true),
        ("Sum", 500.0, true),
        ("Maximum Value", 290.0, true),
        ("Minimum Value", 90.0, true),
        ("Average", 150.0, true),
        ("WeirdUnknownAgg", 50.0, true),
        ("WeirdUnknownAgg", 250.0, false),
    ] {
        let met = judge_ext(
            monitor_type::METRICS,
            now,
            &resp_without_window,
            &obj(json!({
                "checkOn": extra_check_on::METRIC_VALUE, "filterType": filter_type::GREATER_THAN, "value": thresh,
                "metricMonitorOptions": { "metricAlias": "a", "metricAggregationType": agg }
            })),
        );
        assert_eq!(met.is_some(), matches, "{agg} over {thresh}");
    }

    // Window coverage gate returns None when points only cover a tiny fraction of a large window
    let sparse_resp = json!({
        "startAndEndDate": { "startValue": (now - ChronoDuration::hours(2)).to_rfc3339(), "endValue": now.to_rfc3339() },
        "dataPointIntervalMs": 60_000,
        "metricResult": [{ "alias": "a", "data": [{ "timestamp": now.to_rfc3339(), "value": 999.0 }] }]
    });
    assert!(judge_ext(monitor_type::METRICS, now, &sparse_resp, &obj(json!({
        "checkOn": extra_check_on::METRIC_VALUE, "filterType": filter_type::GREATER_THAN, "value": 100,
        "metricMonitorOptions": { "metricAggregationType": "All Values" }
    }))).is_none());
}

// ============================================================================
// 4. Async evaluation & Per-Series fan-out (Server disks, Network Device wildcards,
//    Metric seriesBreakdown, Logs/Traces groupBreakdown, MatchHistory, Recovery)
// ============================================================================

#[derive(Debug, Default)]
struct FakeSeriesReader {
    metric_samples: HashMap<String, Vec<SeriesSample>>,
    match_history: HashMap<String, Vec<(DateTime<Utc>, bool)>>,
    fail_record_history: bool,
    recorded: Mutex<Vec<(String, bool)>>,
}

#[async_trait]
impl MonitorSeriesReader for FakeSeriesReader {
    async fn read_window_aggregate(
        &self,
        _project_id: Uuid,
        _monitor_id: Uuid,
        metric_name: &str,
        _window_start: DateTime<Utc>,
        _window_end: DateTime<Utc>,
        _step_scope: Option<&MonitorStepSeriesScope>,
        _percentile: Option<f64>,
        _extra_attributes: &[(String, String)],
    ) -> Result<WindowAggregate, String> {
        let samples = self
            .metric_samples
            .get(metric_name)
            .cloned()
            .unwrap_or_default();
        if samples.is_empty() {
            return Ok(WindowAggregate::default());
        }
        let sum: f64 = samples.iter().map(|s| s.value).sum();
        let cnt = samples.len() as u64;
        let min = samples
            .iter()
            .map(|s| s.value)
            .fold(f64::INFINITY, f64::min);
        let max = samples
            .iter()
            .map(|s| s.value)
            .fold(f64::NEG_INFINITY, f64::max);
        Ok(WindowAggregate {
            sample_count: cnt,
            avg: Some(sum / cnt as f64),
            sum: Some(sum),
            min: Some(min),
            max: Some(max),
            percentile_value: Some(max),
        })
    }

    async fn read_window_samples(
        &self,
        _project_id: Uuid,
        _monitor_id: Uuid,
        metric_name: &str,
        _window_start: DateTime<Utc>,
        _window_end: DateTime<Utc>,
        _step_scope: Option<&MonitorStepSeriesScope>,
        extra_attributes: &[(String, String)],
    ) -> Result<Vec<SeriesSample>, String> {
        if metric_name == CRITERIA_FILTER_MATCH_METRIC_NAME {
            if let Some((_, key)) = extra_attributes
                .iter()
                .find(|(k, _)| k == CRITERIA_FILTER_KEY_ATTRIBUTE)
            {
                let entries = self.match_history.get(key).cloned().unwrap_or_default();
                return Ok(entries
                    .into_iter()
                    .map(|(time, matched)| SeriesSample {
                        time,
                        value: if matched { 1.0 } else { 0.0 },
                        probe_id: None,
                    })
                    .collect());
            }
        }
        Ok(self
            .metric_samples
            .get(metric_name)
            .cloned()
            .unwrap_or_default())
    }

    async fn record_match_history(
        &self,
        _project_id: Uuid,
        _monitor_id: Uuid,
        _probe_id: Option<Uuid>,
        _step_id: Option<&str>,
        checks: &[(String, bool, DateTime<Utc>)],
    ) -> Result<(), String> {
        if let Ok(mut guard) = self.recorded.lock() {
            for (k, m, _) in checks {
                guard.push((k.clone(), *m));
            }
        }
        if self.fail_record_history {
            return Err("simulated CH write failure".to_string());
        }
        Ok(())
    }
}

fn wrap_step(step_id: &str, criteria_list: Vec<Value>) -> (Map<String, Value>, Value) {
    let wrapped_crit: Vec<Value> = criteria_list
        .into_iter()
        .map(|c| json!({ "_type": "MonitorCriteriaInstance", "value": c }))
        .collect();
    let step = obj(json!({
        "id": step_id,
        "monitorCriteria": {
            "_type": "MonitorCriteria",
            "value": { "monitorCriteriaInstanceArray": wrapped_crit }
        }
    }));
    let steps = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": step }] }
    });
    (step, steps)
}

#[tokio::test]
async fn per_series_and_async_eval_cover_all_modes_and_recovery() -> TestResult {
    let now = DateTime::parse_from_rfc3339("2026-06-15T12:00:00Z")?.with_timezone(&Utc);
    let project_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();

    // --- Mode A: Server wildcard disks + inactive active-hours + non-wildcard + recovery hold + over-time disk ---
    let mut reader = FakeSeriesReader::default();
    reader.metric_samples.insert(
        "oneuptime.monitor.disk.usage".to_string(),
        vec![
            SeriesSample {
                time: now - ChronoDuration::minutes(2),
                value: 92.0,
                probe_id: None,
            },
            SeriesSample {
                time: now - ChronoDuration::minutes(1),
                value: 94.0,
                probe_id: None,
            },
            SeriesSample {
                time: now,
                value: 95.0,
                probe_id: None,
            },
        ],
    );
    let (srv_step, srv_steps) = wrap_step(
        "step-srv",
        vec![
            json!({
                "id": "c-disabled",
                "name": "Disabled",
                "isEnabled": false,
                "filters": []
            }),
            json!({
                "id": "c-inactive",
                "name": "Night Only",
                "filterCondition": "Any",
                "activeHours": {
                    "enabled": true,
                    "timezone": "UTC",
                    "days": ["Monday"],
                    "startTime": "01:00",
                    "endTime": "02:00"
                },
                "filters": [{
                    "checkOn": extra_check_on::DISK_USAGE_PERCENT,
                    "filterType": filter_type::GREATER_THAN,
                    "value": 50,
                    "serverMonitorOptions": { "diskPath": "*" }
                }]
            }),
            json!({
                "id": "c-disk-wild",
                "name": "Disk High",
                "changeMonitorStatus": true,
                "monitorStatusId": Uuid::new_v4().to_string(),
                "filterCondition": "All",
                "filters": [{
                    "checkOn": extra_check_on::DISK_USAGE_PERCENT,
                    "filterType": filter_type::GREATER_THAN,
                    "value": 85,
                    "evaluateOverTime": true,
                    "evaluateOverTimeOptions": { "evaluateOverTimeType": "Average", "timeValueInMinutes": 5 },
                    "serverMonitorOptions": { "diskPath": "*" }
                }],
                "recoveryFilters": [{
                    "checkOn": extra_check_on::DISK_USAGE_PERCENT,
                    "filterType": filter_type::LESS_THAN,
                    "value": 50,
                    "serverMonitorOptions": { "diskPath": "*" }
                }]
            }),
            json!({
                "id": "c-cpu-whole",
                "name": "CPU High",
                "filterCondition": "All",
                "filters": [{
                    "checkOn": extra_check_on::CPU_USAGE_PERCENT,
                    "filterType": filter_type::GREATER_THAN,
                    "value": 80
                }]
            }),
        ],
    );
    let srv_resp = json!({
        "basicInfrastructureMetrics": {
            "cpuMetrics": { "percentUsed": 88.0 },
            "diskMetrics": [
                { "diskPath": "/", "percentUsed": 95.0 },
                { "diskPath": "/var", "percentUsed": 40.0 }
            ]
        }
    });
    let ctx_srv = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: monitor_type::SERVER,
            now,
        },
        project_id,
        monitor_id,
        probe_id: None,
        monitoring_interval: Some("* * * * *"),
        monitor_steps: &srv_steps,
        keep_response_content: true,
        series_reader: Some(&reader),
        criteria_in_effect: None,
        receiving_coverage: None,
    };
    let (v_srv, sum_srv) = judge_step_async(&ctx_srv, &srv_step, &srv_resp).await?;
    assert!(v_srv.per_series_mode);
    assert!(v_srv.series_matches.len() >= 2);
    assert!(sum_srv.series_judged == Some(2));

    // --- Mode A2: Network Device wildcards (Interface + Transceiver + TableRow array & object) ---
    let (nd_step, nd_steps) = wrap_step(
        "step-nd",
        vec![
            json!({
                "id": "c-nd-inactive",
                "name": "Inactive ND",
                "activeHours": { "enabled": true, "timezone": "UTC", "days": ["Sunday"], "startTime": "01:00", "endTime": "02:00" },
                "filters": []
            }),
            json!({
                "id": "c-iface",
                "name": "Iface Down",
                "changeMonitorStatus": true,
                "monitorStatusId": Uuid::new_v4().to_string(),
                "filters": [{
                    "checkOn": extra_check_on::SNMP_INTERFACE_IS_DOWN,
                    "filterType": filter_type::TRUE,
                    "snmpMonitorOptions": { "interfaceName": "*" }
                }]
            }),
            json!({
                "id": "c-xcvr",
                "name": "Transceiver Alarm",
                "filters": [{
                    "checkOn": extra_check_on::SNMP_TRANSCEIVER_ALARM,
                    "filterType": filter_type::TRUE,
                    "snmpMonitorOptions": { "interfaceName": "*" }
                }]
            }),
            json!({
                "id": "c-tbl",
                "name": "Table Unhealthy",
                "filters": [{
                    "checkOn": extra_check_on::SNMP_TABLE_ROW_UNHEALTHY,
                    "filterType": filter_type::TRUE,
                    "snmpMonitorOptions": { "tableKey": "psu", "tableRow": "*" }
                }]
            }),
            json!({
                "id": "c-whole-nd",
                "name": "Walk OK",
                "filters": [{
                    "checkOn": extra_check_on::SNMP_WALK_SUCCEEDING,
                    "filterType": filter_type::TRUE
                }]
            }),
        ],
    );
    let nd_resp = json!({
        "snmpResponse": {
            "isOnline": true,
            "interfaces": [
                { "name": "Gi0/1", "alias": "Core", "isDown": true },
                { "name": "Gi0/1", "alias": "DupSkipped", "isDown": true }
            ],
            "transceivers": [
                { "interfaceName": "Te1/1", "isPresent": true, "health": "Alarm" }
            ],
            "tables": [{
                "key": "psu",
                "columns": [{ "oid": "1.2.3", "healthyValues": ["1"] }],
                "rows": [
                    { "name": "PSU-1", "label": "PSU-1", "index": "1", "cells": { "1.2.3": { "isHealthy": false } } }
                ]
            }]
        }
    });
    let ctx_nd = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: monitor_type::NETWORK_DEVICE,
            now,
        },
        project_id,
        monitor_id,
        probe_id: None,
        monitoring_interval: Some("* * * * *"),
        monitor_steps: &nd_steps,
        keep_response_content: false,
        series_reader: None,
        criteria_in_effect: None,
        receiving_coverage: None,
    };
    let (v_nd, sum_nd) = judge_step_async(&ctx_nd, &nd_step, &nd_resp).await?;
    assert!(v_nd.per_series_mode);
    assert!(sum_nd.series_judged == Some(3));
    assert!(v_nd.series_matches.len() >= 4);

    // --- Mode B: Metric seriesBreakdown + CriteriaInEffect recovery hold & release ---
    let fp_s1 = "fp-s1";
    let cie_hold = CriteriaInEffect::from_open_with_series(
        None,
        Vec::new(),
        vec![("c-m".to_string(), fp_s1.to_string())],
    );
    let (m_step, m_steps) = wrap_step(
        "step-m",
        vec![
            json!({
                "id": "c-m-inactive",
                "name": "Inactive",
                "activeHours": { "enabled": true, "timezone": "UTC", "days": ["Sunday"], "startTime": "01:00", "endTime": "02:00" },
                "filters": []
            }),
            json!({
                "id": "c-m",
                "name": "High Latency",
                "changeMonitorStatus": true,
                "createIncidents": true,
                "incidents": [{ "title": "High latency" }],
                "monitorStatusId": Uuid::new_v4().to_string(),
                "filters": [{
                    "checkOn": extra_check_on::METRIC_VALUE,
                    "filterType": filter_type::GREATER_THAN,
                    "value": 90
                }],
                "recoveryFilters": [{
                    "checkOn": extra_check_on::METRIC_VALUE,
                    "filterType": filter_type::LESS_THAN,
                    "value": 50
                }]
            }),
        ],
    );
    let m_resp = json!({
        "seriesBreakdown": [
            {
                "fingerprint": fp_s1,
                "labels": { "resource.host.name": "web-1", "extra": 42, "empty": Value::Null },
                "aggregatedResults": [{ "alias": "a", "data": [{ "timestamp": now.to_rfc3339(), "value": 70.0 }] }]
            },
            {
                "labels": { "resource.host.name": "web-2" },
                "metricResult": [{ "alias": "a", "data": [{ "timestamp": now.to_rfc3339(), "value": 99.0 }] }]
            }
        ]
    });
    let ctx_m = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: monitor_type::METRICS,
            now,
        },
        project_id,
        monitor_id,
        probe_id: None,
        monitoring_interval: Some("* * * * *"),
        monitor_steps: &m_steps,
        keep_response_content: false,
        series_reader: None,
        criteria_in_effect: Some(&cie_hold),
        receiving_coverage: None,
    };
    let (v_m, sum_m) = judge_step_async(&ctx_m, &m_step, &m_resp).await?;
    assert!(v_m.per_series_mode);
    // fp_s1 is held in recovery (value 70 is neither >90 nor <50), web-2 triggers >90!
    assert_eq!(v_m.series_matches.len(), 2);
    assert_eq!(sum_m.series_judged, Some(2));

    // --- Mode C: Logs groupBreakdown + resolvedByAttributes + context ---
    let (l_step, l_steps) = wrap_step(
        "step-log",
        vec![
            json!({
                "id": "c-log-inactive",
                "name": "Inactive",
                "activeHours": { "enabled": true, "timezone": "UTC", "days": ["Sunday"], "startTime": "01:00", "endTime": "02:00" },
                "filters": []
            }),
            json!({
                "id": "c-log",
                "name": "Error Logs",
                "changeMonitorStatus": true,
                "monitorStatusId": Uuid::new_v4().to_string(),
                "filters": [{
                    "checkOn": extra_check_on::LOG_COUNT,
                    "filterType": filter_type::GREATER_THAN,
                    "value": 0
                }]
            }),
        ],
    );
    let l_resp = json!({
        "hasResolvedByAttributes": true,
        "resolvedGroups": [
            { "fingerprint": "fp-resolved", "labels": { "service": "payments" } },
            { "labels": { "service": "checkout" } }
        ],
        "groupBreakdown": [{
            "labels": { "service": "api" },
            "count": 5,
            "context": { "device.name": "router-1" }
        }]
    });
    let ctx_l = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: monitor_type::LOGS,
            now,
        },
        project_id,
        monitor_id,
        probe_id: None,
        monitoring_interval: Some("* * * * *"),
        monitor_steps: &l_steps,
        keep_response_content: false,
        series_reader: None,
        criteria_in_effect: None,
        receiving_coverage: None,
    };
    let (v_l, _) = judge_step_async(&ctx_l, &l_step, &l_resp).await?;
    assert!(v_l.per_series_mode);
    assert_eq!(
        v_l.explicit_resolved_fingerprints.as_ref().map(Vec::len),
        Some(2)
    );
    assert_eq!(v_l.series_matches.len(), 1);

    // --- Non-per-series async: match_history + record_unjudged_match_history + record error + NoData Trigger ---
    let mut mh_reader = FakeSeriesReader {
        fail_record_history: true,
        ..FakeSeriesReader::default()
    };
    let f_body = json!({
        "checkOn": "Response Body",
        "filterType": filter_type::CONTAINS,
        "value": "ERROR",
        "evaluateOverTime": true,
        "evaluateOverTimeOptions": { "evaluateOverTimeType": "All Values", "timeValueInMinutes": 5 }
    });
    let f_body2 = json!({
        "checkOn": "Response Body",
        "filterType": filter_type::CONTAINS,
        "value": "WARN",
        "evaluateOverTime": true,
        "evaluateOverTimeOptions": { "evaluateOverTimeType": "Any Value", "timeValueInMinutes": 5 }
    });
    let f_rt_nodata = json!({
        "checkOn": "Response Time (in ms)",
        "filterType": filter_type::GREATER_THAN,
        "value": 500,
        "evaluateOverTime": true,
        "evaluateOverTimeOptions": { "evaluateOverTimeType": "Average", "timeValueInMinutes": 5, "onNoDataPolicy": "Trigger" }
    });
    let fkey1 = ou_monitor::history::match_history_filter_key("step-api", &obj(f_body.clone()));
    mh_reader.match_history.insert(
        fkey1,
        vec![
            (now - ChronoDuration::minutes(5), true),
            (now - ChronoDuration::minutes(4), true),
            (now - ChronoDuration::minutes(2), true),
        ],
    );
    let (api_step, api_steps) = wrap_step(
        "step-api",
        vec![
            json!({
                "id": "c-mh1",
                "name": "Body Error Over Time",
                "changeMonitorStatus": true,
                "monitorStatusId": Uuid::new_v4().to_string(),
                "filters": [f_body]
            }),
            json!({
                "id": "c-mh2",
                "name": "Unjudged Followup",
                "filters": [f_body2]
            }),
        ],
    );
    let api_resp = json!({ "responseBody": "ERROR and WARN" });
    let ctx_api = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: "API",
            now,
        },
        project_id,
        monitor_id,
        probe_id: Some(Uuid::new_v4()),
        monitoring_interval: Some("* * * * *"),
        monitor_steps: &api_steps,
        keep_response_content: true,
        series_reader: Some(&mh_reader),
        criteria_in_effect: None,
        receiving_coverage: None,
    };
    let (v_api, _) = judge_step_async(&ctx_api, &api_step, &api_resp).await?;
    assert_eq!(
        v_api.first_met.map(|met| met.criteria_id).as_deref(),
        Some("c-mh1")
    );
    // Both c-mh1 and unjudged c-mh2 recorded match history!
    assert_eq!(mh_reader.recorded.lock().map(|g| g.len()).unwrap_or(0), 2);

    // Without series_reader: NoData Trigger on metric over-time + Server Is Online silence + Email with ReceivingCoverage
    let (nodata_step, nodata_steps) = wrap_step(
        "step-nd2",
        vec![json!({ "id": "c-nd", "name": "NoData Trigger", "filters": [f_rt_nodata] })],
    );
    let ctx_no_reader = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: "API",
            now,
        },
        project_id,
        monitor_id,
        probe_id: None,
        monitoring_interval: Some("* * * * *"),
        monitor_steps: &nodata_steps,
        keep_response_content: false,
        series_reader: None,
        criteria_in_effect: None,
        receiving_coverage: None,
    };
    let (v_nd2, _) = judge_step_async(&ctx_no_reader, &nodata_step, &json!({})).await?;
    assert!(v_nd2.first_met.is_some());

    // Server Is Online with evaluateOverTime + no series reader (exempted from NoData Ignore)
    let (srv_sil_step, srv_sil_steps) = wrap_step(
        "step-srv-sil",
        vec![json!({
            "id": "c-sil",
            "name": "Server Offline",
            "filters": [{
                "checkOn": "Is Online",
                "filterType": filter_type::FALSE,
                "evaluateOverTime": true,
                "evaluateOverTimeOptions": { "evaluateOverTimeType": "All Values", "timeValueInMinutes": 5 }
            }]
        })],
    );
    let ctx_srv_sil = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: monitor_type::SERVER,
            now,
        },
        project_id,
        monitor_id,
        probe_id: None,
        monitoring_interval: Some("* * * * *"),
        monitor_steps: &srv_sil_steps,
        keep_response_content: false,
        series_reader: None,
        criteria_in_effect: None,
        receiving_coverage: None,
    };
    let (v_sil, _) = judge_step_async(&ctx_srv_sil, &srv_sil_step, &json!({})).await?;
    assert!(v_sil.first_met.is_some());

    // Incoming Email async check (ReceivingCoverage path is exercised in the live PG test below)
    let (em_step, em_steps) = wrap_step(
        "step-em",
        vec![json!({
            "id": "c-em",
            "name": "Email Recv",
            "filters": [
                { "checkOn": extra_check_on::EMAIL_RECEIVED_AT, "filterType": filter_type::RECEIVED_IN_MINUTES, "value": 15 }
            ]
        })],
    );
    let ctx_em = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: monitor_type::INCOMING_EMAIL,
            now,
        },
        project_id,
        monitor_id,
        probe_id: None,
        monitoring_interval: None,
        monitor_steps: &em_steps,
        keep_response_content: false,
        series_reader: None,
        criteria_in_effect: None,
        receiving_coverage: None,
    };
    let (v_em, _) = judge_step_async(
        &ctx_em,
        &em_step,
        &json!({ "emailReceivedAt": (now - ChronoDuration::minutes(2)).to_rfc3339() }),
    )
    .await?;
    assert!(v_em.first_met.is_some());

    Ok(())
}

// ============================================================================
// 5. Live PG + ClickHouse: TelemetryMonitorEvaluator + Extra Monitors
// ============================================================================

struct TestClickHouse {
    _clustered: Option<ou_testkit::TestClickHouseDatabase>,
    standalone_db: Option<(ClickHouseClient, String)>,
    client: ClickHouseClient,
}

impl TestClickHouse {
    async fn open() -> Result<Option<Self>, Box<dyn Error + Send + Sync>> {
        match fresh_clickhouse().await {
            Ok(Some((guard, client))) => Ok(Some(Self {
                _clustered: Some(guard),
                standalone_db: None,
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
                let db_name = format!("ou_cov_m2_{}", Uuid::new_v4().simple());
                admin
                    .execute(&format!("CREATE DATABASE IF NOT EXISTS {db_name}"))
                    .await?;
                let mut cfg = ClickHouseConfig::new(url);
                cfg.database = db_name.clone();
                let client = ClickHouseClient::new(cfg)?;
                for ddl in [
                    "CREATE TABLE MonitorLogV4 (
                        _id String, createdAt DateTime, projectId String, monitorId String,
                        time DateTime64(9), logBody String, retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, monitorId, time)",
                    "CREATE TABLE MetricItemV3 (
                        _id String, createdAt DateTime, projectId String, primaryEntityId String,
                        primaryEntityType LowCardinality(Nullable(String)),
                        name String, time DateTime64(9), timeUnixNano UInt64,
                        startTime Nullable(DateTime64(9)), startTimeUnixNano Nullable(UInt64),
                        aggregationTemporality LowCardinality(Nullable(String)),
                        metricPointType LowCardinality(Nullable(String)),
                        attributes Map(String, String),
                        attributeKeys Array(String) DEFAULT mapKeys(attributes),
                        entityKeys Array(String),
                        count Nullable(Int64), sum Nullable(Float64),
                        value Nullable(Float64), min Nullable(Float64), max Nullable(Float64),
                        bucketCounts Array(Int64), explicitBounds Array(Float64),
                        scale Nullable(Int32), zeroCount Nullable(Int64),
                        positiveOffset Nullable(Int32), positiveBucketCounts Array(Int64),
                        negativeOffset Nullable(Int32), negativeBucketCounts Array(Int64),
                        summaryQuantiles Array(Float64), summaryValues Array(Float64),
                        retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, name, time)",
                    "CREATE TABLE LogItemV3 (
                        _id String, createdAt DateTime, projectId String, primaryEntityId String,
                        time DateTime64(9), severityText String, body String,
                        attributes Map(String, String), entityKeys Array(String),
                        retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, time)",
                    "CREATE TABLE SpanItemV3 (
                        _id String, createdAt DateTime, projectId String, primaryEntityId String,
                        startTime DateTime64(9), name String, statusCode Int32,
                        durationUnixNano UInt64, sessionId String,
                        attributes Map(String, String),
                        attributeKeys Array(String) DEFAULT mapKeys(attributes),
                        entityKeys Array(String),
                        isLlmSpan UInt8, llmRequestModel String, llmResponseModel String,
                        llmSystem String, llmCallKind String, llmIssues Array(String),
                        hasException Bool,
                        retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, startTime)",
                    "CREATE TABLE ExceptionItemV3 (
                        _id String, createdAt DateTime, projectId String, primaryEntityId String,
                        time DateTime64(9), fingerprint String, exceptionType String,
                        spanName Nullable(String),
                        message String, environment String, escaped Bool, sessionId String,
                        duplicateOf String, attributes Map(String, String),
                        entityKeys Array(String),
                        retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, time)",
                    "CREATE TABLE ProfileItemV3 (
                        _id String, createdAt DateTime, projectId String, primaryEntityId String,
                        profileId String, startTime DateTime64(9), profileType String,
                        unit String DEFAULT '', sampleCount Int32 DEFAULT 0,
                        attributes Map(String, String), entityKeys Array(String),
                        retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, startTime)",
                    "CREATE TABLE ProfileSampleItemV3 (
                        _id String, createdAt DateTime, projectId String, profileId String,
                        time DateTime64(9), value Int64, stacktrace Array(String),
                        stacktraceHash String DEFAULT '',
                        retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, time)",
                    "CREATE TABLE ProfileStackV1 (
                        projectId String, stacktraceHash String, stacktrace Array(String),
                        retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, stacktraceHash)",
                    "CREATE TABLE SecurityEventItemV1 (
                        _id String, createdAt DateTime, projectId String, primaryEntityId String,
                        time DateTime64(9), severityName String, categoryName String,
                        className String, vendorName String, productName String,
                        ruleId String, message String,
                        attributes Map(String, String),
                        attributeKeys Array(String) DEFAULT mapKeys(attributes),
                        retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, time)",
                ] {
                    client.execute(ddl).await?;
                }
                Ok(Some(Self {
                    _clustered: None,
                    standalone_db: Some((admin, db_name)),
                    client,
                }))
            }
            Err(e) => Err(Box::new(e)),
        }
    }
}

impl Drop for TestClickHouse {
    fn drop(&mut self) {
        if let Some((admin, db_name)) = self.standalone_db.take() {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = admin
                        .execute(&format!("DROP DATABASE IF EXISTS {db_name}"))
                        .await;
                });
            }
        }
    }
}

async fn seed_project_and_statuses(
    pool: &PgPool,
) -> Result<(Uuid, Uuid, Uuid), Box<dyn Error + Send + Sync>> {
    let project_id = Uuid::new_v4();
    let op_id = Uuid::new_v4();
    let down_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'CovM2', $2, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("covm2-{}", project_id.simple()))
    .execute(pool)
    .await?;

    for (sid, name, is_op, is_off, prio) in [
        (op_id, "Operational", true, false, 1i16),
        (down_id, "Offline", false, true, 2i16),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "isOfflineState", "priority", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, '#00ff00', $5, $6, $7, NOW(), NOW())"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(format!("{}-{}", name.to_lowercase(), sid.simple()))
        .bind(is_op)
        .bind(is_off)
        .bind(prio)
        .execute(pool)
        .await?;
    }
    Ok((project_id, op_id, down_id))
}

/// What starts the workflows of `pool`, by the plans of their projects that `standing` tells.
pub(crate) fn workflow_runs(pool: &PgPool, standing: Arc<dyn AuthResolver>) -> PgRunQueue {
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let service = Arc::new(PgService::new(executor, PgServiceConfig::default()));
    let jobs = Arc::new(PgQueueBackend::new(pool.clone()));
    PgRunQueue::new(pool.clone(), service, standing, jobs)
}

/// The JSON that a run started by [`workflow_runs`] keeps, which the database holds as `stored`:
/// encrypted.
fn values_kept_as(stored: &str) -> Result<String, Box<dyn Error + Send + Sync>> {
    assert!(stored.starts_with(ENCRYPTED_VALUE_PREFIX), "{stored}");
    Ok(
        decrypt_strict(stored, &PgServiceConfig::default().encryption_secret)
            .ok_or("not encrypted with this secret")?,
    )
}

async fn insert_monitor(
    pool: &PgPool,
    project_id: Uuid,
    status_id: Uuid,
    mtype: &str,
    steps: Value,
) -> Result<Uuid, Box<dyn Error + Send + Sync>> {
    let monitor_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "monitorSteps", "monitoringInterval",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, $5, $6, $7, '* * * * *', NOW(), NOW())"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("M-{mtype}"))
    .bind(format!("m-{}", monitor_id.simple()))
    .bind(mtype)
    .bind(status_id)
    .bind(steps)
    .execute(pool)
    .await?;
    Ok(monitor_id)
}

#[tokio::test]
async fn telemetry_evaluator_and_extra_monitors_live_pg_ch() -> TestResult {
    let Some((_pg_guard, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some(ch) = TestClickHouse::open().await? else {
        return Ok(());
    };

    let (project_id, op_id, down_id) = seed_project_and_statuses(&pool).await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let core_store = Arc::new(InMemoryCoreStore::new());
    let core = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        Arc::new(InMemoryAuthResolver::new("covm2-jwt")),
        core_store.clone(),
    ));
    let writer = Arc::new(CoreStatusWriter::new(core));
    let evaluator = PgMonitorEvaluator::new(
        pool.clone(),
        writer,
        MonitorRecords::new(pool.clone(), service, &EnvSource::new()),
        Arc::new(LocalCacheBackend::new(1024)),
    );
    let tel = Arc::new(TelemetryMonitorEvaluator::new(
        pool.clone(),
        ch.client.clone(),
        evaluator.clone(),
    ));

    // Also exercise ReceivingCoverage path for Incoming Email in judge_step_async
    let cov = ReceivingCoverage::new(pool.clone());
    let now_cov = Utc::now();
    let (em_cov_step, em_cov_steps) = wrap_step(
        "step-em-cov",
        vec![json!({
            "id": "c-em-cov",
            "name": "Email Recv Cov",
            "filters": [
                { "checkOn": extra_check_on::EMAIL_RECEIVED_AT, "filterType": filter_type::RECEIVED_IN_MINUTES, "value": 15 }
            ]
        })],
    );
    let ctx_em_cov = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: monitor_type::INCOMING_EMAIL,
            now: now_cov,
        },
        project_id,
        monitor_id: Uuid::new_v4(),
        probe_id: None,
        monitoring_interval: None,
        monitor_steps: &em_cov_steps,
        keep_response_content: false,
        series_reader: None,
        criteria_in_effect: None,
        receiving_coverage: Some(&cov),
    };
    let (v_em_cov, _) = judge_step_async(
        &ctx_em_cov,
        &em_cov_step,
        &json!({ "emailReceivedAt": (now_cov - ChronoDuration::minutes(2)).to_rfc3339() }),
    )
    .await?;
    assert!(v_em_cov.first_met.is_some());

    let now = Utc::now();
    let created_str = format_ch_datetime(now);
    let ret_str = format_ch_retention_date(now, 15);
    let recent_ts = format_ch_datetime64(now - ChronoDuration::seconds(30));
    let hist_ts = format_ch_datetime64(now - ChronoDuration::days(2));
    let svc_id = Uuid::new_v4();

    // Seed ClickHouse telemetry rows across Logs, Spans (normal + quiet historical + LLM),
    // Exceptions (active + resolved), Profiles + Samples, Security Events, Metrics (with formulas + OpenStack + K8s).
    ch.client
        .execute(&format!(
            "INSERT INTO LogItemV3 (_id, createdAt, projectId, primaryEntityId, time, severityText, body, attributes, entityKeys, retentionDate) VALUES \
             ('{id1}', '{created_str}', '{project_id}', '{svc_id}', '{recent_ts}', 'ERROR', 'boom', {{'env': 'prod', 'service': 'api'}}, ['ek-1'], '{ret_str}'), \
             ('{id2}', '{created_str}', '{project_id}', '{svc_id}', '{hist_ts}', 'ERROR', 'boom', {{'env': 'prod', 'service': 'api'}}, ['ek-1'], '{ret_str}')",
            id1 = Uuid::new_v4(),
            id2 = Uuid::new_v4(),
        ))
        .await?;

    ch.client
        .execute(&format!(
            "INSERT INTO SpanItemV3 (_id, createdAt, projectId, primaryEntityId, startTime, name, statusCode, durationUnixNano, sessionId, attributes, entityKeys, isLlmSpan, llmRequestModel, llmResponseModel, llmSystem, llmCallKind, llmIssues, hasException, retentionDate) VALUES \
             ('{id1}', '{created_str}', '{project_id}', '{svc_id}', '{recent_ts}', 'POST /pay', 2, 5000000000, 'sess-1', {{'service': 'pay', 'resource.device.name': 'edge-1', 'resource.device.model.name': 'rPi', 'resource.app.install.id': 'inst-1'}}, ['ek-1'], 1, 'gpt-4o', 'gpt-4o', 'openai', 'chat', ['refused', 'cut_off', 'empty', 'flagged', 'custom_issue'], true, '{ret_str}'), \
             ('{id2}', '{created_str}', '{project_id}', '{svc_id}', '{hist_ts}', 'POST /pay', 2, 5000000000, 'sess-2', {{'service': 'quiet-svc', 'resource.device.name': 'edge-2', 'resource.device.model.name': 'x86'}}, ['ek-1'], 0, '', '', '', '', [], false, '{ret_str}')",
            id1 = Uuid::new_v4(),
            id2 = Uuid::new_v4(),
        ))
        .await?;

    ch.client
        .execute(&format!(
            "INSERT INTO ExceptionItemV3 (_id, createdAt, projectId, primaryEntityId, time, fingerprint, exceptionType, message, environment, escaped, sessionId, attributes, entityKeys, retentionDate) VALUES \
             ('{id1}', '{created_str}', '{project_id}', '{svc_id}', '{recent_ts}', 'fp-active', 'TypeError', 'bad null', 'prod', true, 'sess-1', {{'resource.app.install.id': 'inst-1'}}, ['ek-1'], '{ret_str}'), \
             ('{id2}', '{created_str}', '{project_id}', '{svc_id}', '{recent_ts}', 'fp-resolved', 'TypeError', 'old bug', 'prod', true, 'sess-1', {{}}, ['ek-1'], '{ret_str}'), \
             ('{id3}', '{created_str}', '{project_id}', '{svc_id}', '{hist_ts}', 'fp-active', 'TypeError', 'bad null', 'prod', true, 'sess-2', {{}}, ['ek-1'], '{ret_str}')",
            id1 = Uuid::new_v4(),
            id2 = Uuid::new_v4(),
            id3 = Uuid::new_v4(),
        ))
        .await?;

    let prof_id = Uuid::new_v4().to_string();
    ch.client
        .execute(&format!(
            "INSERT INTO ProfileItemV3 (_id, createdAt, projectId, primaryEntityId, profileId, startTime, profileType, attributes, entityKeys, retentionDate) VALUES \
             ('{id1}', '{created_str}', '{project_id}', '{svc_id}', '{prof_id}', '{recent_ts}', 'cpu', {{'env': 'prod'}}, ['ek-1'], '{ret_str}')",
            id1 = Uuid::new_v4(),
        ))
        .await?;
    ch.client
        .execute(&format!(
            "INSERT INTO ProfileSampleItemV3 (_id, createdAt, projectId, profileId, time, value, stacktrace, retentionDate) VALUES \
             ('{id1}', '{created_str}', '{project_id}', '{prof_id}', '{recent_ts}', 80, ['main', 'hot_loop'], '{ret_str}'), \
             ('{id2}', '{created_str}', '{project_id}', '{prof_id}', '{recent_ts}', 20, ['main', 'cold_fn'], '{ret_str}')",
            id1 = Uuid::new_v4(),
            id2 = Uuid::new_v4(),
        ))
        .await?;

    ch.client
        .execute(&format!(
            "INSERT INTO SecurityEventItemV1 (_id, createdAt, projectId, primaryEntityId, time, severityName, categoryName, className, vendorName, ruleId, message, attributes, retentionDate) VALUES \
             ('{id1}', '{created_str}', '{project_id}', '{svc_id}', '{recent_ts}', 'High', 'Auth', 'Login', 'Okta', 'rule-42', 'brute force detected', {{'ip': '1.2.3.4'}}, '{ret_str}')",
            id1 = Uuid::new_v4(),
        ))
        .await?;

    // Metrics: normal + formula + OpenStack neutron alias + K8s finished pod exclusion
    ch.client
        .execute(&format!(
            "INSERT INTO MetricItemV3 (_id, createdAt, projectId, primaryEntityId, name, time, attributes, entityKeys, count, sum, value, min, max, bucketCounts, explicitBounds, retentionDate) VALUES \
             ('{id1}', '{created_str}', '{project_id}', '{svc_id}', 'app.bytes', '{recent_ts}', {{'resource.host.name': 'host-1'}}, [], 1, 1048576.0, 1048576.0, 1048576.0, 1048576.0, [], [], '{ret_str}'), \
             ('{id2}', '{created_str}', '{project_id}', '{svc_id}', 'app.bytes', '{hist_ts}', {{'resource.host.name': 'host-1'}}, [], 1, 1024.0, 1024.0, 1024.0, 1024.0, [], [], '{ret_str}'), \
             ('{id3}', '{created_str}', '{project_id}', '{svc_id}', 'openstack_neutron_network', '{recent_ts}', {{'id': 'net-1', 'name': 'public', 'openstack.cloud.id': 'cloud-1'}}, [], 1, 1.0, 1.0, 1.0, 1.0, [], [], '{ret_str}'), \
             ('{id4}', '{created_str}', '{project_id}', '{svc_id}', 'k8s.container.cpu_request', '{recent_ts}', {{'resource.k8s.pod.uid': 'pod-live'}}, [], 1, 0.5, 0.5, 0.5, 0.5, [], [], '{ret_str}'), \
             ('{id5}', '{created_str}', '{project_id}', '{svc_id}', 'k8s.pod.phase', '{recent_ts}', {{'resource.k8s.pod.uid': 'pod-done'}}, [], 1, 3.0, 3.0, 3.0, 3.0, [], [], '{ret_str}')",
            id1 = Uuid::new_v4(),
            id2 = Uuid::new_v4(),
            id3 = Uuid::new_v4(),
            id4 = Uuid::new_v4(),
            id5 = Uuid::new_v4(),
        ))
        .await?;

    // Seed PG TelemetryException (resolved group + active group) & Host for absence injection
    let resolved_ex_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryException" (
               "_id", "version", "projectId", "primaryEntityId", "fingerprint", "exceptionType", "message",
               "isResolved", "isArchived", "unhandled", "occuranceCount", "errorClass", "errorClassSource",
               "firstSeenAt", "lastSeenAt", "createdAt", "updatedAt"
           )
           VALUES ($1, 1, $2, $5, 'fp-resolved', 'TypeError', 'old bug', true, false, true, 1, 'unknown', 'rule', $3, $3, NOW(), NOW()),
                  ($4, 1, $2, $5, 'fp-active', 'TypeError', 'bad null', false, false, true, 1, 'unknown', 'rule', $3, $3, NOW(), NOW())"#,
    )
    .bind(resolved_ex_id)
    .bind(project_id)
    .bind(now - ChronoDuration::seconds(20))
    .bind(Uuid::new_v4())
    .bind(svc_id)
    .execute(&pool)
    .await?;

    // 1. Grouped Logs WITHOUT resolvedByAttributes + anomaly baseline
    let log_step = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": {
            "id": "s-log",
            "logMonitor": {
                "lastXSecondsOfLogs": 300,
                "telemetryServiceIds": [svc_id.to_string()],
                "entityKeys": ["ek-1"],
                "groupByAttributes": ["service"]
            },
            "monitorCriteria": { "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [{
                "_type": "MonitorCriteriaInstance", "value": {
                    "id": "c-log", "name": "Log Alert", "changeMonitorStatus": true, "monitorStatusId": down_id.to_string(),
                    "filters": [{
                        "checkOn": extra_check_on::LOG_COUNT,
                        "filterType": extra_filter_type::ANOMALOUSLY_HIGH,
                        "metricMonitorOptions": { "anomalyDetection": { "windowDays": 7 } }
                    }]
                }
            }] } }
        } }] }
    });
    let m_log = insert_monitor(&pool, project_id, op_id, monitor_type::LOGS, log_step).await?;
    let _ = tel.evaluate_monitor(m_log, now).await?;

    // 2. Grouped Traces with quiet-group absence (filter matches zero) + anomaly + statuses + minDuration
    let trace_step = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": {
            "id": "s-tr",
            "traceMonitor": {
                "lastXSecondsOfSpans": 300,
                "telemetryServiceIds": [svc_id.to_string()],
                "entityKeys": ["ek-1"],
                "spanName": "POST",
                "spanStatuses": ["error", "ok", "unset", 2],
                "minimumDurationInMs": 1000,
                "groupByAttributes": ["service"]
            },
            "monitorCriteria": { "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [{
                "_type": "MonitorCriteriaInstance", "value": {
                    "id": "c-tr", "name": "Quiet Trace", "changeMonitorStatus": true, "monitorStatusId": down_id.to_string(),
                    "filters": [
                        { "checkOn": extra_check_on::SPAN_COUNT, "filterType": filter_type::EQUAL_TO, "value": 0 },
                        { "checkOn": extra_check_on::SPAN_COUNT, "filterType": extra_filter_type::ANOMALOUSLY_HIGH, "metricMonitorOptions": { "anomalyDetection": { "windowDays": 7 } } }
                    ]
                }
            }] } }
        } }] }
    });
    let m_tr = insert_monitor(&pool, project_id, op_id, monitor_type::TRACES, trace_step).await?;
    let _ = tel.evaluate_monitor(m_tr, now).await?;

    // 3. Exceptions: short-circuit (exceptionTypes subset of excludedExceptionTypes) + full PG-excluded path
    let ex_sc_step = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": {
            "id": "s-ex-sc",
            "exceptionMonitor": { "exceptionTypes": ["TypeError"], "excludedExceptionTypes": ["TypeError"] },
            "monitorCriteria": { "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [] } }
        } }] }
    });
    let m_ex_sc = insert_monitor(
        &pool,
        project_id,
        op_id,
        monitor_type::EXCEPTIONS,
        ex_sc_step,
    )
    .await?;
    let _ = tel.evaluate_monitor(m_ex_sc, now).await?;

    let ex_full_step = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": {
            "id": "s-ex-full",
            "exceptionMonitor": {
                "lastXSecondsOfExceptions": 300,
                "telemetryServiceIds": [svc_id.to_string()],
                "entityKeys": ["ek-1"],
                "environments": ["prod"],
                "unhandledOnly": true,
                "excludedExceptionTypes": ["SyntaxError"],
                "message": "bad",
                "includeResolved": false,
                "includeArchived": false
            },
            "monitorCriteria": { "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [{
                "_type": "MonitorCriteriaInstance", "value": {
                    "id": "c-ex", "name": "Ex", "filters": [{
                        "checkOn": extra_check_on::EXCEPTION_COUNT,
                        "filterType": extra_filter_type::ANOMALOUSLY_HIGH,
                        "metricMonitorOptions": { "anomalyDetection": { "windowDays": 7 } }
                    }]
                }
            }] } }
        } }] }
    });
    let m_ex_full = insert_monitor(
        &pool,
        project_id,
        op_id,
        monitor_type::EXCEPTIONS,
        ex_full_step,
    )
    .await?;
    let _ = tel.evaluate_monitor(m_ex_full, now).await?;

    // 4. Profiles (with functionName share) + Security Events + LLM (all issue types + slowAnswerSeconds)
    let prof_step = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": {
            "id": "s-prof",
            "profileMonitor": {
                "lastXSecondsOfProfiles": 300,
                "telemetryServiceIds": [svc_id.to_string()],
                "entityKeys": ["ek-1"],
                "profileType": "cpu",
                "functionName": "hot_loop",
                "attributes": { "env": "prod" }
            },
            "monitorCriteria": { "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [] } }
        } }] }
    });
    let m_prof =
        insert_monitor(&pool, project_id, op_id, monitor_type::PROFILES, prof_step).await?;
    let _ = tel.evaluate_monitor(m_prof, now).await?;

    let sec_step = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": {
            "id": "s-sec",
            "securityEventsMonitor": {
                "lastXSecondsOfEvents": 300,
                "telemetryServiceIds": [svc_id.to_string()],
                "severityNames": ["High"],
                "categoryNames": ["Auth"],
                "classNames": ["Login"],
                "vendorNames": ["Okta"],
                "ruleId": "rule-42",
                "messageContains": "brute",
                "attributes": { "ip": "1.2.3.4" }
            },
            "monitorCriteria": { "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [] } }
        } }] }
    });
    let m_sec = insert_monitor(
        &pool,
        project_id,
        op_id,
        monitor_type::SECURITY_EVENTS,
        sec_step,
    )
    .await?;
    let _ = tel.evaluate_monitor(m_sec, now).await?;

    let llm_step = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": {
            "id": "s-llm",
            "llmMonitor": {
                "lastXSecondsOfCalls": 300,
                "telemetryServiceIds": [svc_id.to_string()],
                "model": "gpt-4o",
                "llmSystems": ["openai"],
                "issues": ["failed", "refused", "cut_off", "empty", "flagged", "custom_issue"],
                "slowAnswerSeconds": 2.0
            },
            "monitorCriteria": { "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [] } }
        } }] }
    });
    let m_llm = insert_monitor(&pool, project_id, op_id, monitor_type::LLM, llm_step).await?;
    let _ = tel.evaluate_monitor(m_llm, now).await?;

    // 5. Metrics (grouped + formula + legend unit + anomaly baseline + judgeLatestReading + OpenStack alias + K8s finished pod + PromQL)
    let metric_step = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": {
            "id": "s-met",
            "metricMonitor": {
                "lastXSecondsOfMetrics": 300,
                "judgeLatestReading": true,
                "metricViewConfig": {
                    "queryConfigs": [
                        {
                            "metricAliasData": { "metricVariable": "a", "legendUnit": "KB" },
                            "metricQueryData": {
                                "filterData": { "metricName": "app.bytes", "aggregationType": "Avg" },
                                "groupBy": { "resource.host.name": true }
                            }
                        },
                        {
                            "metricAliasData": { "metricVariable": "b" },
                            "metricQueryData": { "filterData": { "metricName": "app.bytes", "aggregationType": "Max" } }
                        }
                    ],
                    "formulaConfigs": [{
                        "metricAliasData": { "metricVariable": "ratio" },
                        "metricFormulaData": { "metricFormula": "$a / 2" }
                    }]
                }
            },
            "monitorCriteria": { "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [{
                "_type": "MonitorCriteriaInstance", "value": {
                    "id": "c-met", "name": "Anom",
                    "filters": [{ "checkOn": extra_check_on::METRIC_VALUE, "filterType": extra_filter_type::ANOMALOUSLY_HIGH, "metricMonitorOptions": { "anomalyDetection": { "windowDays": 7 } } }]
                }
            }] } }
        } }] }
    });
    let m_met =
        insert_monitor(&pool, project_id, op_id, monitor_type::METRICS, metric_step).await?;
    let _ = tel.evaluate_monitor(m_met, now).await?;

    let os_step = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": {
            "id": "s-os",
            "openStackMonitor": {
                "lastXSecondsOfMetrics": 300,
                "metricViewConfig": {
                    "queryConfigs": [{
                        "metricAliasData": { "metricVariable": "n" },
                        "metricQueryData": {
                            "filterData": { "metricName": "openstack_neutron_network" },
                            "groupBy": { "network_id": true, "network_name": true }
                        }
                    }]
                }
            },
            "monitorCriteria": { "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [] } }
        } }] }
    });
    let m_os = insert_monitor(&pool, project_id, op_id, monitor_type::OPENSTACK, os_step).await?;
    let _ = tel.evaluate_monitor(m_os, now).await?;

    let k8s_step = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": {
            "id": "s-k8s",
            "kubernetesMonitor": {
                "lastXSecondsOfMetrics": 300,
                "aggregatesWholeWindow": true,
                "metricViewConfig": {
                    "queryConfigs": [{
                        "metricAliasData": { "metricVariable": "c" },
                        "metricQueryData": { "filterData": { "metricName": "k8s.container.cpu_request" } }
                    }]
                }
            },
            "monitorCriteria": { "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [] } }
        } }] }
    });
    let m_k8s =
        insert_monitor(&pool, project_id, op_id, monitor_type::KUBERNETES, k8s_step).await?;
    let _ = tel.evaluate_monitor(m_k8s, now).await?;

    let promql_step = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": {
            "id": "s-pql",
            "metricMonitor": { "queryLanguage": "PromQL", "promQLQuery": "avg(app.bytes)" },
            "monitorCriteria": { "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [] } }
        } }] }
    });
    let m_pql =
        insert_monitor(&pool, project_id, op_id, monitor_type::METRICS, promql_step).await?;
    let _ = tel.evaluate_monitor(m_pql, now).await?;

    // Worker job & sweep executors (inline + queued + register)
    let job = TelemetryMonitorEvaluationJob::new(Arc::clone(&tel));
    let ctx_missing = WorkerJobContext::new(
        "TelemetryMonitorEvaluation",
        QueueName::TelemetryMonitorEvaluation,
        json!({ "data": { "monitorId": Uuid::new_v4().to_string() } }),
        JobDeadline::with_timeout(std::time::Duration::from_secs(30)),
    );
    job.run(ctx_missing).await?;
    let ctx_sweep = WorkerJobContext::new(
        "TelemetryMonitorEvaluation",
        QueueName::TelemetryMonitorEvaluation,
        json!({}),
        JobDeadline::with_timeout(std::time::Duration::from_secs(30)),
    );
    job.run(ctx_sweep.clone()).await?;

    let queued_exec = Arc::new(TelemetryMonitorSweepExecutor::new(Arc::clone(&tel)));
    let mut reg = DomainExecutorRegistry::new(queued_exec.clone());
    register_telemetry_monitor_executor(&mut reg, Arc::clone(&tel));
    let inline_exec =
        TelemetryMonitorSweepExecutor::new(Arc::clone(&tel)).with_inline_execution(true);
    static DUMMY_SPEC: JobSpec = JobSpec {
        name: "TelemetryMonitor:Sweep",
        domain: JobDomain::Monitor,
        kind: JobKind::OneOff,
        queue: QueueName::Worker,
        timeout_ms: 60_000,
        allow_overlap: false,
        is_enterprise: false,
    };
    let _ = inline_exec.execute(&DUMMY_SPEC, &ctx_sweep).await?;
    let _ = queued_exec.execute(&DUMMY_SPEC, &ctx_sweep).await?;

    // --- Extra monitors: ServerMonitorIngestJob, CheckServerOnlineStatusExecutor,
    //     IncomingEmailIngestJob (workflow + custom + retired + paused), ProbeStatusMonitorEvaluator ---
    assert_eq!(
        unwrap_server_monitor_payload(
            &json!({ "serverMonitorResponse": { "serverMonitorResponse": { "hostname": "h1" } } })
        )
        .get("hostname")
        .and_then(Value::as_str),
        Some("h1")
    );
    assert_eq!(step_lookback_seconds("UnknownType", &Map::new()), 300);
    assert_eq!(
        normalize_probe_ids(Some(&json!(["  A ", "a", "", 123, "B"]))),
        vec!["A".to_string(), "B".to_string()]
    );

    let keys = MonitorKeys::new(pool.clone(), KeySecrets::new("cov-m2-secret", None));
    let srv_ingest = ServerMonitorIngestJob::new(evaluator.clone(), keys.clone());
    assert!(srv_ingest.apply(&json!({})).await.is_err());
    assert!(srv_ingest
        .apply(&json!({ "secretKey": "nonexistent" }))
        .await
        .is_err());

    let srv_steps = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": {
            "id": "s-srv",
            "monitorCriteria": { "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [{
                "_type": "MonitorCriteriaInstance", "value": {
                    "id": "c-srv-off", "name": "Offline", "changeMonitorStatus": true, "monitorStatusId": down_id.to_string(),
                    "filters": [{ "checkOn": "Is Online", "filterType": filter_type::FALSE }]
                }
            }] } }
        } }] }
    });
    assert!(should_process_server_monitor(&srv_steps));
    let m_srv = insert_monitor(&pool, project_id, op_id, monitor_type::SERVER, srv_steps).await?;
    core_store
        .upsert_monitor(MonitorRecord {
            id: m_srv.to_string(),
            project_id: project_id.to_string(),
            name: "M-Server".to_string(),
            monitor_type: monitor_type::SERVER.to_string(),
            current_monitor_status_id: op_id.to_string(),
            is_active: true,
            is_monitoring_off: false,
            ..MonitorRecord::default()
        })
        .await?;
    let srv_secret = Uuid::new_v4();
    sqlx::query(
        r#"UPDATE "Monitor" SET "serverMonitorSecretKey" = $2, "serverMonitorRequestReceivedAt" = $3 WHERE "_id" = $1"#,
    )
    .bind(m_srv)
    .bind(srv_secret)
    .bind(now - ChronoDuration::minutes(10))
    .execute(&pool)
    .await?;

    let online_exec = Arc::new(
        CheckServerOnlineStatusExecutor::new(
            pool.clone(),
            evaluator.clone(),
            Arc::new(LocalCacheBackend::new(1024)),
            Arc::new(LocalCacheBackend::new(1024)),
        )
        .with_stale_cutoff_minutes(2),
    );
    register_server_monitor_executor(&mut reg, Arc::clone(&online_exec));
    let checked = online_exec.execute(&DUMMY_SPEC, &ctx_sweep).await?;
    assert_eq!(checked.records_processed, 1, "{}", checked.summary);

    // Pause server monitor and verify ingest records not_evaluated
    sqlx::query(r#"UPDATE "Monitor" SET "disableActiveMonitoring" = true WHERE "_id" = $1"#)
        .bind(m_srv)
        .execute(&pool)
        .await?;
    let paused_res = srv_ingest
        .apply(&json!({
            "secretKey": srv_secret.to_string(),
            "serverMonitorResponse": { "hostname": "box-1", "secretKey": srv_secret.to_string() }
        }))
        .await?;
    assert!(paused_res.is_none());

    // IncomingEmailIngestJob: build_workflow_trigger_email secret masking + live workflow delivery
    let wf_secret = "super-secret-wf-key-123";
    let masked = build_workflow_trigger_email(
        &json!({
            "emailFrom": "sender@example.com",
            "emailTo": format!("workflow-{wf_secret}@in.example.com, ops@example.com"),
            "emailCcAddresses": ["cc@example.com"],
            "emailSubject": format!("Alert {wf_secret}"),
            "emailBody": format!("Body with {}", wf_secret.to_uppercase()),
            "emailBodyHtml": "<p>hi</p>",
            "emailHeaders": { "X-Key": wf_secret },
            "attachments": [{ "name": wf_secret }]
        }),
        wf_secret,
        now,
    );
    assert!(!masked.to_string().to_lowercase().contains(wf_secret));

    let wf_id = Uuid::new_v4();
    let wf_key_uuid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "isEnabled", "isArchived", "triggerId", "incomingEmailSecretKey", "graph", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'MailWF', $3, true, false, 'incoming-email', $4, '{}'::jsonb, NOW(), NOW())"#,
    )
    .bind(wf_id)
    .bind(project_id)
    .bind(format!("mailwf-{}", wf_id.simple()))
    .bind(wf_key_uuid)
    .execute(&pool)
    .await?;

    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let standing = Arc::new(InMemoryAuthResolver::new("cov-m2-runs"));
    let email_job = IncomingEmailIngestJob::new(evaluator.clone(), keys.clone())
        .with_workflow_runs(Arc::new(workflow_runs(&pool, standing)));
    assert!(email_job.apply(&json!({})).await.is_err());
    // Unknown workflow key -> ignored cleanly
    assert!(email_job
        .apply(&json!({ "workflowSecretKey": Uuid::new_v4().to_string() }))
        .await?
        .is_none());
    // Active workflow key -> creates WorkflowLog & enqueues job with normalized fields
    // and cross-resource monitor/workflow bearer keys redacted.
    let cross_monitor_uuid = Uuid::new_v4();
    let cross_workflow_uuid = Uuid::new_v4();
    assert!(email_job
        .apply(&json!({
            "workflowSecretKey": wf_key_uuid.to_string(),
            "emailFrom": "alert@ext.test",
            "emailToAddresses": [
                format!("workflow-{wf_key_uuid}@inbound.test"),
                format!("monitor-{cross_monitor_uuid}@inbound.test")
            ],
            "emailCcAddresses": [format!("workflow-{cross_workflow_uuid}@inbound.test")],
            "emailSubject": "Trigger me",
            "emailBody": format!("See monitor-{cross_monitor_uuid}"),
            "emailBodyHtml": "<p>Trigger</p>",
            "emailHeaders": { "X-Trace-Id": "abc-123", "Delivered-To": "workflow-ok@inbound.test" }
        }))
        .await?
        .is_none());
    let log_row: Option<(Option<String>,)> = sqlx::query_as(
        r#"SELECT "triggerValues" FROM "WorkflowLog" WHERE "workflowId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(wf_id)
    .fetch_optional(&pool)
    .await?;
    let stored = log_row
        .and_then(|(tv,)| tv)
        .ok_or("expected WorkflowLog.triggerValues")?;
    let stored_trigger_str = values_kept_as(&stored)?;
    let stored_trigger: Value = serde_json::from_str(&stored_trigger_str)?;
    assert_eq!(stored_trigger["html-body"], "<p>Trigger</p>");
    assert!(stored_trigger.get("htmlBody").is_none());
    assert!(stored_trigger
        .get("received-at")
        .and_then(Value::as_str)
        .is_some());
    assert!(stored_trigger.get("receivedAt").is_none());
    assert_eq!(
        stored_trigger["to"],
        "workflow-[REDACTED]@inbound.test, monitor-[REDACTED]@inbound.test"
    );
    assert_eq!(stored_trigger["cc"], "workflow-[REDACTED]@inbound.test");
    assert_eq!(stored_trigger["headers"]["x-trace-id"], "abc-123");
    let lower_trigger = stored_trigger_str.to_ascii_lowercase();
    assert!(!lower_trigger.contains(&wf_key_uuid.to_string()));
    assert!(!lower_trigger.contains(&cross_monitor_uuid.to_string()));
    assert!(!lower_trigger.contains(&cross_workflow_uuid.to_string()));

    let log_cnt: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "WorkflowLog" WHERE "workflowId" = $1"#)
            .bind(wf_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(log_cnt, 1);
    let _queue = PgJobQueue::new(pool.clone());

    // ProbeStatusMonitorEvaluator: connected+behind probe + missing probe + sweep + watcher
    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" (
               "_id", "version", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe",
               "connectionStatus", "lastAlive", "checksLateSince", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'EU-1', $3, $4, '1.0.0', false, 'connected', NOW(), $5, NOW(), NOW())"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .bind(format!("eu1-{}", probe_id.simple()))
    .bind(Uuid::new_v4().to_string())
    .bind(now - ChronoDuration::minutes(5))
    .execute(&pool)
    .await?;

    let ps_steps = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": {
            "id": "s-ps",
            "probeStatusMonitor": { "probeIds": [probe_id.to_string(), Uuid::new_v4().to_string()] },
            "monitorCriteria": { "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [{
                "_type": "MonitorCriteriaInstance", "value": {
                    "id": "c-ps", "name": "Probe Behind", "changeMonitorStatus": true, "monitorStatusId": down_id.to_string(),
                    "filters": [{ "checkOn": extra_check_on::PROBES_BEHIND, "filterType": filter_type::GREATER_THAN, "value": 0 }]
                }
            }] } }
        } }] }
    });
    let m_ps = insert_monitor(
        &pool,
        project_id,
        op_id,
        monitor_type::PROBE_STATUS,
        ps_steps,
    )
    .await?;
    core_store
        .upsert_monitor(MonitorRecord {
            id: m_ps.to_string(),
            project_id: project_id.to_string(),
            name: "M-ProbeStatus".to_string(),
            monitor_type: monitor_type::PROBE_STATUS.to_string(),
            current_monitor_status_id: op_id.to_string(),
            is_active: true,
            is_monitoring_off: false,
            ..MonitorRecord::default()
        })
        .await?;
    let ps_eval = Arc::new(ProbeStatusMonitorEvaluator::new(pool.clone(), evaluator));
    register_probe_status_monitor_executor(&mut reg, Arc::clone(&ps_eval));
    assert!(ps_eval.evaluate_monitor(Uuid::new_v4(), now).await.is_err());
    assert!(ps_eval.evaluate_monitor(m_log, now).await.is_err());
    let ps_res = ps_eval.evaluate_monitor(m_ps, now).await?;
    assert_eq!(ps_res.len(), 1);
    let (ev_cnt, fail_cnt) = ps_eval
        .evaluate_due_monitors(
            now,
            &JobDeadline::with_timeout(std::time::Duration::from_secs(30)),
        )
        .await?;
    assert!(ev_cnt >= 1);
    assert_eq!(fail_cnt, 0);
    ps_eval
        .evaluate_monitors_watching_probe(probe_id, now)
        .await;
    ps_eval
        .evaluate_monitors_watching_probe(Uuid::new_v4(), now)
        .await;
    let ps_sweep = ProbeStatusMonitorSweepExecutor::new(Arc::clone(&ps_eval));
    let _ = ps_sweep.execute(&DUMMY_SPEC, &ctx_sweep).await?;

    Ok(())
}

/// A4-T4-09 [ou-monitor]: Profile monitor function-share hydrates deduplicated `ProfileStackV1`
/// frames, enforces `retentionDate >= now()`, and narrows mixed-unit `profileTypes` to one unit.
#[tokio::test]
async fn profile_monitor_hydrates_profile_stack_enforces_retention_and_narrows_units() -> TestResult
{
    let Some((_pg_guard, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some(ch) = TestClickHouse::open().await? else {
        return Ok(());
    };

    let (project_id, op_id, down_id) = seed_project_and_statuses(&pool).await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let core_store = Arc::new(InMemoryCoreStore::new());
    let core = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        Arc::new(InMemoryAuthResolver::new("prof-share-jwt")),
        core_store.clone(),
    ));
    let evaluator = PgMonitorEvaluator::new(
        pool.clone(),
        Arc::new(CoreStatusWriter::new(core)),
        MonitorRecords::new(pool.clone(), service, &EnvSource::new()),
        Arc::new(LocalCacheBackend::new(1024)),
    );
    let tel = TelemetryMonitorEvaluator::new(pool.clone(), ch.client.clone(), evaluator);

    let now = Utc::now();
    let created_str = now.format("%Y-%m-%d %H:%M:%S").to_string();
    let recent_ts = (now - ChronoDuration::seconds(30))
        .format("%Y-%m-%d %H:%M:%S%.9f")
        .to_string();
    let active_ret = (now + ChronoDuration::days(1))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let expired_ret = (now - ChronoDuration::days(2))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let svc_id = Uuid::new_v4().to_string();
    let prof_cpu = Uuid::new_v4().to_string();
    let prof_samples = Uuid::new_v4().to_string();
    let prof_expired = Uuid::new_v4().to_string();

    ch.client
        .execute(&format!(
            "INSERT INTO ProfileItemV3 (_id, createdAt, projectId, primaryEntityId, profileId, startTime, profileType, unit, sampleCount, attributes, entityKeys, retentionDate) VALUES \
             ('{i1}', '{created_str}', '{project_id}', '{svc_id}', '{prof_cpu}', '{recent_ts}', 'cpu', 'nanoseconds', 200, {{}}, [], '{active_ret}'), \
             ('{i2}', '{created_str}', '{project_id}', '{svc_id}', '{prof_samples}', '{recent_ts}', 'samples', 'count', 10, {{}}, [], '{active_ret}'), \
             ('{i3}', '{created_str}', '{project_id}', '{svc_id}', '{prof_expired}', '{recent_ts}', 'cpu', 'nanoseconds', 500, {{}}, [], '{expired_ret}')",
            i1 = Uuid::new_v4(),
            i2 = Uuid::new_v4(),
            i3 = Uuid::new_v4(),
        ))
        .await?;
    ch.client
        .execute(&format!(
            "INSERT INTO ProfileStackV1 (projectId, stacktraceHash, stacktrace, retentionDate) VALUES \
             ('{project_id}', 'hash-hot', ['main', 'hot_worker@svc.rs:42'], '{active_ret}'), \
             ('{project_id}', 'hash-cold', ['main', 'idle@svc.rs:10'], '{active_ret}')"
        ))
        .await?;
    ch.client
        .execute(&format!(
            "INSERT INTO ProfileSampleItemV3 (_id, createdAt, projectId, profileId, time, value, stacktrace, stacktraceHash, retentionDate) VALUES \
             ('{s1}', '{created_str}', '{project_id}', '{prof_cpu}', '{recent_ts}', 750, [], 'hash-hot', '{active_ret}'), \
             ('{s2}', '{created_str}', '{project_id}', '{prof_cpu}', '{recent_ts}', 250, [], 'hash-cold', '{active_ret}'), \
             ('{s3}', '{created_str}', '{project_id}', '{prof_cpu}', '{recent_ts}', 5000, [], 'hash-cold', '{expired_ret}'), \
             ('{s4}', '{created_str}', '{project_id}', '{prof_samples}', '{recent_ts}', 99999, ['main', 'other'], '', '{active_ret}')",
            s1 = Uuid::new_v4(),
            s2 = Uuid::new_v4(),
            s3 = Uuid::new_v4(),
            s4 = Uuid::new_v4(),
        ))
        .await?;

    let prof_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "s-prof-a4",
                    "profileMonitor": {
                        "telemetryServiceIds": [svc_id],
                        "profileTypes": ["cpu", "samples"],
                        "functionName": "hot_worker",
                        "lastXSecondsOfProfiles": 300
                    },
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [{
                                "_type": "MonitorCriteriaInstance",
                                "value": {
                                    "id": "c-prof-hot",
                                    "name": "Hot Worker Share High",
                                    "changeMonitorStatus": true,
                                    "monitorStatusId": down_id.to_string(),
                                    "filterCondition": "All",
                                    "filters": [{
                                        "checkOn": extra_check_on::PROFILE_FUNCTION_SHARE,
                                        "filterType": filter_type::GREATER_THAN,
                                        "value": 70
                                    }]
                                }
                            }]
                        }
                    }
                }
            }]
        }
    });
    let m_prof =
        insert_monitor(&pool, project_id, op_id, monitor_type::PROFILES, prof_steps).await?;
    core_store
        .upsert_monitor(MonitorRecord {
            id: m_prof.to_string(),
            project_id: project_id.to_string(),
            name: "M-Profiles-A4".to_string(),
            monitor_type: monitor_type::PROFILES.to_string(),
            current_monitor_status_id: op_id.to_string(),
            is_active: true,
            is_monitoring_off: false,
            ..MonitorRecord::default()
        })
        .await?;
    let eval = tel.evaluate_monitor(m_prof, now).await?;
    assert_eq!(
        eval.criteria_met_id.as_deref(),
        Some("c-prof-hot"),
        "expected deduplicated ProfileStackV1 share (75%) to trip >70% criteria: {eval:?}"
    );

    // The samples cannot be read: the check fails. Without its share it would find the function no
    // longer hot, and bring the monitor back.
    let drop = "DROP TABLE ProfileSampleItemV3";
    ch.client.execute(drop).await?;
    assert!(tel.evaluate_monitor(m_prof, now).await.is_err());
    Ok(())
}

/// A4-T6-13: Incoming-email workflow delivery enforces billing plan limits, unpaid
/// subscription lockouts, and rolling 30-day workflow quota + cache accounting. An email starts one
/// run however often its job is tried, and every run's row keeps the email encrypted, a refused
/// one's too.
#[tokio::test]
async fn incoming_email_workflow_delivery_enforces_plan_unpaid_and_30d_quota() -> TestResult {
    let Some((_pg_guard, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let (project_id, _op_id, _down_id) = seed_project_and_statuses(&pool).await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let core = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        Arc::new(InMemoryAuthResolver::new("wf-quota-jwt")),
        Arc::new(InMemoryCoreStore::new()),
    ));
    let evaluator = PgMonitorEvaluator::new(
        pool.clone(),
        Arc::new(CoreStatusWriter::new(core)),
        MonitorRecords::new(pool.clone(), service, &EnvSource::new()),
        Arc::new(LocalCacheBackend::new(1024)),
    );
    let keys = MonitorKeys::new(pool.clone(), KeySecrets::new("wf-quota-secret", None));
    PgJobQueue::new(pool.clone()).ensure_schema().await?;

    let wf_id = Uuid::new_v4();
    let wf_key = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "isEnabled", "isArchived", "triggerId", "incomingEmailSecretKey", "graph", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'QuotaWF', $3, true, false, 'incoming-email', $4, '{}'::jsonb, NOW(), NOW())"#,
    )
    .bind(wf_id)
    .bind(project_id)
    .bind(format!("quotawf-{}", wf_id.simple()))
    .bind(wf_key)
    .execute(&pool)
    .await?;

    let settings = PgAuthSettings {
        billing_enabled: true,
        subscription_plans: vec![
            SubscriptionPlan {
                name: "Free".to_string(),
                monthly_plan_id: "plan-free-m".to_string(),
                yearly_plan_id: "plan-free-y".to_string(),
            },
            SubscriptionPlan {
                name: "Growth".to_string(),
                monthly_plan_id: "plan-growth-m".to_string(),
                yearly_plan_id: "plan-growth-y".to_string(),
            },
        ],
        ..PgAuthSettings::default()
    };
    let standing = Arc::new(PgAuthResolver::with_signing_key(
        pool.clone(),
        settings,
        String::new(),
    ));
    let cache = Arc::new(LocalCacheBackend::new(256));
    let quota_cache = WorkflowQuotaCache::new(
        Arc::clone(&cache) as Arc<dyn CacheBackend>,
        Arc::clone(&cache) as Arc<dyn AtomicCacheBackend>,
        std::time::Duration::from_secs(300),
    );
    let runs = workflow_runs(&pool, Arc::clone(&standing) as Arc<dyn AuthResolver>)
        .with_quota_cache(quota_cache);
    let email_job = IncomingEmailIngestJob::new(evaluator, keys).with_workflow_runs(Arc::new(runs));
    let email_received_at = |received_at: &str| {
        json!({
            "workflowSecretKey": wf_key.to_string(),
            "emailFrom": "sender@example.com",
            "emailSubject": "Hello workflow",
            "receivedAt": received_at
        })
    };
    let project = project_id.to_string();
    let quota_key = format!("oneuptime:workflow:quota:30d:{project_id}");

    // 1. Free plan -> refused with Workflow Count Exceeded, 0 jobs enqueued.
    sqlx::query(
        r#"UPDATE "Project"
           SET "paymentProviderPlanId" = 'plan-free-m',
               "paymentProviderSubscriptionStatus" = 'active',
               "paymentProviderMeteredSubscriptionStatus" = 'active'
           WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    email_job
        .apply(&email_received_at("2026-06-15T12:00:01.000Z"))
        .await?;
    let (free_status, free_logs): (String, String) = sqlx::query_as(
        r#"SELECT "workflowStatus", "logs" FROM "WorkflowLog" WHERE "workflowId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(wf_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(free_status, "Workflow Count Exceeded");
    assert!(free_logs.contains("Workflows do not run on the Free plan"));

    // 2. Unpaid subscription on Growth plan -> refused with unpaid message, 0 jobs enqueued.
    sqlx::query(
        r#"UPDATE "Project"
           SET "paymentProviderPlanId" = 'plan-growth-m',
               "paymentProviderSubscriptionStatus" = 'unpaid',
               "paymentProviderMeteredSubscriptionStatus" = 'active'
           WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    standing.forget_current_plan(&project).await;
    email_job
        .apply(&email_received_at("2026-06-15T12:00:02.000Z"))
        .await?;
    let (unpaid_status, unpaid_logs): (String, String) = sqlx::query_as(
        r#"SELECT "workflowStatus", "logs" FROM "WorkflowLog" WHERE "workflowId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(wf_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(unpaid_status, "Workflow Count Exceeded");
    assert!(unpaid_logs.contains("subscription is unpaid"));

    // 3. Active Growth plan at 500/500 cached 30-day runs -> refused, no job enqueued.
    sqlx::query(
        r#"UPDATE "Project"
           SET "paymentProviderSubscriptionStatus" = 'active'
           WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    standing.forget_current_plan(&project).await;
    cache
        .set(
            &quota_key,
            "500".to_string(),
            std::time::Duration::from_secs(300),
        )
        .await?;
    email_job
        .apply(&email_received_at("2026-06-15T12:00:03.000Z"))
        .await?;
    let (limit_status, limit_logs): (String, String) = sqlx::query_as(
        r#"SELECT "workflowStatus", "logs" FROM "WorkflowLog" WHERE "workflowId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(wf_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(limit_status, "Workflow Count Exceeded");
    assert!(limit_logs.contains("already ran 500 in the last 30 days"));
    let scheduled_before: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "WorkflowLog" WHERE "workflowId" = $1 AND "workflowStatus" = 'Scheduled'"#,
    )
    .bind(wf_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(scheduled_before, 0);

    // 4. Active Growth plan under limit (cache cleared -> seeded from PG count 0, then incremented to 1).
    // Its job is tried twice, and it starts one run.
    cache.delete(&quota_key).await?;
    let email = email_received_at("2026-06-15T12:00:04.000Z");
    email_job.apply(&email).await?;
    email_job.apply(&email).await?;
    let scheduled_after: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "WorkflowLog" WHERE "workflowId" = $1 AND "workflowStatus" = 'Scheduled'"#,
    )
    .bind(wf_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(scheduled_after, 1);
    assert_eq!(
        cache.get(&quota_key).await?.as_deref(),
        Some("1"),
        "quota cache must be seeded to 0 and incremented to 1 after scheduling"
    );

    let rows: Vec<Option<String>> =
        sqlx::query_scalar(r#"SELECT "triggerValues" FROM "WorkflowLog" WHERE "workflowId" = $1"#)
            .bind(wf_id)
            .fetch_all(&pool)
            .await?;
    assert_eq!(rows.len(), 4);
    for stored in rows {
        let values = values_kept_as(stored.as_deref().unwrap_or_default())?;
        let values: Value = serde_json::from_str(&values)?;
        assert_eq!(values["subject"], "Hello workflow");
    }
    Ok(())
}
