use crate::common::{
    inlined_statement, ndjson, owner_headers, send_json, send_json_with_headers,
    server_admin_headers, smallest_row, HeaderCallers, MockClickHouse, TEST_TENANT_ID, TIMED_OUT,
};
use axum::http::{Method, StatusCode};
use ou_analytics_api::audit_log_access::AUDIT_LOG_HIDDEN_VALUE;
use ou_analytics_api::base_api::{escape_csv_field, rows_to_csv, CLOUD_COST_FOCUS_VERSION};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_schema_ir::ch_tables;
use serde_json::{json, Value};
use std::sync::Arc;

#[test]
fn csv_escaping_and_formatting() {
    assert_eq!(escape_csv_field("plain"), "plain");
    assert_eq!(escape_csv_field("a,b"), "\"a,b\"");
    assert_eq!(escape_csv_field("a\"b"), "\"a\"\"b\"");
    assert_eq!(escape_csv_field("a\nb"), "\"a\nb\"");

    let csv = rows_to_csv(
        &["id".into(), "msg".into(), "meta".into()],
        &[json!({"id": 1, "msg": "hi, \"you\"", "meta": {"k": "v"}})],
    );
    assert!(csv.starts_with("id,msg,meta\n"));
    assert!(csv.contains("\"hi, \"\"you\"\"\""));
    assert_eq!(CLOUD_COST_FOCUS_VERSION, "1.2");
}

#[tokio::test]
async fn all_15_crud_analytics_models_mounted_and_working() -> Result<(), Box<dyn std::error::Error>>
{
    let mock = MockClickHouse::start(|req| {
        if req.contains("SELECT count()") {
            (200, ndjson(&[json!({"__count": "42"})]))
        } else if req.contains("SELECT 1 as existsFlag") {
            (200, ndjson(&[json!({"existsFlag": 1})]))
        } else {
            (
                200,
                ndjson(&[
                    json!({"_id": "row-1", "projectId": TEST_TENANT_ID}),
                    json!({"_id": "row-2", "projectId": TEST_TENANT_ID}),
                ]),
            )
        }
    })
    .await?;
    let router = mock.router()?;
    let owner = owner_headers();

    let crud_paths: Vec<&str> = ch_tables().iter().filter_map(|t| t.crud_api_path).collect();
    assert_eq!(crud_paths.len(), 15);

    for path in &crud_paths {
        let hdrs: &[(&str, &str)] = &owner;
        // POST {path}/get-list with limit=1 (mock returns 2 rows -> hasMore: true!)
        let (st, body) = send_json(
            &router,
            Method::POST,
            &format!("{path}/get-list?limit=1&skip=0"),
            hdrs,
            Some(json!({"query": {}, "select": {"_id": true}})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "get-list failed on {path}: {body}");
        let parsed: Value = serde_json::from_str(&body)?;
        assert_eq!(parsed["hasMore"], json!(true));
        assert_eq!(parsed["data"].as_array().map(Vec::len), Some(1));

        // POST {path}/count
        let (st_c, body_c) = send_json(
            &router,
            Method::POST,
            &format!("{path}/count"),
            hdrs,
            Some(json!({"query": {}})),
        )
        .await?;
        assert_eq!(st_c, StatusCode::OK, "count failed on {path}: {body_c}");
        let parsed_c: Value = serde_json::from_str(&body_c)?;
        assert_eq!(parsed_c["count"], json!(42));

        // GET {path}/row-1/get-item
        let (st_i, body_i) = send_json(
            &router,
            Method::GET,
            &format!("{path}/row-1/get-item"),
            hdrs,
            None,
        )
        .await?;
        assert_eq!(st_i, StatusCode::OK, "get-item failed on {path}: {body_i}");
    }

    Ok(())
}

#[tokio::test]
async fn base_api_list_csv_aggregate_cache_count_timeout_create_update_delete(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|req| {
        if req.contains("TIMEOUT_ROW") {
            return (408, TIMED_OUT.to_string());
        }
        if req.contains("MISSING_ID") || req.contains("00000000-0000-0000-0000-000000000000") {
            return (200, String::new());
        }
        if req.contains("SELECT count()") {
            return (200, ndjson(&[json!({"__count": "7"})]));
        }
        if req.contains("SELECT 1 as existsFlag") {
            return (200, ndjson(&[json!({"existsFlag": 1})]));
        }
        if req.contains("GROUP BY") {
            return (
                200,
                ndjson(&[
                    json!({"value": 12.5, "time": "2026-05-01 10:00:00", "__total_groups": 25}),
                    json!({"value": 15.0, "time": "2026-05-01 10:01:00", "__total_groups": 25}),
                ]),
            );
        }
        (
            200,
            ndjson(&[json!({"_id": "log-1", "body": "hello", "severityText": "ERROR"})]),
        )
    })
    .await?;
    let router = mock.router()?;
    let hdrs = owner_headers();

    // 1. GET /logs/get-list?output-type=csv + __proto__ stripping + limit > 10_000 rejection
    let (st_csv, csv_body) = send_json(
        &router,
        Method::POST,
        "/logs/get-list?output-type=csv",
        &hdrs,
        Some(json!({
            "query": {"__proto__": {"polluted": true}, "severityText": "ERROR"},
            "select": {"_id": true, "body": true},
            "limit": 10
        })),
    )
    .await?;
    assert_eq!(st_csv, StatusCode::OK);
    assert!(csv_body.contains("body"));
    assert!(csv_body.contains("hello"));

    let (st_get_list, _) = send_json(&router, Method::GET, "/logs/get-list", &hdrs, None).await?;
    assert_eq!(st_get_list, StatusCode::OK);

    let (st_too_big, too_big) = send_json(
        &router,
        Method::POST,
        "/logs/get-list?limit=10001",
        &hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_too_big, StatusCode::BAD_REQUEST);
    assert_eq!(
        serde_json::from_str::<Value>(&too_big)?["error"],
        "Limit should be less than 10000"
    );

    // 2. Aggregate: MV/projection routing + __total_groups + truncated + SnappedWindowCache hit!
    let reqs_before = mock.request_count();
    let agg_body = json!({
        "aggregateBy": {
            "query": {"name": "system.cpu"},
            "startTimestamp": "2026-05-01T10:00:00Z",
            "endTimestamp": "2026-05-01T11:00:00Z",
            "aggregationType": "Avg",
            "aggregateColumnName": "value",
            "aggregationTimestampColumnName": "time",
            "limit": 50_000,
            "topK": {"count": 10, "rankBy": "max"}
        }
    });
    let (st_a1, body_a1) = send_json(
        &router,
        Method::POST,
        "/metrics/aggregate",
        &hdrs,
        Some(agg_body.clone()),
    )
    .await?;
    assert_eq!(st_a1, StatusCode::OK, "aggregate failed: {body_a1}");
    let parsed_a1: Value = serde_json::from_str(&body_a1)?;
    assert_eq!(parsed_a1["totalGroups"], json!(25));
    assert_eq!(parsed_a1["truncated"], json!(true));
    // What kind of metric it is, which decides how it is averaged, then the average.
    assert_eq!(mock.request_count(), reqs_before + 2);

    // Second identical aggregate call hits SnappedWindowCache (zero extra ClickHouse queries!)
    let (st_a2, body_a2) = send_json(
        &router,
        Method::POST,
        "/metrics/aggregate",
        &hdrs,
        Some(agg_body),
    )
    .await?;
    assert_eq!(st_a2, StatusCode::OK);
    assert_eq!(body_a2, body_a1);
    assert_eq!(mock.request_count(), reqs_before + 2);

    // Span and Log aggregate routing through SpanProjectionRouter & LogProjectionRouter
    let (st_span_agg, _) = send_json(
        &router,
        Method::POST,
        "/span/aggregate",
        &hdrs,
        Some(json!({
            "aggregateBy": {
                "query": {
                    "startTime": {
                        "_type": "InBetween",
                        "startValue": "2026-05-01T10:00:00Z",
                        "endValue": "2026-05-01T11:00:00Z",
                        "includesEnd": true
                    }
                },
                "startTimestamp": "2026-05-01T10:00:00Z",
                "endTimestamp": "2026-05-01T11:00:00Z",
                "aggregationType": "Avg",
                "aggregateColumnName": "durationUnixNano",
                "aggregationTimestampColumnName": "startTime"
            }
        })),
    )
    .await?;
    assert_eq!(st_span_agg, StatusCode::OK);

    let (st_log_agg, _) = send_json(
        &router,
        Method::POST,
        "/logs/aggregate",
        &hdrs,
        Some(json!({
            "aggregateBy": {
                "query": {
                    "time": {
                        "_type": "InBetween",
                        "startValue": "2026-05-01T10:00:00Z",
                        "endValue": "2026-05-01T11:00:00Z",
                        "includesEnd": true
                    }
                },
                "startTimestamp": "2026-05-01T10:00:00Z",
                "endTimestamp": "2026-05-01T11:00:00Z",
                "aggregationType": "Count",
                "aggregateColumnName": "severityNumber",
                "aggregationTimestampColumnName": "time"
            }
        })),
    )
    .await?;
    assert_eq!(st_log_agg, StatusCode::OK);

    // AuditLogV2 aggregate is NEVER cached
    let audit_agg_payload = json!({
        "aggregateBy": {
            "query": {},
            "startTimestamp": "2026-05-01T10:00:00Z",
            "endTimestamp": "2026-05-01T11:00:00Z",
            "aggregationType": "Count",
            "aggregateColumnName": "_id",
            "aggregationTimestampColumnName": "createdAt"
        }
    });
    let r_before_audit = mock.request_count();
    let (st_au1, _) = send_json(
        &router,
        Method::POST,
        "/audit-log/aggregate",
        &server_admin_headers(),
        Some(audit_agg_payload.clone()),
    )
    .await?;
    assert_eq!(st_au1, StatusCode::OK);
    let (st_au2, _) = send_json(
        &router,
        Method::POST,
        "/audit-log/aggregate",
        &server_admin_headers(),
        Some(audit_agg_payload),
    )
    .await?;
    assert_eq!(st_au2, StatusCode::OK);
    assert_eq!(mock.request_count(), r_before_audit + 2);

    // 3. Count timeout: both non-exact and exact return 504 instead of silent 0 (#21752).
    let (st_cnt_approx, _) = send_json(
        &router,
        Method::POST,
        "/logs/count",
        &hdrs,
        Some(json!({"query": {"body": "TIMEOUT_ROW"}, "exact": false})),
    )
    .await?;
    assert_eq!(st_cnt_approx, StatusCode::GATEWAY_TIMEOUT);

    let (st_cnt_exact, _) = send_json(
        &router,
        Method::POST,
        "/logs/count",
        &hdrs,
        Some(json!({"query": {"body": "TIMEOUT_ROW"}, "exact": true})),
    )
    .await?;
    assert_eq!(st_cnt_exact, StatusCode::GATEWAY_TIMEOUT);

    // 4. get-item 404 when missing
    let (st_404, _) = send_json(
        &router,
        Method::POST,
        "/logs/MISSING_ID/get-item",
        &hdrs,
        Some(json!({"select": {"_id": true}})),
    )
    .await?;
    assert_eq!(st_404, StatusCode::NOT_FOUND);

    // 5. Create item (stamps _id + projectId + retentionDate)
    let (st_cr, body_cr) = send_json(
        &router,
        Method::POST,
        "/logs",
        &hdrs,
        Some(json!({"data": smallest_row("/logs", json!({"body": "created log"}))})),
    )
    .await?;
    assert_eq!(st_cr, StatusCode::OK, "create failed: {body_cr}");
    let created: Value = serde_json::from_str(&body_cr)?;
    assert_eq!(created["_id"]["_type"], "ObjectID");
    assert!(created["_id"]["value"].as_str().is_some());
    assert_eq!(created["retentionDate"]["_type"], "DateTime");
    assert!(created["retentionDate"]["value"].as_str().is_some());

    // 6. Update item: column update ACL refuses non-admin on Log (`update: []`),
    // master admin succeeds with 200 {}, empty fields -> 400, missing -> 404.
    let (st_upd_col_denied, body_upd_col_denied) = send_json(
        &router,
        Method::PUT,
        "/logs/log-1",
        &hdrs,
        Some(json!({"data": {"severityText": "WARN"}})),
    )
    .await?;
    assert_eq!(
        st_upd_col_denied,
        StatusCode::BAD_REQUEST,
        "expected column write refusal: {body_upd_col_denied}"
    );
    assert!(
        body_upd_col_denied
            .contains("User is not allowed to update on severityText column of Log."),
        "{body_upd_col_denied}"
    );

    let admin_hdrs = server_admin_headers();
    let (st_upd, body_upd) = send_json(
        &router,
        Method::PUT,
        "/logs/log-1",
        &admin_hdrs,
        Some(json!({"data": {"_id": "ignored", "createdAt": "ignored", "severityText": "WARN"}})),
    )
    .await?;
    assert_eq!(st_upd, StatusCode::OK, "update failed: {body_upd}");
    assert_eq!(body_upd, "{}");

    let (st_upd_empty, _) = send_json(
        &router,
        Method::PUT,
        "/logs/log-1",
        &admin_hdrs,
        Some(json!({"data": {"_id": "ignored"}})),
    )
    .await?;
    assert_eq!(st_upd_empty, StatusCode::BAD_REQUEST);

    let (st_upd_404, _) = send_json(
        &router,
        Method::PUT,
        "/logs/MISSING_ID",
        &admin_hdrs,
        Some(json!({"data": {"severityText": "WARN"}})),
    )
    .await?;
    assert_eq!(st_upd_404, StatusCode::NOT_FOUND);

    // Readable but NOT writable -> 422 NotAuthorized on DELETE
    let rw_mismatch_hdrs = [
        ("tenantid", TEST_TENANT_ID),
        ("x-ou-user-id", "u-rw"),
        ("x-ou-permissions", "ProjectOwner"),
        ("x-ou-readable-ids", "svc-1"),
        ("x-ou-writable-ids", ""),
    ];

    // 7. Delete item: 200 {}, 404 when missing, 422 when readable-not-writable
    let (st_del, body_del) = send_json(&router, Method::DELETE, "/logs/log-1", &hdrs, None).await?;
    assert_eq!(st_del, StatusCode::OK);
    assert_eq!(body_del, "{}");

    let (st_del_404, _) =
        send_json(&router, Method::DELETE, "/logs/MISSING_ID", &hdrs, None).await?;
    assert_eq!(st_del_404, StatusCode::NOT_FOUND);

    let (st_del_422, _) = send_json(
        &router,
        Method::DELETE,
        "/logs/log-1",
        &rw_mismatch_hdrs,
        None,
    )
    .await?;
    assert_eq!(st_del_422, StatusCode::UNPROCESSABLE_ENTITY);

    Ok(())
}

#[tokio::test]
async fn get_list_reads_its_page_from_the_query_string_as_node_does(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|_| {
        (
            200,
            ndjson(&[
                json!({"_id": "a"}),
                json!({"_id": "b"}),
                json!({"_id": "c"}),
            ]),
        )
    })
    .await?;
    let router = mock.router()?;
    let list = |query: &str| {
        let router = router.clone();
        let uri = format!("/logs/get-list{query}");
        async move {
            let (status, body) = send_json(
                &router,
                Method::POST,
                &uri,
                &owner_headers(),
                Some(json!({"limit": 1, "skip": 1})),
            )
            .await?;
            let parsed: Value = serde_json::from_str(&body)?;
            Ok::<_, Box<dyn std::error::Error>>((status, parsed))
        }
    };

    // The page comes from the query string; one in the body is not read.
    let (status, page) = list("?limit=2&skip=5").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["data"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        (
            &page["skip"],
            &page["limit"],
            &page["count"],
            &page["hasMore"]
        ),
        (&json!(5), &json!(2), &json!(8), &json!(true))
    );
    let (_, page) = list("").await?;
    assert_eq!((&page["skip"], &page["limit"]), (&json!(0), &json!(10)));
    assert_eq!(page["hasMore"], json!(false));
    let (_, page) = list("?limit=&skip=").await?;
    assert_eq!((&page["skip"], &page["limit"]), (&json!(0), &json!(10)));

    // Each number as parseInt reads it: a sign, the leading digits, spaces around.
    for (query, limit) in [
        ("?limit=0", 0),
        ("?limit=-0", 0),
        ("?limit=%2B3", 3),
        ("?limit=5.9", 5),
        ("?limit=%2012%20", 12),
        ("?limit=7abc", 7),
        ("?limit=10000", 10_000),
    ] {
        let (status, page) = list(query).await?;
        assert_eq!(status, StatusCode::OK, "{query}");
        assert_eq!(page["limit"], json!(limit), "{query}");
    }
    let (_, empty_page) = list("?limit=0").await?;
    assert_eq!(empty_page["data"], json!([]));
    assert_eq!(empty_page["count"], json!(1));

    let long = "x".repeat(100);
    let cut = format!("{}…", "x".repeat(80));
    let astral = format!("{}%F0%9F%98%80b", "a".repeat(79));
    let astral_cut = format!("{}…", "a".repeat(79));
    for (query, message) in [
        (
            "?limit=10001",
            "Limit should be less than 10000".to_string(),
        ),
        (
            "?limit=99999999999999999999999",
            "Limit should be less than 10000".to_string(),
        ),
        ("?limit=abc", "Invalid number: \"abc\".".to_string()),
        ("?limit=%20", "Invalid number: \"\".".to_string()),
        ("?limit=-", "Invalid number: \"-\".".to_string()),
        (
            &format!("?limit={long}"),
            format!("Invalid number: \"{cut}\"."),
        ),
        (
            &format!("?limit={astral}"),
            format!("Invalid number: \"{astral_cut}\"."),
        ),
        (
            "?limit=-1",
            "positiveNumber cannot be less than 0".to_string(),
        ),
        (
            "?skip=-2",
            "positiveNumber cannot be less than 0".to_string(),
        ),
        ("?skip=later", "Invalid number: \"later\".".to_string()),
    ] {
        let (status, refusal) = list(query).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
        assert_eq!(refusal["error"], json!(message), "{query}");
    }
    Ok(())
}

#[tokio::test]
async fn an_aggregate_is_refused_as_node_refuses_it() -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    let hdrs = owner_headers();
    let valid = json!({
        "query": {},
        "startTimestamp": "2026-05-01T10:00:00Z",
        "endTimestamp": "2026-05-01T11:00:00Z",
        "aggregationType": "Count",
        "aggregateColumnName": "severityNumber",
        "aggregationTimestampColumnName": "time"
    });
    let with = |changes: Value| {
        let mut aggregate_by = valid.clone();
        if let (Some(target), Some(changes)) = (aggregate_by.as_object_mut(), changes.as_object()) {
            for (key, value) in changes {
                if value == "<absent>" {
                    target.remove(key);
                } else {
                    target.insert(key.clone(), value.clone());
                }
            }
        }
        json!({ "aggregateBy": aggregate_by })
    };
    let types = "Max, Min, Sum, Avg, Count, P50, P75, P90, P95, P99";
    let intervals =
        "Minute, FiveMinutes, FifteenMinutes, ThirtyMinutes, Hour, Day, Week, Month, Year, Total";

    let (status, body) = send_json(
        &router,
        Method::POST,
        "/logs/aggregate",
        &hdrs,
        Some(with(json!({}))),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let answered = mock.request_count();

    // Checked in the order AnalyticsDatabaseService.aggregateBy checks them.
    let cases = [
        (
            json!({"aggregationType": "<absent>", "aggregateColumnName": "<absent>"}),
            "aggregationType is required".to_string(),
        ),
        (
            json!({"aggregationType": null}),
            "aggregationType is required".to_string(),
        ),
        (
            json!({"aggregationType": ""}),
            "aggregationType is required".to_string(),
        ),
        (
            json!({"aggregationType": 0}),
            "aggregationType is required".to_string(),
        ),
        (
            json!({"aggregationType": false}),
            "aggregationType is required".to_string(),
        ),
        (
            json!({"aggregationType": "Median"}),
            format!("Invalid aggregationType: Median. Allowed values: {types}"),
        ),
        (
            json!({"aggregationType": 5}),
            format!("Invalid aggregationType: 5. Allowed values: {types}"),
        ),
        // A list is no falsy value, and no type: shown as JSON (documented).
        (
            json!({"aggregationType": ["Avg"]}),
            format!("Invalid aggregationType: [\"Avg\"]. Allowed values: {types}"),
        ),
        (
            json!({"aggregationInterval": "Fortnight", "aggregateColumnName": "<absent>"}),
            format!("Invalid aggregationInterval: Fortnight. Allowed values: {intervals}"),
        ),
        (
            json!({"aggregationInterval": null}),
            format!("Invalid aggregationInterval: null. Allowed values: {intervals}"),
        ),
        (
            json!({"aggregationTimestampColumnName": "<absent>", "aggregateColumnName": "<absent>"}),
            "aggregationTimestampColumnName is required".to_string(),
        ),
        (
            json!({"aggregationTimestampColumnName": ""}),
            "aggregationTimestampColumnName is required".to_string(),
        ),
        (
            json!({"aggregateColumnName": "<absent>"}),
            "aggregateColumnName is required".to_string(),
        ),
        (
            json!({"aggregateColumnName": "nope", "aggregationTimestampColumnName": "nope"}),
            "Invalid aggregateColumnName: nope".to_string(),
        ),
        (
            json!({"aggregationTimestampColumnName": "nope"}),
            "Invalid aggregationTimestampColumnName: nope".to_string(),
        ),
        (
            json!({"startTimestamp": "<absent>"}),
            "startTimestamp is required".to_string(),
        ),
        (
            json!({"endTimestamp": "<absent>"}),
            "endTimestamp is required".to_string(),
        ),
    ];
    for (changes, message) in cases {
        let (status, body) = send_json(
            &router,
            Method::POST,
            "/logs/aggregate",
            &hdrs,
            Some(with(changes.clone())),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{changes}");
        assert_eq!(
            serde_json::from_str::<Value>(&body)?["error"],
            json!(message),
            "{changes}"
        );
    }

    // No aggregateBy at all, sent or not.
    for (method, payload) in [
        (Method::POST, Some(json!({"groupBy": {}}))),
        (Method::GET, None),
    ] {
        let (status, body) = send_json(&router, method, "/logs/aggregate", &hdrs, payload).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            serde_json::from_str::<Value>(&body)?["error"],
            "AggregateBy is required"
        );
    }
    assert_eq!(mock.request_count(), answered);
    Ok(())
}

/// Who may delete no security event does not get rid of one by changing it: with a retention date
/// that is past, ClickHouse would drop it, and with another actor it would be somebody else's.
/// However such a change is written, ClickHouse is asked for none.
#[tokio::test]
async fn who_may_delete_no_security_event_can_neither_expire_nor_rewrite_it(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, ch) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?
    );
    let state = AnalyticsApiState::new(ch.clone(), Arc::new(HeaderCallers));
    let router = analytics_router(Arc::new(state));
    let member = [
        ("tenantid", TEST_TENANT_ID),
        ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
        ("x-ou-permissions", "SecurityMember"),
    ];
    let path = "/security-events";
    let event = smallest_row(path, json!({ "principalUser": "mallory" }));
    let (status, body) = send_json(
        &router,
        Method::POST,
        path,
        &member,
        Some(json!({ "data": event })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let id = serde_json::from_str::<Value>(&body)?["_id"]["value"].clone();
    let one = format!("{path}/{}", id.as_str().ok_or("no id")?);
    let stored = async || {
        ch.query_json_rows::<Value>(
            "SELECT *, (SELECT count() FROM system.mutations \
                        WHERE database = currentDatabase()) AS changes FROM SecurityEventItemV1",
        )
        .await
    };
    let before = stored().await?;
    assert_eq!(before.len(), 1, "{before:?}");
    assert_eq!(before[0]["principalUser"], "mallory");

    let past = "2000-01-01 00:00:00";
    let as_date = json!({ "_type": "DateTime", "value": "2000-01-01T00:00:00.000Z" });
    let mut answers = vec![send_json(&router, Method::DELETE, &one, &member, None).await?];
    for changes in [
        json!({ "retentionDate": past }),
        json!({ "retentionDate": as_date }),
        json!({ "RETENTIONDATE": past }),
        json!({ "retentionDate ": past }),
        json!({ "principalUser": "alice" }),
        json!({ "message": "nothing happened", "severityName": "Informational" }),
    ] {
        let body = Some(json!({ "data": changes }));
        answers.push(send_json(&router, Method::PUT, &one, &member, body).await?);
    }
    let mut expired = event.clone();
    expired["retentionDate"] = json!(past);
    let body = Some(json!({ "data": expired }));
    answers.push(send_json(&router, Method::POST, path, &member, body).await?);
    assert_eq!(stored().await?, before, "{answers:?}");
    for (status, body) in answers {
        assert!(status.is_client_error(), "{status}: {body}");
    }
    Ok(())
}

/// No field of a telemetry row can be changed through the API, as its reference says, and no
/// table takes a retention date from who creates a row: not from the project's owner, nor from
/// who may edit and create every operational resource.
#[tokio::test]
async fn no_field_of_a_telemetry_row_is_changed_nor_its_retention_date_chosen(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|_| (200, ndjson(&[json!({ "_id": "row" })]))).await?;
    let router = mock.router()?;
    let every_resource =
        "ReadAllOperationalResources,CreateAllOperationalResources,EditAllOperationalResources";
    let mut refused = 0;
    for permissions in ["ProjectOwner", every_resource] {
        let headers = [
            ("tenantid", TEST_TENANT_ID),
            ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
            ("x-ou-permissions", permissions),
        ];
        for table in ch_tables() {
            let Some(path) = table.crud_api_path else {
                continue;
            };
            let one = format!("{path}/row");
            let mut requests: Vec<(Method, &str, Value)> = Vec::new();
            for column in table.columns() {
                let changes = json!({ column.key: "2000-01-01 00:00:00" });
                requests.push((Method::PUT, &one, changes));
            }
            if table.find_column("retentionDate").is_some() {
                let past = json!({ "retentionDate": "2000-01-01 00:00:00" });
                requests.push((Method::POST, path, smallest_row(path, past)));
            }
            for (method, uri, data) in requests {
                let sent = Some(json!({ "data": data }));
                let (status, body) = send_json(&router, method, uri, &headers, sent).await?;
                assert!(status.is_client_error(), "{uri} {data}: {status} {body}");
                refused += 1;
            }
        }
    }
    assert!(refused > 500, "{refused}");
    assert_eq!(mock.request_count(), 0);
    Ok(())
}

#[tokio::test]
async fn a_created_row_is_stamped_as_node_stamps_it() -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    let hdrs = owner_headers();
    let create = |path: &'static str, headers: Vec<(&'static str, &'static str)>, data: Value| {
        let router = router.clone();
        async move {
            let (status, body) = send_json(
                &router,
                Method::POST,
                path,
                &headers,
                Some(json!({ "data": smallest_row(path, data) })),
            )
            .await?;
            assert_eq!(status, StatusCode::OK, "{path}: {body}");
            Ok::<Value, Box<dyn std::error::Error>>(serde_json::from_str(&body)?)
        }
    };

    // Every model with a CRUD path has the columns create stamps.
    for table in ch_tables().iter().filter(|t| t.crud_api_path.is_some()) {
        assert!(table.find_column("_id").is_some(), "{}", table.table_name);
        assert!(
            table.find_column("createdAt").is_some(),
            "{}",
            table.table_name
        );
    }

    // The id sent is kept; the creation time is the server's, not the one sent.
    let before = chrono::Utc::now() - chrono::Duration::seconds(5);
    let row = create(
        "/logs",
        hdrs.to_vec(),
        json!({"_id": "row-kept", "createdAt": "2020-01-01 00:00:00", "body": "b"}),
    )
    .await?;
    assert_eq!(
        row["_id"],
        json!({"_type": "ObjectID", "value": "row-kept"})
    );
    assert_eq!(
        row["projectId"],
        json!({"_type": "ObjectID", "value": TEST_TENANT_ID})
    );
    assert_eq!(row["createdAt"]["_type"], "DateTime");
    let created_at = row["createdAt"]["value"].as_str().ok_or("createdAt")?;
    let created_at = chrono::DateTime::parse_from_rfc3339(created_at)?.with_timezone(&chrono::Utc);
    assert!(created_at >= before, "{created_at}");
    // The answer is the row as inserted.
    let inserted = mock.last_request().ok_or("no insert")?;
    assert!(
        inserted.contains("INSERT+INTO+LogItemV3+FORMAT+JSONEachRow"),
        "{inserted}"
    );

    // Non-admin cannot set `retentionDate` (`create: []` -> 400 ColumnWriteRefusedException);
    // a server admin's retention date is kept; a table without the column gets none.
    let (st_ret_denied, body_ret_denied) = send_json(
        &router,
        Method::POST,
        "/logs",
        &hdrs,
        Some(json!({"data": {"retentionDate": "2030-01-01 00:00:00"}})),
    )
    .await?;
    assert_eq!(st_ret_denied, StatusCode::BAD_REQUEST, "{body_ret_denied}");
    assert!(
        body_ret_denied.contains("User is not allowed to create on retentionDate column of Log."),
        "{body_ret_denied}"
    );

    let server = vec![
        ("tenantid", TEST_TENANT_ID),
        ("x-ou-user-id", "33333333-3333-3333-3333-333333333333"),
        ("x-ou-is-master-admin", "true"),
    ];
    let row = create(
        "/logs",
        server.clone(),
        json!({"retentionDate": "2030-01-01 00:00:00"}),
    )
    .await?;
    assert_eq!(
        row["retentionDate"],
        json!({"_type": "DateTime", "value": "2030-01-01T00:00:00.000Z"})
    );
    // Nobody but the server writes cloud costs (CloudCost's create list is
    // empty), so a master admin writes this one.
    let cost = create("/cloud-cost", server, json!({"service": "EC2"})).await?;
    assert!(cost.get("retentionDate").is_none());
    assert_eq!(
        cost["_id"]["value"]
            .as_str()
            .and_then(|id| uuid::Uuid::parse_str(id).ok())
            .map(|id| id.get_version_num()),
        Some(7)
    );

    // A master admin naming no project creates the row in the project it names.
    let master_admin = vec![
        ("x-ou-user-id", "33333333-3333-3333-3333-333333333333"),
        ("x-ou-is-master-admin", "true"),
    ];
    let row = create("/logs", master_admin, json!({"projectId": "p-named"})).await?;
    assert_eq!(
        row["projectId"],
        json!({"_type": "ObjectID", "value": "p-named"})
    );
    Ok(())
}

#[tokio::test]
async fn a_csv_never_hands_a_spreadsheet_a_formula_or_a_browser_a_page(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|req| {
        if req.contains("group_service") {
            return (
                200,
                ndjson(&[json!({"group_service": "@SUM(A1)", "value": -60.5})]),
            );
        }
        (
            200,
            ndjson(&[json!({
                "_id": "+1-555",
                "body": "=HYPERLINK(\"http://x\")",
                "severityText": "-1",
                "traceId": "\tcmd",
                "spanId": "\rcmd",
                "severityNumber": -3
            })]),
        )
    })
    .await?;
    let router = mock.router()?;
    let hdrs = owner_headers();
    let select = json!({"select": {"_id": true, "body": true, "severityText": true,
        "traceId": true, "spanId": true, "severityNumber": true}});

    let (status, headers, csv) = send_json_with_headers(
        &router,
        Method::POST,
        "/logs/get-list?output-type=csv",
        &hdrs,
        Some(select.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    for (name, value) in [
        ("content-type", "text/csv; charset=utf-8"),
        ("content-disposition", "attachment; filename=\"export.csv\""),
        ("x-content-type-options", "nosniff"),
        (
            "content-security-policy",
            "sandbox; default-src 'none'; frame-ancestors 'none'",
        ),
    ] {
        assert_eq!(
            headers.get(name).and_then(|v| v.to_str().ok()),
            Some(value),
            "{name}"
        );
    }
    let row = csv.lines().nth(1).ok_or("no row")?;
    for cell in [
        "'+1-555",
        "\"'=HYPERLINK(\"\"http://x\"\")\"",
        "'-1",
        "'\tcmd",
        "-3",
    ] {
        assert!(row.contains(cell), "{cell} in {row}");
    }
    assert!(csv.contains("\"'\rcmd\""), "{csv}");

    // Only "csv" asks for CSV, as Node compares it.
    let (_, headers, body) = send_json_with_headers(
        &router,
        Method::POST,
        "/logs/get-list?output-type=CSV",
        &hdrs,
        Some(select),
    )
    .await?;
    assert!(serde_json::from_str::<Value>(&body)?["data"].is_array());
    assert!(headers.get("content-disposition").is_none());

    // A cost breakdown's names are defused too; its figures are figures.
    let (status, csv) = send_json(
        &router,
        Method::POST,
        "/cloud-cost/breakdown",
        &hdrs,
        Some(
            json!({"by": "service", "period": "last-30-days", "format": "csv",
            "basis": "billed", "currency": "USD", "compareWithPrevious": false}),
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{csv}");
    let row = csv.lines().nth(1).ok_or("no row")?;
    assert!(row.starts_with("\"'@SUM(A1)\",\"'@SUM(A1)\","), "{csv}");
    assert!(row.ends_with(",\"USD\",\"billed\",\"-60.5\""), "{csv}");
    Ok(())
}

#[tokio::test]
async fn audit_log_and_cloud_cost_reads_take_what_their_rows_and_bodies_hold(
) -> Result<(), Box<dyn std::error::Error>> {
    const NO_TYPE: &str = "55555555-5555-5555-5555-555555555555";
    const BLANK_TYPE: &str = "66666666-6666-6666-6666-666666666666";
    const ACCOUNT: &str = "77777777-7777-7777-7777-777777777777";
    let mock = MockClickHouse::start(|req| {
        if req.contains(NO_TYPE) && req.contains("AuditLogV2") {
            return (200, ndjson(&[json!({"_id": NO_TYPE, "resourceId": "r-1"})]));
        }
        if req.contains(BLANK_TYPE) && req.contains("AuditLogV2") {
            return (
                200,
                ndjson(&[json!({"_id": BLANK_TYPE, "resourceType": "", "resourceId": "r-1"})]),
            );
        }
        if req.contains("group_service") {
            return (
                200,
                ndjson(&[
                    json!({"group_service": "EC2", "value": "12.5"}),
                    json!({"group_service": "S3", "value": null}),
                ]),
            );
        }
        (200, ndjson(&[json!({"__count": "4"})]))
    })
    .await?;
    let router = mock.router()?;
    let hdrs = owner_headers();

    // A count sent no body counts every row.
    let (status, body) = send_json(&router, Method::POST, "/logs/count", &hdrs, None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body)?, json!({"count": 4}));

    // An entry that names no resource type names no record.
    for id in [NO_TYPE, BLANK_TYPE] {
        let (status, body) = send_json(
            &router,
            Method::GET,
            &format!("/audit-log/{id}/related-record-names"),
            &server_admin_headers(),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(serde_json::from_str::<Value>(&body)?, json!({"fields": {}}));
    }

    // Figures ClickHouse sends as text are read as numbers, and none as 0:
    // a share that comes to nothing is not listed.
    let (status, body) = send_json(
        &router,
        Method::POST,
        "/cloud-cost/breakdown",
        &hdrs,
        Some(
            json!({"cloudAccountIds": [ACCOUNT], "basis": "billed", "currency": "usd",
            "compareWithPrevious": false}),
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let breakdown: Value = serde_json::from_str(&body)?;
    assert_eq!(
        breakdown["shares"],
        json!([{"key": "EC2", "name": "EC2", "amount": 12.5}])
    );
    assert_eq!(breakdown["total"], json!(12.5));
    assert_eq!(breakdown["currency"], json!("USD"));
    assert!(breakdown.get("previousTotal").is_none(), "{breakdown}");
    assert!(mock.last_request().is_some_and(|r| r.contains(ACCOUNT)));

    // cloudAccountIds must be a list of IDs.
    for (path, ids, message) in [
        (
            "/cloud-cost/export",
            json!("all"),
            "Send cloudAccountIds as a list of IDs.",
        ),
        (
            "/cloud-cost/breakdown",
            json!({"id": ACCOUNT}),
            "Send cloudAccountIds as a list of IDs.",
        ),
        (
            "/cloud-cost/export",
            json!([123]),
            "Send each of cloudAccountIds as an ID.",
        ),
    ] {
        let (status, body) = send_json(
            &router,
            Method::POST,
            path,
            &hdrs,
            Some(json!({"cloudAccountIds": ids})),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(serde_json::from_str::<Value>(&body)?["error"], message);
    }

    // CSV columns named by nobody are the rows' keys, a row that is no object
    // giving empty cells.
    let csv = rows_to_csv(
        &[],
        &[json!({"b": 2, "a": "x"}), json!(5), json!({"c": true})],
    );
    assert_eq!(csv, "a,b,c\nx,2,\n,,\n,,true\n");
    Ok(())
}

#[tokio::test]
async fn an_aggregate_is_answered_from_the_cache_only_for_the_same_question(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|_| {
        (
            200,
            ndjson(&[json!({"time": "2026-05-01 10:00:00", "severityNumber": 3})]),
        )
    })
    .await?;
    let router = mock.router()?;
    let hdrs = owner_headers();
    let aggregate = |body_filter: &str, start: &str| {
        json!({
            "aggregateBy": {
                "query": {"body": body_filter},
                "startTimestamp": {"_type": "DateTime", "value": start},
                "endTimestamp": {"_type": "DateTime", "value": "2026-05-01T11:00:00Z"},
                "aggregationType": "Count",
                "aggregateColumnName": "severityNumber",
                "aggregationTimestampColumnName": "time"
            }
        })
    };

    let first = aggregate("2026-05-01T10:12:31Z", "2026-05-01T10:00:01Z");
    let (status, body) =
        send_json(&router, Method::POST, "/logs/aggregate", &hdrs, Some(first)).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(mock.request_count(), 1);

    // A window a few seconds later, in the same bucket, asks the same question.
    let jittered = aggregate("2026-05-01T10:12:31Z", "2026-05-01T10:00:07Z");
    let (status, cached) = send_json(
        &router,
        Method::POST,
        "/logs/aggregate",
        &hdrs,
        Some(jittered),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cached, body);
    assert_eq!(mock.request_count(), 1);

    // A filter on another text, though it reads as a time in the same bucket,
    // is another question: ClickHouse answers it.
    let other_text = aggregate("2026-05-01T10:12:44Z", "2026-05-01T10:00:01Z");
    let (status, _) = send_json(
        &router,
        Method::POST,
        "/logs/aggregate",
        &hdrs,
        Some(other_text),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(mock.request_count(), 2);
    Ok(())
}

#[tokio::test]
async fn audit_log_and_cloud_cost_subclass_extensions() -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|req| {
        if req.contains("33333333-3333-3333-3333-333333333333") {
            return (
                200,
                ndjson(&[json!({
                    "_id": "33333333-3333-3333-3333-333333333333",
                    "resourceType": "Monitor",
                    "resourceId": "44444444-4444-4444-4444-444444444444",
                    "resourceName": "Prod API"
                })]),
            );
        }
        if req.contains("44444444-4444-4444-4444-444444444444") {
            return (200, String::new());
        }
        if req.contains("AS value") {
            return (
                200,
                ndjson(&[
                    json!({"group_service": "AmazonEC2", "group_region": "us-east-1",
                        "group_resourceId": "i-1", "group_tag": "prod", "value": 120.5}),
                    json!({"group_service": "AmazonS3", "group_region": "eu-west-1",
                        "group_resourceId": "b-1", "group_tag": "", "value": 30.0}),
                ]),
            );
        }
        (
            200,
            ndjson(&[json!({
                "chargePeriodStart": "2026-05-01 00:00:00",
                "chargePeriodEnd": "2026-05-02 00:00:00",
                "provider": "AWS",
                "service": "AmazonEC2",
                "billedCost": 12.5,
                "effectiveCost": 10.0,
                "billingCurrency": "USD"
            })]),
        )
    })
    .await?;
    let router = mock.router()?;
    let hdrs = owner_headers();

    // 1. AuditLog related-record-names, for a server admin: 200, bad UUID -> 400, missing -> 404
    let (st_al, body_al) = send_json(
        &router,
        Method::GET,
        "/audit-log/33333333-3333-3333-3333-333333333333/related-record-names",
        &server_admin_headers(),
        None,
    )
    .await?;
    assert_eq!(st_al, StatusCode::OK, "audit-log failed: {body_al}");
    let parsed_al: Value = serde_json::from_str(&body_al)?;
    assert_eq!(parsed_al, json!({ "fields": {} }));

    let (st_al_bad, _) = send_json(
        &router,
        Method::GET,
        "/audit-log/not-a-uuid/related-record-names",
        &server_admin_headers(),
        None,
    )
    .await?;
    assert_eq!(st_al_bad, StatusCode::BAD_REQUEST);

    let (st_al_404, _) = send_json(
        &router,
        Method::GET,
        "/audit-log/44444444-4444-4444-4444-444444444444/related-record-names",
        &server_admin_headers(),
        None,
    )
    .await?;
    assert_eq!(st_al_404, StatusCode::NOT_FOUND);

    // 2. CloudCost breakdown by each column and by tag, with the period
    // before; presets, custom range, JSON & CSV, bad dimension -> 400. (By
    // account, environment and app the accounts and platforms are read from
    // Postgres: tests/cloud_cost.rs reads those.)
    for (dim, keys) in [
        ("service", vec!["AmazonEC2", "AmazonS3"]),
        ("region", vec!["us-east-1", "eu-west-1"]),
        ("resource", vec!["i-1", "b-1"]),
        ("tag", vec!["prod"]),
    ] {
        let mut req_body = json!({
            "by": dim,
            "period": "last-30-days",
            "cloudAccountIds": ["55555555-5555-5555-5555-555555555555"],
            "basis": "amortized",
            "currency": "EUR"
        });
        if dim == "tag" {
            req_body["tagKey"] = json!("env");
        }
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/cloud-cost/breakdown",
            &hdrs,
            Some(req_body),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "breakdown {dim} failed: {body}");
        let parsed: Value = serde_json::from_str(&body)?;
        let shares: Vec<&str> = parsed["shares"]
            .as_array()
            .ok_or("shares")?
            .iter()
            .filter_map(|share| share["key"].as_str())
            .collect();
        assert_eq!(shares, keys, "{body}");
        assert_eq!(
            parsed["shares"][0]["previousAmount"],
            json!(120.5),
            "{body}"
        );
        assert_eq!(parsed["previousTotal"], json!(150.5), "{body}");
        if dim == "tag" {
            assert_eq!(
                parsed["rest"],
                json!([{"kind": "without-tag", "name": "Without the tag", "amount": 30.0,
                    "previousAmount": 30.0}])
            );
        }
    }

    // Period presets & custom dates & CSV output
    for period in [
        "this-month",
        "last-month",
        "last-week",
        "month-to-date",
        "mtd",
    ] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/cloud-cost/breakdown",
            &hdrs,
            Some(json!({"by": "service", "period": period, "basis": "net", "currency": "USD"})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{period}: {body}");
    }

    let (st_csv, headers_csv, body_csv) = send_json_with_headers(
        &router,
        Method::POST,
        "/cloud-cost/breakdown",
        &hdrs,
        Some(json!({
            "by": "service",
            "startDate": "2026-04-01T00:00:00Z",
            "endDate": "2026-04-30T00:00:00Z",
            "format": "csv",
            "basis": "billed",
            "currency": "USD"
        })),
    )
    .await?;
    assert_eq!(st_csv, StatusCode::OK);
    assert_eq!(
        body_csv.lines().next(),
        Some("\"service\",\"key\",\"period_start\",\"period_end\",\"previous_period_start\",\"previous_period_end\",\"currency\",\"cost_basis\",\"amount\",\"previous_amount\",\"change_percent\"")
    );
    assert!(body_csv.contains("\"AmazonEC2\",\"AmazonEC2\",\"2026-04-01\",\"2026-04-30\",\"2026-03-01\",\"2026-03-31\",\"USD\",\"billed\",\"120.5\",\"120.5\",\"0\""), "{body_csv}");
    assert_eq!(
        headers_csv.get("content-disposition").and_then(|v| v.to_str().ok()),
        Some("attachment; filename=\"cloud-costs-by-service-billed-2026-04-01-to-2026-04-30.csv\"; filename*=UTF-8''cloud-costs-by-service-billed-2026-04-01-to-2026-04-30.csv")
    );

    let (st_bad_dim, _) = send_json(
        &router,
        Method::POST,
        "/cloud-cost/breakdown",
        &hdrs,
        Some(json!({"by": "invalid_dim", "period": "last-30-days"})),
    )
    .await?;
    assert_eq!(st_bad_dim, StatusCode::BAD_REQUEST);

    // 3. A FOCUS export covers a quarter at most (tests/cloud_cost.rs reads
    // one from ClickHouse).
    let (st_exp, body_exp) = send_json(
        &router,
        Method::POST,
        "/cloud-cost/export",
        &hdrs,
        Some(json!({
            "startDate": "2026-01-01T00:00:00Z",
            "endDate": "2026-05-02T00:00:00Z"
        })),
    )
    .await?;
    assert_eq!(st_exp, StatusCode::BAD_REQUEST, "{body_exp}");
    assert_eq!(
        serde_json::from_str::<Value>(&body_exp)?["error"],
        "A FOCUS export covers at most 93 days. Export a month or a quarter at a time."
    );

    // Additional validation & edge cases across base_api (GET aggregate, sort/groupBy/interval/timezone, create bad payload, AuditLog update/delete, CloudCost validation errors)
    let (st_get_agg, _) = send_json(&router, Method::GET, "/logs/aggregate", &hdrs, None).await?;
    assert_eq!(st_get_agg, StatusCode::BAD_REQUEST);

    let (st_sort, _) = send_json(
        &router,
        Method::POST,
        "/logs/get-list",
        &hdrs,
        Some(json!({
            "query": {},
            "sort": {"time": "ASC", "severityNumber": "Descending"},
            "groupBy": {"severityText": true},
            "limit": 10
        })),
    )
    .await?;
    assert_eq!(st_sort, StatusCode::OK);

    let (st_bad_sort, _) = send_json(
        &router,
        Method::POST,
        "/logs/get-list",
        &hdrs,
        Some(json!({"sort": {"time": "SIDEWAYS"}})),
    )
    .await?;
    assert_eq!(st_bad_sort, StatusCode::BAD_REQUEST);

    let (st_full_agg, _) = send_json(
        &router,
        Method::POST,
        "/metrics/aggregate",
        &hdrs,
        Some(json!({
            "aggregateBy": {
                "query": {},
                "startTimestamp": "2026-05-01T10:00:00Z",
                "endTimestamp": "2026-05-01T11:00:00Z",
                "aggregationType": "P95",
                "aggregateColumnName": "value",
                "aggregationTimestampColumnName": "time",
                "aggregationInterval": "FiveMinutes",
                "timezone": "America/New_York",
                "groupBy": {"name": true},
                "groupByAttributeKeys": ["http.method"],
                "includeSampleAttributes": true,
                "sort": {"time": "DESC"},
                "limit": 50,
                "skip": 0
            }
        })),
    )
    .await?;
    assert_eq!(st_full_agg, StatusCode::OK);

    let (st_cnt_gb, _) = send_json(
        &router,
        Method::POST,
        "/logs/count",
        &hdrs,
        Some(json!({"query": {}, "groupBy": {"severityText": true}})),
    )
    .await?;
    assert_eq!(st_cnt_gb, StatusCode::OK);

    // Create missing `data` or non-object -> 400
    let (st_cr_bad, _) =
        send_json(&router, Method::POST, "/logs", &hdrs, Some(json!("nope"))).await?;
    assert_eq!(st_cr_bad, StatusCode::BAD_REQUEST);

    // AuditLogV2 (non-owned-through) update & delete: nobody may (its update
    // and delete lists are empty), so an owner is refused and only a master
    // admin gets through.
    let master_admin = [
        ("tenantid", TEST_TENANT_ID),
        ("x-ou-user-id", "33333333-3333-3333-3333-333333333333"),
        ("x-ou-is-master-admin", "true"),
    ];
    for (headers, expected) in [
        (&hdrs[..], StatusCode::UNPROCESSABLE_ENTITY),
        (&master_admin[..], StatusCode::OK),
    ] {
        let (st_au_upd, _) = send_json(
            &router,
            Method::PUT,
            "/audit-log/33333333-3333-3333-3333-333333333333",
            headers,
            Some(json!({"data": {"resourceName": "Renamed"}})),
        )
        .await?;
        assert_eq!(st_au_upd, expected);
        let (st_au_del, _) = send_json(
            &router,
            Method::DELETE,
            "/audit-log/33333333-3333-3333-3333-333333333333",
            headers,
            None,
        )
        .await?;
        assert_eq!(st_au_del, expected);
    }

    // CloudCost validation errors: tag without tagKey, bad cloudAccountIds UUID, reversed dates, bad period, >400d export
    for bad_payload in [
        json!({"by": "tag", "period": "last-30-days"}),
        json!({"by": "service", "period": "last-30-days", "cloudAccountIds": ["not-uuid"]}),
        json!({"by": "service", "startDate": "2026-05-10T00:00:00Z", "endDate": "2026-05-01T00:00:00Z"}),
        json!({"by": "service", "startDate": "bad-date", "endDate": "2026-05-01T00:00:00Z"}),
        json!({"by": "service", "period": "bad-period"}),
    ] {
        let (st, _) = send_json(
            &router,
            Method::POST,
            "/cloud-cost/breakdown",
            &hdrs,
            Some(bad_payload),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    let (st_exp_bad, _) = send_json(
        &router,
        Method::POST,
        "/cloud-cost/export",
        &hdrs,
        Some(json!({"startDate": "2026-05-10T00:00:00Z", "endDate": "2026-05-01T00:00:00Z"})),
    )
    .await?;
    assert_eq!(st_exp_bad, StatusCode::BAD_REQUEST);

    // Aggregate validation error paths + all AggregationType & AggregationInterval strings
    for bad_agg in [
        json!({"aggregateBy": {}}),
        json!({"aggregateBy": {"startTimestamp": "2026-05-01T10:00:00Z"}}),
        json!({"aggregateBy": {"startTimestamp": "2026-05-01T10:00:00Z", "endTimestamp": "2026-05-01T11:00:00Z", "aggregationType": "Bogus"}}),
        json!({"aggregateBy": {"startTimestamp": "2026-05-01T10:00:00Z", "endTimestamp": "2026-05-01T11:00:00Z", "aggregationType": "Sum", "aggregateColumnName": "value", "aggregationTimestampColumnName": "time", "aggregationInterval": "BogusInterval"}}),
        json!({"aggregateBy": {"startTimestamp": "2026-05-01T10:00:00Z", "endTimestamp": "2026-05-01T11:00:00Z", "aggregationType": "Sum", "aggregateColumnName": "value", "aggregationTimestampColumnName": "time", "topK": "not-an-obj"}}),
    ] {
        let (st, _) = send_json(
            &router,
            Method::POST,
            "/metrics/aggregate",
            &hdrs,
            Some(bad_agg),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // CloudCost missing startDate or missing endDate
    for bad_cc in [
        json!({"by": "service", "startDate": "2026-05-01T00:00:00Z"}),
        json!({"by": "service", "endDate": "2026-05-01T00:00:00Z"}),
    ] {
        let (st, _) = send_json(
            &router,
            Method::POST,
            "/cloud-cost/breakdown",
            &hdrs,
            Some(bad_cc),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // Create item denied by writable_resource_ids -> 422; update with non-object body -> 400
    let restricted_writer = [
        ("tenantid", TEST_TENANT_ID),
        ("x-ou-user-id", "u-rw"),
        ("x-ou-permissions", "ProjectOwner"),
        ("x-ou-writable-ids", "svc-allowed"),
    ];
    let (st_cr_422, _) = send_json(
        &router,
        Method::POST,
        "/logs",
        &restricted_writer,
        Some(json!({"data": smallest_row("/logs", json!({"primaryEntityId": "svc-forbidden"}))})),
    )
    .await?;
    assert_eq!(st_cr_422, StatusCode::UNPROCESSABLE_ENTITY);

    let (st_upd_bad, _) = send_json(
        &router,
        Method::PUT,
        "/logs/log-1",
        &hdrs,
        Some(json!("not-an-obj")),
    )
    .await?;
    assert_eq!(st_upd_bad, StatusCode::BAD_REQUEST);

    // rows_to_csv with null, bool, array values
    let csv_extra = rows_to_csv(
        &["a".into(), "b".into(), "c".into(), "d".into()],
        &[json!({"a": null, "b": true, "c": [1, 2], "d": 3.5})],
    );
    assert!(csv_extra.contains(",true,"));

    // Stringified numeric value & group columns in aggregate response formatting + AuditLog with no resourceId
    mock.set_responder(|req| {
        if req.contains("GROUP BY") {
            return (
                200,
                ndjson(&[json!({
                    "value": "42.5",
                    "time": "2026-05-01 10:00:00",
                    "name": "http.dur",
                    "attributes": {"http.method": "GET"},
                    "__total_groups": "5"
                })]),
            );
        }
        (
            200,
            ndjson(&[json!({"_id": "33333333-3333-3333-3333-333333333333"})]),
        )
    });
    let (st_str_agg, body_str_agg) = send_json(
        &router,
        Method::POST,
        "/metrics/aggregate",
        &hdrs,
        Some(json!({
            "aggregateBy": {
                "query": {},
                "startTimestamp": "2026-05-01T10:00:00Z",
                "endTimestamp": "2026-05-01T11:00:00Z",
                "aggregationType": "Avg",
                "aggregateColumnName": "value",
                "aggregationTimestampColumnName": "time",
                "groupBy": {"name": true},
                "groupByAttributeKeys": ["http.method"],
                "topK": {"count": 10, "rankBy": "avg"},
                "limit": 0
            }
        })),
    )
    .await?;
    assert_eq!(st_str_agg, StatusCode::OK, "str agg failed: {body_str_agg}");
    let parsed_str: Value = serde_json::from_str(&body_str_agg)?;
    assert_eq!(parsed_str["data"][0]["value"], json!(42.5));
    assert_eq!(parsed_str["data"][0]["name"], json!("http.dur"));
    assert_eq!(parsed_str["totalGroups"], json!(5));

    // All remaining AggregationInterval & AggregationType string variants via POST /metrics/aggregate
    for (agg_ty, iv) in [
        ("Max", "Minute"),
        ("Min", "FifteenMinutes"),
        ("Count", "ThirtyMinutes"),
        ("P50", "Hour"),
        ("P75", "Day"),
        ("P90", "Week"),
        ("P99", "Month"),
        ("Sum", "Year"),
        ("Avg", "Total"),
    ] {
        let (st, _) = send_json(
            &router,
            Method::POST,
            "/metrics/aggregate",
            &hdrs,
            Some(json!({
                "aggregateBy": {
                    "query": {},
                    "startTimestamp": "2026-05-01T10:00:00Z",
                    "endTimestamp": "2026-05-01T11:00:00Z",
                    "aggregationType": agg_ty,
                    "aggregateColumnName": "value",
                    "aggregationTimestampColumnName": "time",
                    "aggregationInterval": iv
                }
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
    }

    Ok(())
}

/// A list, count or aggregate of exception occurrences reads those that
/// repeat none, as Node's `ExceptionInstanceService` reads them. One that
/// asks by `duplicateOf` reads the repeats it names, and an occurrence read
/// by its `_id` is read whether it repeats another or not.
#[tokio::test]
async fn exception_occurrences_are_counted_once_as_node_counts_them(
) -> Result<(), Box<dyn std::error::Error>> {
    const OCCURRENCE: &str = "33333333-3333-3333-3333-333333333333";
    const FIRST: &str = "44444444-4444-4444-4444-444444444444";
    let mock = MockClickHouse::start(|req| {
        if req.contains("SELECT count()") {
            return (200, ndjson(&[json!({"__count": "1"})]));
        }
        (
            200,
            ndjson(&[json!({"_id": OCCURRENCE, "value": 1, "time": "2026-05-01 10:00:00"})]),
        )
    })
    .await?;
    let router = mock.router()?;
    let hdrs = owner_headers();
    let sent = || inlined_statement(&mock.last_request().unwrap_or_default());
    let aggregate = |query: Value| {
        json!({"aggregateBy": {
            "query": query,
            "startTimestamp": "2026-05-01T10:00:00Z",
            "endTimestamp": "2026-05-01T11:00:00Z",
            "aggregationType": "Count",
            "aggregateColumnName": "_id",
            "aggregationTimestampColumnName": "time"
        }})
    };

    for (path, body) in [
        (
            "/exceptions/get-list",
            json!({"query": {"message": "boom"}}),
        ),
        ("/exceptions/count", json!({"query": {"message": "boom"}})),
        (
            "/exceptions/aggregate",
            aggregate(json!({"message": "boom"})),
        ),
    ] {
        let (status, answer) = send_json(&router, Method::POST, path, &hdrs, Some(body)).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        assert!(sent().contains("duplicateOf = ''"), "{path}: {}", sent());
    }

    // The repeats of one occurrence, asked for by name.
    for (path, body) in [
        (
            "/exceptions/get-list",
            json!({"query": {"duplicateOf": FIRST}}),
        ),
        (
            "/exceptions/count",
            json!({"query": {"duplicateOf": FIRST}}),
        ),
        (
            "/exceptions/aggregate",
            aggregate(json!({"duplicateOf": FIRST})),
        ),
    ] {
        let (status, answer) = send_json(&router, Method::POST, path, &hdrs, Some(body)).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        let statement = sent();
        assert!(
            statement.contains(&format!("duplicateOf = '{FIRST}'")),
            "{path}: {statement}"
        );
        assert!(
            !statement.contains("duplicateOf = ''"),
            "{path}: {statement}"
        );
    }

    // An occurrence read by its id, as an item or in a list.
    let (status, answer) = send_json(
        &router,
        Method::GET,
        &format!("/exceptions/{OCCURRENCE}/get-item"),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(!sent().contains("duplicateOf = "), "{}", sent());
    let (status, answer) = send_json(
        &router,
        Method::POST,
        "/exceptions/get-list",
        &hdrs,
        Some(json!({"query": {"_id": OCCURRENCE}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(!sent().contains("duplicateOf = "), "{}", sent());

    // Every other model is read as it was.
    let (status, answer) = send_json(
        &router,
        Method::POST,
        "/logs/get-list",
        &hdrs,
        Some(json!({"query": {}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(!sent().contains("duplicateOf = "), "{}", sent());
    Ok(())
}

/// Audit log entries are served to project members with `ReadAuditLog`, held
/// to their own read of each entry's audited record (`AuditLogReadAccess`, #14249):
/// owners see Monitor entries in full, `ReadAuditLog`-only callers have Monitor
/// names and change values hidden, anonymous callers get 401, and callers
/// without audit-log read permission get 422 with Node's permission refusal words.
#[tokio::test]
async fn audit_log_entries_are_served_to_project_members_held_to_their_record_reads(
) -> Result<(), Box<dyn std::error::Error>> {
    const ENTRY: &str = "33333333-3333-3333-3333-333333333333";
    let mock = MockClickHouse::start(|req| {
        if req.contains("SELECT count()") {
            return (200, ndjson(&[json!({"__count": "1"})]));
        }
        (
            200,
            ndjson(&[json!({
                "_id": ENTRY,
                "projectId": TEST_TENANT_ID,
                "resourceType": "Monitor",
                "resourceId": "44444444-4444-4444-4444-444444444444",
                "resourceName": "Prod API",
                "changes": "[{\"field\":\"name\",\"oldValue\":\"Old API\",\"newValue\":\"Prod API\"}]",
                "value": 1,
                "createdAt": "2026-05-01 10:00:00"
            })]),
        )
    })
    .await?;
    let router = mock.router()?;
    let aggregate = json!({"aggregateBy": {
        "query": {},
        "startTimestamp": "2026-05-01T10:00:00Z",
        "endTimestamp": "2026-05-01T11:00:00Z",
        "aggregationType": "Count",
        "aggregateColumnName": "_id",
        "aggregationTimestampColumnName": "createdAt"
    }});
    let reads = [
        (
            Method::POST,
            "/audit-log/get-list".to_string(),
            Some(json!({"query": {}})),
        ),
        (
            Method::POST,
            "/audit-log/count".to_string(),
            Some(json!({"query": {}})),
        ),
        (
            Method::POST,
            "/audit-log/aggregate".to_string(),
            Some(aggregate),
        ),
        (Method::GET, "/audit-log/get-list".to_string(), None),
        (Method::GET, format!("/audit-log/{ENTRY}/get-item"), None),
        (
            Method::POST,
            format!("/audit-log/{ENTRY}/get-item"),
            Some(json!({})),
        ),
        (
            Method::GET,
            format!("/audit-log/{ENTRY}/related-record-names"),
            None,
        ),
    ];
    let auditor = [
        ("tenantid", TEST_TENANT_ID),
        ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
        ("x-ou-permissions", "ReadAuditLog"),
    ];
    let member = [
        ("tenantid", TEST_TENANT_ID),
        ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
        ("x-ou-permissions", "ReadLog"),
    ];
    let root = [("tenantid", TEST_TENANT_ID), ("x-ou-is-root", "1")];

    for (method, path, body) in &reads {
        // Project Owner and ReadAuditLog-only auditor are both served (200 OK).
        for readers in [&owner_headers()[..], &auditor[..]] {
            let (status, answer) =
                send_json(&router, method.clone(), path, readers, body.clone()).await?;
            assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        }

        // Anonymous gets 401; non-audit member gets 422 with permission titles.
        let (status, answer) = send_json(
            &router,
            method.clone(),
            path,
            &[("tenantid", TEST_TENANT_ID)],
            body.clone(),
        )
        .await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}: {answer}");
        let (status, answer) =
            send_json(&router, method.clone(), path, &member, body.clone()).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}: {answer}");
        assert!(
            answer.contains("You do not have permission to read audit logs."),
            "{path}: {answer}"
        );
        assert!(answer.contains("Read Audit Log"), "{path}: {answer}");

        for readers in [&server_admin_headers()[..], &root[..]] {
            let (status, answer) =
                send_json(&router, method.clone(), path, readers, body.clone()).await?;
            assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        }
        mock.requests.lock().clear();
    }

    // Verify redaction difference on get-item: Owner sees Monitor name/changes;
    // ReadAuditLog-only auditor sees [HIDDEN] and valueHidden: true.
    let (st_o, body_o) = send_json(
        &router,
        Method::GET,
        &format!("/audit-log/{ENTRY}/get-item"),
        &owner_headers(),
        None,
    )
    .await?;
    assert_eq!(st_o, StatusCode::OK, "{body_o}");
    let owner_item: Value = serde_json::from_str(&body_o)?;
    assert_eq!(owner_item["resourceName"], json!("Prod API"));
    assert_eq!(owner_item["changes"][0]["newValue"], json!("Prod API"));

    let (st_a, body_a) = send_json(
        &router,
        Method::GET,
        &format!("/audit-log/{ENTRY}/get-item"),
        &auditor,
        None,
    )
    .await?;
    assert_eq!(st_a, StatusCode::OK, "{body_a}");
    let auditor_item: Value = serde_json::from_str(&body_a)?;
    assert_eq!(auditor_item["resourceName"], json!(AUDIT_LOG_HIDDEN_VALUE));
    assert_eq!(auditor_item["changes"][0]["field"], json!("name"));
    assert_eq!(auditor_item["changes"][0]["valueHidden"], json!(true));
    assert_eq!(
        auditor_item["changes"][0]["oldValue"],
        json!(AUDIT_LOG_HIDDEN_VALUE)
    );
    assert_eq!(
        auditor_item["changes"][0]["newValue"],
        json!(AUDIT_LOG_HIDDEN_VALUE)
    );
    Ok(())
}

/// Regression test for CRITICAL #5: `POST /cloud-cost/breakdown` with `by = "tag"`
/// must bind `tagKey` as a parameterized ClickHouse value instead of interpolating
/// raw SQL, neutralizing backslash and quote-escape SQL injection payloads.
#[tokio::test]
async fn cloud_cost_breakdown_tag_key_is_parameterized() -> Result<(), Box<dyn std::error::Error>> {
    let mock =
        MockClickHouse::start(|_| (200, ndjson(&[json!({"group_tag": "prod", "value": 10.0})])))
            .await?;
    let router = mock.router()?;
    let hdrs = owner_headers();

    for payload in ["env", r"foo\", "foo' OR 1=1--", r"a\' UNION SELECT 1--"] {
        mock.requests.lock().clear();
        let (st, resp) = send_json(
            &router,
            Method::POST,
            "/cloud-cost/breakdown",
            &hdrs,
            Some(json!({
                "by": "tag",
                "tagKey": payload,
                "period": "last-30-days",
                "basis": "billed",
                "currency": "USD"
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "payload {payload:?} failed: {resp}");
        let raw_req = mock.last_request().ok_or("expected ClickHouse request")?;
        let (_, sql_body) = raw_req
            .split_once("\r\n\r\n")
            .ok_or("expected HTTP body containing SQL")?;

        // SQL must NEVER interpolate a single-quoted tag literal or raw payload tokens.
        assert!(
            !sql_body.contains("tags['"),
            "tagKey was interpolated as SQL literal for {payload:?}: {sql_body}"
        );
        assert!(
            !sql_body.contains("OR 1=1") && !sql_body.contains("UNION SELECT"),
            "hostile SQL payload leaked into statement body for {payload:?}: {sql_body}"
        );
        assert!(
            sql_body.contains("SELECT tags[{p0:String}] AS group_tag")
                || sql_body.contains("SELECT tags[unhex({p0:String})] AS group_tag"),
            "expected bound parameter in tags[...] expression for {payload:?}, got: {sql_body}"
        );
    }

    Ok(())
}

/// Regression test for #14437 Finding 2: `POST /metrics/aggregate` must ask ClickHouse whether
/// the metric has distributions (and remember it) before invoking `MetricRollupRouter`,
/// so Histogram/ExponentialHistogram/Summary metrics use distribution-aware aggregation
/// (`sum(sum)/sum(count)`) rather than unweighted `avg(value)`.
#[tokio::test]
async fn metric_aggregate_resolves_and_caches_metric_point_type_for_histograms(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|req| {
        if req.contains("existsFlag") {
            return (200, ndjson(&[json!({ "existsFlag": 1 })]));
        }
        (
            200,
            ndjson(&[json!({
                "value": 0.42,
                "time": "2026-05-01 10:00:00"
            })]),
        )
    })
    .await?;

    let router = mock.router()?;
    let hdrs = owner_headers();

    let (st1, body1) = send_json(
        &router,
        Method::POST,
        "/metrics/aggregate",
        &hdrs,
        Some(json!({
            "aggregateBy": {
                "query": {"name": "http.server.request.duration"},
                "startTimestamp": "2026-05-01T10:00:00Z",
                "endTimestamp": "2026-05-01T11:00:00Z",
                "aggregationType": "Avg",
                "aggregateColumnName": "value",
                "aggregationTimestampColumnName": "time"
            }
        })),
    )
    .await?;
    assert_eq!(
        st1,
        StatusCode::OK,
        "first histogram aggregate failed: {body1}"
    );

    let reqs_first: Vec<String> = mock.requests.lock().clone();
    assert!(
        reqs_first.iter().any(|r| r.contains("existsFlag")),
        "expected metricPointType lookup query before routing, got: {reqs_first:?}"
    );
    let agg_sql = reqs_first
        .iter()
        .find(|r| !r.contains("existsFlag"))
        .ok_or("expected aggregate query")?;
    assert!(
        agg_sql.contains("sum") && agg_sql.contains("count"),
        "expected distribution-aware histogram average (sum/count), got: {agg_sql}"
    );

    // Second request on a different window must reuse cached `metricPointType` (no second lookup!).
    mock.requests.lock().clear();
    let (st2, body2) = send_json(
        &router,
        Method::POST,
        "/metrics/aggregate",
        &hdrs,
        Some(json!({
            "aggregateBy": {
                "query": {"name": "http.server.request.duration"},
                "startTimestamp": "2026-05-01T11:00:00Z",
                "endTimestamp": "2026-05-01T12:00:00Z",
                "aggregationType": "Avg",
                "aggregateColumnName": "value",
                "aggregationTimestampColumnName": "time"
            }
        })),
    )
    .await?;
    assert_eq!(
        st2,
        StatusCode::OK,
        "second histogram aggregate failed: {body2}"
    );
    let reqs_second: Vec<String> = mock.requests.lock().clone();
    assert!(
        !reqs_second.iter().any(|r| r.contains("existsFlag")),
        "expected cached metricPointType lookup hit, got: {reqs_second:?}"
    );
    let agg_sql2 = reqs_second
        .first()
        .ok_or("expected second aggregate query")?;
    assert!(
        agg_sql2.contains("sum") && agg_sql2.contains("count"),
        "expected cached histogram routing on second query, got: {agg_sql2}"
    );

    Ok(())
}

/// A chart's exemplars are looked for among the rows of the host it is filtered to, by the
/// host's indexed key - and among the rows written before there was one - while any other list
/// of metrics is read as it was asked.
#[tokio::test]
async fn a_list_of_a_hosts_exemplars_is_kept_to_the_hosts_rows(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|_| (200, ndjson(&[]))).await?;
    let router = mock.router()?;
    let mut statements = Vec::new();
    for trace in [
        Some(json!({ "_type": "NotEqual", "value": "" })),
        Some(json!("4bf92f3577b34da6a3ce929d0e0e4736")),
        None,
    ] {
        let mut query = json!({
            "name": "system.cpu.utilization",
            "attributes": { "resource.host.name": "web-1" },
        });
        if let Some(trace) = trace {
            query["traceId"] = trace;
        }
        let (status, body) = send_json(
            &router,
            Method::POST,
            "/metrics/get-list?limit=10",
            &owner_headers(),
            Some(json!({ "query": query, "select": { "time": true, "traceId": true } })),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        let sent = mock.requests.lock().pop().ok_or("a statement")?;
        statements.push(inlined_statement(&sent));
    }
    let key = ou_db_ch::rollup::key_for_host(TEST_TENANT_ID, "web-1");
    assert!(
        statements[0].contains("hostEntityKey") && statements[0].contains(&key),
        "{}",
        statements[0]
    );
    for other in &statements[1..] {
        assert!(!other.contains("hostEntityKey"), "{other}");
    }
    Ok(())
}
