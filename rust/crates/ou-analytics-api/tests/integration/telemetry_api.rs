use crate::audit_p0_security::{seed_labeled_project_resources, APP_A};
use crate::common::{
    inlined_statement, ndjson, owner_headers, profile_window, send_json, send_json_with_headers,
    HeaderCallers, MockClickHouse, TEST_TENANT_ID,
};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration as ChronoDuration, SecondsFormat, Utc};
use http_body_util::BodyExt;
use ou_analytics_api::hashed_address::scrub_hash_token_of_ip;
use ou_analytics_api::llm_conversations::{
    build_transcript, normalize_preview_title, read_call_content, read_llm_call_person,
    LlmCallKind, LlmConversationCall, LlmConversationKey, LlmConversationKeyKind,
    LlmTranscriptStepType,
};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::format_clickhouse_datetime;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

#[tokio::test]
async fn telemetry_api_all_routes_succeed_with_parameterized_clickhouse_queries(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|req| {
        if req.contains("MISSING_PROFILE") {
            return (200, String::new());
        }
        if req.contains("ProfileItemV3") {
            return (
                200,
                ndjson(&[json!({
                    "profileId": "prof-1",
                    "profileType": "cpu",
                    "unit": "nanoseconds",
                    "periodType": "cpu",
                    "period": 10000000,
                    "startTime": "2026-05-01 10:00:00.000000000",
                    "durationNano": 1000000000,
                    "primaryEntityId": "svc-1"
                })]),
            );
        }
        let stack = ["handleRequest@handler.rs:42", "main@main.rs:10"];
        if let Some(answer) = profile_window(req, &stack, 500) {
            return answer;
        }
        if req.contains("ProfileSampleItemV3") && req.contains("stacktraceHash") {
            return (
                200,
                ndjson(&[json!({
                    "stacktrace": ["main@main.rs:10", "handleRequest@handler.rs:42"],
                    "stacktraceHash": "",
                    "value": 500,
                    "frameTypes": ["native", "native"],
                    "labels": {"env": "prod"},
                    "projectId": TEST_TENANT_ID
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
                "rumApplicationId": "11111111-1111-1111-1111-111111111111",
                "tabId": "t1",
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
                "payloadEncoding": "identity",
                "payload": "[]",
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

    // 1. Attributes (11 routes)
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
            json!({"startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z", "severityText": "DEBUG", "bodyContains": "health", "filterQuery": "body LIKE 'ready'"}),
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
        (
            "/telemetry/traces/health",
            json!({
                "serviceId": "00000000-0000-0000-0000-000000000001",
                "startTime": "2026-05-01T10:00:00Z",
                "endTime": "2026-05-01T11:00:00Z"
            }),
        ),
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
            json!({"key": "c:conv-1", "startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z"}),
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
            json!({
                "serviceId": "00000000-0000-0000-0000-000000000001",
                "serviceVersion": "1.0.0",
                "frames": [{"functionName": "fn", "fileName": "app.js", "lineNumber": 10, "columnNumber": 5}]
            }),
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
        (
            "/telemetry/profiles/breakdown",
            json!({"startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z", "breakdownBy": "service"}),
        ),
        (
            "/telemetry/profiles/function-comparison",
            json!({
                "beforeStartTime": "2026-05-01T08:00:00Z",
                "beforeEndTime": "2026-05-01T09:00:00Z",
                "afterStartTime": "2026-05-01T10:00:00Z",
                "afterEndTime": "2026-05-01T11:00:00Z"
            }),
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
    let (st_pprof, pprof_hdrs, pprof_body) = send_json_with_headers(
        &router,
        Method::GET,
        "/telemetry/profiles/prof-1/pprof",
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_pprof, StatusCode::OK);
    assert_eq!(
        pprof_hdrs
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("application/x-protobuf")
    );
    assert_eq!(
        pprof_hdrs
            .get(axum::http::header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok()),
        Some("attachment; filename=profile-prof-1.pb.gz")
    );
    assert!(!pprof_body.is_empty());

    let (st_pprof_400, pprof_missing_body) = send_json(
        &router,
        Method::GET,
        "/telemetry/profiles/MISSING_PROFILE/pprof",
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_pprof_400, StatusCode::BAD_REQUEST);
    assert_eq!(
        serde_json::from_str::<Value>(&pprof_missing_body)?["message"],
        "Profile not found"
    );

    // 8. RUM Session Replay (7 routes answered without PostgreSQL)
    let replay_window = json!({
        "rumApplicationId": "00000000-0000-0000-0000-000000000099",
        "startTime": "2026-05-01T10:00:00Z",
        "endTime": "2026-05-01T11:00:00Z",
    });
    for (path, payload) in [
        ("/telemetry/rum/session-replay/list", replay_window.clone()),
        (
            "/telemetry/rum/session-replay/summaries",
            json!({"rumApplicationId": "00000000-0000-0000-0000-000000000099", "sessionIds": ["sess-1"]}),
        ),
        (
            "/telemetry/rum/session-replay/resolve",
            json!({"sessionId": "sess-1"}),
        ),
        ("/telemetry/rum/session-replay/users", replay_window.clone()),
        (
            "/telemetry/rum/session-replay/user-flow",
            replay_window.clone(),
        ),
        (
            "/telemetry/rum/session-replay/chunks",
            json!({"sessionId": "sess-1", "tabId": "t1", "chunkIndexes": [0]}),
        ),
        (
            "/telemetry/rum/session-replay/ingest-status",
            replay_window.clone(),
        ),
    ] {
        let (st, body) = send_json(&router, Method::POST, path, &hdrs, Some(payload)).await?;
        assert_eq!(st, StatusCode::OK, "{path} failed: {body}");
    }
    // The access log is in PostgreSQL: with none, no recording is played.
    let asked = mock.request_count();
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/manifest",
        &hdrs,
        Some(json!({"sessionId": "sess-1"})),
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    // Whose session it is was asked, and nothing of the recording.
    assert_eq!(mock.request_count(), asked + 1);

    // 9. RUM Product Analytics (11 routes — require valid rumApplicationId)
    let pa_app_id = "00000000-0000-0000-0000-000000000099";
    let pa_window = json!({
        "rumApplicationId": pa_app_id,
        "startTime": "2026-05-01T10:00:00Z",
        "endTime": "2026-05-01T11:00:00Z",
    });
    for (path, payload) in [
        (
            "/telemetry/rum/product-analytics/summary",
            pa_window.clone(),
        ),
        ("/telemetry/rum/product-analytics/trend", pa_window.clone()),
        (
            "/telemetry/rum/product-analytics/breakdown",
            json!({"rumApplicationId": pa_app_id, "dimension": "browser", "startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z"}),
        ),
        ("/telemetry/rum/product-analytics/people", pa_window.clone()),
        (
            "/telemetry/rum/product-analytics/person",
            json!({"rumApplicationId": pa_app_id, "personKey": format!("u:{}", "ab".repeat(32)), "startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z"}),
        ),
        (
            "/telemetry/rum/product-analytics/event-names",
            pa_window.clone(),
        ),
        (
            "/telemetry/rum/product-analytics/event-trend",
            json!({"rumApplicationId": pa_app_id, "event": {"kind": "custom", "name": "checkout_completed"}, "startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z"}),
        ),
        (
            "/telemetry/rum/product-analytics/event-breakdown",
            json!({"rumApplicationId": pa_app_id, "event": {"kind": "custom", "name": "checkout_completed"}, "breakdown": {"field": "property", "key": "plan"}, "startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z"}),
        ),
        (
            "/telemetry/rum/product-analytics/event-properties",
            json!({"rumApplicationId": pa_app_id, "event": {"kind": "custom", "name": "checkout_completed"}, "startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z"}),
        ),
        (
            "/telemetry/rum/product-analytics/funnel",
            json!({"rumApplicationId": pa_app_id, "steps": [{"kind": "session"}, {"kind": "page", "name": "/cart"}, {"kind": "custom", "name": "checkout_completed"}], "startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z"}),
        ),
        (
            "/telemetry/rum/product-analytics/retention",
            json!({"rumApplicationId": pa_app_id, "startEvent": {"kind": "session"}, "returnEvent": {"kind": "session"}, "startTime": "2026-05-01T10:00:00Z", "endTime": "2026-05-01T11:00:00Z"}),
        ),
    ] {
        let (st, body) = send_json(&router, Method::POST, path, &hdrs, Some(payload)).await?;
        assert_eq!(st, StatusCode::OK, "{path} failed: {body}");
    }

    // The four Traffic routes read PostgreSQL too: `tests/network_traffic.rs` and
    // `tests/wave4d_telemetry_and_exceptions.rs` ask them on real servers.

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

    let (st_missing_sess, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/manifest",
        &hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st_missing_sess, StatusCode::BAD_REQUEST);

    // Extra coverage: all analytics aggregations (avg/sum/min/max/p50/p95/p99) and rum-pa breakdown variants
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
    for by in ["operatingSystem", "country", "deviceType", "appVersion"] {
        let (st, _) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/product-analytics/breakdown",
            &hdrs,
            Some(json!({
                "rumApplicationId": pa_app_id,
                "dimension": by,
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
            ndjson(&[json!({
                "count": "7",
                "sessions": "3",
                "spans": "5",
                "callsRecently": "2",
                "answersRecently": "1",
                "answersWithContent": "1"
            })]),
        )
    })
    .await?;
    let router = mock.router()?;
    let sent = || mock.last_request().unwrap_or_default();

    let (preview_status, preview_body) =
        read(&router, "/telemetry/logs/monitor-preview", json!({})).await?;
    assert_eq!(preview_status, StatusCode::OK);
    assert!(preview_body["buckets"].is_array(), "{preview_body}");
    assert!(preview_body["windowInSeconds"].as_u64().is_some());
    assert!(preview_body["startTime"].as_str().is_some());
    assert!(preview_body["endTime"].as_str().is_some());
    assert_eq!(
        read(&router, "/telemetry/traces/session-count", json!({})).await?,
        (StatusCode::OK, json!({"sessions": 3, "spans": 5}))
    );
    let (status, setup) = read(&router, "/telemetry/llm/setup-check", json!({})).await?;
    assert_eq!(
        (
            status,
            &setup["apps"]["callsRecently"],
            &setup["apps"]["answersRecently"]
        ),
        (StatusCode::OK, &json!(2), &json!(1))
    );

    // Each aggregation the analytics read takes, of the numbers an attribute holds.
    for (aggregation, sql) in [
        ("sum", "sum(toFloat64OrNull("),
        ("avg", "avg(toFloat64OrNull("),
        ("min", "min(toFloat64OrNull("),
        ("max", "max(toFloat64OrNull("),
        ("p95", "quantile(0.95)(toFloat64OrNull("),
        ("p99", "quantile(0.99)(toFloat64OrNull("),
    ] {
        let (status, _) = read(
            &router,
            "/telemetry/logs/analytics",
            json!({"aggregation": aggregation, "aggregationField": "duration_ms"}),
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
            "serviceIds": [{"_type": "ObjectID", "value": "svc-obj"}, ""],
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
        json!({"serviceIds": [{"value": 5}]}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(refused["message"], "serviceIds must contain only strings.");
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
    let pa_app_id = "00000000-0000-0000-0000-000000000099";
    for (by, sql) in [
        ("operatingSystem", "max(osName) AS paValue"),
        ("browser", "max(browserName) AS paValue"),
        ("country", "max(countryCode) AS paValue"),
    ] {
        read(
            &router,
            "/telemetry/rum/product-analytics/breakdown",
            json!({"rumApplicationId": pa_app_id, "dimension": by}),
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
        csv.starts_with(
            "time,primaryEntityId,severityText,severityNumber,body,traceId,spanId,attributes\n"
        ),
        "{csv}"
    );

    // What a read needs, refused when missing, before anything is asked of ClickHouse.
    let asked_before = mock.request_count();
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
            "sessionIds must be a non-empty array",
        ),
        (
            "/telemetry/rum/session-replay/summaries",
            json!({"sessionIds": ["sess-1"]}),
            "rumApplicationId is required",
        ),
        (
            "/telemetry/rum/session-replay/summaries",
            json!({"rumApplicationId": pa_app_id, "sessionIds": []}),
            "sessionIds must be a non-empty array",
        ),
        (
            "/telemetry/rum/product-analytics/person",
            json!({"rumApplicationId": pa_app_id, "personKey": "user-1"}),
            "personKey must be u: and a 64-character user key, or v: and a 32-character visitor id.",
        ),
        (
            "/telemetry/rum/product-analytics/funnel",
            json!({"rumApplicationId": pa_app_id, "steps": [{"kind": "session"}]}),
            "steps must be a list of 2 to 6 events.",
        ),
        // Figures about every event, or by something else, would look like the answer.
        (
            "/telemetry/rum/product-analytics/event-trend",
            json!({"rumApplicationId": pa_app_id, "event": "checkout"}),
            "event must be an event: a kind (session, page, custom) and, for a page or a custom event, its name.",
        ),
        (
            "/telemetry/rum/product-analytics/event-properties",
            json!({"rumApplicationId": pa_app_id, "event": {"kind": "custom"}}),
            "event must be an event: a kind (session, page, custom) and, for a page or a custom event, its name.",
        ),
        (
            "/telemetry/rum/product-analytics/event-breakdown",
            json!({"rumApplicationId": pa_app_id, "event": {"kind": "session"}, "breakdown": "country"}),
            "breakdown must name a field, and a key for a property or a user property.",
        ),
        (
            "/telemetry/rum/product-analytics/event-names",
            json!({"rumApplicationId": pa_app_id, "kind": "event"}),
            "kind must be one of session, page, custom.",
        ),
        (
            "/telemetry/rum/product-analytics/retention",
            json!({"rumApplicationId": pa_app_id, "startEvent": {"kind": "session"}}),
            "returnEvent must be an event: a kind (session, page, custom) and, for a page or a custom event, its name.",
        ),
        (
            "/telemetry/rum/product-analytics/breakdown",
            json!({"rumApplicationId": pa_app_id}),
            "dimension must be one of deviceType, browser, operatingSystem, country, appVersion, entryPage, page.",
        ),
        (
            "/telemetry/rum/product-analytics/people",
            json!({"rumApplicationId": pa_app_id, "filter": "gone"}),
            "filter must be one of active, new, returning, signed-in, anonymous, dormant, all.",
        ),
        (
            "/telemetry/rum/product-analytics/summary",
            json!({"rumApplicationId": pa_app_id, "dormantAfterDays": 10}),
            "dormantAfterDays must be one of 7, 14, 30, 60, 90.",
        ),
        (
            "/telemetry/rum/product-analytics/trend",
            json!({"rumApplicationId": pa_app_id, "timeZone": "Mars/Base"}),
            "timeZone must be an IANA time zone, such as Europe/Berlin.",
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
    assert_eq!(asked, asked_before);
    assert_eq!(
        read(
            &router,
            "/telemetry/profiles/trace-presence",
            json!({"traceIds": []})
        )
        .await?,
        (StatusCode::OK, json!({"sampleCount": 0, "traceIds": []}))
    );
    assert_eq!(
        read(
            &router,
            "/telemetry/exceptions/resolve-stack-trace",
            json!({
                "serviceId": "00000000-0000-0000-0000-000000000001",
                "serviceVersion": "1.0.0",
                "frames": [
                    {"functionName": "a", "fileName": "x.js", "lineNumber": 1, "columnNumber": 2},
                    {"functionName": "b", "fileName": "y.js", "lineNumber": 2}
                ]
            }),
        )
        .await?,
        (
            StatusCode::OK,
            json!({
                "frames": [
                    {"functionName": "a", "fileName": "x.js", "lineNumber": 1, "columnNumber": 2, "inApp": false, "resolved": false},
                    {"functionName": "b", "fileName": "y.js", "lineNumber": 2, "inApp": false, "resolved": false}
                ],
                "resolvedCount": 0,
                "sourceMapCount": 0,
                "sourceMapsSkippedForSize": 0
            })
        )
    );
    assert_eq!(mock.request_count(), asked);

    // An answer of no rows reads as zeros (matching Node's exact response shapes).
    mock.set_responder(|_| (200, String::new()));
    let (st, drop_est) = read(
        &router,
        "/telemetry/logs/drop-filter-estimate",
        json!({"filterQuery": "severityText = 'Debug'"}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(drop_est["totalLogs"], json!(0));
    assert_eq!(drop_est["matchingLogs"], json!(0));
    assert_eq!(drop_est["estimatedReductionPercent"], json!(0));

    let (st_missing_svc, _) = read(&router, "/telemetry/traces/health", json!({})).await?;
    assert_eq!(st_missing_svc, StatusCode::BAD_REQUEST);
    let (st, trace_health) = read(
        &router,
        "/telemetry/traces/health",
        json!({"serviceId": pa_app_id}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(trace_health["spanCount"], json!(0));
    assert_eq!(trace_health["traceCount"], json!(0));
    assert_eq!(trace_health["logCount"], json!(0));

    let (st, pa_summary) = read(
        &router,
        "/telemetry/rum/product-analytics/summary",
        json!({"rumApplicationId": pa_app_id}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pa_summary["current"]["sessions"], json!(0));
    assert_eq!(pa_summary["current"]["activeUsers"], json!(0));
    assert_eq!(pa_summary["totalUsers"], json!(0));

    let (st, mon_prev) = read(&router, "/telemetry/logs/monitor-preview", json!({})).await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mon_prev["buckets"], json!([]));
    let (answer_stats_status, answer_stats_body) =
        read(&router, "/telemetry/llm/answer-stats", json!({})).await?;
    assert_eq!(answer_stats_status, StatusCode::OK);
    assert_eq!(answer_stats_body["answerCount"], json!(0));
    assert_eq!(answer_stats_body["badAnswerCount"], json!(0));
    assert_eq!(answer_stats_body["badAnswerPercent"], json!(0.0));
    assert!(answer_stats_body["startTime"].is_string());
    assert!(answer_stats_body["endTime"].is_string());
    Ok(())
}

/// A request naming a project and nobody: a tenant header proves nothing.
fn project_only() -> (&'static str, &'static str) {
    ("tenantid", TEST_TENANT_ID)
}

/// One crash, counted once: an exceptions chart, facet, session count and
/// rule preview read the occurrences that repeat none, as Node's
/// `ExceptionAggregationService` and `ExceptionInstanceService` read them.
/// The attribute keys read every occurrence, as Node's do, and no other
/// signal is read so.
#[tokio::test]
async fn exception_reads_count_one_crash_once_as_node_does(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|_| {
        (
            200,
            ndjson(&[json!({"count": "1", "sessionCount": "1", "value": "a"})]),
        )
    })
    .await?;
    let router = mock.router()?;
    let sent = || mock.last_request().unwrap_or_default();

    for path in [
        "/telemetry/exceptions/histogram",
        "/telemetry/exceptions/facets",
        "/telemetry/exceptions/session-count",
        "/telemetry/exceptions/monitor-preview",
        "/telemetry/exceptions/monitor-preview/list",
    ] {
        let (status, answer) = read(&router, path, json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        let raw = sent();
        assert!(
            raw.contains(" AND duplicateOf = ''")
                || crate::common::inlined_statement(&raw).contains(" AND duplicateOf = ''"),
            "{path}: {raw}"
        );
    }
    for path in [
        "/telemetry/exceptions/get-attributes",
        "/telemetry/logs/histogram",
        "/telemetry/traces/session-count",
    ] {
        let (status, answer) = read(&router, path, json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        assert!(!sent().contains("duplicateOf"), "{path}: {}", sent());
    }
    Ok(())
}

/// #15491: a mobile app's Overview (`MobileRumSignalData.ts`, `countInstalls: true`) counts the
/// installs its spans and its crashes happened on as Node's `STORED_APP_INSTALL_SQL` reads them:
/// the resource's `app.installation.id` (OpenTelemetry Android), else its `device.id`
/// (opentelemetry-swift 2.x), both kept `resource.`-prefixed. A `device.id` the span or the
/// exception sets itself names no install.
#[tokio::test]
async fn session_counts_read_the_installs_ingest_keeps_on_spans_and_exceptions(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_ch_db, ch_client) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&["SpanItemV3", "ExceptionItemV3"]).await?
    );

    let app = "33333333-3333-4000-8000-0000000015a1";
    let now = Utc::now();
    let at = |seconds_ago: i64| now - ChronoDuration::seconds(seconds_ago);
    let ch64 = |dt: chrono::DateTime<Utc>| dt.format("%Y-%m-%d %H:%M:%S%.9f").to_string();
    let ch = |dt: chrono::DateTime<Utc>| dt.format("%Y-%m-%d %H:%M:%S").to_string();
    let nanos = |dt: chrono::DateTime<Utc>| dt.timestamp_nanos_opt().unwrap_or(0).max(0) as u64;
    let window = json!({
        "startTime": (now - ChronoDuration::minutes(30)).to_rfc3339_opts(SecondsFormat::Secs, true),
        "endTime": (now + ChronoDuration::minutes(5)).to_rfc3339_opts(SecondsFormat::Secs, true),
    });

    // An Android install's two sessions, an iOS 2.x device, an iOS 3.0 app naming both as one,
    // a span that sets `device.id` itself, and a span of no session and no install.
    let span = |id: &str, seconds_ago: i64, session: &str, attributes: Value| {
        let start = at(seconds_ago);
        json!({
            "_id": id,
            "projectId": TEST_TENANT_ID,
            "primaryEntityId": app,
            "primaryEntityType": "RealUserMonitor",
            "startTime": ch64(start),
            "endTime": ch64(start),
            "startTimeUnixNano": nanos(start),
            "endTimeUnixNano": nanos(start),
            "durationUnixNano": 0,
            "traceId": format!("{id:0>32}"),
            "spanId": format!("{id:0>16}"),
            "sessionId": session,
            "attributes": attributes,
            "events": "[]",
            "links": "[]",
            "name": "AppStart",
            "kind": "SPAN_KIND_INTERNAL",
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": ch(start)
        })
    };
    let spans = [
        span(
            "1",
            600,
            "sess-android-1",
            json!({"resource.app.installation.id": "install-android-1"}),
        ),
        span(
            "2",
            500,
            "sess-android-2",
            json!({"resource.app.installation.id": "install-android-1"}),
        ),
        span(
            "3",
            400,
            "sess-ios-2x",
            json!({"resource.device.id": "idfv-ios-2x"}),
        ),
        span(
            "4",
            300,
            "sess-ios-3",
            json!({
                "resource.app.installation.id": "idfv-ios-3",
                "resource.device.id": "idfv-ios-3"
            }),
        ),
        span(
            "5",
            200,
            "sess-own-device",
            json!({"device.id": "set-by-the-span"}),
        ),
        span("6", 100, "", json!({})),
    ];
    ch_client
        .insert_json_each_row_bytes("SpanItemV3Local", ndjson(&spans).as_bytes())
        .await?;

    // The crashes, as ingest writes them (`withAppInstallationId`): one on the Android install,
    // two on the iOS 2.x device, one whose `device.id` is its own, and a repeat of the first
    // (`duplicateOf`), which is no occurrence of its own.
    let exception = |id: &str, seconds_ago: i64, session: &str, attributes: Value, of: &str| {
        let time = at(seconds_ago);
        json!({
            "_id": id,
            "projectId": TEST_TENANT_ID,
            "primaryEntityId": app,
            "primaryEntityType": "RealUserMonitor",
            "time": ch64(time),
            "timeUnixNano": nanos(time),
            "exceptionType": "java.lang.IllegalStateException",
            "message": "crash",
            "fingerprint": "fp-15491",
            "sessionId": session,
            "escaped": true,
            "duplicateOf": of,
            "attributes": attributes,
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": ch(time)
        })
    };
    let exceptions = [
        exception(
            "ex-android",
            590,
            "sess-android-1",
            json!({"exception.source": "span", "resource.app.installation.id": "install-android-1"}),
            "",
        ),
        exception(
            "ex-ios-a",
            390,
            "sess-ios-2x",
            json!({"exception.source": "log", "resource.device.id": "idfv-ios-2x"}),
            "",
        ),
        exception(
            "ex-ios-b",
            380,
            "sess-ios-2x",
            json!({"exception.source": "log", "resource.device.id": "idfv-ios-2x"}),
            "",
        ),
        exception(
            "ex-own-device",
            190,
            "sess-own-device",
            json!({"exception.source": "span", "device.id": "set-by-the-span"}),
            "",
        ),
        exception(
            "ex-repeat",
            580,
            "sess-android-1",
            json!({"exception.source": "span", "resource.app.installation.id": "install-android-1"}),
            "ex-android",
        ),
    ];
    ch_client
        .insert_json_each_row_bytes("ExceptionItemV3Local", ndjson(&exceptions).as_bytes())
        .await?;

    let state = Arc::new(AnalyticsApiState::new(ch_client, Arc::new(HeaderCallers)));
    let router = analytics_router(state);
    let with_installs = |mut body: Value| {
        body["countInstalls"] = json!(true);
        body
    };

    // Five sessions, six spans, three installs: the Android one, the iOS 2.x device and the
    // iOS 3.0 install (its two keys name the same one).
    assert_eq!(
        read(
            &router,
            "/telemetry/traces/session-count",
            with_installs(window.clone())
        )
        .await?,
        (
            StatusCode::OK,
            json!({"sessions": 5, "spans": 6, "installs": 3})
        )
    );
    // Not asked, not counted.
    assert_eq!(
        read(&router, "/telemetry/traces/session-count", window.clone()).await?,
        (StatusCode::OK, json!({"sessions": 5, "spans": 6}))
    );

    // Four occurrences in three sessions, on two installs; three of them name theirs.
    assert_eq!(
        read(
            &router,
            "/telemetry/exceptions/session-count",
            with_installs(window.clone())
        )
        .await?,
        (
            StatusCode::OK,
            json!({
                "sessions": 3,
                "occurrences": 4,
                "installs": 2,
                "occurrencesWithInstall": 3
            })
        )
    );
    assert_eq!(
        read(&router, "/telemetry/exceptions/session-count", window).await?,
        (StatusCode::OK, json!({"sessions": 3, "occurrences": 4}))
    );
    Ok(())
}

/// The PostgreSQL/Valkey-backed session replay and hashed-address search routes
/// (`#14250`) are mounted and enforce authentication, project scoping, and input
/// validation before touching downstream stores.
#[tokio::test]
async fn session_replay_views_targets_and_hashed_address_searches_enforce_guards_and_validation(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;

    for path in [
        "/telemetry/rum/session-replay/views",
        "/telemetry/rum/session-replay/for-exception",
        "/telemetry/rum/session-replay/target",
        "/telemetry/logs/hashed-address-search",
        "/telemetry/traces/hashed-address-search",
        "/telemetry/exceptions/hashed-address-search",
    ] {
        // Anonymous caller -> 401
        let (st_anon, body_anon) =
            send_json(&router, Method::POST, path, &[], Some(json!({}))).await?;
        assert_eq!(
            st_anon,
            StatusCode::UNAUTHORIZED,
            "{path} anonymous: {body_anon}"
        );

        // Missing project -> 422
        let (st_noproj, body_noproj) = send_json(
            &router,
            Method::POST,
            path,
            &[
                ("x-ou-user-id", "u-1"),
                ("x-ou-permissions", "ProjectOwner"),
            ],
            Some(json!({})),
        )
        .await?;
        assert_eq!(
            st_noproj,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{path} missing project: {body_noproj}"
        );
    }

    // Validated request errors on mounted routes (no 404s)
    let (st_for_exc, body_for_exc) = read(
        &router,
        "/telemetry/rum/session-replay/for-exception",
        json!({}),
    )
    .await?;
    assert_eq!(st_for_exc, StatusCode::BAD_REQUEST, "{body_for_exc}");
    assert_eq!(body_for_exc["message"], "fingerprint is required");

    let (st_target, body_target) =
        read(&router, "/telemetry/rum/session-replay/target", json!({})).await?;
    assert_eq!(st_target, StatusCode::BAD_REQUEST, "{body_target}");
    assert_eq!(body_target["message"], "rumApplicationId is required");

    let (st_hash, body_hash) = read(
        &router,
        "/telemetry/logs/hashed-address-search",
        json!({ "texts": ["no ip here"] }),
    )
    .await?;
    assert_eq!(st_hash, StatusCode::OK, "{body_hash}");
    assert_eq!(body_hash, json!({ "addresses": [] }));

    assert_eq!(mock.request_count(), 0);
    Ok(())
}

/// Comprehensive regression test for #14441: exercises all 9 Session Replay API routes
/// (`list`, `manifest`, `chunks` binary framing, `heartbeat` 15s floor, `user-flow`
/// journeys + cross-tab consecutive dedup, `ingest-status`, `summaries`, `resolve`, `users`).
#[tokio::test]
async fn session_replay_full_endpoints_parity_for_issue_14441(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed_labeled_project_resources(&pool, TEST_TENANT_ID).await?;
    let app_id = APP_A;
    let payload_chunk_0 = r#"[{"type":2,"data":{"node":{"type":0}},"timestamp":1777629600000}]"#;
    let payload_chunk_1 = r#"[{"type":3,"data":{"source":2},"timestamp":1777629605000}]"#;

    let mock = MockClickHouse::start(move |req| {
        if req.contains("SELECT chunkIndex, payload") {
            return (
                200,
                ndjson(&[
                    json!({
                        "chunkIndex": 0,
                        "payload": payload_chunk_0
                    }),
                    json!({
                        "chunkIndex": 1,
                        "payload": payload_chunk_1
                    }),
                ]),
            );
        }
        if req.contains("RumSessionChunkV1") && req.contains("AS latestChunkAt") {
            return (
                200,
                ndjson(&[json!({"latestChunkAt": "2026-05-01 10:05:00"})]),
            );
        }
        if req.contains("RumSessionChunkV1") && req.contains("LIMIT 1 BY tabId, chunkIndex") {
            return (
                200,
                ndjson(&[
                    json!({
                        "tabId": "tab-a",
                        "chunkIndex": 0,
                        "chunkStartOffsetMs": 0,
                        "chunkEndOffsetMs": 5000,
                        "chunkStartUnixMs": 1777629600000i64,
                        "chunkEndUnixMs": 1777629605000i64,
                        "eventCount": 4,
                        "payloadBytes": 64,
                        "hasFullSnapshot": true,
                        "isFinal": false,
                        "errorCount": 0,
                        "url": "https://app.example.com/checkout",
                        "rageClickCount": 0,
                        "deadClickCount": 0,
                        "errorClickCount": 1,
                        "refreshRageCount": 0,
                        "routeCount": 1,
                        "clickCount": 2,
                        "customSignalCount": 0,
                        "customSignalFrustrationCount": 0,
                        "createdAtUnixMs": 1777629605000i64
                    }),
                    json!({
                        "tabId": "tab-a",
                        "chunkIndex": 2,
                        "chunkStartOffsetMs": 10000,
                        "chunkEndOffsetMs": 15000,
                        "chunkStartUnixMs": 1777629610000i64,
                        "chunkEndUnixMs": 1777629615000i64,
                        "eventCount": 3,
                        "payloadBytes": 58,
                        "hasFullSnapshot": false,
                        "isFinal": true,
                        "errorCount": 1,
                        "url": "https://app.example.com/confirm",
                        "rageClickCount": 1,
                        "deadClickCount": 0,
                        "errorClickCount": 0,
                        "refreshRageCount": 0,
                        "routeCount": 1,
                        "clickCount": 1,
                        "customSignalCount": 0,
                        "customSignalFrustrationCount": 0,
                        "createdAtUnixMs": 1777629615000i64
                    }),
                ]),
            );
        }
        if req.contains("RumSessionChunkV1") {
            return (
                200,
                ndjson(&[
                    json!({
                        "sessionId": "sess-1",
                        "tabId": "tab-a",
                        "chunkIndex": 0,
                        "cStartMs": 1777629600000i64,
                        "cEndMs": 1777629605000i64,
                        "url": "https://app.example.com/cart",
                        "routes": [
                            "https://app.example.com/home",
                            "https://app.example.com/home",
                            "https://app.example.com/cart"
                        ],
                        "errorCount": 0,
                        "frustrationCount": 0
                    }),
                    json!({
                        "sessionId": "sess-1",
                        "tabId": "tab-b",
                        "chunkIndex": 0,
                        "cStartMs": 1777629606000i64,
                        "cEndMs": 1777629612000i64,
                        "url": "https://app.example.com/checkout",
                        "routes": [
                            "https://app.example.com/cart",
                            "https://app.example.com/checkout"
                        ],
                        "errorCount": 1,
                        "frustrationCount": 2
                    }),
                ]),
            );
        }
        if req.contains("sessionsLast24h") {
            return (
                200,
                ndjson(&[json!({
                    "sessionsLast24h": 12,
                    "playableSessionsLast24h": 10,
                    "lastSessionStartedAt": "2026-05-01 10:00:00"
                })]),
            );
        }
        if req.contains("AS totalSessions") {
            return (200, ndjson(&[json!({"totalSessions": 1})]));
        }
        if req.contains("AS flowStartUnixMs") {
            return (
                200,
                ndjson(&[json!({
                    "flowSessionId": "sess-1",
                    "flowStartUnixMs": 1777629600000i64,
                    "flowDurationMs": 12000,
                    "flowDeviceType": "desktop",
                    "flowBrowserName": "Chrome",
                    "flowCountryCode": "US",
                    "flowErrorCount": 1,
                    "flowFrustrationCount": 2,
                    "flowIsFinalized": true,
                    "flowChunkCount": 2,
                    "flowSealedReason": "ended",
                    "flowEntryUrl": "https://app.example.com/home",
                    "flowHeaderRoutes": ["/home", "/cart", "/checkout"],
                    "flowHasError": true
                })]),
            );
        }
        if req.contains("uGroupKey") {
            return (
                200,
                ndjson(&[json!({
                    "uGroupKey": "id:hash-alice",
                    "uKind": "identified",
                    "uIdentifiedUserKey": "hash-alice",
                    "uLabel": "Alice",
                    "uTraits": {"role": "admin"},
                    "uVisitorId": "vis-1",
                    "uSessionCount": 3,
                    "uLiveSessionCount": 0,
                    "uFirstSeenUnixMs": 1777626000000i64,
                    "uLastSeenUnixMs": 1777629600000i64,
                    "uTotalDurationMs": 45000,
                    "uErrorCount": 1,
                    "uFrustrationCount": 2,
                    "uErrorSessionCount": 1,
                    "uPageCount": 5,
                    "uLastSessionId": "sess-1",
                    "uLastEntryUrl": "https://app.example.com/home",
                    "uBrowserName": "Chrome",
                    "uBrowserVersion": "125",
                    "uOsName": "Linux",
                    "uDeviceType": "desktop",
                    "uCountryCode": "US"
                })]),
            );
        }
        let mut hdr_row = serde_json::Map::new();
        for (k, v) in [
            ("sessionId", json!("sess-1")),
            ("sessionApp", json!(app_id)),
            ("sRumApplicationId", json!(app_id)),
            ("sStartTime", json!("2026-05-01 10:00:00")),
            ("sEndTime", json!("2026-05-01 10:00:15")),
            ("sClientReportedStartTime", json!("2026-05-01 10:00:00")),
            ("sDurationMs", json!(15000)),
            ("sIsFinalized", json!(true)),
            ("sSealedReason", json!("ended")),
            ("sChunkCount", json!(2)),
            ("sTotalPayloadBytes", json!(122)),
            ("sTabCount", json!(1)),
            ("sEntryUrl", json!("https://app.example.com/checkout")),
            ("sExitUrl", json!("https://app.example.com/confirm")),
            ("sRoutes", json!(["/checkout", "/confirm"])),
            ("sHasError", json!(true)),
            ("sErrorCount", json!(1)),
            ("sRageClickCount", json!(1)),
            ("sDeadClickCount", json!(0)),
            ("sErrorClickCount", json!(1)),
            ("sRefreshRageCount", json!(0)),
            ("sCustomSignalErrorCount", json!(0)),
            ("sCustomSignalFrustrationCount", json!(0)),
            ("sTriggerReasons", json!(["error"])),
            ("sBrowserName", json!("Chrome")),
            ("sBrowserVersion", json!("125")),
            ("sOsName", json!("Linux")),
            ("sOsVersion", json!("6.8")),
            ("sDeviceType", json!("desktop")),
            ("sViewportWidth", json!(1440)),
            ("sViewportHeight", json!(900)),
            ("sCountryCode", json!("US")),
            ("sTags", json!({"plan": "enterprise"})),
            ("sHasTraces", json!(false)),
            ("sVisitorId", json!("vis-1")),
            ("sIdentifiedUserKey", json!("hash-alice")),
            ("sIdentifiedUserLabel", json!("Alice")),
            ("sIdentifiedUserTraits", json!({"role": "admin"})),
            ("sRetentionDate", json!("2026-05-08 10:00:00")),
            ("sIsPinned", json!(false)),
            ("sVersion", json!(2)),
            ("sStartUnixMs", json!(1777629600000i64)),
            ("sEndUnixMs", json!(1777629615000i64)),
            ("sRetentionUnixMs", json!(1778234400000i64)),
        ] {
            hdr_row.insert(k.to_string(), v);
        }
        (200, ndjson(&[Value::Object(hdr_row)]))
    })
    .await?;

    let state = (*mock.state()?).clone().with_pg_pool(pool);
    let router = analytics_router(Arc::new(state));
    let hdrs = owner_headers();

    // 1. /list with filters (urlPrefix, hasError, sortBy)
    let (st_list, body_list) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/list",
        &hdrs,
        Some(json!({
            "rumApplicationId": app_id,
            "startTime": "2026-05-01T09:00:00Z",
            "endTime": "2026-05-01T11:00:00Z",
            "filters": {"hasError": true, "urlPrefix": "/checkout"},
            "sortBy": "startTime"
        })),
    )
    .await?;
    assert_eq!(st_list, StatusCode::OK, "list failed: {body_list}");
    let list_val: Value = serde_json::from_str(&body_list)?;
    assert_eq!(list_val["sessions"].as_array().map(Vec::len), Some(1));
    assert_eq!(list_val["sessions"][0]["sessionId"], "sess-1");
    assert_eq!(list_val["sessions"][0]["identifiedUserLabel"], "Alice");

    // 2. /manifest returns tabs, gap detection (chunk 0 -> chunk 2 emits fromIndex=0, toIndex=2
    // matching Node `ChunkMath.detectGaps` / `ReplayTimelineMath.ts`), no payload column.
    let (st_man, body_man) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/manifest",
        &hdrs,
        Some(json!({"sessionId": "sess-1", "rumApplicationId": app_id})),
    )
    .await?;
    assert_eq!(st_man, StatusCode::OK, "manifest failed: {body_man}");
    let man_val: Value = serde_json::from_str(&body_man)?;
    assert_eq!(man_val["header"]["sessionId"], "sess-1");
    assert_eq!(man_val["tabs"].as_array().map(Vec::len), Some(1));
    assert_eq!(man_val["tabs"][0]["tabId"], "tab-a");
    assert_eq!(man_val["tabs"][0]["fullSnapshotChunkIndexes"], json!([0]));
    assert_eq!(
        man_val["tabs"][0]["gaps"],
        json!([{"fromIndex": 0, "toIndex": 2, "missingMs": 5000}])
    );

    // 3. /chunks returns binary little-endian framed stream `[u32 idx][u32 len][UTF-8 bytes]`
    let mut req_builder = Request::builder()
        .method(Method::POST)
        .uri("/telemetry/rum/session-replay/chunks")
        .header("content-type", "application/json");
    for (k, v) in &hdrs {
        req_builder = req_builder.header(*k, *v);
    }
    let chunk_resp = router
        .clone()
        .oneshot(req_builder.body(Body::from(
            json!({"sessionId": "sess-1", "tabId": "tab-a", "chunkIndexes": [0, 1]}).to_string(),
        ))?)
        .await?;
    assert_eq!(chunk_resp.status(), StatusCode::OK);
    assert_eq!(
        chunk_resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("application/octet-stream")
    );
    assert_eq!(
        chunk_resp
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let raw_bytes = chunk_resp.into_body().collect().await?.to_bytes();
    let mut cursor = 0usize;
    let mut decoded: Vec<(u32, String)> = Vec::new();
    while cursor + 8 <= raw_bytes.len() {
        let idx = u32::from_le_bytes([
            raw_bytes[cursor],
            raw_bytes[cursor + 1],
            raw_bytes[cursor + 2],
            raw_bytes[cursor + 3],
        ]);
        let len = u32::from_le_bytes([
            raw_bytes[cursor + 4],
            raw_bytes[cursor + 5],
            raw_bytes[cursor + 6],
            raw_bytes[cursor + 7],
        ]) as usize;
        cursor += 8;
        assert!(cursor + len <= raw_bytes.len());
        let text = String::from_utf8(raw_bytes[cursor..cursor + len].to_vec())?;
        decoded.push((idx, text));
        cursor += len;
    }
    assert_eq!(cursor, raw_bytes.len());
    assert_eq!(decoded.len(), 2);
    assert_eq!(decoded[0].0, 0);
    assert_eq!(decoded[0].1, payload_chunk_0);
    assert_eq!(decoded[1].0, 1);
    assert_eq!(decoded[1].1, payload_chunk_1);

    // 4. /heartbeat writes to a view of the caller's own, which only PostgreSQL holds
    let (st_hb, body_hb) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/heartbeat",
        &hdrs,
        Some(json!({
            "viewId": "00000000-0000-0000-0000-000000000001",
            "secondsWatched": 44
        })),
    )
    .await?;
    assert_eq!(
        (st_hb, serde_json::from_str::<Value>(&body_hb)?),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({"message": "You do not have access to this session replay view."})
        )
    );

    // 5. /user-flow produces cross-tab consecutive-deduped UserFlowJourneysResponseDto
    let (st_uf, body_uf) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/user-flow",
        &hdrs,
        Some(json!({
            "startTime": "2026-05-01T09:00:00Z",
            "endTime": "2026-05-01T11:00:00Z",
            "rumApplicationId": app_id
        })),
    )
    .await?;
    assert_eq!(st_uf, StatusCode::OK, "user-flow failed: {body_uf}");
    let uf_val: Value = serde_json::from_str(&body_uf)?;
    let pages: Vec<&str> = uf_val["pages"]
        .as_array()
        .ok_or("pages array")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(
        pages,
        vec![
            "https://app.example.com/home",
            "https://app.example.com/cart",
            "https://app.example.com/checkout"
        ]
    );
    assert_eq!(uf_val["sessions"][0]["pages"], json!([0, 1, 2]));
    assert_eq!(uf_val["sessions"][0]["pageSignals"], json!([[2, 1, 2]]));
    assert_eq!(uf_val["sessionsInWindow"], 1);

    // 6. /ingest-status returns full SessionReplayIngestStatusResponseDto
    let (st_is, body_is) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/ingest-status",
        &hdrs,
        Some(json!({"rumApplicationId": app_id})),
    )
    .await?;
    assert_eq!(st_is, StatusCode::OK, "ingest-status failed: {body_is}");
    let is_val: Value = serde_json::from_str(&body_is)?;
    assert_eq!(is_val["sessionsLast24h"], 12);
    assert_eq!(is_val["playableSessionsLast24h"], 10);
    assert!(is_val["lastChunkReceivedAt"].is_string());

    // 7. /resolve (batch `sessionIds`) & /users
    let (st_res, body_res) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/resolve",
        &hdrs,
        Some(json!({"sessionIds": ["sess-1"]})),
    )
    .await?;
    assert_eq!(st_res, StatusCode::OK, "resolve failed: {body_res}");
    let res_val: Value = serde_json::from_str(&body_res)?;
    assert_eq!(res_val["sessions"][0]["sessionId"], "sess-1");
    assert_eq!(res_val["sessions"][0]["rumApplicationId"], app_id);

    let (st_users, body_users) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/users",
        &hdrs,
        Some(json!({
            "rumApplicationId": app_id,
            "startTime": "2026-05-01T09:00:00Z",
            "endTime": "2026-05-01T11:00:00Z"
        })),
    )
    .await?;
    assert_eq!(st_users, StatusCode::OK, "users failed: {body_users}");
    let users_val: Value = serde_json::from_str(&body_users)?;
    assert_eq!(users_val["users"][0]["groupKey"], "id:hash-alice");
    assert_eq!(users_val["users"][0]["kind"], "identified");
    assert_eq!(users_val["users"][0]["identifiedUserLabel"], "Alice");

    Ok(())
}

#[test]
fn llm_conversation_keys_preview_parsing_and_transcript_match_e2e_and_node(
) -> Result<(), Box<dyn std::error::Error>> {
    // 1. Key encode/decode parity with LlmConversationKeyUtil
    let conv_key = LlmConversationKey::decode(Some("c:e2e-chat-may"))
        .ok_or("expected valid conversation key")?;
    assert_eq!(conv_key.kind, LlmConversationKeyKind::Conversation);
    assert_eq!(conv_key.value, "e2e-chat-may");
    assert_eq!(conv_key.encode(), "c:e2e-chat-may");

    let req_key = LlmConversationKey::decode(Some("t:0123456789ABCDEF0123456789abcdef"))
        .ok_or("expected valid request key")?;
    assert_eq!(req_key.kind, LlmConversationKeyKind::Request);
    assert_eq!(req_key.value, "0123456789abcdef0123456789abcdef");
    assert_eq!(req_key.encode(), "t:0123456789abcdef0123456789abcdef");

    for bad in [
        None,
        Some(""),
        Some("conv-1"),
        Some("c:"),
        Some("t:not-a-32-hex-trace-id"),
        Some("t:zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"),
        Some("x:anything"),
    ] {
        assert!(
            LlmConversationKey::decode(bad).is_none(),
            "expected None for {bad:?}"
        );
    }

    // 2. Preview title normalization cleans raw gen_ai.input.messages JSON and truncated JSON
    let question = "Where should I travel in May, sunlit?";
    let answer = "Lisbon is lovely in May, sunlit.";
    let raw_input_json = json!([
        {"role": "user", "parts": [{"type": "text", "content": question}]}
    ])
    .to_string();
    assert_eq!(normalize_preview_title(&raw_input_json), question);
    assert_eq!(
        normalize_preview_title(
            r#"[{"role":"user","parts":[{"type":"text","content":"Truncated prompt preview without closing quote"#
        ),
        "Truncated prompt preview without closing quote"
    );
    assert_eq!(
        normalize_preview_title("[BUG] plain user prompt"),
        "[BUG] plain user prompt"
    );

    // 3. Scrubbed identity collapsing (matches LlmCallIdentity.ts: prefers non-scrubbed email,
    // falls back to non-scrubbed id, and collapses to [REDACTED] when only scrubbed values exist)
    assert_eq!(
        read_llm_call_person(Some("ada@example.com"), None),
        "ada@example.com"
    );
    assert_eq!(
        read_llm_call_person(Some("[REDACTED]"), Some("user-42")),
        "user-42"
    );
    assert_eq!(
        read_llm_call_person(Some("[REDACTED]"), Some("[HASHED:0123456789abcdef]")),
        "[REDACTED]"
    );
    assert_eq!(
        read_llm_call_person(Some("[HASHED:0123456789abcdef]"), None),
        "[REDACTED]"
    );
    assert_eq!(read_llm_call_person(None, Some("user-42")), "user-42");

    // 4. Exact Telemetry.spec.ts:217 OTLP payload -> transcript has 2 steps (question, answer)
    let start_ms = 1_778_752_800_000i64;
    let end_ms = start_ms + 5;
    let raw_output_json = json!([
        {
            "role": "assistant",
            "parts": [{"type": "text", "content": answer}],
            "finish_reason": "stop"
        }
    ])
    .to_string();
    let e2e_call = LlmConversationCall {
        span_id: "span-e2e-1".into(),
        trace_id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
        parent_span_id: String::new(),
        name: "chat e2e-model-sunlit".into(),
        start_ms,
        end_ms,
        status_is_error: false,
        status_message: String::new(),
        kind: LlmCallKind::Answer,
        model: "e2e-model-sunlit".into(),
        provider: "openai".into(),
        agent_name: String::new(),
        tool_name: String::new(),
        input_tokens: 18,
        output_tokens: 9,
        cost_usd: 0.0025,
        issues: Vec::new(),
        user_label: "ada@example.com".into(),
        service_id: "svc-1".into(),
        content: read_call_content(
            Some(&json!({
                "gen_ai.input.messages": raw_input_json,
                "gen_ai.output.messages": raw_output_json,
            })),
            &[],
        ),
    };
    let e2e_transcript = build_transcript(&[e2e_call], &[]);
    assert_eq!(e2e_transcript.title, question);
    assert_eq!(e2e_transcript.users, vec!["ada@example.com".to_string()]);
    assert_eq!(e2e_transcript.models, vec!["e2e-model-sunlit".to_string()]);
    assert_eq!(e2e_transcript.call_count, 1);
    assert_eq!(e2e_transcript.answer_count, 1);
    assert_eq!(e2e_transcript.input_tokens, 18);
    assert_eq!(e2e_transcript.output_tokens, 9);
    assert!((e2e_transcript.cost_usd - 0.0025).abs() < 1e-9);
    assert_eq!(e2e_transcript.steps.len(), 2);
    assert_eq!(
        e2e_transcript.steps[0].step_type,
        LlmTranscriptStepType::UserMessage
    );
    assert_eq!(e2e_transcript.steps[0].text, question);
    assert_eq!(e2e_transcript.steps[0].at_ms, start_ms);
    assert_eq!(
        e2e_transcript.steps[1].step_type,
        LlmTranscriptStepType::AssistantMessage
    );
    assert_eq!(e2e_transcript.steps[1].text, answer);
    assert_eq!(e2e_transcript.steps[1].at_ms, end_ms);

    // 5. Multi-turn dedup + <think> reasoning + tool run + wrapper cost/token dedup
    let wrapper = LlmConversationCall {
        span_id: "span-wrap".into(),
        trace_id: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
        parent_span_id: String::new(),
        name: "invoke_agent travel-bot".into(),
        start_ms: 1000,
        end_ms: 3000,
        status_is_error: false,
        status_message: String::new(),
        kind: LlmCallKind::Agent,
        model: String::new(),
        provider: "openai".into(),
        agent_name: "travel-bot".into(),
        tool_name: String::new(),
        input_tokens: 100,
        output_tokens: 50,
        cost_usd: 0.05,
        issues: Vec::new(),
        user_label: "ada@example.com".into(),
        service_id: "svc-1".into(),
        content: read_call_content(None, &[]),
    };
    let turn1 = LlmConversationCall {
        span_id: "span-t1".into(),
        trace_id: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
        parent_span_id: "span-wrap".into(),
        name: "chat gpt-4o".into(),
        start_ms: 1100,
        end_ms: 1500,
        status_is_error: false,
        status_message: String::new(),
        kind: LlmCallKind::Answer,
        model: "gpt-4o".into(),
        provider: "openai".into(),
        agent_name: String::new(),
        tool_name: String::new(),
        input_tokens: 40,
        output_tokens: 20,
        cost_usd: 0.02,
        issues: Vec::new(),
        user_label: "ada@example.com".into(),
        service_id: "svc-1".into(),
        content: read_call_content(
            Some(&json!({
                "gen_ai.input.messages": json!([
                    {"role": "user", "parts": [{"type": "text", "content": "Check weather in Lisbon"}]}
                ]).to_string(),
                "gen_ai.output.messages": json!([
                    {"role": "assistant", "parts": [{"type": "text", "content": "<think>Need forecast</think>Checking now."}]}
                ]).to_string(),
            })),
            &[],
        ),
    };
    let tool = LlmConversationCall {
        span_id: "span-tool".into(),
        trace_id: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
        parent_span_id: "span-wrap".into(),
        name: "execute_tool get_weather".into(),
        start_ms: 1600,
        end_ms: 1800,
        status_is_error: false,
        status_message: String::new(),
        kind: LlmCallKind::Tool,
        model: String::new(),
        provider: String::new(),
        agent_name: String::new(),
        tool_name: "get_weather".into(),
        input_tokens: 0,
        output_tokens: 0,
        cost_usd: 0.0,
        issues: Vec::new(),
        user_label: "ada@example.com".into(),
        service_id: "svc-1".into(),
        content: read_call_content(
            Some(&json!({
                "gen_ai.tool.name": "get_weather",
                "gen_ai.tool.call.id": "call-1",
                "gen_ai.tool.call.arguments": "{\"city\":\"Lisbon\"}",
                "gen_ai.tool.call.result": "{\"tempC\":22}"
            })),
            &[],
        ),
    };
    let turn2 = LlmConversationCall {
        span_id: "span-t2".into(),
        trace_id: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
        parent_span_id: "span-wrap".into(),
        name: "chat gpt-4o".into(),
        start_ms: 1900,
        end_ms: 2500,
        status_is_error: false,
        status_message: String::new(),
        kind: LlmCallKind::Answer,
        model: "gpt-4o".into(),
        provider: "openai".into(),
        agent_name: String::new(),
        tool_name: String::new(),
        input_tokens: 60,
        output_tokens: 30,
        cost_usd: 0.03,
        issues: Vec::new(),
        user_label: "ada@example.com".into(),
        service_id: "svc-1".into(),
        content: read_call_content(
            Some(&json!({
                "gen_ai.input.messages": json!([
                    {"role": "user", "parts": [{"type": "text", "content": "Check weather in Lisbon"}]},
                    {"role": "assistant", "parts": [{"type": "text", "content": "Checking now."}]},
                    {"role": "user", "parts": [{"type": "text", "content": "Thanks, what should I pack?"}]}
                ]).to_string(),
                "gen_ai.output.messages": json!([
                    {"role": "assistant", "parts": [{"type": "text", "content": "Pack light layers."}]}
                ]).to_string(),
            })),
            &[],
        ),
    };

    let multi = build_transcript(&[wrapper, turn1, tool, turn2], &[]);
    assert_eq!(multi.title, "Check weather in Lisbon");
    // Wrapper totals are NOT double-counted on top of its child model calls.
    assert_eq!(multi.input_tokens, 100);
    assert_eq!(multi.output_tokens, 50);
    assert!((multi.cost_usd - 0.05).abs() < 1e-9);
    // Repeated turn1 user + assistant messages in turn2's history are deduplicated.
    let user_texts: Vec<&str> = multi
        .steps
        .iter()
        .filter(|s| s.step_type == LlmTranscriptStepType::UserMessage)
        .map(|s| s.text.as_str())
        .collect();
    assert_eq!(
        user_texts,
        vec!["Check weather in Lisbon", "Thanks, what should I pack?"]
    );
    // Turn 1 assistant step splits <think>...</think> into reasoning + text.
    let first_assistant = multi
        .steps
        .iter()
        .find(|s| s.step_type == LlmTranscriptStepType::AssistantMessage)
        .ok_or("expected assistant step")?;
    assert_eq!(first_assistant.text, "Checking now.");
    assert_eq!(first_assistant.reasoning, "Need forecast");
    // Tool run steps are captured.
    assert!(multi
        .steps
        .iter()
        .any(|s| s.step_type == LlmTranscriptStepType::ToolCall && s.tool_name == "get_weather"));
    assert!(multi
        .steps
        .iter()
        .any(|s| s.step_type == LlmTranscriptStepType::ToolResult && s.tool_name == "get_weather"));

    Ok(())
}

#[tokio::test]
async fn llm_conversations_http_endpoints_validation_log_fallback_and_answer_stats(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|req| {
        if req.contains("FROM") && req.contains("LogItemV3") {
            return (
                200,
                ndjson(&[
                    json!({
                        "traceId": "0123456789abcdef0123456789abcdef",
                        "spanId": "span-log-1",
                        "timeUnixNano": "1778752800000000000",
                        "observedTimeUnixNano": "1778752800000000000",
                        "rowOffset": "0",
                        "attributes": {"event.name": "gen_ai.user.message"},
                        "body": "{\"content\":\"Question from log event\"}"
                    }),
                    json!({
                        "traceId": "0123456789abcdef0123456789abcdef",
                        "spanId": "span-log-1",
                        "timeUnixNano": "1778752800050000000",
                        "observedTimeUnixNano": "1778752800050000000",
                        "rowOffset": "1",
                        "attributes": {"event.name": "gen_ai.choice"},
                        "body": "{\"message\":{\"role\":\"assistant\",\"content\":\"Answer from log event\"},\"finish_reason\":\"stop\"}"
                    }),
                ]),
            );
        }
        if req.contains("answerLatencyNano") {
            return (
                200,
                ndjson(&[json!({
                    "conversationCount": "2",
                    "callCount": "3",
                    "answerCount": "2",
                    "problemCallCount": "1",
                    "problemConversationCount": "1",
                    "failedCountConversations": "1",
                    "truncatedCountConversations": "0",
                    "wrongModelCountConversations": "0",
                    "rejectedCountConversations": "0",
                    "noAnswerCountConversations": "0",
                    "costUsd": 0.04,
                    "inputTokens": "100",
                    "outputTokens": "40",
                    "answerLatencyNano": [120000000.0, 250000000.0]
                })]),
            );
        }
        if req.contains("AS conversationKey") {
            return (
                200,
                ndjson(&[json!({
                    "conversationKey": "c:chat-1",
                    "conversationId": "chat-1",
                    "firstTraceId": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "startedAtMs": "1778752800000",
                    "endedAtMs": "1778752805000",
                    "callCount": "1",
                    "answerCount": "1",
                    "costUsd": 0.01,
                    "inputTokens": "20",
                    "outputTokens": "10",
                    "failedCount": "0",
                    "truncatedCount": "0",
                    "wrongModelCount": "0",
                    "rejectedCount": "0",
                    "noAnswerCount": "0",
                    "slowestAnswerNano": 50000000.0,
                    "title": "[{\"role\":\"user\",\"parts\":[{\"type\":\"text\",\"content\":\"Hello from raw JSON\"}]}]",
                    "models": ["gpt-4o"],
                    "people": ["ada@example.com"],
                    "serviceIds": ["svc-1"],
                    "agents": []
                })]),
            );
        }
        if req.contains("AS badAnswerCount") {
            return (
                200,
                ndjson(&[json!({"answerCount": "3", "badAnswerCount": "1"})]),
            );
        }
        // Conversation detail SpanItemV3 query (no inline attributes -> triggers log event read)
        (
            200,
            ndjson(&[json!({
                "spanId": "span-log-1",
                "traceId": "0123456789abcdef0123456789abcdef",
                "parentSpanId": "",
                "name": "chat gpt-4o",
                "startMs": "1778752800000",
                "endMs": "1778752800100",
                "statusCode": 1,
                "statusMessage": "",
                "llmCallKind": "answer",
                "llmOperation": "chat",
                "llmRequestModel": "gpt-4o",
                "llmResponseModel": "gpt-4o",
                "llmSystem": "openai",
                "llmAgentName": "",
                "llmToolName": "",
                "llmInputTokens": 12,
                "llmOutputTokens": 6,
                "llmCost": 0.01,
                "llmIssues": [],
                "llmUserEmail": "ada@example.com",
                "llmUserId": "",
                "primaryEntityId": "svc-1",
                "attributes": {},
                "events": "[]"
            })]),
        )
    })
    .await?;
    let router = mock.router()?;
    let owner = owner_headers();

    // 1. Invalid conversation keys return 400 "This is not a conversation."
    for bad_body in [
        json!({}),
        json!({"key": "chat-1"}),
        json!({"key": "t:short"}),
    ] {
        let (st, raw) = send_json(
            &router,
            Method::POST,
            "/telemetry/llm/conversation",
            &owner,
            Some(bad_body),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{raw}");
        let v: Value = serde_json::from_str(&raw)?;
        assert_eq!(v["message"], "This is not a conversation.");
    }

    // 2. List with includeSummary returns Node-parity fields & cleans raw JSON title
    let (st_list, raw_list) = send_json(
        &router,
        Method::POST,
        "/telemetry/llm/conversations",
        &owner,
        Some(json!({
            "startTime": "2026-05-14T09:00:00Z",
            "endTime": "2026-05-14T11:00:00Z",
            "includeSummary": true
        })),
    )
    .await?;
    assert_eq!(st_list, StatusCode::OK, "{raw_list}");
    let list_val: Value = serde_json::from_str(&raw_list)?;
    assert_eq!(list_val["hasMore"], false);
    assert_eq!(list_val["conversations"][0]["key"], "c:chat-1");
    assert_eq!(list_val["conversations"][0]["kind"], "conversation");
    assert_eq!(list_val["conversations"][0]["title"], "Hello from raw JSON");
    assert_eq!(
        list_val["conversations"][0]["people"],
        json!(["ada@example.com"])
    );
    assert_eq!(list_val["summary"]["conversationCount"], 2);
    assert_eq!(list_val["summary"]["medianAnswerMs"], 120);
    assert_eq!(list_val["summary"]["p95AnswerMs"], 250);
    assert_eq!(list_val["summary"]["issueConversationCounts"]["failed"], 1);

    // 3. Detail reads GenAI log events when permitted
    let (st_det, raw_det) = send_json(
        &router,
        Method::POST,
        "/telemetry/llm/conversation",
        &owner,
        Some(json!({"key": "t:0123456789abcdef0123456789abcdef"})),
    )
    .await?;
    assert_eq!(st_det, StatusCode::OK, "{raw_det}");
    let det_val: Value = serde_json::from_str(&raw_det)?;
    assert_eq!(det_val["key"], "t:0123456789abcdef0123456789abcdef");
    assert_eq!(det_val["kind"], "request");
    assert_eq!(det_val["conversationId"], "");
    assert_eq!(det_val["logEvents"], "read");
    assert_eq!(det_val["transcript"]["title"], "Question from log event");
    assert_eq!(det_val["transcript"]["steps"][0]["type"], "user");
    assert_eq!(
        det_val["transcript"]["steps"][0]["text"],
        "Question from log event"
    );
    assert_eq!(det_val["transcript"]["steps"][1]["type"], "assistant");
    assert_eq!(
        det_val["transcript"]["steps"][1]["text"],
        "Answer from log event"
    );

    // 4. Caller with trace permission but NO log permission gets logEvents = "notAllowed"
    let trace_only_hdrs = [
        ("tenantid", TEST_TENANT_ID),
        ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
        ("x-ou-permissions", "ReadTelemetryServiceTraces"),
    ];
    let (st_no_log, raw_no_log) = send_json(
        &router,
        Method::POST,
        "/telemetry/llm/conversation",
        &trace_only_hdrs,
        Some(json!({"key": "t:0123456789abcdef0123456789abcdef"})),
    )
    .await?;
    assert_eq!(st_no_log, StatusCode::OK, "{raw_no_log}");
    let no_log_val: Value = serde_json::from_str(&raw_no_log)?;
    assert_eq!(no_log_val["logEvents"], "notAllowed");

    // 5. /telemetry/llm/answer-stats computes badAnswerPercent rounded to 2 decimal places
    let (st_as, raw_as) = send_json(
        &router,
        Method::POST,
        "/telemetry/llm/answer-stats",
        &owner,
        Some(json!({
            "lastXSecondsOfCalls": 900,
            "issues": ["failed"],
            "slowAnswerSeconds": 2.5,
            "model": "gpt-4o"
        })),
    )
    .await?;
    assert_eq!(st_as, StatusCode::OK, "{raw_as}");
    let as_val: Value = serde_json::from_str(&raw_as)?;
    assert_eq!(as_val["answerCount"], 3);
    assert_eq!(as_val["badAnswerCount"], 1);
    assert_eq!(as_val["badAnswerPercent"], 33.33);

    Ok(())
}

#[tokio::test]
async fn live_llm_conversations_list_detail_log_events_and_answer_stats(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_ch_db, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);

    let project_id = TEST_TENANT_ID;
    let service_id = "33333333-3333-4000-8000-000000000001";
    let question = "Where should I travel in May, live1?";
    let answer = "Lisbon is lovely in May, live1.";
    let input_messages = json!([
        {"role": "user", "parts": [{"type": "text", "content": question}]}
    ])
    .to_string();
    let output_messages = json!([
        {
            "role": "assistant",
            "parts": [{"type": "text", "content": answer}],
            "finish_reason": "stop"
        }
    ])
    .to_string();

    let log_trace_id = "0123456789abcdef0123456789abcdef";
    let e2e_trace_id = "fedcba9876543210fedcba9876543210";

    // Anchor live timestamps near Utc::now() so answer-stats (lastXSecondsOfCalls)
    // and conversations/conversation windows all read the exact same live rows.
    let now = Utc::now();
    let t1 = now - ChronoDuration::seconds(120);
    let t1_end = t1 + ChronoDuration::milliseconds(5);
    let t2 = now - ChronoDuration::seconds(60);
    let t2_end = t2 + ChronoDuration::seconds(2);
    let log1_time = t2 + ChronoDuration::milliseconds(10);
    let log2_time = t2 + ChronoDuration::milliseconds(1900);
    let fmt_ch64 = |dt: chrono::DateTime<Utc>| dt.format("%Y-%m-%d %H:%M:%S%.9f").to_string();
    let fmt_ch = |dt: chrono::DateTime<Utc>| dt.format("%Y-%m-%d %H:%M:%S").to_string();
    let to_ns = |dt: chrono::DateTime<Utc>| dt.timestamp_nanos_opt().unwrap_or(0).max(0) as u64;
    let win_start_iso =
        (now - ChronoDuration::minutes(10)).to_rfc3339_opts(SecondsFormat::Secs, true);
    let win_end_iso =
        (now + ChronoDuration::minutes(10)).to_rfc3339_opts(SecondsFormat::Secs, true);

    // Seed two LLM conversations in SpanItemV3Local:
    // 1. Named conversation (c:e2e-chat-live1) matching Telemetry.spec.ts:217 (with raw JSON preview)
    // 2. Trace-grouped failed conversation (t:<log_trace_id>) whose messages live in LogItemV3Local
    let spans = [
        json!({
            "_id": "span-llm-e2e",
            "projectId": project_id,
            "primaryEntityId": service_id,
            "primaryEntityType": "Service",
            "startTime": fmt_ch64(t1),
            "endTime": fmt_ch64(t1_end),
            "startTimeUnixNano": to_ns(t1),
            "endTimeUnixNano": to_ns(t1_end),
            "durationUnixNano": 5000000i64,
            "traceId": e2e_trace_id,
            "spanId": "1111111111111111",
            "attributes": {
                "gen_ai.operation.name": "chat",
                "gen_ai.provider.name": "openai",
                "gen_ai.request.model": "e2e-model-live1",
                "gen_ai.conversation.id": "e2e-chat-live1",
                "gen_ai.input.messages": input_messages,
                "gen_ai.output.messages": output_messages,
                "user.email": "ada@example.com"
            },
            "events": "[]",
            "links": "[]",
            "statusCode": 1,
            "name": "chat e2e-model-live1",
            "kind": "SPAN_KIND_CLIENT",
            "isRootSpan": true,
            "isLlmSpan": true,
            "llmSystem": "openai",
            "llmOperation": "chat",
            "llmRequestModel": "e2e-model-live1",
            "llmResponseModel": "e2e-model-live1",
            "llmInputTokens": 12,
            "llmOutputTokens": 8,
            "llmTotalTokens": 20,
            "llmCost": 0.0042,
            "llmConversationId": "e2e-chat-live1",
            "llmUserEmail": "ada@example.com",
            "llmCallKind": "answer",
            "llmIssues": [],
            "llmUserMessagePreview": input_messages,
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": fmt_ch(t1)
        }),
        json!({
            "_id": "span-llm-log-only",
            "projectId": project_id,
            "primaryEntityId": service_id,
            "primaryEntityType": "Service",
            "startTime": fmt_ch64(t2),
            "endTime": fmt_ch64(t2_end),
            "startTimeUnixNano": to_ns(t2),
            "endTimeUnixNano": to_ns(t2_end),
            "durationUnixNano": 2000000000i64,
            "traceId": log_trace_id,
            "spanId": "2222222222222222",
            "attributes": {
                "gen_ai.operation.name": "chat",
                "gen_ai.provider.name": "openai",
                "gen_ai.request.model": "gpt-4o-mini"
            },
            "events": "[]",
            "links": "[]",
            "statusCode": 2,
            "statusMessage": "rate limited",
            "name": "chat gpt-4o-mini",
            "kind": "SPAN_KIND_CLIENT",
            "isRootSpan": true,
            "isLlmSpan": true,
            "llmSystem": "openai",
            "llmOperation": "chat",
            "llmRequestModel": "gpt-4o-mini",
            "llmResponseModel": "gpt-4o-mini",
            "llmInputTokens": 30,
            "llmOutputTokens": 5,
            "llmTotalTokens": 35,
            "llmCost": 0.001,
            "llmConversationId": "",
            "llmUserId": "user-grace",
            "llmCallKind": "answer",
            "llmIssues": ["failed"],
            "llmUserMessagePreview": "",
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": fmt_ch(t2)
        }),
    ];
    let span_ndjson = spans
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    ch_client
        .insert_json_each_row_bytes("SpanItemV3Local", span_ndjson.as_bytes())
        .await?;

    let logs = [
        json!({
            "_id": "log-genai-user",
            "projectId": project_id,
            "primaryEntityId": service_id,
            "primaryEntityType": "Service",
            "time": fmt_ch64(log1_time),
            "timeUnixNano": to_ns(log1_time),
            "observedTimeUnixNano": to_ns(log1_time),
            "severityText": "INFO",
            "severityNumber": 9,
            "traceId": log_trace_id,
            "spanId": "2222222222222222",
            "sessionId": "",
            "attributes": {"event.name": "gen_ai.user.message"},
            "entityKeys": [],
            "serviceEntityKey": "",
            "hostEntityKey": "",
            "k8sPodEntityKey": "",
            "k8sNodeEntityKey": "",
            "k8sClusterEntityKey": "",
            "containerEntityKey": "",
            "body": "{\"content\":\"Why did checkout fail?\"}",
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": fmt_ch(log1_time)
        }),
        json!({
            "_id": "log-genai-choice",
            "projectId": project_id,
            "primaryEntityId": service_id,
            "primaryEntityType": "Service",
            "time": fmt_ch64(log2_time),
            "timeUnixNano": to_ns(log2_time),
            "observedTimeUnixNano": to_ns(log2_time),
            "severityText": "INFO",
            "severityNumber": 9,
            "traceId": log_trace_id,
            "spanId": "2222222222222222",
            "sessionId": "",
            "attributes": {"event.name": "gen_ai.choice"},
            "entityKeys": [],
            "serviceEntityKey": "",
            "hostEntityKey": "",
            "k8sPodEntityKey": "",
            "k8sNodeEntityKey": "",
            "k8sClusterEntityKey": "",
            "containerEntityKey": "",
            "body": "{\"message\":{\"role\":\"assistant\",\"content\":\"Upstream rate limit exceeded.\"},\"finish_reason\":\"error\"}",
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": fmt_ch(log2_time)
        }),
    ];
    let log_ndjson = logs
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    ch_client
        .insert_json_each_row_bytes("LogItemV3Local", log_ndjson.as_bytes())
        .await?;

    let state = Arc::new(AnalyticsApiState::new(ch_client, Arc::new(HeaderCallers)));
    let router = analytics_router(state);
    let hdrs = owner_headers();

    // 1. List conversations with summary + log-event title backfill
    let (st_list, raw_list) = send_json(
        &router,
        Method::POST,
        "/telemetry/llm/conversations",
        &hdrs,
        Some(json!({
            "startTime": win_start_iso,
            "endTime": win_end_iso,
            "includeSummary": true
        })),
    )
    .await?;
    assert_eq!(st_list, StatusCode::OK, "list failed: {raw_list}");
    let list_val: Value = serde_json::from_str(&raw_list)?;
    assert_eq!(list_val["hasMore"], false);
    assert_eq!(list_val["summary"]["conversationCount"], 2);
    assert_eq!(list_val["summary"]["answerCount"], 2);
    assert_eq!(list_val["summary"]["problemConversationCount"], 1);
    assert_eq!(list_val["summary"]["issueConversationCounts"]["failed"], 1);

    let convs = list_val["conversations"]
        .as_array()
        .ok_or("conversations array")?;
    assert_eq!(convs.len(), 2);

    let e2e_row = convs
        .iter()
        .find(|c| c["key"] == "c:e2e-chat-live1")
        .ok_or("missing c:e2e-chat-live1")?;
    assert_eq!(e2e_row["kind"], "conversation");
    assert_eq!(e2e_row["conversationId"], "e2e-chat-live1");
    assert_eq!(e2e_row["title"], question);
    assert_eq!(e2e_row["people"], json!(["ada@example.com"]));
    assert_eq!(e2e_row["models"], json!(["e2e-model-live1"]));

    let log_row = convs
        .iter()
        .find(|c| c["key"] == format!("t:{log_trace_id}"))
        .ok_or("missing trace-grouped conversation")?;
    assert_eq!(log_row["kind"], "request");
    assert_eq!(log_row["title"], "Why did checkout fail?");
    assert_eq!(log_row["people"], json!(["user-grace"]));
    assert_eq!(log_row["issueCounts"]["failed"], 1);

    // 2. Filters: search + person + model + issue
    let (st_filt, raw_filt) = send_json(
        &router,
        Method::POST,
        "/telemetry/llm/conversations",
        &hdrs,
        Some(json!({
            "startTime": win_start_iso,
            "endTime": win_end_iso,
            "search": "travel in May",
            "person": "ada@example.com",
            "model": "e2e-model-live1"
        })),
    )
    .await?;
    assert_eq!(st_filt, StatusCode::OK, "filtered list failed: {raw_filt}");
    let filt_val: Value = serde_json::from_str(&raw_filt)?;
    assert_eq!(filt_val["conversations"].as_array().map(Vec::len), Some(1));
    assert_eq!(filt_val["conversations"][0]["key"], "c:e2e-chat-live1");

    // 3. Open named conversation (Telemetry.spec.ts:217 detail & replay contract)
    let (st_e2e_det, raw_e2e_det) = send_json(
        &router,
        Method::POST,
        "/telemetry/llm/conversation",
        &hdrs,
        Some(json!({
            "key": "c:e2e-chat-live1",
            "startTime": win_start_iso,
            "endTime": win_end_iso
        })),
    )
    .await?;
    assert_eq!(
        st_e2e_det,
        StatusCode::OK,
        "e2e detail failed: {raw_e2e_det}"
    );
    let e2e_det: Value = serde_json::from_str(&raw_e2e_det)?;
    assert_eq!(e2e_det["key"], "c:e2e-chat-live1");
    assert_eq!(e2e_det["kind"], "conversation");
    assert_eq!(e2e_det["conversationId"], "e2e-chat-live1");
    assert_eq!(e2e_det["truncated"], false);
    assert_eq!(e2e_det["logEvents"], "notNeeded");
    assert_eq!(e2e_det["transcript"]["title"], question);
    assert_eq!(
        e2e_det["transcript"]["steps"].as_array().map(Vec::len),
        Some(2)
    );
    assert_eq!(e2e_det["transcript"]["steps"][0]["type"], "user");
    assert_eq!(e2e_det["transcript"]["steps"][0]["text"], question);
    assert_eq!(e2e_det["transcript"]["steps"][1]["type"], "assistant");
    assert_eq!(e2e_det["transcript"]["steps"][1]["text"], answer);

    // 4. Open trace-grouped conversation backed by LogItemV3 GenAI events
    let (st_log_det, raw_log_det) = send_json(
        &router,
        Method::POST,
        "/telemetry/llm/conversation",
        &hdrs,
        Some(json!({
            "key": format!("t:{log_trace_id}"),
            "startTime": win_start_iso,
            "endTime": win_end_iso
        })),
    )
    .await?;
    assert_eq!(
        st_log_det,
        StatusCode::OK,
        "log detail failed: {raw_log_det}"
    );
    let log_det: Value = serde_json::from_str(&raw_log_det)?;
    assert_eq!(log_det["logEvents"], "read");
    assert_eq!(log_det["transcript"]["title"], "Why did checkout fail?");
    assert_eq!(
        log_det["transcript"]["steps"][0]["text"],
        "Why did checkout fail?"
    );
    assert_eq!(
        log_det["transcript"]["steps"][1]["text"],
        "Upstream rate limit exceeded."
    );

    // 5. Answer stats over live ClickHouse rows (including slowAnswerSeconds)
    let (st_stats, raw_stats) = send_json(
        &router,
        Method::POST,
        "/telemetry/llm/answer-stats",
        &hdrs,
        Some(json!({
            "lastXSecondsOfCalls": 900,
            "issues": ["failed"],
            "slowAnswerSeconds": 1.0
        })),
    )
    .await?;
    assert_eq!(st_stats, StatusCode::OK, "answer-stats failed: {raw_stats}");
    let stats_val: Value = serde_json::from_str(&raw_stats)?;
    assert_eq!(stats_val["answerCount"], 2);
    assert_eq!(stats_val["badAnswerCount"], 1);
    assert_eq!(stats_val["badAnswerPercent"], 50.0);

    Ok(())
}

/// Somebody who may list recordings but not view them (Read RUM Session Replay, without Read
/// RUM Session Replay Payload) is refused a recording, its chunks and its playback heartbeat in
/// Node's words before anything is read; with the payload permission the same reads go on.
#[tokio::test]
async fn a_recording_is_played_only_by_those_who_may_view_recordings(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    let caller = |permissions: &'static str| {
        [
            ("tenantid", TEST_TENANT_ID),
            ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
            ("x-ou-permissions", permissions),
        ]
    };
    let words = "You do not have the required permission to perform this action.";
    let reads = [
        (
            "/telemetry/rum/session-replay/manifest",
            json!({"sessionId": "sess-1"}),
        ),
        (
            "/telemetry/rum/session-replay/chunks",
            json!({"sessionId": "sess-1", "tabId": "t1", "chunkIndexes": [0]}),
        ),
        (
            "/telemetry/rum/session-replay/views",
            json!({"sessionId": "sess-1"}),
        ),
        (
            "/telemetry/rum/session-replay/heartbeat",
            json!({"viewId": "00000000-0000-0000-0000-000000000001", "secondsWatched": 37}),
        ),
    ];
    for (path, body) in &reads {
        let (status, answer) = send_json(
            &router,
            Method::POST,
            path,
            &caller("ReadRumSessionReplay"),
            Some(body.clone()),
        )
        .await?;
        assert_eq!(
            (
                status,
                serde_json::from_str::<Value>(&answer)?["message"].clone()
            ),
            (StatusCode::UNPROCESSABLE_ENTITY, json!(words)),
            "{path}"
        );
    }
    assert_eq!(
        mock.request_count(),
        0,
        "nothing is read for a refused caller"
    );
    for (path, body) in &reads {
        let (status, answer) = send_json(
            &router,
            Method::POST,
            path,
            &caller("ReadRumSessionReplay,ReadRumSessionReplayPayload"),
            Some(body.clone()),
        )
        .await?;
        assert!(!answer.contains(words), "{path}: {status} {answer}");
    }
    Ok(())
}

#[tokio::test]
async fn logs_traces_metrics_profiles_replay_and_product_analytics_cover_all_branches(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|req| {
        if req.contains("MutableMetricItem") && req.contains("attributeKey") {
            return (200, ndjson(&[json!({"attributeKey": "monitor.region"})]));
        }
        if req.contains("MutableMetricItem") && req.contains("attributeValue") {
            return (200, ndjson(&[json!({"attributeValue": "us-east-1"})]));
        }
        if req.contains("MutableMetricItem") && req.contains("AS count") {
            return (
                200,
                ndjson(&[json!({"value": "us-east-1", "count": 4})]),
            );
        }
        if req.contains("RumProductAnalyticsEventV1") && req.contains("pkey") {
            return (
                200,
                ndjson(&[
                    json!({"pkey": "u1", "kind": "session", "name": "", "tsMs": 1_700_000_000_000i64}),
                    json!({"pkey": "u1", "kind": "custom", "name": "checkout", "tsMs": 1_700_000_060_000i64}),
                    json!({"pkey": "u1", "kind": "custom", "name": "purchase", "tsMs": 1_700_000_120_000i64}),
                    json!({"pkey": "u2", "kind": "session", "name": "", "tsMs": 1_700_000_000_000i64}),
                    json!({"pkey": "u2", "kind": "custom", "name": "checkout", "tsMs": 1_700_099_000_000i64}),
                ]),
            );
        }
        let stack = ["hot_fn@app.rs:42", "main@main.rs:1"];
        if let Some(answer) = profile_window(req, &stack, 250) {
            return answer;
        }
        if req.contains("ProfileSampleItemV3") && req.contains("traceId") {
            return (
                200,
                ndjson(&[json!({"traceId": "trace-1", "sampleCount": 7})]),
            );
        }
        if req.contains("ProfileItemV3") && req.contains("totalSampleCount") {
            let cpu = json!({"profileType": "cpu", "unit": "nanoseconds", "totalSampleCount": 7});
            return (200, ndjson(&[cpu]));
        }
        if req.contains("RumSessionV1") {
            return (
                200,
                concat!(
                    r#"{"sessionId":"sess-1","rumApplicationId":"11111111-1111-1111-1111-111111111111","#,
                    r#""sStartTime":"2026-05-01 10:00:00.000000000","sEndTime":"2026-05-01 10:05:00.000000000","#,
                    r#""sStartTimeUnixMs":1777629600000,"sEndTimeUnixMs":1777629900000,"sDurationMs":300000,"#,
                    r#""sChunkCount":2,"sEventCount":50,"sPayloadBytes":4096,"sErrorCount":1,"sRageClickCount":1,"#,
                    r#""sDeadClickCount":0,"sErrorClickCount":0,"sRefreshRageCount":0,"sCustomSignalFrustrationCount":0,"#,
                    r#""sHasError":true,"sIsFinalized":true,"sSealedReason":"","sEntryUrl":"https://app.example.com/home","#,
                    r#""sExitUrl":"https://app.example.com/checkout","sRoutes":["https://app.example.com/home","https://app.example.com/checkout"],"#,
                    r#""sTraceIds":["trace-1"],"sCustomSignalNames":["slow_api"],"sTriggerReason":"error","#,
                    r#""sBrowserName":"Chrome","sOsName":"Linux","sDeviceType":"desktop","sCountryCode":"US","#,
                    r#""sVisitorId":"vis-1","sIdentifiedUserKey":"uk-1","sIdentifiedUserLabel":"alice@example.com","#,
                    r#""sTags":{"tier":"pro"},"sSortValue":1777629600000.0,"entryUrl":"https://app.example.com/home","#,
                    r#""exitUrl":"https://app.example.com/checkout","routes":["https://app.example.com/home","https://app.example.com/checkout"],"#,
                    r#""startTimeUnixMs":1777629600000,"endTimeUnixMs":1777629900000,"identifiedUserKey":"uk-1","#,
                    r#""identifiedUserLabel":"alice@example.com","visitorId":"vis-1","chunkCount":2}"#,
                    "\n"
                )
                .to_string(),
            );
        }
        (
            200,
            ndjson(&[json!({
                "value": "ERROR",
                "g_0": "ERROR",
                "g_1": "GET",
                "count": 12,
                "metricValue": 45.2,
                "errorCount": 2,
                "avgDurationMs": 12.5,
                "p50DurationMs": 10.0,
                "p90DurationMs": 20.0,
                "p95DurationMs": 25.0,
                "p99DurationMs": 30.0,
                "minDurationMs": 1.0,
                "maxDurationMs": 50.0,
                "profileCount": 4,
                "time": "2026-05-01 10:00:00",
                "bucket": "2026-05-01 10:00:00"
            })]),
        )
    })
    .await?;

    let router = mock.router()?;
    let hdrs = owner_headers();
    let now = Utc::now();
    let start = (now - ChronoDuration::hours(1)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let end = now.to_rfc3339_opts(SecondsFormat::Millis, true);
    let app_id = "11111111-1111-1111-1111-111111111111";

    // 1. Logs analytics: toplist, table, timeseries across aggregations & attribute groupBy
    for (chart, agg) in [
        ("toplist", "count"),
        ("toplist", "unique"),
        ("table", "avg"),
        ("table", "p50"),
        ("table", "p90"),
        ("table", "p95"),
        ("table", "p99"),
        ("timeseries", "min"),
        ("timeseries", "max"),
    ] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/telemetry/logs/analytics",
            &hdrs,
            Some(json!({
                "startTime": start,
                "endTime": end,
                "chartType": chart,
                "aggregation": agg,
                "aggregationField": "attributes.latency_ms",
                "groupBy": ["severityText", "attributes.http.method"]
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "logs analytics {chart}/{agg}: {body}");
    }

    // 2. Traces analytics: toplist & table across metrics and all tableSort columns
    for metric in [
        "errorCount",
        "avgDuration",
        "minDuration",
        "maxDuration",
        "p50Duration",
        "p90Duration",
        "p95Duration",
        "p99Duration",
        "count",
    ] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/telemetry/traces/analytics",
            &hdrs,
            Some(json!({
                "startTime": start,
                "endTime": end,
                "chartType": "toplist",
                "metric": metric,
                "groupBy": ["name"]
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "traces toplist {metric}: {body}");
    }
    for (col, dir) in [
        ("errorCount", "asc"),
        ("avg", "desc"),
        ("p50", "desc"),
        ("p90", "desc"),
        ("p95", "desc"),
        ("p99", "desc"),
        ("min", "asc"),
        ("max", "desc"),
        ("group", "asc"),
        ("count", "desc"),
    ] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/telemetry/traces/analytics",
            &hdrs,
            Some(json!({
                "startTime": start,
                "endTime": end,
                "chartType": "table",
                "groupBy": ["name", "attributes.http.route"],
                "tableSort": { "column": col, "direction": dir }
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "traces table {col}: {body}");
    }

    // 3. MutableMetricItem attributes, attribute-values (with searchText), and facets
    for (path, payload) in [
        (
            "/telemetry/metrics/get-attributes",
            json!({ "startTime": start, "endTime": end, "metricName": "oneuptime.monitor.status" }),
        ),
        (
            "/telemetry/metrics/get-attribute-values",
            json!({
                "startTime": start,
                "endTime": end,
                "metricName": "oneuptime.monitor.status",
                "attributeKey": "monitor.region",
                "searchText": "us-east"
            }),
        ),
        (
            "/telemetry/metrics/get-attribute-values",
            json!({
                "startTime": start,
                "endTime": end,
                "metricName": "http.server.duration",
                "attributeKey": "http.method",
                "searchText": "GET"
            }),
        ),
        (
            "/telemetry/metrics/facets",
            json!({
                "startTime": start,
                "endTime": end,
                "metricNames": ["oneuptime.monitor.status"],
                "facetKeys": ["metricPointType", "monitor.region"],
                "attributes": { "monitor.region": "us-east-1" },
                "facetSearchText": { "monitor.region": "us" }
            }),
        ),
    ] {
        let (st, body) = send_json(&router, Method::POST, path, &hdrs, Some(payload)).await?;
        assert_eq!(st, StatusCode::OK, "{path}: {body}");
    }

    // 4. Profiles: service-hot-spots, monitor-preview (with functionName), trace-presence (singular, plural, empty)
    let (st_hs, body_hs) = send_json(
        &router,
        Method::POST,
        "/telemetry/profiles/service-hot-spots",
        &hdrs,
        Some(json!({
            "serviceIds": ["svc-1", "svc-2"],
            "startTime": start,
            "endTime": end
        })),
    )
    .await?;
    assert_eq!(st_hs, StatusCode::OK, "hot-spots: {body_hs}");
    let too_many_svcs: Vec<String> = (0..55).map(|i| format!("svc-{i}")).collect();
    let (st_hs_err, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/profiles/service-hot-spots",
        &hdrs,
        Some(json!({ "serviceIds": too_many_svcs })),
    )
    .await?;
    assert_eq!(st_hs_err, StatusCode::BAD_REQUEST);

    let (st_mp, body_mp) = send_json(
        &router,
        Method::POST,
        "/telemetry/profiles/monitor-preview",
        &hdrs,
        Some(json!({
            "startTime": start,
            "endTime": end,
            "functionName": "hot_fn"
        })),
    )
    .await?;
    assert_eq!(st_mp, StatusCode::OK, "monitor-preview: {body_mp}");

    for payload in [
        json!({ "traceId": "trace-1", "spanIds": ["sp-1"], "startTime": start, "endTime": end }),
        json!({ "traceIds": ["trace-1", "trace-2"] }),
        json!({}),
    ] {
        let (st_tp, body_tp) = send_json(
            &router,
            Method::POST,
            "/telemetry/profiles/trace-presence",
            &hdrs,
            Some(payload),
        )
        .await?;
        assert_eq!(st_tp, StatusCode::OK, "trace-presence: {body_tp}");
    }

    // 5. Session Replay list (ALL filter clauses, cursors, search validation) + user-flow scopes (Session, Visitor, User)
    let full_filters = json!({
        "hasError": true,
        "hasFrustration": true,
        "isFinalized": true,
        "hasIdentifiedUser": true,
        "hasTraces": true,
        "isPlayable": true,
        "triggerReasons": ["error"],
        "browserNames": ["Chrome"],
        "osNames": ["Linux"],
        "deviceTypes": ["desktop"],
        "countryCodes": ["US"],
        "identifiedUserRef": "alice@example.com",
        "identifiedUserKey": "uk-1",
        "visitorId": "0123456789abcdef0123456789abcdef",
        "route": "/checkout",
        "customSignalName": "slow_api",
        "minDurationMs": 1000,
        "urlPrefix": "/home",
        "tags": { "tier": "pro" },
        "search": "checkout"
    });
    for (sort_by, cursor) in [
        (
            "startTime",
            json!({ "sessionId": "sess-9", "startTimeUnixMs": 1_777_629_600_000i64 }),
        ),
        (
            "durationMs",
            json!({ "sessionId": "sess-9", "sortBy": "durationMs", "sortValue": 300_000 }),
        ),
        (
            "errorCount",
            json!({ "sessionId": "sess-9", "sortBy": "errorCount", "sortValue": 2 }),
        ),
        (
            "frustration",
            json!({ "sessionId": "sess-9", "sortBy": "frustration", "sortValue": 2 }),
        ),
    ] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/list",
            &hdrs,
            Some(json!({
                "rumApplicationId": app_id,
                "startTime": start,
                "endTime": end,
                "sortBy": sort_by,
                "cursor": cursor,
                "filters": full_filters
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "replay list {sort_by}: {body}");
    }
    // Invalid cursor mismatch & search > max window days -> 400
    let (st_bad_cur, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/list",
        &hdrs,
        Some(json!({
            "rumApplicationId": app_id,
            "startTime": start,
            "endTime": end,
            "sortBy": "durationMs",
            "cursor": { "sessionId": "s", "sortBy": "errorCount", "sortValue": 1 }
        })),
    )
    .await?;
    assert_eq!(st_bad_cur, StatusCode::BAD_REQUEST);
    let long_start = (now - ChronoDuration::days(60)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let (st_bad_search, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/list",
        &hdrs,
        Some(json!({
            "rumApplicationId": app_id,
            "startTime": long_start,
            "endTime": end,
            "filters": { "search": "checkout" }
        })),
    )
    .await?;
    assert_eq!(st_bad_search, StatusCode::BAD_REQUEST);

    // User flow across Session, Visitor, User scopes
    for scope_body in [
        json!({ "rumApplicationId": app_id, "startTime": start, "endTime": end, "filters": { "sessionId": "sess-1" } }),
        json!({ "rumApplicationId": app_id, "startTime": start, "endTime": end, "filters": { "visitorId": "0123456789abcdef0123456789abcdef" } }),
        json!({ "rumApplicationId": app_id, "startTime": start, "endTime": end, "filters": { "identifiedUserKey": "ab".repeat(32) } }),
    ] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/user-flow",
            &hdrs,
            Some(scope_body),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "user-flow: {body}");
    }

    // 6. Product Analytics funnel (session and custom steps, multi-person, empty steps 400)
    let (st_f, body_f) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/funnel",
        &hdrs,
        Some(json!({
            "rumApplicationId": app_id,
            "startTime": start,
            "endTime": end,
            "windowMs": 86_400_000,
            "steps": [
                { "kind": "session" },
                { "kind": "custom", "name": "checkout" },
                { "kind": "custom", "name": "purchase" }
            ]
        })),
    )
    .await?;
    assert_eq!(st_f, StatusCode::OK, "pa funnel: {body_f}");
    let (st_f_empty, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/funnel",
        &hdrs,
        Some(json!({
            "rumApplicationId": app_id,
            "startTime": start,
            "endTime": end,
            "steps": []
        })),
    )
    .await?;
    assert_eq!(st_f_empty, StatusCode::BAD_REQUEST);
    Ok(())
}

#[tokio::test]
async fn mutable_metrics_drop_filter_replay_chunks_and_pa_retention_cover_all_branches(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    let hdrs = owner_headers();
    let app_id = "22222222-2222-2222-2222-222222222222";
    let start = "2026-06-01T00:00:00.000Z";
    let end = "2026-06-01T12:00:00.000Z";

    // 1. MutableMetricItem attributes, attribute-values (with searchText), and facets (column + attribute)
    mock.set_responder(|req| {
        if req.contains("AS attributeKey") {
            (200, ndjson(&[json!({ "attributeKey": "env" })]))
        } else if req.contains("AS attributeValue") {
            (200, ndjson(&[json!({ "attributeValue": "prod" })]))
        } else if req.contains("AS value, count() AS count") {
            (200, ndjson(&[json!({ "value": "prod", "count": 5 })]))
        } else {
            (
                200,
                ndjson(&[json!({ "totalLogs": 100, "matchingLogs": 25 })]),
            )
        }
    });
    let (st_ma, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/metrics/get-attributes",
        &hdrs,
        Some(
            json!({ "startTime": start, "endTime": end, "metricName": "oneuptime.incident.count" }),
        ),
    )
    .await?;
    assert_eq!(st_ma, StatusCode::OK);
    let (st_mv, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/metrics/get-attribute-values",
        &hdrs,
        Some(json!({
            "startTime": start,
            "endTime": end,
            "metricName": "oneuptime.incident.count",
            "attributeKey": "env",
            "searchText": "pr"
        })),
    )
    .await?;
    assert_eq!(st_mv, StatusCode::OK);
    let (st_mf, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/metrics/facets",
        &hdrs,
        Some(json!({
            "startTime": start,
            "endTime": end,
            "metricNames": ["oneuptime.incident.count"],
            "facetKeys": ["metricPointType", "env"],
            "attributes": { "region": "us-east" }
        })),
    )
    .await?;
    assert_eq!(st_mf, StatusCode::OK);

    // 2. A drop filter written with operators ingest does not know takes nothing there, and is
    // counted as nothing here.
    let (st_df, body_df) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/drop-filter-estimate",
        &hdrs,
        Some(json!({
            "startTime": start,
            "endTime": end,
            "filterQuery": "severity=ERROR AND severityNumber!=10 AND body CONTAINS 'timeout' AND message NOT CONTAINS 'ok' AND traceId ILIKE 'abc%' AND spanId LIKE 'def%' AND serviceId MATCHES '^123' AND attributes['http.method']=GET AND attributes.env:prod AND bareword"
        })),
    )
    .await?;
    assert_eq!(st_df, StatusCode::OK, "drop-filter: {body_df}");
    let asked = mock.requests.lock().clone();
    let matching: Vec<String> = asked
        .iter()
        .map(|request| inlined_statement(request))
        .filter(|statement| statement.contains("AS matchingLogs"))
        .collect();
    assert_eq!(matching.len(), 1, "{asked:?}");
    assert!(matching[0].contains(" AND 0"), "{matching:?}");

    // 3. Session replay chunks with oversized payload triggering omitted-chunks header + multi-app 400 + 404
    let huge_chunk = "x".repeat(5 * 1024 * 1024);
    let huge_clone = huge_chunk.clone();
    mock.set_responder(move |req| {
        if req.contains("FROM") && req.contains("RumSessionV1") {
            (200, ndjson(&[json!({ "sessionApp": app_id })]))
        } else {
            (
                200,
                ndjson(&[
                    json!({ "chunkIndex": 0, "payload": huge_clone }),
                    json!({ "chunkIndex": 1, "payload": huge_clone }),
                ]),
            )
        }
    });
    let (st_ch, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/chunks",
        &hdrs,
        Some(json!({
            "rumApplicationId": app_id,
            "sessionId": "sess-1",
            "tabId": "tab-1",
            "chunkIndexes": [0, 1]
        })),
    )
    .await?;
    assert_eq!(st_ch, StatusCode::OK);

    // Multi-app conflict without rumApplicationId -> 400
    mock.set_responder(|_| {
        (
            200,
            ndjson(&[
                json!({ "sessionApp": "22222222-2222-2222-2222-222222222222" }),
                json!({ "sessionApp": "33333333-3333-3333-3333-333333333333" }),
            ]),
        )
    });
    let (st_multi, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/chunks",
        &hdrs,
        Some(json!({ "sessionId": "sess-1", "tabId": "tab-1", "chunkIndexes": [0] })),
    )
    .await?;
    assert_eq!(st_multi, StatusCode::BAD_REQUEST);

    // Not found -> 404
    mock.set_responder(|_| (200, String::new()));
    let (st_nf, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/chunks",
        &hdrs,
        Some(json!({ "sessionId": "missing", "tabId": "tab-1", "chunkIndexes": [0] })),
    )
    .await?;
    assert_eq!(st_nf, StatusCode::NOT_FOUND);

    // 4. User-flow: identifiedUserRef (valid + >512 bad data) + chunkless header/entryUrl fallback
    mock.set_responder(|req| {
        if req.contains("RumSessionChunkV1") {
            (200, String::new())
        } else {
            (
                200,
                ndjson(&[
                    json!({
                        "flowSessionId": "s-hdr",
                        "flowIdentifiedUserKey": "uk-1",
                        "flowVisitorId": "vis-1",
                        "flowIdentifiedUserLabel": "alice@example.com",
                        "flowHeaderRoutes": ["/a", "/b", "/b", "/c"],
                        "flowEntryUrl": "/entry",
                        "flowDurationMs": 5000,
                        "flowErrorCount": 1,
                        "flowFrustrationCount": 0,
                        "flowIsFinalized": true,
                        "flowChunkCount": 1,
                        "flowSealedReason": "",
                        "flowStartUnixMs": 1_700_000_000_000i64,
                        "flowDeviceType": "desktop",
                        "flowBrowserName": "Chrome",
                        "flowCountryCode": "US"
                    }),
                    json!({
                        "flowSessionId": "s-entry",
                        "flowIdentifiedUserKey": "",
                        "flowVisitorId": "vis-2",
                        "flowIdentifiedUserLabel": "",
                        "flowHeaderRoutes": [],
                        "flowEntryUrl": "/landing",
                        "flowDurationMs": 1000,
                        "flowErrorCount": 0,
                        "flowFrustrationCount": 0,
                        "flowIsFinalized": true,
                        "flowChunkCount": 0,
                        "flowSealedReason": "recording-lost",
                        "flowStartUnixMs": 1_700_000_010_000i64,
                        "flowDeviceType": "mobile",
                        "flowBrowserName": "Safari",
                        "flowCountryCode": "GB"
                    }),
                ]),
            )
        }
    });
    let (st_uf_ref, body_uf_ref) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/user-flow",
        &hdrs,
        Some(json!({
            "rumApplicationId": app_id,
            "startTime": start,
            "endTime": end,
            "filters": { "identifiedUserRef": "alice@example.com" }
        })),
    )
    .await?;
    assert_eq!(st_uf_ref, StatusCode::OK, "user-flow ref: {body_uf_ref}");
    let long_ref = "u".repeat(600);
    let (st_uf_bad, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/user-flow",
        &hdrs,
        Some(json!({
            "rumApplicationId": app_id,
            "startTime": start,
            "endTime": end,
            "filters": { "identifiedUserRef": long_ref }
        })),
    )
    .await?;
    assert_eq!(st_uf_bad, StatusCode::BAD_REQUEST);

    // 5. Product Analytics retention (cohort computation + startEvent/returnEvent + all segment filter fields)
    mock.set_responder(|req| {
        if req.contains("AS paPeriods") {
            (
                200,
                ndjson(&[json!({
                    "paPeriods": ["2026-06-01", "2026-06-02", "2026-06-03"]
                })]),
            )
        } else if req.contains("GROUP BY paCohortText, paOffsetValue") {
            (
                200,
                ndjson(&[
                    json!({ "paCohortText": "2026-06-01", "paOffsetValue": -1, "paPeople": 2 }),
                    json!({ "paCohortText": "2026-06-01", "paOffsetValue": 1, "paPeople": 1 }),
                    json!({ "paCohortText": "2026-06-01", "paOffsetValue": 2, "paPeople": 1 }),
                ]),
            )
        } else if req.contains("AS paUserKey") {
            (
                200,
                ndjson(&[json!({ "paUserKey": "uk-1", "paLabelText": "Alice" })]),
            )
        } else {
            (
                200,
                ndjson(&[json!({
                    "personKey": "u:uk-1",
                    "identifiedUserKey": "uk-1",
                    "visitorId": "vis-1",
                    "events": 5,
                    "sessions": 2,
                    "firstSeen": "2026-06-01 01:00:00",
                    "lastSeen": "2026-06-01 05:00:00",
                    "lastPage": "/home",
                    "deviceType": "desktop",
                    "browserName": "Chrome",
                    "countryCode": "US"
                })]),
            )
        }
    });
    let (st_ret, body_ret) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/retention",
        &hdrs,
        Some(json!({
            "rumApplicationId": app_id,
            "startTime": "2026-06-01T00:00:00.000Z",
            "endTime": "2026-06-05T00:00:00.000Z",
            "period": "day",
            "timeZone": "UTC",
            "startEvent": { "kind": "custom", "name": "signup" },
            "returnEvent": { "kind": "custom", "name": "purchase" },
            "filters": [
                { "field": "deviceType", "value": "desktop" },
                { "field": "browser", "value": "Chrome" },
                { "field": "operatingSystem", "value": "Linux" },
                { "field": "country", "value": "US" },
                { "field": "appVersion", "value": "1.0.0" }
            ]
        })),
    )
    .await?;
    assert_eq!(st_ret, StatusCode::OK, "pa retention: {body_ret}");
    let ret_json: Value = serde_json::from_str(&body_ret)?;
    assert_eq!(ret_json["cohorts"].as_array().map(Vec::len), Some(3));
    assert_eq!(ret_json["cohorts"][0]["people"], json!(2));
    assert_eq!(ret_json["cohorts"][0]["returning"], json!([0, 1, 1]));
    assert_eq!(ret_json["cohorts"][2]["returning"], json!([0, null, null]));

    // The other fields of a segment (page, property, userProperty), and one the events do not have
    let (st_ret2, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/retention",
        &hdrs,
        Some(json!({
            "rumApplicationId": app_id,
            "startTime": start,
            "endTime": end,
            "startEvent": { "kind": "session" },
            "returnEvent": { "kind": "session" },
            "filters": [
                { "field": "page", "value": "/home" },
                { "field": "property", "key": "plan", "value": "pro" },
                { "field": "userProperty", "key": "tier", "value": "enterprise" }
            ]
        })),
    )
    .await?;
    assert_eq!(st_ret2, StatusCode::OK);
    let (st_ret_bad, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/retention",
        &hdrs,
        Some(json!({
            "rumApplicationId": app_id,
            "startTime": start,
            "endTime": end,
            "startEvent": { "kind": "session" },
            "returnEvent": { "kind": "session" },
            "filters": [{ "field": "bogusField", "value": "x" }]
        })),
    )
    .await?;
    assert_eq!(st_ret_bad, StatusCode::BAD_REQUEST);

    // Product analytics people (triggers fetch_identified_user_labels)
    let (st_ppl, body_ppl) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/people",
        &hdrs,
        Some(json!({
            "rumApplicationId": app_id,
            "startTime": start,
            "endTime": end,
            "search": "alice"
        })),
    )
    .await?;
    assert_eq!(st_ppl, StatusCode::OK, "pa people: {body_ppl}");

    // Product analytics summary, trend, breakdown, event-names, event-trend, event-breakdown, event-properties, person
    for (path, payload) in [
        (
            "/telemetry/rum/product-analytics/summary",
            json!({ "rumApplicationId": app_id, "startTime": start, "endTime": end }),
        ),
        (
            "/telemetry/rum/product-analytics/trend",
            json!({ "rumApplicationId": app_id, "startTime": start, "endTime": end, "granularity": "hour" }),
        ),
        (
            "/telemetry/rum/product-analytics/breakdown",
            json!({ "rumApplicationId": app_id, "startTime": start, "endTime": end, "dimension": "browser" }),
        ),
        (
            "/telemetry/rum/product-analytics/event-names",
            json!({ "rumApplicationId": app_id, "startTime": start, "endTime": end }),
        ),
        (
            "/telemetry/rum/product-analytics/event-trend",
            json!({ "rumApplicationId": app_id, "startTime": start, "endTime": end, "event": { "kind": "custom", "name": "signup" } }),
        ),
        (
            "/telemetry/rum/product-analytics/event-breakdown",
            json!({ "rumApplicationId": app_id, "startTime": start, "endTime": end, "event": { "kind": "custom", "name": "signup" }, "breakdown": { "field": "property", "key": "plan" } }),
        ),
        (
            "/telemetry/rum/product-analytics/event-properties",
            json!({ "rumApplicationId": app_id, "startTime": start, "endTime": end, "event": { "kind": "custom", "name": "signup" } }),
        ),
        (
            "/telemetry/rum/product-analytics/person",
            json!({ "rumApplicationId": app_id, "startTime": start, "endTime": end, "personKey": format!("v:{}", "0f".repeat(16)) }),
        ),
    ] {
        let (st, body) = send_json(&router, Method::POST, path, &hdrs, Some(payload)).await?;
        assert_eq!(st, StatusCode::OK, "{path}: {body}");
    }

    // 6. Session replay users (start>end 400, bad cursor 400, valid cursor + multi-app + has_more)
    mock.set_responder(|_| {
        (
            200,
            ndjson(&[
                json!({
                    "uGroupKey": "u:uk-1",
                    "uKind": "identified",
                    "uIdentifiedUserKey": "uk-1",
                    "uVisitorId": "vis-1",
                    "uSessionCount": 3,
                    "uLiveSessionCount": 1,
                    "uFirstSeenUnixMs": 1_700_000_000_000i64,
                    "uLastSeenUnixMs": 1_700_000_050_000i64,
                    "uTotalDurationMs": 9000,
                    "uErrorCount": 1,
                    "uFrustrationCount": 2,
                    "uErrorSessionCount": 1,
                    "uPageCount": 5,
                    "uLastSessionId": "s1",
                    "uLastEntryUrl": "/home",
                    "uBrowserName": "Chrome",
                    "uBrowserVersion": "120",
                    "uOsName": "Linux",
                    "uDeviceType": "desktop",
                    "uCountryCode": "US",
                    "uLabel": "Alice",
                    "uTraits": {}
                }),
                json!({
                    "uGroupKey": "v:vis-2",
                    "uKind": "visitor",
                    "uIdentifiedUserKey": "",
                    "uVisitorId": "vis-2",
                    "uSessionCount": 1,
                    "uLiveSessionCount": 0,
                    "uFirstSeenUnixMs": 1_700_000_000_000i64,
                    "uLastSeenUnixMs": 1_700_000_010_000i64,
                    "uTotalDurationMs": 2000,
                    "uErrorCount": 0,
                    "uFrustrationCount": 0,
                    "uErrorSessionCount": 0,
                    "uPageCount": 1,
                    "uLastSessionId": "s2",
                    "uLastEntryUrl": "/about",
                    "uBrowserName": "Safari",
                    "uBrowserVersion": "17",
                    "uOsName": "iOS",
                    "uDeviceType": "mobile",
                    "uCountryCode": "GB",
                    "uLabel": "",
                    "uTraits": {}
                }),
            ]),
        )
    });
    let (st_u_ok, b_u_ok) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/users",
        &hdrs,
        Some(json!({
            "rumApplicationId": app_id,
            "startTime": start,
            "endTime": end,
            "limit": 1,
            "cursor": { "lastSeenUnixMs": 1_700_000_090_000i64, "groupKey": "z" }
        })),
    )
    .await?;
    assert_eq!(st_u_ok, StatusCode::OK, "replay users: {b_u_ok}");
    for bad_users in [
        json!({ "startTime": start, "endTime": end }),
        json!({ "rumApplicationIds": [app_id], "startTime": start, "endTime": end }),
        json!({ "rumApplicationId": app_id, "startTime": end, "endTime": start }),
        json!({ "rumApplicationId": app_id, "startTime": start, "endTime": end, "cursor": "bad" }),
        json!({ "rumApplicationId": app_id, "startTime": start, "endTime": end, "cursor": { "groupKey": "x" } }),
        json!({ "rumApplicationId": app_id, "startTime": start, "endTime": end, "cursor": { "lastSeenUnixMs": 100 } }),
    ] {
        let (st, _) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/users",
            &hdrs,
            Some(bad_users),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // Session replay summaries & resolve: from 1 to 200 ids, each of at most 128 characters
    let too_many_sids: Vec<String> = (0..205).map(|i| format!("s-{i}")).collect();
    for path in [
        "/telemetry/rum/session-replay/summaries",
        "/telemetry/rum/session-replay/resolve",
    ] {
        for (session_ids, expected) in [
            (json!([]), StatusCode::BAD_REQUEST),
            (json!(["s1", "s2"]), StatusCode::OK),
            (json!(too_many_sids), StatusCode::BAD_REQUEST),
            (json!(["x".repeat(150)]), StatusCode::BAD_REQUEST),
        ] {
            let (st, body) = send_json(
                &router,
                Method::POST,
                path,
                &hdrs,
                Some(json!({ "rumApplicationId": app_id, "sessionIds": session_ids })),
            )
            .await?;
            assert_eq!(st, expected, "{path}: {body}");
        }
    }

    // 7. LLM metric-usage & usage (with dimension + populated rows)
    mock.set_responder(move |req| {
        if req.contains("MetricItemV3") {
            (
                200,
                ndjson(&[json!({
                    "grp": "gpt-4o",
                    "inputTokens": 500.0,
                    "outputTokens": 200.0,
                    "costUsd": 0.12,
                    "costPoints": 3,
                    "tokenPoints": 5
                })]),
            )
        } else {
            (
                200,
                ndjson(&[json!({
                    "grp": "openai",
                    "serviceId": app_id,
                    "calls": 10,
                    "erroredCalls": 1,
                    "inputTokens": 500,
                    "outputTokens": 200,
                    "totalTokens": 700,
                    "costUsd": 0.12
                })]),
            )
        }
    });
    for (path, dim) in [
        ("/telemetry/llm/metric-usage", "model"),
        ("/telemetry/llm/metric-usage", "none"),
        ("/telemetry/llm/usage", "provider"),
        ("/telemetry/llm/usage", "none"),
    ] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            path,
            &hdrs,
            Some(json!({ "startTime": start, "endTime": end, "dimension": dim })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{path} {dim}: {body}");
    }

    // 8. Profiles endpoints (flamegraph, function-list, diff-flamegraph, function-focus, breakdown, function-comparison, profile-types, service-activity)
    mock.set_responder(move |_| {
        (
            200,
            ndjson(&[json!({
                "profileType": "cpu",
                "unit": "nanoseconds",
                "periodType": "cpu",
                "stacktrace": ["main@main.rs:10", "work@work.rs:20"],
                "frameTypes": ["app", "app"],
                "totalValue": 500,
                "sampleCount": 10,
                "windowTotal": 500,
                "windowSamples": 10,
                "primaryEntityId": app_id,
                "bucket": "2026-06-01 00:00:00",
                "cnt": 5
            })]),
        )
    });
    for (path, payload) in [
        (
            "/telemetry/profiles/flamegraph",
            json!({ "startTime": start, "endTime": end, "profileType": "cpu" }),
        ),
        (
            "/telemetry/profiles/function-list",
            json!({ "startTime": start, "endTime": end, "profileType": "cpu", "searchText": "work" }),
        ),
        (
            "/telemetry/profiles/diff-flamegraph",
            json!({
                "baselineStartTime": start,
                "baselineEndTime": end,
                "comparisonStartTime": start,
                "comparisonEndTime": end,
                "profileType": "cpu"
            }),
        ),
        (
            "/telemetry/profiles/function-focus",
            json!({ "startTime": start, "endTime": end, "functionName": "work" }),
        ),
        (
            "/telemetry/profiles/breakdown",
            json!({ "startTime": start, "endTime": end, "breakdownBy": "service" }),
        ),
        (
            "/telemetry/profiles/function-comparison",
            json!({
                "beforeStartTime": start,
                "beforeEndTime": end,
                "afterStartTime": start,
                "afterEndTime": end
            }),
        ),
        (
            "/telemetry/profiles/profile-types",
            json!({ "startTime": start, "endTime": end }),
        ),
        (
            "/telemetry/profiles/service-activity",
            json!({ "startTime": start, "endTime": end }),
        ),
        (
            "/telemetry/exceptions/histogram",
            json!({ "startTime": start, "endTime": end }),
        ),
        (
            "/telemetry/exceptions/facets",
            json!({ "startTime": start, "endTime": end }),
        ),
        (
            "/telemetry/exceptions/session-count",
            json!({ "startTime": start, "endTime": end }),
        ),
        (
            "/telemetry/exceptions/monitor-preview",
            json!({ "startTime": start, "endTime": end }),
        ),
        (
            "/telemetry/exceptions/monitor-preview/list",
            json!({ "startTime": start, "endTime": end }),
        ),
        (
            "/telemetry/metrics/has-exemplars",
            json!({ "startTime": start, "endTime": end, "metricNames": ["http.duration"] }),
        ),
        (
            "/telemetry/metrics/for-trace",
            json!({ "startTime": start, "endTime": end, "traceId": "0123456789abcdef0123456789abcdef" }),
        ),
    ] {
        let (st, body) = send_json(&router, Method::POST, path, &hdrs, Some(payload)).await?;
        assert_eq!(st, StatusCode::OK, "{path}: {body}");
    }

    // 9. Validation & edge branches: replay chunks/user-flow/for-exception/target/ingest-status,
    // product-analytics breakdown/people/funnel, LLM conversations start>end
    for (path, payload, expected) in [
        (
            "/telemetry/rum/session-replay/chunks",
            json!({ "sessionId": "s1", "tabId": "t1", "chunkIndexes": [-1] }),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/telemetry/rum/session-replay/chunks",
            json!({ "sessionId": "s1", "tabId": "t1", "chunkIndexes": [0, 1, 2, 3, 4, 5, 6, 7, 8] }),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/telemetry/rum/session-replay/user-flow",
            json!({ "rumApplicationId": app_id, "startTime": end, "endTime": start }),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/telemetry/rum/session-replay/for-exception",
            json!({ "fingerprint": "fp-1", "primaryEntityType": "BogusType", "primaryEntityId": app_id }),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/telemetry/rum/session-replay/for-exception",
            json!({ "fingerprint": "fp-1", "primaryEntityType": "OpenTelemetry" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/telemetry/rum/session-replay/target",
            json!({ "rumApplicationId": app_id, "userRef": "x".repeat(600) }),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/telemetry/rum/product-analytics/breakdown",
            json!({ "rumApplicationId": app_id, "startTime": start, "endTime": end, "dimension": "appVersion" }),
            StatusCode::OK,
        ),
        (
            "/telemetry/rum/product-analytics/breakdown",
            json!({ "rumApplicationId": app_id, "startTime": start, "endTime": end, "dimension": "entryPage" }),
            StatusCode::OK,
        ),
        (
            "/telemetry/rum/product-analytics/breakdown",
            json!({ "rumApplicationId": app_id, "startTime": start, "endTime": end, "dimension": "page" }),
            StatusCode::OK,
        ),
        (
            "/telemetry/rum/product-analytics/breakdown",
            json!({ "rumApplicationId": app_id, "startTime": start, "endTime": end, "dimension": "bogus" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/telemetry/rum/product-analytics/people",
            json!({ "rumApplicationId": app_id, "startTime": start, "endTime": end, "cursor": start }),
            StatusCode::OK,
        ),
        (
            "/telemetry/rum/product-analytics/people",
            json!({ "rumApplicationId": app_id, "startTime": start, "endTime": end, "search": "a".repeat(201) }),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/telemetry/rum/product-analytics/funnel",
            json!({ "rumApplicationId": app_id, "startTime": start, "endTime": end }),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/telemetry/llm/conversations",
            json!({ "startTime": end, "endTime": start }),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (st, body) = send_json(&router, Method::POST, path, &hdrs, Some(payload)).await?;
        assert_eq!(st, expected, "{path}: {body}");
    }

    // User flow + ingest-status with recorderCapabilities
    mock.set_responder(|_| {
        (
            200,
            ndjson(&[json!({
                "flowSessionId": "s-multi",
                "flowStartUnixMs": 1_700_000_000_000i64,
                "recorderCapabilities": "dom,network,console",
                "sessionCount": 3,
                "hasError": 1
            })]),
        )
    });
    let (st_ufm, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/user-flow",
        &hdrs,
        Some(json!({ "rumApplicationId": app_id, "startTime": start, "endTime": end })),
    )
    .await?;
    assert_eq!(st_ufm, StatusCode::OK);
    let (st_is, _) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/session-replay/ingest-status",
        &hdrs,
        Some(json!({ "rumApplicationId": app_id })),
    )
    .await?;
    assert_eq!(st_is, StatusCode::OK);

    // 10. Product analytics people filters (new, returning, signed-in, anonymous, dormant, all)
    for flt in [
        "new",
        "returning",
        "signed-in",
        "anonymous",
        "dormant",
        "all",
    ] {
        let (st, b) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/product-analytics/people",
            &hdrs,
            Some(json!({
                "rumApplicationId": app_id,
                "startTime": start,
                "endTime": end,
                "filter": flt
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "pa people filter={flt}: {b}");
    }

    // Profiles: breakdownBy=profileType, diff-flamegraph of one type,
    // function-comparison with new & gone functions, service-hot-spots with empty functions
    mock.set_responder(|req| {
        if let Some(answer) = profile_window(req, &["fn_a@a.rs:1"], 80) {
            answer
        } else if req.contains("GROUP BY primaryEntityId") {
            (200, ndjson(&[json!({ "primaryEntityId": "22222222-2222-2222-2222-222222222222", "totalValue": 100, "sampleCount": 5 })]))
        } else {
            (
                200,
                ndjson(&[
                    json!({ "value": "cpu", "totalValue": 50, "sampleCount": 3, "functionName": "fn_a", "fileName": "a.rs", "lineNumber": 1, "selfValue": 20 }),
                    json!({ "value": "heap", "totalValue": 30, "sampleCount": 2, "functionName": "fn_b", "fileName": "b.rs", "lineNumber": 2, "selfValue": 15 }),
                ]),
            )
        }
    });
    for (path, payload) in [
        (
            "/telemetry/profiles/breakdown",
            json!({ "startTime": start, "endTime": end, "breakdownBy": "profileType" }),
        ),
        (
            "/telemetry/profiles/diff-flamegraph",
            json!({
                "baselineStartTime": start,
                "baselineEndTime": end,
                "comparisonStartTime": start,
                "comparisonEndTime": end,
                "profileType": "cpu"
            }),
        ),
        (
            "/telemetry/profiles/service-hot-spots",
            json!({ "startTime": start, "endTime": end }),
        ),
        (
            "/telemetry/traces/analytics",
            json!({ "startTime": start, "endTime": end, "groupBy": ["statusCode"], "metric": "count" }),
        ),
    ] {
        let (st, b) = send_json(&router, Method::POST, path, &hdrs, Some(payload)).await?;
        assert_eq!(st, StatusCode::OK, "{path}: {b}");
    }

    // Session replay list with limit=1 returning 2 rows -> builds nextCursor (startTime & durationMs)
    mock.set_responder(|_| {
        (
            200,
            ndjson(&[
                json!({ "sessionId": "s1", "sRumApplicationId": "22222222-2222-2222-2222-222222222222", "sStartTime": "2026-06-01 00:00:00.000", "sDurationMs": 5000 }),
                json!({ "sessionId": "s2", "sRumApplicationId": "22222222-2222-2222-2222-222222222222", "sStartTime": "2026-06-01 00:01:00.000", "sDurationMs": 4000 }),
            ]),
        )
    });
    for sb in ["startTime", "durationMs"] {
        let (st, b) = send_json(
            &router,
            Method::POST,
            "/telemetry/rum/session-replay/list",
            &hdrs,
            Some(json!({ "rumApplicationId": app_id, "startTime": start, "endTime": end, "limit": 1, "sortBy": sb })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "list cursor {sb}: {b}");
    }

    // AuditLog get-list with minimal select (triggers added_audit_cols strip!)
    mock.set_responder(|_| {
        (
            200,
            ndjson(&[json!({
                "_id": "11111111-1111-1111-1111-111111111111",
                "projectId": TEST_TENANT_ID,
                "resourceType": "Monitor",
                "changes": []
            })]),
        )
    });
    let (st_al, b_al) = send_json(
        &router,
        Method::POST,
        "/audit-log/get-list",
        &hdrs,
        Some(json!({ "query": {}, "select": { "_id": true }, "limit": 10, "skip": 0 })),
    )
    .await?;
    assert_eq!(st_al, StatusCode::OK, "audit-log minimal select: {b_al}");

    Ok(())
}

// ============================================================================
// Audit Round 3 — Track 6 Phase 1 Regression Tests (#16586, #16593, #16594)
// ============================================================================

async fn insert_ch_rows(
    ch_client: &ou_db_ch::ClickHouseClient,
    table: &str,
    rows: &[Value],
) -> Result<(), Box<dyn std::error::Error>> {
    let payload = ndjson(rows);
    ch_client
        .insert_json_each_row_bytes(table, payload.as_bytes())
        .await?;
    Ok(())
}

#[tokio::test]
async fn r3_t6_02_virtual_resource_facets_service_scoping_and_timeout_vs_error(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_ch_db, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let state = Arc::new(AnalyticsApiState::new(
        ch_client.clone(),
        Arc::new(HeaderCallers),
    ));
    let router = analytics_router(state);
    let hdrs = owner_headers();

    let now = Utc::now();
    let ts = format_clickhouse_datetime(now - ChronoDuration::minutes(5));
    let start = (now - ChronoDuration::minutes(30)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let end = (now + ChronoDuration::minutes(5)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let retention = format_clickhouse_datetime(now + ChronoDuration::days(7));

    let svc_id = Uuid::new_v4().to_string();
    let host_id = Uuid::new_v4().to_string();
    let k8s_id = Uuid::new_v4().to_string();
    let db_id = Uuid::new_v4().to_string();

    // Insert LogItemV3 rows across Service, Host, KubernetesCluster, and DatabaseServer.
    insert_ch_rows(
        &ch_client,
        "LogItemV3",
        &[
                json!({
                    "_id": Uuid::new_v4().to_string(),
                    "createdAt": ts,
                    "projectId": TEST_TENANT_ID,
                    "primaryEntityId": svc_id,
                    "primaryEntityType": "OpenTelemetry",
                    "time": ts,
                    "timeUnixNano": (now - ChronoDuration::minutes(5)).timestamp_nanos_opt().unwrap_or(0),
                    "severityText": "ERROR",
                    "severityNumber": 17,
                    "body": "checkout timeout",
                    "retentionDate": retention,
                    "attributes": {},
                    "attributeKeys": []
                }),
                json!({
                    "_id": Uuid::new_v4().to_string(),
                    "createdAt": ts,
                    "projectId": TEST_TENANT_ID,
                    "primaryEntityId": host_id,
                    "primaryEntityType": "Host",
                    "time": ts,
                    "timeUnixNano": (now - ChronoDuration::minutes(5)).timestamp_nanos_opt().unwrap_or(0),
                    "severityText": "WARN",
                    "severityNumber": 13,
                    "body": "disk high",
                    "retentionDate": retention,
                    "attributes": {},
                    "attributeKeys": []
                }),
                json!({
                    "_id": Uuid::new_v4().to_string(),
                    "createdAt": ts,
                    "projectId": TEST_TENANT_ID,
                    "primaryEntityId": k8s_id,
                    "primaryEntityType": "KubernetesCluster",
                    "time": ts,
                    "timeUnixNano": (now - ChronoDuration::minutes(5)).timestamp_nanos_opt().unwrap_or(0),
                    "severityText": "INFO",
                    "severityNumber": 9,
                    "body": "pod scheduled",
                    "retentionDate": retention,
                    "attributes": {},
                    "attributeKeys": []
                }),
                json!({
                    "_id": Uuid::new_v4().to_string(),
                    "createdAt": ts,
                    "projectId": TEST_TENANT_ID,
                    "primaryEntityId": db_id,
                    "primaryEntityType": "DatabaseServer",
                    "time": ts,
                    "timeUnixNano": (now - ChronoDuration::minutes(5)).timestamp_nanos_opt().unwrap_or(0),
                    "severityText": "ERROR",
                    "severityNumber": 17,
                    "body": "slow query",
                    "retentionDate": retention,
                    "attributes": {},
                    "attributeKeys": []
                }),
            ],
        )
        .await?;

    // Insert SpanItemV3 rows across Service, Host, KubernetesCluster.
    insert_ch_rows(
        &ch_client,
        "SpanItemV3",
        &[
                json!({
                    "createdAt": ts,
                    "projectId": TEST_TENANT_ID,
                    "primaryEntityId": svc_id,
                    "primaryEntityType": "OpenTelemetry",
                    "startTime": ts,
                    "endTime": ts,
                    "startTimeUnixNano": (now - ChronoDuration::minutes(5)).timestamp_nanos_opt().unwrap_or(0),
                    "endTimeUnixNano": (now - ChronoDuration::minutes(5)).timestamp_nanos_opt().unwrap_or(0),
                    "durationUnixNano": 5_000_000,
                    "traceId": "aaaa1111bbbb2222cccc3333dddd4444",
                    "spanId": "1111222233334444",
                    "name": "GET /orders",
                    "kind": "SPAN_KIND_SERVER",
                    "statusCode": 1,
                    "retentionDate": retention,
                    "attributes": {},
                    "attributeKeys": []
                }),
                json!({
                    "createdAt": ts,
                    "projectId": TEST_TENANT_ID,
                    "primaryEntityId": host_id,
                    "primaryEntityType": "Host",
                    "startTime": ts,
                    "endTime": ts,
                    "startTimeUnixNano": (now - ChronoDuration::minutes(5)).timestamp_nanos_opt().unwrap_or(0),
                    "endTimeUnixNano": (now - ChronoDuration::minutes(5)).timestamp_nanos_opt().unwrap_or(0),
                    "durationUnixNano": 2_000_000,
                    "traceId": "bbbb1111cccc2222dddd3333eeee4444",
                    "spanId": "2222333344445555",
                    "name": "host.check",
                    "kind": "SPAN_KIND_INTERNAL",
                    "statusCode": 1,
                    "retentionDate": retention,
                    "attributes": {},
                    "attributeKeys": []
                }),
                json!({
                    "createdAt": ts,
                    "projectId": TEST_TENANT_ID,
                    "primaryEntityId": k8s_id,
                    "primaryEntityType": "KubernetesCluster",
                    "startTime": ts,
                    "endTime": ts,
                    "startTimeUnixNano": (now - ChronoDuration::minutes(5)).timestamp_nanos_opt().unwrap_or(0),
                    "endTimeUnixNano": (now - ChronoDuration::minutes(5)).timestamp_nanos_opt().unwrap_or(0),
                    "durationUnixNano": 3_000_000,
                    "traceId": "cccc1111dddd2222eeee3333ffff4444",
                    "spanId": "3333444455556666",
                    "name": "kube.sync",
                    "kind": "SPAN_KIND_INTERNAL",
                    "statusCode": 1,
                    "retentionDate": retention,
                    "attributes": {},
                    "attributeKeys": []
                }),
            ],
        )
        .await?;

    // 1. Default logs/facets includes RESOURCE_FACET_CATALOG_KEYS and separates Service from resources.
    let (st_lf, body_lf) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/facets",
        &hdrs,
        Some(json!({ "startTime": start, "endTime": end })),
    )
    .await?;
    assert_eq!(st_lf, StatusCode::OK, "logs/facets: {body_lf}");
    let lf: Value = serde_json::from_str(&body_lf)?;
    let facet_vals = |root: &Value, key: &str| -> Vec<String> {
        root["facets"][key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| e["value"].as_str().map(ToString::to_string))
            .collect()
    };
    assert_eq!(facet_vals(&lf, "primaryEntityId"), vec![svc_id.clone()]);
    assert_eq!(facet_vals(&lf, "hostId"), vec![host_id.clone()]);
    assert_eq!(facet_vals(&lf, "kubernetesClusterId"), vec![k8s_id.clone()]);
    assert_eq!(facet_vals(&lf, "databaseServerId"), vec![db_id.clone()]);
    assert_eq!(lf["timedOutFacets"], json!([]));

    // 2. Legacy alias `serviceId` resolves to Service-scoped `primaryEntityId`.
    let (st_alias, body_alias) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/facets",
        &hdrs,
        Some(json!({ "startTime": start, "endTime": end, "facetKeys": ["serviceId"] })),
    )
    .await?;
    assert_eq!(st_alias, StatusCode::OK, "serviceId alias: {body_alias}");
    let alias_val: Value = serde_json::from_str(&body_alias)?;
    assert_eq!(facet_vals(&alias_val, "serviceId"), vec![svc_id.clone()]);

    // 3. Default traces/facets resolves virtual resource facets & isolates Service facet.
    let (st_tf, body_tf) = send_json(
        &router,
        Method::POST,
        "/telemetry/traces/facets",
        &hdrs,
        Some(json!({ "startTime": start, "endTime": end })),
    )
    .await?;
    assert_eq!(st_tf, StatusCode::OK, "traces/facets: {body_tf}");
    let tf: Value = serde_json::from_str(&body_tf)?;
    assert_eq!(facet_vals(&tf, "primaryEntityId"), vec![svc_id.clone()]);
    assert_eq!(facet_vals(&tf, "hostId"), vec![host_id.clone()]);
    assert_eq!(facet_vals(&tf, "kubernetesClusterId"), vec![k8s_id.clone()]);

    // 4. logs/analytics & traces/analytics groupBy virtual resource facets + Service scoping.
    let (st_la, body_la) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/analytics",
        &hdrs,
        Some(json!({
            "startTime": start,
            "endTime": end,
            "chartType": "toplist",
            "groupBy": ["hostId"]
        })),
    )
    .await?;
    assert_eq!(st_la, StatusCode::OK, "logs/analytics hostId: {body_la}");
    let la: Value = serde_json::from_str(&body_la)?;
    assert_eq!(la["data"].as_array().map(Vec::len), Some(1));
    assert_eq!(la["data"][0]["value"], json!(host_id));

    let (st_ta, body_ta) = send_json(
        &router,
        Method::POST,
        "/telemetry/traces/analytics",
        &hdrs,
        Some(json!({
            "startTime": start,
            "endTime": end,
            "chartType": "toplist",
            "groupBy": ["kubernetesClusterId"]
        })),
    )
    .await?;
    assert_eq!(st_ta, StatusCode::OK, "traces/analytics k8s: {body_ta}");
    let ta: Value = serde_json::from_str(&body_ta)?;
    assert_eq!(ta["data"].as_array().map(Vec::len), Some(1));
    assert_eq!(ta["data"][0]["value"], json!(k8s_id));

    // 5. Genuine timeout -> 200 OK with timedOutFacets; non-timeout hard error -> 500!
    let mock = MockClickHouse::start(|req| {
        if req.contains("toString(severityText)") {
            (200, ndjson(&[json!({ "value": "ERROR", "count": 4 })]))
        } else {
            (
                504,
                "Code: 159. DB::Exception: Timeout exceeded (TIMEOUT_EXCEEDED)".to_string(),
            )
        }
    })
    .await?;
    let mock_router = mock.router()?;
    let (st_to, body_to) = send_json(
        &mock_router,
        Method::POST,
        "/telemetry/logs/facets",
        &hdrs,
        Some(json!({
            "startTime": start,
            "endTime": end,
            "facetKeys": ["severityText", "hostId"]
        })),
    )
    .await?;
    assert_eq!(
        st_to,
        StatusCode::OK,
        "genuine timeout should degrade: {body_to}"
    );
    let to_val: Value = serde_json::from_str(&body_to)?;
    assert_eq!(to_val["timedOutFacets"], json!(["hostId"]));
    assert_eq!(to_val["facets"]["severityText"][0]["value"], json!("ERROR"));

    mock.set_responder(|_| {
        (
            500,
            "Code: 47. DB::Exception: Unknown expression identifier `broken` (UNKNOWN_IDENTIFIER)"
                .to_string(),
        )
    });
    let (st_hard, body_hard) = send_json(
        &mock_router,
        Method::POST,
        "/telemetry/logs/facets",
        &hdrs,
        Some(json!({
            "startTime": start,
            "endTime": end,
            "facetKeys": ["severityText"]
        })),
    )
    .await?;
    assert_eq!(
        st_hard,
        StatusCode::INTERNAL_SERVER_ERROR,
        "hard CH error must propagate, not masquerade as timedOutFacets: {body_hard}"
    );
    Ok(())
}

#[tokio::test]
async fn r3_t6_09_hashed_address_search_across_logs_traces_and_exceptions_endpoints(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);

    let project_id = Uuid::new_v4().to_string();
    let unhashed_project_id = Uuid::new_v4().to_string();
    let svc_id = Uuid::new_v4().to_string();
    let secret = "r3-t6-09-primary-secret";
    let prev_secret = "r3-t6-09-previous-secret";

    // Seed Project + LogScrubRule + TraceScrubRule (ipAddress + hash) in PG.
    {
        let mut conn = pool.acquire().await?;
        sqlx::query("SET session_replication_role = replica")
            .execute(&mut *conn)
            .await?;
        for pid in [&project_id, &unhashed_project_id] {
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
                   VALUES ($1::uuid, NOW(), NOW(), 1, 'Hashed Addr Test', $2)"#,
            )
            .bind(pid)
            .bind(format!("hash-{}", &pid[..8]))
            .execute(&mut *conn)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "LogScrubRule"
               ("_id", "version", "projectId", "name", "patternType", "scrubAction", "fieldsToScrub", "isEnabled", "sortOrder")
               VALUES ($1::uuid, 1, $2::uuid, 'Hash IPs', 'ipAddress', 'hash', 'both', true, 1)"#,
        )
        .bind(Uuid::new_v4().to_string())
        .bind(&project_id)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TraceScrubRule"
               ("_id", "version", "projectId", "name", "patternType", "scrubAction", "fieldsToScrub", "isEnabled", "sortOrder")
               VALUES ($1::uuid, 1, $2::uuid, 'Hash Trace IPs', 'ipAddress', 'hash', 'both', true, 1)"#,
        )
        .bind(Uuid::new_v4().to_string())
        .bind(&project_id)
        .execute(&mut *conn)
        .await?;
    }

    let state = Arc::new(
        AnalyticsApiState::new(ch_client.clone(), Arc::new(HeaderCallers))
            .with_pg_pool(pool.clone())
            .with_encryption_secret(secret)
            .with_previous_encryption_secret(Some(prev_secret.to_string())),
    );
    let router = analytics_router(state);

    let raw_ip = "203.0.113.7";
    let token = scrub_hash_token_of_ip(secret, &project_id, raw_ip);
    let prev_token = scrub_hash_token_of_ip(prev_secret, &project_id, "198.51.100.42");
    let now = Utc::now();
    let ts = format_clickhouse_datetime(now - ChronoDuration::minutes(2));
    let start = (now - ChronoDuration::minutes(30)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let end = (now + ChronoDuration::minutes(5)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let retention = format_clickhouse_datetime(now + ChronoDuration::days(7));

    // Seed scrubbed rows under `project_id` and identical token row under `unhashed_project_id`.
    for pid in [&project_id, &unhashed_project_id] {
        insert_ch_rows(
            &ch_client,
            "LogItemV3",
            &[
                    json!({
                        "_id": Uuid::new_v4().to_string(),
                        "createdAt": ts,
                        "projectId": pid,
                        "primaryEntityId": svc_id,
                        "primaryEntityType": "OpenTelemetry",
                        "time": ts,
                        "timeUnixNano": (now - ChronoDuration::minutes(2)).timestamp_nanos_opt().unwrap_or(0),
                        "severityText": "ERROR",
                        "severityNumber": 17,
                        "body": format!("login failed from {token}"),
                        "retentionDate": retention,
                        "attributes": { "client.ip": token, "peer": prev_token },
                        "attributeKeys": ["client.ip", "peer"]
                    }),
                ],
            )
            .await?;
    }
    insert_ch_rows(
        &ch_client,
        "SpanItemV3",
        &[json!({
                "createdAt": ts,
                "projectId": project_id,
                "primaryEntityId": svc_id,
                "primaryEntityType": "OpenTelemetry",
                "startTime": ts,
                "endTime": ts,
                "startTimeUnixNano": (now - ChronoDuration::minutes(2)).timestamp_nanos_opt().unwrap_or(0),
                "endTimeUnixNano": (now - ChronoDuration::minutes(2)).timestamp_nanos_opt().unwrap_or(0),
                "durationUnixNano": 5_000_000,
                "traceId": "11112222333344445555666677778888",
                "spanId": "aaaa1111bbbb2222",
                "name": format!("POST /pay/{token}"),
                "kind": "SPAN_KIND_SERVER",
                "statusCode": 2,
                "statusMessage": format!("denied {token}"),
                "retentionDate": retention,
                "attributes": { "client.ip": token },
                "attributeKeys": ["client.ip"]
            })],
        )
        .await?;
    insert_ch_rows(
        &ch_client,
        "ExceptionItemV3",
        &[json!({
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ts,
            "projectId": project_id,
            "primaryEntityId": svc_id,
            "primaryEntityType": "OpenTelemetry",
            "time": ts,
            "timeUnixNano": (now - ChronoDuration::minutes(2)).timestamp_nanos_opt().unwrap_or(0),
            "exceptionType": "AuthError",
            "message": format!("blocked {token}"),
            "stackTrace": "at auth.ts:12",
            "fingerprint": "fp-hashed-ip-1",
            "escaped": true,
            "duplicateOf": "",
            "retentionDate": retention,
            "attributes": { "client.ip": token },
            "attributeKeys": ["client.ip"]
        })],
    )
    .await?;

    let hdrs = [
        ("tenantid", project_id.as_str()),
        ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
        ("x-ou-permissions", "ProjectOwner"),
    ];

    // Logs: histogram, facets, analytics, error-patterns, export, monitor-preview
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/histogram",
        &hdrs,
        Some(json!({ "startTime": start, "endTime": end, "bodySearchText": raw_ip })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "logs/histogram: {body}");
    let v: Value = serde_json::from_str(&body)?;
    assert_eq!(v["buckets"][0]["count"], json!(1));

    // Also test IPv4-mapped IPv6 canonicalization (`::ffff:203.0.113.7`) + previous secret rotation!
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/facets",
        &hdrs,
        Some(json!({
            "startTime": start,
            "endTime": end,
            "facetKeys": ["severityText"],
            "attributes": { "client.ip": "::ffff:203.0.113.7", "peer": "198.51.100.42" }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "logs/facets: {body}");
    let v: Value = serde_json::from_str(&body)?;
    assert_eq!(v["facets"]["severityText"][0]["count"], json!(1));

    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/analytics",
        &hdrs,
        Some(json!({
            "startTime": start,
            "endTime": end,
            "chartType": "toplist",
            "groupBy": ["severityText"],
            "attributes": { "client.ip": [raw_ip] }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "logs/analytics: {body}");
    let v: Value = serde_json::from_str(&body)?;
    assert_eq!(v["data"][0]["count"], json!(1.0));

    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/error-patterns",
        &hdrs,
        Some(json!({ "startTime": start, "endTime": end, "bodySearchText": raw_ip })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "logs/error-patterns: {body}");
    let v: Value = serde_json::from_str(&body)?;
    assert_eq!(v["patterns"].as_array().map(Vec::len), Some(1));

    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/export",
        &hdrs,
        Some(json!({ "startTime": start, "endTime": end, "bodySearchText": raw_ip, "format": "json" })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "logs/export: {body}");
    let v: Value = serde_json::from_str(&body)?;
    assert_eq!(v.as_array().map(Vec::len), Some(1));

    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/monitor-preview",
        &hdrs,
        Some(json!({ "lastXSecondsOfLogs": 600, "body": raw_ip })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "logs/monitor-preview: {body}");
    let v: Value = serde_json::from_str(&body)?;
    assert_eq!(v["buckets"].as_array().map(Vec::len), Some(1));

    // Traces: histogram (nameSearchText + statusMessageSearchText + spanNames), facets (attributeSearches), analytics
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/traces/histogram",
        &hdrs,
        Some(json!({
            "startTime": start,
            "endTime": end,
            "nameSearchText": raw_ip,
            "statusMessageSearchText": raw_ip,
            "spanNames": [format!("POST /pay/{raw_ip}")]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "traces/histogram: {body}");
    let v: Value = serde_json::from_str(&body)?;
    assert_eq!(v["buckets"][0]["count"], json!(1));

    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/traces/facets",
        &hdrs,
        Some(json!({
            "startTime": start,
            "endTime": end,
            "facetKeys": ["kind"],
            "attributeSearches": { "client.ip": raw_ip }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "traces/facets: {body}");
    let v: Value = serde_json::from_str(&body)?;
    assert_eq!(v["facets"]["kind"][0]["count"], json!(1));

    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/traces/analytics",
        &hdrs,
        Some(json!({
            "startTime": start,
            "endTime": end,
            "chartType": "toplist",
            "groupBy": ["kind"],
            "nameSearchText": raw_ip
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "traces/analytics: {body}");
    let v: Value = serde_json::from_str(&body)?;
    assert_eq!(v["data"][0]["count"], json!(1));

    // Exceptions: histogram + facets
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/exceptions/histogram",
        &hdrs,
        Some(json!({ "startTime": start, "endTime": end, "messageSearchText": raw_ip })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "exceptions/histogram: {body}");
    let v: Value = serde_json::from_str(&body)?;
    assert_eq!(v["buckets"][0]["count"], json!(1));

    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/exceptions/facets",
        &hdrs,
        Some(json!({
            "startTime": start,
            "endTime": end,
            "facetKeys": ["exceptionType"],
            "attributes": { "client.ip": { "_type": "EqualTo", "value": raw_ip } }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "exceptions/facets: {body}");
    let v: Value = serde_json::from_str(&body)?;
    assert_eq!(v["facets"]["exceptionType"][0]["count"], json!(1));

    // Negative control: project without IP-hash scrub rule does NOT match scrubbed token.
    let unhashed_hdrs = [
        ("tenantid", unhashed_project_id.as_str()),
        ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
        ("x-ou-permissions", "ProjectOwner"),
    ];
    let (st_neg, body_neg) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/histogram",
        &unhashed_hdrs,
        Some(json!({ "startTime": start, "endTime": end, "bodySearchText": raw_ip })),
    )
    .await?;
    assert_eq!(st_neg, StatusCode::OK);
    let v_neg: Value = serde_json::from_str(&body_neg)?;
    assert_eq!(v_neg["buckets"], json!([]));

    Ok(())
}

#[tokio::test]
async fn r3_t6_10_attribute_values_resource_scope_validation_and_filtering(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_ch_db, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let state = Arc::new(AnalyticsApiState::new(
        ch_client.clone(),
        Arc::new(HeaderCallers),
    ));
    let router = analytics_router(state);
    let hdrs = owner_headers();

    let now = Utc::now();
    let ts = format_clickhouse_datetime(now - ChronoDuration::minutes(5));
    let start = (now - ChronoDuration::minutes(30)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let end = (now + ChronoDuration::minutes(5)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let retention = format_clickhouse_datetime(now + ChronoDuration::days(7));
    let ent_id = Uuid::new_v4().to_string();

    // Seed pure Host row, K8s pod row (also carries resource.host.name), and App SDK row (also carries resource.host.name).
    insert_ch_rows(
        &ch_client,
        "LogItemV3",
        &[
                json!({
                    "_id": Uuid::new_v4().to_string(),
                    "createdAt": ts,
                    "projectId": TEST_TENANT_ID,
                    "primaryEntityId": ent_id,
                    "primaryEntityType": "Host",
                    "time": ts,
                    "timeUnixNano": (now - ChronoDuration::minutes(5)).timestamp_nanos_opt().unwrap_or(0),
                    "severityText": "INFO",
                    "severityNumber": 9,
                    "body": "host metric",
                    "retentionDate": retention,
                    "attributes": { "resource.host.name": "web-host-01" },
                    "attributeKeys": ["resource.host.name"]
                }),
                json!({
                    "_id": Uuid::new_v4().to_string(),
                    "createdAt": ts,
                    "projectId": TEST_TENANT_ID,
                    "primaryEntityId": ent_id,
                    "primaryEntityType": "KubernetesCluster",
                    "time": ts,
                    "timeUnixNano": (now - ChronoDuration::minutes(5)).timestamp_nanos_opt().unwrap_or(0),
                    "severityText": "INFO",
                    "severityNumber": 9,
                    "body": "k8s pod log",
                    "retentionDate": retention,
                    "attributes": {
                        "resource.host.name": "k8s-pod-node-01",
                        "resource.k8s.cluster.name": "prod-k8s",
                        "resource.k8s.pod.name": "api-pod-1"
                    },
                    "attributeKeys": ["resource.host.name", "resource.k8s.cluster.name", "resource.k8s.pod.name"]
                }),
                json!({
                    "_id": Uuid::new_v4().to_string(),
                    "createdAt": ts,
                    "projectId": TEST_TENANT_ID,
                    "primaryEntityId": ent_id,
                    "primaryEntityType": "OpenTelemetry",
                    "time": ts,
                    "timeUnixNano": (now - ChronoDuration::minutes(5)).timestamp_nanos_opt().unwrap_or(0),
                    "severityText": "INFO",
                    "severityNumber": 9,
                    "body": "sdk app log",
                    "retentionDate": retention,
                    "attributes": {
                        "resource.host.name": "app-container-01",
                        "resource.telemetry.sdk.name": "opentelemetry"
                    },
                    "attributeKeys": ["resource.host.name", "resource.telemetry.sdk.name"]
                }),
            ],
        )
        .await?;

    // 1. Unknown resourceScope -> 400 BadData with exact Node message.
    for bad_scope in [json!("NotARealScope"), json!(123)] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/telemetry/logs/get-attribute-values",
            &hdrs,
            Some(json!({
                "startTime": start,
                "endTime": end,
                "attributeKey": "resource.host.name",
                "resourceScope": bad_scope
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "bad resourceScope: {body}");
        assert!(
            body.contains("This variable's Resource Type is not one OneUptime knows"),
            "unexpected message: {body}"
        );
    }

    // 2. Inverted time window -> 400 BadData.
    let (st_inv, body_inv) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/get-attribute-values",
        &hdrs,
        Some(json!({
            "startTime": end,
            "endTime": start,
            "attributeKey": "resource.host.name"
        })),
    )
    .await?;
    assert_eq!(
        st_inv,
        StatusCode::BAD_REQUEST,
        "inverted window: {body_inv}"
    );

    // 3. Host scope excludes K8s and SDK rows even though they carry `resource.host.name`.
    let (st_h, body_h) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/get-attribute-values",
        &hdrs,
        Some(json!({
            "startTime": start,
            "endTime": end,
            "attributeKey": "resource.host.name",
            "resourceScope": "Host"
        })),
    )
    .await?;
    assert_eq!(st_h, StatusCode::OK, "Host scope: {body_h}");
    let v_h: Value = serde_json::from_str(&body_h)?;
    assert_eq!(v_h["values"], json!(["web-host-01"]));

    // 4. KubernetesCluster scope returns only K8s rows.
    let (st_k, body_k) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/get-attribute-values",
        &hdrs,
        Some(json!({
            "startTime": start,
            "endTime": end,
            "attributeKey": "resource.host.name",
            "resourceScope": "KubernetesCluster"
        })),
    )
    .await?;
    assert_eq!(st_k, StatusCode::OK, "K8s scope: {body_k}");
    let v_k: Value = serde_json::from_str(&body_k)?;
    assert_eq!(v_k["values"], json!(["k8s-pod-node-01"]));

    // 5. Omitted/null resourceScope returns all 3 values.
    let (st_all, body_all) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/get-attribute-values",
        &hdrs,
        Some(json!({
            "startTime": start,
            "endTime": end,
            "attributeKey": "resource.host.name",
            "resourceScope": null
        })),
    )
    .await?;
    assert_eq!(st_all, StatusCode::OK, "null scope: {body_all}");
    let v_all: Value = serde_json::from_str(&body_all)?;
    assert_eq!(
        v_all["values"],
        json!(["app-container-01", "k8s-pod-node-01", "web-host-01"])
    );

    Ok(())
}

// ============================================================================
// Audit Round 3 — Track 6 Phase 2 Regression Tests (#16587, #16592)
// ============================================================================

#[tokio::test]
async fn r3_t6_03_monitor_preview_144_windows_unhandled_only_and_exception_list_parity(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);

    let project_id = Uuid::new_v4().to_string();
    let svc_a = Uuid::new_v4().to_string();
    let svc_b = Uuid::new_v4().to_string();
    let resolved_survivor_id = Uuid::new_v4().to_string();
    let merged_member_id = Uuid::new_v4().to_string();

    {
        let mut conn = pool.acquire().await?;
        sqlx::query("SET session_replication_role = replica")
            .execute(&mut *conn)
            .await?;
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
               VALUES ($1::uuid, NOW(), NOW(), 1, 'Preview Test', $2)"#,
        )
        .bind(&project_id)
        .bind(format!("prev-{}", &project_id[..8]))
        .execute(&mut *conn)
        .await?;
        // Seed 1,050 archived TelemetryException rows (> old LIMIT 1000 cap!) in one batch query
        // plus 1 resolved survivor + 1 merged member.
        sqlx::query(
            r#"INSERT INTO "TelemetryException"
               ("_id", "version", "projectId", "primaryEntityId", "fingerprint", "isArchived", "isResolved", "lastSeenAt")
               SELECT gen_random_uuid(), 1, $1::uuid, $2::uuid,
                      'fp-archived-' || lpad(g::text, 4, '0'), true, false,
                      NOW() - make_interval(mins => g)
               FROM generate_series(0, 1049) AS g"#,
        )
        .bind(&project_id)
        .bind(&svc_a)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TelemetryException"
               ("_id", "version", "projectId", "primaryEntityId", "fingerprint", "isResolved", "isArchived", "lastSeenAt")
               VALUES ($1::uuid, 1, $2::uuid, $3::uuid, 'fp-resolved-survivor', true, false, NOW())"#,
        )
        .bind(&resolved_survivor_id)
        .bind(&project_id)
        .bind(&svc_a)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TelemetryException"
               ("_id", "version", "projectId", "primaryEntityId", "fingerprint", "isResolved", "isArchived", "mergedIntoTelemetryExceptionId", "lastSeenAt")
               VALUES ($1::uuid, 1, $2::uuid, $3::uuid, 'fp-merged-into-resolved', false, false, $4::uuid, NOW())"#,
        )
        .bind(&merged_member_id)
        .bind(&project_id)
        .bind(&svc_a)
        .bind(&resolved_survivor_id)
        .execute(&mut *conn)
        .await?;
    }

    let now = Utc::now();
    let retention = format_clickhouse_datetime(now + ChronoDuration::days(7));
    // Place logs 300s apart (5 min window -> 144 windows = 12h lookback!)
    let t_recent = format_clickhouse_datetime(now - ChronoDuration::seconds(30));
    let t_older = format_clickhouse_datetime(now - ChronoDuration::seconds(900));

    insert_ch_rows(
        &ch_client,
        "LogItemV3",
        &[
            json!({
                "_id": Uuid::new_v4().to_string(),
                "createdAt": t_recent,
                "projectId": project_id,
                "primaryEntityId": svc_a,
                "primaryEntityType": "OpenTelemetry",
                "time": t_recent,
                "timeUnixNano": (now - ChronoDuration::seconds(30)).timestamp_nanos_opt().unwrap_or(0),
                "severityText": "ERROR",
                "severityNumber": 17,
                "body": "boom recent",
                "retentionDate": retention,
                "attributes": {},
                "attributeKeys": []
            }),
            json!({
                "_id": Uuid::new_v4().to_string(),
                "createdAt": t_older,
                "projectId": project_id,
                "primaryEntityId": svc_a,
                "primaryEntityType": "OpenTelemetry",
                "time": t_older,
                "timeUnixNano": (now - ChronoDuration::seconds(900)).timestamp_nanos_opt().unwrap_or(0),
                "severityText": "ERROR",
                "severityNumber": 17,
                "body": "boom older",
                "retentionDate": retention,
                "attributes": {},
                "attributeKeys": []
            }),
        ],
    )
    .await?;

    // Seed ExceptionItemV3: open unhandled (svc_a), open handled (svc_a), open on svc_b,
    // archived past #1000 (`fp-archived-1049`), and merged member (`fp-merged-into-resolved`).
    insert_ch_rows(
        &ch_client,
        "ExceptionItemV3",
        &[
            json!({
                "_id": Uuid::new_v4().to_string(),
                "createdAt": t_recent,
                "projectId": project_id,
                "primaryEntityId": svc_a,
                "primaryEntityType": "OpenTelemetry",
                "time": t_recent,
                "timeUnixNano": (now - ChronoDuration::seconds(30)).timestamp_nanos_opt().unwrap_or(0),
                "exceptionType": "CrashError",
                "message": "unhandled crash",
                "stackTrace": "at app.ts:1",
                "fingerprint": "fp-open-unhandled",
                "escaped": true,
                "duplicateOf": "",
                "retentionDate": retention,
                "attributes": {},
                "attributeKeys": []
            }),
            json!({
                "_id": Uuid::new_v4().to_string(),
                "createdAt": t_recent,
                "projectId": project_id,
                "primaryEntityId": svc_a,
                "primaryEntityType": "OpenTelemetry",
                "time": t_recent,
                "timeUnixNano": (now - ChronoDuration::seconds(30)).timestamp_nanos_opt().unwrap_or(0),
                "exceptionType": "HandledError",
                "message": "caught warning",
                "stackTrace": "at app.ts:2",
                "fingerprint": "fp-open-handled",
                "escaped": false,
                "duplicateOf": "",
                "retentionDate": retention,
                "attributes": {},
                "attributeKeys": []
            }),
            json!({
                "_id": Uuid::new_v4().to_string(),
                "createdAt": t_recent,
                "projectId": project_id,
                "primaryEntityId": svc_b,
                "primaryEntityType": "OpenTelemetry",
                "time": t_recent,
                "timeUnixNano": (now - ChronoDuration::seconds(30)).timestamp_nanos_opt().unwrap_or(0),
                "exceptionType": "CrashError",
                "message": "svc_b crash",
                "stackTrace": "at b.ts:1",
                "fingerprint": "fp-open-svc-b",
                "escaped": true,
                "duplicateOf": "",
                "retentionDate": retention,
                "attributes": {},
                "attributeKeys": []
            }),
            json!({
                "_id": Uuid::new_v4().to_string(),
                "createdAt": t_recent,
                "projectId": project_id,
                "primaryEntityId": svc_a,
                "primaryEntityType": "OpenTelemetry",
                "time": t_recent,
                "timeUnixNano": (now - ChronoDuration::seconds(30)).timestamp_nanos_opt().unwrap_or(0),
                "exceptionType": "OldArchivedError",
                "message": "archived past 1000",
                "stackTrace": "at old.ts:1",
                "fingerprint": "fp-archived-1049",
                "escaped": true,
                "duplicateOf": "",
                "retentionDate": retention,
                "attributes": {},
                "attributeKeys": []
            }),
            json!({
                "_id": Uuid::new_v4().to_string(),
                "createdAt": t_recent,
                "projectId": project_id,
                "primaryEntityId": svc_a,
                "primaryEntityType": "OpenTelemetry",
                "time": t_recent,
                "timeUnixNano": (now - ChronoDuration::seconds(30)).timestamp_nanos_opt().unwrap_or(0),
                "exceptionType": "MergedResolvedError",
                "message": "merged into resolved",
                "stackTrace": "at m.ts:1",
                "fingerprint": "fp-merged-into-resolved",
                "escaped": true,
                "duplicateOf": "",
                "retentionDate": retention,
                "attributes": {},
                "attributeKeys": []
            }),
        ],
    )
    .await?;

    let state = Arc::new(
        AnalyticsApiState::new(ch_client.clone(), Arc::new(HeaderCallers))
            .with_pg_pool(pool.clone()),
    );
    let router = analytics_router(state);
    let hdrs = [
        ("tenantid", project_id.as_str()),
        ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
        ("x-ou-permissions", "ProjectOwner"),
    ];

    // 1. Logs monitor preview: 300s window -> 144 windows (43,200s range), returning BOTH recent and 900s-ago buckets!
    let (st_lp, body_lp) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/monitor-preview",
        &hdrs,
        Some(json!({ "lastXSecondsOfLogs": 300 })),
    )
    .await?;
    assert_eq!(st_lp, StatusCode::OK, "logs/monitor-preview: {body_lp}");
    let lp: Value = serde_json::from_str(&body_lp)?;
    let lp_start = chrono::DateTime::parse_from_rfc3339(lp["startTime"].as_str().ok_or("start")?)?;
    let lp_end = chrono::DateTime::parse_from_rfc3339(lp["endTime"].as_str().ok_or("end")?)?;
    assert_eq!((lp_end - lp_start).num_seconds(), 144 * 300);
    assert_eq!(lp["buckets"].as_array().map(Vec::len), Some(2));

    // 2. Exceptions monitor preview: unhandledOnly: false counts BOTH handled & unhandled (2 open on svc_a),
    //    excludes archived past 1000 (`fp-archived-1049`) AND merged member (`fp-merged-into-resolved`)!
    let (st_ep, body_ep) = send_json(
        &router,
        Method::POST,
        "/telemetry/exceptions/monitor-preview",
        &hdrs,
        Some(json!({
            "telemetryServiceIds": [svc_a],
            "lastXSecondsOfExceptions": 300,
            "unhandledOnly": false,
            "includeResolved": false,
            "includeArchived": false
        })),
    )
    .await?;
    assert_eq!(
        st_ep,
        StatusCode::OK,
        "exceptions/monitor-preview: {body_ep}"
    );
    let ep: Value = serde_json::from_str(&body_ep)?;
    let ep_total: u64 = ep["buckets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| b["value"].as_u64())
        .sum();
    assert_eq!(
        ep_total, 2,
        "unhandledOnly=false must include BOTH handled and unhandled open exceptions, excluding archived>1000 and merged: {body_ep}"
    );

    // 3. unhandledOnly: true counts ONLY unhandled open exception (1 on svc_a).
    let (st_eu, body_eu) = send_json(
        &router,
        Method::POST,
        "/telemetry/exceptions/monitor-preview",
        &hdrs,
        Some(json!({
            "telemetryServiceIds": [svc_a],
            "lastXSecondsOfExceptions": 300,
            "unhandledOnly": true,
            "includeResolved": false,
            "includeArchived": false
        })),
    )
    .await?;
    assert_eq!(
        st_eu,
        StatusCode::OK,
        "exceptions/monitor-preview unhandledOnly=true: {body_eu}"
    );
    let eu: Value = serde_json::from_str(&body_eu)?;
    let eu_total: u64 = eu["buckets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| b["value"].as_u64())
        .sum();
    assert_eq!(
        eu_total, 1,
        "unhandledOnly=true must count only escaped=true: {body_eu}"
    );

    // 4. exceptions/monitor-preview/list:
    //    (a) rejects caller query.fingerprint with 400 BadData (#12661)
    let (st_fp, body_fp) = send_json(
        &router,
        Method::POST,
        "/telemetry/exceptions/monitor-preview/list",
        &hdrs,
        Some(json!({
            "exceptionMonitor": { "telemetryServiceIds": [svc_a] },
            "query": { "fingerprint": "fp-open-unhandled" }
        })),
    )
    .await?;
    assert_eq!(
        st_fp,
        StatusCode::BAD_REQUEST,
        "caller query.fingerprint must 400: {body_fp}"
    );

    //    (b) honors nested exceptionMonitor.telemetryServiceIds, excludes archived>1000 & merged, honors query/select/sort!
    let (st_list, body_list) = send_json(
        &router,
        Method::POST,
        "/telemetry/exceptions/monitor-preview/list",
        &hdrs,
        Some(json!({
            "exceptionMonitor": {
                "telemetryServiceIds": [svc_a],
                "lastXSecondsOfExceptions": 300,
                "unhandledOnly": false,
                "includeResolved": false,
                "includeArchived": false
            },
            "query": {},
            "select": { "fingerprint": true, "exceptionType": true },
            "sort": { "fingerprint": 1 }
        })),
    )
    .await?;
    assert_eq!(st_list, StatusCode::OK, "monitor-preview/list: {body_list}");
    let list_val: Value = serde_json::from_str(&body_list)?;
    let list_fps: Vec<&str> = list_val["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| r["fingerprint"].as_str())
        .collect();
    assert_eq!(
        list_fps,
        vec!["fp-open-handled", "fp-open-unhandled"],
        "must filter by nested telemetryServiceIds, exclude archived>1000 & merged, and apply sort: {body_list}"
    );
    Ok(())
}

#[tokio::test]
async fn r3_t6_08_lowercase_log_error_patterns_same_bucket_correlation_and_partial_resilience(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_ch_db, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let state = Arc::new(AnalyticsApiState::new(
        ch_client.clone(),
        Arc::new(HeaderCallers),
    ));
    let router = analytics_router(state);
    let hdrs = owner_headers();

    let now = Utc::now();
    // Place bucket A at now - 20m, bucket B (separate 5-min bucket!) at now - 5m.
    let bucket_a = now - ChronoDuration::minutes(20);
    let bucket_b = now - ChronoDuration::minutes(5);
    let ts_a = format_clickhouse_datetime(bucket_a);
    let ts_b = format_clickhouse_datetime(bucket_b);
    let start = (now - ChronoDuration::minutes(40)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let end = (now + ChronoDuration::minutes(5)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let retention = format_clickhouse_datetime(now + ChronoDuration::days(7));
    let svc_id = Uuid::new_v4().to_string();

    insert_ch_rows(
        &ch_client,
        "LogItemV3",
        &[
            // Target pattern: two raw bodies with timestamp, uuid, url, email, ip, 16-char hex, decimal num, newline whitespace!
            json!({
                "_id": Uuid::new_v4().to_string(),
                "createdAt": ts_a,
                "projectId": TEST_TENANT_ID,
                "primaryEntityId": svc_id,
                "primaryEntityType": "OpenTelemetry",
                "time": ts_a,
                "timeUnixNano": bucket_a.timestamp_nanos_opt().unwrap_or(0),
                "severityText": "ERROR",
                "severityNumber": 17,
                "body": "2026-05-01T10:15:30Z req 550e8400-e29b-41d4-a716-446655440000\n  url https://api.example.com/v1/pay user alice@example.com ip 10.0.0.1 trace 0123456789abcdef99 took 42.5ms",
                "retentionDate": retention,
                "attributes": { "component": "payments" },
                "attributeKeys": ["component"]
            }),
            json!({
                "_id": Uuid::new_v4().to_string(),
                "createdAt": ts_a,
                "projectId": TEST_TENANT_ID,
                "primaryEntityId": svc_id,
                "primaryEntityType": "OpenTelemetry",
                "time": ts_a,
                "timeUnixNano": bucket_a.timestamp_nanos_opt().unwrap_or(0),
                "severityText": "ERROR",
                "severityNumber": 17,
                "body": "2026-05-01T10:15:31Z req 660e8400-e29b-41d4-a716-446655440001\n  url https://api.example.com/v2/pay user bob@example.com ip 10.0.0.2 trace fedcba9876543210aa took 99.1ms",
                "retentionDate": retention,
                "attributes": { "component": "payments" },
                "attributeKeys": ["component"]
            }),
            // Same-bucket co-occurring error (bucket A)
            json!({
                "_id": Uuid::new_v4().to_string(),
                "createdAt": ts_a,
                "projectId": TEST_TENANT_ID,
                "primaryEntityId": svc_id,
                "primaryEntityType": "OpenTelemetry",
                "time": ts_a,
                "timeUnixNano": bucket_a.timestamp_nanos_opt().unwrap_or(0),
                "severityText": "ERROR",
                "severityNumber": 17,
                "body": "downstream connection reset retry 3",
                "retentionDate": retention,
                "attributes": {},
                "attributeKeys": []
            }),
            // Different-bucket unrelated error (bucket B) — MUST NOT appear in coOccurringPatterns!
            json!({
                "_id": Uuid::new_v4().to_string(),
                "createdAt": ts_b,
                "projectId": TEST_TENANT_ID,
                "primaryEntityId": svc_id,
                "primaryEntityType": "OpenTelemetry",
                "time": ts_b,
                "timeUnixNano": bucket_b.timestamp_nanos_opt().unwrap_or(0),
                "severityText": "ERROR",
                "severityNumber": 17,
                "body": "unrelated cron failure code 7",
                "retentionDate": retention,
                "attributes": {},
                "attributeKeys": []
            }),
        ],
    )
    .await?;

    // 1. /telemetry/logs/error-patterns emits lowercase placeholders matching LogErrorPattern.ts!
    let (st_p, body_p) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/error-patterns",
        &hdrs,
        Some(json!({ "startTime": start, "endTime": end })),
    )
    .await?;
    assert_eq!(st_p, StatusCode::OK, "error-patterns: {body_p}");
    let p_val: Value = serde_json::from_str(&body_p)?;
    let expected_pattern =
        "<timestamp> req <uuid> url <url> user <email> ip <ip> trace <hex> took <num>ms";
    let target = p_val["patterns"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["pattern"] == json!(expected_pattern))
        .ok_or_else(|| format!("expected lowercase pattern not found: {body_p}"))?;
    assert_eq!(target["count"], json!(2));

    // 2. /telemetry/logs/error-pattern-correlation returns ONLY same-bucket co-occurring pattern!
    let (st_c, body_c) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/error-pattern-correlation",
        &hdrs,
        Some(json!({
            "startTime": start,
            "endTime": end,
            "pattern": expected_pattern,
            "bucketSizeInMinutes": 5
        })),
    )
    .await?;
    assert_eq!(st_c, StatusCode::OK, "error-pattern-correlation: {body_c}");
    let c_val: Value = serde_json::from_str(&body_c)?;
    assert_eq!(c_val["failedReads"], json!([]));
    assert_eq!(c_val["samples"].as_array().map(Vec::len), Some(2));
    let co_pats: Vec<&str> = c_val["coOccurringPatterns"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p["pattern"].as_str())
        .collect();
    assert_eq!(
        co_pats,
        vec!["downstream connection reset retry <num>"],
        "different-bucket error must NOT appear in coOccurringPatterns: {body_c}"
    );

    // 3. Partial degradation: when one panel fails, correlation still returns 200 OK with remaining panels + failedReads.
    let mock = MockClickHouse::start(|req| {
        if req.contains("GLOBAL IN") {
            (
                504,
                "Code: 159. DB::Exception: Timeout exceeded (TIMEOUT_EXCEEDED)".to_string(),
            )
        } else if req.contains("GROUP BY bucket") {
            (
                200,
                ndjson(&[json!({ "bucket": "2026-05-01 10:15:00", "count": 2 })]),
            )
        } else {
            (200, String::new())
        }
    })
    .await?;
    let mock_router = mock.router()?;
    let (st_part, body_part) = send_json(
        &mock_router,
        Method::POST,
        "/telemetry/logs/error-pattern-correlation",
        &hdrs,
        Some(json!({
            "startTime": start,
            "endTime": end,
            "pattern": expected_pattern,
            "bucketSizeInMinutes": 5
        })),
    )
    .await?;
    assert_eq!(
        st_part,
        StatusCode::OK,
        "partial failure must still return 200: {body_part}"
    );
    let part_val: Value = serde_json::from_str(&body_part)?;
    assert_eq!(part_val["failedReads"], json!(["coOccurringPatterns"]));
    assert_eq!(part_val["timeline"].as_array().map(Vec::len), Some(1));
    assert_eq!(part_val["coOccurringPatterns"], json!([]));

    Ok(())
}

// ============================================================================
// Audit Round 3 — Track 6 Phase 3 Regression Tests (#16591, #16588)
// ============================================================================

#[tokio::test]
async fn r3_t6_07_traces_health_orphan_spans_multi_service_traces_and_invalid_trace_id_logs(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_ch_db, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let state = Arc::new(AnalyticsApiState::new(
        ch_client.clone(),
        Arc::new(HeaderCallers),
    ));
    let router = analytics_router(state);
    let hdrs = owner_headers();

    let now = Utc::now();
    let ts_in = format_clickhouse_datetime(now - ChronoDuration::minutes(10));
    let ts_pad = format_clickhouse_datetime(now - ChronoDuration::minutes(32)); // 2 min before start (within ±5m padding!)
    let start = (now - ChronoDuration::minutes(30)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let end = (now + ChronoDuration::minutes(5)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let retention = format_clickhouse_datetime(now + ChronoDuration::days(7));

    let svc_a = Uuid::new_v4().to_string();
    let svc_b = Uuid::new_v4().to_string();

    // Validation: missing/invalid serviceId and inverted/invalid dates return 400.
    for bad_body in [
        json!({ "startTime": start, "endTime": end }),
        json!({ "serviceId": "not-a-uuid", "startTime": start, "endTime": end }),
        json!({ "serviceId": svc_a, "startTime": end, "endTime": start }),
        json!({ "serviceId": svc_a, "startTime": "not-a-date", "endTime": end }),
    ] {
        let (st_bad, body_bad) = send_json(
            &router,
            Method::POST,
            "/telemetry/traces/health",
            &hdrs,
            Some(bad_body),
        )
        .await?;
        assert_eq!(
            st_bad,
            StatusCode::BAD_REQUEST,
            "must reject invalid input: {body_bad}"
        );
    }

    // Seed 2 traces for svc_a:
    // - Trace 1 (multi-service!): 1 span in svc_a whose parent is in svc_b (2 min BEFORE window start, inside ±5m padding!) -> NOT orphan, NOT single-span!
    // - Trace 2 (orphan + single-span!): 1 span in svc_a with parentSpanId pointing at a dropped/missing span -> orphan AND single-span!
    insert_ch_rows(
        &ch_client,
        "SpanItemV3",
        &[
            json!({
                "createdAt": ts_pad,
                "projectId": TEST_TENANT_ID,
                "primaryEntityId": svc_b,
                "primaryEntityType": "OpenTelemetry",
                "startTime": ts_pad,
                "endTime": ts_pad,
                "startTimeUnixNano": (now - ChronoDuration::minutes(32)).timestamp_nanos_opt().unwrap_or(0),
                "endTimeUnixNano": (now - ChronoDuration::minutes(32)).timestamp_nanos_opt().unwrap_or(0),
                "durationUnixNano": 5_000_000,
                "traceId": "11111111111111111111111111111111",
                "spanId": "aaaaaaaaaaaaaaaa",
                "parentSpanId": "",
                "isRootSpan": true,
                "name": "svc_b.root",
                "kind": "SPAN_KIND_SERVER",
                "statusCode": 1,
                "retentionDate": retention,
                "attributes": {},
                "attributeKeys": []
            }),
            json!({
                "createdAt": ts_in,
                "projectId": TEST_TENANT_ID,
                "primaryEntityId": svc_a,
                "primaryEntityType": "OpenTelemetry",
                "startTime": ts_in,
                "endTime": ts_in,
                "startTimeUnixNano": (now - ChronoDuration::minutes(10)).timestamp_nanos_opt().unwrap_or(0),
                "endTimeUnixNano": (now - ChronoDuration::minutes(10)).timestamp_nanos_opt().unwrap_or(0),
                "durationUnixNano": 3_000_000,
                "traceId": "11111111111111111111111111111111",
                "spanId": "bbbbbbbbbbbbbbbb",
                "parentSpanId": "aaaaaaaaaaaaaaaa",
                "isRootSpan": false,
                "name": "svc_a.child",
                "kind": "SPAN_KIND_SERVER",
                "statusCode": 1,
                "retentionDate": retention,
                "attributes": {},
                "attributeKeys": []
            }),
            json!({
                "createdAt": ts_in,
                "projectId": TEST_TENANT_ID,
                "primaryEntityId": svc_a,
                "primaryEntityType": "OpenTelemetry",
                "startTime": ts_in,
                "endTime": ts_in,
                "startTimeUnixNano": (now - ChronoDuration::minutes(10)).timestamp_nanos_opt().unwrap_or(0),
                "endTimeUnixNano": (now - ChronoDuration::minutes(10)).timestamp_nanos_opt().unwrap_or(0),
                "durationUnixNano": 2_000_000,
                "traceId": "22222222222222222222222222222222",
                "spanId": "cccccccccccccccc",
                "parentSpanId": "deadbeefdeadbeef",
                "isRootSpan": false,
                "name": "svc_a.orphan",
                "kind": "SPAN_KIND_SERVER",
                "statusCode": 1,
                "retentionDate": retention,
                "attributes": {},
                "attributeKeys": []
            }),
        ],
    )
    .await?;

    // Seed 3 logs for svc_a: 1 valid traceId, 1 empty traceId, 1 OTel INVALID_TRACE_ID (all zeros -> MUST count as unlinked!)
    insert_ch_rows(
        &ch_client,
        "LogItemV3",
        &[
            json!({
                "_id": Uuid::new_v4().to_string(),
                "createdAt": ts_in,
                "projectId": TEST_TENANT_ID,
                "primaryEntityId": svc_a,
                "primaryEntityType": "OpenTelemetry",
                "time": ts_in,
                "timeUnixNano": (now - ChronoDuration::minutes(10)).timestamp_nanos_opt().unwrap_or(0),
                "severityText": "INFO",
                "severityNumber": 9,
                "body": "linked log",
                "traceId": "11111111111111111111111111111111",
                "retentionDate": retention,
                "attributes": {},
                "attributeKeys": []
            }),
            json!({
                "_id": Uuid::new_v4().to_string(),
                "createdAt": ts_in,
                "projectId": TEST_TENANT_ID,
                "primaryEntityId": svc_a,
                "primaryEntityType": "OpenTelemetry",
                "time": ts_in,
                "timeUnixNano": (now - ChronoDuration::minutes(10)).timestamp_nanos_opt().unwrap_or(0),
                "severityText": "INFO",
                "severityNumber": 9,
                "body": "zero-trace log",
                "traceId": "00000000000000000000000000000000",
                "retentionDate": retention,
                "attributes": {},
                "attributeKeys": []
            }),
            json!({
                "_id": Uuid::new_v4().to_string(),
                "createdAt": ts_in,
                "projectId": TEST_TENANT_ID,
                "primaryEntityId": svc_a,
                "primaryEntityType": "OpenTelemetry",
                "time": ts_in,
                "timeUnixNano": (now - ChronoDuration::minutes(10)).timestamp_nanos_opt().unwrap_or(0),
                "severityText": "INFO",
                "severityNumber": 9,
                "body": "unlinked log",
                "traceId": "",
                "retentionDate": retention,
                "attributes": {},
                "attributeKeys": []
            }),
        ],
    )
    .await?;

    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/traces/health",
        &hdrs,
        Some(json!({ "serviceId": svc_a, "startTime": start, "endTime": end })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "traces/health: {body}");
    let v: Value = serde_json::from_str(&body)?;
    assert_eq!(v["spanCount"], json!(2));
    assert_eq!(v["traceCount"], json!(2));
    // 1 of 2 spans is orphan (0.5 > 0.05 -> MissingParentSpans)
    assert!(
        (v["orphanSpanShare"].as_f64().unwrap_or(0.0) - 0.5).abs() < 1e-6,
        "{body}"
    );
    // 1 of 2 traces is single-span because Trace 1 has 2 spans across svc_a + svc_b (0.5 > 0.30 -> OneSpanTraces)
    assert!(
        (v["singleSpanTraceShare"].as_f64().unwrap_or(0.0) - 0.5).abs() < 1e-6,
        "multi-service trace must NOT be classified as single-span: {body}"
    );
    // 1 of 3 logs linked (0000...0000 excluded; 1/3 < 0.50 -> UnlinkedLogs)
    assert_eq!(v["logCount"], json!(3));
    assert!(
        (v["logsLinkedShare"].as_f64().unwrap_or(0.0) - (1.0 / 3.0)).abs() < 1e-6,
        "INVALID_TRACE_ID must be unlinked: {body}"
    );
    assert_eq!(
        v["hints"],
        json!(["MissingParentSpans", "OneSpanTraces", "UnlinkedLogs"])
    );
    Ok(())
}

#[tokio::test]
async fn r3_t6_04_llm_cumulative_increase_wrapper_dedup_merge_and_full_setup_check(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);

    let project_id = Uuid::new_v4().to_string();
    let svc_app = Uuid::new_v4().to_string();
    let svc_claude = Uuid::new_v4().to_string();
    let svc_codex = Uuid::new_v4().to_string();
    let svc_copilot = Uuid::new_v4().to_string();
    let svc_uninst = Uuid::new_v4().to_string();
    let conn_id = Uuid::new_v4().to_string();

    {
        let mut conn = pool.acquire().await?;
        sqlx::query("SET session_replication_role = replica")
            .execute(&mut *conn)
            .await?;
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
               VALUES ($1::uuid, NOW(), NOW(), 1, 'LLM Parity Test', $2)"#,
        )
        .bind(&project_id)
        .bind(format!("llm-{}", &project_id[..8]))
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            r#"INSERT INTO "LlmObservabilityConnection"
               ("_id", "version", "projectId", "name", "provider", "secrets", "isEnabled", "lastError", "lastPullResult")
               VALUES ($1::uuid, 1, $2::uuid, 'OpenAI Prod', 'openai', '{}', true, 'Bearer sk-secret123 failed', $3)"#,
        )
        .bind(&conn_id)
        .bind(&project_id)
        .bind(json!({ "status": "failed", "failureKind": "authentication", "resources": 2 }))
        .execute(&mut *conn)
        .await?;
    }

    let now = Utc::now();
    let start = now - ChronoDuration::minutes(30);
    let end = now + ChronoDuration::minutes(5);
    let start_iso = start.to_rfc3339_opts(SecondsFormat::Millis, true);
    let end_iso = end.to_rfc3339_opts(SecondsFormat::Millis, true);
    let retention = format_clickhouse_datetime(now + ChronoDuration::days(7));

    // 1. Cumulative counter [1.0, 2.5, 0.5, 1.5] (series started inside window -> 1.0 + 1.5 + 0.5 + 1.0 = 4.0;
    //    or started BEFORE window -> 1.5 + 0.5 + 1.0 = 3.0!)
    //    Put startTime BEFORE `start` so growth is 1.5 + 0.5 + 1.0 = 3.00 (NOT naive sum 5.50!).
    let series_start = format_clickhouse_datetime(start - ChronoDuration::minutes(10));
    let series_start_ns = (start - ChronoDuration::minutes(10))
        .timestamp_nanos_opt()
        .unwrap_or(0);
    let mut metric_rows = Vec::new();
    for (i, val) in [1.0f64, 2.5, 0.5, 1.5].iter().enumerate() {
        let pt_time = now - ChronoDuration::minutes(20 - (i as i64 * 2));
        let pt_ts = format_clickhouse_datetime(pt_time);
        metric_rows.push(json!({
            "createdAt": pt_ts,
            "projectId": project_id,
            "primaryEntityId": svc_claude,
            "primaryEntityType": "OpenTelemetry",
            "name": "claude_code.cost.usage",
            "metricPointType": "Sum",
            "aggregationTemporality": "Cumulative",
            "time": pt_ts,
            "startTime": series_start,
            "timeUnixNano": pt_time.timestamp_nanos_opt().unwrap_or(0),
            "startTimeUnixNano": series_start_ns,
            "value": val,
            "retentionDate": retention,
            "attributes": { "model": "claude-sonnet-4", "gen_ai.system": "anthropic" },
            "attributeKeys": ["model", "gen_ai.system"]
        }));
    }
    // Claude Code cacheRead + output tokens (Delta)
    let t_pt = format_clickhouse_datetime(now - ChronoDuration::minutes(5));
    let t_pt_ns = (now - ChronoDuration::minutes(5))
        .timestamp_nanos_opt()
        .unwrap_or(0);
    metric_rows.push(json!({
        "createdAt": t_pt,
        "projectId": project_id,
        "primaryEntityId": svc_claude,
        "primaryEntityType": "OpenTelemetry",
        "name": "claude_code.token.usage",
        "metricPointType": "Sum",
        "aggregationTemporality": "Delta",
        "time": t_pt,
        "timeUnixNano": t_pt_ns,
        "value": 600.0,
        "retentionDate": retention,
        "attributes": { "type": "cacheRead", "model": "claude-sonnet-4", "gen_ai.system": "anthropic" },
        "attributeKeys": ["type", "model", "gen_ai.system"]
    }));
    // Codex micro-USD cost = 500_000 -> $0.50!
    metric_rows.push(json!({
        "createdAt": t_pt,
        "projectId": project_id,
        "primaryEntityId": svc_codex,
        "primaryEntityType": "OpenTelemetry",
        "name": "codex.turn.cost_microusd",
        "metricPointType": "Sum",
        "aggregationTemporality": "Delta",
        "time": t_pt,
        "timeUnixNano": t_pt_ns,
        "value": 500_000.0,
        "retentionDate": retention,
        "attributes": { "model": "gpt-5", "gen_ai.provider.name": "openai" },
        "attributeKeys": ["model", "gen_ai.provider.name"]
    }));
    // Copilot metric under `copilot_chat.` prefix (for setup-check!)
    metric_rows.push(json!({
        "createdAt": t_pt,
        "projectId": project_id,
        "primaryEntityId": svc_copilot,
        "primaryEntityType": "OpenTelemetry",
        "name": "copilot_chat.suggestions",
        "metricPointType": "Sum",
        "aggregationTemporality": "Delta",
        "time": t_pt,
        "timeUnixNano": t_pt_ns,
        "value": 12.0,
        "retentionDate": retention,
        "attributes": {},
        "attributeKeys": []
    }));
    insert_ch_rows(&ch_client, "MetricItemV3", &metric_rows).await?;

    // 2. Spans for svc_app: wrapper parent span repeating child tokens/cost (MUST be deduplicated!)
    //    + child answer span with NO llmUserMessagePreview (so setup-check probes logs for contentInLogs!)
    insert_ch_rows(
        &ch_client,
        "SpanItemV3",
        &[
            json!({
                "createdAt": t_pt,
                "projectId": project_id,
                "primaryEntityId": svc_app,
                "primaryEntityType": "OpenTelemetry",
                "startTime": t_pt,
                "endTime": t_pt,
                "startTimeUnixNano": t_pt_ns,
                "endTimeUnixNano": t_pt_ns + 1_000_000,
                "durationUnixNano": 1_000_000,
                "traceId": "99999999999999999999999999999999",
                "spanId": "parent0000000001",
                "parentSpanId": "",
                "name": "agent.run",
                "kind": "SPAN_KIND_INTERNAL",
                "statusCode": 1,
                "isLlmSpan": true,
                "llmCallKind": "agent",
                "llmSystem": "openai",
                "llmRequestModel": "gpt-4o",
                "llmInputTokens": 1000,
                "llmOutputTokens": 200,
                "llmTotalTokens": 1200,
                "llmCost": 0.20,
                "retentionDate": retention,
                "attributes": {},
                "attributeKeys": []
            }),
            json!({
                "createdAt": t_pt,
                "projectId": project_id,
                "primaryEntityId": svc_app,
                "primaryEntityType": "OpenTelemetry",
                "startTime": t_pt,
                "endTime": t_pt,
                "startTimeUnixNano": t_pt_ns + 100,
                "endTimeUnixNano": t_pt_ns + 500_000,
                "durationUnixNano": 499_900,
                "traceId": "99999999999999999999999999999999",
                "spanId": "child00000000002",
                "parentSpanId": "parent0000000001",
                "name": "chat gpt-4o",
                "kind": "SPAN_KIND_CLIENT",
                "statusCode": 1,
                "isLlmSpan": true,
                "llmCallKind": "answer",
                "llmSystem": "openai",
                "llmRequestModel": "gpt-4o",
                "llmUserMessagePreview": "",
                "llmInputTokens": 1000,
                "llmOutputTokens": 200,
                "llmTotalTokens": 1200,
                "llmCost": 0.20,
                "retentionDate": retention,
                "attributes": {},
                "attributeKeys": []
            }),
        ],
    )
    .await?;

    // GenAI content event in LogItemV3 -> setup-check must detect contentInLogs = true!
    insert_ch_rows(
        &ch_client,
        "LogItemV3",
        &[json!({
            "_id": Uuid::new_v4().to_string(),
            "createdAt": t_pt,
            "projectId": project_id,
            "primaryEntityId": svc_app,
            "primaryEntityType": "OpenTelemetry",
            "time": t_pt,
            "timeUnixNano": t_pt_ns,
            "severityText": "INFO",
            "severityNumber": 9,
            "body": r#"{"role":"user","content":"Hello LLM"}"#,
            "retentionDate": retention,
            "attributes": { "event.name": "gen_ai.user.message" },
            "attributeKeys": ["event.name"]
        })],
    )
    .await?;

    let state = Arc::new(
        AnalyticsApiState::new(ch_client.clone(), Arc::new(HeaderCallers))
            .with_pg_pool(pool.clone()),
    );
    let router = analytics_router(state);
    let hdrs = [
        ("tenantid", project_id.as_str()),
        ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
        ("x-ou-permissions", "ProjectOwner"),
    ];

    // 1. /telemetry/llm/metric-usage: cumulative counter growth = 3.00 + codex 0.50 = 3.50; claude cacheRead = 600 inputTokens.
    let (st_mu, body_mu) = send_json(
        &router,
        Method::POST,
        "/telemetry/llm/metric-usage",
        &hdrs,
        Some(json!({ "startTime": start_iso, "endTime": end_iso, "dimension": "model" })),
    )
    .await?;
    assert_eq!(st_mu, StatusCode::OK, "llm/metric-usage: {body_mu}");
    let mu: Value = serde_json::from_str(&body_mu)?;
    assert!(
        (mu["totals"]["costUsd"].as_f64().unwrap_or(0.0) - 3.50).abs() < 1e-6,
        "expected 3.00 cumulative + 0.50 codex microUSD = 3.50: {body_mu}"
    );
    assert_eq!(mu["totals"]["inputTokens"], json!(600));

    // Filter metric-usage by llmSystem matching gen_ai.system and gen_ai.provider.name.
    let (st_mu_anth, body_mu_anth) = send_json(
        &router,
        Method::POST,
        "/telemetry/llm/metric-usage",
        &hdrs,
        Some(json!({
            "startTime": start_iso,
            "endTime": end_iso,
            "dimension": "model",
            "llmSystem": "anthropic",
        })),
    )
    .await?;
    assert_eq!(
        st_mu_anth,
        StatusCode::OK,
        "llm/metric-usage anthropic: {body_mu_anth}"
    );
    let mu_anth: Value = serde_json::from_str(&body_mu_anth)?;
    assert!(
        (mu_anth["totals"]["costUsd"].as_f64().unwrap_or(0.0) - 3.00).abs() < 1e-6,
        "expected only anthropic 3.00: {body_mu_anth}"
    );
    assert_eq!(mu_anth["totals"]["inputTokens"], json!(600));

    let (st_mu_oai, body_mu_oai) = send_json(
        &router,
        Method::POST,
        "/telemetry/llm/metric-usage",
        &hdrs,
        Some(json!({
            "startTime": start_iso,
            "endTime": end_iso,
            "dimension": "model",
            "llmSystem": "openai",
        })),
    )
    .await?;
    assert_eq!(
        st_mu_oai,
        StatusCode::OK,
        "llm/metric-usage openai: {body_mu_oai}"
    );
    let mu_oai: Value = serde_json::from_str(&body_mu_oai)?;
    assert!(
        (mu_oai["totals"]["costUsd"].as_f64().unwrap_or(0.0) - 0.50).abs() < 1e-6,
        "expected only openai codex 0.50: {body_mu_oai}"
    );
    assert_eq!(mu_oai["totals"]["inputTokens"], json!(0));

    // 2. /telemetry/llm/usage: merges svc_app deduplicated spans ($0.20, 1000 in, 200 out) + svc_claude ($3.00, 600 in) + svc_codex ($0.50)!
    let (st_u, body_u) = send_json(
        &router,
        Method::POST,
        "/telemetry/llm/usage",
        &hdrs,
        Some(json!({ "startTime": start_iso, "endTime": end_iso, "dimension": "service" })),
    )
    .await?;
    assert_eq!(st_u, StatusCode::OK, "llm/usage: {body_u}");
    let u: Value = serde_json::from_str(&body_u)?;
    assert!(
        (u["totals"]["costUsd"].as_f64().unwrap_or(0.0) - 3.70).abs() < 1e-6,
        "expected 0.20 deduped span + 3.00 claude + 0.50 codex = 3.70: {body_u}"
    );
    assert_eq!(u["totals"]["inputTokens"], json!(1600));
    assert_eq!(u["totals"]["outputTokens"], json!(200));
    assert_eq!(u["totals"]["tokenSource"], json!("both"));
    assert_eq!(u["totals"]["costSource"], json!("both"));
    assert_eq!(u["metricsLeftOut"], json!(false));

    // 3. /telemetry/llm/setup-check: callsInWindow, contentInLogs=true, copilot_chat source, PG connections (with secret scrubbed!)
    let (st_sc, body_sc) = send_json(
        &router,
        Method::POST,
        "/telemetry/llm/setup-check",
        &hdrs,
        Some(json!({ "startTime": start_iso, "endTime": end_iso })),
    )
    .await?;
    assert_eq!(st_sc, StatusCode::OK, "llm/setup-check: {body_sc}");
    let sc: Value = serde_json::from_str(&body_sc)?;
    assert_eq!(sc["apps"]["callsInWindow"], json!(2));
    assert_eq!(sc["apps"]["contentInLogs"], json!(true));
    let sources: Vec<&str> = sc["metrics"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["source"].as_str())
        .collect();
    assert!(
        sources.contains(&"copilot"),
        "copilot_chat.* must map to copilot: {body_sc}"
    );
    assert_eq!(sc["connections"].as_array().map(Vec::len), Some(1));
    assert_eq!(sc["connections"][0]["connectionId"], json!(conn_id));
    assert_eq!(sc["connections"][0]["failureKind"], json!("authentication"));
    assert!(
        !sc["connections"][0]["lastError"]
            .as_str()
            .unwrap_or("")
            .contains("sk-secret123"),
        "connection lastError must scrub secrets: {body_sc}"
    );

    // 4. Uninstrumented AI HTTP call probe when scoped to a service with 0 LLM spans (`svc_uninst`).
    insert_ch_rows(
        &ch_client,
        "SpanItemV3",
        &[json!({
            "createdAt": t_pt,
            "projectId": project_id,
            "primaryEntityId": svc_uninst,
            "primaryEntityType": "OpenTelemetry",
            "startTime": t_pt,
            "endTime": t_pt,
            "startTimeUnixNano": t_pt_ns,
            "endTimeUnixNano": t_pt_ns + 1_000,
            "durationUnixNano": 1_000,
            "traceId": "88888888888888888888888888888888",
            "spanId": "http000000000001",
            "name": "POST /v1/chat/completions",
            "kind": "SPAN_KIND_CLIENT",
            "statusCode": 1,
            "isLlmSpan": false,
            "retentionDate": retention,
            "attributes": { "server.address": "api.openai.com" },
            "attributeKeys": ["server.address"]
        })],
    )
    .await?;
    let (st_un, body_un) = send_json(
        &router,
        Method::POST,
        "/telemetry/llm/setup-check",
        &hdrs,
        Some(json!({ "serviceId": svc_uninst })),
    )
    .await?;
    assert_eq!(
        st_un,
        StatusCode::OK,
        "setup-check uninstrumented: {body_un}"
    );
    let un: Value = serde_json::from_str(&body_un)?;
    assert_eq!(
        un["apps"]["uninstrumented"][0]["host"],
        json!("api.openai.com")
    );
    assert_eq!(un["apps"]["uninstrumented"][0]["provider"], json!("openai"));

    Ok(())
}

/// Settings that were saved before they were checked are told as the recorders are told them
/// (#17862).
#[tokio::test]
async fn ingest_status_tells_old_settings_as_the_recorders_have_them(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4().to_string();
    let app_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "isSessionReplayAllowed")
           VALUES ($1::uuid, 1, 'Shop', 'shop', true)"#,
    )
    .bind(&project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "RumApplication"
             ("_id", "projectId", "version", "name", "slug", "appIdentifier",
              "isSessionReplayEnabled", "sessionReplayConsentMode", "sessionReplayCaptureTrigger",
              "sessionReplayMaskingMode", "sessionReplayMaskSelectors",
              "sessionReplayAllowedOrigins")
           VALUES ($1::uuid, $2::uuid, 1, 'Shop', 'shop', 'shop', true, 'Required', 'Sometimes',
                   'MaskInputsOnly', $3, $4)"#,
    )
    .bind(&app_id)
    .bind(&project_id)
    .bind(json!([".customer-name", 5]))
    .bind(json!("https://shop.example.com"))
    .execute(&pool)
    .await?;

    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let client =
        ou_db_ch::ClickHouseClient::new(ou_db_ch::ClickHouseConfig::new(mock.url.clone()))?;
    let state = AnalyticsApiState::new(client, Arc::new(HeaderCallers)).with_pg_pool(pool);
    let (status, body) = send_json(
        &analytics_router(Arc::new(state)),
        Method::POST,
        "/telemetry/rum/session-replay/ingest-status",
        &[
            ("tenantid", project_id.as_str()),
            ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
            ("x-ou-permissions", "ProjectOwner"),
        ],
        Some(json!({ "rumApplicationId": app_id })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let told: Value = serde_json::from_str(&body)?;
    assert_eq!(told["consentMode"], "RequireExplicit");
    assert_eq!(told["captureTrigger"], "Always");
    assert_eq!(told["maskingMode"], "MaskAllText");
    assert_eq!(told["allowedOrigins"], json!(["https://shop.example.com"]));
    Ok(())
}

/// `A4-T4-08`: `/telemetry/rum/session-replay/ingest-status` reads the canonical
/// `replay:rate:bytes:{projectId}:{YYYY-MM-DD}` and
/// `replay:rate:bytes-month:{projectId}:{appId}:{YYYY-MM}` byte counters and sums
/// today + yesterday UTC buckets from `replay:refusals:*` / `replay:drops:*`
/// (on both live Valkey hashes AND `LocalCacheBackend` single-node installs).
#[tokio::test]
async fn a4_t4_08_session_replay_ingest_status_reads_canonical_byte_and_24h_health_counters(
) -> Result<(), Box<dyn std::error::Error>> {
    use ou_analytics_api::scope::SnappedWindowCache;
    use ou_cache::{CacheBackend, CacheStructures, LocalCacheBackend, ValkeyCacheBackend};
    use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
    use std::time::Duration;

    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let Some(valkey_url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);

    let project_id = Uuid::new_v4().to_string();
    let app_id = Uuid::new_v4().to_string();
    let app_identifier = "shop-web";
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "isSessionReplayAllowed")
           VALUES ($1::uuid, 1, 'ReplayHealth', $2, true)"#,
    )
    .bind(&project_id)
    .bind(format!("rh-{project_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "RumApplication"
             ("_id", "projectId", "version", "name", "slug", "appIdentifier",
              "isSessionReplayEnabled", "sessionReplaySamplePercentage",
              "sessionReplayRetentionInDays")
           VALUES ($1::uuid, $2::uuid, 1, 'Shop Web', $3, $4, true, 100, 30)"#,
    )
    .bind(&app_id)
    .bind(&project_id)
    .bind(format!("shop-{app_id}"))
    .bind(app_identifier)
    .execute(&pool)
    .await?;

    let now = Utc::now();
    let today = now.format("%Y-%m-%d").to_string();
    let yesterday = (now - ChronoDuration::days(1))
        .format("%Y-%m-%d")
        .to_string();
    let month = now.format("%Y-%m").to_string();

    let day_bytes_key = format!("replay:rate:bytes:{project_id}:{today}");
    let month_bytes_key = format!("replay:rate:bytes-month:{project_id}:{app_id}:{month}");
    let ref_today_key = format!("replay:refusals:{project_id}:{app_identifier}:{today}");
    let ref_yest_key = format!("replay:refusals:{project_id}:{app_identifier}:{yesterday}");
    let drop_today_key = format!("replay:drops:{project_id}:{app_identifier}:{today}");
    let drop_yest_key = format!("replay:drops:{project_id}:{app_identifier}:{yesterday}");

    let ttl = Duration::from_secs(120);
    valkey.set(&day_bytes_key, "12345".to_string(), ttl).await?;
    valkey
        .set(&month_bytes_key, "987654".to_string(), ttl)
        .await?;
    valkey
        .hash_increment_with_expiry(&ref_today_key, "rate-limited", 4, ttl)
        .await?;
    valkey
        .hash_increment_with_expiry(&ref_yest_key, "rate-limited", 6, ttl)
        .await?;
    valkey
        .hash_increment_with_expiry(&ref_today_key, "origin-not-allowed", 3, ttl)
        .await?;
    // Unknown refusal reason must be filtered out of the closed vocabulary!
    valkey
        .hash_increment_with_expiry(&ref_today_key, "bogus-reason", 99, ttl)
        .await?;
    valkey
        .hash_increment_with_expiry(&drop_today_key, "session-erased", 5, ttl)
        .await?;
    valkey
        .hash_increment_with_expiry(&drop_yest_key, "scrub-incomplete", 2, ttl)
        .await?;

    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let mock_client = ClickHouseClient::new(ClickHouseConfig::new(mock.url.clone()))?;
    let valkey_state = Arc::new(
        AnalyticsApiState::new(mock_client.clone(), Arc::new(HeaderCallers))
            .with_pg_pool(pool.clone())
            .with_cache(SnappedWindowCache::new(valkey.clone())),
    );
    let valkey_router = analytics_router(valkey_state);
    let hdrs = [
        ("tenantid", project_id.as_str()),
        ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
        ("x-ou-permissions", "ProjectOwner"),
    ];

    let outcome = async {
        let (st, body) = send_json(
            &valkey_router,
            Method::POST,
            "/telemetry/rum/session-replay/ingest-status",
            &hdrs,
            Some(json!({ "rumApplicationId": app_id })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "valkey ingest-status: {body}");
        let v: Value = serde_json::from_str(&body)?;
        assert_eq!(v["projectBytesUsedToday"], json!(12345));
        assert_eq!(v["applicationBytesUsedThisMonth"], json!(987654));
        assert_eq!(
            v["refusalsLast24h"],
            json!([
                { "reason": "rate-limited", "count": 10 },
                { "reason": "origin-not-allowed", "count": 3 }
            ]),
            "valkey refusals must sum 2 days, filter unknown reasons, sort desc: {body}"
        );
        assert_eq!(
            v["dropsLast24h"],
            json!([
                { "reason": "session-erased", "count": 5 },
                { "reason": "scrub-incomplete", "count": 2 }
            ]),
            "valkey drops must sum 2 days and sort desc: {body}"
        );

        // Zero-Valkey LocalCacheBackend fallback reads the same canonical keys!
        let local = Arc::new(LocalCacheBackend::new(128));
        local.set(&day_bytes_key, "4200".to_string(), ttl).await?;
        local.set(&month_bytes_key, "8400".to_string(), ttl).await?;
        local
            .set(
                &format!("{ref_today_key}:consent-required"),
                "7".to_string(),
                ttl,
            )
            .await?;
        local
            .set(
                &format!("{drop_yest_key}:session-erased"),
                "4".to_string(),
                ttl,
            )
            .await?;
        local
            .set(
                &format!("{drop_today_key}:past-retention"),
                "2".to_string(),
                ttl,
            )
            .await?;
        local
            .set(
                &format!("{drop_today_key}:chunk-offset-out-of-bounds"),
                "1".to_string(),
                ttl,
            )
            .await?;
        let local_state = Arc::new(
            AnalyticsApiState::new(mock_client.clone(), Arc::new(HeaderCallers))
                .with_pg_pool(pool.clone())
                .with_cache(SnappedWindowCache::new(local)),
        );
        let local_router = analytics_router(local_state);
        let (st_l, body_l) = send_json(
            &local_router,
            Method::POST,
            "/telemetry/rum/session-replay/ingest-status",
            &hdrs,
            Some(json!({ "rumApplicationId": app_id })),
        )
        .await?;
        assert_eq!(st_l, StatusCode::OK, "local ingest-status: {body_l}");
        let vl: Value = serde_json::from_str(&body_l)?;
        assert_eq!(vl["projectBytesUsedToday"], json!(4200));
        assert_eq!(vl["applicationBytesUsedThisMonth"], json!(8400));
        assert_eq!(
            vl["refusalsLast24h"],
            json!([{ "reason": "consent-required", "count": 7 }])
        );
        assert_eq!(
            vl["dropsLast24h"],
            json!([
                { "reason": "session-erased", "count": 4 },
                { "reason": "past-retention", "count": 2 },
                { "reason": "chunk-offset-out-of-bounds", "count": 1 }
            ])
        );
        Ok::<(), Box<dyn std::error::Error>>(())
    }
    .await;

    for key in [
        &day_bytes_key,
        &month_bytes_key,
        &ref_today_key,
        &ref_yest_key,
        &drop_today_key,
        &drop_yest_key,
    ] {
        let _ = valkey.delete(key).await;
    }
    outcome
}

/// `A4-T4-09`: `POST /telemetry/profiles/monitor-preview` applies `entityKeys`/`attributes`/
/// singular `profileType`, counts multi-frame matching stacks ONCE (share <= 100%), matches
/// case-insensitively on function or file name, hydrates frameless `ProfileStackV1` rows,
/// and reads the types of one unit, whichever were picked (`OneUnit`).
#[tokio::test]
async fn a4_t4_09_profiles_monitor_preview_filters_single_counts_stacks_hydrates_and_narrows_units(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_ch_db, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = Uuid::new_v4().to_string();
    let svc_a = Uuid::new_v4().to_string();
    let svc_b = Uuid::new_v4().to_string();
    let now = Utc::now();
    let t_pt = now - ChronoDuration::seconds(60);
    let t_str = t_pt.format("%Y-%m-%d %H:%M:%S.000000000").to_string();
    let t_sec = format_clickhouse_datetime(t_pt);
    let t_ns = t_pt.timestamp_nanos_opt().unwrap_or(0);
    let retention = (now + ChronoDuration::days(30))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();

    // Seed ProfileItemV3:
    // - prof-cpu-a: svc_a, cpu (nanoseconds), env=prod
    // - prof-alloc-a: svc_a, alloc_objects (count), env=prod (different unit!)
    // - prof-cpu-b: svc_b, cpu (nanoseconds), env=staging
    let profiles = [
        json!({
            "_id": "p-item-1",
            "createdAt": t_sec,
            "startTime": t_str,
            "endTime": t_str,
            "startTimeUnixNano": t_ns,
            "endTimeUnixNano": t_ns + 1_000_000,
            "durationNano": 1_000_000,
            "projectId": project_id,
            "primaryEntityId": svc_a,
            "primaryEntityType": "OpenTelemetry",
            "entityKeys": [format!("OpenTelemetry:{svc_a}")],
            "profileId": "prof-cpu-a",
            "profileType": "cpu",
            "unit": "nanoseconds",
            "periodType": "cpu",
            "period": 10_000_000,
            "sampleCount": 3,
            "attributes": { "env": "prod" },
            "attributeKeys": ["env"],
            "retentionDate": retention
        }),
        json!({
            "_id": "p-item-2",
            "createdAt": t_sec,
            "startTime": t_str,
            "endTime": t_str,
            "startTimeUnixNano": t_ns,
            "endTimeUnixNano": t_ns + 1_000_000,
            "durationNano": 1_000_000,
            "projectId": project_id,
            "primaryEntityId": svc_a,
            "primaryEntityType": "OpenTelemetry",
            "entityKeys": [format!("OpenTelemetry:{svc_a}")],
            "profileId": "prof-alloc-a",
            "profileType": "alloc_objects",
            "unit": "count",
            "periodType": "alloc_objects",
            "period": 1,
            "sampleCount": 1,
            "attributes": { "env": "prod" },
            "attributeKeys": ["env"],
            "retentionDate": retention
        }),
        json!({
            "_id": "p-item-3",
            "createdAt": t_sec,
            "startTime": t_str,
            "endTime": t_str,
            "startTimeUnixNano": t_ns,
            "endTimeUnixNano": t_ns + 1_000_000,
            "durationNano": 1_000_000,
            "projectId": project_id,
            "primaryEntityId": svc_b,
            "primaryEntityType": "OpenTelemetry",
            "entityKeys": [format!("OpenTelemetry:{svc_b}")],
            "profileId": "prof-cpu-b",
            "profileType": "cpu",
            "unit": "nanoseconds",
            "periodType": "cpu",
            "period": 10_000_000,
            "sampleCount": 1,
            "attributes": { "env": "staging" },
            "attributeKeys": ["env"],
            "retentionDate": retention
        }),
    ];
    let prof_ndjson: String = profiles.iter().map(|r| format!("{r}\n")).collect();
    ch_client
        .insert_json_each_row_bytes("ProfileItemV3", prof_ndjson.as_bytes())
        .await?;

    // ProfileStackV1 row for frameless sample hydration!
    let hydrated_stack = json!({
        "projectId": project_id,
        "stacktraceHash": "hash-hydrated-hot",
        "stacktrace": ["main@app.rs:1", "HotWorker@CheckoutEngine.rs:88"],
        "retentionDate": retention
    });
    ch_client
        .insert_json_each_row_bytes("ProfileStackV1", format!("{hydrated_stack}\n").as_bytes())
        .await?;

    // ProfileSampleItemV3:
    // 1. Recursive multi-frame match on prof-cpu-a (value 40): MUST be counted ONCE (40, not 80!)
    // 2. Frameless ProfileStackV1-hydrated match on prof-cpu-a (value 20)
    // 3. Non-matching sample on prof-cpu-a (value 40) -> cpu-a total = 100, matching = 60 -> 60%!
    // 4. alloc_objects sample on prof-alloc-a (value 999999) -> MUST be excluded by unit narrowing!
    // 5. cpu sample on prof-cpu-b (value 1000) -> MUST be excluded by entityKeys & attributes filters!
    let samples = [
        json!({
            "_id": "ps-1",
            "createdAt": t_sec,
            "time": t_str,
            "timeUnixNano": t_ns,
            "projectId": project_id,
            "primaryEntityId": svc_a,
            "primaryEntityType": "OpenTelemetry",
            "profileId": "prof-cpu-a",
            "profileType": "cpu",
            "value": 40i64,
            "stacktrace": ["HotWorker@CheckoutEngine.rs:10", "HotWorker@CheckoutEngine.rs:20"],
            "stacktraceHash": "hash-recursive",
            "frameTypes": ["native", "native"],
            "retentionDate": retention
        }),
        json!({
            "_id": "ps-2",
            "createdAt": t_sec,
            "time": t_str,
            "timeUnixNano": t_ns,
            "projectId": project_id,
            "primaryEntityId": svc_a,
            "primaryEntityType": "OpenTelemetry",
            "profileId": "prof-cpu-a",
            "profileType": "cpu",
            "value": 20i64,
            "stacktrace": [],
            "stacktraceHash": "hash-hydrated-hot",
            "frameTypes": [],
            "retentionDate": retention
        }),
        json!({
            "_id": "ps-3",
            "createdAt": t_sec,
            "time": t_str,
            "timeUnixNano": t_ns,
            "projectId": project_id,
            "primaryEntityId": svc_a,
            "primaryEntityType": "OpenTelemetry",
            "profileId": "prof-cpu-a",
            "profileType": "cpu",
            "value": 40i64,
            "stacktrace": ["idle@runtime.rs:5"],
            "stacktraceHash": "hash-idle",
            "frameTypes": ["native"],
            "retentionDate": retention
        }),
        json!({
            "_id": "ps-4",
            "createdAt": t_sec,
            "time": t_str,
            "timeUnixNano": t_ns,
            "projectId": project_id,
            "primaryEntityId": svc_a,
            "primaryEntityType": "OpenTelemetry",
            "profileId": "prof-alloc-a",
            "profileType": "alloc_objects",
            "value": 999_999i64,
            "stacktrace": ["alloc@mem.rs:1"],
            "stacktraceHash": "hash-alloc",
            "frameTypes": ["native"],
            "retentionDate": retention
        }),
        json!({
            "_id": "ps-5",
            "createdAt": t_sec,
            "time": t_str,
            "timeUnixNano": t_ns,
            "projectId": project_id,
            "primaryEntityId": svc_b,
            "primaryEntityType": "OpenTelemetry",
            "profileId": "prof-cpu-b",
            "profileType": "cpu",
            "value": 1000i64,
            "stacktrace": ["other@svc_b.rs:1"],
            "stacktraceHash": "hash-b",
            "frameTypes": ["native"],
            "retentionDate": retention
        }),
    ];
    let samp_ndjson: String = samples.iter().map(|r| format!("{r}\n")).collect();
    ch_client
        .insert_json_each_row_bytes("ProfileSampleItemV3", samp_ndjson.as_bytes())
        .await?;

    let state = Arc::new(AnalyticsApiState::new(
        ch_client.clone(),
        Arc::new(HeaderCallers),
    ));
    let router = analytics_router(state);
    let hdrs = [
        ("tenantid", project_id.as_str()),
        ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
        ("x-ou-permissions", "ProjectOwner"),
    ];

    // 1. Filter by `entityKeys` + `attributes` with mixed `profileTypes: ["cpu", "alloc_objects"]`:
    //    `OneUnit` reads `cpu` (3 samples vs 1 sample, nanoseconds),
    //    case-insensitively matches `checkoutengine.rs` across both recursive inline stack
    //    (40, single-counted!) AND ProfileStackV1-hydrated stack (20) = 60 / 100 = 60%!
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/profiles/monitor-preview",
        &hdrs,
        Some(json!({
            "lastXSecondsOfProfiles": 600,
            "entityKeys": [format!("OpenTelemetry:{svc_a}")],
            "attributes": { "env": "prod" },
            "profileTypes": ["cpu", "alloc_objects"],
            "functionName": "checkoutengine.rs"
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "monitor-preview: {body}");
    let v: Value = serde_json::from_str(&body)?;
    assert_eq!(
        v["profileCount"],
        json!(2),
        "entityKeys + attributes filters out svc_b leaving 2 svc_a profiles: {body}"
    );
    let share = v["functionShare"]["sharePercent"].as_f64().unwrap_or(-1.0);
    assert!(
        (share - 60.0).abs() < 1e-6,
        "expected 60.0% share (single-counted recursive 40 + hydrated 20 out of narrowed cpu total 100; never > 100%): {body}"
    );
    assert_eq!(
        v["functionShare"]["windowSampleCount"],
        json!(3),
        "unit narrowing must keep only the 3 cpu samples (excluding alloc_objects and svc_b): {body}"
    );

    // The same with every kind of profile, and with a text that both types have. The answer says
    // which were read.
    for any in [json!({}), json!({ "profileType": "C" })] {
        let mut asked = json!({
            "lastXSecondsOfProfiles": 600,
            "entityKeys": [format!("OpenTelemetry:{svc_a}")],
            "functionName": "checkoutengine.rs"
        });
        if let (Some(asked), Some(any)) = (asked.as_object_mut(), any.as_object()) {
            asked.extend(any.clone());
        }
        let preview = "/telemetry/profiles/monitor-preview";
        let (st, body) = send_json(&router, Method::POST, preview, &hdrs, Some(asked)).await?;
        assert_eq!(st, StatusCode::OK, "{any}: {body}");
        let v: Value = serde_json::from_str(&body)?;
        assert_eq!(v["profileCount"], json!(2), "{any}: {body}");
        assert_eq!(
            v["functionShare"],
            json!({
                "functionName": "checkoutengine.rs", "sharePercent": 60.0, "windowSampleCount": 3,
                "profileTypes": ["cpu"], "leftOutProfileTypes": ["alloc_objects"],
            }),
            "{any}: {body}"
        );
    }

    // An attribute is held to every operator that the monitor's own check knows, and to each of
    // several on it.
    let is_not_prod = json!({ "_type": "NotEqual", "value": "prod" });
    let begins_with_p = json!({ "_type": "StartsWith", "value": "P" });
    for (filter, expected) in [
        (json!("prod"), 2),
        (is_not_prod.clone(), 1),
        (begins_with_p.clone(), 2),
        (json!([begins_with_p, is_not_prod]), 0),
        (json!(["prod", "staging"]), 3),
    ] {
        let asked = json!({ "lastXSecondsOfProfiles": 600, "attributes": { "env": filter } });
        let preview = "/telemetry/profiles/monitor-preview";
        let (st, body) = send_json(&router, Method::POST, preview, &hdrs, Some(asked)).await?;
        assert_eq!(st, StatusCode::OK, "{filter}: {body}");
        let v: Value = serde_json::from_str(&body)?;
        assert_eq!(v["profileCount"], json!(expected), "{filter}: {body}");
    }

    // 2. Singular `profileType` substring ("ALLOC") overrides `profileTypes` and selects `alloc_objects`.
    let (st_alloc, body_alloc) = send_json(
        &router,
        Method::POST,
        "/telemetry/profiles/monitor-preview",
        &hdrs,
        Some(json!({
            "lastXSecondsOfProfiles": 600,
            "entityKeys": [format!("OpenTelemetry:{svc_a}")],
            "profileType": "ALLOC",
            "profileTypes": ["cpu"],
            "functionName": "mem.rs"
        })),
    )
    .await?;
    assert_eq!(
        st_alloc,
        StatusCode::OK,
        "monitor-preview alloc: {body_alloc}"
    );
    let va: Value = serde_json::from_str(&body_alloc)?;
    assert_eq!(va["profileCount"], json!(1), "{body_alloc}");
    assert_eq!(
        va["functionShare"]["sharePercent"],
        json!(100.0),
        "{body_alloc}"
    );
    assert_eq!(
        va["functionShare"]["windowSampleCount"],
        json!(1),
        "{body_alloc}"
    );
    Ok(())
}

/// `A4-T4-02`, `A4-T4-04`, `A4-T4-05`: End-to-end live ClickHouse regression test covering
/// all Product Analytics wire contracts (`summary`, `trend`, `breakdown`, `person`,
/// `event-names`, `event-trend`, `event-breakdown`, `event-properties`, `funnel`, `retention`)
/// and `proj_session_user` cross-event session stitching.
#[tokio::test]
async fn a4_t4_02_04_05_product_analytics_live_wire_contracts_and_session_stitching(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_ch_db, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = Uuid::new_v4().to_string();
    let app_id = Uuid::new_v4().to_string();

    // Anchor on yesterday..today UTC so all timestamps are in the past (before `now`) and deterministic.
    let now = Utc::now();
    let today_start = now
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .ok_or("midnight")?
        .and_utc();
    let day0 = today_start - ChronoDuration::days(2);
    let day1 = today_start - ChronoDuration::days(1);
    let old_day = today_start - ChronoDuration::days(60);
    let fmt64 = |dt: chrono::DateTime<Utc>| dt.format("%Y-%m-%d %H:%M:%S.000000000").to_string();
    let retention_date = (now + ChronoDuration::days(30))
        .format("%Y-%m-%d")
        .to_string();

    let bob_key = "b0".repeat(32);

    // Seed RumProductAnalyticsSessionV1:
    // - s-fin-ret: returning user u:alice on day0 (finalized, 20_000ms, 4 pages, hash-routed URL & mixed spelling!)
    // - s-live-new: brand-new live (unfinalized!) user u:bob on day1 (durationMs=999_999, pageCount=99 -> MUST NOT affect finalized averages!)
    let sessions = [
        json!({
            "projectId": project_id,
            "rumApplicationId": app_id,
            "sessionId": "s-fin-ret",
            "visitorId": "vis-alice",
            "identifiedUserKey": "alicekey",
            "startTime": fmt64(day0 + ChronoDuration::hours(2)),
            "endTime": fmt64(day0 + ChronoDuration::hours(2) + ChronoDuration::seconds(20)),
            "durationMs": 20_000,
            "pageCount": 4,
            "errorCount": 0,
            "frustrationCount": 0,
            "entryPage": "/caf%c3%a9",
            "pages": [
                "https://shop.example.com/#/caf%c3%a9",
                "https://shop.example.com/#/caf%C3%A9",
                "https://shop.example.com/#/checkout"
            ],
            "isFinalized": 1,
            "deviceType": "desktop",
            "browserName": "Chrome",
            "osName": "Linux",
            "countryCode": "US",
            "appVersion": "2.0.0",
            "replayRetentionDate": retention_date
        }),
        json!({
            "projectId": project_id,
            "rumApplicationId": app_id,
            "sessionId": "s-live-new",
            "visitorId": "vis-bob",
            "identifiedUserKey": bob_key,
            "startTime": fmt64(day1 + ChronoDuration::hours(3)),
            "endTime": fmt64(day1 + ChronoDuration::hours(3)),
            "durationMs": 999_999,
            "pageCount": 99,
            "errorCount": 0,
            "frustrationCount": 0,
            "entryPage": "/caf%C3%A9",
            "pages": ["https://shop.example.com/#/caf%C3%A9"],
            "isFinalized": 0,
            "deviceType": "mobile",
            "browserName": "Safari",
            "osName": "iOS",
            "countryCode": "GB",
            "appVersion": "2.0.0",
            "replayRetentionDate": retention_date
        }),
    ];
    let sess_ndjson: String = sessions.iter().map(|r| format!("{r}\n")).collect();
    ch_client
        .insert_json_each_row_bytes("RumProductAnalyticsSessionV1", sess_ndjson.as_bytes())
        .await?;

    // Seed RumProductAnalyticsUserV1 with:
    // - u:alicekey: historical visit 60 days ago (so she is RETURNING in [day0, day1+23h]!)
    // - u:ghostkey: historical visit 60 days ago AND 1 minute ago (outside [day0, day1+23h]!) ->
    //   MUST NOT be counted as active/returning in [day0, day1+23h], and IS counted in totalUsers (not dormant)!
    // - u:dormantkey: only visit 60 days ago -> IS dormant (> 30 days)!
    // Notice bob has NO RumProductAnalyticsUserV1 row (live-only session!).
    let old_ts = old_day.format("%Y-%m-%d %H:%M:%S").to_string();
    let old_month = old_day.format("%Y-%m-01").to_string();
    let now_ts = (now - ChronoDuration::minutes(1))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let now_month = now.format("%Y-%m-01").to_string();
    ch_client
        .execute(&format!(
            "INSERT INTO `{}`.RumProductAnalyticsUserV1 \
             (projectId, rumApplicationId, personKey, month, firstSeen, lastSeen, sessions, deviceType, countryCode) \
             SELECT '{project_id}', '{app_id}', pk, toDate(m), toDateTime64(fs, 9), toDateTime64(ls, 9), \
                    uniqState(sid), argMaxState(dev, toDateTime64(ls, 9)), argMaxState(cc, toDateTime64(ls, 9)) \
             FROM VALUES(\
               'pk String, m String, fs String, ls String, sid String, dev String, cc String', \
               ('u:alicekey', '{old_month}', '{old_ts}', '{old_ts}', 's-alice-old', 'desktop', 'US'), \
               ('u:ghostkey', '{old_month}', '{old_ts}', '{old_ts}', 's-ghost-old', 'desktop', 'US'), \
               ('u:ghostkey', '{now_month}', '{now_ts}', '{now_ts}', 's-ghost-now', 'desktop', 'US'), \
               ('u:dormantkey', '{old_month}', '{old_ts}', '{old_ts}', 's-dorm-old', 'desktop', 'US') \
             ) GROUP BY pk, m, fs, ls",
            ch_client.database()
        ))
        .await?;

    // Seed RumProductAnalyticsEventV1 covering:
    // - Session `s-stitch`:
    //   - `session` start at day0 + 01:00 (anonymous: visitorId='vis-stitch', identifiedUserKey='')
    //   - `custom` `view_item` at day0 + 02:00 (anonymous!) -> dead funnel start (next step > 1h later)
    //   - `custom` `view_item` at day1 + 22:30 (anonymous!) -> converting funnel start!
    //   - `custom` `buy` at day1 + 23:10 (AFTER range end day1 + 23:00, WITHIN 1h windowMs, AND signed-in: identifiedUserKey='stitcheduser'!)
    //   - `page` `/caf%c3%a9` at day0 + 02:05 (anonymous) and `/caf%C3%A9` at day0 + 02:10 (signed-in!)
    // - Session `s-ret-early`:
    //   - user `u:earlyuser` does `return_ev` at day0 + 01:00 (BEFORE `start_ev` at day0 + 05:00!) ->
    //     period 0 return count MUST be 0 (not 1!)
    // - Session `s-drop-funnel`:
    //   - user `u:dropper` does `view_item` at day0 + 03:00 and NEVER does `buy` -> funnel 1/2 = 0.5!
    let range_start = day0;
    let range_end = day1 + ChronoDuration::hours(23);
    let events = [
        json!({
            "projectId": project_id,
            "rumApplicationId": app_id,
            "sessionId": "s-stitch",
            "visitorId": "vis-stitch",
            "identifiedUserKey": "",
            "time": fmt64(day0 + ChronoDuration::hours(1)),
            "kind": "session",
            "name": "",
            "page": "/home",
            "properties": { "plan": "pro", "source": "web" },
            "userProperties": { "tier": "enterprise" },
            "deviceType": "desktop",
            "browserName": "Chrome",
            "osName": "Linux",
            "countryCode": "US",
            "appVersion": "2.0.0"
        }),
        json!({
            "projectId": project_id,
            "rumApplicationId": app_id,
            "sessionId": "s-stitch",
            "visitorId": "vis-stitch",
            "identifiedUserKey": "",
            "time": fmt64(day0 + ChronoDuration::hours(2)),
            "kind": "custom",
            "name": "view_item",
            "page": "/caf%c3%a9",
            "properties": { "plan": "pro", "sku": "a1" },
            "userProperties": { "tier": "enterprise", "cohort": "beta" },
            "deviceType": "desktop",
            "browserName": "Chrome",
            "osName": "Linux",
            "countryCode": "US",
            "appVersion": "2.0.0"
        }),
        json!({
            "projectId": project_id,
            "rumApplicationId": app_id,
            "sessionId": "s-stitch",
            "visitorId": "vis-stitch",
            "identifiedUserKey": "",
            "time": fmt64(day0 + ChronoDuration::hours(2) + ChronoDuration::minutes(5)),
            "kind": "page",
            "name": "/caf%c3%a9",
            "page": "/caf%c3%a9",
            "properties": {},
            "userProperties": {},
            "deviceType": "desktop",
            "browserName": "Chrome",
            "osName": "Linux",
            "countryCode": "US",
            "appVersion": "2.0.0"
        }),
        json!({
            "projectId": project_id,
            "rumApplicationId": app_id,
            "sessionId": "s-stitch",
            "visitorId": "vis-stitch",
            "identifiedUserKey": "stitcheduser",
            "time": fmt64(day0 + ChronoDuration::hours(2) + ChronoDuration::minutes(10)),
            "kind": "page",
            "name": "/caf%C3%A9",
            "page": "/caf%C3%A9",
            "properties": {},
            "userProperties": {},
            "deviceType": "desktop",
            "browserName": "Chrome",
            "osName": "Linux",
            "countryCode": "US",
            "appVersion": "2.0.0"
        }),
        // Second step-0 start near end of range (anonymous in session s-stitch-2), followed by step-1
        // AFTER range_end (within 1h windowMs) and signed-in as the same `stitcheduser`!
        json!({
            "projectId": project_id,
            "rumApplicationId": app_id,
            "sessionId": "s-stitch-2",
            "visitorId": "vis-stitch",
            "identifiedUserKey": "",
            "time": fmt64(day1 + ChronoDuration::hours(22) + ChronoDuration::minutes(30)),
            "kind": "custom",
            "name": "view_item",
            "page": "/caf%C3%A9",
            "properties": { "plan": "pro" },
            "userProperties": { "tier": "enterprise" },
            "deviceType": "desktop",
            "browserName": "Chrome",
            "osName": "Linux",
            "countryCode": "US",
            "appVersion": "2.0.0"
        }),
        json!({
            "projectId": project_id,
            "rumApplicationId": app_id,
            "sessionId": "s-stitch-2",
            "visitorId": "vis-stitch",
            "identifiedUserKey": "stitcheduser",
            "time": fmt64(day1 + ChronoDuration::hours(23) + ChronoDuration::minutes(10)),
            "kind": "custom",
            "name": "buy",
            "page": "/checkout",
            "properties": {},
            "userProperties": {},
            "deviceType": "desktop",
            "browserName": "Chrome",
            "osName": "Linux",
            "countryCode": "US",
            "appVersion": "2.0.0"
        }),
        // Dropper who does view_item only (so conversion = 1/2 = 0.5).
        json!({
            "projectId": project_id,
            "rumApplicationId": app_id,
            "sessionId": "s-dropper",
            "visitorId": "vis-dropper",
            "identifiedUserKey": "dropperuser",
            "time": fmt64(day0 + ChronoDuration::hours(3)),
            "kind": "custom",
            "name": "view_item",
            "page": "/home",
            "properties": { "plan": "free" },
            "userProperties": { "tier": "starter" },
            "deviceType": "desktop",
            "browserName": "Chrome",
            "osName": "Linux",
            "countryCode": "US",
            "appVersion": "2.0.0"
        }),
        // Retention early-return test: `return_ev` at day0 + 01:00 BEFORE `start_ev` at day0 + 05:00!
        json!({
            "projectId": project_id,
            "rumApplicationId": app_id,
            "sessionId": "s-ret-early",
            "visitorId": "vis-early",
            "identifiedUserKey": "earlyuser",
            "time": fmt64(day0 + ChronoDuration::hours(1)),
            "kind": "custom",
            "name": "return_ev",
            "page": "/home",
            "properties": {},
            "userProperties": {},
            "deviceType": "desktop",
            "browserName": "Chrome",
            "osName": "Linux",
            "countryCode": "US",
            "appVersion": "2.0.0"
        }),
        json!({
            "projectId": project_id,
            "rumApplicationId": app_id,
            "sessionId": "s-ret-early",
            "visitorId": "vis-early",
            "identifiedUserKey": "earlyuser",
            "time": fmt64(day0 + ChronoDuration::hours(5)),
            "kind": "custom",
            "name": "start_ev",
            "page": "/home",
            "properties": {},
            "userProperties": {},
            "deviceType": "desktop",
            "browserName": "Chrome",
            "osName": "Linux",
            "countryCode": "US",
            "appVersion": "2.0.0"
        }),
        // Retention on day1: `earlyuser` returns on day1 (offset 1 -> count 1!)
        json!({
            "projectId": project_id,
            "rumApplicationId": app_id,
            "sessionId": "s-ret-day1",
            "visitorId": "vis-early",
            "identifiedUserKey": "earlyuser",
            "time": fmt64(day1 + ChronoDuration::hours(4)),
            "kind": "custom",
            "name": "return_ev",
            "page": "/home",
            "properties": {},
            "userProperties": {},
            "deviceType": "desktop",
            "browserName": "Chrome",
            "osName": "Linux",
            "countryCode": "US",
            "appVersion": "2.0.0"
        }),
    ];
    let ev_ndjson: String = events.iter().map(|r| format!("{r}\n")).collect();
    ch_client
        .insert_json_each_row_bytes("RumProductAnalyticsEventV1", ev_ndjson.as_bytes())
        .await?;

    let state = Arc::new(AnalyticsApiState::new(
        ch_client.clone(),
        Arc::new(HeaderCallers),
    ));
    let router = analytics_router(state);
    let hdrs = [
        ("tenantid", project_id.as_str()),
        ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
        ("x-ou-permissions", "ProjectOwner"),
    ];
    let start_iso = range_start.to_rfc3339();
    let end_iso = range_end.to_rfc3339();

    // 1. A4-T4-04 `summary`:
    //    - activeUsers=2 (alice returning, bob new; ghost excluded!)
    //    - medianSessionMs=20000 and averagePagesPerSession=4.0 (finalized s-fin-ret ONLY; live 999999/99 excluded!)
    //    - totalUsers=4 (alice, ghost, dormant, + live-only bob!), dormantUsers=1 (dormant only!)
    //    - dataStartedAt is non-null from RumProductAnalyticsSessionV1
    let (st_sum, body_sum) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/summary",
        &hdrs,
        Some(json!({
            "rumApplicationId": app_id,
            "startTime": start_iso,
            "endTime": end_iso,
            "dormantAfterDays": 30
        })),
    )
    .await?;
    assert_eq!(st_sum, StatusCode::OK, "pa summary: {body_sum}");
    let v_sum: Value = serde_json::from_str(&body_sum)?;
    assert_eq!(v_sum["current"]["activeUsers"], json!(2), "{body_sum}");
    assert_eq!(v_sum["current"]["newUsers"], json!(1), "{body_sum}");
    assert_eq!(v_sum["current"]["returningUsers"], json!(1), "{body_sum}");
    assert_eq!(v_sum["current"]["sessions"], json!(2), "{body_sum}");
    assert_eq!(v_sum["current"]["finishedSessions"], json!(1), "{body_sum}");
    assert_eq!(
        v_sum["current"]["medianSessionMs"],
        json!(20_000),
        "{body_sum}"
    );
    assert_eq!(
        v_sum["current"]["averagePagesPerSession"],
        json!(4.0),
        "{body_sum}"
    );
    assert_eq!(
        v_sum["current"]["sessionLengths"],
        json!([0, 1, 0, 0, 0, 0, 0]),
        "only finalized 20s session counted in bucket 1: {body_sum}"
    );
    assert_eq!(
        v_sum["totalUsers"],
        json!(4),
        "must include live-only bob: {body_sum}"
    );
    assert_eq!(
        v_sum["dormantUsers"],
        json!(1),
        "only dormantkey is dormant: {body_sum}"
    );
    assert!(
        v_sum["dataStartedAt"].as_i64().unwrap_or(0) > 0,
        "{body_sum}"
    );

    // 2. A4-T4-02 `trend`: `{ timeZone, days: [{ day, activeUsers, weeklyActiveUsers, monthlyActiveUsers, newUsers, returningUsers, sessions, desktopSessions, mobileSessions, tabletSessions, otherSessions }] }`
    let (st_tr, body_tr) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/trend",
        &hdrs,
        Some(json!({
            "rumApplicationId": app_id,
            "startTime": start_iso,
            "endTime": end_iso,
            "timeZone": "UTC"
        })),
    )
    .await?;
    assert_eq!(st_tr, StatusCode::OK, "pa trend: {body_tr}");
    let v_tr: Value = serde_json::from_str(&body_tr)?;
    assert_eq!(v_tr["timeZone"], json!("UTC"));
    assert!(
        v_tr.get("buckets").is_none(),
        "must NOT emit legacy buckets key"
    );
    let tr_days = v_tr["days"].as_array().ok_or("trend days")?;
    assert_eq!(tr_days.len(), 2, "dense 2 calendar days: {body_tr}");
    assert_eq!(
        tr_days[0]["day"],
        json!(day0.format("%Y-%m-%d").to_string())
    );
    assert_eq!(tr_days[0]["activeUsers"], json!(1));
    assert_eq!(tr_days[0]["returningUsers"], json!(1));
    assert_eq!(tr_days[0]["desktopSessions"], json!(1));
    assert_eq!(
        tr_days[1]["day"],
        json!(day1.format("%Y-%m-%d").to_string())
    );
    assert_eq!(tr_days[1]["activeUsers"], json!(1));
    assert_eq!(tr_days[1]["weeklyActiveUsers"], json!(2));
    assert_eq!(tr_days[1]["newUsers"], json!(1));
    assert_eq!(tr_days[1]["mobileSessions"], json!(1));

    // 3. A4-T4-04 `breakdown` (page): WITH TOTALS + URL hash-route & spelling collapse!
    let (st_bd, body_bd) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/breakdown",
        &hdrs,
        Some(json!({
            "rumApplicationId": app_id,
            "startTime": start_iso,
            "endTime": end_iso,
            "dimension": "page"
        })),
    )
    .await?;
    assert_eq!(st_bd, StatusCode::OK, "pa breakdown: {body_bd}");
    let v_bd: Value = serde_json::from_str(&body_bd)?;
    assert_eq!(
        v_bd["totalUsers"],
        json!(2),
        "WITH TOTALS distinct users: {body_bd}"
    );
    assert_eq!(
        v_bd["totalSessions"],
        json!(2),
        "WITH TOTALS paAllSessions: {body_bd}"
    );
    let bd_rows = v_bd["rows"].as_array().ok_or("bd rows")?;
    assert_eq!(
        bd_rows.len(),
        2,
        "/caf%c3%a9 and /caf%C3%A9 must collapse into 1 row + /checkout: {body_bd}"
    );
    assert_eq!(bd_rows[0]["value"], json!("/caf%C3%A9"));
    assert_eq!(bd_rows[0]["users"], json!(2));
    assert_eq!(bd_rows[0]["sessions"], json!(2));

    // 4. A4-T4-04 `person`: the live-only user bob (absent from RumProductAnalyticsUserV1) returns non-null `person`!
    let (st_p, body_p) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/person",
        &hdrs,
        Some(json!({
            "rumApplicationId": app_id,
            "personKey": format!("u:{bob_key}")
        })),
    )
    .await?;
    assert_eq!(st_p, StatusCode::OK, "pa person: {body_p}");
    let v_p: Value = serde_json::from_str(&body_p)?;
    assert_eq!(
        v_p["person"]["personKey"],
        json!(format!("u:{bob_key}")),
        "{body_p}"
    );
    assert_eq!(v_p["person"]["totalSessions"], json!(1));
    assert_eq!(v_p["sessions"].as_array().map(Vec::len), Some(1));
    assert_eq!(v_p["sessions"][0]["pages"], json!(["/caf%C3%A9"]));

    // 5. A4-T4-02 + A4-T4-05 `event-names`: `{ events: [{ kind, name, events, users, lastSeenAt }], hasMore, dataStartedAt }`
    //    with page spelling collapse + cross-event session stitching (`s-stitch` had anon + signed-in page views -> 1 user!).
    let (st_en, body_en) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/event-names",
        &hdrs,
        Some(json!({
            "rumApplicationId": app_id,
            "startTime": start_iso,
            "endTime": end_iso
        })),
    )
    .await?;
    assert_eq!(st_en, StatusCode::OK, "pa event-names: {body_en}");
    let v_en: Value = serde_json::from_str(&body_en)?;
    assert!(
        v_en.get("eventNames").is_none(),
        "must NOT emit legacy eventNames key"
    );
    assert_eq!(v_en["hasMore"], json!(false));
    assert!(v_en["dataStartedAt"].as_i64().unwrap_or(0) > 0, "{body_en}");
    let cafe_ev = v_en["events"]
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .find(|e| e["kind"] == "page" && e["name"] == "/caf%C3%A9")
        })
        .ok_or("collapsed /caf%C3%A9 page event")?;
    assert_eq!(cafe_ev["events"], json!(2));
    assert_eq!(
        cafe_ev["users"],
        json!(1),
        "anonymous + signed-in page events in s-stitch must stitch to 1 user: {body_en}"
    );
    assert!(cafe_ev["lastSeenAt"].as_i64().unwrap_or(0) > 0);

    // 6. A4-T4-02 + A4-T4-05 `event-trend`: `{ timeZone, days: [{ day, events, users }], totalEvents, totalUsers, totalSessions }`
    let (st_et, body_et) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/event-trend",
        &hdrs,
        Some(json!({
            "rumApplicationId": app_id,
            "startTime": start_iso,
            "endTime": end_iso,
            "timeZone": "UTC",
            "event": { "kind": "custom", "name": "view_item" }
        })),
    )
    .await?;
    assert_eq!(st_et, StatusCode::OK, "pa event-trend: {body_et}");
    let v_et: Value = serde_json::from_str(&body_et)?;
    assert_eq!(v_et["timeZone"], json!("UTC"));
    assert_eq!(v_et["totalEvents"], json!(3), "{body_et}");
    assert_eq!(
        v_et["totalUsers"],
        json!(2),
        "s-stitch + s-stitch-2 both stitch to u:stitcheduser, plus u:dropperuser = 2 users: {body_et}"
    );
    assert_eq!(v_et["totalSessions"], json!(3));
    assert_eq!(v_et["days"].as_array().map(Vec::len), Some(2));

    // 7. A4-T4-02 `event-properties`: `{ propertyKeys, userPropertyKeys }`
    let (st_ep, body_ep) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/event-properties",
        &hdrs,
        Some(json!({
            "rumApplicationId": app_id,
            "startTime": start_iso,
            "endTime": end_iso,
            "event": { "kind": "custom", "name": "view_item" }
        })),
    )
    .await?;
    assert_eq!(st_ep, StatusCode::OK, "pa event-properties: {body_ep}");
    let v_ep: Value = serde_json::from_str(&body_ep)?;
    assert!(
        v_ep.get("properties").is_none(),
        "must NOT emit legacy properties key"
    );
    assert_eq!(v_ep["propertyKeys"], json!(["plan", "sku"]));
    assert_eq!(v_ep["userPropertyKeys"], json!(["tier", "cohort"]));

    // 8. A4-T4-02 + A4-T4-05 `funnel`:
    //    - `u:stitcheduser` starts anonymously (early dead start + late converting start in s-stitch-2),
    //      completes `buy` AFTER range_end (within 1h windowMs) while signed-in -> STITCHED & MATCHED!
    //    - `u:dropperuser` only does `view_item` -> 1 of 2 converts -> conversionFromStart = 0.5 (0..1 fraction!)
    let (st_fn, body_fn) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/funnel",
        &hdrs,
        Some(json!({
            "rumApplicationId": app_id,
            "startTime": start_iso,
            "endTime": end_iso,
            "windowMs": 3_600_000,
            "steps": [
                { "kind": "custom", "name": "view_item" },
                { "kind": "custom", "name": "buy" }
            ]
        })),
    )
    .await?;
    assert_eq!(st_fn, StatusCode::OK, "pa funnel: {body_fn}");
    let v_fn: Value = serde_json::from_str(&body_fn)?;
    assert_eq!(v_fn["steps"][0]["people"], json!(2), "{body_fn}");
    assert_eq!(v_fn["steps"][0]["conversionFromStart"], json!(1.0));
    assert_eq!(v_fn["steps"][0]["conversionFromPrevious"], json!(1.0));
    assert_eq!(
        v_fn["steps"][1]["people"],
        json!(1),
        "stitched + extended window + best chain: {body_fn}"
    );
    assert_eq!(
        v_fn["steps"][1]["conversionFromStart"],
        json!(0.5),
        "conversionFromStart MUST be 0..1 fraction, not 50.0: {body_fn}"
    );
    assert_eq!(v_fn["steps"][1]["conversionFromPrevious"], json!(0.5));
    assert_eq!(v_fn["steps"][1]["droppedOff"], json!(1));
    assert_eq!(
        v_fn["steps"][1]["medianMsFromPrevious"],
        json!(40 * 60 * 1000)
    );

    // 9. A4-T4-02 + A4-T4-05 `retention`:
    //    - Daily cohorts formatted as `YYYY-MM-DD`, dense calendar periods with `null` for future periods,
    //    - Return event in period 0 BEFORE `firstStart` is ignored (`returning[0] == 0`),
    //    - Return event on day 1 counts (`returning[1] == 1`)!
    let (st_rt, body_rt) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/retention",
        &hdrs,
        Some(json!({
            "rumApplicationId": app_id,
            "startTime": start_iso,
            "endTime": end_iso,
            "period": "day",
            "timeZone": "UTC",
            "startEvent": { "kind": "custom", "name": "start_ev" },
            "returnEvent": { "kind": "custom", "name": "return_ev" }
        })),
    )
    .await?;
    assert_eq!(st_rt, StatusCode::OK, "pa retention: {body_rt}");
    let v_rt: Value = serde_json::from_str(&body_rt)?;
    let cohorts = v_rt["cohorts"].as_array().ok_or("cohorts")?;
    assert_eq!(cohorts.len(), 2, "dense 2 daily cohorts: {body_rt}");
    assert_eq!(
        cohorts[0]["start"],
        json!(day0.format("%Y-%m-%d").to_string())
    );
    assert_eq!(cohorts[0]["people"], json!(1));
    assert_eq!(
        cohorts[0]["returning"],
        json!([0, 1]),
        "return_ev earlier than firstStart in period 0 must be ignored; day1 return counts: {body_rt}"
    );
    assert_eq!(
        cohorts[1]["start"],
        json!(day1.format("%Y-%m-%d").to_string())
    );
    assert_eq!(cohorts[1]["people"], json!(0));
    assert_eq!(
        cohorts[1]["returning"],
        json!([0, null]),
        "future period offset 1 for last cohort must be null: {body_rt}"
    );

    Ok(())
}
