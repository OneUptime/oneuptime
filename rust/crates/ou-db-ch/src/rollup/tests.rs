use super::*;
use crate::query::{TopKConfig, TopKRankBy, MAX_GROUP_BY_ATTRIBUTE_KEYS, MAX_TOP_K_GROUPS};
use chrono::TimeZone;
use serde_json::json;

#[test]
fn a_table_missing_from_the_schema_is_named() -> Result<(), ClickHouseError> {
    assert!(matches!(
        schema_table("NoSuchTable"),
        Err(ClickHouseError::Protocol(message)) if message == "NoSuchTable missing from Schema-IR"
    ));
    assert_eq!(schema_table("LogItemV3")?.table_name, "LogItemV3");
    Ok(())
}

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

#[test]
fn equality_values_are_read_as_the_router_reads_them() {
    let read = extract_string_values_from_eq_or_includes;
    let texts = |values: &[&str]| Some(values.iter().map(ToString::to_string).collect::<Vec<_>>());
    assert_eq!(read(&json!("a")), texts(&["a"]));
    assert_eq!(read(&json!("")), None);
    assert_eq!(
        read(&json!({"_type": "EqualTo", "value": "a"})),
        texts(&["a"])
    );
    assert_eq!(read(&json!({"_type": "EqualTo", "value": ""})), None);
    assert_eq!(
        read(&json!({"_type": "Includes", "value": ["a", "a", "b"]})),
        texts(&["a", "b"])
    );
    assert_eq!(
        read(&json!({"_type": "Includes", "value": ["a", ""]})),
        None
    );
    assert_eq!(read(&json!({"_type": "Includes", "value": []})), None);
    assert_eq!(read(&json!({"_type": "NotEqual", "value": "a"})), None);
    // Two spellings of one host are one entity key.
    assert_eq!(
        extract_entity_keys_from_attr(
            "p1",
            &json!({"_type": "Includes", "value": ["Host-A", "host-a"]}),
            key_for_host
        ),
        Some(vec![key_for_host("p1", "host-a")])
    );
    // A range is a window, which takes in its end unless told not to.
    let range = extract_in_between_range(
        &map(json!({"time": {
            "_type": "InBetween",
            "startValue": "2026-05-01 00:00:00",
            "endValue": "2026-05-01 01:00:00",
        }})),
        "time",
    );
    assert_eq!(
        range.map(|(start, end, includes_end)| ((end - start).num_minutes(), includes_end)),
        Some((60, true))
    );
    // Only a range is a window.
    assert_eq!(
        extract_in_between_range(
            &map(json!({"time": {"_type": "GreaterThan", "value": "2026-05-01 00:00:00"}})),
            "time"
        ),
        None
    );
}

/// Every chart of a metric reads its filters so, before anything is asked of ClickHouse.
#[test]
fn many_values_are_read_in_a_time_in_line_with_their_number() {
    let hosts: Vec<String> = (0..400_000).map(|n| format!("host-{n}")).collect();
    let twice: Vec<&String> = hosts.iter().chain(&hosts).collect();
    let filter = json!({"_type": "Includes", "value": twice});
    let started = std::time::Instant::now();
    assert!(extract_string_values_from_eq_or_includes(&filter) == Some(hosts.clone()));
    let keys = extract_entity_keys_from_attr("p1", &filter, key_for_host);
    assert_eq!(keys.map(|keys| keys.len()), Some(hosts.len()));
    assert!(started.elapsed() < std::time::Duration::from_secs(60));
}

#[test]
fn an_entity_view_is_chosen_only_for_one_entity() {
    let service_keys = vec!["svc-key".to_string()];
    let resolve = |query: Value| {
        resolve_entity_mv_spec(&map(query), "p1", &service_keys)
            .map(|(spec, keys)| (spec.table_name, keys))
    };
    let host = "MetricItemAggMV1mByHostV2";
    let host_a = key_for_host("p1", "a");
    let scope_a = json!({"attributeKey": "resource.host.name", "attributeValue": "a"});
    // Two attributes, or one no view is keyed by.
    assert_eq!(
        resolve(json!({"attributes": {"resource.host.name": "a", "x": "y"}})),
        None
    );
    assert_eq!(resolve(json!({"attributes": {"x": "y"}})), None);
    // Any host, alone or within a scope.
    let any = json!({"_type": "NotEqual", "value": ""});
    assert_eq!(
        resolve(json!({"attributes": {"resource.host.name": any}})),
        Some((host, None))
    );
    assert_eq!(
        resolve(json!({"attributes": {"resource.host.name": any}, "entityScope": scope_a})),
        None
    );
    // A service is keyed by the registry's keys, and never within a scope.
    assert_eq!(
        resolve(json!({"attributes": {"resource.service.name": "api"}})),
        Some(("MetricItemAggMV1mByService", Some(service_keys.clone())))
    );
    assert_eq!(
        resolve(json!({"attributes": {"resource.service.name": "api"}, "entityScope": scope_a})),
        None
    );
    // A host within a scope: only the scope's own host.
    assert_eq!(
        resolve(json!({"attributes": {"resource.host.name": "a"}, "entityScope": scope_a})),
        Some((host, Some(vec![host_a.clone()])))
    );
    assert_eq!(
        resolve(json!({
            "attributes": {"resource.host.name": {"_type": "Includes", "value": ["a", "b"]}},
            "entityScope": scope_a
        })),
        None
    );
    // A host on its own, and a host within the scope of another.
    assert_eq!(
        resolve(json!({"attributes": {"resource.host.name": "a"}})),
        Some((host, Some(vec![host_a.clone()])))
    );
    assert_eq!(
        resolve(json!({
            "attributes": {"resource.host.name": "a"},
            "entityScope": {"attributeKey": "resource.host.name", "attributeValue": "b"}
        })),
        None
    );
    // A service the registry has no keys for reads no view.
    assert!(resolve_entity_mv_spec(
        &map(json!({"attributes": {"resource.service.name": "api"}})),
        "p1",
        &[]
    )
    .is_none());
    // A scope with no attributes at all.
    assert_eq!(
        resolve(json!({"entityScope": {
            "attributeKey": "resource.host.name",
            "attributeValue": "a",
            "entityKeys": [host_a]
        }})),
        Some((host, Some(vec![host_a.clone()])))
    );
    // The scope alone, with no attributes to read.
    let scoped = |scope: Value| resolve(json!({"attributes": {}, "entityScope": scope}));
    assert_eq!(
        scoped(
            json!({"attributeKey": "resource.host.name", "attributeValue": "a", "entityKeys": [host_a]})
        ),
        Some((host, Some(vec![host_a.clone()])))
    );
    assert_eq!(
        scoped(
            json!({"attributeKey": "resource.host.name", "attributeValue": "", "entityKeys": [host_a]})
        ),
        None
    );
    assert_eq!(
        scoped(json!({"attributeKey": "x", "attributeValue": "a", "entityKeys": [host_a]})),
        None
    );
    assert_eq!(
        scoped(
            json!({"attributeKey": "resource.host.name", "attributeValue": "a", "entityKeys": ["other"]})
        ),
        None
    );
}

/// What `plan` reads, with the values in place.
fn with_its_values(plan: &MetricAggregatePlan) -> String {
    let statement = &plan.compiled.statement;
    statement
        .params
        .iter()
        .fold(statement.sql.clone(), |sql, (name, value)| {
            ["Identifier", "String", "Array(String)"]
                .iter()
                .fold(sql, |sql, kind| {
                    sql.replace(&format!("{{{name}:{kind}}}"), value)
                })
        })
}

/// What `plan` asks beside the project and the time, with the values in place.
fn asked_of_the_rollup(plan: &MetricAggregatePlan) -> Option<String> {
    let sql = with_its_values(plan);
    let next = match plan.target {
        MetricRouteTarget::EntityMv { key_column, .. } => key_column,
        _ => "bucketTime",
    };
    let (_, conditions) = sql.split_once(" WHERE TRUE AND projectId = p1")?;
    let (asked, _) = conditions.split_once(&format!(" AND {next} "))?;
    Some(asked.to_string())
}

/// A rollup is asked by name and by service with every operator that the points are asked with:
/// a chart leaves out the services that its reader is kept from.
#[test]
fn a_rollup_takes_the_filters_that_the_points_take() -> Result<(), Box<dyn std::error::Error>> {
    let (from, to) = ("2026-05-01T10:00:00Z", "2026-05-01T11:00:00Z");
    let start_timestamp: DateTime<Utc> = from.parse()?;
    let end_timestamp: DateTime<Utc> = to.parse()?;
    let router = MetricRollupRouter::new("oneuptime");
    let route = |filters: Value| {
        let mut query = map(json!({
            "projectId": "p1",
            "time": { "_type": "InBetween", "startValue": from, "endValue": to },
        }));
        query.extend(map(filters));
        let request = AggregateRequest {
            query,
            start_timestamp,
            end_timestamp,
            aggregation_type: AggregationType::Avg,
            aggregate_column_name: "value".to_string(),
            aggregation_timestamp_column_name: "time".to_string(),
            aggregation_interval: None,
            timezone: None,
            group_by: Vec::new(),
            group_by_attribute_keys: Vec::new(),
            include_sample_attributes: false,
            top_k: None,
            sort: Vec::new(),
            limit: 100,
            skip: 0,
        };
        router.route_aggregate(&request, &MetricRoutingHints::default())
    };

    for (asked, condition) in [
        (json!({}), ""),
        (json!({"name": "cpu"}), " AND name = cpu"),
        (
            json!({"name": {"_type": "EqualTo", "value": "cpu"}}),
            " AND name = cpu",
        ),
        (
            json!({"name": {"_type": "NotEqual", "value": "cpu"}}),
            " AND name != cpu",
        ),
        (
            json!({"name": {"_type": "Includes", "value": []}}),
            " AND 0",
        ),
        (
            json!({"name": {"_type": "Includes", "value": ["cpu", "mem"]}}),
            " AND name IN ['cpu','mem']",
        ),
        (
            json!({"name": {"_type": "StartsWith", "value": "cpu"}}),
            " AND bitOr(name ILIKE cpu%, ignore(projectId))",
        ),
    ] {
        let plan = route(asked.clone())?;
        assert_eq!(
            plan.target,
            MetricRouteTarget::GlobalMv { split_union: false },
            "{asked}"
        );
        assert_eq!(
            asked_of_the_rollup(&plan).as_deref(),
            Some(condition),
            "{asked}"
        );
        // One host's rollup has the metrics by name as well.
        let mut of_a_host = asked;
        of_a_host["attributes"] = json!({"resource.host.name": "web-01"});
        let plan = route(of_a_host.clone())?;
        assert!(
            matches!(plan.target, MetricRouteTarget::EntityMv { .. }),
            "{of_a_host}"
        );
        assert_eq!(
            asked_of_the_rollup(&plan).as_deref(),
            Some(condition),
            "{of_a_host}"
        );
    }

    for (asked, condition) in [
        (json!("svc"), " AND primaryEntityId = svc"),
        (
            json!({"_type": "ObjectID", "value": "svc"}),
            " AND primaryEntityId = svc",
        ),
        (
            json!({"_type": "NotEqual", "value": "svc"}),
            " AND primaryEntityId != svc",
        ),
        (json!({"_type": "Includes", "value": []}), " AND 0"),
        (
            json!({"_type": "Includes", "value": ["svc", "api"]}),
            " AND primaryEntityId IN ['svc','api']",
        ),
        (
            json!({"_type": "IncludesNone", "value": ["svc"]}),
            " AND primaryEntityId NOT IN ['svc']",
        ),
        // What a person asks for, and what is left out for them.
        (
            json!([
                {"_type": "NotEqual", "value": "api"},
                {"_type": "IncludesNone", "value": ["svc"]},
            ]),
            " AND primaryEntityId != api AND primaryEntityId NOT IN ['svc']",
        ),
    ] {
        let plan = route(json!({"name": "cpu", "primaryEntityId": asked}))?;
        assert_eq!(
            plan.target,
            MetricRouteTarget::GlobalMv { split_union: false },
            "{asked}"
        );
        assert_eq!(
            asked_of_the_rollup(&plan),
            Some(format!("{condition} AND name = cpu")),
            "{asked}"
        );
    }
    Ok(())
}

#[test]
fn percentile_fanout_uses_metric_item_v3_histogram_columns() {
    let fanout = percentile_sample_fanout_expression(0.95);
    assert!(fanout.contains("explicitBounds"));
    assert!(fanout.contains("positiveBucketCounts"));
    assert!(fanout.contains("coalesce(scale, 0)"));
    assert!(fanout.contains("coalesce(positiveOffset, 0)"));
    assert!(!fanout.contains("bucketBounds"));
    assert!(!fanout.contains("expHistScale"));
    assert!(!fanout.contains("expHistPositiveOffset"));
    assert!(!fanout.contains("expHistPositiveBucketCounts"));
}

/// When a point was measured and what kind it is of takes next to nothing to read. Its attributes
/// take the longest, so only those of the points that are left are read.
#[test]
fn the_attributes_of_a_point_are_read_last() -> Result<(), Box<dyn std::error::Error>> {
    let router = MetricRollupRouter::new("oneuptime");
    let (from, to) = ("2026-05-01T10:00:00Z", "2026-05-01T11:00:00Z");
    let request = AggregateRequest {
        query: map(json!({
            "attributes": { "http.route": "/pay" },
            "name": "http.server.duration",
            "projectId": "p1",
            "time": { "_type": "InBetween", "startValue": from, "endValue": to },
        })),
        start_timestamp: from.parse()?,
        end_timestamp: to.parse()?,
        aggregation_type: AggregationType::Avg,
        aggregate_column_name: "value".to_string(),
        aggregation_timestamp_column_name: "time".to_string(),
        aggregation_interval: Some(AggregationInterval::FiveMinutes),
        timezone: None,
        group_by: Vec::new(),
        group_by_attribute_keys: Vec::new(),
        include_sample_attributes: false,
        top_k: None,
        sort: Vec::new(),
        limit: 1000,
        skip: 0,
    };
    let hints = MetricRoutingHints {
        holds_distributions: true,
        ..MetricRoutingHints::default()
    };
    let read = with_its_values(&router.route_aggregate(&request, &hints)?);
    let of_points: Vec<&str> = read.split(" WHERE TRUE").skip(1).collect();
    // The points as they are, and those of running totals.
    assert_eq!(of_points.len(), 2, "{read}");
    for conditions in of_points {
        let places = [
            " AND projectId = p1",
            " AND time >= ",
            "aggregationTemporality",
            "attributes",
        ]
        .map(|asked| conditions.find(asked));
        assert!(
            places.iter().all(Option::is_some) && places.is_sorted(),
            "{places:?}: {conditions}"
        );
    }
    Ok(())
}

#[test]
fn distribution_and_percentile_queries_propagate_group_by_attribute_keys(
) -> Result<(), Box<dyn std::error::Error>> {
    let router = MetricRollupRouter::new("oneuptime");
    let start = Utc
        .with_ymd_and_hms(2026, 4, 1, 10, 0, 0)
        .single()
        .ok_or("start")?;
    let end = Utc
        .with_ymd_and_hms(2026, 4, 1, 11, 0, 0)
        .single()
        .ok_or("end")?;

    // 1. Distribution scalar query with group_by_attribute_keys.
    let mut q = Map::new();
    q.insert(
        "projectId".to_string(),
        json!("11111111-1111-1111-1111-111111111111"),
    );
    q.insert("name".to_string(), json!("http.server.duration"));
    let req = AggregateRequest {
        query: q.clone(),
        start_timestamp: start,
        end_timestamp: end,
        aggregation_type: AggregationType::Avg,
        aggregate_column_name: "value".to_string(),
        aggregation_timestamp_column_name: "time".to_string(),
        aggregation_interval: Some(AggregationInterval::FiveMinutes),
        timezone: None,
        group_by: Vec::new(),
        group_by_attribute_keys: vec!["http.method".to_string(), "http.route".to_string()],
        include_sample_attributes: false,
        top_k: None,
        sort: Vec::new(),
        limit: 1000,
        skip: 0,
    };

    let dist_plan = router.route_aggregate(
        &req,
        &MetricRoutingHints {
            holds_distributions: true,
            ..MetricRoutingHints::default()
        },
    )?;
    assert!(matches!(
        dist_plan.target,
        MetricRouteTarget::Raw {
            weighted_quantile: false,
            ..
        }
    ));
    let dist_sql = &dist_plan.compiled.statement.sql;
    assert!(
        dist_sql.contains(") AS attributes"),
        "expected attribute map select in distribution SQL: {dist_sql}"
    );
    assert!(
        dist_sql.contains("GROUP BY time, __attr_grp_0, __attr_grp_1 "),
        "expected the keys' values grouped by in distribution SQL: {dist_sql}"
    );
    assert!(dist_plan.compiled.columns.iter().any(|c| c == "attributes"));

    // 2. OTel Histogram weighted quantile query with group_by_attribute_keys.
    let mut pcl_req = req.clone();
    pcl_req.aggregation_type = AggregationType::P95;
    let pcl_plan = router.route_aggregate(&pcl_req, &MetricRoutingHints::default())?;
    assert!(matches!(
        pcl_plan.target,
        MetricRouteTarget::Raw {
            weighted_quantile: true,
            ..
        }
    ));
    let pcl_sql = &pcl_plan.compiled.statement.sql;
    assert!(pcl_sql.contains("explicitBounds"));
    assert!(pcl_sql.contains("positiveBucketCounts"));
    assert!(
        pcl_sql.contains("]) AS __attr_grp_1, __sample FROM "),
        "expected inner subquery to extract the keys' values: {pcl_sql}"
    );
    assert!(
        pcl_sql.contains(") AS attributes"),
        "expected outer attribute map select in percentile SQL: {pcl_sql}"
    );
    assert!(
        pcl_sql.contains("GROUP BY time, __attr_grp_0, __attr_grp_1 "),
        "expected the keys' values grouped by in percentile SQL: {pcl_sql}"
    );
    assert!(pcl_plan.compiled.columns.iter().any(|c| c == "attributes"));

    // 3. Classic Prometheus `_bucket` histogram with group_by_attribute_keys.
    let mut classic_req = pcl_req.clone();
    classic_req.query.insert(
        "name".to_string(),
        json!("http_request_duration_seconds_bucket"),
    );
    classic_req.include_sample_attributes = true;
    let classic_plan = router.route_aggregate(&classic_req, &MetricRoutingHints::default())?;
    let classic_sql = &classic_plan.compiled.statement.sql;
    assert!(
        classic_sql.contains("__series AS __sample_attrs, time AS __sample_time"),
        "expected the series' own attributes sampled: {classic_sql}"
    );
    assert!(
        classic_sql.contains("mapUpdate(argMax(__sample_attrs, __sample_time), map("),
        "expected sample attributes select: {classic_sql}"
    );
    assert!(
        classic_sql.contains("GROUP BY time, __attr_grp_0, __attr_grp_1 "),
        "expected the keys' values grouped by: {classic_sql}"
    );

    // 4. Reject more than MAX_GROUP_BY_ATTRIBUTE_KEYS keys.
    let mut too_many = pcl_req;
    too_many.group_by_attribute_keys = (0..=MAX_GROUP_BY_ATTRIBUTE_KEYS)
        .map(|i| format!("k{i}"))
        .collect();
    assert!(router
        .route_aggregate(&too_many, &MetricRoutingHints::default())
        .is_err());
    Ok(())
}

/// Every row of the answer repeats the names it is grouped by.
#[test]
fn an_attribute_to_group_by_has_a_name_of_at_most_256_characters(
) -> Result<(), Box<dyn std::error::Error>> {
    let gen = StatementGenerator::new(schema_table("LogItemV3")?, "db");
    let grouped_by = |keys: Vec<String>| {
        let start = DateTime::UNIX_EPOCH;
        gen.to_aggregate_statement(&AggregateRequest {
            query: map(json!({"projectId": "p1"})),
            start_timestamp: start,
            end_timestamp: start + TimeDelta::hours(1),
            aggregation_type: AggregationType::Count,
            aggregate_column_name: "severityNumber".to_string(),
            aggregation_timestamp_column_name: "time".to_string(),
            aggregation_interval: None,
            timezone: None,
            group_by: vec![],
            group_by_attribute_keys: keys,
            include_sample_attributes: false,
            top_k: None,
            sort: vec![],
            limit: 10,
            skip: 0,
        })
    };
    // As Node counted them: an umlaut is one.
    assert!(grouped_by(vec!["a".to_string(), "\u{fc}".repeat(256)]).is_ok());
    let refused = grouped_by(vec!["a".to_string(), "b".repeat(257)]);
    let message = refused.err().map(|error| error.to_string());
    assert!(
        message
            .as_deref()
            .is_some_and(|said| said.contains("256 characters")),
        "{message:?}"
    );
    Ok(())
}

#[test]
fn aggregate_and_rollup_entry_points_reject_sqli_and_unbounded_top_k() -> Result<(), ClickHouseError>
{
    let start = DateTime::parse_from_rfc3339("2026-04-01T00:00:00Z")
        .map_err(|e| ClickHouseError::BadQuery(e.to_string()))?
        .with_timezone(&Utc);
    let end = DateTime::parse_from_rfc3339("2026-04-01T06:00:00Z")
        .map_err(|e| ClickHouseError::BadQuery(e.to_string()))?
        .with_timezone(&Utc);
    let sqli = "name, (SELECT count() FROM system.tables)--";

    let base_metric_req = || AggregateRequest {
        query: map(json!({
            "projectId": "p1",
            "name": "http.server.duration",
            "time": {
                "_type": "InBetween",
                "startValue": { "_type": "DateTime", "value": "2026-04-01T00:00:00Z" },
                "endValue": { "_type": "DateTime", "value": "2026-04-01T06:00:00Z" }
            }
        })),
        start_timestamp: start,
        end_timestamp: end,
        aggregation_type: AggregationType::Avg,
        aggregate_column_name: "value".to_string(),
        aggregation_timestamp_column_name: "time".to_string(),
        aggregation_interval: Some(AggregationInterval::Hour),
        timezone: None,
        group_by: vec!["name".to_string()],
        group_by_attribute_keys: Vec::new(),
        include_sample_attributes: false,
        top_k: None,
        sort: Vec::new(),
        limit: 100,
        skip: 0,
    };

    let metric_table = schema_table("MetricItemV3")?;
    let metric_gen = StatementGenerator::new(metric_table, "oneuptime");
    let metric_router = MetricRollupRouter::new("oneuptime");

    // 1. Malicious group_by rejected across every MetricItemV3 path (validate, to_aggregate,
    //    to_grouped, MV Avg, weighted quantile OTel + classic _bucket, distribution Histogram,
    //    mutable metric, and topK).
    let mut bad_group = base_metric_req();
    bad_group.group_by = vec![sqli.to_string()];
    assert!(matches!(
        metric_gen.validate_aggregate_request(&bad_group),
        Err(ClickHouseError::BadQuery(_))
    ));
    assert!(matches!(
        metric_gen.to_aggregate_statement(&bad_group),
        Err(ClickHouseError::BadQuery(_))
    ));
    assert!(matches!(
        metric_gen.to_grouped_statement(AggregateShape {
            req: &bad_group,
            interval: AggregationInterval::Hour,
            value: "avg(value)",
            source: &Statement::from_sql(" FROM oneuptime.MetricItemV3"),
            ranks_by_column: true,
        }),
        Err(ClickHouseError::BadQuery(_))
    ));
    assert!(matches!(
        metric_router.route_aggregate(&bad_group, &MetricRoutingHints::default()),
        Err(ClickHouseError::BadQuery(_))
    ));

    let mut bad_p95 = bad_group.clone();
    bad_p95.aggregation_type = AggregationType::P95;
    assert!(matches!(
        metric_router.route_aggregate(&bad_p95, &MetricRoutingHints::default()),
        Err(ClickHouseError::BadQuery(_))
    ));

    let mut bad_classic = bad_p95.clone();
    bad_classic
        .query
        .insert("name".to_string(), json!("req_duration_bucket"));
    assert!(matches!(
        metric_router.route_aggregate(&bad_classic, &MetricRoutingHints::default()),
        Err(ClickHouseError::BadQuery(_))
    ));

    let mut bad_dist = bad_group.clone();
    assert!(matches!(
        metric_router.route_aggregate(
            &bad_dist,
            &MetricRoutingHints {
                holds_distributions: true,
                ..MetricRoutingHints::default()
            },
        ),
        Err(ClickHouseError::BadQuery(_))
    ));
    bad_dist.top_k = Some(TopKConfig {
        count: 5,
        rank_by: TopKRankBy::Max,
    });
    assert!(matches!(
        metric_router.route_aggregate(&bad_dist, &MetricRoutingHints::default()),
        Err(ClickHouseError::BadQuery(_))
    ));

    let mut bad_mutable = bad_group.clone();
    bad_mutable
        .query
        .insert("name".to_string(), json!("oneuptime.monitor.status"));
    assert!(matches!(
        metric_router.route_aggregate(&bad_mutable, &MetricRoutingHints::default()),
        Err(ClickHouseError::BadQuery(_))
    ));

    // 2. Malicious aggregate_column_name, timestamp column, and sort column rejected.
    let mut bad_agg_col = base_metric_req();
    bad_agg_col.aggregate_column_name = "value) FROM MetricItemV3--".to_string();
    assert!(matches!(
        metric_router.route_aggregate(&bad_agg_col, &MetricRoutingHints::default()),
        Err(ClickHouseError::BadQuery(_))
    ));

    let mut bad_ts_col = base_metric_req();
    bad_ts_col.aggregation_timestamp_column_name = "time; DROP TABLE x".to_string();
    assert!(matches!(
        metric_router.route_aggregate(&bad_ts_col, &MetricRoutingHints::default()),
        Err(ClickHouseError::BadQuery(_))
    ));

    let mut bad_sort = base_metric_req();
    bad_sort
        .sort
        .push((sqli.to_string(), crate::SortOrder::Desc));
    assert!(matches!(
        metric_router.route_aggregate(&bad_sort, &MetricRoutingHints::default()),
        Err(ClickHouseError::BadQuery(_))
    ));

    // 3. Unknown schema column (even if syntactically a bare identifier) rejected.
    let mut unknown_group = base_metric_req();
    unknown_group.group_by = vec!["notAColumn".to_string()];
    assert!(matches!(
        metric_router.route_aggregate(&unknown_group, &MetricRoutingHints::default()),
        Err(ClickHouseError::BadQuery(_))
    ));

    // 4. Out-of-bounds top_k.count (0 and > MAX_TOP_K_GROUPS) rejected.
    for bad_count in [0, MAX_TOP_K_GROUPS + 1] {
        let mut bad_top_k = base_metric_req();
        bad_top_k.top_k = Some(TopKConfig {
            count: bad_count,
            rank_by: TopKRankBy::Max,
        });
        assert!(
            matches!(
                metric_router.route_aggregate(&bad_top_k, &MetricRoutingHints::default()),
                Err(ClickHouseError::BadQuery(_))
            ),
            "expected BadQuery for top_k.count = {bad_count}"
        );
    }

    // 5. SpanProjectionRouter and LogProjectionRouter reject malicious group_by & agg column.
    let span_router = SpanProjectionRouter::new("oneuptime");
    let mut bad_span = base_metric_req();
    bad_span.aggregate_column_name = "durationUnixNano".to_string();
    bad_span.aggregation_timestamp_column_name = "startTime".to_string();
    bad_span.group_by = vec![sqli.to_string()];
    assert!(matches!(
        span_router.route_aggregate(&bad_span),
        Err(ClickHouseError::BadQuery(_))
    ));

    let log_router = LogProjectionRouter::new("oneuptime");
    let mut bad_log = base_metric_req();
    bad_log.aggregation_type = AggregationType::Count;
    bad_log.aggregate_column_name = "severityText".to_string();
    bad_log.group_by = vec![sqli.to_string()];
    assert!(matches!(
        log_router.route_aggregate(&bad_log),
        Err(ClickHouseError::BadQuery(_))
    ));
    let mut bad_log_agg = bad_log;
    bad_log_agg.group_by = vec!["severityText".to_string()];
    bad_log_agg.aggregate_column_name = "severityText, (SELECT 1)".to_string();
    assert!(matches!(
        log_router.route_aggregate(&bad_log_agg),
        Err(ClickHouseError::BadQuery(_))
    ));

    // 6. MutableMetricItem aggregate with outer filter and multi-column sort.
    let mut mut_req = base_metric_req();
    mut_req
        .query
        .insert("name".to_string(), json!("oneuptime.incident.mtta"));
    mut_req.query.insert("value".to_string(), json!(10.0));
    mut_req.group_by = vec!["name".to_string()];
    mut_req.sort = vec![
        ("time".to_string(), crate::SortOrder::Asc),
        ("name".to_string(), crate::SortOrder::Desc),
    ];
    let mut_plan = metric_router.route_aggregate(&mut_req, &MetricRoutingHints::default())?;
    assert!(mut_plan
        .compiled
        .statement
        .sql
        .contains("MutableMetricItem"));
    assert!(mut_plan.compiled.statement.sql.contains("ORDER BY"));

    Ok(())
}
