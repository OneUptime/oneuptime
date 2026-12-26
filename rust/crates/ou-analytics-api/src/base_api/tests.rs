use super::*;
use crate::caller::CallerResolver;
use async_trait::async_trait;
use axum::body::Body;
use axum::http::request::Parts;
use axum::http::{Method, Request};
use http_body_util::BodyExt;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct StaticOwnerCallers {
    tenant_id: String,
}

#[async_trait]
impl CallerResolver for StaticOwnerCallers {
    async fn resolve_caller(
        &self,
        _request: &Parts,
        _body: Option<&Value>,
    ) -> Result<CallerContext, AnalyticsApiError> {
        let mut permissions = BTreeSet::new();
        permissions.insert("ProjectOwner".to_string());
        Ok(CallerContext {
            tenant_id: Some(self.tenant_id.clone()),
            user_id: Some("22222222-2222-2222-2222-222222222222".to_string()),
            permissions,
            ..CallerContext::default()
        })
    }
}

fn base_agg_body() -> Map<String, Value> {
    json!({
        "query": {},
        "startTimestamp": { "_type": "DateTime", "value": "2026-05-14T10:00:00Z" },
        "endTimestamp": { "_type": "DateTime", "value": "2026-05-14T10:10:00Z" },
        "aggregationType": "P95",
        "aggregateColumnName": "value",
        "aggregationTimestampColumnName": "time",
        "aggregationInterval": "FiveMinutes"
    })
    .as_object()
    .cloned()
    .unwrap_or_default()
}

#[test]
fn parse_aggregate_request_validates_group_by_against_table_schema() -> TestResult {
    let table = schema_table("MetricItemV3")?;
    let sqli = "name, (SELECT count() FROM system.tables)--";

    // 1. Malicious groupBy inside aggregateBy is refused with 400 BadData.
    let mut inner_sqli = base_agg_body();
    inner_sqli.insert("groupBy".to_string(), json!({ sqli: true }));
    let err = parse_aggregate_request(table, &inner_sqli, None)
        .err()
        .ok_or("expected BadData for malicious inner groupBy")?;
    assert!(
        matches!(&err, AnalyticsApiError::BadData(msg) if msg.contains("Invalid groupBy column")),
        "unexpected error: {err:?}"
    );

    // 2. Malicious outer groupBy is also refused with 400 BadData.
    let plain = base_agg_body();
    let outer = json!({ sqli: true });
    let err = parse_aggregate_request(table, &plain, Some(&outer))
        .err()
        .ok_or("expected BadData for malicious outer groupBy")?;
    assert!(
        matches!(&err, AnalyticsApiError::BadData(msg) if msg.contains("Invalid groupBy column")),
        "unexpected error: {err:?}"
    );

    // 3. Unknown bare identifier column in groupBy is refused.
    let mut unknown = base_agg_body();
    unknown.insert("groupBy".to_string(), json!({ "notARealColumn": true }));
    assert!(matches!(
        parse_aggregate_request(table, &unknown, None),
        Err(AnalyticsApiError::BadData(_))
    ));

    // 4. Valid schema column in inner or outer groupBy is accepted.
    let mut valid_inner = base_agg_body();
    valid_inner.insert("groupBy".to_string(), json!({ "name": true }));
    let parsed = parse_aggregate_request(table, &valid_inner, None)?;
    assert_eq!(parsed.group_by, vec!["name".to_string()]);

    let valid_outer = json!({ "name": true });
    let parsed_outer = parse_aggregate_request(table, &plain, Some(&valid_outer))?;
    assert_eq!(parsed_outer.group_by, vec!["name".to_string()]);
    Ok(())
}

/// Rows counted by the column that puts them in time are counted as by any other. A sum or an
/// average of that column is refused, with what to name instead.
#[test]
fn the_column_of_the_time_can_be_counted_and_nothing_else() -> TestResult {
    let table = schema_table("MetricItemV3")?;
    let of_the_time = |kind: &str| {
        let mut body = base_agg_body();
        body.insert("aggregationType".to_string(), json!(kind));
        body.insert("aggregateColumnName".to_string(), json!("time"));
        parse_aggregate_request(table, &body, None)
    };
    let counted = of_the_time("Count")?;
    assert_eq!(
        (
            counted.aggregate_column_name.as_str(),
            counted.aggregation_timestamp_column_name.as_str()
        ),
        ("_id", "time")
    );
    for kind in ["Sum", "Avg", "Max"] {
        let refused = of_the_time(kind).err().ok_or(kind)?;
        assert!(
            matches!(&refused, AnalyticsApiError::BadData(words) if words.contains("Name another column")),
            "{kind}: {refused:?}"
        );
    }
    Ok(())
}

/// What `POST /cloud-cost/aggregate` reads in a question for a week's costs with `asked` in it.
fn costs(asked: Value) -> Result<AggregateRequest, AnalyticsApiError> {
    let week = json!({
        "query": { "currency": "USD" },
        "startTimestamp": "2026-11-01T00:00:00Z",
        "endTimestamp": "2026-11-08T00:00:00Z",
        "aggregationType": "Sum",
        "aggregateColumnName": "cost",
        "aggregationTimestampColumnName": "day",
        "aggregationInterval": "Total"
    });
    let mut body = Map::new();
    for part in [week, asked] {
        if let Value::Object(part) = part {
            body.extend(part);
        }
    }
    parse_aggregate_request(schema_table("CloudCostV1")?, &body, None)
}

/// The statement that answers such a question.
fn costs_statement(asked: Value) -> Result<CompiledQuery, AnalyticsApiError> {
    compile_table_aggregate(
        schema_table("CloudCostV1")?,
        "oneuptime",
        &costs(asked)?,
        &MetricRoutingHints::default(),
    )
}

#[test]
fn the_costs_are_broken_down_by_one_tag_at_a_time() -> TestResult {
    let read = |keys: Value| {
        costs(json!({ "groupByAttributeKeys": keys }))
            .map(|request| request.group_by_attribute_keys)
    };
    assert_eq!(read(json!([" team "]))?, ["team"]);
    assert_eq!(read(json!([7, "env"]))?, ["env"]);
    let longest = "k".repeat(128);
    assert_eq!(read(json!([longest]))?, [longest.as_str()]);
    for (keys, refusal) in [
        (
            json!(["team", "env"]),
            "Cloud costs are broken down by one tag at a time.",
        ),
        (
            json!(["k".repeat(129)]),
            "A tag's key is at most 128 characters.",
        ),
    ] {
        let refused = read(keys).err().ok_or(refusal)?;
        assert!(
            matches!(&refused, AnalyticsApiError::BadData(said) if said == refusal),
            "{refused:?}"
        );
    }

    // Without a tag, it is the question that any other table answers.
    let without = costs_statement(json!({}))?;
    for none in [json!(null), json!([]), json!(["", "  "])] {
        assert_eq!(
            costs_statement(json!({ "groupByAttributeKeys": none }))?,
            without
        );
    }
    Ok(())
}

#[test]
fn the_costs_by_a_tag_come_in_the_order_and_the_days_asked() -> TestResult {
    // The costliest first, unless the question sorts them.
    let costliest = costs(json!({ "groupByAttributeKeys": ["team"] }))?;
    assert_eq!(costliest.sort, [("cost".to_string(), SortOrder::Desc)]);
    let sorted = costs(json!({
        "groupByAttributeKeys": ["team"], "sort": { "day": "ASC" }, "limit": 7, "skip": 2
    }))?;
    assert_eq!(sorted.sort, [("day".to_string(), SortOrder::Asc)]);
    assert_eq!((sorted.limit, sorted.skip), (7, 2));

    // A tag's key is a parameter, and a sample's other tags are not answered.
    let key = "team'; DROP TABLE CloudCostV1; --";
    let total = costs_statement(json!({
        "groupByAttributeKeys": [key], "includeSampleAttributes": true
    }))?;
    let sql = &total.statement.sql;
    assert!(!sql.contains("DROP TABLE"), "{sql}");
    assert!(total.statement.params.values().any(|value| value == key));
    assert!(sql.contains(", tags[{"), "{sql}");
    assert!(sql.contains(" GROUP BY __attr_grp_0 "), "{sql}");
    assert!(!sql.contains("__sample"), "{sql}");
    assert_eq!(total.columns, ["cost", "day", "attributes"]);

    let by_day = costs_statement(json!({
        "groupByAttributeKeys": ["team"],
        "groupBy": { "accountId": true, "region": true },
        "aggregationInterval": "Day",
        "aggregationType": "P95"
    }))?;
    let sql = &by_day.statement.sql;
    assert!(sql.starts_with("SELECT quantile(0.95)(cost) as "), "{sql}");
    assert!(sql.contains(" GROUP BY day, "), "{sql}");
    assert_eq!(
        by_day.columns,
        ["cost", "day", "accountId", "region", "attributes"]
    );

    let refused = costs(json!({
        "groupByAttributeKeys": ["team"], "groupBy": { "nope": true }
    }));
    assert!(
        matches!(&refused, Err(AnalyticsApiError::BadData(said)) if said == "Invalid groupBy column: nope"),
        "{refused:?}"
    );
    Ok(())
}

#[tokio::test]
async fn metric_aggregate_route_rejects_sqli_and_executes_valid_group_by_on_live_clickhouse(
) -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = "11111111-1111-1111-1111-111111111111";

    let rows_ndjson = format!(
        "{}\n{}\n",
        json!({
            "_id": "m-1",
            "projectId": project_id,
            "primaryEntityId": "svc-1",
            "name": "cpu.usage",
            "metricPointType": "Gauge",
            "value": 42.0,
            "time": "2026-05-14 10:01:00.000000000",
            "timeUnixNano": 1_778_752_860_000_000_000_i64,
            "attributes": { "region": "eu" },
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 10:01:00"
        }),
        json!({
            "_id": "m-2",
            "projectId": project_id,
            "primaryEntityId": "svc-1",
            "name": "mem.usage",
            "metricPointType": "Gauge",
            "value": 75.0,
            "time": "2026-05-14 10:02:00.000000000",
            "timeUnixNano": 1_778_752_920_000_000_000_i64,
            "attributes": { "region": "us" },
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 10:02:00"
        })
    );
    client
        .insert_json_each_row_bytes("MetricItemV3", rows_ndjson.as_bytes())
        .await?;

    let state = Arc::new(AnalyticsApiState::new(
        client,
        Arc::new(StaticOwnerCallers {
            tenant_id: project_id.to_string(),
        }),
    ));
    let router = build_base_analytics_router(state);

    let post_aggregate = |body: Value| {
        let app = router.clone();
        async move {
            let req = Request::builder()
                .method(Method::POST)
                .uri("/metrics/aggregate")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))?;
            let resp = app.oneshot(req).await?;
            let status = resp.status();
            let bytes = resp.into_body().collect().await?.to_bytes();
            let parsed: Value = serde_json::from_slice(&bytes)?;
            Ok::<(StatusCode, Value), Box<dyn std::error::Error>>((status, parsed))
        }
    };

    // 1. Malicious groupBy (both inside aggregateBy and outer body) -> 400 Bad Request.
    let sqli = "name, (SELECT count() FROM system.tables)--";
    let (status, body) = post_aggregate(json!({
        "aggregateBy": {
            "query": {},
            "startTimestamp": { "_type": "DateTime", "value": "2026-05-14T10:00:00Z" },
            "endTimestamp": { "_type": "DateTime", "value": "2026-05-14T10:10:00Z" },
            "aggregationType": "P95",
            "aggregateColumnName": "value",
            "aggregationTimestampColumnName": "time",
            "aggregationInterval": "FiveMinutes",
            "groupBy": { sqli: true }
        }
    }))
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.to_string().contains("Invalid groupBy column"),
        "expected Invalid groupBy column refusal: {body}"
    );

    let (status, body) = post_aggregate(json!({
        "groupBy": { sqli: true },
        "aggregateBy": {
            "query": {},
            "startTimestamp": { "_type": "DateTime", "value": "2026-05-14T10:00:00Z" },
            "endTimestamp": { "_type": "DateTime", "value": "2026-05-14T10:10:00Z" },
            "aggregationType": "Avg",
            "aggregateColumnName": "value",
            "aggregationTimestampColumnName": "time",
            "aggregationInterval": "FiveMinutes"
        }
    }))
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // 2. Out-of-bounds topK -> 400 Bad Request from ou-db-ch validation.
    let (status, body) = post_aggregate(json!({
        "aggregateBy": {
            "query": {},
            "startTimestamp": { "_type": "DateTime", "value": "2026-05-14T10:00:00Z" },
            "endTimestamp": { "_type": "DateTime", "value": "2026-05-14T10:10:00Z" },
            "aggregationType": "Avg",
            "aggregateColumnName": "value",
            "aggregationTimestampColumnName": "time",
            "aggregationInterval": "FiveMinutes",
            "groupBy": { "name": true },
            "topK": { "count": 0, "rankBy": "Max" }
        }
    }))
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // 3. Valid P95 and Avg grouped by `name` execute cleanly on live ClickHouse.
    let (status, body) = post_aggregate(json!({
        "aggregateBy": {
            "query": {
                "name": "cpu.usage",
                "time": {
                    "_type": "InBetween",
                    "startValue": { "_type": "DateTime", "value": "2026-05-14T10:00:00Z" },
                    "endValue": { "_type": "DateTime", "value": "2026-05-14T10:10:00Z" }
                }
            },
            "startTimestamp": { "_type": "DateTime", "value": "2026-05-14T10:00:00Z" },
            "endTimestamp": { "_type": "DateTime", "value": "2026-05-14T10:10:00Z" },
            "aggregationType": "P95",
            "aggregateColumnName": "value",
            "aggregationTimestampColumnName": "time",
            "aggregationInterval": "FiveMinutes",
            "groupBy": { "name": true }
        }
    }))
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let p95_data = body["data"].as_array().ok_or("data array")?;
    assert_eq!(p95_data.len(), 1, "{body}");
    assert_eq!(p95_data[0]["name"], json!("cpu.usage"));
    assert_eq!(p95_data[0]["value"].as_f64(), Some(42.0));

    let (status, body) = post_aggregate(json!({
        "aggregateBy": {
            "query": {
                "time": {
                    "_type": "InBetween",
                    "startValue": { "_type": "DateTime", "value": "2026-05-14T10:00:00Z" },
                    "endValue": { "_type": "DateTime", "value": "2026-05-14T10:10:00Z" }
                }
            },
            "startTimestamp": { "_type": "DateTime", "value": "2026-05-14T10:00:00Z" },
            "endTimestamp": { "_type": "DateTime", "value": "2026-05-14T10:10:00Z" },
            "aggregationType": "Avg",
            "aggregateColumnName": "value",
            "aggregationTimestampColumnName": "time",
            "aggregationInterval": "FiveMinutes",
            "groupBy": { "name": true }
        }
    }))
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let avg_data = body["data"].as_array().ok_or("data array")?;
    assert_eq!(avg_data.len(), 2, "{body}");
    assert!(avg_data.iter().any(|r| r["name"] == json!("cpu.usage")));
    assert!(avg_data.iter().any(|r| r["name"] == json!("mem.usage")));
    Ok(())
}

#[test]
fn a_metric_row_goes_out_with_numbers() {
    // serialize_analytics_row_for_wire: negative integer, Decimal string, DateTime wrapping
    if let Some(table) = ou_schema_ir::find_ch_table("MetricItemV3") {
        let mut row = json!({
            "value": "42.5",
            "count": "-7",
            "time": "2026-06-01T12:00:00Z"
        });
        serialize_analytics_row_for_wire(table, &mut row);
        assert_eq!(row["value"].as_f64(), Some(42.5));
    }
}
