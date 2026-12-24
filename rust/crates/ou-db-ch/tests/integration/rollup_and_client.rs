use chrono::{Duration, TimeZone, Utc};
use ou_db_ch::{
    classic_histogram_fanout_expression, compute_entity_key,
    distribution_aware_aggregation_expression, gzip_decompress_bounded,
    insert_mutable_metric_points, is_classic_histogram_bucket_name, is_clickhouse_timeout_response,
    is_distribution_point_type, is_lightweight_delete_refusal, is_mutable_metric_name,
    key_for_container, key_for_host, key_for_k8s_cluster, key_for_service,
    percentile_sample_fanout_expression, replace_entity_mutable_metrics,
    rollup_aggregation_expression, AggregateRequest, AggregationType, ChParamType,
    ClickHouseClient, ClickHouseConfig, ClickHouseError, CountRequest, IngestBuffer, LocalDiskWal,
    LogProjectionRouter, LogProjectionTarget, MetricRollupRouter, MetricRouteTarget,
    MetricRoutingHints, MinuteRollupRange, MutableMetricPoint, QuerySettings, RollupWindowPlan,
    RowDeletionKind, RowDeletionStatements, SortOrder, SpanProjectionRouter, SpanProjectionTarget,
    Statement, WalConfig, WalRecord,
};
use ou_http_kit::testing::{is_behind_a_proxy, run_behind_a_proxy, TestError};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc,
};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;

/// ClickHouse's answer to a query it stopped at its `max_execution_time`.
const TIMED_OUT: &str = "Code: 159. DB::Exception: Timeout exceeded: elapsed 1000.206 ms, maximum: 1000 ms. (TIMEOUT_EXCEEDED) (version 26.7.38.18 (official build))";

fn as_map(v: Value) -> Result<Map<String, Value>, Box<dyn std::error::Error>> {
    v.as_object()
        .cloned()
        .ok_or_else(|| "expected JSON object".into())
}

#[test]
fn entity_keys_minute_rollup_range_and_distribution_expressions(
) -> Result<(), Box<dyn std::error::Error>> {
    let pid = "11111111-1111-1111-1111-111111111111";

    // Entity key determinism, trimming, lowercasing, and separator escaping
    let h1 = key_for_host(pid, "Web-01.Prod ");
    let h2 = key_for_host(pid, "web-01.prod");
    assert_eq!(h1, h2);
    assert_eq!(h1.len(), 16);

    let k1 = key_for_k8s_cluster(pid, "prod|us=east\\1");
    assert_eq!(k1.len(), 16);
    assert_eq!(key_for_container(pid, "ctr-abc").len(), 16);
    let s1 = key_for_service(pid, "checkout", None);
    let s2 = key_for_service(pid, "checkout", Some("payments"));
    let s3 = key_for_service(pid, "checkout", Some("  "));
    assert_eq!(s1, s3);
    assert_ne!(s1, s2);
    let mut custom = BTreeMap::new();
    custom.insert("a=b", "c|d\\e");
    assert_eq!(compute_entity_key(pid, "custom", &custom).len(), 16);

    // MinuteRollupRange exactness plans
    let m0 = Utc
        .with_ymd_and_hms(2026, 5, 1, 10, 0, 0)
        .single()
        .ok_or("m0")?;
    let m60 = Utc
        .with_ymd_and_hms(2026, 5, 1, 11, 0, 0)
        .single()
        .ok_or("m60")?;
    let m0_sec = Utc
        .with_ymd_and_hms(2026, 5, 1, 10, 0, 17)
        .single()
        .ok_or("m0s")?;
    let m15_sec = Utc
        .with_ymd_and_hms(2026, 5, 1, 10, 15, 25)
        .single()
        .ok_or("m15s")?;
    let m60_sec = Utc
        .with_ymd_and_hms(2026, 5, 1, 11, 0, 42)
        .single()
        .ok_or("m60s")?;

    assert!(MinuteRollupRange::is_whole_minute(m0));
    assert!(!MinuteRollupRange::is_whole_minute(m0_sec));
    assert_eq!(MinuteRollupRange::end_operator(true), "<=");
    assert_eq!(MinuteRollupRange::end_operator(false), "<");

    // Inclusive -> Direct with <=
    assert_eq!(
        MinuteRollupRange::plan(m0_sec, m15_sec, true),
        RollupWindowPlan::Direct { end_op: "<=" }
    );
    // Half-open aligned -> Direct with <
    assert_eq!(
        MinuteRollupRange::plan(m0, m60, false),
        RollupWindowPlan::Direct { end_op: "<" }
    );
    // Half-open non-aligned < 30m -> RawOnly
    assert_eq!(
        MinuteRollupRange::plan(m0_sec, m15_sec, false),
        RollupWindowPlan::RawOnly
    );
    // Half-open non-aligned >= 30m -> SplitUnion with 2 edges
    match MinuteRollupRange::plan(m0_sec, m60_sec, false) {
        RollupWindowPlan::SplitUnion { split, edges } => {
            assert_eq!(
                split.whole_from,
                Utc.with_ymd_and_hms(2026, 5, 1, 10, 1, 0)
                    .single()
                    .ok_or("wf")?
            );
            assert_eq!(split.whole_to, m60);
            assert_eq!(edges.len(), 2);
        }
        other => return Err(format!("expected SplitUnion, got {other:?}").into()),
    }
    // Half-open aligned start, non-aligned end >= 30m -> SplitUnion with 1 edge
    match MinuteRollupRange::plan(m0, m60_sec, false) {
        RollupWindowPlan::SplitUnion { edges, .. } => assert_eq!(edges.len(), 1),
        other => return Err(format!("expected SplitUnion, got {other:?}").into()),
    }

    // Distribution helpers
    assert!(is_distribution_point_type(Some("Histogram")));
    assert!(is_distribution_point_type(Some("ExponentialHistogram")));
    assert!(is_distribution_point_type(Some("Summary")));
    assert!(!is_distribution_point_type(Some("Gauge")));
    assert!(!is_distribution_point_type(None));

    assert!(is_classic_histogram_bucket_name(
        "http_request_duration_seconds_bucket"
    ));
    assert!(!is_classic_histogram_bucket_name("_bucket"));
    assert!(!is_classic_histogram_bucket_name("cpu_usage"));

    for agg in [
        AggregationType::Sum,
        AggregationType::Count,
        AggregationType::Min,
        AggregationType::Max,
        AggregationType::Avg,
        AggregationType::P95,
    ] {
        let r = rollup_aggregation_expression(agg);
        assert!(r.contains("Merge("));
        let d = distribution_aware_aggregation_expression(agg, "value");
        assert!(!d.is_empty());
    }
    assert!(percentile_sample_fanout_expression(0.95).contains("ExponentialHistogram"));
    assert!(classic_histogram_fanout_expression().contains("__classic_buckets"));

    Ok(())
}

#[test]
fn metric_rollup_router_all_targets_and_fallbacks() -> Result<(), Box<dyn std::error::Error>> {
    let router = MetricRollupRouter::new("oneuptime");
    let pid = "11111111-1111-1111-1111-111111111111";
    let start = Utc
        .with_ymd_and_hms(2026, 5, 1, 10, 0, 0)
        .single()
        .ok_or("s")?;
    let end = Utc
        .with_ymd_and_hms(2026, 5, 1, 12, 0, 0)
        .single()
        .ok_or("e")?;
    let start_unaligned = Utc
        .with_ymd_and_hms(2026, 5, 1, 10, 0, 15)
        .single()
        .ok_or("su")?;
    let end_unaligned = Utc
        .with_ymd_and_hms(2026, 5, 1, 12, 0, 35)
        .single()
        .ok_or("eu")?;

    // 1. MutableMetricItem (argMax)
    let mut_plan = router.route_aggregate(
        &AggregateRequest {
            query: as_map(json!({"projectId": pid, "name": "k8s.pod.phase"}))?,
            start_timestamp: start,
            end_timestamp: end,
            aggregation_type: AggregationType::Avg,
            aggregate_column_name: "value".into(),
            aggregation_timestamp_column_name: "time".into(),
            aggregation_interval: None,
            timezone: None,
            group_by: vec![],
            group_by_attribute_keys: vec![],
            include_sample_attributes: false,
            top_k: None,
            sort: vec![],
            limit: 100,
            skip: 0,
        },
        &MetricRoutingHints {
            is_mutable_metric: true,
            ..MetricRoutingHints::default()
        },
    )?;
    assert_eq!(mut_plan.target, MetricRouteTarget::MutableMetric);
    assert!(mut_plan
        .compiled
        .statement
        .sql
        .contains("MutableMetricItem"));
    assert!(mut_plan
        .compiled
        .statement
        .sql
        .contains("argMax(value, version)"));
    assert!(mut_plan
        .compiled
        .statement
        .sql
        .contains("isDeleted = false"));

    // 2. All 4 Entity 1m MVs (Host, K8sCluster, Container, Service via hints)
    let host_plan = router.route_aggregate(
        &AggregateRequest {
            query: as_map(json!({
                "projectId": pid,
                "name": "system.cpu.utilization",
                "attributes": { "resource.host.name": "web-01" },
                "time": {"_type": "InBetween", "startValue": start, "endValue": end, "includesEnd": true}
            }))?,
            start_timestamp: start,
            end_timestamp: end,
            aggregation_type: AggregationType::Avg,
            aggregate_column_name: "value".into(),
            aggregation_timestamp_column_name: "time".into(),
            aggregation_interval: None,
            timezone: None,
            group_by: vec![],
            group_by_attribute_keys: vec![],
            include_sample_attributes: false,
            top_k: None,
            sort: vec![],
            limit: 100,
            skip: 0,
        },
        &MetricRoutingHints::default(),
    )?;
    assert_eq!(
        host_plan.target,
        MetricRouteTarget::EntityMv {
            table_name: "MetricItemAggMV1mByHostV2",
            key_column: "hostEntityKey",
            split_union: false,
        }
    );
    assert!(host_plan
        .compiled
        .statement
        .params
        .values()
        .any(|v| v == "MetricItemAggMV1mByHostV2"));

    // K8sCluster with "All" filter (NotEqual "") + non-aligned SplitUnion
    let k8s_split = router.route_aggregate(
        &AggregateRequest {
            query: as_map(json!({
                "projectId": pid,
                "name": "k8s.cpu",
                "attributes": { "resource.k8s.cluster.name": {"_type": "NotEqual", "value": ""} },
                "time": {"_type": "InBetween", "startValue": start_unaligned, "endValue": end_unaligned, "includesEnd": false}
            }))?,
            start_timestamp: start_unaligned,
            end_timestamp: end_unaligned,
            aggregation_type: AggregationType::Sum,
            aggregate_column_name: "value".into(),
            aggregation_timestamp_column_name: "time".into(),
            aggregation_interval: None,
            timezone: None,
            group_by: vec![],
            group_by_attribute_keys: vec![],
            include_sample_attributes: false,
            top_k: None,
            sort: vec![],
            limit: 100,
            skip: 0,
        },
        &MetricRoutingHints::default(),
    )?;
    assert_eq!(
        k8s_split.target,
        MetricRouteTarget::EntityMv {
            table_name: "MetricItemAggMV1mByK8sCluster",
            key_column: "k8sClusterEntityKey",
            split_union: true,
        }
    );
    assert!(k8s_split.compiled.statement.sql.contains("UNION ALL"));

    // Container MV via Includes
    let ctr_plan = router.route_aggregate(
        &AggregateRequest {
            query: as_map(json!({
                "projectId": pid,
                "name": "container.memory",
                "attributes": { "resource.container.id": {"_type": "Includes", "value": ["c1", "c2"]} },
                "time": {"_type": "InBetween", "startValue": start, "endValue": end, "includesEnd": true}
            }))?,
            start_timestamp: start,
            end_timestamp: end,
            aggregation_type: AggregationType::Max,
            aggregate_column_name: "value".into(),
            aggregation_timestamp_column_name: "time".into(),
            aggregation_interval: None,
            timezone: None,
            group_by: vec![],
            group_by_attribute_keys: vec![],
            include_sample_attributes: false,
            top_k: None,
            sort: vec![],
            limit: 100,
            skip: 0,
        },
        &MetricRoutingHints::default(),
    )?;
    assert_eq!(
        ctr_plan.target,
        MetricRouteTarget::EntityMv {
            table_name: "MetricItemAggMV1mByContainer",
            key_column: "containerEntityKey",
            split_union: false,
        }
    );

    // Service MV via hints.service_entity_keys
    let svc_plan = router.route_aggregate(
        &AggregateRequest {
            query: as_map(json!({
                "projectId": pid,
                "name": "http.requests",
                "attributes": { "resource.service.name": "api" },
                "time": {"_type": "InBetween", "startValue": start, "endValue": end, "includesEnd": true}
            }))?,
            start_timestamp: start,
            end_timestamp: end,
            aggregation_type: AggregationType::Count,
            aggregate_column_name: "value".into(),
            aggregation_timestamp_column_name: "time".into(),
            aggregation_interval: None,
            timezone: None,
            group_by: vec![],
            group_by_attribute_keys: vec![],
            include_sample_attributes: false,
            top_k: None,
            sort: vec![],
            limit: 100,
            skip: 0,
        },
        &MetricRoutingHints {
            service_entity_keys: vec!["deadbeef01234567".into()],
            ..MetricRoutingHints::default()
        },
    )?;
    assert_eq!(
        svc_plan.target,
        MetricRouteTarget::EntityMv {
            table_name: "MetricItemAggMV1mByService",
            key_column: "serviceEntityKey",
            split_union: false,
        }
    );

    // 3. Global 1m MV (Direct & SplitUnion)
    let global_direct = router.route_aggregate(
        &AggregateRequest {
            query: as_map(json!({
                "projectId": pid,
                "name": "system.load",
                "time": {"_type": "InBetween", "startValue": start, "endValue": end, "includesEnd": true}
            }))?,
            start_timestamp: start,
            end_timestamp: end,
            aggregation_type: AggregationType::Min,
            aggregate_column_name: "value".into(),
            aggregation_timestamp_column_name: "time".into(),
            aggregation_interval: None,
            timezone: None,
            group_by: vec![],
            group_by_attribute_keys: vec![],
            include_sample_attributes: false,
            top_k: None,
            sort: vec![],
            limit: 100,
            skip: 0,
        },
        &MetricRoutingHints::default(),
    )?;
    assert_eq!(
        global_direct.target,
        MetricRouteTarget::GlobalMv { split_union: false }
    );
    assert!(global_direct
        .compiled
        .statement
        .params
        .values()
        .any(|v| v == "MetricItemAggMV1m"));

    let global_split = router.route_aggregate(
        &AggregateRequest {
            query: as_map(json!({
                "projectId": pid,
                "name": "system.load",
                "time": {"_type": "InBetween", "startValue": start_unaligned, "endValue": end_unaligned, "includesEnd": false}
            }))?,
            start_timestamp: start_unaligned,
            end_timestamp: end_unaligned,
            aggregation_type: AggregationType::Avg,
            aggregate_column_name: "value".into(),
            aggregation_timestamp_column_name: "time".into(),
            aggregation_interval: None,
            timezone: None,
            group_by: vec![],
            group_by_attribute_keys: vec![],
            include_sample_attributes: false,
            top_k: None,
            sort: vec![],
            limit: 100,
            skip: 0,
        },
        &MetricRoutingHints::default(),
    )?;
    assert_eq!(
        global_split.target,
        MetricRouteTarget::GlobalMv { split_union: true }
    );
    assert!(global_split.compiled.statement.sql.contains("UNION ALL"));

    // 4. Raw distribution-aware scalar (with lossless entity key pre-prune)
    let raw_dist = router.route_aggregate(
        &AggregateRequest {
            query: as_map(json!({
                "projectId": pid,
                "name": "http.server.duration",
                "attributes": { "resource.host.name": "web-01", "http.method": "GET" }
            }))?,
            start_timestamp: start,
            end_timestamp: end,
            aggregation_type: AggregationType::Avg,
            aggregate_column_name: "value".into(),
            aggregation_timestamp_column_name: "time".into(),
            aggregation_interval: None,
            timezone: None,
            group_by: vec![],
            group_by_attribute_keys: vec![],
            include_sample_attributes: false,
            top_k: None,
            sort: vec![],
            limit: 100,
            skip: 0,
        },
        &MetricRoutingHints {
            point_type: Some("Histogram".into()),
            ..MetricRoutingHints::default()
        },
    )?;
    assert_eq!(
        raw_dist.target,
        MetricRouteTarget::Raw {
            entity_key_pruned: true,
            weighted_quantile: false,
        }
    );
    assert!(raw_dist
        .compiled
        .statement
        .params
        .values()
        .any(|v| v == "hostEntityKey"));

    // 5. Raw OTel weighted-quantile fanout (P95 on Histogram)
    let raw_p95 = router.route_aggregate(
        &AggregateRequest {
            query: as_map(json!({
                "projectId": pid,
                "name": "http.server.duration"
            }))?,
            start_timestamp: start,
            end_timestamp: end,
            aggregation_type: AggregationType::P95,
            aggregate_column_name: "value".into(),
            aggregation_timestamp_column_name: "time".into(),
            aggregation_interval: None,
            timezone: None,
            group_by: vec![],
            group_by_attribute_keys: vec!["http.route".into()],
            include_sample_attributes: false,
            top_k: None,
            sort: vec![],
            limit: 100,
            skip: 0,
        },
        &MetricRoutingHints {
            point_type: Some("Histogram".into()),
            ..MetricRoutingHints::default()
        },
    )?;
    assert_eq!(
        raw_p95.target,
        MetricRouteTarget::Raw {
            entity_key_pruned: false,
            weighted_quantile: true,
        }
    );
    assert!(raw_p95
        .compiled
        .statement
        .sql
        .contains("quantileExactWeighted(0.95)"));

    // 6. Prometheus classic `_bucket` histogram weighted-quantile fanout
    let raw_classic = router.route_aggregate(
        &AggregateRequest {
            query: as_map(json!({
                "projectId": pid,
                "name": "http_request_duration_seconds_bucket"
            }))?,
            start_timestamp: start,
            end_timestamp: end,
            aggregation_type: AggregationType::P99,
            aggregate_column_name: "value".into(),
            aggregation_timestamp_column_name: "time".into(),
            aggregation_interval: None,
            timezone: None,
            group_by: vec![],
            group_by_attribute_keys: vec![],
            include_sample_attributes: false,
            top_k: None,
            sort: vec![],
            limit: 100,
            skip: 0,
        },
        &MetricRoutingHints::default(),
    )?;
    assert_eq!(
        raw_classic.target,
        MetricRouteTarget::Raw {
            entity_key_pruned: false,
            weighted_quantile: true,
        }
    );
    assert!(raw_classic
        .compiled
        .statement
        .sql
        .contains("__classic_buckets"));

    // Lossless raw entity key pre-prune directly
    let (pruned_map, did_prune) = MetricRollupRouter::with_raw_entity_key_prune(&as_map(json!({
        "projectId": pid,
        "attributes": { "resource.k8s.cluster.name": "prod" }
    }))?);
    assert!(did_prune);
    assert!(pruned_map.contains_key("k8sClusterEntityKey"));

    Ok(())
}

#[test]
fn span_and_log_projection_routers() -> Result<(), Box<dyn std::error::Error>> {
    let pid = "11111111-1111-1111-1111-111111111111";
    let start = Utc
        .with_ymd_and_hms(2026, 5, 1, 10, 0, 0)
        .single()
        .ok_or("s")?;
    let end = Utc
        .with_ymd_and_hms(2026, 5, 1, 12, 0, 0)
        .single()
        .ok_or("e")?;
    let start_u = Utc
        .with_ymd_and_hms(2026, 5, 1, 10, 0, 12)
        .single()
        .ok_or("su")?;
    let end_u = Utc
        .with_ymd_and_hms(2026, 5, 1, 12, 0, 44)
        .single()
        .ok_or("eu")?;

    // SpanProjectionRouter
    let span_router = SpanProjectionRouter::new("oneuptime");

    // Direct count -> proj_hist_by_minute_v2
    let sc1 = span_router.route_count(&CountRequest {
        query: as_map(json!({
            "projectId": pid,
            "primaryEntityId": "svc-1",
            "statusCode": 2,
            "startTime": {"_type": "InBetween", "startValue": start, "endValue": end, "includesEnd": true}
        }))?,
        group_by: vec![],
        exact: false,
    })?;
    assert_eq!(
        sc1.target,
        SpanProjectionTarget::ProjHistByMinuteV2 { split_union: false }
    );
    assert!(sc1
        .compiled
        .statement
        .sql
        .contains("optimize_use_projections = 1"));

    // SplitUnion count -> proj_hist_by_minute_v2 with UNION ALL
    let sc2 = span_router.route_count(&CountRequest {
        query: as_map(json!({
            "projectId": pid,
            "startTime": {"_type": "InBetween", "startValue": start_u, "endValue": end_u, "includesEnd": false}
        }))?,
        group_by: vec![],
        exact: false,
    })?;
    assert_eq!(
        sc2.target,
        SpanProjectionTarget::ProjHistByMinuteV2 { split_union: true }
    );
    assert!(sc2.compiled.statement.sql.contains("UNION ALL"));

    // Exact count bypasses projection -> Raw
    let sc_exact = span_router.route_count(&CountRequest {
        query: as_map(json!({
            "projectId": pid,
            "startTime": {"_type": "InBetween", "startValue": start, "endValue": end, "includesEnd": true}
        }))?,
        group_by: vec![],
        exact: true,
    })?;
    assert_eq!(sc_exact.target, SpanProjectionTarget::Raw);

    // Span aggregate -> proj_agg_by_service
    let sa1 = span_router.route_aggregate(&AggregateRequest {
        query: as_map(json!({
            "projectId": pid,
            "primaryEntityId": "svc-1",
            "startTime": {"_type": "InBetween", "startValue": start, "endValue": end, "includesEnd": true}
        }))?,
        start_timestamp: start,
        end_timestamp: end,
        aggregation_type: AggregationType::Avg,
        aggregate_column_name: "durationUnixNano".into(),
        aggregation_timestamp_column_name: "startTime".into(),
        aggregation_interval: None,
        timezone: None,
        group_by: vec![],
        group_by_attribute_keys: vec![],
        include_sample_attributes: false,
        top_k: None,
        sort: vec![("startTime".into(), SortOrder::Asc)],
        limit: 100,
        skip: 0,
    })?;
    assert_eq!(sa1.target, SpanProjectionTarget::ProjAggByService);
    assert!(sa1
        .compiled
        .statement
        .sql
        .contains("optimize_use_projections = 1"));

    // Span aggregate with unsupported column falls back to Raw
    let sa_raw = span_router.route_aggregate(&AggregateRequest {
        query: as_map(json!({
            "projectId": pid,
            "name": "GET /users"
        }))?,
        start_timestamp: start,
        end_timestamp: end,
        aggregation_type: AggregationType::P95,
        aggregate_column_name: "durationUnixNano".into(),
        aggregation_timestamp_column_name: "startTime".into(),
        aggregation_interval: None,
        timezone: None,
        group_by: vec![],
        group_by_attribute_keys: vec![],
        include_sample_attributes: false,
        top_k: None,
        sort: vec![],
        limit: 100,
        skip: 0,
    })?;
    assert_eq!(sa_raw.target, SpanProjectionTarget::Raw);

    // LogProjectionRouter
    let log_router = LogProjectionRouter::new("oneuptime");

    // Direct count -> proj_severity_histogram_v2
    let lc1 = log_router.route_count(&CountRequest {
        query: as_map(json!({
            "projectId": pid,
            "severityText": "ERROR",
            "time": {"_type": "InBetween", "startValue": start, "endValue": end, "includesEnd": true}
        }))?,
        group_by: vec![],
        exact: false,
    })?;
    assert_eq!(
        lc1.target,
        LogProjectionTarget::ProjSeverityHistogramV2 { split_union: false }
    );

    // SplitUnion count -> proj_severity_histogram_v2
    let lc2 = log_router.route_count(&CountRequest {
        query: as_map(json!({
            "projectId": pid,
            "time": {"_type": "InBetween", "startValue": start_u, "endValue": end_u, "includesEnd": false}
        }))?,
        group_by: vec![],
        exact: false,
    })?;
    assert_eq!(
        lc2.target,
        LogProjectionTarget::ProjSeverityHistogramV2 { split_union: true }
    );
    assert!(lc2.compiled.statement.sql.contains("UNION ALL"));

    // Log aggregate -> proj_severity_histogram_v2
    let la1 = log_router.route_aggregate(&AggregateRequest {
        query: as_map(json!({
            "projectId": pid,
            "time": {"_type": "InBetween", "startValue": start, "endValue": end, "includesEnd": true}
        }))?,
        start_timestamp: start,
        end_timestamp: end,
        aggregation_type: AggregationType::Count,
        aggregate_column_name: "severityNumber".into(),
        aggregation_timestamp_column_name: "time".into(),
        aggregation_interval: None,
        timezone: None,
        group_by: vec!["severityText".into()],
        group_by_attribute_keys: vec![],
        include_sample_attributes: false,
        top_k: None,
        sort: vec![],
        limit: 100,
        skip: 0,
    })?;
    assert_eq!(
        la1.target,
        LogProjectionTarget::ProjSeverityHistogramV2 { split_union: false }
    );

    // Log aggregate with body filter falls back to Raw
    let la_raw = log_router.route_aggregate(&AggregateRequest {
        query: as_map(json!({
            "projectId": pid,
            "body": {"_type": "Search", "value": "timeout"}
        }))?,
        start_timestamp: start,
        end_timestamp: end,
        aggregation_type: AggregationType::Count,
        aggregate_column_name: "severityNumber".into(),
        aggregation_timestamp_column_name: "time".into(),
        aggregation_interval: None,
        timezone: None,
        group_by: vec![],
        group_by_attribute_keys: vec![],
        include_sample_attributes: false,
        top_k: None,
        sort: vec![],
        limit: 100,
        skip: 0,
    })?;
    assert_eq!(la_raw.target, LogProjectionTarget::Raw);

    // Unused Duration import check
    assert!(start + Duration::hours(2) == end);

    Ok(())
}

#[tokio::test]
async fn clickhouse_client_parameterized_queries_timeout_deletes_wal_and_migrations(
) -> Result<(), Box<dyn std::error::Error>> {
    // Error detectors. A stop at the time limit is told by its error's code
    // or type, as Node's isTimeLimitError tells it: a refusal that quotes
    // max_execution_time is none, nor is a status by itself.
    assert!(is_clickhouse_timeout_response(408, TIMED_OUT));
    assert!(is_clickhouse_timeout_response(
        500,
        "Code: 160. DB::Exception: Estimated query execution time (123 seconds) is too long. Maximum: 5. (TOO_SLOW)"
    ));
    assert!(!is_clickhouse_timeout_response(
        404,
        "Code: 47. DB::Exception: Unknown expression identifier `nope` in scope SELECT nope FROM system.one SETTINGS max_execution_time = 5, timeout_overflow_mode = 'throw'. (UNKNOWN_IDENTIFIER) (version 26.7.38.18 (official build))"
    ));
    assert!(!is_clickhouse_timeout_response(504, ""));
    assert!(!is_clickhouse_timeout_response(408, ""));
    assert!(!is_clickhouse_timeout_response(500, "Syntax error"));

    assert!(is_lightweight_delete_refusal(
        "DELETE query is not allowed for this table"
    ));
    assert!(is_lightweight_delete_refusal(
        "Code: 48. DELETE query is not supported"
    ));
    assert!(is_lightweight_delete_refusal("Code: 48. (NOT_IMPLEMENTED)"));
    assert!(!is_lightweight_delete_refusal("Connection refused"));

    assert!(ClickHouseError::Timeout("x".into()).is_timeout());
    assert!(!ClickHouseError::Http("x".into()).is_timeout());

    // Local mock ClickHouse HTTP server returning canned responses per request
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let request_count = Arc::new(AtomicUsize::new(0));
    let captured_requests = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));

    let rc = Arc::clone(&request_count);
    let cap = Arc::clone(&captured_requests);
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 16_384];
            let Ok(n) = sock.read(&mut buf).await else {
                continue;
            };
            let raw = String::from_utf8_lossy(&buf[..n]).into_owned();
            cap.lock().push(raw.clone());
            let idx = rc.fetch_add(1, Ordering::SeqCst);

            let (status, body) = if raw.contains("TIMEOUT_ME") {
                ("408 Request Timeout", TIMED_OUT)
            } else if raw.contains("ERR_500") {
                ("500 Internal Server Error", "some server failure")
            } else if raw.contains("BAD_JSON_ROW") {
                ("200 OK", "not-valid-json\n")
            } else if raw.contains("REFUSE_LW_DELETE") {
                ("500 Internal Server Error", "DELETE query is not supported")
            } else if raw.contains("FAIL_LW_OTHER") {
                ("500 Internal Server Error", "unexpected delete failure")
            } else if raw.contains("system.columns") {
                ("200 OK", "{\"name\":\"_id\"}\n{\"name\":\"body\"}\n")
            } else if raw.contains("SELECT name FROM ou_ch_data_migrations") {
                ("200 OK", "{\"name\":\"mig_already\"}\n")
            } else if raw.contains("FORMAT JSONEachRow") {
                (
                    "200 OK",
                    "{\"_id\":\"row-1\",\"cnt\":7}\n{\"_id\":\"row-2\",\"cnt\":9}\n",
                )
            } else {
                ("200 OK", "Ok.\n")
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            if idx > 40 {
                break;
            }
        }
    });

    let mut cfg = ClickHouseConfig::new(format!("http://{addr}"));
    cfg.password = "secret-pw".to_string();
    let client = ClickHouseClient::new(cfg)?;
    let _ = format!("{client:?}");
    assert_eq!(client.database(), "oneuptime");

    // 1. ping & execute
    client.ping().await?;
    client.execute("SELECT 1").await?;

    // 2. execute_statement with params + SETTINGS
    let mut stmt = Statement::from_sql("SELECT _id FROM LogItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, "proj-1");
    client
        .execute_statement(&stmt, &QuerySettings::interactive())
        .await?;

    // 3. query_statement_rows & query_statement_json_values
    let rows = client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["_id"], "row-1");

    // Verify param_p0 was sent on the query string and SETTINGS appended
    let saw_param_and_settings = captured_requests
        .lock()
        .iter()
        .any(|r| r.contains("param_p0=proj-1") && r.contains("SETTINGS"));
    assert!(saw_param_and_settings);

    // 4. Timeout -> ClickHouseError::Timeout
    let timeout_stmt = Statement::from_sql("SELECT TIMEOUT_ME");
    let err = client
        .query_statement_json_values(&timeout_stmt, &QuerySettings::interactive())
        .await
        .err()
        .ok_or("expected timeout error")?;
    assert!(err.is_timeout());

    // 5. Generic 500 -> ClickHouseError::Http, invalid JSON -> ClickHouseError::Protocol
    assert!(matches!(
        client.execute("SELECT ERR_500").await,
        Err(ClickHouseError::Http(_))
    ));
    assert!(matches!(
        client
            .query_statement_json_values(
                &Statement::from_sql("SELECT BAD_JSON_ROW"),
                &QuerySettings::default()
            )
            .await,
        Err(ClickHouseError::Protocol(_))
    ));

    // 6. execute_row_deletion: lightweight success, refusal + cached fallback, non-refusal fallback
    let ok_del = RowDeletionStatements {
        table: "oneuptime.OkTableLocal".into(),
        lightweight: Statement::from_sql("DELETE FROM oneuptime.OkTableLocal WHERE _id = '1'"),
        mutation: Statement::from_sql("ALTER TABLE oneuptime.OkTableLocal DELETE WHERE _id = '1'"),
    };
    assert_eq!(
        client
            .execute_row_deletion(&ok_del, &QuerySettings::default())
            .await?,
        RowDeletionKind::Lightweight
    );

    let refuse_del = RowDeletionStatements {
        table: "oneuptime.RefuseTableLocal".into(),
        lightweight: Statement::from_sql("DELETE FROM REFUSE_LW_DELETE WHERE _id = '1'"),
        mutation: Statement::from_sql(
            "ALTER TABLE oneuptime.RefuseTableLocal DELETE WHERE _id = '1'",
        ),
    };
    assert_eq!(
        client
            .execute_row_deletion(&refuse_del, &QuerySettings::default())
            .await?,
        RowDeletionKind::Mutation
    );
    // Second call uses cached refusal directly without retrying lightweight DELETE!
    assert_eq!(
        client
            .execute_row_deletion(&refuse_del, &QuerySettings::default())
            .await?,
        RowDeletionKind::Mutation
    );

    let other_del = RowDeletionStatements {
        table: "oneuptime.OtherFailLocal".into(),
        lightweight: Statement::from_sql("DELETE FROM FAIL_LW_OTHER WHERE _id = '1'"),
        mutation: Statement::from_sql(
            "ALTER TABLE oneuptime.OtherFailLocal DELETE WHERE _id = '1'",
        ),
    };
    assert_eq!(
        client
            .execute_row_deletion(&other_del, &QuerySettings::default())
            .await?,
        RowDeletionKind::Mutation
    );

    // 7. insert_json_each_row_bytes (empty no-op + gzip payload) & flush_wal
    client.insert_json_each_row_bytes("LogItemV3", b"").await?;
    let dir = tempdir()?;
    let wal = LocalDiskWal::open(WalConfig::new(dir.path().join("wal")))?;
    assert_eq!(client.flush_wal(&wal).await?, 0);
    wal.append(&WalRecord {
        table: "LogItemV3".into(),
        payload: b"{\"body\":\"hello\"}\n".to_vec(),
    })
    .await?;
    assert_eq!(client.flush_wal(&wal).await?, 1);
    assert_eq!(wal.total_bytes(), 0);

    // 8. verify_table_columns (compatible & incompatible)
    let compat = client
        .verify_table_columns("LogItemV3", &["_id", "body"])
        .await?;
    assert!(compat.compatible);
    let incompat = client
        .verify_table_columns("LogItemV3", &["_id", "missing_col"])
        .await?;
    assert!(!incompat.compatible);
    assert_eq!(incompat.missing_columns, vec!["missing_col"]);

    // 9. run_data_migrations (skips mig_already, applies mig_new)
    let applied = client
        .run_data_migrations(&[("mig_already", "SELECT 1"), ("mig_new", "SELECT 2")])
        .await?;
    assert_eq!(applied, vec!["mig_new"]);

    // 10. Error paths on ping, insert_json_each_row_bytes, and unreachable host
    assert!(client
        .insert_json_each_row_bytes("ERR_500", b"{\"a\":1}\n")
        .await
        .is_err());
    let unreachable = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    assert!(unreachable.ping().await.is_err());

    // 11. A ping the server answers with an error, an insert it runs out of
    // time on, and a statement that brings its own SETTINGS clause, which is
    // sent without a second one.
    let failing = ClickHouseClient::new(ClickHouseConfig::new(format!("http://{addr}/ERR_500")))?;
    match failing.ping().await {
        Err(ClickHouseError::Http(message)) => {
            assert_eq!(message, "ping failed with status 500 Internal Server Error");
        }
        other => return Err(format!("expected a failed ping, got {other:?}").into()),
    }
    match client
        .insert_json_each_row_bytes("TIMEOUT_ME", b"{\"a\":1}\n")
        .await
    {
        Err(ClickHouseError::Timeout(message)) => {
            assert_eq!(
                message,
                format!("insert HTTP 408 Request Timeout: {TIMED_OUT}")
            );
        }
        other => return Err(format!("expected an insert timeout, got {other:?}").into()),
    }
    client
        .execute_statement(
            &Statement::from_sql("SELECT OWN_CLAUSE SETTINGS max_threads = 1"),
            &QuerySettings::interactive(),
        )
        .await?;
    let own_settings = captured_requests
        .lock()
        .iter()
        .find(|r| r.contains("OWN_CLAUSE"))
        .cloned()
        .ok_or("the statement was not sent")?;
    assert_eq!(
        own_settings.matches(" SETTINGS ").count(),
        1,
        "{own_settings}"
    );

    server.abort();
    Ok(())
}

#[test]
fn rollup_deep_routing_and_edge_cases() -> Result<(), Box<dyn std::error::Error>> {
    use ou_db_ch::AggregationInterval;

    let router = MetricRollupRouter::new("oneuptime");
    let pid = "11111111-1111-1111-1111-111111111111";
    let start = Utc
        .with_ymd_and_hms(2026, 5, 1, 10, 0, 0)
        .single()
        .ok_or("s")?;
    let end = Utc
        .with_ymd_and_hms(2026, 5, 1, 12, 0, 0)
        .single()
        .ok_or("e")?;
    let short_start = Utc
        .with_ymd_and_hms(2026, 5, 1, 10, 0, 10)
        .single()
        .ok_or("ss")?;
    let short_end = Utc
        .with_ymd_and_hms(2026, 5, 1, 10, 10, 20)
        .single()
        .ok_or("se")?;

    // 1. entityScope-only routing onto Entity MV (host)
    let host_key = key_for_host(pid, "web-01");
    let es_only = router.route_aggregate(
        &AggregateRequest {
            query: as_map(json!({
                "projectId": pid,
                "name": {"_type": "Includes", "value": ["cpu.user", "cpu.sys"]},
                "entityScope": {
                    "attributeKey": "resource.host.name",
                    "attributeValue": "web-01",
                    "entityKeys": [host_key]
                },
                "time": {"_type": "InBetween", "startValue": start, "endValue": end, "includesEnd": true}
            }))?,
            start_timestamp: start,
            end_timestamp: end,
            aggregation_type: AggregationType::Sum,
            aggregate_column_name: "value".into(),
            aggregation_timestamp_column_name: "time".into(),
            aggregation_interval: Some(AggregationInterval::Total),
            timezone: None,
            group_by: vec!["name".into()],
            group_by_attribute_keys: vec![],
            include_sample_attributes: false,
            top_k: None,
            sort: vec![("value".into(), SortOrder::Desc)],
            limit: 50,
            skip: 0,
        },
        &MetricRoutingHints::default(),
    )?;
    assert_eq!(
        es_only.target,
        MetricRouteTarget::EntityMv {
            table_name: "MetricItemAggMV1mByHostV2",
            key_column: "hostEntityKey",
            split_union: false,
        }
    );

    // Global MV with primaryEntityId Includes filter
    let global_with_ids = router.route_aggregate(
        &AggregateRequest {
            query: as_map(json!({
                "projectId": pid,
                "name": {"_type": "Includes", "value": ["cpu.user", "cpu.sys"]},
                "primaryEntityId": {"_type": "Includes", "value": ["svc-1", "svc-2"]},
                "time": {"_type": "InBetween", "startValue": start, "endValue": end, "includesEnd": true}
            }))?,
            start_timestamp: start,
            end_timestamp: end,
            aggregation_type: AggregationType::Sum,
            aggregate_column_name: "value".into(),
            aggregation_timestamp_column_name: "time".into(),
            aggregation_interval: Some(AggregationInterval::Total),
            timezone: None,
            group_by: vec!["name".into()],
            group_by_attribute_keys: vec![],
            include_sample_attributes: false,
            top_k: None,
            sort: vec![("value".into(), SortOrder::Desc)],
            limit: 50,
            skip: 0,
        },
        &MetricRoutingHints::default(),
    )?;
    assert_eq!(
        global_with_ids.target,
        MetricRouteTarget::GlobalMv { split_union: false }
    );

    // 2. attributes + matching entityScope routes to Entity MV; mismatched entityScope falls back to Raw
    let matching_es = router.route_aggregate(
        &AggregateRequest {
            query: as_map(json!({
                "projectId": pid,
                "name": {"_type": "EqualTo", "value": "cpu.user"},
                "attributes": {"resource.host.name": {"_type": "EqualTo", "value": "web-01"}},
                "entityScope": {
                    "attributeKey": "resource.host.name",
                    "attributeValue": "web-01",
                    "entityKeys": [key_for_host(pid, "web-01")]
                },
                "time": {"_type": "InBetween", "startValue": start, "endValue": end, "includesEnd": true}
            }))?,
            start_timestamp: start,
            end_timestamp: end,
            aggregation_type: AggregationType::Avg,
            aggregate_column_name: "value".into(),
            aggregation_timestamp_column_name: "time".into(),
            aggregation_interval: None,
            timezone: None,
            group_by: vec!["name".into()],
            group_by_attribute_keys: vec![],
            include_sample_attributes: false,
            top_k: None,
            sort: vec![("time".into(), SortOrder::Desc)],
            limit: 50,
            skip: 0,
        },
        &MetricRoutingHints::default(),
    )?;
    assert!(matches!(
        matching_es.target,
        MetricRouteTarget::EntityMv { .. }
    ));

    let mismatched_es = router.route_aggregate(
        &AggregateRequest {
            query: as_map(json!({
                "projectId": pid,
                "name": "cpu.user",
                "attributes": {"resource.host.name": "web-01"},
                "entityScope": {
                    "attributeKey": "resource.host.name",
                    "attributeValue": "other-host",
                    "entityKeys": ["deadbeef00000000"]
                },
                "time": {"_type": "InBetween", "startValue": start, "endValue": end, "includesEnd": true}
            }))?,
            start_timestamp: start,
            end_timestamp: end,
            aggregation_type: AggregationType::Avg,
            aggregate_column_name: "value".into(),
            aggregation_timestamp_column_name: "time".into(),
            aggregation_interval: None,
            timezone: None,
            group_by: vec![],
            group_by_attribute_keys: vec![],
            include_sample_attributes: false,
            top_k: None,
            sort: vec![],
            limit: 50,
            skip: 0,
        },
        &MetricRoutingHints::default(),
    )?;
    assert!(matches!(
        mismatched_es.target,
        MetricRouteTarget::Raw { .. }
    ));

    // 3. MutableMetricItem with group_by + Total + sort
    let mut_gb = router.route_aggregate(
        &AggregateRequest {
            query: as_map(json!({"projectId": pid, "name": "k8s.pod.status"}))?,
            start_timestamp: start,
            end_timestamp: end,
            aggregation_type: AggregationType::Max,
            aggregate_column_name: "value".into(),
            aggregation_timestamp_column_name: "time".into(),
            aggregation_interval: Some(AggregationInterval::Total),
            timezone: None,
            group_by: vec!["name".into()],
            group_by_attribute_keys: vec![],
            include_sample_attributes: false,
            top_k: None,
            sort: vec![("value".into(), SortOrder::Desc)],
            limit: 20,
            skip: 0,
        },
        &MetricRoutingHints {
            is_mutable_metric: true,
            ..MetricRoutingHints::default()
        },
    )?;
    assert_eq!(mut_gb.target, MetricRouteTarget::MutableMetric);

    // 4. Raw distribution & weighted quantile with group_by + Total + sort
    let raw_dist_gb = router.route_aggregate(
        &AggregateRequest {
            query: as_map(json!({
                "projectId": pid,
                "name": "http.dur",
                "attributes": {"resource.container.id": "c1", "env": "prod"}
            }))?,
            start_timestamp: start,
            end_timestamp: end,
            aggregation_type: AggregationType::Sum,
            aggregate_column_name: "value".into(),
            aggregation_timestamp_column_name: "time".into(),
            aggregation_interval: Some(AggregationInterval::Total),
            timezone: None,
            group_by: vec!["name".into()],
            group_by_attribute_keys: vec![],
            include_sample_attributes: false,
            top_k: None,
            sort: vec![("value".into(), SortOrder::Desc)],
            limit: 20,
            skip: 0,
        },
        &MetricRoutingHints {
            point_type: Some("Summary".into()),
            ..MetricRoutingHints::default()
        },
    )?;
    assert!(matches!(
        raw_dist_gb.target,
        MetricRouteTarget::Raw {
            entity_key_pruned: true,
            ..
        }
    ));

    let raw_wq_total = router.route_aggregate(
        &AggregateRequest {
            query: as_map(json!({"projectId": pid, "name": "http.dur"}))?,
            start_timestamp: start,
            end_timestamp: end,
            aggregation_type: AggregationType::P50,
            aggregate_column_name: "value".into(),
            aggregation_timestamp_column_name: "time".into(),
            aggregation_interval: Some(AggregationInterval::Total),
            timezone: None,
            group_by: vec!["name".into()],
            group_by_attribute_keys: vec![],
            include_sample_attributes: false,
            top_k: None,
            sort: vec![("value".into(), SortOrder::Desc)],
            limit: 20,
            skip: 0,
        },
        &MetricRoutingHints {
            point_type: Some("ExponentialHistogram".into()),
            ..MetricRoutingHints::default()
        },
    )?;
    assert!(matches!(
        raw_wq_total.target,
        MetricRouteTarget::Raw {
            weighted_quantile: true,
            ..
        }
    ));

    // 5. SpanProjectionRouter: Count, P99, RawOnly (<30m), missing startTime, unsupported keys
    let span_router = SpanProjectionRouter::new("oneuptime");
    let sc_short = span_router.route_count(&CountRequest {
        query: as_map(json!({
            "projectId": pid,
            "startTime": {"_type": "InBetween", "startValue": short_start, "endValue": short_end, "includesEnd": false}
        }))?,
        group_by: vec![],
        exact: false,
    })?;
    assert_eq!(sc_short.target, SpanProjectionTarget::Raw);

    let sc_no_time = span_router.route_count(&CountRequest {
        query: as_map(json!({"projectId": pid}))?,
        group_by: vec![],
        exact: false,
    })?;
    assert_eq!(sc_no_time.target, SpanProjectionTarget::Raw);

    let sa_count = span_router.route_aggregate(&AggregateRequest {
        query: as_map(json!({
            "projectId": pid,
            "statusCode": 2,
            "startTime": {"_type": "InBetween", "startValue": start, "endValue": end, "includesEnd": true}
        }))?,
        start_timestamp: start,
        end_timestamp: end,
        aggregation_type: AggregationType::Count,
        aggregate_column_name: "durationUnixNano".into(),
        aggregation_timestamp_column_name: "startTime".into(),
        aggregation_interval: None,
        timezone: None,
        group_by: vec![],
        group_by_attribute_keys: vec![],
        include_sample_attributes: false,
        top_k: None,
        sort: vec![],
        limit: 50,
        skip: 0,
    })?;
    assert_eq!(
        sa_count.target,
        SpanProjectionTarget::ProjHistByMinuteV2 { split_union: false }
    );

    let sa_p99 = span_router.route_aggregate(&AggregateRequest {
        query: as_map(json!({
            "projectId": pid,
            "startTime": {"_type": "InBetween", "startValue": start, "endValue": end, "includesEnd": true}
        }))?,
        start_timestamp: start,
        end_timestamp: end,
        aggregation_type: AggregationType::P99,
        aggregate_column_name: "durationUnixNano".into(),
        aggregation_timestamp_column_name: "startTime".into(),
        aggregation_interval: None,
        timezone: None,
        group_by: vec![],
        group_by_attribute_keys: vec![],
        include_sample_attributes: false,
        top_k: None,
        sort: vec![],
        limit: 50,
        skip: 0,
    })?;
    assert_eq!(sa_p99.target, SpanProjectionTarget::ProjAggByService);

    let sa_unaligned = span_router.route_aggregate(&AggregateRequest {
        query: as_map(json!({
            "projectId": pid,
            "startTime": {"_type": "InBetween", "startValue": short_start, "endValue": short_end, "includesEnd": false}
        }))?,
        start_timestamp: short_start,
        end_timestamp: short_end,
        aggregation_type: AggregationType::Avg,
        aggregate_column_name: "durationUnixNano".into(),
        aggregation_timestamp_column_name: "startTime".into(),
        aggregation_interval: None,
        timezone: None,
        group_by: vec![],
        group_by_attribute_keys: vec![],
        include_sample_attributes: false,
        top_k: None,
        sort: vec![],
        limit: 50,
        skip: 0,
    })?;
    assert_eq!(sa_unaligned.target, SpanProjectionTarget::Raw);

    // 6. LogProjectionRouter: exact count, RawOnly short window, Total interval aggregate (HAVING count() > 0)
    let log_router = LogProjectionRouter::new("oneuptime");
    let lc_exact = log_router.route_count(&CountRequest {
        query: as_map(json!({
            "projectId": pid,
            "time": {"_type": "InBetween", "startValue": start, "endValue": end, "includesEnd": true}
        }))?,
        group_by: vec![],
        exact: true,
    })?;
    assert_eq!(lc_exact.target, LogProjectionTarget::Raw);

    let lc_short = log_router.route_count(&CountRequest {
        query: as_map(json!({
            "projectId": pid,
            "time": {"_type": "InBetween", "startValue": short_start, "endValue": short_end, "includesEnd": false}
        }))?,
        group_by: vec![],
        exact: false,
    })?;
    assert_eq!(lc_short.target, LogProjectionTarget::Raw);

    let la_total = log_router.route_aggregate(&AggregateRequest {
        query: as_map(json!({
            "projectId": pid,
            "time": {"_type": "InBetween", "startValue": start, "endValue": end, "includesEnd": true}
        }))?,
        start_timestamp: start,
        end_timestamp: end,
        aggregation_type: AggregationType::Count,
        aggregate_column_name: "severityNumber".into(),
        aggregation_timestamp_column_name: "time".into(),
        aggregation_interval: Some(AggregationInterval::Total),
        timezone: None,
        group_by: vec![],
        group_by_attribute_keys: vec![],
        include_sample_attributes: false,
        top_k: None,
        sort: vec![],
        limit: 50,
        skip: 0,
    })?;
    assert_eq!(
        la_total.target,
        LogProjectionTarget::ProjSeverityHistogramV2 { split_union: false }
    );
    assert!(la_total
        .compiled
        .statement
        .sql
        .contains("HAVING count() > 0"));

    // with_raw_entity_key_prune without projectId -> false; plus EqualTo & Includes on host/container/k8s
    let (_, pruned_no_pid) = MetricRollupRouter::with_raw_entity_key_prune(&Map::new());
    assert!(!pruned_no_pid);
    for attr_filter in [
        json!({"resource.host.name": {"_type": "EqualTo", "value": "web-01"}}),
        json!({"resource.container.id": {"_type": "Includes", "value": ["c1", "c2"]}}),
        json!({"resource.k8s.cluster.name": {"_type": "EqualTo", "value": "prod"}}),
        json!({"resource.host.name": ""}),
    ] {
        let mut q = Map::new();
        q.insert("projectId".into(), json!(pid));
        q.insert("attributes".into(), attr_filter);
        let _ = MetricRollupRouter::with_raw_entity_key_prune(&q);
    }

    // SplitUnion with group_by + Total on Global MV & Entity MV
    let unaligned_s = Utc
        .with_ymd_and_hms(2026, 5, 1, 10, 0, 20)
        .single()
        .ok_or("us")?;
    let unaligned_e = Utc
        .with_ymd_and_hms(2026, 5, 1, 12, 0, 40)
        .single()
        .ok_or("ue")?;
    let split_gb = router.route_aggregate(
        &AggregateRequest {
            query: as_map(json!({
                "projectId": pid,
                "name": "cpu",
                "time": {"_type": "InBetween", "startValue": unaligned_s, "endValue": unaligned_e, "includesEnd": false}
            }))?,
            start_timestamp: unaligned_s,
            end_timestamp: unaligned_e,
            aggregation_type: AggregationType::Avg,
            aggregate_column_name: "value".into(),
            aggregation_timestamp_column_name: "time".into(),
            aggregation_interval: Some(AggregationInterval::Total),
            timezone: None,
            group_by: vec!["name".into()],
            group_by_attribute_keys: vec![],
            include_sample_attributes: false,
            top_k: None,
            sort: vec![("value".into(), SortOrder::Desc)],
            limit: 50,
            skip: 0,
        },
        &MetricRoutingHints::default(),
    )?;
    assert_eq!(
        split_gb.target,
        MetricRouteTarget::GlobalMv { split_union: true }
    );

    // Service MV without hints falls back to Raw
    let svc_no_hints = router.route_aggregate(
        &AggregateRequest {
            query: as_map(json!({
                "projectId": pid,
                "name": "http.reqs",
                "attributes": {"resource.service.name": "api"},
                "time": {"_type": "InBetween", "startValue": start, "endValue": end, "includesEnd": true}
            }))?,
            start_timestamp: start,
            end_timestamp: end,
            aggregation_type: AggregationType::Sum,
            aggregate_column_name: "value".into(),
            aggregation_timestamp_column_name: "time".into(),
            aggregation_interval: None,
            timezone: None,
            group_by: vec![],
            group_by_attribute_keys: vec![],
            include_sample_attributes: false,
            top_k: None,
            sort: vec![],
            limit: 50,
            skip: 0,
        },
        &MetricRoutingHints::default(),
    )?;
    assert!(matches!(svc_no_hints.target, MetricRouteTarget::Raw { .. }));

    // Service MV with NotNull ("All") routes to MetricItemAggMV1mByService!
    let svc_all = router.route_aggregate(
        &AggregateRequest {
            query: as_map(json!({
                "projectId": pid,
                "name": "http.reqs",
                "attributes": {"resource.service.name": {"_type": "NotNull"}},
                "time": {"_type": "InBetween", "startValue": start, "endValue": end, "includesEnd": true}
            }))?,
            start_timestamp: start,
            end_timestamp: end,
            aggregation_type: AggregationType::Sum,
            aggregate_column_name: "value".into(),
            aggregation_timestamp_column_name: "time".into(),
            aggregation_interval: None,
            timezone: None,
            group_by: vec![],
            group_by_attribute_keys: vec![],
            include_sample_attributes: false,
            top_k: None,
            sort: vec![],
            limit: 50,
            skip: 0,
        },
        &MetricRoutingHints::default(),
    )?;
    assert_eq!(
        svc_all.target,
        MetricRouteTarget::EntityMv {
            table_name: "MetricItemAggMV1mByService",
            key_column: "serviceEntityKey",
            split_union: false,
        }
    );

    // SpanProjectionRouter & LogProjectionRouter fallback branches (no startTime, wrong column, group_by, non-aligned)
    let sa_notime = span_router.route_aggregate(&AggregateRequest {
        query: as_map(json!({"projectId": pid}))?,
        start_timestamp: start,
        end_timestamp: end,
        aggregation_type: AggregationType::Avg,
        aggregate_column_name: "durationUnixNano".into(),
        aggregation_timestamp_column_name: "startTime".into(),
        aggregation_interval: None,
        timezone: None,
        group_by: vec![],
        group_by_attribute_keys: vec![],
        include_sample_attributes: false,
        top_k: None,
        sort: vec![],
        limit: 50,
        skip: 0,
    })?;
    assert_eq!(sa_notime.target, SpanProjectionTarget::Raw);

    let la_notime = log_router.route_aggregate(&AggregateRequest {
        query: as_map(json!({"projectId": pid}))?,
        start_timestamp: start,
        end_timestamp: end,
        aggregation_type: AggregationType::Count,
        aggregate_column_name: "severityNumber".into(),
        aggregation_timestamp_column_name: "time".into(),
        aggregation_interval: None,
        timezone: None,
        group_by: vec![],
        group_by_attribute_keys: vec![],
        include_sample_attributes: false,
        top_k: None,
        sort: vec![],
        limit: 50,
        skip: 0,
    })?;
    assert_eq!(la_notime.target, LogProjectionTarget::Raw);

    let la_unaligned = log_router.route_aggregate(&AggregateRequest {
        query: as_map(json!({
            "projectId": pid,
            "time": {"_type": "InBetween", "startValue": short_start, "endValue": short_end, "includesEnd": false}
        }))?,
        start_timestamp: short_start,
        end_timestamp: short_end,
        aggregation_type: AggregationType::Count,
        aggregate_column_name: "severityNumber".into(),
        aggregation_timestamp_column_name: "time".into(),
        aggregation_interval: None,
        timezone: None,
        group_by: vec![],
        group_by_attribute_keys: vec![],
        include_sample_attributes: false,
        top_k: None,
        sort: vec![],
        limit: 50,
        skip: 0,
    })?;
    assert_eq!(la_unaligned.target, LogProjectionTarget::Raw);

    Ok(())
}

/// An aggregate of `column` over `query`, from 10:00 to 12:00 on 1 May 2026,
/// in `interval` buckets (`None`: the window's own), grouped by `group_by`.
fn aggregate(
    query: Value,
    aggregation_type: AggregationType,
    column: &str,
    interval: Option<ou_db_ch::AggregationInterval>,
    group_by: &[&str],
) -> Result<AggregateRequest, Box<dyn std::error::Error>> {
    let start = Utc
        .with_ymd_and_hms(2026, 5, 1, 10, 0, 0)
        .single()
        .ok_or("start")?;
    Ok(AggregateRequest {
        query: as_map(query)?,
        start_timestamp: start,
        end_timestamp: start + Duration::hours(2),
        aggregation_type,
        aggregate_column_name: column.to_string(),
        aggregation_timestamp_column_name: if column == "durationUnixNano" {
            "startTime".to_string()
        } else {
            "time".to_string()
        },
        aggregation_interval: interval,
        timezone: None,
        group_by: group_by.iter().map(ToString::to_string).collect(),
        group_by_attribute_keys: vec![],
        include_sample_attributes: false,
        top_k: None,
        sort: vec![],
        limit: 100,
        skip: 0,
    })
}

/// A range on `column` from `from` to `to` (`HH:MM:SS` on 1 May 2026).
fn between(from: &str, to: &str) -> Value {
    json!({
        "_type": "InBetween",
        "startValue": format!("2026-05-01 {from}"),
        "endValue": format!("2026-05-01 {to}"),
        "includesEnd": true,
    })
}

#[test]
fn every_route_of_the_rollup_routers_is_taken() -> Result<(), Box<dyn std::error::Error>> {
    use ou_db_ch::AggregationInterval::{Hour, Total};
    let metrics = MetricRollupRouter::new("db");
    let plain = MetricRoutingHints::default();
    let raw = MetricRouteTarget::Raw {
        entity_key_pruned: false,
        weighted_quantile: false,
    };
    let two_hours = between("10:00:00", "12:00:00");
    let route = |query: Value, group_by: &[&str], interval, hints: &MetricRoutingHints| {
        aggregate(query, AggregationType::Avg, "value", interval, group_by)
            .and_then(|req| metrics.route_aggregate(&req, hints).map_err(Into::into))
    };

    // A window no rollup serves (under 30 minutes, off the minute), and one a
    // rollup serves but neither view can read (a filter on a column of
    // neither): both read the raw rows.
    let short = json!({
        "_type": "InBetween",
        "startValue": "2026-05-01 10:00:15",
        "endValue": "2026-05-01 10:20:35",
        "includesEnd": false,
    });
    // A window a rollup serves whole has no split; one that ends on a whole
    // minute has a raw edge at its start only.
    let at = |second: u32| {
        Utc.with_ymd_and_hms(2026, 5, 1, 10, 0, second)
            .single()
            .ok_or("at")
    };
    assert_eq!(
        MinuteRollupRange::split(at(15)?, at(15)? + Duration::hours(1), true),
        None
    );
    let split =
        MinuteRollupRange::split(at(15)?, at(0)? + Duration::hours(1), false).ok_or("no split")?;
    assert_eq!(split.edges().len(), 1);
    let plan = route(
        json!({"projectId": "p1", "name": "cpu", "time": short}),
        &[],
        None,
        &plain,
    )?;
    assert_eq!(plan.target, raw);
    let plan = route(
        json!({"projectId": "p1", "name": "cpu", "primaryEntityType": "Host", "time": two_hours}),
        &[],
        None,
        &plain,
    )?;
    assert_eq!(plan.target, raw);
    // A group the entity views have not, but the global view has.
    let plan = route(
        json!({"projectId": "p1", "name": "cpu", "time": two_hours}),
        &["primaryEntityId"],
        None,
        &plain,
    )?;
    assert_eq!(
        plan.target,
        MetricRouteTarget::GlobalMv { split_union: false }
    );
    // No project: no view, as neither knows whose rows to read.
    let plan = route(json!({"name": "cpu", "time": two_hours}), &[], None, &plain)?;
    assert_eq!(plan.target, raw);
    // A host with no metric name, and every metric of a project, in one
    // bucket: the views read with no name filter, and keep the groups that
    // have rows.
    let plan = route(
        json!({"projectId": "p1", "attributes": {"resource.host.name": "web-01"}, "time": two_hours}),
        &[],
        None,
        &plain,
    )?;
    assert!(matches!(plan.target, MetricRouteTarget::EntityMv { .. }));
    let plan = route(
        json!({"projectId": "p1", "time": two_hours}),
        &[],
        Some(Total),
        &plain,
    )?;
    assert_eq!(
        plan.target,
        MetricRouteTarget::GlobalMv { split_union: false }
    );
    assert!(plan.compiled.statement.sql.contains("HAVING count() > 0"));
    // A group neither view has.
    let plan = route(
        json!({"projectId": "p1", "name": "cpu", "time": two_hours}),
        &["name", "primaryEntityType"],
        None,
        &plain,
    )?;
    assert_eq!(plan.target, raw);
    // A host the caller already keyed is not keyed again.
    let (pruned, was_pruned) = MetricRollupRouter::with_raw_entity_key_prune(&as_map(json!({
        "projectId": "p1",
        "hostEntityKey": "k",
        "attributes": {"resource.host.name": "web-01"},
    }))?);
    assert!(!was_pruned);
    assert_eq!(pruned["hostEntityKey"], "k");

    // A percentile of another column is the generator's quantile.
    let req = aggregate(
        json!({"projectId": "p1", "name": "cpu"}),
        AggregationType::P50,
        "sum",
        None,
        &[],
    )?;
    let plan = metrics.route_aggregate(&req, &plain)?;
    assert_eq!(plan.target, raw);
    assert!(plan.compiled.statement.sql.contains("quantile(0.5)(sum)"));

    // A metric that changes in place, by bucket and name, and in one bucket.
    let mutable = MetricRoutingHints {
        is_mutable_metric: true,
        ..MetricRoutingHints::default()
    };
    let plan = route(json!({"projectId": "p1"}), &["name"], Some(Hour), &mutable)?;
    assert!(plan.compiled.statement.sql.contains(" GROUP BY time, "));
    let plan = route(json!({"projectId": "p1"}), &[], Some(Total), &mutable)?;
    assert!(plan.compiled.statement.sql.contains("HAVING count() > 0"));

    // Distributions, by bucket and name and in one bucket, and their
    // percentiles, grouped by their own time too.
    let histogram = MetricRoutingHints {
        point_type: Some("Histogram".to_string()),
        ..MetricRoutingHints::default()
    };
    for (aggregation_type, interval, group_by) in [
        (AggregationType::Avg, Some(Hour), &["name"][..]),
        (AggregationType::Avg, Some(Total), &[][..]),
        (AggregationType::P99, Some(Hour), &["name"][..]),
        (AggregationType::P99, Some(Total), &[][..]),
        (AggregationType::P99, None, &["time"][..]),
    ] {
        let req = aggregate(
            json!({"projectId": "p1", "name": "latency"}),
            aggregation_type,
            "value",
            interval,
            group_by,
        )?;
        let plan = metrics.route_aggregate(&req, &histogram)?;
        let sql = &plan.compiled.statement.sql;
        assert_eq!(
            sql.contains("HAVING count() > 0"),
            group_by.is_empty(),
            "{sql}"
        );
    }

    // Spans: a count filtered on a column no projection holds, and duration
    // aggregates the projections cannot answer.
    let spans = SpanProjectionRouter::new("db");
    let plan = spans.route_count(&CountRequest {
        query: as_map(json!({"projectId": "p1", "name": "GET /"}))?,
        group_by: vec![],
        exact: false,
    })?;
    assert_eq!(plan.target, SpanProjectionTarget::Raw);
    let window = json!({"projectId": "p1", "startTime": two_hours});
    let req = aggregate(
        window,
        AggregationType::Avg,
        "durationUnixNano",
        Some(Hour),
        &[],
    )?;
    assert_eq!(
        spans.route_aggregate(&req)?.target,
        SpanProjectionTarget::Raw
    );
    let req = aggregate(
        json!({"projectId": "p1", "statusCode": 2, "startTime": two_hours}),
        AggregationType::Avg,
        "durationUnixNano",
        None,
        &[],
    )?;
    assert_eq!(
        spans.route_aggregate(&req)?.target,
        SpanProjectionTarget::Raw
    );

    // Logs: a count filtered on a column the projection has not, one with no
    // window, and severities counted in one bucket.
    let logs = LogProjectionRouter::new("db");
    for query in [
        json!({"projectId": "p1", "body": "x"}),
        json!({"projectId": "p1"}),
    ] {
        let plan = logs.route_count(&CountRequest {
            query: as_map(query)?,
            group_by: vec![],
            exact: false,
        })?;
        assert_eq!(plan.target, LogProjectionTarget::Raw);
    }
    let req = aggregate(
        json!({"projectId": "p1", "time": two_hours}),
        AggregationType::Count,
        "severityText",
        Some(Total),
        &["severityText"],
    )?;
    let plan = logs.route_aggregate(&req)?;
    assert!(matches!(
        plan.target,
        LogProjectionTarget::ProjSeverityHistogramV2 { .. }
    ));
    assert!(!plan.compiled.statement.sql.contains("HAVING"));
    Ok(())
}

#[test]
fn a_metric_read_with_no_range_on_its_time_reads_the_raw_rows(
) -> Result<(), Box<dyn std::error::Error>> {
    let request = aggregate(
        json!({"projectId": "p1", "name": "cpu"}),
        AggregationType::Avg,
        "value",
        None,
        &[],
    )?;
    let plan =
        MetricRollupRouter::new("db").route_aggregate(&request, &MetricRoutingHints::default())?;
    assert_eq!(
        plan.target,
        MetricRouteTarget::Raw {
            entity_key_pruned: false,
            weighted_quantile: false,
        }
    );
    Ok(())
}

struct CapturedHttpInsert {
    request_line: String,
    body_text: String,
}

async fn read_http_request(
    sock: &mut tokio::net::TcpStream,
) -> Result<Option<CapturedHttpInsert>, std::io::Error> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let mut content_len = 0usize;
    let mut is_gzip = false;
    loop {
        let n = sock.read(&mut buf).await?;
        if n == 0 {
            return Ok(None);
        }
        raw.extend_from_slice(&buf[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            let header_str = String::from_utf8_lossy(&raw[..pos]);
            let mut lines = header_str.lines();
            let request_line = lines.next().unwrap_or_default().to_string();
            for line in lines {
                if let Some((k, v)) = line.split_once(':') {
                    if k.eq_ignore_ascii_case("content-length") {
                        content_len = v.trim().parse().unwrap_or(0);
                    } else if k.eq_ignore_ascii_case("content-encoding")
                        && v.trim().eq_ignore_ascii_case("gzip")
                    {
                        is_gzip = true;
                    }
                }
            }
            let body_start = pos + 4;
            while raw.len() < body_start + content_len {
                let m = sock.read(&mut buf).await?;
                if m == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..m]);
            }
            let end = (body_start + content_len).min(raw.len());
            let body_slice = &raw[body_start..end];
            let decoded = if is_gzip && !body_slice.is_empty() {
                gzip_decompress_bounded(body_slice, 4 * 1024 * 1024).unwrap_or_default()
            } else {
                body_slice.to_vec()
            };
            let body_text = String::from_utf8_lossy(&decoded).into_owned();
            return Ok(Some(CapturedHttpInsert {
                request_line,
                body_text,
            }));
        }
    }
}

#[tokio::test]
async fn flush_wal_preserves_records_appended_concurrently_during_network_io(
) -> Result<(), Box<dyn std::error::Error>> {
    // Regression test for #14434 Finding 1: records appended to the WAL while
    // `flush_wal` is blocked on ClickHouse network I/O must NEVER be deleted by
    // compaction and MUST be delivered on the subsequent flush.
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;

    let first_in_flight = Arc::new(Notify::new());
    let release_first = Arc::new(Notify::new());
    let delivered = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));

    let server_in_flight = Arc::clone(&first_in_flight);
    let server_release = Arc::clone(&release_first);
    let server_delivered = Arc::clone(&delivered);
    let req_num = Arc::new(AtomicUsize::new(0));
    let server_req_num = Arc::clone(&req_num);

    let server = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let Ok(Some(req)) = read_http_request(&mut sock).await else {
                continue;
            };
            let idx = server_req_num.fetch_add(1, Ordering::SeqCst);
            if idx == 0 {
                // Signal test that flush_wal is mid-flight, then pause until concurrent
                // appends have been written to the WAL.
                server_in_flight.notify_one();
                server_release.notified().await;
            }
            server_delivered.lock().push(req.body_text);
            let resp = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let dir = tempdir()?;
    let wal = Arc::new(LocalDiskWal::open(WalConfig::new(dir.path().join("wal")))?);
    let client = ClickHouseClient::new(ClickHouseConfig::new(format!("http://{addr}")))?;

    wal.append(&WalRecord {
        table: "LogItemV3".into(),
        payload: b"{\"seq\":1}\n".to_vec(),
    })
    .await?;

    let flush_client = client.clone();
    let flush_wal = Arc::clone(&wal);
    let flush_task = tokio::spawn(async move { flush_client.flush_wal(&flush_wal).await });

    // Wait deterministically until the first ClickHouse INSERT is in flight.
    first_in_flight.notified().await;

    // Concurrently append two more records while flush_wal is awaiting network I/O!
    wal.append(&WalRecord {
        table: "LogItemV3".into(),
        payload: b"{\"seq\":2}\n".to_vec(),
    })
    .await?;
    wal.append(&WalRecord {
        table: "SpanItemV3".into(),
        payload: b"{\"seq\":3}\n".to_vec(),
    })
    .await?;

    // Release the first ClickHouse INSERT so flush_wal finishes and compacts.
    release_first.notify_one();
    let first_flushed = flush_task.await??;
    assert_eq!(first_flushed, 1);

    // Concurrent records MUST still be on disk untouched!
    assert!(wal.total_bytes() > 0);
    let still_pending = wal.read_pending().await?;
    assert_eq!(still_pending.len(), 2);
    assert_eq!(still_pending[0].payload, b"{\"seq\":2}\n");
    assert_eq!(still_pending[1].payload, b"{\"seq\":3}\n");

    // Next flush delivers both concurrent records and empties the WAL cleanly.
    let second_flushed = client.flush_wal(&wal).await?;
    assert_eq!(second_flushed, 2);
    assert_eq!(wal.total_bytes(), 0);
    assert!(wal.read_pending().await?.is_empty());

    let seen = delivered.lock().clone();
    assert_eq!(
        seen,
        vec![
            "{\"seq\":1}\n".to_string(),
            "{\"seq\":2}\n".to_string(),
            "{\"seq\":3}\n".to_string(),
        ]
    );

    server.abort();
    Ok(())
}

/// ClickHouse is one of OneUptime's own services: the outbound proxy never sees its queries, its
/// rows or its password (#17203). The test runs itself again as a child process behind a proxy.
#[tokio::test]
async fn clickhouse_is_read_and_written_past_the_outbound_proxy() -> Result<(), TestError> {
    if is_behind_a_proxy() {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let asked = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
        let heard = Arc::clone(&asked);
        let server = tokio::spawn(async move {
            while let Ok((mut connection, _)) = listener.accept().await {
                let Ok(Some(request)) = read_http_request(&mut connection).await else {
                    continue;
                };
                heard.lock().push(request.body_text);
                let answer = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = connection.write_all(answer.as_bytes()).await;
            }
        });
        let client = ClickHouseClient::new(ClickHouseConfig::new(url))?;
        client.execute("SELECT 1").await?;
        client
            .insert_json_each_row_bytes("LogItemV3", b"{\"seq\":1}\n")
            .await?;
        server.abort();
        assert_eq!(*asked.lock(), ["SELECT 1", "{\"seq\":1}\n"]);
        return Ok(());
    }
    let test = "rollup_and_client::clickhouse_is_read_and_written_past_the_outbound_proxy";
    assert_eq!(run_behind_a_proxy(test, "").await?, Vec::<String>::new());
    Ok(())
}

/// An insert names a table, with its database or without: text that says more is refused before a
/// request is sent.
#[tokio::test]
async fn an_insert_names_one_table() -> Result<(), Box<dyn std::error::Error>> {
    // Nothing listens there: a request sent is a connection refused.
    let client = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    for table in [
        "",
        "LogItemV3 (body) VALUES",
        "LogItemV3 SELECT * FROM LogItemV3 --",
        "LogItemV3;DROP",
        "db.LogItemV3.more",
        "db.",
        "`LogItemV3`",
    ] {
        let refused = client.insert_json_each_row_bytes(table, b"{}\n").await;
        assert!(
            matches!(refused, Err(ClickHouseError::BadQuery(_))),
            "{table}: {refused:?}"
        );
    }
    for table in ["LogItemV3", "oneuptime.LogItemV3"] {
        let sent = client.insert_json_each_row_bytes(table, b"{}\n").await;
        assert!(
            matches!(sent, Err(ref err) if !matches!(err, ClickHouseError::BadQuery(_))),
            "{table}: {sent:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn flush_wal_dead_letters_4xx_poison_batches_compacts_per_segment_and_sends_insert_settings(
) -> Result<(), Box<dyn std::error::Error>> {
    // Regression test for #14434 Finding 3:
    // - Insert settings (`max_partitions_per_insert_block=1000`, `async_insert=1`,
    //   `wait_for_async_insert=1`) are sent on every ClickHouse insert.
    // - Permanent 4xx batch is dead-lettered (and multi-line batches are bisected so
    //   good lines still land in ClickHouse) without halting subsequent telemetry.
    // - Transient 5xx stops without advancing past the failing segment, while earlier
    //   segments are already compacted so they are never duplicated on retry.
    // - TOO_MANY_PARTITIONS under async_insert retries synchronously and succeeds.
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;

    let fail_transient = Arc::new(AtomicBool::new(true));
    let seen_requests = Arc::new(parking_lot::Mutex::new(Vec::<(String, String)>::new()));
    let accepted_bodies = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));

    let srv_fail = Arc::clone(&fail_transient);
    let srv_seen = Arc::clone(&seen_requests);
    let srv_accepted = Arc::clone(&accepted_bodies);

    let server = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let Ok(Some(req)) = read_http_request(&mut sock).await else {
                continue;
            };
            srv_seen
                .lock()
                .push((req.request_line.clone(), req.body_text.clone()));

            let (status, body) = if req.body_text.contains("POISON_LINE") {
                (
                    "400 Bad Request",
                    "Code: 27. DB::Exception: Cannot parse input (CANNOT_PARSE_INPUT_ASSERTION_FAILED)",
                )
            } else if req.body_text.contains("BACKFILL_PARTITIONS")
                && req.request_line.contains("async_insert=1")
            {
                (
                    "500 Internal Server Error",
                    "Code: 252. DB::Exception: Too many partitions for single insert block (more than 100) (TOO_MANY_PARTS)",
                )
            } else if req.body_text.contains("TRANSIENT_SEG2") && srv_fail.load(Ordering::SeqCst) {
                (
                    "503 Service Unavailable",
                    "ClickHouse temporarily overloaded",
                )
            } else {
                srv_accepted.lock().push(req.body_text);
                ("200 OK", "")
            };

            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let dir = tempdir()?;
    let mut wal_cfg = WalConfig::new(dir.path().join("wal"));
    wal_cfg.max_segment_bytes = 64; // force distinct segments
    let wal = LocalDiskWal::open(wal_cfg)?;
    let client = ClickHouseClient::new(ClickHouseConfig::new(format!("http://{addr}")))?;

    // 1. Poison + good lines in one record, followed by a backfill record and a good record.
    wal.append_sync(&WalRecord {
        table: "LogItemV3".into(),
        payload: b"{\"ok\":1}\n{\"bad\":\"POISON_LINE\"}\n{\"ok\":2}\n".to_vec(),
    })?;
    wal.append_sync(&WalRecord {
        table: "LogItemV3".into(),
        payload: b"{\"kind\":\"BACKFILL_PARTITIONS\"}\n".to_vec(),
    })?;
    wal.append_sync(&WalRecord {
        table: "MetricItemV3".into(),
        payload: b"{\"metric\":\"after_poison\"}\n".to_vec(),
    })?;

    let report = client.flush_wal_detailed(&wal).await?;
    assert_eq!(report.flushed_records, 3);
    assert_eq!(report.dead_lettered_records, 1);
    // The record dead-lettered was received about when its segment was begun: before now.
    let since = report
        .dead_lettered_since
        .ok_or("the dead-lettered record's segment time")?;
    assert!(since <= std::time::SystemTime::now());
    assert!(since.elapsed()? < std::time::Duration::from_secs(60));
    assert!(report.compacted_segments >= 2);
    assert_eq!(wal.total_bytes(), 0);
    assert_eq!(wal.dead_letter_count(), 1);

    let dlq = std::fs::read_to_string(wal.dead_letter_path())?;
    assert!(dlq.contains("POISON_LINE"));
    assert!(!dlq.contains("\"ok\":1"));

    {
        let accepted = accepted_bodies.lock();
        assert!(accepted.iter().any(|b| b.contains("\"ok\":1")));
        assert!(accepted.iter().any(|b| b.contains("\"ok\":2")));
        assert!(accepted.iter().any(|b| b.contains("BACKFILL_PARTITIONS")));
        assert!(accepted.iter().any(|b| b.contains("after_poison")));
    }

    // Verify insert settings were sent on ClickHouse HTTP requests.
    {
        let reqs = seen_requests.lock();
        assert!(reqs.iter().any(|(line, _)| {
            line.contains("max_partitions_per_insert_block=1000")
                && line.contains("async_insert=1")
                && line.contains("wait_for_async_insert=1")
        }));
        assert!(reqs
            .iter()
            .any(|(line, body)| body.contains("BACKFILL_PARTITIONS")
                && line.contains("async_insert=0")));
    }

    // 2. Segment-by-segment compaction on transient 503 prevents duplicating Segment 1!
    accepted_bodies.lock().clear();
    let s1 = wal.append_sync(&WalRecord {
        table: "LogItemV3".into(),
        payload: b"{\"seg\":1,\"payload\":\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"}\n".to_vec(),
    })?;
    let s2 = wal.append_sync(&WalRecord {
        table: "LogItemV3".into(),
        payload: b"{\"seg\":2,\"tag\":\"TRANSIENT_SEG2\",\"pad\":\"yyyyyyyyyyyyyyyy\"}\n".to_vec(),
    })?;
    assert!(s2 > s1);

    // First drain: Segment 1 succeeds and is immediately compacted; Segment 2 fails with 503.
    let err = client
        .flush_wal_detailed(&wal)
        .await
        .err()
        .ok_or("expected 503 error")?;
    assert!(matches!(err, ClickHouseError::Http(msg) if msg.contains("503")));
    assert_eq!(accepted_bodies.lock().len(), 1);
    assert!(accepted_bodies.lock()[0].contains("\"seg\":1"));
    // Only Segment 2 remains on disk!
    let remaining = wal.read_pending().await?;
    assert_eq!(remaining.len(), 1);
    assert!(String::from_utf8_lossy(&remaining[0].payload).contains("TRANSIENT_SEG2"));

    // ClickHouse recovers -> retry delivers ONLY Segment 2 (zero duplicate of Segment 1!).
    fail_transient.store(false, Ordering::SeqCst);
    let recovery = client.flush_wal_detailed(&wal).await?;
    assert_eq!(recovery.flushed_records, 1);
    assert_eq!(wal.total_bytes(), 0);
    assert_eq!(accepted_bodies.lock().len(), 2);
    assert!(accepted_bodies.lock()[1].contains("TRANSIENT_SEG2"));

    server.abort();
    Ok(())
}

#[tokio::test]
async fn live_mutable_metric_insert_version_dedup_tombstone_and_router_aggregate(
) -> Result<(), Box<dyn std::error::Error>> {
    assert!(is_mutable_metric_name("oneuptime.incident.time_to_resolve"));
    assert!(is_mutable_metric_name("oneuptime.alert.duration"));
    assert!(is_mutable_metric_name(
        "oneuptime.scheduled-maintenance.duration"
    ));
    assert!(!is_mutable_metric_name("oneuptime.monitor.uptime"));
    assert!(!is_mutable_metric_name("oneuptime.slo.sli"));

    let (_db, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = "11111111-1111-4000-8000-000000000099";
    let inc_1 = "22222222-1111-4000-8000-000000000001";
    let inc_2 = "22222222-1111-4000-8000-000000000002";
    let now = Utc::now();
    let start = now - Duration::minutes(30);
    let end = now + Duration::minutes(5);
    let t = now - Duration::minutes(5);

    // 1. Insert v1 for inc_1 (100.0) and inc_2 (200.0).
    let pt1 = MutableMetricPoint {
        name: "oneuptime.incident.time_to_resolve".to_string(),
        metric_point_id: "m1:inc1".to_string(),
        metric_point_type: "Gauge".to_string(),
        time: t,
        value: 100.0,
        attributes: BTreeMap::new(),
    };
    let pt2 = MutableMetricPoint {
        name: "oneuptime.incident.time_to_resolve".to_string(),
        metric_point_id: "m1:inc2".to_string(),
        metric_point_type: "Gauge".to_string(),
        time: t,
        value: 200.0,
        attributes: BTreeMap::new(),
    };
    insert_mutable_metric_points(&client, project_id, "Incident", inc_1, &[pt1], 365).await?;
    insert_mutable_metric_points(&client, project_id, "Incident", inc_2, &[pt2], 365).await?;

    // 2. Replace inc_1 with v2 (40.0) and replace inc_2 with empty points (tombstones m1:inc2!).
    let managed = vec!["oneuptime.incident.time_to_resolve".to_string()];
    let pt1_v2 = MutableMetricPoint {
        name: "oneuptime.incident.time_to_resolve".to_string(),
        metric_point_id: "m1:inc1".to_string(),
        metric_point_type: "Gauge".to_string(),
        time: t,
        value: 40.0,
        attributes: BTreeMap::new(),
    };
    replace_entity_mutable_metrics(
        &client,
        project_id,
        "Incident",
        inc_1,
        &managed,
        &[pt1_v2],
        365,
    )
    .await?;
    replace_entity_mutable_metrics(&client, project_id, "Incident", inc_2, &managed, &[], 365)
        .await?;

    // 3. Route aggregate through MetricRollupRouter (auto-detects mutable metric name!).
    let router = MetricRollupRouter::new(client.database());
    let plan = router.route_aggregate(
        &AggregateRequest {
            query: as_map(json!({
                "projectId": project_id,
                "name": "oneuptime.incident.time_to_resolve"
            }))?,
            start_timestamp: start,
            end_timestamp: end,
            aggregation_type: AggregationType::Sum,
            aggregate_column_name: "value".into(),
            aggregation_timestamp_column_name: "time".into(),
            aggregation_interval: None,
            timezone: None,
            group_by: vec![],
            group_by_attribute_keys: vec![],
            include_sample_attributes: false,
            top_k: None,
            sort: vec![],
            limit: 100,
            skip: 0,
        },
        &MetricRoutingHints::default(),
    )?;
    assert_eq!(plan.target, MetricRouteTarget::MutableMetric);

    let rows = client
        .query_statement_json_values(&plan.compiled.statement, &QuerySettings::interactive())
        .await?;
    assert_eq!(rows.len(), 1, "expected 1 bucket, got {rows:?}");
    let sum_val = rows[0]["value"]
        .as_f64()
        .or_else(|| rows[0]["value"].as_str().and_then(|s| s.parse().ok()))
        .ok_or("expected numeric sum value")?;
    assert!(
        (sum_val - 40.0).abs() < 1e-6,
        "expected argMax v2 value 40.0 with inc_2 tombstoned, got {sum_val}"
    );
    Ok(())
}

/// What the write-ahead log hands on, and what ClickHouse takes, is counted in the telemetry
/// ingestion metrics as Node's fan-in writer and `AnalyticsDatabaseService` counted it: each
/// batch's rows and bytes, its flush by outcome (one that failed for a while is retried at the
/// next flush), the rows ClickHouse refused for too many partitions and took again one by one,
/// and the rows and bytes it took, by table. The counters are this process's, and nextest runs
/// each test in a process of its own.
#[tokio::test]
async fn the_write_ahead_log_counts_its_batches_and_clickhouse_counts_the_rows_it_took(
) -> Result<(), Box<dyn std::error::Error>> {
    use ou_runtime::app_metrics::telemetry_ingest::{
        FANIN_BATCH_BYTES, FANIN_BATCH_ROWS, FANIN_FLUSH_COUNT, FANIN_RETRY_COUNT,
        FANIN_TOO_MANY_PARTITIONS_ROWS, PERSISTED_BYTES, PERSISTED_ROWS,
    };
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let away = Arc::new(AtomicBool::new(true));
    let still_away = Arc::clone(&away);
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let Ok(Some(req)) = read_http_request(&mut sock).await else {
                continue;
            };
            let (status, body) = if req.body_text.contains("BACKFILL_PARTITIONS")
                && req.request_line.contains("async_insert=1")
            {
                (
                    "500 Internal Server Error",
                    "Code: 252. DB::Exception: Too many partitions for single insert block (more than 100) (TOO_MANY_PARTS)",
                )
            } else if req.body_text.contains("AWAY") && still_away.load(Ordering::SeqCst) {
                (
                    "503 Service Unavailable",
                    "ClickHouse temporarily overloaded",
                )
            } else {
                ("200 OK", "")
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let dir = tempdir()?;
    let mut wal_cfg = WalConfig::new(dir.path().join("wal"));
    wal_cfg.max_segment_bytes = 64;
    let wal = LocalDiskWal::open(wal_cfg)?;
    let client = ClickHouseClient::new(ClickHouseConfig::new(format!("http://{addr}")))?;
    let logs = b"{\"line\":1}\n{\"line\":2}\n".to_vec();
    let backfill = b"{\"kind\":\"BACKFILL_PARTITIONS\"}\n".to_vec();
    let spans = b"{\"span\":\"AWAY\"}\n".to_vec();
    for (table, payload) in [
        ("LogItemV3", logs.clone()),
        ("MetricItemV3", backfill.clone()),
        ("SpanItemV3", spans.clone()),
    ] {
        wal.append_sync(&WalRecord {
            table: table.into(),
            payload,
        })?;
    }
    // ClickHouse is away for the spans: written again at the next flush.
    let _ = client.flush_wal_detailed(&wal).await;
    away.store(false, Ordering::SeqCst);
    client.flush_wal_detailed(&wal).await?;
    server.abort();

    let table = |name: &'static str| [("db.collection.name", name)];
    let flushed = |name: &'static str, outcome: &'static str| {
        FANIN_FLUSH_COUNT.sum_of(&[("db.collection.name", name), ("outcome", outcome)])
    };
    assert_eq!(flushed("LogItemV3", "success"), 1.0);
    assert_eq!(flushed("MetricItemV3", "success"), 1.0);
    assert_eq!(flushed("SpanItemV3", "failure"), 1.0);
    assert_eq!(flushed("SpanItemV3", "success"), 1.0);
    assert_eq!(FANIN_RETRY_COUNT.sum_of(&table("SpanItemV3")), 1.0);
    assert_eq!(FANIN_RETRY_COUNT.sum_of(&table("LogItemV3")), 0.0);
    assert_eq!(FANIN_BATCH_ROWS.sum_of(&table("LogItemV3")), 2.0);
    assert_eq!(
        FANIN_BATCH_BYTES.sum_of(&table("LogItemV3")),
        logs.len() as f64
    );
    // The spans' batch, handed on twice.
    assert_eq!(FANIN_BATCH_ROWS.count_of(&table("SpanItemV3")), 2);
    // Refused for too many partitions, and taken again one by one.
    assert_eq!(
        FANIN_TOO_MANY_PARTITIONS_ROWS.sum_of(&table("MetricItemV3")),
        1.0
    );
    // What ClickHouse took: each table once.
    assert_eq!(PERSISTED_ROWS.sum_of(&table("LogItemV3")), 2.0);
    assert_eq!(
        PERSISTED_BYTES.sum_of(&table("LogItemV3")),
        logs.len() as f64
    );
    assert_eq!(PERSISTED_ROWS.sum_of(&table("MetricItemV3")), 1.0);
    assert_eq!(PERSISTED_ROWS.sum_of(&table("SpanItemV3")), 1.0);
    Ok(())
}
