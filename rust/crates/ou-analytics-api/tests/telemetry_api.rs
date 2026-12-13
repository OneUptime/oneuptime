mod common;

use axum::http::{Method, StatusCode};
use axum::Router;
use common::{
    ndjson, owner_headers, send_json, send_json_with_headers, MockClickHouse, TEST_TENANT_ID,
};
use serde_json::{json, Value};

#[tokio::test]
async fn telemetry_api_all_routes_succeed_with_parameterized_clickhouse_queries(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|req| {
        if req.contains("MISSING_PROFILE") {
            return (200, String::new());
        }
        if req.contains("profileData") {
            return (
                200,
                ndjson(&[json!({
                    "profileId": "prof-1",
                    "profileType": "cpu",
                    "profileData": "H4sIAAAAAAAAA+NIzcnJVyjPL8pJ4QIA4+W2GQsAAAA="
                })]),
            );
        }
        if req.contains("sessionId") && req.contains("hasReplay") {
            return (
                200,
                ndjson(&[json!({"sessionId": "sess-1", "hasReplay": 1})]),
            );
        }
        if req.contains("arrayJoin(attributeKeys)") {
            return (
                200,
                ndjson(&[
                    json!({"attr": "http.method"}),
                    json!({"attr": "service.name"}),
                ]),
            );
        }
        if req.contains("AS val") {
            return (
                200,
                ndjson(&[json!({"val": "GET"}), json!({"val": "POST"})]),
            );
        }
        if req.contains("AS total") || req.contains("AS count") || req.contains("AS cnt") {
            return (
                200,
                ndjson(&[json!({
                    "bucket": "2026-05-01 10:00:00",
                    "timestamp": "2026-05-01 10:00:00",
                    "key": "ERROR",
                    "value": 12.5,
                    "count": 10,
                    "cnt": 10,
                    "total": 100,
                    "matched": 25,
                    "errors": 2,
                    "uniquePeople": 5,
                    "sessions": 3,
                    "sessionCount": 3,
                    "callCount": 20,
                    "errorCount": 1,
                    "avgDurationNs": 1500000.0
                })]),
            );
        }
        (
            200,
            ndjson(&[json!({
                "_id": "item-1",
                "time": "2026-05-01 10:00:00",
                "startTime": "2026-05-01 10:00:00",
                "severityText": "ERROR",
                "body": "db timeout",
                "traceId": "trace-1",
                "spanId": "span-1",
                "sessionId": "sess-1",
                "serviceId": "svc-1",
                "primaryEntityId": "svc-1",
                "name": "GET /checkout",
                "statusCode": 2,
                "durationUnixNano": 2500000,
                "functionName": "handleRequest",
                "fileName": "handler.rs",
                "selfValue": 500,
                "totalValue": 1200,
                "llmConversationId": "conv-1",
                "llmRequestModel": "gpt-4o",
                "llmTotalTokens": 120,
                "llmCost": 0.02,
                "stacktrace": "at handleRequest (handler.rs:42)",
                "frameFunction": "handleRequest",
                "personKey": "user-1",
                "eventName": "checkout_completed",
                "chunkIndex": 0,
                "data": "[]"
            })]),
        )
    })
    .await?;

    let router = mock.router()?;
    let hdrs = owner_headers();
    let window = json!({
        "startTime": "2026-05-01T10:00:00Z",
        "endTime": "2026-05-01T11:00:00Z"
    });

    // 1. Attributes & Hashed Address Search (14 routes)
    for path in [
        "/telemetry/logs/get-attributes",
        "/telemetry/metrics/get-attributes",
        "/telemetry/traces/get-attributes",
        "/telemetry/exceptions/get-attributes",
        "/telemetry/security-events/get-attributes",
        "/telemetry/profiles/get-attributes",
    ] {
        let (st, body) =
            send_json(&router, Method::POST, path, &hdrs, Some(window.clone())).await?;
        assert_eq!(st, StatusCode::OK, "{path} failed: {body}");
    }
    for path in [
        "/telemetry/logs/get-attribute-values",
        "/telemetry/metrics/get-attribute-values",
        "/telemetry/traces/get-attribute-values",
        "/telemetry/exceptions/get-attribute-values",
        "/telemetry/security-events/get-attribute-values",
    ] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            path,
            &hdrs,
            Some(json!({
                "startTime": "2026-05-01T10:00:00Z",
                "endTime": "2026-05-01T11:00:00Z",
                "attributeKey": "http.method",
                "search": "G"
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{path} failed: {body}");
    }
    for path in [
        "/telemetry/logs/hashed-address-search",
        "/telemetry/traces/hashed-address-search",
        "/telemetry/exceptions/hashed-address-search",
    ] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            path,
            &hdrs,
            Some(json!({
                "startTime": "2026-05-01T10:00:00Z",
                "endTime": "2026-05-01T11:00:00Z",
                "address": "10.0.0.1"
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{path} failed: {body}");
    }

    // 2. Logs (9 routes)
    for (path, payload) in [
        (
            "/telemetry/logs/histogram",
            json!({"startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z", "groupBy": "severityText", "bucketSizeInMinutes": 5}),
        ),
        (
            "/telemetry/logs/facets",
            json!({"startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z", "facetKeys": ["severityText", "http.method"]}),
        ),
        (
            "/telemetry/logs/analytics",
            json!({"startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z", "aggregation": "count", "groupBy": "severityText"}),
        ),
        ("/telemetry/logs/error-patterns", window.clone()),
        (
            "/telemetry/logs/error-pattern-correlation",
            json!({"startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z", "pattern": "db timeout"}),
        ),
        (
            "/telemetry/logs/export",
            json!({"startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z", "format": "csv", "limit": 50}),
        ),
        (
            "/telemetry/logs/context",
            json!({"time": "2026-05-01T10:00:00Z", "serviceId": "svc-1", "beforeCount": 5, "afterCount": 5}),
        ),
        (
            "/telemetry/logs/drop-filter-estimate",
            json!({"startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z", "severityText": "DEBUG", "bodyContains": "health"}),
        ),
        (
            "/telemetry/logs/monitor-preview",
            json!({"startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z", "severityText": "ERROR", "bodyContains": "timeout"}),
        ),
    ] {
        let (st, body) = send_json(&router, Method::POST, path, &hdrs, Some(payload)).await?;
        assert_eq!(st, StatusCode::OK, "{path} failed: {body}");
    }
    // JSON export format on /telemetry/logs/export too
    let (st_lexp_json, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/export",
        &hdrs,
        Some(json!({"startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z", "format": "json"})),
    )
    .await?;
    assert_eq!(st_lexp_json, StatusCode::OK);

    // 3. Traces (6 routes)
    for (path, payload) in [
        ("/telemetry/traces/histogram", window.clone()),
        ("/telemetry/traces/health", window.clone()),
        (
            "/telemetry/traces/facets",
            json!({"startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z", "facetKeys": ["name", "statusCode"]}),
        ),
        (
            "/telemetry/traces/analytics",
            json!({"startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z", "aggregation": "p95", "measure": "durationUnixNano"}),
        ),
        ("/telemetry/traces/session-count", window.clone()),
        ("/telemetry/traces/monitor-preview", window.clone()),
    ] {
        let (st, body) = send_json(&router, Method::POST, path, &hdrs, Some(payload)).await?;
        assert_eq!(st, StatusCode::OK, "{path} failed: {body}");
    }

    // 4. LLM Observability (6 routes)
    for (path, payload) in [
        ("/telemetry/llm/conversations", window.clone()),
        (
            "/telemetry/llm/conversation",
            json!({"conversationId": "conv-1", "startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z"}),
        ),
        ("/telemetry/llm/answer-stats", window.clone()),
        ("/telemetry/llm/metric-usage", window.clone()),
        ("/telemetry/llm/usage", window.clone()),
        ("/telemetry/llm/setup-check", window.clone()),
    ] {
        let (st, body) = send_json(&router, Method::POST, path, &hdrs, Some(payload)).await?;
        assert_eq!(st, StatusCode::OK, "{path} failed: {body}");
    }

    // 5. Metrics (3 routes)
    for (path, payload) in [
        ("/telemetry/metrics/facets", window.clone()),
        (
            "/telemetry/metrics/has-exemplars",
            json!({"metricName": "http.server.duration", "startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z"}),
        ),
        (
            "/telemetry/metrics/for-trace",
            json!({"traceId": "trace-1", "startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z"}),
        ),
    ] {
        let (st, body) = send_json(&router, Method::POST, path, &hdrs, Some(payload)).await?;
        assert_eq!(st, StatusCode::OK, "{path} failed: {body}");
    }

    // 6. Exceptions (6 routes)
    for (path, payload) in [
        ("/telemetry/exceptions/histogram", window.clone()),
        ("/telemetry/exceptions/facets", window.clone()),
        ("/telemetry/exceptions/session-count", window.clone()),
        (
            "/telemetry/exceptions/resolve-stack-trace",
            json!({"stacktrace": "at fn (app.js:10:5)", "exceptionId": "ex-1"}),
        ),
        ("/telemetry/exceptions/monitor-preview", window.clone()),
        ("/telemetry/exceptions/monitor-preview/list", window.clone()),
    ] {
        let (st, body) = send_json(&router, Method::POST, path, &hdrs, Some(payload)).await?;
        assert_eq!(st, StatusCode::OK, "{path} failed: {body}");
    }

    // 7. Profiles (12 routes incl. GET /{profileId}/pprof 200 & 404)
    for (path, payload) in [
        ("/telemetry/profiles/flamegraph", window.clone()),
        ("/telemetry/profiles/function-list", window.clone()),
        ("/telemetry/profiles/service-hot-spots", window.clone()),
        ("/telemetry/profiles/service-activity", window.clone()),
        (
            "/telemetry/profiles/diff-flamegraph",
            json!({
                "baselineStartTime": "2026-05-01T08:00:00Z",
                "baselineEndTime": "2026-05-01T09:00:00Z",
                "comparisonStartTime": "2026-05-01T10:00:00Z",
                "comparisonEndTime": "2026-05-01T11:00:00Z"
            }),
        ),
        (
            "/telemetry/profiles/function-focus",
            json!({"functionName": "handleRequest", "startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z"}),
        ),
        ("/telemetry/profiles/breakdown", window.clone()),
        (
            "/telemetry/profiles/function-comparison",
            json!({"functionName": "handleRequest", "startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z"}),
        ),
        ("/telemetry/profiles/profile-types", window.clone()),
        ("/telemetry/profiles/monitor-preview", window.clone()),
        (
            "/telemetry/profiles/trace-presence",
            json!({"traceIds": ["trace-1", "trace-2"]}),
        ),
    ] {
        let (st, body) = send_json(&router, Method::POST, path, &hdrs, Some(payload)).await?;
        assert_eq!(st, StatusCode::OK, "{path} failed: {body}");
    }
    let (st_pprof, _) = send_json(
        &router,
        Method::GET,
        "/telemetry/profiles/prof-1/pprof",
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_pprof, StatusCode::OK);
    let (st_pprof_404, _) = send_json(
        &router,
        Method::GET,
        "/telemetry/profiles/MISSING_PROFILE/pprof",
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_pprof_404, StatusCode::NOT_FOUND);

    // 8. RUM Session Replay (12 routes)
    for (path, payload) in [
        ("/telemetry/rum/session-replay/list", window.clone()),
        (
            "/telemetry/rum/session-replay/summaries",
            json!({"sessionIds": ["sess-1"]}),
        ),
        (
            "/telemetry/rum/session-replay/resolve",
            json!({"sessionId": "sess-1"}),
        ),
        ("/telemetry/rum/session-replay/users", window.clone()),
        (
            "/telemetry/rum/session-replay/user-flow",
            json!({"userId": "user-1", "startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z"}),
        ),
        (
            "/telemetry/rum/session-replay/manifest",
            json!({"sessionId": "sess-1"}),
        ),
        (
            "/telemetry/rum/session-replay/chunks",
            json!({"sessionId": "sess-1", "startIndex": 0, "endIndex": 5}),
        ),
        (
            "/telemetry/rum/session-replay/heartbeat",
            json!({"sessionId": "sess-1"}),
        ),
        (
            "/telemetry/rum/session-replay/views",
            json!({"sessionId": "sess-1"}),
        ),
        (
            "/telemetry/rum/session-replay/for-exception",
            json!({"fingerprint": "fp-1", "startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z"}),
        ),
        (
            "/telemetry/rum/session-replay/ingest-status",
            window.clone(),
        ),
        (
            "/telemetry/rum/session-replay/target",
            json!({"sessionId": "sess-1", "timestamp": "2026-05-01T10:05:00Z"}),
        ),
    ] {
        let (st, body) = send_json(&router, Method::POST, path, &hdrs, Some(payload)).await?;
        assert_eq!(st, StatusCode::OK, "{path} failed: {body}");
    }

    // 9. RUM Product Analytics (11 routes)
    for (path, payload) in [
        ("/telemetry/rum/product-analytics/summary", window.clone()),
        ("/telemetry/rum/product-analytics/trend", window.clone()),
        (
            "/telemetry/rum/product-analytics/breakdown",
            json!({"groupBy": "browser", "startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z"}),
        ),
        ("/telemetry/rum/product-analytics/people", window.clone()),
        (
            "/telemetry/rum/product-analytics/person",
            json!({"personKey": "user-1", "startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z"}),
        ),
        (
            "/telemetry/rum/product-analytics/event-names",
            window.clone(),
        ),
        (
            "/telemetry/rum/product-analytics/event-trend",
            json!({"eventName": "checkout_completed", "startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z"}),
        ),
        (
            "/telemetry/rum/product-analytics/event-breakdown",
            json!({"eventName": "checkout_completed", "property": "plan", "startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z"}),
        ),
        (
            "/telemetry/rum/product-analytics/event-properties",
            json!({"eventName": "checkout_completed", "startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z"}),
        ),
        (
            "/telemetry/rum/product-analytics/funnel",
            json!({"steps": ["visit", "add_to_cart", "checkout"], "startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z"}),
        ),
        ("/telemetry/rum/product-analytics/retention", window.clone()),
    ] {
        let (st, body) = send_json(&router, Method::POST, path, &hdrs, Some(payload)).await?;
        assert_eq!(st, StatusCode::OK, "{path} failed: {body}");
    }

    // 10. Topology, Receiving Gaps & Network Traffic (7 routes)
    for (path, payload) in [
        (
            "/telemetry/service-dependency-timeseries",
            json!({
                "callerServiceId": "svc-1",
                "calleeServiceId": "svc-2",
                "startTime": "2026-05-01T10:00:00Z",
                "endTime": "2026-05-01T11:00:00Z"
            }),
        ),
        ("/telemetry/service-operational-status", window.clone()),
        (
            "/receiving-gaps",
            json!({"signal": "logs", "startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-02T10:00:00Z"}),
        ),
        ("/network-traffic/summary", window.clone()),
        (
            "/network-traffic/find-address",
            json!({"address": "10.0.0.1", "startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z"}),
        ),
        ("/network-traffic/usage-summary", window.clone()),
        ("/network-traffic/usage-list", window.clone()),
    ] {
        let (st, body) = send_json(&router, Method::POST, path, &hdrs, Some(payload)).await?;
        assert_eq!(st, StatusCode::OK, "{path} failed: {body}");
    }

    // Validation & scope edge cases
    let (st_missing_key, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/get-attribute-values",
        &hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_missing_key, StatusCode::BAD_REQUEST);

    let (st_missing_addr, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/hashed-address-search",
        &hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_missing_addr, StatusCode::BAD_REQUEST);

    let (st_missing_conv, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/llm/conversation",
        &hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_missing_conv, StatusCode::BAD_REQUEST);

    let (st_missing_trace, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/metrics/for-trace",
        &hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_missing_trace, StatusCode::BAD_REQUEST);

    let (st_missing_caller, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/service-dependency-timeseries",
        &hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_missing_caller, StatusCode::BAD_REQUEST);

    let (st_missing_sess, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/manifest",
        &hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_missing_sess, StatusCode::BAD_REQUEST);

    let (st_bad_gaps, _) = send_json(
        &router,
        Method::POST,
        "/receiving-gaps",
        &hdrs,
        Some(json!({"startTime": "2024-01-01T00:00:00Z", "endTime": "2026-05-01T00:00:00Z"})),
    )
    .await?;
    assert_eq!(st_bad_gaps, StatusCode::BAD_REQUEST);

    // Out-of-scope service on /telemetry/service-dependency-timeseries returns 422 NotAuthorized
    let scoped_hdrs = [
        ("tenantid", common::TEST_TENANT_ID),
        ("x-ou-user-id", "u-scoped"),
        ("x-ou-permissions", "ProjectMember"),
        ("x-ou-readable-ids", "svc-1"),
    ];
    let (st_dep_oob, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/service-dependency-timeseries",
        &scoped_hdrs,
        Some(json!({
            "callerServiceId": "svc-1",
            "calleeServiceId": "svc-secret",
            "startTime": "2026-05-01T10:00:00Z",
            "endTime": "2026-05-01T11:00:00Z"
        })),
    )
    .await?;
    assert_eq!(st_dep_oob, StatusCode::UNPROCESSABLE_ENTITY);

    // Extra coverage: all analytics aggregations (avg/sum/min/max/p50/p95/p99), service-operational-status with serviceIds, receiving-gaps reversed window, rum-pa breakdown variants
    for agg in ["avg", "sum", "min", "max", "p50", "p99"] {
        let (st, _) = send_json(
            &router,
            Method::POST,
            "/telemetry/traces/analytics",
            &hdrs,
            Some(json!({
                "startTime": "2026-05-01T10:00:00Z",
                "endTime": "2026-05-01T11:00:00Z",
                "aggregation": agg,
                "measure": "durationUnixNano"
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
    }
    let (st_sos, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/service-operational-status",
        &hdrs,
        Some(json!({
            "startTime": "2026-05-01T10:00:00Z",
            "endTime": "2026-05-01T11:00:00Z",
            "serviceIds": ["svc-1", "svc-2"]
        })),
    )
    .await?;
    assert_eq!(st_sos, StatusCode::OK);

    let (st_gaps_rev, _) = send_json(
        &router,
        Method::POST,
        "/receiving-gaps",
        &hdrs,
        Some(json!({
            "startTime": "2026-05-02T10:00:00Z",
            "endTime": "2026-05-01T10:00:00Z"
        })),
    )
    .await?;
    assert_eq!(st_gaps_rev, StatusCode::BAD_REQUEST);

    for by in ["os", "country", "device", "url", "referrer"] {
        let (st, _) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/product-analytics/breakdown",
            &hdrs,
            Some(json!({
                "groupBy": by,
                "startTime": "2026-05-01T10:00:00Z",
                "endTime": "2026-05-01T11:00:00Z"
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
    }

    Ok(())
}

#[tokio::test]
async fn a_telemetry_read_that_names_no_project_is_refused_as_node_refuses_it(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    let path = "/telemetry/logs/histogram";
    let refusal = |body: &str| -> Result<Value, serde_json::Error> {
        Ok(serde_json::from_str::<Value>(body)?["message"].clone())
    };

    // A master admin passes Node's guard, and the handler refuses.
    for admin in [("x-ou-is-master-admin", "true"), ("x-ou-is-root", "1")] {
        let (status, body) =
            send_json(&router, Method::POST, path, &[admin], Some(json!({}))).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(refusal(&body)?, "Invalid Project ID");
    }

    // Anyone else signed in, across projects or in none, is refused by the guard.
    let member = [
        ("x-ou-user-id", "u-1"),
        ("x-ou-permissions", "ProjectOwner"),
    ];
    let across = [
        ("x-ou-user-id", "u-1"),
        ("x-ou-permissions", "ProjectOwner"),
        ("is-multi-tenant-query", "true"),
        ("x-ou-projects", TEST_TENANT_ID),
    ];
    for headers in [&member[..], &across[..]] {
        let (status, body) =
            send_json(&router, Method::POST, path, headers, Some(json!({}))).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(
            refusal(&body)?,
            "Project ID is required to access this resource."
        );
    }

    // The anonymous are asked who they are first, in Node's words.
    let (status, body) = send_json(&router, Method::POST, path, &[], Some(json!({}))).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        refusal(&body)?,
        "Authentication required. Please sign in to access this resource."
    );
    let (status, body) = send_json(
        &router,
        Method::POST,
        "/logs/get-list",
        &[project_only()],
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // A BaseAnalyticsAPI route has no guard: the analytics database asks,
    // in its own words, and Node's next(err) answers in "error".
    assert_eq!(
        serde_json::from_str::<Value>(&body)?,
        json!({ "error": "Authenticated user or a valid API key is needed to read record of Log." })
    );
    assert_eq!(mock.request_count(), 0);
    Ok(())
}

#[tokio::test]
async fn a_telemetry_read_without_the_signals_permission_is_refused_in_nodes_words(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    let user = ("x-ou-user-id", "u-1");
    let project = ("tenantid", TEST_TENANT_ID);
    for (headers, message) in [
        (
            vec![project, user],
            "You do not have permission to access this project.",
        ),
        (
            vec![project, user, ("x-ou-permissions", "ReadIncident")],
            "You do not have the required permission to perform this action.",
        ),
        (
            vec![
                project,
                user,
                ("x-ou-permissions", "ProjectOwner"),
                ("x-ou-blocked-permissions", "ProjectOwner"),
            ],
            "You do not have the required permission to perform this action.",
        ),
    ] {
        let (status, body) = send_json(
            &router,
            Method::POST,
            "/telemetry/traces/histogram",
            &headers,
            Some(json!({})),
        )
        .await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(serde_json::from_str::<Value>(&body)?["message"], message);
    }
    assert_eq!(mock.request_count(), 0);
    Ok(())
}

/// A project owner's read of `path`, its answer as JSON (or as text).
async fn read(
    router: &Router,
    path: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let (status, text) =
        send_json(router, Method::POST, path, &owner_headers(), Some(body)).await?;
    Ok((
        status,
        serde_json::from_str(&text).unwrap_or(Value::String(text)),
    ))
}

#[tokio::test]
async fn telemetry_reads_take_what_their_bodies_and_rows_hold(
) -> Result<(), Box<dyn std::error::Error>> {
    // ClickHouse quotes 64-bit counts in JSON.
    let mock = MockClickHouse::start(|_| {
        (
            200,
            ndjson(&[json!({"count": "7", "sessionCount": "3", "spanCount": "2"})]),
        )
    })
    .await?;
    let router = mock.router()?;
    let sent = || mock.last_request().unwrap_or_default();

    assert_eq!(
        read(&router, "/telemetry/logs/monitor-preview", json!({})).await?,
        (StatusCode::OK, json!({"count": 7, "matched": true}))
    );
    assert_eq!(
        read(&router, "/telemetry/traces/session-count", json!({})).await?,
        (StatusCode::OK, json!({"sessionCount": 3}))
    );
    let (status, setup) = read(&router, "/telemetry/llm/setup-check", json!({})).await?;
    assert_eq!(
        (status, &setup["spanCount"], &setup["hasData"]),
        (StatusCode::OK, &json!(2), &json!(true))
    );

    // Each aggregation the analytics read takes; anything else counts.
    for (aggregation, sql) in [
        ("sum", "sum(severityNumber)"),
        ("AVG", "avg(severityNumber)"),
        ("min", "min(severityNumber)"),
        ("max", "max(severityNumber)"),
        ("p95", "quantile(0.95)(severityNumber)"),
        ("p99", "quantile(0.99)(severityNumber)"),
        ("median", "count()"),
    ] {
        let (status, _) = read(
            &router,
            "/telemetry/logs/analytics",
            json!({"aggregationType": aggregation}),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert!(sent().contains(sql), "{aggregation}: {}", sent());
    }

    // Resources named by ObjectID objects, and attribute filters.
    let (status, _) = read(
        &router,
        "/telemetry/logs/histogram",
        json!({
            "serviceIds": [{"_type": "ObjectID", "value": "svc-obj"}, {"value": 5}, ""],
            "attributes": {"http.method": "GET"}
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        sent().contains("svc-obj") && sent().contains("http.method"),
        "{}",
        sent()
    );
    let (status, refused) = read(
        &router,
        "/telemetry/logs/histogram",
        json!({"attributes": {"": "x"}}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(refused["message"], "Invalid attribute key: \"\"");

    // A search narrows only by what it is sent.
    read(
        &router,
        "/telemetry/logs/error-pattern-correlation",
        json!({}),
    )
    .await?;
    assert!(!sent().contains("ILIKE"), "{}", sent());
    read(
        &router,
        "/network-traffic/find-address",
        json!({"query": " 10.0 "}),
    )
    .await?;
    assert!(sent().contains("sourceIp ILIKE"), "{}", sent());
    read(
        &router,
        "/telemetry/rum/session-replay/for-exception",
        json!({}),
    )
    .await?;
    assert!(!sent().contains("fingerprint ="), "{}", sent());
    read(
        &router,
        "/telemetry/rum/session-replay/target",
        json!({"traceId": "trace-9"}),
    )
    .await?;
    assert!(sent().contains("trace-9"), "{}", sent());
    for (by, sql) in [
        ("osName", "SELECT osName AS key"),
        ("nope", "SELECT name AS key"),
        ("bad id", "SELECT name AS key"),
    ] {
        read(
            &router,
            "/telemetry/rum/product-analytics/breakdown",
            json!({"by": by}),
        )
        .await?;
        assert!(sent().contains(sql), "{by}: {}", sent());
    }

    // The log export as CSV.
    let (status, headers, csv) = send_json_with_headers(
        &router,
        Method::POST,
        "/telemetry/logs/export",
        &owner_headers(),
        Some(json!({"format": "csv"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers.get("content-type").and_then(|v| v.to_str().ok()),
        Some("text/csv; charset=utf-8")
    );
    assert!(
        csv.starts_with("_id,time,severityText,body,traceId,spanId,primaryEntityId\n"),
        "{csv}"
    );

    // What a read needs, refused when missing.
    for (path, body, message) in [
        (
            "/telemetry/logs/context",
            json!({}),
            "time is required for log context",
        ),
        (
            "/telemetry/rum/session-replay/manifest",
            json!({"sessionId": ""}),
            "sessionId is required",
        ),
        (
            "/telemetry/rum/session-replay/chunks",
            json!({}),
            "sessionId is required",
        ),
        (
            "/telemetry/rum/session-replay/resolve",
            json!({}),
            "sessionId is required",
        ),
        (
            "/telemetry/rum/product-analytics/person",
            json!({}),
            "personKey is required",
        ),
        (
            "/telemetry/rum/product-analytics/funnel",
            json!({"steps": []}),
            "steps is required for funnel query",
        ),
        (
            "/telemetry/service-dependency-timeseries",
            json!({"callerServiceId": "svc-a"}),
            "calleeServiceId is required",
        ),
    ] {
        let (status, answer) = read(&router, path, body).await?;
        assert_eq!(
            (status, &answer["message"]),
            (StatusCode::BAD_REQUEST, &json!(message)),
            "{path}"
        );
    }

    // A read of nothing asks ClickHouse nothing; a stack trace resolves nothing.
    let asked = mock.request_count();
    assert_eq!(
        read(
            &router,
            "/telemetry/profiles/trace-presence",
            json!({"traceIds": []})
        )
        .await?,
        (StatusCode::OK, json!({"traceIds": []}))
    );
    assert_eq!(
        read(
            &router,
            "/telemetry/rum/session-replay/summaries",
            json!({})
        )
        .await?,
        (StatusCode::OK, json!({"summaries": []}))
    );
    assert_eq!(
        read(
            &router,
            "/telemetry/exceptions/resolve-stack-trace",
            json!({"stackTrace": "at a (x.js:1)\n\n   at b (y.js:2)  "}),
        )
        .await?,
        (
            StatusCode::OK,
            json!({"frames": [
                {"raw": "at a (x.js:1)", "resolved": false},
                {"raw": "at b (y.js:2)", "resolved": false}
            ], "resolved": false})
        )
    );
    assert_eq!(mock.request_count(), asked);

    // An answer of no rows reads as zeros.
    mock.set_responder(|_| (200, String::new()));
    for (path, zeros) in [
        (
            "/telemetry/logs/drop-filter-estimate",
            json!({"matchedCount": 0, "matchedBytes": 0}),
        ),
        (
            "/telemetry/traces/health",
            json!({"totalSpans": 0, "errorSpans": 0}),
        ),
        (
            "/telemetry/llm/answer-stats",
            json!({"totalAnswers": 0, "problemAnswers": 0}),
        ),
        (
            "/telemetry/rum/session-replay/heartbeat",
            json!({"maxChunkIndex": 0}),
        ),
        (
            "/telemetry/rum/session-replay/ingest-status",
            json!({"sessionCount": 0}),
        ),
        (
            "/telemetry/rum/product-analytics/summary",
            json!({"totalEvents": 0, "uniqueSessions": 0, "uniquePeople": 0}),
        ),
        (
            "/telemetry/logs/monitor-preview",
            json!({"count": 0, "matched": false}),
        ),
    ] {
        assert_eq!(
            read(&router, path, json!({})).await?,
            (StatusCode::OK, zeros),
            "{path}"
        );
    }
    Ok(())
}

/// A request naming a project and nobody: a tenant header proves nothing.
fn project_only() -> (&'static str, &'static str) {
    ("tenantid", TEST_TENANT_ID)
}
