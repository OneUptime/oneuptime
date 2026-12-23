//! Coverage tests for `history.rs`, `infra_scoping.rs`, `metric_formula.rs`,
//! `monitor_metrics.rs`, and `metric_eval.rs` (Issue #16233).

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::testing::{fresh_clickhouse, TestingError};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig, ClickHouseError};
use ou_db_pg::testing::fresh_pool;
use ou_monitor::criteria::{check_on, filter_type};
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::history::{
    check_window_coverage, evaluate_over_time_filter, evaluate_over_time_filter_detailed,
    expected_interval_ms, judge_match_history_window, match_history_filter_key,
    metric_name_for_filter, to_recovery_criteria, ClickHouseMonitorSeriesReader, CriteriaInEffect,
    MonitorSeriesReader, MonitorStepSeriesScope, OverTimeOutcome, SeriesSample, WindowAggregate,
    CRITERIA_FILTER_KEY_ATTRIBUTE, CRITERIA_FILTER_MATCH_METRIC_NAME, MONITOR_METRIC_TABLE,
};
use ou_monitor::infra_scoping::{
    aggregation_bucket_seconds, build_scalar_metric_sql, compile_security_watchlist_clauses,
    convert_value_for_legend, default_metric_lookback_seconds, extract_group_by_keys,
    extract_lookback_seconds_with_default, fetch_count_anomaly_baseline,
    fetch_kubernetes_finished_pod_uids, fetch_metric_anomaly_baseline, load_absent_series_labels,
    metric_config_for_step, parse_rolling_time_seconds, resolve_infra_scope,
    step_anomaly_window_days, string_list, AbsenceKind,
};
use ou_monitor::metric_eval::{
    build_baseline_from_samples, check_metric_window_coverage, convert_metric_unit,
    evaluate_anomaly_value, evaluate_count_anomaly, evaluate_metric_forecast,
    from_stored_hour_of_week, iso_hour_of_week, parse_learned_baseline, to_stored_hour_of_week,
    unit_conversion_factor, LearnedBaseline,
};
use ou_monitor::metric_formula::{
    evaluate_metric_formula, evaluate_promql_query, parse_promql_duration_secs,
    promql_evaluation_times, promql_result_to_payload, MetricPoint, NamedMetricSeries,
};
use ou_monitor::monitor_metrics::{
    extract_monitor_metric_points, names as metric_names, serialize_metric_points_ndjson,
    MonitorMetricPoint,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::error::Error;
use std::sync::Mutex;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

struct TestPg {
    _guard: ou_testkit::TestPgDatabase,
    pool: PgPool,
}

impl TestPg {
    async fn open() -> Result<Option<Self>, Box<dyn Error + Send + Sync>> {
        let Some((guard, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        Ok(Some(Self {
            _guard: guard,
            pool,
        }))
    }
}

pub(crate) struct TestClickHouse {
    _clustered: Option<ou_testkit::TestClickHouseDatabase>,
    _standalone_db: Option<(ClickHouseClient, String)>,
    pub(crate) client: ClickHouseClient,
}

impl TestClickHouse {
    pub(crate) async fn open() -> Result<Option<Self>, Box<dyn Error + Send + Sync>> {
        match fresh_clickhouse().await {
            Ok(Some((guard, client))) => Ok(Some(Self {
                _clustered: Some(guard),
                _standalone_db: None,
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
                let db_name = format!("ou_cov_m1_{}", Uuid::new_v4().simple());
                admin
                    .execute(&format!("CREATE DATABASE IF NOT EXISTS {db_name}"))
                    .await?;
                let mut cfg = ClickHouseConfig::new(url);
                cfg.database = db_name.clone();
                let client = ClickHouseClient::new(cfg)?;
                let ddls = [
                    "CREATE TABLE MetricItemV3 (
                        _id String, createdAt DateTime, projectId String, primaryEntityId String,
                        primaryEntityType LowCardinality(Nullable(String)), name String,
                        aggregationTemporality LowCardinality(Nullable(String)),
                        metricPointType LowCardinality(Nullable(String)),
                        time DateTime64(9), startTime Nullable(DateTime64(9)),
                        timeUnixNano UInt64, startTimeUnixNano Nullable(UInt64),
                        attributes Map(String, String),
                        attributeKeys Array(String) DEFAULT mapKeys(attributes),
                        monitorStepId String DEFAULT attributes['monitorStepId'],
                        entityKeys Array(String) DEFAULT [],
                        serviceEntityKey String DEFAULT '', hostEntityKey String DEFAULT '',
                        k8sPodEntityKey String DEFAULT '', k8sNodeEntityKey String DEFAULT '',
                        k8sClusterEntityKey String DEFAULT '', containerEntityKey String DEFAULT '',
                        value Nullable(Float64),
                        count Nullable(UInt64) DEFAULT NULL, sum Nullable(Float64) DEFAULT NULL,
                        min Nullable(Float64) DEFAULT NULL, max Nullable(Float64) DEFAULT NULL,
                        bucketCounts Array(UInt64) DEFAULT [], explicitBounds Array(Float64) DEFAULT [],
                        retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, name, time)",
                    "CREATE TABLE LogItemV3 (
                        _id String, createdAt DateTime, projectId String, primaryEntityId String,
                        time DateTime64(9), timeUnixNano UInt64,
                        severityText LowCardinality(String), severityNumber Int32,
                        body String, traceId String, spanId String,
                        attributes Map(String, String),
                        attributeKeys Array(String) DEFAULT mapKeys(attributes),
                        entityKeys Array(String) DEFAULT [],
                        retentionDate DateTime
                    ) ENGINE = MergeTree() ORDER BY (projectId, time)",
                    "CREATE TABLE MetricBaselineHourly (
                        projectId String,
                        name String,
                        hourOfWeek UInt8,
                        day Date,
                        sampleCountState AggregateFunction(count, Float64),
                        meanState AggregateFunction(avg, Float64),
                        stddevState AggregateFunction(stddevPop, Float64),
                        medianState AggregateFunction(quantileBFloat16(0.5), Float64),
                        minObsState AggregateFunction(min, Float64),
                        maxObsState AggregateFunction(max, Float64)
                    ) ENGINE = AggregatingMergeTree() ORDER BY (projectId, name, hourOfWeek, day)",
                ];
                for ddl in ddls {
                    client.execute(ddl).await?;
                }
                Ok(Some(Self {
                    _clustered: None,
                    _standalone_db: Some((admin, db_name)),
                    client,
                }))
            }
            Err(e) => Err(Box::new(e)),
        }
    }
}

impl Drop for TestClickHouse {
    fn drop(&mut self) {
        if let Some((admin, db_name)) = self._standalone_db.take() {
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

#[derive(Debug)]
struct MockSeriesReader {
    agg: Mutex<Result<WindowAggregate, String>>,
    samples: Mutex<Result<Vec<SeriesSample>, String>>,
}

impl MockSeriesReader {
    fn with_samples(samples: Vec<SeriesSample>) -> Self {
        let count = samples.len() as u64;
        let sum: f64 = samples.iter().map(|s| s.value).sum();
        let avg = (count > 0).then(|| sum / count as f64);
        let min = samples.iter().map(|s| s.value).reduce(f64::min);
        let max = samples.iter().map(|s| s.value).reduce(f64::max);
        let agg = WindowAggregate {
            sample_count: count,
            avg,
            sum: (count > 0).then_some(sum),
            min,
            max,
            percentile_value: max,
            min_time: samples.first().map(|s| s.time),
            max_time: samples.last().map(|s| s.time),
        };
        Self {
            agg: Mutex::new(Ok(agg)),
            samples: Mutex::new(Ok(samples)),
        }
    }

    fn failing() -> Self {
        Self {
            agg: Mutex::new(Err("ch down".to_string())),
            samples: Mutex::new(Err("ch down".to_string())),
        }
    }
}

#[async_trait]
impl MonitorSeriesReader for MockSeriesReader {
    async fn read_window_aggregate(
        &self,
        _project_id: Uuid,
        _monitor_id: Uuid,
        _metric_name: &str,
        _window_start: DateTime<Utc>,
        _window_end: DateTime<Utc>,
        _step_scope: Option<&MonitorStepSeriesScope>,
        _percentile: Option<f64>,
        _extra_attributes: &[(String, String)],
    ) -> Result<WindowAggregate, String> {
        self.agg.lock().map_err(|_| "lock".to_string())?.clone()
    }

    async fn read_window_samples(
        &self,
        _project_id: Uuid,
        _monitor_id: Uuid,
        _metric_name: &str,
        _window_start: DateTime<Utc>,
        _window_end: DateTime<Utc>,
        _step_scope: Option<&MonitorStepSeriesScope>,
        _extra_attributes: &[(String, String)],
    ) -> Result<Vec<SeriesSample>, String> {
        self.samples.lock().map_err(|_| "lock".to_string())?.clone()
    }

    async fn record_match_history(
        &self,
        _project_id: Uuid,
        _monitor_id: Uuid,
        _probe_id: Option<Uuid>,
        _step_id: Option<&str>,
        _checks: &[(String, bool, DateTime<Utc>)],
    ) -> Result<(), String> {
        Ok(())
    }
}

fn as_obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

// =================================================================================================
// 1. history.rs: all EvaluateOverTime aggregations, match history, window coverage, CriteriaInEffect
// =================================================================================================

#[tokio::test]
async fn history_evaluate_over_time_all_modes_no_data_match_history_and_clickhouse() -> TestResult {
    let now = Utc::now();
    let pid = Uuid::now_v7();
    let mid = Uuid::now_v7();
    let probe_a = Uuid::now_v7();

    // 1. metric_name_for_filter across database metric, SSL, NTP, DNS, SNMP, Ping, Server, etc.
    for (filter_json, expected_some) in [
        (
            json!({"checkOn": "Database Metric", "databaseMonitorOptions": {"metricType": "db.connections"}}),
            true,
        ),
        (json!({"checkOn": "Response Time (in ms)"}), true),
        (json!({"checkOn": "Response Status Code"}), true),
        (json!({"checkOn": "Is Online"}), true),
        (json!({"checkOn": "Expires In Hours"}), true),
        (json!({"checkOn": "Expires In Days"}), true),
        (json!({"checkOn": "NTP Clock Offset (in ms)"}), true),
        (json!({"checkOn": "NTP Stratum"}), true),
        (json!({"checkOn": "NTP Is Synchronized"}), true),
        (json!({"checkOn": "NTP Root Dispersion (in ms)"}), true),
        (json!({"checkOn": "Packet Loss (in %)"}), true),
        (json!({"checkOn": "Jitter (in ms)"}), true),
        (json!({"checkOn": "ICMP Response Time (in ms)"}), true),
        (json!({"checkOn": "Execution Time (in ms)"}), true),
        (json!({"checkOn": "CPU Usage (in %)"}), true),
        (json!({"checkOn": "Memory Usage (in %)"}), true),
        (json!({"checkOn": "Disk Usage (in %)"}), true),
        (json!({"checkOn": "Connected Probes"}), true),
        (json!({"checkOn": "Disconnected Probes"}), true),
        (json!({"checkOn": "Probes Behind"}), true),
        (json!({"checkOn": "SNMP OID Value"}), true),
        (
            json!({"checkOn": "SNMP Interface Utilization (in %)"}),
            true,
        ),
        (
            json!({"checkOn": "SNMP Interface Errors (per second)"}),
            true,
        ),
        (json!({"checkOn": "SNMP Table Value"}), true),
        (json!({"checkOn": "Unknown Check"}), false),
    ] {
        let m = metric_name_for_filter(&as_obj(filter_json.clone()));
        assert_eq!(m.is_some(), expected_some, "{filter_json}");
    }

    // 2. MonitorStepSeriesScope single vs multi step + expected_interval_ms + check_window_coverage
    let single = MonitorStepSeriesScope::for_step(
        "s1",
        &json!({"value": {"monitorStepsInstanceArray": [{}]}}),
    );
    assert_eq!(single.step_values(), vec!["s1", ""]);
    let multi = MonitorStepSeriesScope::for_step(
        "s1",
        &json!({"value": {"monitorStepsInstanceArray": [{}, {}]}}),
    );
    assert_eq!(multi.step_values(), vec!["s1"]);

    assert_eq!(expected_interval_ms(Some("*/2 * * * *"), now, &[]), 120_000);
    assert_eq!(
        expected_interval_ms(None, now, &[1_000, 31_000, 61_000]),
        30_000
    );
    assert_eq!(expected_interval_ms(None, now, &[]), 60_000);

    let ws_ms = (now - ChronoDuration::minutes(10)).timestamp_millis();
    let we_ms = now.timestamp_millis();
    assert!(!check_window_coverage(ws_ms, we_ms, &[], 60_000).is_covered);
    assert!(!check_window_coverage(ws_ms, we_ms, &[ws_ms + 30_000], 60_000).is_covered);
    assert!(!check_window_coverage(ws_ms, we_ms, &[we_ms - 30_000], 60_000).is_covered);
    assert!(
        !check_window_coverage(ws_ms, we_ms, &[ws_ms + 10_000, we_ms - 10_000], 60_000).is_covered
    );

    // 3. EvaluateOverTime across ALL modes: Average, Sum, Maximum Value, Minimum Value, Percentile,
    // All Values (covered + uncovered), Any Value, Count, Percentage, Status Changes, Previous Check, Unknown
    let samples = vec![
        SeriesSample {
            time: now - ChronoDuration::minutes(9),
            value: 100.0,
            probe_id: Some(probe_a.to_string()),
        },
        SeriesSample {
            time: now - ChronoDuration::minutes(7),
            value: 250.0,
            probe_id: Some(probe_a.to_string()),
        },
        SeriesSample {
            time: now - ChronoDuration::minutes(5),
            value: 100.0,
            probe_id: Some(probe_a.to_string()),
        },
        SeriesSample {
            time: now - ChronoDuration::minutes(3),
            value: 300.0,
            probe_id: Some(probe_a.to_string()),
        },
        SeriesSample {
            time: now - ChronoDuration::minutes(1),
            value: 450.0,
            probe_id: Some(probe_a.to_string()),
        },
    ];
    let reader = MockSeriesReader::with_samples(samples.clone());
    let empty_reader = MockSeriesReader::with_samples(vec![]);
    let fail_reader = MockSeriesReader::failing();

    // Missing checkOn / missing opts / window <= 0 / unknown metric / unknown over-time type
    assert!(
        evaluate_over_time_filter(&reader, pid, mid, &as_obj(json!({})), None, None, now)
            .await
            .is_none()
    );
    assert!(evaluate_over_time_filter(
        &reader,
        pid,
        mid,
        &as_obj(json!({"checkOn": "Response Time (in ms)"})),
        None,
        None,
        now
    )
    .await
    .is_none());
    assert!(evaluate_over_time_filter(&reader, pid, mid, &as_obj(json!({"checkOn": "Response Time (in ms)", "evaluateOverTimeOptions": {"timeValueInMinutes": 0}})), None, None, now).await.is_none());
    assert!(evaluate_over_time_filter(
        &reader,
        pid,
        mid,
        &as_obj(
            json!({"checkOn": "Unknown", "evaluateOverTimeOptions": {"timeValueInMinutes": 10}})
        ),
        None,
        None,
        now
    )
    .await
    .is_none());
    assert!(evaluate_over_time_filter(&reader, pid, mid, &as_obj(json!({"checkOn": "Response Time (in ms)", "evaluateOverTimeOptions": {"timeValueInMinutes": 10, "evaluateOverTimeType": "Bogus"}})), None, None, now).await.is_none());

    for (eot_type, ft, val, extra_opts) in [
        ("Average", filter_type::GREATER_THAN, json!(200), json!({})),
        ("Sum", filter_type::GREATER_THAN, json!(1000), json!({})),
        (
            "Maximum Value",
            filter_type::GREATER_THAN_OR_EQUAL_TO,
            json!(450),
            json!({}),
        ),
        (
            "Minimum Value",
            filter_type::EQUAL_TO,
            json!(100),
            json!({}),
        ),
        (
            "Percentile",
            filter_type::GREATER_THAN,
            json!(400),
            json!({"percentile": 95}),
        ),
        (
            "All Values",
            filter_type::GREATER_THAN_OR_EQUAL_TO,
            json!(100),
            json!({}),
        ),
        (
            "Any Value",
            filter_type::GREATER_THAN,
            json!(400),
            json!({}),
        ),
        (
            "Count",
            filter_type::GREATER_THAN,
            json!(200),
            json!({"countFilterType": "Greater Than", "countValue": 2}),
        ),
        (
            "Percentage",
            filter_type::GREATER_THAN,
            json!(200),
            json!({"countFilterType": "Greater Than Or Equal To", "countValue": 50}),
        ),
        (
            "Status Changes",
            filter_type::GREATER_THAN,
            json!(200),
            json!({"countFilterType": "Greater Than Or Equal To", "countValue": 3}),
        ),
    ] {
        let mut opts = as_obj(extra_opts);
        opts.insert("timeValueInMinutes".to_string(), json!(10));
        opts.insert("evaluateOverTimeType".to_string(), json!(eot_type));
        let filter = as_obj(json!({
            "checkOn": check_on::RESPONSE_TIME,
            "filterType": ft,
            "value": val,
            "evaluateOverTimeOptions": opts
        }));
        let res = evaluate_over_time_filter_detailed(
            &reader,
            pid,
            mid,
            &filter,
            Some("*/2 * * * *"),
            Some(&single),
            &[],
            now,
        )
        .await;
        assert!(
            matches!(res, OverTimeOutcome::Data(Some(_))),
            "{eot_type}: {res:?}"
        );
        // Error path on fail_reader
        let err_res = evaluate_over_time_filter_detailed(
            &fail_reader,
            pid,
            mid,
            &filter,
            None,
            None,
            &[],
            now,
        )
        .await;
        assert!(
            matches!(err_res, OverTimeOutcome::Error(ref msg) if msg.contains("ch down")),
            "{eot_type} fail: {err_res:?}"
        );
    }

    // NoData policies (Trigger, Treat As Zero for numeric & boolean, Ignore) + Expires In Hours scale (x24)
    for (check_on_str, ft, val, policy, expect_some) in [
        (
            check_on::RESPONSE_TIME,
            filter_type::LESS_THAN,
            json!(10),
            "Trigger",
            true,
        ),
        (
            check_on::RESPONSE_TIME,
            filter_type::LESS_THAN,
            json!(10),
            "Treat As Zero",
            true,
        ),
        (
            check_on::RESPONSE_TIME,
            filter_type::LESS_THAN,
            json!(10),
            "Ignore",
            false,
        ),
        (
            check_on::IS_ONLINE,
            filter_type::FALSE,
            Value::Null,
            "Treat As Zero",
            true,
        ),
        (
            check_on::EXPIRES_IN_HOURS,
            filter_type::LESS_THAN,
            json!(24),
            "Trigger",
            true,
        ),
    ] {
        for eot in ["Average", "All Values", "Count", "Previous Check"] {
            let filter = as_obj(json!({
                "checkOn": check_on_str,
                "filterType": ft,
                "value": val,
                "evaluateOverTimeOptions": {
                    "timeValueInMinutes": 10,
                    "evaluateOverTimeType": eot,
                    "onNoDataPolicy": policy
                }
            }));
            let res = evaluate_over_time_filter_detailed(
                &empty_reader,
                pid,
                mid,
                &filter,
                None,
                None,
                &[],
                now,
            )
            .await;
            assert_eq!(
                res.into_option().is_some(),
                expect_some,
                "{eot}/{policy}/{check_on_str}"
            );
        }
    }

    // Uncovered window on All Values -> NoData with Trigger
    let sparse_reader = MockSeriesReader::with_samples(vec![SeriesSample {
        time: now - ChronoDuration::minutes(1),
        value: 500.0,
        probe_id: None,
    }]);
    let uncovered = evaluate_over_time_filter_detailed(
        &sparse_reader,
        pid,
        mid,
        &as_obj(json!({
            "checkOn": check_on::RESPONSE_TIME,
            "filterType": filter_type::GREATER_THAN,
            "value": 100,
            "evaluateOverTimeOptions": {
                "timeValueInMinutes": 30,
                "evaluateOverTimeType": "All Values",
                "onNoDataPolicy": "Trigger"
            }
        })),
        Some("* * * * *"),
        None,
        &[],
        now,
    )
    .await;
    assert!(matches!(uncovered, OverTimeOutcome::NoData(Some(_))));

    // Previous Check: Node changeType Percentage & Absolute, legacy compareAsPercent, single sample TreatAsZero, boolean transition, prev==0 edge
    for (opts, ft, val, rdr, expect_some) in [
        (
            json!({"changeType": "Percentage", "changeValue": 40}),
            filter_type::GREATER_THAN,
            Value::Null,
            &reader,
            true,
        ),
        (
            json!({"changeType": "Absolute", "changeValue": 100}),
            filter_type::GREATER_THAN_OR_EQUAL_TO,
            Value::Null,
            &reader,
            true,
        ),
        (
            json!({"changeType": "Absolute", "changeValue": 0}),
            filter_type::NOT_EQUAL_TO,
            Value::Null,
            &reader,
            true,
        ),
        (
            json!({"changeType": "Absolute", "changeValue": 0}),
            filter_type::EQUAL_TO,
            Value::Null,
            &reader,
            false,
        ),
        (
            json!({"compareAsPercent": true}),
            filter_type::GREATER_THAN,
            json!(25),
            &reader,
            true,
        ),
        (
            json!({"compareAsPercent": false}),
            filter_type::GREATER_THAN,
            json!(100),
            &reader,
            true,
        ),
        (
            json!({"changeType": "Percentage", "changeValue": 10, "onNoDataPolicy": "Treat As Zero"}),
            filter_type::GREATER_THAN_OR_EQUAL_TO,
            Value::Null,
            &sparse_reader,
            true,
        ),
    ] {
        let mut o = as_obj(opts);
        o.insert("timeValueInMinutes".to_string(), json!(10));
        o.insert("evaluateOverTimeType".to_string(), json!("Previous Check"));
        let filter = as_obj(json!({
            "checkOn": check_on::RESPONSE_TIME,
            "filterType": ft,
            "value": val,
            "evaluateOverTimeOptions": o
        }));
        let res = evaluate_over_time_filter(rdr, pid, mid, &filter, None, None, now).await;
        assert_eq!(res.is_some(), expect_some, "{filter:?}");
    }
    // Boolean Previous Check transition (online 1 -> offline 0)
    let bool_reader = MockSeriesReader::with_samples(vec![
        SeriesSample {
            time: now - ChronoDuration::minutes(2),
            value: 1.0,
            probe_id: None,
        },
        SeriesSample {
            time: now - ChronoDuration::minutes(1),
            value: 0.0,
            probe_id: None,
        },
    ]);
    let bool_prev = evaluate_over_time_filter(
        &bool_reader,
        pid,
        mid,
        &as_obj(json!({
            "checkOn": check_on::IS_ONLINE,
            "filterType": filter_type::FALSE,
            "evaluateOverTimeOptions": {"timeValueInMinutes": 10, "evaluateOverTimeType": "Previous Check"}
        })),
        None,
        None,
        now,
    )
    .await;
    assert!(bool_prev.is_some());

    // 4. Match-history filter key & judge_match_history_window (all paths: window<=0, Any Value fast/history, All Values gap/mismatch/covered, error)
    let mh_filter = as_obj(json!({
        "checkOn": "Response Body",
        "filterType": "Contains",
        "value": "error",
        "extra": {"nested": [1, true, null, ""], "flag": false},
        "evaluateOverTimeOptions": {"timeValueInMinutes": 5, "evaluateOverTimeType": "All Values"}
    }));
    let fkey = match_history_filter_key("step-1", &mh_filter);
    assert_eq!(fkey.len(), 32);

    // window <= 0
    let zero_win = as_obj(
        json!({"checkOn": "Response Body", "evaluateOverTimeOptions": {"timeValueInMinutes": 0}}),
    );
    assert!(
        judge_match_history_window(&reader, pid, mid, None, &fkey, &zero_win, true, None, now)
            .await
            .is_some()
    );
    // Any Value fast path & history path
    let any_f = as_obj(
        json!({"checkOn": "Response Body", "evaluateOverTimeOptions": {"timeValueInMinutes": 5, "evaluateOverTimeType": "Any Value"}}),
    );
    assert!(
        judge_match_history_window(&reader, pid, mid, None, &fkey, &any_f, true, None, now)
            .await
            .is_some()
    );
    let mh_reader = MockSeriesReader::with_samples(vec![
        SeriesSample {
            time: now - ChronoDuration::minutes(4),
            value: 1.0,
            probe_id: Some(probe_a.to_string()),
        },
        SeriesSample {
            time: now - ChronoDuration::minutes(2),
            value: 1.0,
            probe_id: Some(probe_a.to_string()),
        },
        SeriesSample {
            time: now - ChronoDuration::minutes(1),
            value: 1.0,
            probe_id: None,
        },
    ]);
    assert!(judge_match_history_window(
        &mh_reader,
        pid,
        mid,
        Some(probe_a),
        &fkey,
        &any_f,
        false,
        Some("*/2 * * * *"),
        now
    )
    .await
    .is_some());
    // All Values covered, error, and non-matching break
    assert!(judge_match_history_window(
        &mh_reader,
        pid,
        mid,
        Some(probe_a),
        &fkey,
        &mh_filter,
        true,
        Some("*/2 * * * *"),
        now
    )
    .await
    .is_some());
    assert!(judge_match_history_window(
        &fail_reader,
        pid,
        mid,
        None,
        &fkey,
        &mh_filter,
        true,
        None,
        now
    )
    .await
    .is_none());
    let broken_mh = MockSeriesReader::with_samples(vec![SeriesSample {
        time: now - ChronoDuration::minutes(4),
        value: 0.0,
        probe_id: None,
    }]);
    assert!(judge_match_history_window(
        &broken_mh,
        pid,
        mid,
        None,
        &fkey,
        &mh_filter,
        true,
        Some("* * * * *"),
        now
    )
    .await
    .is_none());

    // 5. CriteriaInEffect in-memory + to_recovery_criteria
    let cie = CriteriaInEffect::from_open_with_series(
        Some("st-1".to_string()),
        vec!["c-open".to_string()],
        vec![("c-open".to_string(), "fp-1".to_string())],
    );
    let crit_alert = as_obj(json!({"id": "c-open", "createAlerts": true}));
    let crit_status =
        as_obj(json!({"id": "c-st", "changeMonitorStatus": true, "monitorStatusId": "st-1"}));
    assert!(cie.is_in_effect(&crit_alert));
    assert!(cie.is_in_effect(&crit_status));
    assert!(cie.is_in_effect_for_series(&crit_alert, Some("fp-1")));
    assert!(!cie.is_in_effect_for_series(&crit_alert, Some("fp-2")));
    assert!(cie.is_in_effect_for_series(&crit_status, Some("fp-1")));
    assert!(!cie.is_in_effect(&as_obj(json!({}))));
    let cie2 = CriteriaInEffect::from_open(None, vec!["c-open".to_string()]);
    assert!(cie2.is_in_effect(&crit_alert));
    let rec = to_recovery_criteria(&as_obj(json!({
        "id": "c1",
        "recoveryFilters": [{"checkOn": "Is Online", "filterType": "True"}],
        "recoveryFilterCondition": "Any"
    })));
    assert_eq!(
        rec.get("filterCondition").and_then(Value::as_str),
        Some("Any")
    );

    // 6. Real ClickHouse round-trip for ClickHouseMonitorSeriesReader
    let Some(ch) = TestClickHouse::open().await? else {
        return Ok(());
    };
    let ch_reader = ClickHouseMonitorSeriesReader::new(ch.client.clone());
    let _ = format!("{ch_reader:?}");
    let pt = MonitorMetricPoint {
        project_id: pid,
        primary_entity_id: mid,
        primary_entity_type: "Monitor",
        name: metric_names::RESPONSE_TIME.to_string(),
        point_type: "Sum",
        time: now - ChronoDuration::seconds(30),
        value: 123.0,
        attributes: BTreeMap::from([
            ("monitorStepId".to_string(), "s1".to_string()),
            ("probeId".to_string(), probe_a.to_string()),
            ("diskPath".to_string(), "/var".to_string()),
        ]),
        monitor_step_id: Some("s1".to_string()),
        retention_days: 7,
    };
    ch_reader.write_monitor_metrics(&[pt]).await?;
    ch_reader
        .record_match_history(
            pid,
            mid,
            Some(probe_a),
            Some("s1"),
            &[(fkey.clone(), true, now - ChronoDuration::seconds(20))],
        )
        .await?;
    let agg = ch_reader
        .read_window_aggregate(
            pid,
            mid,
            metric_names::RESPONSE_TIME,
            now - ChronoDuration::minutes(5),
            now,
            Some(&single),
            Some(95.0),
            &[("diskPath".to_string(), "/var".to_string())],
        )
        .await?;
    assert_eq!(agg.sample_count, 1);
    let read_mh = ch_reader
        .read_window_samples(
            pid,
            mid,
            CRITERIA_FILTER_MATCH_METRIC_NAME,
            now - ChronoDuration::minutes(5),
            now,
            None,
            &[(CRITERIA_FILTER_KEY_ATTRIBUTE.to_string(), fkey)],
        )
        .await?;
    assert_eq!(read_mh.len(), 1);
    Ok(())
}

// =================================================================================================
// 2. infra_scoping.rs + metric_eval.rs + monitor_metrics.rs + metric_formula.rs (with live PG & CH)
// =================================================================================================

#[tokio::test]
async fn infra_scoping_promql_monitor_metrics_and_metric_eval_full_coverage() -> TestResult {
    let now = Utc::now();
    let pid = Uuid::now_v7();
    let mid = Uuid::now_v7();
    let probe_id = Uuid::now_v7();

    // 1. metric_config_for_step across all 13 monitor types & aliases + string_list
    assert_eq!(
        string_list(Some(&json!(["a", {"_type": "ObjectID", "value": "b"}, ""]))),
        vec!["a", "b"]
    );
    assert_eq!(string_list(Some(&json!("solo"))), vec!["solo"]);
    for (mt, key) in [
        (monitor_type::KUBERNETES, "kubernetesMonitor"),
        (monitor_type::DOCKER, "dockerMonitor"),
        (monitor_type::HOST, "hostMonitor"),
        (monitor_type::PODMAN, "podmanMonitor"),
        (monitor_type::DOCKER_SWARM, "dockerSwarmMonitor"),
        (monitor_type::PROXMOX, "proxmoxMonitor"),
        (monitor_type::OPENSTACK, "openStackMonitor"),
        (monitor_type::VMWARE, "vmwareMonitor"),
        (monitor_type::XCP_NG, "xcpngMonitor"),
        (monitor_type::CEPH, "cephMonitor"),
        (monitor_type::STORAGE_ARRAY, "storageArrayMonitor"),
        (monitor_type::IOT_DEVICE, "iotDeviceMonitor"),
        (monitor_type::METRICS, "metricMonitor"),
    ] {
        let step = as_obj(json!({ key: {"rollingTime": "Past 5 Minutes"} }));
        assert!(metric_config_for_step(&step, mt).is_some(), "{mt}");
        assert!(default_metric_lookback_seconds(mt) > 0);
    }

    // 2. parse_rolling_time_seconds across ALL 20 enum values + ISO-8601 + human + invalid
    for (raw, expected) in [
        ("Past 1 Minute", Some(60)),
        ("Past 5 Minutes", Some(300)),
        ("Past 10 Minutes", Some(600)),
        ("Past 15 Minutes", Some(900)),
        ("Past 30 Minutes", Some(1800)),
        ("Past 1 Hour", Some(3600)),
        ("Past 2 Hours", Some(7200)),
        ("Past 3 Hours", Some(10800)),
        ("Past 6 Hours", Some(21600)),
        ("Past 12 Hours", Some(43200)),
        ("Past 1 Day", Some(86400)),
        ("Past 2 Days", Some(2 * 86400)),
        ("Past 3 Days", Some(3 * 86400)),
        ("Past 7 Days", Some(7 * 86400)),
        ("Past 14 Days", Some(14 * 86400)),
        ("Past 30 Days", Some(30 * 86400)),
        ("Past 60 Days", Some(60 * 86400)),
        ("Past 90 Days", Some(90 * 86400)),
        ("Past 180 Days", Some(180 * 86400)),
        ("Past 365 Days", Some(365 * 86400)),
        ("P1W", Some(7 * 86400)),
        ("P2DT3H4M5S", Some(2 * 86400 + 3 * 3600 + 4 * 60 + 5)),
        ("P1Z", None),
        ("30s", Some(30)),
        ("5 min", Some(300)),
        ("2 hr", Some(7200)),
        ("3 days", Some(3 * 86400)),
        ("2 wk", Some(14 * 86400)),
        ("10 lightyears", None),
        ("", None),
    ] {
        assert_eq!(parse_rolling_time_seconds(raw), expected, "{raw}");
    }
    assert_eq!(
        extract_lookback_seconds_with_default(None, "x", None, 42),
        42
    );
    assert_eq!(
        extract_lookback_seconds_with_default(Some(&as_obj(json!({"x": "90"}))), "x", None, 42),
        90
    );
    assert_eq!(
        extract_lookback_seconds_with_default(
            Some(&as_obj(json!({"rollingTime": "Past 15 Minutes"}))),
            "x",
            None,
            42
        ),
        900
    );
    assert_eq!(aggregation_bucket_seconds(3600), 60);
    assert_eq!(aggregation_bucket_seconds(12 * 3600), 300);
    assert_eq!(aggregation_bucket_seconds(3 * 86400), 3600);
    assert_eq!(aggregation_bucket_seconds(30 * 86400), 86400);
    assert_eq!(extract_group_by_keys(None), Vec::<String>::new());
    let gb = extract_group_by_keys(Some(&as_obj(json!({
        "groupByAttributeKeys": ["attributes.host", "time", "name"],
        "groupBy": {"region": true, "ignored": false},
        "groupByAttribute": "zone"
    }))));
    assert_eq!(gb, vec!["host", "region", "zone"]);
    assert_eq!(
        extract_group_by_keys(Some(&as_obj(json!({"groupBy": ["a", "b"]})))),
        vec!["a", "b"]
    );
    for agg in [
        "sum", "min", "max", "count", "p50", "p75", "p90", "p95", "p99", "avg",
    ] {
        let sql = build_scalar_metric_sql(
            &["projectId = 'p'".to_string()],
            Some(agg),
            &["host".to_string()],
            Some(60),
            now,
        );
        assert!(sql.contains("MetricItemV3") && sql.contains("g_0"), "{agg}");
    }
    assert!(
        build_scalar_metric_sql(&["1=1".to_string()], None, &[], None, now).contains("avg(value)")
    );
    assert!((convert_value_for_legend(1024.0, Some("KiB"), Some("MiB")) - 1.0).abs() < 1e-6);
    assert_eq!(convert_value_for_legend(5.0, None, Some("MiB")), 5.0);
    assert_eq!(
        step_anomaly_window_days(&as_obj(json!({
            "monitorCriteria": {"value": {"monitorCriteriaInstanceArray": [
                {"value": {"isEnabled": false, "filters": [{"filterType": "Anomalously High", "anomalyOptions": {"windowDays": 30}}]}},
                {"value": {"isEnabled": true, "recoveryFilters": [{"filterType": "Anomalous", "metricMonitorOptions": {"anomalyOptions": {"windowDays": 21}}}]}}
            ]}}
        }))),
        Some(21)
    );

    // 3. metric_eval.rs: all unit families, anomaly high/low/flat/median-mad/count, forecast, coverage
    for (val, from, to, expect) in [
        (1000.0, "B", "kB", 1.0),
        (1000.0, "kB", "MB", 1.0),
        (1000.0, "MB", "GB", 1.0),
        (1000.0, "GB", "TB", 1.0),
        (1000.0, "TB", "PB", 1.0),
        (1024.0, "KiB", "MiB", 1.0),
        (1024.0, "MiB", "GiB", 1.0),
        (1024.0, "GiB", "TiB", 1.0),
        (1024.0, "TiB", "PiB", 1.0),
        (1_000_000.0, "ns", "ms", 1.0),
        (1000.0, "us", "ms", 1.0),
        (60.0, "s", "min", 1.0),
        (60.0, "min", "h", 1.0),
        (24.0, "h", "d", 1.0),
        (0.5, "1", "%", 50.0),
        (1000.0, "bit", "kbit", 1.0),
        (1000.0, "kbit", "mbit", 1.0),
        (1000.0, "mbit", "gbit", 1.0),
        (1000.0, "gbit", "tbit", 1.0),
    ] {
        assert!(
            (convert_metric_unit(val, Some(from), Some(to)) - expect).abs() < 1e-6,
            "{from}->{to}"
        );
    }
    assert!(convert_metric_unit(f64::NAN, Some("B"), Some("kB")).is_nan());
    assert_eq!(convert_metric_unit(5.0, Some(""), Some("kB")), 5.0);
    assert_eq!(convert_metric_unit(5.0, Some("s"), Some("B")), 5.0);
    assert_eq!(unit_conversion_factor(Some("B"), Some("B")), 1.0);
    let iso = iso_hour_of_week(now);
    assert_eq!(from_stored_hour_of_week(to_stored_hour_of_week(iso)), iso);

    let baseline = build_baseline_from_samples(&[10.0, 12.0, 11.0, 9.0, 10.0, 11.0], 2, 5);
    assert!(!baseline.is_learning);
    assert!(build_baseline_from_samples(&[1.0, 2.0], 1, 5).is_learning);
    assert!(evaluate_anomaly_value(
        "CPU",
        50.0,
        &baseline,
        "Anomalously High",
        Some("High"),
        Some("MedianMad"),
        Some(10.0),
        true,
        1.0
    )
    .is_some());
    assert!(evaluate_anomaly_value(
        "CPU",
        -10.0,
        &baseline,
        "Anomalously Low",
        Some("Low"),
        Some("MeanStd"),
        None,
        true,
        1.0
    )
    .is_some());
    assert!(evaluate_anomaly_value(
        "CPU",
        50.0,
        &baseline,
        "Anomalous",
        None,
        None,
        None,
        true,
        1.0
    )
    .is_some());
    assert!(
        evaluate_anomaly_value("CPU", 50.0, &baseline, "Other", None, None, None, true, 1.0)
            .is_none()
    );
    let flat = build_baseline_from_samples(&[5.0, 5.0, 5.0, 5.0, 5.0], 2, 5);
    assert!(
        evaluate_anomaly_value("CPU", 5.0, &flat, "Anomalous", None, None, None, true, 1.0)
            .is_none()
    );
    assert!(
        evaluate_anomaly_value("CPU", 6.0, &flat, "Anomalous", None, None, None, true, 1.0)
            .is_some()
    );
    assert!(evaluate_count_anomaly(
        "Logs",
        40.0,
        &flat,
        "Anomalously High",
        Some("High"),
        Some("MedianMad"),
        None
    )
    .is_some());
    assert!(evaluate_count_anomaly(
        "Logs",
        40.0,
        &LearnedBaseline {
            is_learning: true,
            ..Default::default()
        },
        "Anomalously High",
        None,
        None,
        None
    )
    .is_none());
    let pts: Vec<(i64, f64)> = (0..6)
        .map(|i| (now.timestamp_millis() + i * 60_000, 50.0 + i as f64 * 10.0))
        .collect();
    let ts_only: Vec<i64> = pts.iter().map(|(t, _)| *t).collect();
    assert!(evaluate_metric_forecast(
        "Disk",
        &pts,
        now.timestamp_millis(),
        now.timestamp_millis() + 300_000,
        1.0,
        95.0,
        "Forecast Above",
        60_000,
        now.timestamp_millis() + 300_000
    )
    .is_some());
    assert!(evaluate_metric_forecast(
        "Disk",
        &pts,
        now.timestamp_millis(),
        now.timestamp_millis() + 300_000,
        1.0,
        20.0,
        "Forecast Below",
        60_000,
        now.timestamp_millis() + 300_000
    )
    .is_none());
    assert!(check_metric_window_coverage(
        "Average",
        &ts_only,
        now.timestamp_millis(),
        now.timestamp_millis() + 300_000,
        60_000,
        Some(60_000),
        now.timestamp_millis() + 300_000,
        false
    ));
    assert!(parse_learned_baseline(Some(&serde_json::to_value(&baseline)?)).is_some());

    // 4. monitor_metrics.rs: extract points for HTTP/Port/Ping/SSL/DNS/NTP/DB/SQL/CustomCode/Synthetic/SNMP/Server/ProbeStatus
    let rich_probe_resp = json!({
        "isOnline": true,
        "responseTimeInMs": 45.0,
        "responseCode": 200,
        "httpTimings": {
            "dnsLookupInMs": 4.0, "tcpConnectInMs": 8.0, "tlsHandshakeInMs": 12.0,
            "timeToFirstByteInMs": 20.0, "downloadInMs": 5.0
        },
        "portTimings": {"dnsLookupInMs": 2.0, "tcpConnectInMs": 3.0},
        "pingResponse": {"packetLossPercent": 0.0, "jitterInMs": 1.2, "isReachable": true, "avgRoundTripTimeInMs": 14.5},
        "sslResponse": {"expiresAt": (now + ChronoDuration::days(30)).to_rfc3339()},
        "dnsResponse": {"isOnline": true, "records": [{"type": "A", "value": "1.2.3.4"}, {"type": "TXT", "value": "v=spf1"}, {"type": "", "value": "bare"}]},
        "ntpResponse": {"isOnline": true, "clockOffsetInMs": -2.5, "stratum": 0, "isSynchronized": true, "rootDispersionInMs": 1.1},
        "databaseMonitorResponse": {"metrics": {"db.active_connections": 12}},
        "sqlQueryMonitorResponse": {"executionTimeInMs": 33.0},
        "customCodeMonitorResponse": {
            "executionTimeInMS": 15.0,
            "customMetrics": [{"name": "orders_processed", "value": 7, "attributes": {"env": "prod", "ok": true, "n": 2, "__proto__.bad": "x"}}]
        },
        "syntheticMonitorResponse": [{"executionTimeInMs": 220.0, "browserType": "Chrome", "screenSizeType": "Desktop"}],
        "snmpResponse": {
            "interfaces": [{"name": "eth0", "interfaceIndex": 1, "isOperationallyUp": true, "inBitsPerSecond": 1000.0, "outBitsPerSecond": 2000.0, "utilizationPercent": 12.5, "errorsPerSecond": 0.0}],
            "oidResponses": [{"oid": "1.3.6.1.2.1.1.3.0", "name": "sysUpTime", "value": 99999.0}]
        }
    });
    let pts_probe = extract_monitor_metric_points(
        "Website",
        pid,
        mid,
        Some("Site"),
        Some(probe_id),
        Some("US-East"),
        Some("s1"),
        &rich_probe_resp,
        now,
        7,
    );
    assert!(
        pts_probe.len() >= 25,
        "expected rich metrics, got {}",
        pts_probe.len()
    );
    assert!(!serialize_metric_points_ndjson(&pts_probe).is_empty());

    let srv_resp = json!({
        "basicInfrastructureMetrics": {
            "cpuMetrics": {"percentUsed": 44.0, "load1": 1.2, "load5": 1.0, "load15": 0.8},
            "memoryMetrics": {"percentUsed": 60.0, "percentFree": 40.0, "swapPercentUsed": 5.0},
            "diskMetrics": [{"diskPath": "/var", "device": "/dev/sda1", "fstype": "ext4", "percentUsed": 70.0, "readBytes": 100.0, "writeBytes": 200.0, "readCount": 5.0, "writeCount": 6.0}],
            "networkMetrics": {
                "interfaces": [{"name": "eth0", "bytesReceived": 10.0, "bytesSent": 20.0, "packetsReceived": 1.0, "packetsSent": 2.0, "errorsIn": 0.0, "errorsOut": 0.0}],
                "connectionsEstablished": 15,
                "connectionsListen": 4
            },
            "hostMetrics": {"uptimeSeconds": 86400}
        },
        "processes": [{"pid": 1}]
    });
    let pts_srv = extract_monitor_metric_points(
        monitor_type::SERVER,
        pid,
        mid,
        Some("Srv"),
        None,
        None,
        None,
        &srv_resp,
        now,
        7,
    );
    assert!(pts_srv.len() >= 15, "got {}", pts_srv.len());
    let pts_ps = extract_monitor_metric_points(
        monitor_type::PROBE_STATUS,
        pid,
        mid,
        Some("Probes"),
        None,
        None,
        None,
        &json!({
            "connectedProbeCount": 2,
            "disconnectedProbeCount": 1,
            "behindProbeCount": 0,
            "probes": [{"probeId": probe_id.to_string(), "probeName": "P1", "isConnected": true, "isBehind": false}]
        }),
        now,
        7,
    );
    assert!(!pts_ps.is_empty());

    // 5. Live PG: resolve_infra_metric_scope (all 12 infra types + resource filters + storage systems),
    // load_absent_series_labels (all 12 AbsenceKinds), compile_security_watchlist_clauses, CriteriaInEffect::load_for_monitor
    if let Some(pg) = TestPg::open().await? {
        for (mt, cfg_json, mname) in [
            (
                monitor_type::DOCKER,
                json!({"containerFilters": {"containerName": "web", "containerImage": "nginx"}}),
                None,
            ),
            (
                monitor_type::PODMAN,
                json!({"hostIdentifier": "Pod-Host", "containerFilters": {"containerName": "api"}}),
                None,
            ),
            (
                monitor_type::KUBERNETES,
                json!({"resourceFilters": {"namespace": "prod", "nodeName": "n1", "podName": "p1", "workloadName": "api", "workloadType": "statefulset"}}),
                None,
            ),
            (
                monitor_type::DOCKER_SWARM,
                json!({"resourceFilters": {"containerName": "c1", "nodeName": "n1", "tasksOnly": true, "containerImage": "nginx"}}),
                None,
            ),
            (
                monitor_type::PROXMOX,
                json!({"resourceFilters": {"nodeName": "pve1"}}),
                None,
            ),
            (
                monitor_type::PROXMOX,
                json!({"resourceFilters": {"scope": "storage", "pveId": "local"}}),
                None,
            ),
            (
                monitor_type::OPENSTACK,
                json!({"resourceFilters": {"regionName": "r1", "availabilityZone": "az1", "hypervisorName": "hv1", "serviceName": "nova", "projectId": "p1"}}),
                Some("openstack_nova_services_up"),
            ),
            (
                monitor_type::OPENSTACK,
                json!({"resourceFilters": {"availabilityZone": "az1", "hypervisorName": "hv1", "projectId": "p1"}}),
                Some("cinder_hypervisor_volume"),
            ),
            (
                monitor_type::VMWARE,
                json!({"resourceFilters": {"datacenterName": "dc1", "clusterName": "cl1", "hostName": "esx1", "vmName": "vm1", "datastoreName": "ds1", "resourcePoolPath": "/rp"}}),
                None,
            ),
            (
                monitor_type::XCP_NG,
                json!({"resourceFilters": {"scope": "VM", "xcpNgId": "UUID1", "hostName": "h1"}}),
                None,
            ),
            (
                monitor_type::CEPH,
                json!({"resourceFilters": {"osdId": "osd.0", "poolId": "1"}}),
                None,
            ),
            (
                monitor_type::STORAGE_ARRAY,
                json!({"storageSystem": "powermax", "resourceFilters": {"volumeName": "v1", "componentName": "c1", "hostName": "h1", "podName": "p1"}}),
                Some("replica_lag"),
            ),
            (
                monitor_type::STORAGE_ARRAY,
                json!({"storageSystem": "powerscale", "resourceFilters": {"componentName": "n1", "fileSystemName": "q1"}}),
                None,
            ),
            (
                monitor_type::STORAGE_ARRAY,
                json!({"storageSystem": "ontap", "resourceFilters": {"volumeName": "v1", "componentName": "n1"}}),
                None,
            ),
            (
                monitor_type::STORAGE_ARRAY,
                json!({"storageSystem": "flashblade", "resourceFilters": {"bucketName": "b1"}}),
                None,
            ),
            (
                monitor_type::IOT_DEVICE,
                json!({"fleetIdentifier": "fleet-1", "resourceFilters": {"deviceType": "sensor"}}),
                None,
            ),
            (
                monitor_type::IOT_DEVICE,
                json!({"fleetIdentifier": "fleet-1"}),
                None,
            ),
        ] {
            let cfg_map = cfg_json.as_object();
            let sc = resolve_infra_scope(&pg.pool, pid, mt, cfg_map, mname).await;
            assert!(
                !sc.sql_clauses.is_empty() || sc.absence_kind.is_some(),
                "{mt}"
            );
        }

        // All 12 AbsenceKind variants + multi-groupBy & mismatch
        assert!(load_absent_series_labels(
            &pg.pool,
            pid,
            &AbsenceKind::Host,
            &["a".to_string(), "b".to_string()],
            now
        )
        .await
        .is_empty());
        for (kind, key) in [
            (AbsenceKind::Host, "resource.host.name"),
            (
                AbsenceKind::IoTDevice {
                    fleet_identifier: "f".to_string(),
                },
                "device.id",
            ),
            (AbsenceKind::KubernetesCluster, "resource.k8s.cluster.name"),
            (AbsenceKind::DockerHost, "oneuptime.docker.host.name"),
            (AbsenceKind::PodmanHost, "oneuptime.podman.host.name"),
            (
                AbsenceKind::DockerSwarmCluster,
                "resource.docker.swarm.cluster.name",
            ),
            (AbsenceKind::ProxmoxCluster, "resource.proxmox.cluster.name"),
            (AbsenceKind::OpenStackCloud, "resource.openstack.cloud.name"),
            (AbsenceKind::VmwareVCenter, "resource.vmware.vcenter.name"),
            (AbsenceKind::XcpNgPool, "resource.xcp_ng.pool.id"),
            (AbsenceKind::CephCluster, "resource.ceph.cluster.name"),
            (AbsenceKind::StorageArray, "resource.storage.array.name"),
            (AbsenceKind::Host, "unrelated.key"),
        ] {
            let _ = load_absent_series_labels(&pg.pool, pid, &kind, &[key.to_string()], now).await;
        }

        // Security watchlist compilation: bad fields + valid fields with exact/glob/ipv4/ipv6/observables/isNotOnList
        let wl_clauses = compile_security_watchlist_clauses(
            &pg.pool,
            pid,
            Some(&json!([
                "not-obj",
                {"field": "invalidField", "watchlistIds": [Uuid::now_v7().to_string()]},
                {"field": "principalIp", "watchlistIds": [Uuid::now_v7().to_string()], "isNotOnList": true},
                {"field": "observables", "watchlistIds": [Uuid::now_v7().to_string()]}
            ])),
        )
        .await;
        assert!(wl_clauses.is_empty());
        let loaded_cie =
            CriteriaInEffect::load_for_monitor(&pg.pool, pid, mid, Some("st".to_string())).await?;
        assert!(!loaded_cie.is_in_effect(&as_obj(json!({"id": "none", "createAlerts": true}))));
    }

    // 6. Live ClickHouse: PromQL range/scalar/agg/binary/unary + anomaly baselines + finished pods + metric formulas
    let Some(ch) = TestClickHouse::open().await? else {
        return Ok(());
    };
    let start = now - ChronoDuration::minutes(10);
    let mut rows_ndjson = String::new();
    // Insert current-window counter & gauge points for two hosts + finished pod phase + earlier-days baseline points
    for (idx, val) in [(0, 10.0), (1, 20.0), (2, 5.0), (3, 35.0)] {
        let ts = start + ChronoDuration::minutes(idx * 2 + 1);
        for (host, mult) in [("h1", 1.0), ("h2", 2.0)] {
            let pt = MonitorMetricPoint {
                project_id: pid,
                primary_entity_id: mid,
                primary_entity_type: "Monitor",
                name: "http_requests_total".to_string(),
                point_type: "Sum",
                time: ts,
                value: val * mult,
                attributes: BTreeMap::from([
                    ("host".to_string(), host.to_string()),
                    ("env".to_string(), "prod".to_string()),
                ]),
                monitor_step_id: None,
                retention_days: 7,
            };
            rows_ndjson.push_str(&serialize_metric_points_ndjson(&[pt]));
        }
    }
    // Finished pod UID row
    rows_ndjson.push_str(&serialize_metric_points_ndjson(&[MonitorMetricPoint {
        project_id: pid,
        primary_entity_id: mid,
        primary_entity_type: "Monitor",
        name: "k8s.pod.phase".to_string(),
        point_type: "Gauge",
        time: now - ChronoDuration::minutes(2),
        value: 3.0,
        attributes: BTreeMap::from([
            (
                "resource.k8s.pod.uid".to_string(),
                "pod-uid-done".to_string(),
            ),
            ("resource.k8s.cluster.name".to_string(), "cl-1".to_string()),
        ]),
        monitor_step_id: None,
        retention_days: 7,
    }]));
    // Earlier-days baseline samples (same hour of week & other days)
    for d in 1..=6 {
        let ts = now - ChronoDuration::days(d);
        rows_ndjson.push_str(&serialize_metric_points_ndjson(&[MonitorMetricPoint {
            project_id: pid,
            primary_entity_id: mid,
            primary_entity_type: "Monitor",
            name: "baseline_metric".to_string(),
            point_type: "Gauge",
            time: ts,
            value: 10.0 + d as f64,
            attributes: BTreeMap::new(),
            monitor_step_id: None,
            retention_days: 30,
        }]));
    }
    ch.client
        .insert_json_each_row_bytes(MONITOR_METRIC_TABLE, rows_ndjson.as_bytes())
        .await?;

    // Finished pods check
    let finished =
        fetch_kubernetes_finished_pod_uids(&ch.client, pid, Some("cl-1"), start, now).await;
    assert_eq!(finished, vec!["pod-uid-done".to_string()]);

    // Metric anomaly baseline (raw earlier days + MV fallback on empty metric)
    let b_raw = fetch_metric_anomaly_baseline(
        &ch.client,
        pid,
        "baseline_metric",
        &[
            format!("projectId = '{}'", pid),
            "name = 'baseline_metric'".to_string(),
        ],
        14,
        now,
    )
    .await;
    assert!(b_raw.is_some());
    assert!(fetch_metric_anomaly_baseline(
        &ch.client,
        pid,
        "no_such_metric",
        &[
            format!("projectId = '{}'", pid),
            "name = 'no_such_metric'".to_string()
        ],
        14,
        now
    )
    .await
    .is_none());

    // Count anomaly baseline against LogItemV3
    let mut log_ndjson = String::new();
    for d in 1..=6 {
        let ts = now - ChronoDuration::days(d);
        log_ndjson.push_str(&json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": ts.format("%Y-%m-%d %H:%M:%S").to_string(),
            "projectId": pid.to_string(),
            "primaryEntityId": mid.to_string(),
            "time": ts.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
            "timeUnixNano": ts.timestamp_nanos_opt().unwrap_or(0).max(0) as u64,
            "severityText": "ERROR",
            "severityNumber": 17,
            "body": "err",
            "traceId": "",
            "spanId": "",
            "attributes": {},
            "retentionDate": (now + ChronoDuration::days(7)).format("%Y-%m-%d %H:%M:%S").to_string()
        }).to_string());
        log_ndjson.push('\n');
    }
    ch.client
        .insert_json_each_row_bytes("LogItemV3", log_ndjson.as_bytes())
        .await?;
    let cnt_bl = fetch_count_anomaly_baseline(
        &ch.client,
        "LogItemV3",
        "time",
        &[format!("projectId = '{}'", pid)],
        300,
        14,
        now,
    )
    .await;
    assert!(cnt_bl.is_some());

    // PromQL full expression matrix against live ClickHouse
    assert_eq!(parse_promql_duration_secs("5m"), Some(300));
    assert_eq!(parse_promql_duration_secs("2h"), Some(7200));
    assert_eq!(parse_promql_duration_secs("1d"), Some(86400));
    assert_eq!(parse_promql_duration_secs("1w"), Some(7 * 86400));
    assert_eq!(parse_promql_duration_secs("bad"), None);
    let _ = promql_evaluation_times(start, now);

    for q in [
        "avg_over_time(http_requests_total[10m])",
        "sum_over_time(http_requests_total[10m])",
        "min_over_time(http_requests_total[10m])",
        "max_over_time(http_requests_total[10m])",
        "count_over_time(http_requests_total[10m])",
        "last_over_time(http_requests_total[10m])",
        "delta(http_requests_total[10m])",
        "changes(http_requests_total[10m])",
        "increase(http_requests_total[10m])",
        "rate(http_requests_total[10m])",
        "irate(http_requests_total[10m])",
        "abs(-http_requests_total)",
        "ceil(http_requests_total)",
        "floor(http_requests_total)",
        "round(http_requests_total)",
        "sqrt(http_requests_total)",
        "sum by (host) (http_requests_total)",
        "avg without (env) (http_requests_total)",
        "min(http_requests_total)",
        "max(http_requests_total)",
        "count(http_requests_total)",
        "stddev(http_requests_total)",
        "http_requests_total + 5",
        "100 - http_requests_total",
        "http_requests_total * 2",
        "http_requests_total / 2",
        "http_requests_total % 7",
        "http_requests_total ^ 2",
        "http_requests_total / 0",
        "http_requests_total + http_requests_total",
        r#"{__name__=~"http_requests_.*", __name__!="other", host!="none", env!~"dev.*"}"#,
    ] {
        let res = evaluate_promql_query(&ch.client, pid, q, start, now, &[]).await?;
        let payload = promql_result_to_payload(&res, q, now);
        assert!(payload.is_object(), "{q}");
    }
    assert!(evaluate_promql_query(&ch.client, pid, "", start, now, &[])
        .await
        .is_err());
    assert!(evaluate_promql_query(
        &ch.client,
        pid,
        "http_requests_total trailing",
        start,
        now,
        &[]
    )
    .await
    .is_err());

    // evaluate_metric_formula arithmetic & error cases
    let series = vec![
        NamedMetricSeries {
            alias: "a".to_string(),
            is_grouped: false,
            points: vec![MetricPoint {
                timestamp: now.to_rfc3339(),
                value: 16.0,
                attributes: BTreeMap::new(),
            }],
        },
        NamedMetricSeries {
            alias: "b".to_string(),
            is_grouped: false,
            points: vec![MetricPoint {
                timestamp: now.to_rfc3339(),
                value: 4.0,
                attributes: BTreeMap::new(),
            }],
        },
    ];
    let f_out = evaluate_metric_formula("($a + $b * 2) / ($b - 2) + -1 ^ 2 % 3 + +$b", &series)?;
    assert!(!f_out.is_empty());
    assert!(evaluate_metric_formula("$unknown + 1", &series).is_err());
    assert!(evaluate_metric_formula("((a + b)", &series).is_err());
    assert!(evaluate_metric_formula("", &series)?.is_empty());
    assert!(evaluate_metric_formula("1 + * 2", &series).is_err());

    Ok(())
}
