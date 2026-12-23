use crate::common;
use crate::common::{ndjson, owner_headers, send_json, send_raw, MockClickHouse, TEST_TENANT_ID};
use axum::http::{Method, StatusCode};
use base64::Engine;
use chrono::{TimeZone, Utc};
use ou_analytics_api::promql_loki::{
    build_logql_where_sql, build_promql_selector_sql, compute_histogram_quantile,
    parse_duration_ms, parse_logql, parse_promql, BinaryOp, EvalSeries, Grouping, LineFilterOp,
    LogMetricFn, LogQLExpr, MatchOp, PromAggOp, PromExpr, SamplePoint,
};
use ou_analytics_api::scope::TelemetryServiceFilter;
use ou_db_ch::Statement;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

/// ClickHouse's answer to a query it stopped at its `max_execution_time`, as
/// the server sends it: ou-db-ch tells a timeout by its code and type, as Node does.
const TIMED_OUT: &str = "Code: 159. DB::Exception: Timeout exceeded: elapsed 1000.206 ms, maximum: 1000 ms. (TIMEOUT_EXCEEDED) (version 26.7.38.18 (official build))";

#[test]
fn promql_parser_duration_sql_and_histogram_quantile() -> Result<(), Box<dyn std::error::Error>> {
    // Duration parsing (single, compound, float seconds, invalid)
    assert_eq!(parse_duration_ms("500ms")?, 500);
    assert_eq!(parse_duration_ms("30s")?, 30_000);
    assert_eq!(parse_duration_ms("5m")?, 300_000);
    assert_eq!(parse_duration_ms("2h")?, 7_200_000);
    assert_eq!(parse_duration_ms("1d")?, 86_400_000);
    assert_eq!(parse_duration_ms("1w")?, 604_800_000);
    assert_eq!(parse_duration_ms("1y")?, 31_536_000_000);
    assert_eq!(parse_duration_ms("1h30m")?, 5_400_000);
    assert_eq!(parse_duration_ms("15")?, 15_000);
    assert!(parse_duration_ms("").is_err());
    assert!(parse_duration_ms("10q").is_err());

    // Selectors, matchers, offset, matrix, aggregations, calls, binary/unary
    let e1 = parse_promql(
        r#"http_requests_total{job="api", code!="500", path=~"/v1/.*", env!~"dev.*"} offset 5m"#,
    )?;
    match &e1 {
        PromExpr::VectorSelector(sel) => {
            assert_eq!(sel.metric_name.as_deref(), Some("http_requests_total"));
            assert_eq!(sel.matchers.len(), 4);
            assert_eq!(sel.matchers[0].op, MatchOp::Eq);
            assert_eq!(sel.matchers[1].op, MatchOp::Neq);
            assert_eq!(sel.matchers[2].op, MatchOp::RegexEq);
            assert_eq!(sel.matchers[3].op, MatchOp::RegexNeq);
            assert_eq!(sel.offset_ms, 300_000);

            let start = Utc
                .with_ymd_and_hms(2026, 5, 1, 10, 0, 0)
                .single()
                .ok_or("s")?;
            let end = Utc
                .with_ymd_and_hms(2026, 5, 1, 11, 0, 0)
                .single()
                .ok_or("e")?;
            let sql = build_promql_selector_sql(
                "oneuptime",
                common::TEST_TENANT_ID,
                &TelemetryServiceFilter::default(),
                sel,
                start,
                end,
            );
            assert!(sql.sql.contains("MetricItemV3"));
            assert!(sql.sql.contains("match("));
            assert!(sql.sql.contains("NOT match("));
        }
        other => return Err(format!("expected VectorSelector, got {other:?}").into()),
    }

    // Aggregations with by / without (both prefix and postfix forms)
    let e2 = parse_promql(r#"sum by (job, instance) (rate(http_requests_total[5m]))"#)?;
    assert!(matches!(
        e2,
        PromExpr::Aggregation {
            op: PromAggOp::Sum,
            grouping: Some(Grouping::By(_)),
            ..
        }
    ));
    let e3 = parse_promql(r#"avg(http_latency) without (pod)"#)?;
    assert!(matches!(
        e3,
        PromExpr::Aggregation {
            op: PromAggOp::Avg,
            grouping: Some(Grouping::Without(_)),
            ..
        }
    ));

    // Binary, unary, parens, comparisons
    let e4 = parse_promql(r#"-(1 + 2 * 3 - 4 / 2 % 2)"#)?;
    assert!(matches!(e4, PromExpr::UnaryNeg(_)));
    let e5 = parse_promql(r#"a == 1"#)?;
    assert!(matches!(
        e5,
        PromExpr::Binary {
            op: BinaryOp::Eq,
            ..
        }
    ));
    let _ = parse_promql(r#"a != 2"#)?;
    let _ = parse_promql(r#"a > 3"#)?;
    let _ = parse_promql(r#"a >= 4"#)?;
    let _ = parse_promql(r#"a < 5"#)?;
    let _ = parse_promql(r#"a <= 6"#)?;
    let _ =
        parse_promql(r#"histogram_quantile(0.95, sum by (le) (rate(http_duration_bucket[5m])))"#)?;

    // Invalid PromQL
    assert!(parse_promql("").is_err());
    assert!(parse_promql("sum(").is_err());
    assert!(parse_promql("metric{unterminated").is_err());

    // Histogram quantile interpolation (classic buckets + edge phi < 0 / > 1 / empty / single bucket)
    let make_bucket = |le: &str, v: f64| EvalSeries {
        labels: BTreeMap::from([
            ("__name__".to_string(), "http_dur_bucket".to_string()),
            ("service".to_string(), "api".to_string()),
            ("le".to_string(), le.to_string()),
        ]),
        samples: vec![SamplePoint {
            ts_ms: 1_700_000_000_000,
            value: v,
        }],
    };
    let buckets = vec![
        make_bucket("0.1", 10.0),
        make_bucket("0.5", 50.0),
        make_bucket("1.0", 90.0),
        make_bucket("+Inf", 100.0),
    ];
    let p95 = compute_histogram_quantile(0.95, buckets.clone());
    assert_eq!(p95.len(), 1);
    assert!((p95[0].samples[0].value - 1.0).abs() < 1e-6);

    let p50 = compute_histogram_quantile(0.50, buckets.clone());
    assert!((p50[0].samples[0].value - 0.5).abs() < 1e-6);

    let p_neg = compute_histogram_quantile(-0.1, buckets.clone());
    assert!(
        p_neg[0].samples[0].value.is_infinite() && p_neg[0].samples[0].value.is_sign_negative()
    );
    let p_over = compute_histogram_quantile(1.5, buckets);
    assert!(
        p_over[0].samples[0].value.is_infinite() && p_over[0].samples[0].value.is_sign_positive()
    );

    Ok(())
}

#[test]
fn logql_parser_and_sql_compiler() -> Result<(), Box<dyn std::error::Error>> {
    let q1 = parse_logql(
        r#"{level="error", service!="health", host=~"web-.*", env!~"dev"} |= "timeout" != "retry" |~ "err[0-9]+" !~ "ignore""#,
    )?;
    match &q1 {
        LogQLExpr::Logs(pl) => {
            assert_eq!(pl.matchers.len(), 4);
            assert_eq!(pl.line_filters.len(), 4);
            assert_eq!(pl.line_filters[0].op, LineFilterOp::Contains);
            assert_eq!(pl.line_filters[1].op, LineFilterOp::NotContains);
            assert_eq!(pl.line_filters[2].op, LineFilterOp::Regex);
            assert_eq!(pl.line_filters[3].op, LineFilterOp::NotRegex);

            let mut stmt = Statement::from_sql("SELECT * FROM oneuptime.LogItemV3");
            let start = Utc
                .with_ymd_and_hms(2026, 5, 1, 10, 0, 0)
                .single()
                .ok_or("s")?;
            let end = Utc
                .with_ymd_and_hms(2026, 5, 1, 11, 0, 0)
                .single()
                .ok_or("e")?;
            build_logql_where_sql(
                &mut stmt,
                common::TEST_TENANT_ID,
                &TelemetryServiceFilter::default(),
                pl,
                start,
                end,
            );
            assert!(stmt.sql.contains("lowerUTF8(coalesce(severityText"));
            assert!(stmt.sql.contains("position(coalesce(body, '')"));
            assert!(stmt.sql.contains("match(coalesce(body"));
        }
        other => return Err(format!("expected Logs, got {other:?}").into()),
    }

    let q2 = parse_logql(r#"sum by (detected_level) (rate({level="error"} |= "500" [5m]))"#)?;
    assert!(matches!(
        q2,
        LogQLExpr::Metric {
            outer_agg: Some((PromAggOp::Sum, Some(Grouping::By(_)), None)),
            func: LogMetricFn::Rate,
            range_ms: 300_000,
            ..
        }
    ));

    let q3 = parse_logql(r#"count_over_time({service="api"}[1m])"#)?;
    assert!(matches!(
        q3,
        LogQLExpr::Metric {
            outer_agg: None,
            func: LogMetricFn::CountOverTime,
            range_ms: 60_000,
            ..
        }
    ));

    assert!(parse_logql("").is_err());
    assert!(parse_logql("bad_func({a=\"b\"}[5m])").is_err());

    Ok(())
}

#[tokio::test]
async fn prometheus_and_loki_http_routers_all_endpoints_get_and_post(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|req| {
        if req.contains("TIMEOUT_METRIC") || req.contains("TIMEOUTLOG") {
            return (408, TIMED_OUT.to_string());
        }
        if req.contains("arrayJoin(attributeKeys)") {
            return (
                200,
                ndjson(&[json!({"label": "job"}), json!({"label": "service.name"})]),
            );
        }
        if req.contains("AS val") {
            return (
                200,
                ndjson(&[json!({"val": "api"}), json!({"val": "worker"})]),
            );
        }
        if req.contains("pointType") {
            return (
                200,
                ndjson(&[
                    json!({"name": "http_requests_total", "pointType": "Sum", "help": "total", "unit": "1"}),
                    json!({"name": "http_duration", "pointType": "Histogram", "help": "dur", "unit": "s"}),
                    json!({"name": "mem_bytes", "pointType": "Gauge", "help": "mem", "unit": "By"}),
                ]),
            );
        }
        if req.contains("AS cnt") {
            return (
                200,
                ndjson(&[
                    json!({"bucket": "2026-05-01 10:00:00", "detected_level": "error", "cnt": 12}),
                    json!({"bucket": "2026-05-01 10:01:00", "detected_level": "warn", "cnt": 4}),
                ]),
            );
        }
        if req.contains("LogItemV3") {
            return (
                200,
                ndjson(&[
                    json!({
                        "time": "2026-05-01 10:00:00",
                        "timeUnixNano": "1777629600000000000",
                        "severityText": "ERROR",
                        "body": "database timeout",
                        "attributes": {"service.name": "api"}
                    }),
                ]),
            );
        }
        // MetricItemV3 samples across 2 timestamps so rate/irate/increase/avg_over_time compute!
        (
            200,
            ndjson(&[
                json!({
                    "name": "http_requests_total",
                    "time": "2026-05-01 10:00:00",
                    "value": 100.0,
                    "attributes": {"job": "api", "instance": "i1"}
                }),
                json!({
                    "name": "http_requests_total",
                    "time": "2026-05-01 10:01:00",
                    "value": 160.0,
                    "attributes": {"job": "api", "instance": "i1"}
                }),
                json!({
                    "name": "http_requests_total",
                    "time": "2026-05-01 10:01:00",
                    "value": 40.0,
                    "attributes": {"job": "api", "instance": "i2"}
                }),
            ]),
        )
    })
    .await?;

    let router = mock.router()?;
    let hdrs = owner_headers();

    // Also verify Bearer & Basic auth header acceptance on Prometheus endpoint
    let basic = base64::engine::general_purpose::STANDARD.encode("user:api-key-123");
    let bearer_hdrs = [
        ("tenantid", common::TEST_TENANT_ID),
        ("authorization", "Bearer api-key-123"),
        ("x-ou-permissions", "ProjectOwner"),
    ];
    let basic_hdrs = [
        ("tenantid", common::TEST_TENANT_ID),
        ("authorization", &format!("Basic {basic}")),
        ("x-ou-permissions", "ProjectOwner"),
    ];

    // ---- Prometheus API v1 (all 10 endpoints) ----
    // 1. GET /prometheus/api/v1/query (vector, rate, irate, increase, avg/sum/min/max/count_over_time, agg, math)
    for expr in [
        "http_requests_total",
        "rate(http_requests_total[5m])",
        "irate(http_requests_total[5m])",
        "increase(http_requests_total[5m])",
        "avg_over_time(http_requests_total[5m])",
        "sum_over_time(http_requests_total[5m])",
        "min_over_time(http_requests_total[5m])",
        "max_over_time(http_requests_total[5m])",
        "count_over_time(http_requests_total[5m])",
        "sum by (job) (http_requests_total)",
        "avg without (instance) (http_requests_total)",
        "min(http_requests_total)",
        "max(http_requests_total)",
        "count(http_requests_total)",
        "http_requests_total + 10",
        "http_requests_total * 2 - 5 / 1",
        "abs(-http_requests_total)",
        "ceil(http_requests_total)",
        "floor(http_requests_total)",
        "round(http_requests_total)",
        "clamp_min(http_requests_total, 50)",
        "clamp_max(http_requests_total, 100)",
        "vector(42)",
        "scalar(http_requests_total)",
    ] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/prometheus/api/v1/query",
            &hdrs,
            Some(json!({"query": expr, "time": "2026-05-01T10:02:00Z"})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "prom query `{expr}` failed: {body}");
        let v: Value = serde_json::from_str(&body)?;
        assert_eq!(v["status"], json!("success"));
    }

    // Form-urlencoded POST body with percent-encoded `+`
    let (st_form, _) = send_raw(
        &router,
        Method::POST,
        "/prometheus/api/v1/query",
        &hdrs,
        "query=http_requests_total%2B1&time=2026-05-01T10:02:00Z",
    )
    .await?;
    assert_eq!(st_form, StatusCode::OK);

    // 2. POST JSON body + GET /prometheus/api/v1/query_range
    let (st_qr, body_qr) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query_range",
        &bearer_hdrs,
        Some(json!({
            "query": "sum by (job) (rate(http_requests_total[2m]))",
            "start": "2026-05-01T10:00:00Z",
            "end": "2026-05-01T10:03:00Z",
            "step": "60s"
        })),
    )
    .await?;
    assert_eq!(st_qr, StatusCode::OK, "prom query_range failed: {body_qr}");
    assert_eq!(
        serde_json::from_str::<Value>(&body_qr)?["data"]["resultType"],
        json!("matrix")
    );

    // 3. /series, /labels, /label/{name}/values (both __name__ and custom), /query_exemplars, /metadata, /status/buildinfo, /rules, /alerts
    let (st_ser, _) = send_raw(
        &router,
        Method::POST,
        "/prometheus/api/v1/series",
        &basic_hdrs,
        "match[]=http_requests_total",
    )
    .await?;
    assert_eq!(st_ser, StatusCode::OK);

    for path in [
        "/prometheus/api/v1/labels",
        "/prometheus/api/v1/label/__name__/values",
        "/prometheus/api/v1/label/job/values",
        "/prometheus/api/v1/query_exemplars",
        "/prometheus/api/v1/metadata?metric=http_requests_total",
        "/prometheus/api/v1/status/buildinfo",
        "/prometheus/api/v1/rules",
        "/prometheus/api/v1/alerts",
    ] {
        let (st, body) = send_json(&router, Method::GET, path, &hdrs, None).await?;
        assert_eq!(st, StatusCode::OK, "GET {path} failed: {body}");
    }

    // Error & timeout paths on Prometheus
    let (st_bad_q, _) = send_json(
        &router,
        Method::GET,
        "/prometheus/api/v1/query",
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_bad_q, StatusCode::BAD_REQUEST);
    let (st_bad_syn, _) = send_raw(
        &router,
        Method::POST,
        "/prometheus/api/v1/query",
        &hdrs,
        "query=sum(",
    )
    .await?;
    assert_eq!(st_bad_syn, StatusCode::BAD_REQUEST);
    let (st_prom_to, _) = send_raw(
        &router,
        Method::POST,
        "/prometheus/api/v1/query",
        &hdrs,
        "query=TIMEOUT_METRIC",
    )
    .await?;
    assert_eq!(st_prom_to, StatusCode::GATEWAY_TIMEOUT);
    let (st_bad_range, _) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query_range",
        &hdrs,
        Some(
            json!({"query": "up", "start": "2026-05-01T12:00:00Z", "end": "2026-05-01T10:00:00Z"}),
        ),
    )
    .await?;
    assert_eq!(st_bad_range, StatusCode::BAD_REQUEST);

    // ---- Loki API v1 (all 7 endpoints) ----
    // 1. /loki/loki/api/v1/query (metric query succeeds; plain log query rejected with 400)
    let (st_lq, body_lq) = send_raw(
        &router,
        Method::POST,
        "/loki/loki/api/v1/query",
        &hdrs,
        "query=sum+by+(detected_level)+(rate(%7Blevel%3D%22error%22%7D%5B5m%5D))&time=2026-05-01T10:05:00Z",
    )
    .await?;
    assert_eq!(st_lq, StatusCode::OK, "loki query failed: {body_lq}");
    assert_eq!(
        serde_json::from_str::<Value>(&body_lq)?["data"]["resultType"],
        json!("vector")
    );

    let (st_lq_log, body_lq_log) = send_json(
        &router,
        Method::POST,
        "/loki/loki/api/v1/query",
        &hdrs,
        Some(json!({"query": "{level=\"error\"}", "limit": 10, "direction": "forward"})),
    )
    .await?;
    assert_eq!(
        st_lq_log,
        StatusCode::OK,
        "instant log query: {body_lq_log}"
    );
    assert_eq!(
        serde_json::from_str::<Value>(&body_lq_log)?["data"]["resultType"],
        json!("streams")
    );

    // 2. /loki/loki/api/v1/query_range (streams forward+backward AND metric matrix!)
    let (st_lqr_s, body_lqr_s) = send_json(
        &router,
        Method::POST,
        "/loki/loki/api/v1/query_range",
        &hdrs,
        Some(json!({
            "query": "{level=\"error\"} |= \"timeout\"",
            "start": "2026-05-01T10:00:00Z",
            "end": "2026-05-01T11:00:00Z",
            "limit": 50,
            "direction": "forward"
        })),
    )
    .await?;
    assert_eq!(
        st_lqr_s,
        StatusCode::OK,
        "loki streams failed: {body_lqr_s}"
    );
    assert_eq!(
        serde_json::from_str::<Value>(&body_lqr_s)?["data"]["resultType"],
        json!("streams")
    );

    let (st_lqr_m, body_lqr_m) = send_json(
        &router,
        Method::POST,
        "/loki/loki/api/v1/query_range",
        &hdrs,
        Some(json!({
            "query": "count_over_time({level=\"error\"}[1m])",
            "start": "1777629600",
            "end": "1777633200"
        })),
    )
    .await?;
    assert_eq!(
        st_lqr_m,
        StatusCode::OK,
        "loki metric matrix failed: {body_lqr_m}"
    );
    assert_eq!(
        serde_json::from_str::<Value>(&body_lqr_m)?["data"]["resultType"],
        json!("matrix")
    );

    // 3. /labels, /label, /label/{name}/values (detected_level & custom), /series, /status/buildinfo
    for path in [
        "/loki/loki/api/v1/labels",
        "/loki/loki/api/v1/label",
        "/loki/loki/api/v1/label/detected_level/values",
        "/loki/loki/api/v1/label/service.name/values",
        "/loki/loki/api/v1/series",
        "/loki/loki/api/v1/status/buildinfo",
    ] {
        let (st, body) = send_json(&router, Method::GET, path, &hdrs, None).await?;
        assert_eq!(st, StatusCode::OK, "GET {path} failed: {body}");
    }

    let (st_lser_post, _) = send_json(
        &router,
        Method::POST,
        "/loki/loki/api/v1/series",
        &hdrs,
        Some(json!({"match[]": "{level=\"error\"}"})),
    )
    .await?;
    assert_eq!(st_lser_post, StatusCode::OK);

    // Timeout -> 504 on Loki
    let (st_loki_to, _) = send_json(
        &router,
        Method::POST,
        "/loki/loki/api/v1/query_range",
        &hdrs,
        Some(json!({"query": "{level=\"error\"} |= \"TIMEOUTLOG\""})),
    )
    .await?;
    assert_eq!(st_loki_to, StatusCode::GATEWAY_TIMEOUT);

    // ---- Deep PromQL & LogQL edge cases (parser, evaluator, HTTP errors, auth) ----
    // Parser edge cases: bare `{job="api"}`, single-quoted & backtick strings, escapes, comments, scientific notation, trailing comma, postfix by/without, offset -5m
    let _ = parse_promql(r#"{job='api', path=`/v1/a`, msg="hi\n\t\"\\"} offset 1m"#)?;
    let _ = parse_promql(r#"{job="api",}"#)?;
    let _ = parse_promql(r#"1.5e-2 + .5"#)?;
    let _ = parse_promql(r#"min without (a) (x)"#)?;
    let _ = parse_promql(r#"max by (a) (x)"#)?;
    let _ = parse_promql(r#"count(x) by (a)"#)?;
    assert!(parse_promql(r#"metric{bad}"#).is_err());
    assert!(parse_promql(r#"metric[bad]"#).is_err());
    assert!(parse_promql(r#"(1 + 2"#).is_err());
    assert!(parse_promql(r#"metric offset bad"#).is_err());

    // LogQL all level matcher ops (!=, =~, !~) and outer agg without grouping
    for lq in [
        r#"{level!="debug", service="api"}"#,
        r#"{level=~"err|warn"}"#,
        r#"{severity!~"info|debug"}"#,
        r#"sum(count_over_time({service="api"}[2m]))"#,
        r#"avg without (detected_level) (rate({service="api"}[1m]))"#,
    ] {
        let parsed = parse_logql(lq)?;
        if let LogQLExpr::Logs(pl) = parsed {
            let mut st = Statement::from_sql("SELECT * FROM oneuptime.LogItemV3");
            let s = Utc
                .with_ymd_and_hms(2026, 5, 1, 10, 0, 0)
                .single()
                .ok_or("s")?;
            let e = Utc
                .with_ymd_and_hms(2026, 5, 1, 11, 0, 0)
                .single()
                .ok_or("e")?;
            build_logql_where_sql(
                &mut st,
                common::TEST_TENANT_ID,
                &TelemetryServiceFilter::default(),
                &pl,
                s,
                e,
            );
        }
    }

    // Evaluator edge cases via HTTP: comparisons (==, !=, >, >=, <, <=, %), scalar-op-vector, vector-op-vector, histogram_quantile, counter reset, bad function args, anonymous 401
    for expr in [
        "10 + http_requests_total",
        "http_requests_total % 7",
        "http_requests_total / 0",
        "http_requests_total == 160",
        "http_requests_total != 160",
        "http_requests_total > 50",
        "http_requests_total >= 40",
        "http_requests_total < 100",
        "http_requests_total <= 160",
        "http_requests_total + http_requests_total",
        "histogram_quantile(0.9, http_requests_total)",
        "0 / 0",
    ] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/prometheus/api/v1/query",
            &hdrs,
            Some(json!({"query": expr, "time": "2026-05-01T10:02:00Z"})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "prom edge `{expr}` failed: {body}");
    }

    // Counter reset (decreasing counter samples) for rate/irate/increase
    mock.set_responder(|_| {
        (
            200,
            ndjson(&[
                json!({"name": "c", "time": "2026-05-01 10:00:00", "value": 100.0, "attributes": {"le": "0.5"}}),
                json!({"name": "c", "time": "2026-05-01 10:01:00", "value": 25.0, "attributes": {"le": "0.5"}}),
                json!({"name": "c", "time": "2026-05-01 10:01:00", "value": 50.0, "attributes": {"le": "+Inf"}}),
            ]),
        )
    });
    for expr in [
        "rate(c[5m])",
        "irate(c[5m])",
        "increase(c[5m])",
        "histogram_quantile(0.5, c)",
    ] {
        let (st, _) = send_json(
            &router,
            Method::POST,
            "/prometheus/api/v1/query",
            &hdrs,
            Some(json!({"query": expr, "time": "2026-05-01T10:02:00Z"})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
    }

    // Bad function calls, bad series/match[], bad timestamps, anonymous 401 on Prometheus & Loki
    for bad_q in [
        "histogram_quantile(0.5)",
        "histogram_quantile(up, up)",
        "rate(up)",
        "rate(up[5m], up[5m])",
        "unknown_fn(up)",
        "\"bare_string\"",
        "vector(up)",
        "clamp_min(up, up)",
    ] {
        let (st, _) = send_json(
            &router,
            Method::POST,
            "/prometheus/api/v1/query",
            &hdrs,
            Some(json!({"query": bad_q})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 for `{bad_q}`");
    }

    let (st_no_match, _) = send_json(
        &router,
        Method::GET,
        "/prometheus/api/v1/series",
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_no_match, StatusCode::BAD_REQUEST);
    let (st_bad_match, _) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/series",
        &hdrs,
        Some(json!({"match[]": "1 + 2"})),
    )
    .await?;
    assert_eq!(st_bad_match, StatusCode::BAD_REQUEST);
    let (st_bad_step, _) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query_range",
        &hdrs,
        Some(json!({"query": "up", "step": "0s"})),
    )
    .await?;
    assert_eq!(st_bad_step, StatusCode::BAD_REQUEST);
    let (st_bad_ts, _) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query",
        &hdrs,
        Some(json!({"query": "up", "time": "not-a-ts"})),
    )
    .await?;
    assert_eq!(st_bad_ts, StatusCode::BAD_REQUEST);

    // Anonymous -> 401 on Prometheus & Loki
    let (st_p_401, _) =
        send_json(&router, Method::GET, "/prometheus/api/v1/labels", &[], None).await?;
    assert_eq!(st_p_401, StatusCode::UNAUTHORIZED);
    let (st_l_401, _) =
        send_json(&router, Method::GET, "/loki/loki/api/v1/labels", &[], None).await?;
    assert_eq!(st_l_401, StatusCode::UNAUTHORIZED);

    // Loki bad query/time/match[] & backward direction & server error 500
    let (st_l_noq, _) =
        send_json(&router, Method::GET, "/loki/loki/api/v1/query", &hdrs, None).await?;
    assert_eq!(st_l_noq, StatusCode::BAD_REQUEST);
    let (st_l_bad_ts, _) = send_json(
        &router,
        Method::POST,
        "/loki/loki/api/v1/query_range",
        &hdrs,
        Some(json!({"query": "{level=\"error\"}", "start": "not-a-ts"})),
    )
    .await?;
    assert_eq!(st_l_bad_ts, StatusCode::BAD_REQUEST);
    let (st_l_bad_match, _) = send_json(
        &router,
        Method::POST,
        "/loki/loki/api/v1/series",
        &hdrs,
        Some(json!({"match[]": "rate({a=\"b\"}[1m])"})),
    )
    .await?;
    assert_eq!(st_l_bad_match, StatusCode::BAD_REQUEST);

    mock.set_responder(|_| (500, "internal ch boom".to_string()));
    for path in [
        "/prometheus/api/v1/labels",
        "/prometheus/api/v1/label/job/values",
        "/prometheus/api/v1/metadata",
        "/loki/loki/api/v1/labels",
        "/loki/loki/api/v1/label/job/values",
        "/loki/loki/api/v1/series",
    ] {
        let (st, _) = send_json(&router, Method::GET, path, &hdrs, None).await?;
        assert_eq!(
            st,
            StatusCode::INTERNAL_SERVER_ERROR,
            "expected 500 on {path}"
        );
    }

    // __name__ matchers (=, !=, =~, !~) in build_promql_selector_sql
    let start = Utc
        .with_ymd_and_hms(2026, 5, 1, 10, 0, 0)
        .single()
        .ok_or("s")?;
    let end = Utc
        .with_ymd_and_hms(2026, 5, 1, 11, 0, 0)
        .single()
        .ok_or("e")?;
    for q in [
        r#"{__name__="up"}"#,
        r#"{__name__!="up"}"#,
        r#"{__name__=~"http_.*"}"#,
        r#"{__name__!~"go_.*"}"#,
    ] {
        if let PromExpr::VectorSelector(sel) = parse_promql(q)? {
            let s = build_promql_selector_sql(
                "oneuptime",
                common::TEST_TENANT_ID,
                &TelemetryServiceFilter::default(),
                &sel,
                start,
                end,
            );
            assert!(s.sql.contains("MetricItemV3"));
        }
    }

    // Vector-to-vector binary ops with 2 different label sets + +Inf/-Inf/NaN + numeric float timestamps
    mock.set_responder(|_| {
        (
            200,
            ndjson(&[
                json!({"name": "a", "time": "2026-05-01 10:00:00", "value": 10.0, "attributes": {"env": "prod"}}),
                json!({"name": "a", "time": "2026-05-01 10:00:00", "value": 20.0, "attributes": {"env": "dev"}}),
            ]),
        )
    });
    for expr in [
        "a + a", "a - a", "a * a", "a / a", "a % a", "a == a", "1 / 0", "-1 / 0", "0 / 0",
    ] {
        let (st, _) = send_json(
            &router,
            Method::POST,
            "/prometheus/api/v1/query",
            &hdrs,
            Some(json!({"query": expr, "time": "1777629600.0"})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "expr {expr} failed");
    }

    // Loki float seconds + backward direction + header conflict 400 + timeout on metric query + 500 on query_range
    let (st_loki_float, _) = send_json(
        &router,
        Method::POST,
        "/loki/loki/api/v1/query_range",
        &hdrs,
        Some(json!({
            "query": "{level=\"error\"}",
            "start": "1777629600.5",
            "end": "1777633200.5",
            "direction": "backward"
        })),
    )
    .await?;
    assert_eq!(st_loki_float, StatusCode::OK);

    let conflict_hdrs = [
        ("tenantid", common::TEST_TENANT_ID),
        ("is-multi-tenant-query", "true"),
        ("x-ou-permissions", "ProjectOwner"),
    ];
    let (st_p_conf, _) = send_json(
        &router,
        Method::GET,
        "/prometheus/api/v1/labels",
        &conflict_hdrs,
        None,
    )
    .await?;
    assert_eq!(st_p_conf, StatusCode::BAD_REQUEST);
    let (st_l_conf, _) = send_json(
        &router,
        Method::GET,
        "/loki/loki/api/v1/labels",
        &conflict_hdrs,
        None,
    )
    .await?;
    assert_eq!(st_l_conf, StatusCode::BAD_REQUEST);

    mock.set_responder(|_| (408, TIMED_OUT.to_string()));
    let (st_lm_to, _) = send_json(
        &router,
        Method::POST,
        "/loki/loki/api/v1/query",
        &hdrs,
        Some(json!({"query": "rate({level=\"error\"}[5m])"})),
    )
    .await?;
    assert_eq!(st_lm_to, StatusCode::GATEWAY_TIMEOUT);

    let (st_pr_to, _) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query_range",
        &hdrs,
        Some(json!({"query": "up", "start": "1777629600", "end": "1777629660", "step": "60s"})),
    )
    .await?;
    assert_eq!(st_pr_to, StatusCode::GATEWAY_TIMEOUT);

    mock.set_responder(|_| (500, "boom".to_string()));
    let (st_lm_500, _) = send_json(
        &router,
        Method::POST,
        "/loki/loki/api/v1/query",
        &hdrs,
        Some(json!({"query": "rate({level=\"error\"}[5m])"})),
    )
    .await?;
    assert_eq!(st_lm_500, StatusCode::INTERNAL_SERVER_ERROR);
    let (st_pq_500, _) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query",
        &hdrs,
        Some(json!({"query": "up"})),
    )
    .await?;
    assert_eq!(st_pq_500, StatusCode::INTERNAL_SERVER_ERROR);
    let (st_pqr_500, _) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query_range",
        &hdrs,
        Some(json!({"query": "up", "start": "1777629600", "end": "1777629660", "step": "60s"})),
    )
    .await?;
    assert_eq!(st_pqr_500, StatusCode::INTERNAL_SERVER_ERROR);
    let (st_pser_500, _) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/series",
        &hdrs,
        Some(json!({"match[]": "up"})),
    )
    .await?;
    assert_eq!(st_pser_500, StatusCode::INTERNAL_SERVER_ERROR);

    // prom_query_range returning populated matrix points + error branches on query_range / loki_query_range
    mock.set_responder(|_| {
        (
            200,
            ndjson(&[
                json!({"name": "up", "time": "2026-05-01 10:00:00", "value": 1.0, "attributes": {"job": "api"}}),
                json!({"name": "up", "time": "2026-05-01 10:01:00", "value": 1.0, "attributes": {"job": "api"}}),
            ]),
        )
    });
    let (st_pqr_ok, body_pqr_ok) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query_range",
        &hdrs,
        Some(json!({
            "query": "up",
            "start": "2026-05-01T10:00:00Z",
            "end": "2026-05-01T10:01:00Z",
            "step": "60s"
        })),
    )
    .await?;
    assert_eq!(st_pqr_ok, StatusCode::OK);
    let pqr_v: Value = serde_json::from_str(&body_pqr_ok)?;
    assert_eq!(pqr_v["data"]["result"].as_array().map(Vec::len), Some(1));

    // query_range missing query, bad syntax, bad start, bad end, bad query semantics
    for payload in [
        json!({}),
        json!({"query": "sum("}),
        json!({"query": "up", "start": "bad"}),
        json!({"query": "up", "end": "bad"}),
        json!({"query": "\"str\""}),
    ] {
        let (st, _) = send_json(
            &router,
            Method::POST,
            "/prometheus/api/v1/query_range",
            &hdrs,
            Some(payload),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // loki_query & loki_query_range missing query, bad syntax, bad time/end
    for (uri, payload) in [
        ("/loki/loki/api/v1/query", json!({"query": "bad("})),
        (
            "/loki/loki/api/v1/query",
            json!({"query": "rate({a=\"b\"}[1m])", "time": "bad"}),
        ),
        ("/loki/loki/api/v1/query_range", json!({})),
        ("/loki/loki/api/v1/query_range", json!({"query": "bad("})),
        (
            "/loki/loki/api/v1/query_range",
            json!({"query": "{a=\"b\"}", "end": "bad"}),
        ),
    ] {
        let (st, _) = send_json(&router, Method::POST, uri, &hdrs, Some(payload)).await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // Missing tenant header (authenticated via apikey only) -> 422 on Prom &
    // Loki: Node's guard refuses a signed-in caller who names no project.
    let no_tenant_hdrs = [("apikey", "k-1"), ("x-ou-permissions", "ProjectOwner")];
    let (st_p_noten, _) = send_json(
        &router,
        Method::GET,
        "/prometheus/api/v1/buildinfo",
        &no_tenant_hdrs,
        None,
    )
    .await?;
    assert_eq!(st_p_noten, StatusCode::NOT_FOUND);
    let (st_p_bi_noten, _) = send_json(
        &router,
        Method::GET,
        "/prometheus/api/v1/status/buildinfo",
        &no_tenant_hdrs,
        None,
    )
    .await?;
    assert_eq!(st_p_bi_noten, StatusCode::UNPROCESSABLE_ENTITY);
    let (st_l_bi_noten, _) = send_json(
        &router,
        Method::GET,
        "/loki/loki/api/v1/status/buildinfo",
        &no_tenant_hdrs,
        None,
    )
    .await?;
    assert_eq!(st_l_bi_noten, StatusCode::UNPROCESSABLE_ENTITY);

    Ok(())
}

#[tokio::test]
async fn a_compatible_read_is_refused_as_nodes_guard_and_handler_refuse_it(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    let refusal = |body: &str| -> Result<Value, serde_json::Error> {
        Ok(serde_json::from_str::<Value>(body)?["message"].clone())
    };

    // Every route asks the anonymous who they are, in OneUptime's envelope.
    for path in [
        "/prometheus/api/v1/query?query=up",
        "/prometheus/api/v1/query_range?query=up&start=1&end=2&step=1",
        "/prometheus/api/v1/series?match[]=up",
        "/prometheus/api/v1/labels",
        "/prometheus/api/v1/label/job/values",
        "/prometheus/api/v1/query_exemplars",
        "/prometheus/api/v1/metadata",
        "/prometheus/api/v1/status/buildinfo",
        "/prometheus/api/v1/rules",
        "/prometheus/api/v1/alerts",
        "/loki/loki/api/v1/query?query=%7Bjob%3D%22a%22%7D",
        "/loki/loki/api/v1/query_range?query=%7Bjob%3D%22a%22%7D",
        "/loki/loki/api/v1/labels",
        "/loki/loki/api/v1/label/job/values",
        "/loki/loki/api/v1/series?match[]=%7Bjob%3D%22a%22%7D",
        "/loki/loki/api/v1/status/buildinfo",
    ] {
        let (status, body) = send_json(&router, Method::GET, path, &[], None).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}: {body}");
        assert_eq!(
            refusal(&body)?,
            "Authentication required. Please sign in to access this resource.",
            "{path}"
        );
    }

    // A master admin naming no project hears the handler; anyone else the guard.
    for path in ["/prometheus/api/v1/labels", "/loki/loki/api/v1/labels"] {
        for (headers, status, message) in [
            (
                vec![("x-ou-is-master-admin", "true")],
                StatusCode::BAD_REQUEST,
                "This request names no project. Use a project API key, or send the project's ID in the ProjectID header.",
            ),
            (
                vec![("x-ou-user-id", "u-1"), ("x-ou-permissions", "ProjectOwner")],
                StatusCode::UNPROCESSABLE_ENTITY,
                "Project ID is required to access this resource.",
            ),
            (
                vec![
                    ("tenantid", TEST_TENANT_ID),
                    ("x-ou-user-id", "u-1"),
                    ("x-ou-permissions", "ReadIncident"),
                ],
                StatusCode::UNPROCESSABLE_ENTITY,
                "You do not have the required permission to perform this action.",
            ),
        ] {
            let (got, body) = send_json(&router, Method::GET, path, &headers, None).await?;
            assert_eq!((got, refusal(&body)?), (status, json!(message)), "{path}");
        }
    }
    assert_eq!(mock.request_count(), 0);
    Ok(())
}

#[tokio::test]
async fn a_body_parameter_wins_over_the_query_strings_as_in_node(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    let hdrs = owner_headers();
    let sent = || mock.last_request().unwrap_or_default();

    let (status, _) = send_raw(
        &router,
        Method::POST,
        "/prometheus/api/v1/query?query=from_query_metric",
        &hdrs,
        "query=from_body_metric",
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        sent().contains("from_body_metric") && !sent().contains("from_query_metric"),
        "{}",
        sent()
    );

    let (status, _) = send_json(
        &router,
        Method::POST,
        "/loki/loki/api/v1/query_range?query=%7Bjob%3D%22from-query%22%7D",
        &hdrs,
        Some(json!({"query": "{job=\"from-body\"}"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        sent().contains("from-body") && !sent().contains("from-query"),
        "{}",
        sent()
    );
    Ok(())
}

/// Rows of a service the caller may read (`svc-a`, job `api`) and of one it
/// may not (`svc-b`, job `web`), in a database of the test's own.
const LIVE_ROWS: &str = "
INSERT INTO {db}.MetricItemV3Local
    (projectId, primaryEntityId, name, metricPointType, time, timeUnixNano, attributes, value, retentionDate, createdAt)
VALUES
    ('{project}', 'svc-a', 'http_requests_total', 'Sum', now64(9) - INTERVAL 2 MINUTE, 0, map('job', 'api'), 1, now() + INTERVAL 1 DAY, now()),
    ('{project}', 'svc-a', 'http_requests_total', 'Sum', now64(9) - INTERVAL 1 MINUTE, 0, map('job', 'api'), 4, now() + INTERVAL 1 DAY, now()),
    ('{project}', 'svc-b', 'http_requests_total', 'Sum', now64(9) - INTERVAL 1 MINUTE, 0, map('job', 'web'), 9, now() + INTERVAL 1 DAY, now());
INSERT INTO {db}.LogItemV3Local
    (projectId, primaryEntityId, time, timeUnixNano, severityText, severityNumber, attributes, body, retentionDate, createdAt)
VALUES
    ('{project}', 'svc-a', now64(9) - INTERVAL 1 MINUTE, toUnixTimestamp64Nano(now64(9) - INTERVAL 1 MINUTE), 'ERROR', 17, map('job', 'api'), 'db timeout', now() + INTERVAL 1 DAY, now()),
    ('{project}', 'svc-b', now64(9) - INTERVAL 1 MINUTE, toUnixTimestamp64Nano(now64(9) - INTERVAL 1 MINUTE), 'INFO', 9, map('job', 'web'), 'web ok', now() + INTERVAL 1 DAY, now())";

#[tokio::test]
async fn compatible_reads_run_on_clickhouse_within_the_callers_services(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, client)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };
    let database = format!("`{}`", client.database());
    for statement in LIVE_ROWS.split(';') {
        client
            .execute(
                &statement
                    .replace("{db}", &database)
                    .replace("{project}", TEST_TENANT_ID),
            )
            .await?;
    }
    let router = ou_analytics_api::analytics_router(std::sync::Arc::new(
        ou_analytics_api::AnalyticsApiState::new(
            client,
            std::sync::Arc::new(common::HeaderCallers),
        ),
    ));
    let caller = [
        ("tenantid", TEST_TENANT_ID),
        ("x-ou-user-id", "u-1"),
        ("x-ou-permissions", "ProjectOwner"),
        ("x-ou-readable-ids", "svc-a"),
    ];
    // Each answer holds the readable service's series and none of the other's.
    for (path, expected) in [
        (
            "/prometheus/api/v1/query?query=http_requests_total",
            json!([{"metric": {"__name__": "http_requests_total", "job": "api"}}]),
        ),
        (
            "/prometheus/api/v1/query?query=sum%20by%20(job)%20(rate(http_requests_total%5B5m%5D))",
            json!([{"metric": {"job": "api"}}]),
        ),
        (
            "/prometheus/api/v1/labels",
            json!(["__name__", "instance", "job", "le", "quantile"]),
        ),
        ("/prometheus/api/v1/label/job/values", json!(["api"])),
        (
            "/prometheus/api/v1/series?match[]=http_requests_total",
            json!([{"__name__": "http_requests_total", "job": "api"}]),
        ),
        (
            "/prometheus/api/v1/metadata",
            json!({"http_requests_total": [{"type": "counter", "help": "", "unit": ""}]}),
        ),
        (
            "/loki/loki/api/v1/query_range?query=%7Bjob%3D~%22.%2B%22%7D",
            json!([{"stream": {"detected_level": "error", "job": "api"}}]),
        ),
        (
            "/loki/loki/api/v1/query?query=count_over_time(%7Bjob%3D~%22.%2B%22%7D%5B5m%5D)",
            json!([{"metric": {"detected_level": "error", "job": "api"}}]),
        ),
        ("/loki/loki/api/v1/labels", json!(["detected_level", "job"])),
        ("/loki/loki/api/v1/label/job/values", json!(["api"])),
        (
            "/loki/loki/api/v1/series?match[]=%7Bjob%3D~%22.%2B%22%7D",
            json!([{"detected_level": "error", "job": "api"}]),
        ),
    ] {
        let (status, body) = send_json(&router, Method::GET, path, &caller, None).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        let data = serde_json::from_str::<Value>(&body)?["data"].clone();
        let found = data.get("result").cloned().unwrap_or(data);
        let found = match (&found, &expected) {
            // A series' samples change with the clock: compare its labels.
            (Value::Array(series), Value::Array(_)) if series.iter().all(Value::is_object) => {
                json!(series
                    .iter()
                    .map(|s| s
                        .get("metric")
                        .or_else(|| s.get("stream"))
                        .map_or_else(|| s.clone(), |labels| {
                            json!({if s.get("stream").is_some() { "stream" } else { "metric" }: labels})
                        }))
                    .collect::<Vec<_>>())
            }
            _ => found,
        };
        assert_eq!(found, expected, "{path}");
    }

    // The readable service's latest sample, and its one log line counted from
    // the quoted 64-bit count ClickHouse sends.
    let (_, body) = send_json(
        &router,
        Method::GET,
        "/prometheus/api/v1/query?query=http_requests_total",
        &caller,
        None,
    )
    .await?;
    assert_eq!(
        serde_json::from_str::<Value>(&body)?["data"]["result"][0]["value"][1],
        "4"
    );
    let (_, body) = send_json(
        &router,
        Method::GET,
        "/loki/loki/api/v1/query?query=count_over_time(%7Bjob%3D~%22.%2B%22%7D%5B5m%5D)",
        &caller,
        None,
    )
    .await?;
    assert_eq!(
        serde_json::from_str::<Value>(&body)?["data"]["result"][0]["value"][1],
        "1"
    );

    // A telemetry read binds the signal's resource column the same way.
    let (status, body) = send_json(
        &router,
        Method::POST,
        "/telemetry/logs/histogram",
        &caller,
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let buckets = serde_json::from_str::<Value>(&body)?["buckets"].clone();
    assert_eq!(
        (buckets[0]["count"].clone(), buckets[0]["severity"].clone()),
        (json!(1), json!("ERROR")),
        "{body}"
    );
    Ok(())
}

#[test]
fn promql_and_logql_parsers_read_and_refuse_their_edges() -> Result<(), Box<dyn std::error::Error>>
{
    // A malformed number, and one too long for any unit.
    assert!(parse_duration_ms("1.2.3").is_err());
    assert!(parse_duration_ms(&"9".repeat(400)).is_err());

    for query in [
        "up )",
        "rate(up[5m] up)",
        "up[5m",
        "sum up",
        "sum(up",
        "sum by job (up)",
        "sum by (job job) (up)",
        "up{a=\"b\" c=\"d\"}",
        "up{a=",
        "up{a=b}",
        "up{a=\"x\\",
        "1e",
        // Unexpected trailing identifier.
        "up down",
    ] {
        assert!(parse_promql(query).is_err(), "{query}");
    }
    assert!(matches!(
        parse_promql("up and down")?,
        PromExpr::Binary {
            op: BinaryOp::And,
            ..
        }
    ));
    assert!(matches!(parse_promql("time()")?, PromExpr::Call { ref args, .. } if args.is_empty()));
    assert!(matches!(
        parse_promql("up offset 5m + 1")?,
        PromExpr::Binary {
            op: BinaryOp::Add,
            ..
        }
    ));
    assert!(matches!(
        parse_promql("1+2")?,
        PromExpr::Binary {
            op: BinaryOp::Add,
            ..
        }
    ));
    assert!(matches!(
        parse_promql("sum(up)")?,
        PromExpr::Aggregation { grouping: None, .. }
    ));
    for query in ["sum by (job,) (up)", "sum by () (up)"] {
        assert!(
            matches!(
                parse_promql(query)?,
                PromExpr::Aggregation {
                    grouping: Some(Grouping::By(_)),
                    ..
                }
            ),
            "{query}"
        );
    }
    let PromExpr::VectorSelector(any) = parse_promql("{}")? else {
        return Err("{} is a selector".into());
    };
    assert!(any.metric_name.is_none() && any.matchers.is_empty());
    let PromExpr::VectorSelector(by_job) = parse_promql("{job=\"a\"}")? else {
        return Err("a selector".into());
    };
    assert!(by_job.metric_name.is_none() && by_job.matchers.len() == 1);
    // A name and a __name__ matcher: both are asked of ClickHouse.
    let PromExpr::VectorSelector(twice) = parse_promql("up{__name__=\"x\"}")? else {
        return Err("a selector".into());
    };
    let instant = Utc
        .with_ymd_and_hms(2026, 5, 1, 10, 0, 0)
        .single()
        .ok_or("a time")?;
    let sql = build_promql_selector_sql(
        "oneuptime",
        TEST_TENANT_ID,
        &TelemetryServiceFilter::default(),
        &twice,
        instant,
        instant,
    );
    assert_eq!(sql.sql.matches(" AND (name = ").count(), 2, "{}", sql.sql);
    let PromExpr::VectorSelector(escaped) = parse_promql("up{a=\"x\\ry\"}")? else {
        return Err("a selector".into());
    };
    assert_eq!(escaped.matchers[0].value, "x\ry");

    for query in [
        "{job=\"a\"} x",
        "rate(x[1m])",
        "sum rate({a=\"b\"}[1m])",
        "sum(rate({a=\"b\"}[1m])",
        "sum(rate({a=\"b\"}[1m])) x",
        "rate({a=\"b\"}[1m]) x",
        "rate {a=\"b\"}",
        "rate({a=\"b\"})",
        "rate({a=\"b\"}[1m",
        "rate({a=\"b\"}[1m]",
    ] {
        assert!(parse_logql(query).is_err(), "{query}");
    }
    Ok(())
}

#[test]
fn histogram_quantiles_at_their_edges() {
    let bucket = |le: &str, count: f64| EvalSeries {
        labels: BTreeMap::from([("le".to_string(), le.to_string())]),
        samples: vec![SamplePoint {
            ts_ms: 1,
            value: count,
        }],
    };
    // A bound that is no number is no bucket, and one bucket no histogram.
    assert!(compute_histogram_quantile(0.5, vec![bucket("abc", 1.0), bucket("1", 1.0)]).is_empty());
    // No buckets filled: no quantile.
    assert!(
        compute_histogram_quantile(0.5, vec![bucket("1", 0.0), bucket("+Inf", 0.0)]).is_empty()
    );
    let first = |phi: f64, buckets: Vec<EvalSeries>| {
        compute_histogram_quantile(phi, buckets)
            .first()
            .and_then(|s| s.samples.first())
            .map(|p| p.value)
    };
    assert!(first(f64::NAN, vec![bucket("1", 1.0), bucket("+Inf", 2.0)]).is_some_and(f64::is_nan));
    // The lowest quantile of an empty first bucket is its lower bound.
    assert!(first(
        0.0,
        vec![bucket("1", 0.0), bucket("2", 0.0), bucket("+Inf", 10.0)]
    )
    .is_some_and(|q| q.abs() < f64::EPSILON));
    // Counts that are no number reach no rank: the highest bound.
    assert_eq!(
        first(0.5, vec![bucket("1", f64::NAN), bucket("+Inf", f64::NAN)]),
        Some(f64::INFINITY)
    );
}

/// A project owner's GET of `path`, its answer as JSON.
async fn get_json(
    router: &axum::Router,
    path: &str,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let (status, body) = send_json(router, Method::GET, path, &owner_headers(), None).await?;
    Ok((
        status,
        serde_json::from_str(&body).unwrap_or(Value::String(body)),
    ))
}

#[tokio::test]
async fn compatible_reads_take_what_their_rows_and_parameters_hold(
) -> Result<(), Box<dyn std::error::Error>> {
    // Rows as ClickHouse may send them: a quoted value and count, a numeric
    // nanosecond time, a label that is no string, an empty level; and a row
    // holding nothing.
    let mock = MockClickHouse::start(|_| {
        (
            200,
            ndjson(&[
                json!({
                    "name": "up", "time": "2020-01-01 00:00:00", "value": "2.5",
                    "attributes": {"job": "api", "n": 5},
                    "label": "job", "val": "api", "pointType": "Summary",
                    "severityText": "", "timeUnixNano": 1_577_836_800_000_000_000u64,
                    "body": "line", "cnt": "3", "detected_level": ""
                }),
                json!({}),
            ]),
        )
    })
    .await?;
    let router = mock.router()?;
    let up = |result: &Value| {
        result["data"]["result"].as_array().and_then(|all| {
            all.iter()
                .find(|s| s["metric"]["__name__"] == "up")
                .cloned()
        })
    };

    // A quoted value, and labels that are strings only.
    let (status, answer) =
        get_json(&router, "/prometheus/api/v1/query?query=up&time=1577836800").await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let series = up(&answer).ok_or("up is answered")?;
    assert_eq!(
        (&series["metric"], &series["value"][1]),
        (&json!({"__name__": "up", "job": "api"}), &json!("2.5"))
    );
    // A sample older than the lookback is no sample.
    let (_, later) = get_json(&router, "/prometheus/api/v1/query?query=up&time=1577840000").await?;
    assert!(up(&later).is_none(), "{later}");
    // A range selector asked for an instant answers a matrix preserving every
    // sample in the range (`#16590`).
    let (_, range) = get_json(
        &router,
        "/prometheus/api/v1/query?query=up%5B5m%5D&time=1577836800",
    )
    .await?;
    assert_eq!(range["data"]["resultType"], "matrix", "{range}");
    assert_eq!(
        up(&range).map(|s| s["values"][0][1].clone()),
        Some(json!("2.5")),
        "{range}"
    );
    // Grouping without a label drops it and the name, and keeps the rest.
    for (without, kept) in [("job", json!({})), ("env", json!({"job": "api"}))] {
        let (_, answer) = get_json(
            &router,
            &format!(
                "/prometheus/api/v1/query?query=sum%20without%20({without})%20(up)&time=1577836800"
            ),
        )
        .await?;
        assert!(
            answer["data"]["result"]
                .as_array()
                .is_some_and(|all| all.iter().any(|s| s["metric"] == kept)),
            "{without}: {answer}"
        );
    }
    // A time that is no time.
    let (status, _) = get_json(&router, "/prometheus/api/v1/query?query=up&time=inf").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // A form keeps what it cannot decode and skips empty pairs; JSON reads
    // flags as text and skips lists; a body that is no JSON adds nothing.
    for (body, expect) in [
        ("query=up&&time=1577836800&x=%zz", StatusCode::OK),
        (
            "{\"query\": \"up\", \"time\": 1577836800, \"dedup\": true, \"list\": [1]}",
            StatusCode::OK,
        ),
        ("{bad", StatusCode::OK),
    ] {
        let (status, answer) = send_raw(
            &router,
            Method::POST,
            "/prometheus/api/v1/query?query=up&time=1577836800",
            &owner_headers(),
            body,
        )
        .await?;
        assert_eq!(status, expect, "{body}: {answer}");
    }

    // Label and metadata rows that name nothing are skipped.
    let (_, labels) = get_json(&router, "/prometheus/api/v1/labels").await?;
    assert_eq!(
        labels["data"],
        json!(["__name__", "instance", "job", "le", "quantile"])
    );
    let (_, metadata) = get_json(&router, "/prometheus/api/v1/metadata").await?;
    assert_eq!(
        metadata["data"],
        json!({"up": [{"type": "summary", "help": "", "unit": ""}]})
    );

    // Loki: nanosecond times, an empty level, labels that are strings only.
    let (status, streams) = get_json(
        &router,
        "/loki/loki/api/v1/query_range?query=%7Bjob%3D%22api%22%7D&start=1577836800000000000&end=1577836900000000000",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{streams}");
    assert!(
        streams["data"]["result"].as_array().is_some_and(|all| all
            .iter()
            .any(|s| s["stream"] == json!({"job": "api"})
                && s["values"][0] == json!(["1577836800000000000", "line"]))),
        "{streams}"
    );
    let (status, _) = get_json(
        &router,
        "/loki/loki/api/v1/query_range?query=%7Bjob%3D%22api%22%7D&start=inf",
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, loki_labels) = get_json(&router, "/loki/loki/api/v1/labels").await?;
    assert_eq!(loki_labels["data"], json!(["detected_level", "job"]));
    let (_, series) = get_json(
        &router,
        "/loki/loki/api/v1/series?match[]=%7Bjob%3D%22api%22%7D",
    )
    .await?;
    assert_eq!(series["data"], json!([{"job": "api"}]));

    // A ClickHouse failure is a server error Node cannot explain: its words,
    // which name the database and the query, stay in the log.
    mock.set_responder(|_| (500, "Code: 62. DB::Exception: Syntax error".to_string()));
    for (method, uri, body) in [
        (
            Method::GET,
            "/loki/loki/api/v1/query_range?query=%7Bjob%3D%22api%22%7D",
            None,
        ),
        (Method::GET, "/prometheus/api/v1/query?query=up", None),
        (Method::POST, "/logs/get-list", Some(json!({"query": {}}))),
    ] {
        let (status, failed) = send_json(&router, method, uri, &owner_headers(), body).await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{uri}");
        assert!(!failed.contains("Syntax error"), "{uri}: {failed}");
        assert!(!failed.contains("DB::Exception"), "{uri}: {failed}");
        assert!(
            failed.contains("The server ran into a problem it could not explain"),
            "{uri}: {failed}"
        );
    }

    // A count ClickHouse quotes, in a bucket it does not name, of no level.
    mock.set_responder(|_| (200, ndjson(&[json!({"cnt": "3", "detected_level": ""})])));
    let (_, counted) = get_json(
        &router,
        "/loki/loki/api/v1/query?query=count_over_time(%7Bjob%3D%22api%22%7D%5B5m%5D)",
    )
    .await?;
    assert!(
        counted["data"]["result"]
            .as_array()
            .is_some_and(|all| all.iter().any(|s| s["value"][1] == "3")),
        "{counted}"
    );
    Ok(())
}

#[tokio::test]
async fn irate_reads_the_last_two_samples_of_a_rising_counter(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|_| {
        (
            200,
            ndjson(&[
                json!({"name": "up", "time": "2020-01-01 00:00:00", "value": 1}),
                json!({"name": "up", "time": "2020-01-01 00:01:00", "value": 4}),
            ]),
        )
    })
    .await?;
    let router = mock.router()?;
    let (status, answer) = get_json(
        &router,
        "/prometheus/api/v1/query?query=irate(up%5B5m%5D)&time=1577836860",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["data"]["result"][0]["value"][1], "0.05", "{answer}");
    Ok(())
}

#[test]
fn promql_nested_past_the_limit_is_refused_not_followed() -> Result<(), Box<dyn std::error::Error>>
{
    // Deep enough to exhaust any thread's stack if each level were followed,
    // read, evaluated or freed one frame at a time.
    let deep = 200_000;
    for query in [
        format!("{}up{}", "(".repeat(deep), ")".repeat(deep)),
        format!("{}1", "-".repeat(deep)),
        format!("1{}", "+1".repeat(deep)),
        format!("1{}", " == 1".repeat(deep)),
        format!("1{}", "*1".repeat(deep)),
        format!("{}up{}", "abs(".repeat(deep), ")".repeat(deep)),
        format!("{}up{}", "sum(".repeat(deep), ")".repeat(deep)),
    ] {
        let refused = parse_promql(&query);
        assert!(
            matches!(&refused, Err(message) if message == "PromQL expression is nested too deeply"),
            "{:?}",
            refused.map(|_| ())
        );
    }

    // As deep as any real query: read.
    for query in [
        format!("{}up{}", "(".repeat(100), ")".repeat(100)),
        format!("1{}", "+1".repeat(100)),
        format!("{}up{}", "sum(".repeat(60), ")".repeat(60)),
        format!("{}1", "-".repeat(100)),
        "abs()".to_string(),
    ] {
        parse_promql(&query)?;
    }
    Ok(())
}

#[tokio::test]
async fn promql_and_logql_issue_14437_parity_features() -> Result<(), Box<dyn std::error::Error>> {
    // 1. Anchored regex `=~` SQL (`^(?:...)$`) & OTel dotted-name translation in SQL
    let PromExpr::VectorSelector(otel_sel) =
        parse_promql(r#"http_server_request_duration_seconds_bucket{job=~"api"}"#)?
    else {
        return Err("expected VectorSelector".into());
    };
    let t0 = Utc
        .with_ymd_and_hms(2026, 5, 1, 10, 0, 0)
        .single()
        .ok_or("t0")?;
    let t1 = Utc
        .with_ymd_and_hms(2026, 5, 1, 10, 5, 0)
        .single()
        .ok_or("t1")?;
    let sel_sql = build_promql_selector_sql(
        "oneuptime",
        TEST_TENANT_ID,
        &TelemetryServiceFilter::default(),
        &otel_sel,
        t0,
        t1,
    );
    assert!(
        sel_sql.sql.contains("replaceRegexpAll(lower(name)"),
        "expected lowercased OTel normalized name clause: {}",
        sel_sql.sql
    );
    let has_anchored_regex = sel_sql.params.values().any(|p| p == "^(?:api)$");
    assert!(
        has_anchored_regex,
        "expected anchored regex param `^(?:api)$`, got: {:?}",
        sel_sql.params
    );

    // 2. Native OTLP Histogram `_bucket` synthesis + `histogram_quantile`, Delta counter `rate()`,
    //    left-hand scalar ops (`100 * up`), `bool` comparison, set ops (`and`/`or`/`unless`),
    //    vector matching (`on`/`group_left`), `topk`, `quantile`, `label_replace`,
    //    >11,000 range steps 400 error, and LogQL `| json` / `| logfmt` / `| unwrap` / `bytes_rate`.
    let mock = MockClickHouse::start(|req| {
        if req.contains("http_server_request_duration") {
            return (
                200,
                ndjson(&[
                    json!({
                        "name": "http.server.request.duration",
                        "time": "2026-05-01 10:00:00",
                        "metricPointType": "Histogram",
                        "aggregationTemporality": "Cumulative",
                        "value": 0.0,
                        "histSum": 1.0,
                        "histCount": 10.0,
                        "bucketCounts": [2, 6, 2],
                        "explicitBounds": [0.1, 0.5],
                        "attributes": {
                            "resource.service.name": "checkout",
                            "resource.service.instance.id": "pod-1"
                        }
                    }),
                    json!({
                        "name": "http.server.request.duration",
                        "time": "2026-05-01 10:01:00",
                        "metricPointType": "Histogram",
                        "aggregationTemporality": "Cumulative",
                        "value": 0.0,
                        "histSum": 6.0,
                        "histCount": 30.0,
                        "bucketCounts": [6, 18, 6],
                        "explicitBounds": [0.1, 0.5],
                        "attributes": {
                            "resource.service.name": "checkout",
                            "resource.service.instance.id": "pod-1"
                        }
                    }),
                ]),
            );
        }
        if req.contains("delta_requests") {
            return (
                200,
                ndjson(&[
                    json!({
                        "name": "delta_requests",
                        "time": "2026-05-01 10:00:30",
                        "metricPointType": "Sum",
                        "aggregationTemporality": "Delta",
                        "value": 30.0,
                        "attributes": {"job": "api"}
                    }),
                    json!({
                        "name": "delta_requests",
                        "time": "2026-05-01 10:01:00",
                        "metricPointType": "Sum",
                        "aggregationTemporality": "Delta",
                        "value": 30.0,
                        "attributes": {"job": "api"}
                    }),
                ]),
            );
        }
        if req.contains("LogItemV3") {
            return (
                200,
                ndjson(&[
                    json!({
                        "time": "2026-05-01 10:00:10",
                        "timeUnixNano": "1777629610000000000",
                        "severityText": "ERROR",
                        "body": "{\"status\":500,\"latency\":120}",
                        "attributes": {"service.name": "checkout"}
                    }),
                    json!({
                        "time": "2026-05-01 10:00:20",
                        "timeUnixNano": "1777629620000000000",
                        "severityText": "ERROR",
                        "body": "{\"status\":200,\"latency\":20}",
                        "attributes": {"service.name": "checkout"}
                    }),
                ]),
            );
        }
        // Default MetricItemV3 series (`up` / `other`)
        (
            200,
            ndjson(&[
                json!({
                    "name": "up",
                    "time": "2026-05-01 10:01:00",
                    "metricPointType": "Gauge",
                    "value": 2.0,
                    "attributes": {"job": "api", "instance": "i1"}
                }),
                json!({
                    "name": "up",
                    "time": "2026-05-01 10:01:00",
                    "metricPointType": "Gauge",
                    "value": 5.0,
                    "attributes": {"job": "worker", "instance": "i2"}
                }),
            ]),
        )
    })
    .await?;

    let router = mock.router()?;
    let ts_sec = Utc
        .with_ymd_and_hms(2026, 5, 1, 10, 1, 0)
        .single()
        .ok_or("ts")?
        .timestamp();

    // Native OTLP Histogram -> histogram_quantile + synthesized `job`/`instance` labels!
    let (st_hq, body_hq) = get_json(
        &router,
        &format!(
            "/prometheus/api/v1/query?query=histogram_quantile(0.5%2C%20rate(http_server_request_duration_seconds_bucket%5B5m%5D))&time={ts_sec}"
        ),
    )
    .await?;
    assert_eq!(st_hq, StatusCode::OK, "{body_hq}");
    let hq_res = body_hq["data"]["result"]
        .as_array()
        .ok_or("hq result array")?;
    assert_eq!(hq_res.len(), 1, "{body_hq}");
    assert_eq!(hq_res[0]["metric"]["job"], "checkout");
    assert_eq!(hq_res[0]["metric"]["instance"], "pod-1");
    let hq_val: f64 = hq_res[0]["value"][1].as_str().ok_or("hq str")?.parse()?;
    assert!(
        (0.1..=0.5).contains(&hq_val),
        "expected p50 in [0.1, 0.5], got {hq_val}"
    );

    // Delta counter increase() sums both 30.0 deltas = 60.0!
    let (st_delta, body_delta) = get_json(
        &router,
        &format!("/prometheus/api/v1/query?query=increase(delta_requests%5B5m%5D)&time={ts_sec}"),
    )
    .await?;
    assert_eq!(st_delta, StatusCode::OK, "{body_delta}");
    assert_eq!(body_delta["data"]["result"][0]["value"][1], "60");

    // Left-hand scalar arithmetic (`100 * up`), `bool` comparison (`up == bool 2`), `topk(1, up)`
    let (st_lhs, body_lhs) = get_json(
        &router,
        &format!("/prometheus/api/v1/query?query=100%20*%20up&time={ts_sec}"),
    )
    .await?;
    assert_eq!(st_lhs, StatusCode::OK, "{body_lhs}");
    let vals: Vec<&str> = body_lhs["data"]["result"]
        .as_array()
        .ok_or("lhs arr")?
        .iter()
        .filter_map(|r| r["value"][1].as_str())
        .collect();
    assert!(vals.contains(&"200") && vals.contains(&"500"), "{body_lhs}");

    let (st_bool, body_bool) = get_json(
        &router,
        &format!("/prometheus/api/v1/query?query=up%20%3D%3D%20bool%202&time={ts_sec}"),
    )
    .await?;
    assert_eq!(st_bool, StatusCode::OK, "{body_bool}");
    let bvals: Vec<&str> = body_bool["data"]["result"]
        .as_array()
        .ok_or("bool arr")?
        .iter()
        .filter_map(|r| r["value"][1].as_str())
        .collect();
    assert!(bvals.contains(&"1") && bvals.contains(&"0"), "{body_bool}");

    let (st_topk, body_topk) = get_json(
        &router,
        &format!("/prometheus/api/v1/query?query=topk(1%2C%20up)&time={ts_sec}"),
    )
    .await?;
    assert_eq!(st_topk, StatusCode::OK, "{body_topk}");
    assert_eq!(
        body_topk["data"]["result"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(body_topk["data"]["result"][0]["value"][1], "5");

    // Range query exceeding 11,000 steps must return 400 bad_data (no silent truncation)
    let (st_steps, body_steps) = get_json(
        &router,
        "/prometheus/api/v1/query_range?query=up&start=1700000000&end=1700020000&step=1",
    )
    .await?;
    assert_eq!(st_steps, StatusCode::BAD_REQUEST, "{body_steps}");
    assert_eq!(body_steps["errorType"], "bad_data");

    // LogQL pipeline: `| json | status="500"` filters to only matching JSON line
    let (st_loki, body_loki) = get_json(
        &router,
        &format!(
            "/loki/loki/api/v1/query_range?query=%7Blevel%3D%22error%22%7D%20%7C%20json%20%7C%20status%3D%22500%22&start={}000000000&end={}000000000",
            t0.timestamp(),
            t1.timestamp()
        ),
    )
    .await?;
    assert_eq!(st_loki, StatusCode::OK, "{body_loki}");
    let streams = body_loki["data"]["result"]
        .as_array()
        .ok_or("loki streams")?;
    assert_eq!(streams.len(), 1, "{body_loki}");
    assert_eq!(streams[0]["values"].as_array().map(Vec::len), Some(1));

    // LogQL `| json | unwrap latency` with `avg_over_time` wrapped in `avg` across streams
    let (st_unwrap, body_unwrap) = get_json(
        &router,
        &format!(
            "/loki/loki/api/v1/query?query=avg(avg_over_time(%7Blevel%3D%22error%22%7D%20%7C%20json%20%7C%20unwrap%20latency%5B5m%5D))&time={}000000000",
            t1.timestamp()
        ),
    )
    .await?;
    assert_eq!(st_unwrap, StatusCode::OK, "{body_unwrap}");
    assert_eq!(body_unwrap["data"]["result"][0]["value"][1], "70");

    Ok(())
}

/// A query may hold letters of more than one byte anywhere: it is refused as Prometheus refuses
/// it, wherever a keyword could stand.
#[test]
fn promql_with_other_letters_in_it_is_refused() {
    for query in [
        "up €",
        "up o€",
        "up an€ up",
        "up unles€ up",
        "sum €(up)",
        "sum b€ (job) (up)",
        "sum(up) withou€ (job)",
        "up == boo€ 1",
        "up * ignorin€ (job) up",
        "up * on (job) group_lef€ up",
        "up offse€ 5m",
        "привет",
        "é",
    ] {
        assert!(parse_promql(query).is_err(), "{query}");
    }
    assert!(parse_promql("up{city=\"Zürich\"} > bool 1 or sum by (job) (up)").is_ok());
}

/// `CompatibleQueryRateLimit`: each project's Prometheus- and Loki-compatible queries are
/// counted a minute, per API, from the counter every server shares; past the limit a query is
/// refused 429 with `Retry-After`, in the API's own shape - Prometheus' error envelope,
/// unavailable for now, or Loki's plain text - before ClickHouse is asked anything. Another
/// project, and the project's other API, are not refused.
#[tokio::test]
async fn a_projects_compatible_queries_are_held_to_a_rate() -> Result<(), Box<dyn std::error::Error>>
{
    use ou_analytics_api::compatible_query_limit::{
        CompatibleQueryRateLimit, COMPATIBLE_QUERY_TOO_MANY_MESSAGE,
    };
    use ou_security::{InMemoryRateLimitStore, ManualClock};
    use std::sync::Arc;

    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let limit = Arc::new(CompatibleQueryRateLimit::new(
        Arc::new(InMemoryRateLimitStore::with_clock(clock.clone())),
        3,
    ));
    assert_eq!(limit.request_limit_per_minute(), 30);
    let state = Arc::new((*mock.state()?).clone().with_compatible_query_limit(limit));
    let router = ou_analytics_api::analytics_router(state);
    let other_project = [
        ("tenantid", "33333333-3333-3333-3333-333333333333"),
        ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
        ("x-ou-permissions", "ProjectOwner"),
    ];

    // Three queries a minute, on any of the API's routes.
    for path in [
        "/prometheus/api/v1/labels",
        "/prometheus/api/v1/status/buildinfo",
        "/prometheus/api/v1/rules",
    ] {
        let (status, body) = send_json(&router, Method::GET, path, &owner_headers(), None).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
    }
    let asked = mock.request_count();
    for path in [
        "/prometheus/api/v1/query?query=up",
        "/prometheus/api/v1/labels",
    ] {
        let (status, headers, body) =
            common::send_json_with_headers(&router, Method::GET, path, &owner_headers(), None)
                .await?;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{path}");
        assert_eq!(
            serde_json::from_str::<Value>(&body)?,
            json!({
                "status": "error",
                "errorType": "unavailable",
                "error": COMPATIBLE_QUERY_TOO_MANY_MESSAGE,
            })
        );
        let retry_after: u64 = headers
            .get("retry-after")
            .ok_or("no Retry-After")?
            .to_str()?
            .parse()?;
        assert!((1..=60).contains(&retry_after));
    }
    // Refused before ClickHouse is asked anything.
    assert_eq!(mock.request_count(), asked);

    // Another project, and the same project's logs, have their own counts.
    let (status, _) = send_json(
        &router,
        Method::GET,
        "/prometheus/api/v1/rules",
        &other_project,
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    for _ in 0..3 {
        let (status, _) = send_json(
            &router,
            Method::GET,
            "/loki/loki/api/v1/status/buildinfo",
            &owner_headers(),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
    }
    let (status, headers, body) = common::send_json_with_headers(
        &router,
        Method::GET,
        "/loki/loki/api/v1/labels",
        &owner_headers(),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body, format!("{COMPATIBLE_QUERY_TOO_MANY_MESSAGE}\n"));
    assert!(headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/plain")));
    assert!(headers.contains_key("retry-after"));

    // The next minute is the project's again.
    clock.advance_ms(60_000);
    let (status, _) = send_json(
        &router,
        Method::GET,
        "/prometheus/api/v1/rules",
        &owner_headers(),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn promql_float_eq_metadata_multi_match_loki_window_and_error_propagation_live(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);

    let project_id = uuid::Uuid::new_v4();
    let project_str = project_id.to_string();
    let app_id = uuid::Uuid::new_v4();
    let now = Utc::now();
    // Align to an exact minute boundary so sliding-window timestamps are deterministic.
    let base_secs = (now.timestamp() / 60) * 60 - 600;
    let keep_ret = (now + chrono::Duration::days(30))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, NOW(), NOW(), 1, 'PromAudit', $2)"#,
    )
    .bind(project_id)
    .bind(format!("prom-audit-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "RumApplication" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "appIdentifier")
           VALUES ($1, NOW(), NOW(), 1, $2, 'WebApp', $3, $3)"#,
    )
    .bind(app_id)
    .bind(project_id)
    .bind(format!("webapp-{}", app_id.simple()))
    .execute(&pool)
    .await?;

    // Seed MetricType catalog rows in Postgres: one monotonic Sum (counter) and one non-monotonic Sum (gauge).
    sqlx::query(
        r#"INSERT INTO "MetricType" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "description", "unit", "isMonotonic")
           VALUES
             ($1, NOW(), NOW(), 1, $2, 'http_requests_total', 'Total HTTP requests served', '1', TRUE),
             ($3, NOW(), NOW(), 1, $2, 'queue_depth', 'Active queue items (up-down sum)', 's', FALSE)"#,
    )
    .bind(uuid::Uuid::new_v4())
    .bind(project_id)
    .bind(uuid::Uuid::new_v4())
    .execute(&pool)
    .await?;

    let t0_str = Utc
        .timestamp_opt(base_secs + 60, 0)
        .single()
        .ok_or("t0")?
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    ch_client
        .execute(&format!(
            "INSERT INTO `{}`.MetricItemV3 \
             (projectId, name, time, metricPointType, isMonotonic, value, attributes, attributeKeys, retentionDate) VALUES \
             ('{project_str}', 'http_requests_total', '{t0_str}', 'Sum', true, 1e-20, {{'env': 'prod', 'team': 'core'}}, ['env', 'team'], '{keep_ret}'), \
             ('{project_str}', 'queue_depth', '{t0_str}', 'Sum', false, 5.0, {{'env': 'stage', 'region': 'eu'}}, ['env', 'region'], '{keep_ret}'), \
             ('{project_str}', 'unrelated_metric', '{t0_str}', 'Gauge', false, 1.0, {{'env': 'dev', 'secret_lbl': 'hidden'}}, ['env', 'secret_lbl'], '{keep_ret}')",
            ch_client.database()
        ))
        .await?;

    // Insert 2 logs per minute across 6 consecutive minutes for Loki sliding window [5m] @ step=1m.
    let mut log_values = Vec::new();
    for m in 0..6_i64 {
        let ts = Utc
            .timestamp_opt(base_secs + m * 60 + 15, 0)
            .single()
            .ok_or("log ts")?
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        for _ in 0..2 {
            log_values.push(format!(
                "('{project_str}', '{ts}', 'Error', 'msg=\"café 🚀\"', {{'service': 'api'}}, '{keep_ret}')"
            ));
        }
    }
    ch_client
        .execute(&format!(
            "INSERT INTO `{}`.LogItemV3 \
             (projectId, time, severityText, body, attributes, retentionDate) VALUES {}",
            ch_client.database(),
            log_values.join(", ")
        ))
        .await?;

    let state = Arc::new(
        ou_analytics_api::AnalyticsApiState::new(
            ch_client.clone(),
            Arc::new(common::HeaderCallers),
        )
        .with_pg_pool(pool.clone()),
    );
    let router = ou_analytics_api::analytics_router(state);
    let hdrs = [
        ("tenantid", project_str.as_str()),
        ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
        ("x-ou-permissions", "ProjectOwner"),
    ];

    // 1. Exact IEEE-754 PromQL float equality: 1e-20 == 0 is 0, 1e-20 != 0 is 1, (0/0) != (0/0) is 1.
    let (st_eq, eq_body) = send_json(
        &router,
        Method::GET,
        &format!(
            "/prometheus/api/v1/query?query=http_requests_total%20%3D%3D%20bool%200&time={}",
            base_secs + 120
        ),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_eq, StatusCode::OK, "{eq_body}");
    let eq_val: Value = serde_json::from_str(&eq_body)?;
    assert_eq!(eq_val["data"]["result"][0]["value"][1], json!("0"));

    let (st_neq, neq_body) = send_json(
        &router,
        Method::GET,
        &format!(
            "/prometheus/api/v1/query?query=http_requests_total%20!%3D%20bool%200&time={}",
            base_secs + 120
        ),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_neq, StatusCode::OK, "{neq_body}");
    let neq_val: Value = serde_json::from_str(&neq_body)?;
    assert_eq!(neq_val["data"]["result"][0]["value"][1], json!("1"));

    let (st_nan, nan_body) = send_json(
        &router,
        Method::GET,
        &format!(
            "/prometheus/api/v1/query?query=(0%2F0)%20!%3D%20bool%20(0%2F0)&time={}",
            base_secs + 120
        ),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_nan, StatusCode::OK, "{nan_body}");
    let nan_val: Value = serde_json::from_str(&nan_body)?;
    assert_eq!(nan_val["data"]["resultType"], json!("scalar"));
    assert_eq!(nan_val["data"]["result"][1], json!("1"));

    // 2. Prometheus /api/v1/metadata reads PG MetricType help/unit and classifies non-monotonic Sum as gauge.
    let (st_meta, meta_body) = send_json(
        &router,
        Method::GET,
        "/prometheus/api/v1/metadata",
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_meta, StatusCode::OK, "{meta_body}");
    let meta: Value = serde_json::from_str(&meta_body)?;
    assert_eq!(
        meta["data"]["http_requests_total"][0],
        json!({ "type": "counter", "help": "Total HTTP requests served", "unit": "" })
    );
    assert_eq!(
        meta["data"]["queue_depth"][0],
        json!({ "type": "gauge", "help": "Active queue items (up-down sum)", "unit": "seconds" })
    );

    // 3. Repeated match[] selectors AND label matchers work across /series, /labels, /label/{name}/values.
    let multi_q = format!(
        "match%5B%5D=http_requests_total%7Benv%3D%22prod%22%7D&match%5B%5D=queue_depth%7Benv%3D%22stage%22%7D&start={}&end={}",
        base_secs,
        base_secs + 300
    );
    let (st_ser, ser_body) = send_json(
        &router,
        Method::GET,
        &format!("/prometheus/api/v1/series?{multi_q}"),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_ser, StatusCode::OK, "{ser_body}");
    let ser_arr = serde_json::from_str::<Value>(&ser_body)?["data"]
        .as_array()
        .cloned()
        .ok_or("series array")?;
    assert_eq!(
        ser_arr.len(),
        2,
        "both match[] selectors should be returned: {ser_arr:?}"
    );

    let (st_lbl, lbl_body) = send_json(
        &router,
        Method::GET,
        &format!("/prometheus/api/v1/labels?{multi_q}"),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_lbl, StatusCode::OK, "{lbl_body}");
    let lbls = serde_json::from_str::<Value>(&lbl_body)?["data"]
        .as_array()
        .cloned()
        .ok_or("labels array")?;
    assert!(lbls.contains(&json!("team")) && lbls.contains(&json!("region")));
    assert!(
        !lbls.contains(&json!("secret_lbl")),
        "unmatched metric's label must not leak: {lbls:?}"
    );

    let (st_vals, vals_body) = send_json(
        &router,
        Method::GET,
        &format!(
            "/prometheus/api/v1/label/env/values?match%5B%5D=http_requests_total%7Bteam%3D%22core%22%7D&start={}&end={}",
            base_secs,
            base_secs + 300
        ),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_vals, StatusCode::OK, "{vals_body}");
    assert_eq!(
        serde_json::from_str::<Value>(&vals_body)?["data"],
        json!(["prod"])
    );

    // 4. Loki /query_range sliding window: count_over_time({service="api"}[5m]) with step=1m
    //    sums all 5 minutes (10 logs), not just 1 minute (2 logs).
    let (st_loki, loki_body) = send_json(
        &router,
        Method::GET,
        &format!(
            "/loki/loki/api/v1/query_range?query=count_over_time(%7Bservice%3D%22api%22%7D%5B5m%5D)&start={}&end={}&step=1m",
            base_secs + 300,
            base_secs + 360
        ),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_loki, StatusCode::OK, "{loki_body}");
    let loki_val: Value = serde_json::from_str(&loki_body)?;
    let loki_pts = loki_val["data"]["result"][0]["values"]
        .as_array()
        .ok_or("loki matrix points")?;
    assert_eq!(loki_pts.len(), 2, "{loki_val}");
    assert_eq!(loki_pts[0][1], json!("10"));
    assert_eq!(loki_pts[1][1], json!("10"));

    // 5. Swallowed ClickHouse error in rum_pa_summary and Postgres error in exceptions_monitor_preview
    //    now propagate as 500 instead of silently returning empty/zeroed 200 OK.
    ch_client
        .execute(&format!(
            "DROP TABLE `{}`.RumProductAnalyticsUserV1",
            ch_client.database()
        ))
        .await?;
    let (st_pa_err, pa_err_body) = send_json(
        &router,
        Method::POST,
        "/telemetry/rum/product-analytics/summary",
        &hdrs,
        Some(json!({
            "rumApplicationId": app_id.to_string(),
            "startTime": (now - chrono::Duration::hours(1)).to_rfc3339(),
            "endTime": now.to_rfc3339()
        })),
    )
    .await?;
    assert_eq!(
        st_pa_err,
        StatusCode::INTERNAL_SERVER_ERROR,
        "ClickHouse error in rum_pa_summary must return 500: {pa_err_body}"
    );

    sqlx::query(r#"DROP TABLE "TelemetryException" CASCADE"#)
        .execute(&pool)
        .await?;
    let (st_exc_err, exc_err_body) = send_json(
        &router,
        Method::POST,
        "/telemetry/exceptions/monitor-preview",
        &hdrs,
        Some(json!({ "lastXSecondsOfExceptions": 300 })),
    )
    .await?;
    assert_eq!(
        st_exc_err,
        StatusCode::INTERNAL_SERVER_ERROR,
        "Postgres error in exceptions_monitor_preview must return 500: {exc_err_body}"
    );

    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn promql_eval_functions_mutable_metrics_and_metadata_cover_all_branches(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|req| {
        if req.contains("MutableMetricItem") {
            return (
                200,
                ndjson(&[json!({
                    "name": "oneuptime.monitor.status",
                    "attributes": { "monitor": "api" },
                    "tsMs": 1_700_000_000_000i64,
                    "val": 1.0,
                    "aggTemp": "Unspecified",
                    "ptType": "Gauge"
                })]),
            );
        }
        if req.contains("FROM") && req.contains("MetricItemV3") && req.contains("tsMs") {
            if req.contains("empty_metric") {
                return (200, String::new());
            }
            if req.contains("http_dur_bucket") {
                return (
                    200,
                    ndjson(&[
                        json!({
                            "name": "http_dur_bucket",
                            "attributes": { "le": "0.5", "job": "api" },
                            "tsMs": 1_700_000_000_000i64,
                            "val": 5.0,
                            "aggTemp": "Cumulative",
                            "ptType": "Sum"
                        }),
                        json!({
                            "name": "http_dur_bucket",
                            "attributes": { "le": "+Inf", "job": "api" },
                            "tsMs": 1_700_000_000_000i64,
                            "val": 10.0,
                            "aggTemp": "Cumulative",
                            "ptType": "Sum"
                        }),
                    ]),
                );
            }
            return (
                200,
                ndjson(&[
                    json!({
                        "name": "req_val",
                        "attributes": { "job": "api", "env": "prod", "region": "us" },
                        "tsMs": 1_699_999_940_000i64,
                        "val": -4.2,
                        "aggTemp": "Cumulative",
                        "ptType": "Gauge"
                    }),
                    json!({
                        "name": "req_val",
                        "attributes": { "job": "api", "env": "prod", "region": "us" },
                        "tsMs": 1_700_000_000_000i64,
                        "val": 9.6,
                        "aggTemp": "Cumulative",
                        "ptType": "Gauge"
                    }),
                    json!({
                        "name": "req_val",
                        "attributes": { "job": "web", "env": "prod", "region": "eu" },
                        "tsMs": 1_700_000_000_000i64,
                        "val": 0.0,
                        "aggTemp": "Cumulative",
                        "ptType": "Gauge"
                    }),
                ]),
            );
        }
        (
            200,
            ndjson(&[json!({
                "name": "req_val",
                "description": "Requests",
                "unit": "1",
                "metricPointType": "Gauge",
                "val": "api",
                "labelKey": "job"
            })]),
        )
    })
    .await?;

    let router = mock.router()?;
    let hdrs = owner_headers();
    let t = "1700000000";

    // Exercise EVERY PromQL function & error path in promql_eval.rs
    let ok_queries = [
        "absent_over_time(empty_metric{job=\"api\"}[5m])",
        "absent_over_time(req_val[5m])",
        "quantile_over_time(0.5, req_val[5m])",
        "predict_linear(req_val[5m], 60)",
        "abs(req_val)",
        "ceil(req_val)",
        "floor(req_val)",
        "sqrt(abs(req_val))",
        "exp(req_val)",
        "ln(abs(req_val) + 1)",
        "log2(abs(req_val) + 1)",
        "log10(abs(req_val) + 1)",
        "sgn(req_val)",
        "round(req_val)",
        "round(req_val, 0.5)",
        "clamp(req_val, 0, 5)",
        "clamp(req_val, 10, 5)",
        "clamp_min(req_val, 0)",
        "clamp_max(req_val, 5)",
        "absent(empty_metric{job=\"api\"})",
        "absent(req_val)",
        "time()",
        "timestamp(req_val)",
        "year()",
        "month()",
        "day_of_month()",
        "day_of_week()",
        "hour()",
        "minute()",
        "year(timestamp(req_val))",
        "hour(timestamp(req_val))",
        r#"label_replace(req_val, "dst", "$1-x", "job", "(.*)")"#,
        r#"label_join(req_val, "joined", "-", "job", "env")"#,
        "sort(req_val)",
        "sort_desc(req_val)",
        "scalar(req_val)",
        "scalar(vector(42))",
        "vector(42)",
        "histogram_quantile(0.5, http_dur_bucket)",
        "oneuptime_monitor_status",
    ];
    let pct = |s: &str| -> String {
        let mut out = String::with_capacity(s.len());
        for b in s.bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                out.push(char::from(b));
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    };
    for q in ok_queries {
        let (st, body) = send_json(
            &router,
            Method::GET,
            &format!("/prometheus/api/v1/query?query={}&time={t}", pct(q)),
            &hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "query failed: {q} -> {body}");
    }

    // Invalid argument errors in PromQL calls -> 400
    let bad_queries = [
        r#"quantile_over_time("x", req_val[5m])"#,
        "quantile_over_time(0.5, req_val)",
        "predict_linear(req_val, 60)",
        r#"predict_linear(req_val[5m], "x")"#,
        "round(req_val, 0)",
        r#"clamp(req_val, "a", 5)"#,
        r#"clamp_min(req_val, "a")"#,
        r#"clamp_max(req_val, "a")"#,
        r#"label_replace(req_val, 1, "$1", "job", ".*")"#,
        r#"label_join(req_val, 1, "-", "job")"#,
        r#"histogram_quantile("bad", http_dur_bucket)"#,
    ];
    for q in bad_queries {
        let (st, body) = send_json(
            &router,
            Method::GET,
            &format!("/prometheus/api/v1/query?query={}&time={t}", pct(q)),
            &hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 for {q}: {body}");
    }

    // Prometheus metadata, buildinfo, rules, alerts, query_exemplars, labels, label values, series
    for uri in [
        "/prometheus/api/v1/metadata?metric=req_val&limit=10",
        "/prometheus/api/v1/status/buildinfo",
        "/prometheus/api/v1/rules",
        "/prometheus/api/v1/alerts",
        "/prometheus/api/v1/labels",
        "/prometheus/api/v1/label/__name__/values",
        "/prometheus/api/v1/label/job/values",
        "/prometheus/api/v1/series?match%5B%5D=req_val%7Bjob%3D%22api%22%7D",
        "/prometheus/api/v1/query_exemplars?query=req_val&start=1699999900&end=1700000100",
        "/loki/loki/api/v1/status/buildinfo",
        "/loki/loki/api/v1/labels",
        "/loki/loki/api/v1/label/severity/values",
        "/loki/loki/api/v1/series?match%5B%5D=%7Bjob%3D%22api%22%7D",
    ] {
        let (st, body) = send_json(&router, Method::GET, uri, &hdrs, None).await?;
        assert_eq!(st, StatusCode::OK, "GET {uri} failed: {body}");
    }
    Ok(())
}

#[tokio::test]
async fn promql_mutable_metrics_and_loki_pipelines_cover_all_branches(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    let hdrs = owner_headers();
    let pct = |s: &str| -> String {
        let mut out = String::new();
        for b in s.as_bytes() {
            if b.is_ascii_alphanumeric() || matches!(*b, b'-' | b'_' | b'.' | b'~') {
                out.push(*b as char);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    };

    // PromQL: MutableMetricItem + != / !~ matchers + colliding attribute keys (http.method & http_method)
    mock.set_responder(|_| {
        (
            200,
            ndjson(&[json!({
                "name": "oneuptime.incident.count",
                "time": "2023-11-14 22:13:00",
                "metricPointType": "Gauge",
                "value": 4.0,
                "attributes": {
                    "http.method": "GET",
                    "http_method": "POST",
                    "service.name": "api",
                    "host.name": "node-1"
                }
            })]),
        )
    });
    let (st_mut, body_mut) = send_json(
        &router,
        Method::GET,
        &format!(
            "/prometheus/api/v1/query?query={}&time=1700000000",
            pct(r#"oneuptime_incident_count{env!~"dev",job!="bad"}"#)
        ),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_mut, StatusCode::OK, "mutable promql: {body_mut}");

    // Loki: line filters, json/logfmt/pattern parsers, label filters, unwrap, range + vector aggs
    mock.set_responder(|req| {
        if req.contains("count()") || req.contains("sum(") {
            (
                200,
                ndjson(&[json!({
                    "bucketMs": 1_700_000_000_000i64,
                    "severityText": "ERROR",
                    "primaryEntityId": "svc-1",
                    "cnt": 10,
                    "bytes": 1024,
                    "val": 42.5,
                    "attributes": { "service.name": "api", "env": "prod" }
                })]),
            )
        } else {
            (
                200,
                ndjson(&[
                    json!({
                        "timeUnixNano": "1700000000000000000",
                        "body": r#"{"level":"error","latency":42,"msg":"timeout"} env=prod"#,
                        "severityText": "ERROR",
                        "primaryEntityId": "svc-1",
                        "attributes": { "service.name": "api", "env": "prod" }
                    }),
                    json!({
                        "timeUnixNano": "1700000005000000000",
                        "body": "level=warn latency=12 msg=\"retry\"",
                        "severityText": "WARN",
                        "primaryEntityId": "svc-1",
                        "attributes": { "service.name": "api", "env": "prod" }
                    }),
                ]),
            )
        }
    });

    for q in [
        r#"{severity="ERROR"} |= "timeout" != "ok" |~ "lat.*" !~ "skip" | json | level="error" | level!="debug" | level=~"err.*" | level!~"skip""#,
        r#"{severity!="DEBUG",service_name=~"api.*",env!~"dev"} | logfmt | level="warn" | line_format "{{.level}}: {{.msg}}""#,
        r#"rate({severity="ERROR"}[5m])"#,
        r#"count_over_time({severity="ERROR"}[5m])"#,
        r#"bytes_over_time({severity="ERROR"}[5m])"#,
        r#"bytes_rate({severity="ERROR"}[5m])"#,
        r#"sum by (severity) (rate({severity="ERROR"}[5m]))"#,
        r#"avg without (env) (count_over_time({severity="ERROR"}[5m]))"#,
        r#"topk(5, count_over_time({severity="ERROR"}[5m]))"#,
        r#"bottomk(5, rate({severity="ERROR"}[5m]))"#,
        r#"sum_over_time({severity="ERROR"} | json | unwrap latency | __error__="" [5m])"#,
        r#"avg_over_time({severity="ERROR"} | logfmt | unwrap latency | __error__="" [5m])"#,
        r#"min_over_time({severity="ERROR"} | json | unwrap latency | __error__="" [5m])"#,
        r#"max_over_time({severity="ERROR"} | logfmt | unwrap latency | __error__="" [5m])"#,
    ] {
        let (st_i, b_i) = send_json(
            &router,
            Method::GET,
            &format!("/loki/loki/api/v1/query?query={}&time=1700000010", pct(q)),
            &hdrs,
            None,
        )
        .await?;
        assert_eq!(st_i, StatusCode::OK, "loki instant {q}: {b_i}");

        let (st_r, b_r) = send_json(
            &router,
            Method::GET,
            &format!(
                "/loki/loki/api/v1/query_range?query={}&start=1699999700&end=1700000060&step=60",
                pct(q)
            ),
            &hdrs,
            None,
        )
        .await?;
        assert_eq!(st_r, StatusCode::OK, "loki range {q}: {b_r}");
    }

    // PromQL: instance/job label matchers & calendar/vector/scalar functions
    for q in [
        r#"oneuptime_incident_count{instance="node-1",job="api"}"#,
        r#"oneuptime_incident_count{instance=~"node.*",job!~"dev.*"}"#,
        "scalar(oneuptime_incident_count)",
        "vector(42)",
        "time()",
        "year()",
        "month()",
        "day_of_month()",
        "day_of_week()",
        "hour()",
        "minute()",
    ] {
        let (st, b) = send_json(
            &router,
            Method::GET,
            &format!("/prometheus/api/v1/query?query={}&time=1700000000", pct(q)),
            &hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "promql {q}: {b}");
    }

    // PromQL: custom_attr matcher, sort/sort_desc with 2 series, absent on empty result, custom label values
    mock.set_responder(|_| {
        (
            200,
            ndjson(&[
                json!({ "name": "req_val", "time": "2023-11-14 22:13:00", "value": 30.0, "attributes": { "custom_attr": "a" } }),
                json!({ "name": "req_val", "time": "2023-11-14 22:13:00", "value": 10.0, "attributes": { "custom_attr": "b" } }),
            ]),
        )
    });
    for q in [
        r#"req_val{custom_attr="a"}"#,
        "sort(req_val)",
        "sort_desc(req_val)",
    ] {
        let (st, b) = send_json(
            &router,
            Method::GET,
            &format!("/prometheus/api/v1/query?query={}&time=1700000000", pct(q)),
            &hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "promql {q}: {b}");
    }
    let (st_lv, _) = send_json(
        &router,
        Method::GET,
        "/prometheus/api/v1/label/custom_attr/values",
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_lv, StatusCode::OK);

    mock.set_responder(|_| (200, String::new()));
    let (st_abs, b_abs) = send_json(
        &router,
        Method::GET,
        &format!(
            "/prometheus/api/v1/query?query={}&time=1700000000",
            pct(r#"absent(missing_metric{job="api"})"#)
        ),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_abs, StatusCode::OK, "absent: {b_abs}");

    // Loki: logfmt escape sequences (\n\r\t\\) + grouped metric returning g0/g1 columns
    mock.set_responder(|req| {
        if req.contains("g0") {
            (
                200,
                ndjson(&[json!({
                    "bucketMs": 1_700_000_000_000i64,
                    "g0": "ERROR",
                    "g1": "prod",
                    "cnt": 5
                })]),
            )
        } else {
            (
                200,
                ndjson(&[json!({
                    "timeUnixNano": "1700000000000000000",
                    "body": r#"msg="a\nb\rc\td\\e\"f" level=error"#,
                    "severityText": "ERROR",
                    "primaryEntityId": "svc-1",
                    "attributes": { "env": "prod" }
                })]),
            )
        }
    });
    let (st_lf, _) = send_json(
        &router,
        Method::GET,
        &format!(
            "/loki/loki/api/v1/query_range?query={}&start=1699999700&end=1700000060",
            pct(r#"{severity="ERROR"} | logfmt | level="error""#)
        ),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_lf, StatusCode::OK);
    let (st_lg, _) = send_json(
        &router,
        Method::GET,
        &format!(
            "/loki/loki/api/v1/query?query={}&time=1700000010",
            pct(r#"sum by (severity, env) (count_over_time({severity="ERROR"}[5m]))"#)
        ),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_lg, StatusCode::OK);

    // Loki invalid query -> 400 + forward direction & limit
    let (st_fwd, _) = send_json(
        &router,
        Method::GET,
        &format!(
            "/loki/loki/api/v1/query_range?query={}&start=1699999700&end=1700000060&direction=forward&limit=5",
            pct(r#"{severity="ERROR"}"#)
        ),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_fwd, StatusCode::OK);
    let (st_bad, _) = send_json(
        &router,
        Method::GET,
        &format!("/loki/loki/api/v1/query?query={}", pct("{unclosed")),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_bad, StatusCode::BAD_REQUEST);

    Ok(())
}

#[tokio::test]
async fn loki_pipeline_stages_all_metric_fns_and_error_branches(
) -> Result<(), Box<dyn std::error::Error>> {
    // 1. LogQL parser error branches (invalid aggs, functions, ranges, pipeline operators, trailing input).
    for bad in [
        r#"{service="api"} trailing"#,
        r#"sum {service="api"}"#,
        r#"topk(notnum, rate({service="api"}[5m]))"#,
        r#"topk(5 rate({service="api"}[5m]))"#,
        r#"sum(rate({service="api"}[5m])"#,
        r#"sum(rate({service="api"}[5m])) trailing"#,
        r#"unknown_fn({service="api"}[5m])"#,
        r#"rate {service="api"}[5m])"#,
        r#"rate({service="api"})"#,
        r#"rate({service="api"}[5m)"#,
        r#"rate({service="api"}[5m]"#,
        r#"rate({service="api"}[5m]) trailing"#,
        r#"{service="api"} | env badop "prod""#,
    ] {
        assert!(parse_logql(bad).is_err(), "expected LogQL error for {bad}");
    }

    // 2. MockClickHouse router exercising slow-path pipeline metric evaluation across all 8 LogMetricFn
    //    variants, line_format, regex label filters, topk/bottomk, timeouts (504), and 400/500 errors.
    let log_rows = ndjson(&[
        json!({
            "time": "2023-11-14T22:13:20.000Z",
            "body": r#"{"latency": 12.5, "route": "/checkout", "ok": true, "nested": {}}"#,
            "severityText": "ERROR",
            "primaryEntityId": "svc-1",
            "attributes": { "env": "prod" }
        }),
        json!({
            "time": "2023-11-14T22:13:25.000Z",
            "body": r#"{"latency": 37.5, "route": "/checkout", "ok": false}"#,
            "severityText": "ERROR",
            "primaryEntityId": "svc-1",
            "attributes": { "env": "prod" }
        }),
    ]);
    let rows_clone = log_rows.clone();
    let mock = MockClickHouse::start(move |_| (200, rows_clone.clone())).await?;
    let router = mock.router()?;
    let hdrs = owner_headers();
    let pct = |s: &str| -> String {
        let mut out = String::with_capacity(s.len());
        for b in s.bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                out.push(char::from(b));
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    };

    // Slow-path pipeline metric queries (all 8 LogMetricFn variants + outer topk + label filter ops + line_format)
    for query in [
        r#"count_over_time({env="prod"} | json | route=~"/check.*" | line_format "{{.route}}" [5m])"#,
        r#"rate({env="prod"} | json | route!~"/health.*" [5m])"#,
        r#"bytes_over_time({env="prod"} | json | route!="/ping" [5m])"#,
        r#"bytes_rate({env="prod"} | json | ok="true" [5m])"#,
        r#"sum_over_time({env="prod"} | json | unwrap latency [5m])"#,
        r#"avg_over_time({env="prod"} | json | unwrap latency [5m])"#,
        r#"min_over_time({env="prod"} | json | unwrap latency [5m])"#,
        r#"max_over_time({env="prod"} | json | unwrap latency [5m])"#,
        r#"topk(2, sum_over_time({env="prod"} | json | unwrap latency [5m]))"#,
    ] {
        let (st_q, body_q) = send_json(
            &router,
            Method::GET,
            &format!(
                "/loki/loki/api/v1/query?query={}&time=1700000010",
                pct(query)
            ),
            &hdrs,
            None,
        )
        .await?;
        assert_eq!(st_q, StatusCode::OK, "query={query}: {body_q}");

        let (st_r, body_r) = send_json(
            &router,
            Method::GET,
            &format!(
                "/loki/loki/api/v1/query_range?query={}&start=1699999980&end=1700000040&step=30s",
                pct(query)
            ),
            &hdrs,
            None,
        )
        .await?;
        assert_eq!(st_r, StatusCode::OK, "range query={query}: {body_r}");
    }

    // Labels, label values, and series bad-timestamp / end<start / bad-match[] validation errors
    for uri in [
        "/loki/loki/api/v1/labels?start=not-a-time",
        "/loki/loki/api/v1/labels?end=not-a-time",
        "/loki/loki/api/v1/labels?start=1700000100&end=1700000000",
        "/loki/loki/api/v1/label/env/values?start=not-a-time",
        "/loki/loki/api/v1/label/env/values?end=not-a-time",
        "/loki/loki/api/v1/label/env/values?start=1700000100&end=1700000000",
        "/loki/loki/api/v1/series?start=not-a-time",
        "/loki/loki/api/v1/series?end=not-a-time",
        "/loki/loki/api/v1/series?start=1700000100&end=1700000000",
    ] {
        let (st, body) = send_json(&router, Method::GET, uri, &hdrs, None).await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{uri}: {body}");
    }

    // Series with invalid match[] & form-encoded POST
    let (st_bad_match, _) = send_json(
        &router,
        Method::GET,
        &format!(
            "/loki/loki/api/v1/series?match[]={}&start=1699999700&end=1700000060",
            pct("rate({env=\"prod\"}[5m])")
        ),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_bad_match, StatusCode::BAD_REQUEST);

    // ClickHouse timeout -> 504 on slow-path metric query, and 500 on non-timeout CH failure
    // (distinct `time` values bypass the cached success at 1700000010).
    mock.set_responder(|_| (500, TIMED_OUT.to_string()));
    let (st_to, _) = send_json(
        &router,
        Method::GET,
        &format!(
            "/loki/loki/api/v1/query?query={}&time=1700000020",
            pct(r#"sum_over_time({env="prod"} | json | unwrap latency [5m])"#)
        ),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_to, StatusCode::GATEWAY_TIMEOUT);

    mock.set_responder(|_| (500, "boom".to_string()));
    for uri in [
        format!(
            "/loki/loki/api/v1/query?query={}&time=1700000030",
            pct(r#"sum_over_time({env="prod"} | json | unwrap latency [5m])"#)
        ),
        "/loki/loki/api/v1/labels?start=1699999700&end=1700000060".to_string(),
        "/loki/loki/api/v1/label/detected_level/values?start=1699999700&end=1700000060".to_string(),
        "/loki/loki/api/v1/label/env/values?start=1699999700&end=1700000060".to_string(),
    ] {
        let (st, _) = send_json(&router, Method::GET, &uri, &hdrs, None).await?;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "{uri}");
    }

    Ok(())
}

#[tokio::test]
async fn prom_http_multi_params_label_values_and_error_branches(
) -> Result<(), Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|raw| {
        if raw.contains("arrayJoin(attributeKeys)") {
            return (
                200,
                ndjson(&[
                    json!({ "label": "scope.attributes" }),
                    json!({ "label": "scope.droppedAttributesCount" }),
                    json!({ "label": "resource.service.name" }),
                    json!({ "label": "resource.service.instance.id" }),
                    json!({ "label": "resource.host.name" }),
                    json!({ "label": "http.status_code" }),
                ]),
            );
        }
        if raw.contains("any(metricPointType) AS pt") {
            return (
                200,
                ndjson(&[
                    json!({ "val": "http.duration", "pt": "Histogram" }),
                    json!({ "val": "rpc.duration", "pt": "ExponentialHistogram" }),
                    json!({ "val": "db.latency", "pt": "Summary" }),
                    json!({ "val": "cpu.usage", "pt": "Gauge" }),
                ]),
            );
        }
        (200, ndjson(&[json!({ "val": "api" })]))
    })
    .await?;
    let router = mock.router()?;
    let hdrs = owner_headers();

    // POST /prometheus/api/v1/labels with JSON array match[] & string match[] & form-encoded body
    let (st_j1, body_j1) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/labels",
        &hdrs,
        Some(json!({
            "match[]": ["up{job=\"api\"}", "http_requests"],
            "start": 1700000000,
            "end": 1700000100,
            "extra": true
        })),
    )
    .await?;
    assert_eq!(st_j1, StatusCode::OK, "{body_j1}");
    let labels_val: Value = serde_json::from_str(&body_j1)?;
    let arr = labels_val["data"].as_array().ok_or("data array")?;
    assert!(arr.iter().any(|v| v == "job"));
    assert!(arr.iter().any(|v| v == "instance"));
    assert!(!arr.iter().any(|v| v == "scope_attributes"));

    let (st_j2, _) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/labels",
        &hdrs,
        Some(json!({ "match": "up" })),
    )
    .await?;
    assert_eq!(st_j2, StatusCode::OK);

    let mut form_hdrs = hdrs.to_vec();
    form_hdrs.push(("content-type", "application/x-www-form-urlencoded"));
    let (st_form, _) = send_raw(
        &router,
        Method::POST,
        "/prometheus/api/v1/labels?match[]=up",
        &form_hdrs,
        "match[]=down&start=1700000000&end=1700000100&flag",
    )
    .await?;
    assert_eq!(st_form, StatusCode::OK);

    // GET /prometheus/api/v1/label/{name}/values for __name__ (all metricPointTypes), job, instance, dotted, plain
    let (st_n, body_n) = send_json(
        &router,
        Method::GET,
        "/prometheus/api/v1/label/__name__/values?start=1700000000&end=1700000100",
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_n, StatusCode::OK, "{body_n}");
    assert!(body_n.contains("http_duration_bucket"));
    assert!(body_n.contains("rpc_duration_count"));
    assert!(body_n.contains("db_latency_sum"));
    assert!(body_n.contains("cpu_usage"));

    for label in ["job", "instance", "http_status_code", "env"] {
        let (st, body) = send_json(
            &router,
            Method::GET,
            &format!("/prometheus/api/v1/label/{label}/values?start=1700000000&end=1700000100"),
            &hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "label={label}: {body}");
    }

    // Bad match[], bad start/end, end < start -> 400
    for uri in [
        "/prometheus/api/v1/label/env/values?match[]=1%2B1",
        "/prometheus/api/v1/label/env/values?start=bad",
        "/prometheus/api/v1/label/env/values?end=bad",
        "/prometheus/api/v1/label/env/values?start=1700000200&end=1700000100",
    ] {
        let (st, _) = send_json(&router, Method::GET, uri, &hdrs, None).await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{uri}");
    }

    // ClickHouse 500 -> 500 on labels & label values
    mock.set_responder(|_| (500, "ch failed".to_string()));
    for uri in [
        "/prometheus/api/v1/labels",
        "/prometheus/api/v1/label/env/values",
    ] {
        let (st, _) = send_json(&router, Method::GET, uri, &hdrs, None).await?;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "{uri}");
    }

    Ok(())
}

#[tokio::test]
async fn r3_t6_06_promql_stale_markers_scalar_matrix_functions_at_subqueries_422_and_cache(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_ch, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = uuid::Uuid::new_v4().to_string();
    let now = Utc::now();
    // Exact minute alignment in the past so historical queries stay deterministic.
    let base_secs = (now.timestamp() / 60) * 60 - 600;
    let keep_ret = (now + chrono::Duration::days(30))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();

    let fmt_ch = |secs: i64| -> Result<String, Box<dyn std::error::Error>> {
        Ok(Utc
            .timestamp_opt(secs, 0)
            .single()
            .ok_or("timestamp")?
            .format("%Y-%m-%d %H:%M:%S")
            .to_string())
    };
    let t0 = fmt_ch(base_secs)?;
    let t1 = fmt_ch(base_secs + 60)?;
    let t2 = fmt_ch(base_secs + 120)?;
    let t_stale = fmt_ch(base_secs + 150)?;

    // Seed two series:
    // - `pod-10`: samples at t0=10, t1=20, t2=30, THEN OTLP FLAG_NO_RECORDED_VALUE stale marker (`value = NULL`) at t_stale (+150s)!
    // - `pod-2`:  samples at t0=1, t1=2, t2=3 (stays alive, no stale marker).
    ch_client
        .execute(&format!(
            "INSERT INTO `{}`.MetricItemV3 \
             (projectId, primaryEntityId, name, time, timeUnixNano, metricPointType, value, attributes, attributeKeys, retentionDate) VALUES \
             ('{project_id}', 'svc-a', 'app_latency_ms', '{t0}', {}000000000, 'Gauge', 10.0, {{'instance': 'pod-10', 'env': 'prod'}}, ['instance', 'env'], '{keep_ret}'), \
             ('{project_id}', 'svc-a', 'app_latency_ms', '{t1}', {}000000000, 'Gauge', 20.0, {{'instance': 'pod-10', 'env': 'prod'}}, ['instance', 'env'], '{keep_ret}'), \
             ('{project_id}', 'svc-a', 'app_latency_ms', '{t2}', {}000000000, 'Gauge', 30.0, {{'instance': 'pod-10', 'env': 'prod'}}, ['instance', 'env'], '{keep_ret}'), \
             ('{project_id}', 'svc-a', 'app_latency_ms', '{t_stale}', {}000000000, 'Gauge', NULL, {{'instance': 'pod-10', 'env': 'prod'}}, ['instance', 'env'], '{keep_ret}'), \
             ('{project_id}', 'svc-a', 'app_latency_ms', '{t0}', {}000000000, 'Gauge', 1.0, {{'instance': 'pod-2', 'env': 'prod'}}, ['instance', 'env'], '{keep_ret}'), \
             ('{project_id}', 'svc-a', 'app_latency_ms', '{t1}', {}000000000, 'Gauge', 2.0, {{'instance': 'pod-2', 'env': 'prod'}}, ['instance', 'env'], '{keep_ret}'), \
             ('{project_id}', 'svc-a', 'app_latency_ms', '{t2}', {}000000000, 'Gauge', 3.0, {{'instance': 'pod-2', 'env': 'prod'}}, ['instance', 'env'], '{keep_ret}')",
            ch_client.database(),
            base_secs,
            base_secs + 60,
            base_secs + 120,
            base_secs + 150,
            base_secs,
            base_secs + 60,
            base_secs + 120,
        ))
        .await?;

    let state = Arc::new(ou_analytics_api::AnalyticsApiState::new(
        ch_client.clone(),
        Arc::new(common::HeaderCallers),
    ));
    let router = ou_analytics_api::analytics_router(state);
    let hdrs = [
        ("tenantid", project_id.as_str()),
        ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
        ("x-ou-permissions", "ProjectOwner"),
    ];

    // 1. OTLP stale marker (`#11647`): at t2+60s (after t_stale=+150s), pod-10 MUST be absent
    //    (not stale-ghosted for 5 minutes!), while pod-2 remains visible!
    let (st_stale, body_stale) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query",
        &hdrs,
        Some(json!({ "query": "app_latency_ms", "time": (base_secs + 180).to_string() })),
    )
    .await?;
    assert_eq!(st_stale, StatusCode::OK, "stale query: {body_stale}");
    let v_stale: Value = serde_json::from_str(&body_stale)?;
    assert_eq!(v_stale["data"]["resultType"], json!("vector"));
    let res_stale = v_stale["data"]["result"].as_array().ok_or("stale arr")?;
    assert_eq!(
        res_stale.len(),
        1,
        "pod-10 must be suppressed by NULL stale marker: {body_stale}"
    );
    assert_eq!(res_stale[0]["metric"]["instance"], json!("pod-2"));

    // Before the stale marker (at t2=+120s), BOTH series are live!
    let (st_live, body_live) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query",
        &hdrs,
        Some(json!({ "query": "app_latency_ms", "time": (base_secs + 120).to_string() })),
    )
    .await?;
    assert_eq!(st_live, StatusCode::OK, "live query: {body_live}");
    let v_live: Value = serde_json::from_str(&body_live)?;
    assert_eq!(v_live["data"]["result"].as_array().map(Vec::len), Some(2));

    // 2. Scalar resultType on `/prometheus/api/v1/query` (`1 + 1` and `pi()`)
    let (st_sc, body_sc) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query",
        &hdrs,
        Some(json!({ "query": "1 + 1", "time": (base_secs + 120).to_string() })),
    )
    .await?;
    assert_eq!(st_sc, StatusCode::OK, "scalar: {body_sc}");
    let v_sc: Value = serde_json::from_str(&body_sc)?;
    assert_eq!(v_sc["data"]["resultType"], json!("scalar"));
    assert_eq!(v_sc["data"]["result"][1], json!("2"));

    // 3. Matrix resultType on `/prometheus/api/v1/query` (`app_latency_ms[5m]`) preserves ALL 3 samples!
    let (st_mat, body_mat) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query",
        &hdrs,
        Some(json!({ "query": "app_latency_ms[5m]", "time": (base_secs + 120).to_string() })),
    )
    .await?;
    assert_eq!(st_mat, StatusCode::OK, "matrix: {body_mat}");
    let v_mat: Value = serde_json::from_str(&body_mat)?;
    assert_eq!(v_mat["data"]["resultType"], json!("matrix"));
    let pod10 = v_mat["data"]["result"]
        .as_array()
        .and_then(|arr| arr.iter().find(|s| s["metric"]["instance"] == "pod-10"))
        .ok_or("pod-10 matrix")?;
    assert_eq!(
        pod10["values"].as_array().map(Vec::len),
        Some(3),
        "all 3 samples must be returned in matrix: {body_mat}"
    );

    // 4. vector(time()), trig/deg/rad/day_of_year/days_in_month, mad_over_time, present_over_time,
    //    holt_winters, double_exponential_smoothing, sort_by_label (natsort: pod-2 before pod-10!),
    //    `@ <timestamp>`, `@ start()`, subqueries `[3m:1m]`, negative `offset -1m`.
    for (expr, expected_check) in [
        ("vector(time())", "vector"),
        ("sin(vector(pi() / 2))", "vector"),
        ("deg(rad(vector(90)))", "vector"),
        ("day_of_year()", "vector"),
        ("days_in_month()", "vector"),
        ("mad_over_time(app_latency_ms[5m])", "vector"),
        ("present_over_time(app_latency_ms[5m])", "vector"),
        ("holt_winters(app_latency_ms[5m], 0.5, 0.5)", "vector"),
        (
            "double_exponential_smoothing(app_latency_ms[5m], 0.5, 0.5)",
            "vector",
        ),
        ("max_over_time((app_latency_ms * 2)[3m:1m])", "vector"),
        (&format!("app_latency_ms @ {}", base_secs + 60), "vector"),
        ("app_latency_ms offset -1m", "vector"),
    ] {
        let eval_t = if expr.contains("offset -1m") {
            base_secs
        } else {
            base_secs + 120
        };
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/prometheus/api/v1/query",
            &hdrs,
            Some(json!({ "query": expr, "time": eval_t.to_string() })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "expr `{expr}` failed: {body}");
        let v: Value = serde_json::from_str(&body)?;
        assert_eq!(
            v["data"]["resultType"],
            json!(expected_check),
            "{expr}: {body}"
        );
        assert!(
            !v["data"]["result"].as_array().is_none_or(Vec::is_empty),
            "expr `{expr}` returned empty: {body}"
        );
    }

    // sort_by_label natural order puts pod-2 before pod-10!
    let (st_sort, body_sort) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query",
        &hdrs,
        Some(json!({
            "query": r#"sort_by_label(app_latency_ms, "instance")"#,
            "time": (base_secs + 120).to_string()
        })),
    )
    .await?;
    assert_eq!(st_sort, StatusCode::OK, "sort_by_label: {body_sort}");
    let v_sort: Value = serde_json::from_str(&body_sort)?;
    assert_eq!(
        v_sort["data"]["result"][0]["metric"]["instance"],
        json!("pod-2")
    );
    assert_eq!(
        v_sort["data"]["result"][1]["metric"]["instance"],
        json!("pod-10")
    );

    // 5. Execution errors return HTTP 422 (`errorType: "execution"`)!
    for exec_err_q in [
        "holt_winters(app_latency_ms[5m], 1.5, 0.5)",
        "double_exponential_smoothing(app_latency_ms[5m], 0.5, 0)",
        r#"label_replace(app_latency_ms, "dst", "$1", "instance", "[unclosed")"#,
        "app_latency_ms / on (env) app_latency_ms",
    ] {
        let (st_422, body_422) = send_json(
            &router,
            Method::POST,
            "/prometheus/api/v1/query",
            &hdrs,
            Some(json!({ "query": exec_err_q, "time": (base_secs + 120).to_string() })),
        )
        .await?;
        assert_eq!(
            st_422,
            StatusCode::UNPROCESSABLE_ENTITY,
            "expected 422 execution error for `{exec_err_q}`: {body_422}"
        );
        let v_422: Value = serde_json::from_str(&body_422)?;
        assert_eq!(v_422["errorType"], json!("execution"), "{body_422}");
    }

    // 6. CompatibleQueryAnswerCache serves repeat `/query_range` hits from cache without
    //    re-querying ClickHouse!
    let mock_cache = MockClickHouse::start(|_| {
        (
            200,
            ndjson(&[json!({
                "name": "cached_metric",
                "time": "2026-05-01 10:00:00",
                "value": 7.0,
                "attributes": { "job": "api" }
            })]),
        )
    })
    .await?;
    let cache_router = mock_cache.router()?;
    let range_payload = json!({
        "query": "cached_metric",
        "start": "2026-05-01T10:00:00Z",
        "end": "2026-05-01T10:01:00Z",
        "step": "60s"
    });
    let (st_c1, b_c1) = send_json(
        &cache_router,
        Method::POST,
        "/prometheus/api/v1/query_range",
        &owner_headers(),
        Some(range_payload.clone()),
    )
    .await?;
    assert_eq!(st_c1, StatusCode::OK, "{b_c1}");
    let after_first = mock_cache.request_count();
    assert_eq!(after_first, 1);

    let (st_c2, b_c2) = send_json(
        &cache_router,
        Method::POST,
        "/prometheus/api/v1/query_range",
        &owner_headers(),
        Some(range_payload),
    )
    .await?;
    assert_eq!(st_c2, StatusCode::OK, "{b_c2}");
    assert_eq!(b_c1, b_c2);
    assert_eq!(
        mock_cache.request_count(),
        after_first,
        "second identical query_range must hit CompatibleQueryAnswerCache without querying ClickHouse"
    );

    Ok(())
}

#[tokio::test]
async fn r3_t6_05_loki_otel_labels_detected_level_instant_logs_multi_match_and_full_logql(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_ch, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = uuid::Uuid::new_v4().to_string();
    let now = Utc::now();
    let base_secs = (now.timestamp() / 60) * 60 - 120;
    let keep_ret = (now + chrono::Duration::days(30))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();

    let fmt_ch = |secs: i64| -> Result<String, Box<dyn std::error::Error>> {
        Ok(Utc
            .timestamp_opt(secs, 0)
            .single()
            .ok_or("ts")?
            .format("%Y-%m-%d %H:%M:%S")
            .to_string())
    };
    let t0 = fmt_ch(base_secs)?;
    let t1 = fmt_ch(base_secs + 10)?;
    let t2 = fmt_ch(base_secs + 20)?;
    let t3 = fmt_ch(base_secs + 30)?;

    // Seed OTel logs with dotted `resource.service.name`, `http.method`, `severityText="WARNING"` + `severityNumber=13`,
    // ANSI color escape sequences, JSON duration/bytes fields, and a malformed line to test `| __error__=""`.
    let body_warn_err = "\x1b[31m{\"msg\":\"err timeout\",\"took\":\"1.2s\",\"size\":\"2KiB\",\"status\":503,\"debug\":\"secret\"}\x1b[0m";
    let body_ok = "{\"msg\":\"ok done\",\"took\":\"200ms\",\"size\":\"512B\",\"status\":200}";
    let body_bad_json = "fatal unparseable line";

    ch_client
        .execute(&format!(
            "INSERT INTO `{}`.LogItemV3 \
             (projectId, primaryEntityId, time, timeUnixNano, severityText, severityNumber, body, attributes, attributeKeys, retentionDate) VALUES \
             ('{project_id}', 'svc-checkout', '{t0}', {}000000000, 'WARNING', 13, '{}', {{'resource.service.name': 'checkout', 'http.method': 'POST'}}, ['resource.service.name', 'http.method'], '{keep_ret}'), \
             ('{project_id}', 'svc-checkout', '{t1}', {}000000000, 'INFO', 9, '{}', {{'resource.service.name': 'checkout', 'http.method': 'GET'}}, ['resource.service.name', 'http.method'], '{keep_ret}'), \
             ('{project_id}', 'svc-checkout', '{t2}', {}000000000, 'ERROR', 17, '{}', {{'resource.service.name': 'checkout', 'http.method': 'POST'}}, ['resource.service.name', 'http.method'], '{keep_ret}'), \
             ('{project_id}', 'svc-payments', '{t3}', {}000000000, 'CRITICAL', 0, 'fatal payment down', {{'resource.service.name': 'payments', 'http.method': 'POST'}}, ['resource.service.name', 'http.method'], '{keep_ret}')",
            ch_client.database(),
            base_secs,
            body_warn_err.replace('\'', "\\'"),
            base_secs + 10,
            body_ok.replace('\'', "\\'"),
            base_secs + 20,
            body_bad_json,
            base_secs + 30,
        ))
        .await?;

    let state = Arc::new(ou_analytics_api::AnalyticsApiState::new(
        ch_client.clone(),
        Arc::new(common::HeaderCallers),
    ));
    let router = ou_analytics_api::analytics_router(state);
    let hdrs = [
        ("tenantid", project_id.as_str()),
        ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
        ("x-ou-permissions", "ProjectOwner"),
    ];
    let end_s = base_secs + 60;

    // 1. `/labels` returns sanitized OTel label names (`service_name`, `http_method`, `detected_level`)!
    let (st_lbl, body_lbl) = send_json(
        &router,
        Method::GET,
        &format!("/loki/loki/api/v1/labels?end={end_s}&since=1h"),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_lbl, StatusCode::OK, "loki labels: {body_lbl}");
    let lbls = serde_json::from_str::<Value>(&body_lbl)?["data"]
        .as_array()
        .cloned()
        .ok_or("labels array")?;
    assert!(lbls.contains(&json!("service_name")), "{body_lbl}");
    assert!(lbls.contains(&json!("http_method")), "{body_lbl}");
    assert!(lbls.contains(&json!("detected_level")), "{body_lbl}");
    assert!(
        !lbls.contains(&json!("resource.service.name")),
        "raw dotted OTel keys must be sanitized: {body_lbl}"
    );

    // 2. `/label/service_name/values` and `/label/detected_level/values` resolve sanitized OTel + normalized levels!
    let (st_sv, body_sv) = send_json(
        &router,
        Method::GET,
        &format!("/loki/loki/api/v1/label/service_name/values?end={end_s}&since=1h"),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_sv, StatusCode::OK, "service_name values: {body_sv}");
    assert_eq!(
        serde_json::from_str::<Value>(&body_sv)?["data"],
        json!(["checkout", "payments"])
    );

    let (st_lv, body_lv) = send_json(
        &router,
        Method::GET,
        &format!("/loki/loki/api/v1/label/detected_level/values?end={end_s}&since=1h"),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_lv, StatusCode::OK, "detected_level values: {body_lv}");
    let levels = serde_json::from_str::<Value>(&body_lv)?["data"]
        .as_array()
        .cloned()
        .ok_or("levels array")?;
    assert!(levels.contains(&json!("warn")), "{body_lv}");
    assert!(levels.contains(&json!("error")), "{body_lv}");
    assert!(levels.contains(&json!("critical")), "{body_lv}");

    // 3. Instant log query on `/loki/loki/api/v1/query` AND `/query_range` with `{service_name="checkout", detected_level=~"warn|error"}` + `since=1h`!
    for (uri, payload) in [
        (
            "/loki/loki/api/v1/query",
            json!({
                "query": r#"{service_name="checkout", detected_level=~"warn|error"}"#,
                "time": end_s.to_string(),
                "since": "1h",
                "limit": 10,
                "direction": "forward"
            }),
        ),
        (
            "/loki/loki/api/v1/query_range",
            json!({
                "query": r#"{service_name="checkout", detected_level=~"warn|error"}"#,
                "end": end_s.to_string(),
                "since": "1h",
                "limit": 10,
                "direction": "forward"
            }),
        ),
    ] {
        let (st, body) = send_json(&router, Method::POST, uri, &hdrs, Some(payload)).await?;
        assert_eq!(st, StatusCode::OK, "{uri}: {body}");
        let v: Value = serde_json::from_str(&body)?;
        assert_eq!(v["data"]["resultType"], json!("streams"), "{uri}: {body}");
        let streams = v["data"]["result"].as_array().ok_or("streams")?;
        assert_eq!(streams.len(), 2, "expected warn and error streams: {body}");
        assert!(streams
            .iter()
            .all(|s| s["stream"]["service_name"] == json!("checkout")));
    }

    // 4. Repeated `match[]` on `/series` via MultiParams returns BOTH checkout and payments!
    let (st_ser, body_ser) = send_json(
        &router,
        Method::GET,
        &format!(
            "/loki/loki/api/v1/series?match%5B%5D=%7Bservice_name%3D%22checkout%22%2Cdetected_level%3D%22warn%22%7D&match%5B%5D=%7Bservice_name%3D%22payments%22%7D&end={end_s}&since=1h"
        ),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_ser, StatusCode::OK, "series multi match[]: {body_ser}");
    let ser_arr = serde_json::from_str::<Value>(&body_ser)?["data"]
        .as_array()
        .cloned()
        .ok_or("series arr")?;
    assert_eq!(
        ser_arr.len(),
        2,
        "both match[] selectors must match: {body_ser}"
    );

    // 5. `or`-joined line filters + `| decolorize` + `| json` + typed duration/bytes/numeric label filters + `| drop` / `| keep`!
    let (st_pipe, body_pipe) = send_json(
        &router,
        Method::POST,
        "/loki/loki/api/v1/query_range",
        &hdrs,
        Some(json!({
            "query": r#"{service_name="checkout"} |= "err" or "fatal" | decolorize | json | __error__="" | took > 500ms and size >= 1KiB and status >= 500 | drop debug | keep service_name, status"#,
            "end": end_s.to_string(),
            "since": "1h"
        })),
    )
    .await?;
    assert_eq!(st_pipe, StatusCode::OK, "rich pipeline: {body_pipe}");
    let v_pipe: Value = serde_json::from_str(&body_pipe)?;
    let p_streams = v_pipe["data"]["result"].as_array().ok_or("pipe streams")?;
    assert_eq!(p_streams.len(), 1, "{body_pipe}");
    assert_eq!(
        p_streams[0]["stream"],
        json!({"service_name": "checkout", "status": "503"})
    );
    let line_text = p_streams[0]["values"][0][1].as_str().unwrap_or("");
    assert!(
        !line_text.contains('\x1b'),
        "decolorize must strip ANSI: {line_text:?}"
    );

    // 6. Binary metric expression: error ratio `sum(rate({service_name="checkout"} |= "err" [5m])) / sum(rate({service_name="checkout"}[5m]))` == 1/3!
    let (st_ratio, body_ratio) = send_json(
        &router,
        Method::POST,
        "/loki/loki/api/v1/query",
        &hdrs,
        Some(json!({
            "query": r#"sum(rate({service_name="checkout"} |= "err" [5m])) / sum(rate({service_name="checkout"}[5m]))"#,
            "time": end_s.to_string()
        })),
    )
    .await?;
    assert_eq!(st_ratio, StatusCode::OK, "binary metric expr: {body_ratio}");
    let v_ratio: Value = serde_json::from_str(&body_ratio)?;
    let ratio_val: f64 = v_ratio["data"]["result"][0]["value"][1]
        .as_str()
        .ok_or("ratio str")?
        .parse()?;
    assert!(
        (ratio_val - (1.0 / 3.0)).abs() < 1e-6,
        "expected 1/3 error ratio, got {ratio_val}: {body_ratio}"
    );

    // 7. Nested aggregation, `offset`, all 6 newly added range aggregations, and `| unwrap duration/bytes` + `| __error__=""`!
    for q in [
        r#"sum by (service_name) (avg by (service_name, detected_level) (count_over_time({service_name="checkout"}[5m])))"#,
        r#"absent_over_time({service_name="nonexistent"}[5m])"#,
        r#"first_over_time({service_name="checkout"} | decolorize | json | unwrap duration(took) | __error__="" [5m])"#,
        r#"last_over_time({service_name="checkout"} | decolorize | json | unwrap bytes(size) | __error__="" [5m])"#,
        r#"stddev_over_time({service_name="checkout"} | decolorize | json | unwrap duration(took) | __error__="" [5m])"#,
        r#"stdvar_over_time({service_name="checkout"} | decolorize | json | unwrap duration(took) | __error__="" [5m])"#,
        r#"quantile_over_time(0.5, {service_name="checkout"} | decolorize | json | unwrap duration(took) | __error__="" [5m])"#,
        r#"count_over_time({service_name="checkout"}[5m] offset 0s)"#,
    ] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            "/loki/loki/api/v1/query",
            &hdrs,
            Some(json!({ "query": q, "time": end_s.to_string() })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "loki metric `{q}` failed: {body}");
        let v: Value = serde_json::from_str(&body)?;
        assert!(
            !v["data"]["result"].as_array().is_none_or(Vec::is_empty),
            "expected non-empty result for `{q}`: {body}"
        );
    }

    Ok(())
}

/// `A4-T4-12` & `A4-T4-13`:
/// - PromQL selectors and `/label/{name}/values` match OTel attribute keys with mixed `.`/`_`/`-`
/// - OTLP `Summary` points expose `{quantile="<q>"}` series (with stale-marker suppression)
/// - Short OTLP `Histogram` points (`bucketCounts.len() <= explicitBounds.len()`) synthesize `+Inf`
#[tokio::test]
async fn a4_t4_12_and_a4_t4_13_promql_mixed_attr_keys_summary_quantiles_and_short_histogram_inf(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_ch_db, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = uuid::Uuid::new_v4().to_string();
    let keep_ret = (Utc::now() + chrono::Duration::days(30))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let base_secs = (Utc::now().timestamp() / 60) * 60 - 600;
    let fmt_ch = |secs: i64| -> Result<String, Box<dyn std::error::Error>> {
        Ok(Utc
            .timestamp_opt(secs, 0)
            .single()
            .ok_or("timestamp")?
            .format("%Y-%m-%d %H:%M:%S")
            .to_string())
    };
    let t0 = fmt_ch(base_secs)?;
    let t1 = fmt_ch(base_secs + 60)?;
    let t2 = fmt_ch(base_secs + 120)?;

    // 1. Seed mixed `.`/`-`/`_` OTel attribute keys (`http.request-method_v2`, `service-name.env`)
    // 2. Seed OTLP Summary metric with quantiles [0.5, 0.99] at t0/t1 and a NULL stale marker at t2
    // 3. Seed short OTLP Histogram (`explicitBounds=[10, 50]`, `bucketCounts=[2, 3]` with no +Inf bucket!)
    ch_client
        .execute(&format!(
            "INSERT INTO `{}`.MetricItemV3 \
             (projectId, primaryEntityId, name, time, timeUnixNano, metricPointType, value, count, sum, explicitBounds, bucketCounts, summaryQuantiles, summaryValues, attributes, attributeKeys, retentionDate) VALUES \
             ('{project_id}', 'svc-a', 'http_mixed_attr', '{t1}', {}000000000, 'Gauge', 42.0, NULL, NULL, [], [], [], [], {{'http.request-method_v2': 'GET', 'service-name.env': 'prod-us'}}, ['http.request-method_v2', 'service-name.env'], '{keep_ret}'), \
             ('{project_id}', 'svc-a', 'http_mixed_attr', '{t1}', {}000000000, 'Gauge', 99.0, NULL, NULL, [], [], [], [], {{'http.request-method_v2': 'POST', 'service-name.env': 'staging-eu'}}, ['http.request-method_v2', 'service-name.env'], '{keep_ret}'), \
             ('{project_id}', 'svc-a', 'rpc_summary_ms', '{t1}', {}000000000, 'Summary', NULL, 10, 500.0, [], [], [0.5, 0.99], [12.5, 95.0], {{'rpc.service': 'orders'}}, ['rpc.service'], '{keep_ret}'), \
             ('{project_id}', 'svc-a', 'rpc_summary_ms', '{t2}', {}000000000, 'Summary', NULL, NULL, NULL, [], [], [], [], {{'rpc.service': 'orders'}}, ['rpc.service'], '{keep_ret}'), \
             ('{project_id}', 'svc-a', 'short_hist_ms', '{t0}', {}000000000, 'Histogram', NULL, 7, 120.0, [10.0, 50.0], [2, 3], [], [], {{'route': '/pay'}}, ['route'], '{keep_ret}'), \
             ('{project_id}', 'svc-a', 'short_hist_nocount_ms', '{t0}', {}000000000, 'Histogram', NULL, NULL, 90.0, [10.0, 50.0], [2, 3], [], [], {{'route': '/cart'}}, ['route'], '{keep_ret}')",
            ch_client.database(),
            base_secs + 60,
            base_secs + 60,
            base_secs + 60,
            base_secs + 120,
            base_secs,
            base_secs,
        ))
        .await?;

    let state = Arc::new(ou_analytics_api::AnalyticsApiState::new(
        ch_client.clone(),
        Arc::new(common::HeaderCallers),
    ));
    let router = ou_analytics_api::analytics_router(state);
    let hdrs = [
        ("tenantid", project_id.as_str()),
        ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
        ("x-ou-permissions", "ProjectOwner"),
    ];

    // A4-T4-12a: PromQL selector matches mixed `.`/`-`/`_` OTel attribute keys.
    let (st_eq, body_eq) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query",
        &hdrs,
        Some(json!({
            "query": r#"http_mixed_attr{http_request_method_v2="GET", service_name_env=~"prod.*"}"#,
            "time": (base_secs + 60).to_string()
        })),
    )
    .await?;
    assert_eq!(st_eq, StatusCode::OK, "mixed attr selector: {body_eq}");
    let v_eq: Value = serde_json::from_str(&body_eq)?;
    let res_eq = v_eq["data"]["result"].as_array().ok_or("eq arr")?;
    assert_eq!(res_eq.len(), 1, "expected 1 matching series: {body_eq}");
    assert_eq!(res_eq[0]["value"][1], json!("42"));

    // A4-T4-12b: Negative matcher `!=` excludes matching mixed-separator key.
    let (st_neq, body_neq) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query",
        &hdrs,
        Some(json!({
            "query": r#"http_mixed_attr{http_request_method_v2!="GET"}"#,
            "time": (base_secs + 60).to_string()
        })),
    )
    .await?;
    assert_eq!(st_neq, StatusCode::OK, "mixed attr !=: {body_neq}");
    let v_neq: Value = serde_json::from_str(&body_neq)?;
    let res_neq = v_neq["data"]["result"].as_array().ok_or("neq arr")?;
    assert_eq!(res_neq.len(), 1, "expected POST series only: {body_neq}");
    assert_eq!(res_neq[0]["value"][1], json!("99"));

    // A4-T4-12c: `/prometheus/api/v1/label/http_request_method_v2/values` returns ["GET", "POST"].
    let (st_lv, body_lv) = send_json(
        &router,
        Method::GET,
        &format!(
            "/prometheus/api/v1/label/http_request_method_v2/values?start={}&end={}",
            base_secs - 60,
            base_secs + 300
        ),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_lv, StatusCode::OK, "label values: {body_lv}");
    let v_lv: Value = serde_json::from_str(&body_lv)?;
    let vals: Vec<&str> = v_lv["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        vals.contains(&"GET") && vals.contains(&"POST"),
        "expected GET and POST for mixed-separator label name: {body_lv}"
    );

    // A4-T4-13a: Summary quantiles exposed as `{quantile="0.5"}` and `{quantile="0.99"}` at t1!
    let (st_sum, body_sum) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query",
        &hdrs,
        Some(json!({
            "query": "rpc_summary_ms",
            "time": (base_secs + 60).to_string()
        })),
    )
    .await?;
    assert_eq!(st_sum, StatusCode::OK, "summary query: {body_sum}");
    let v_sum: Value = serde_json::from_str(&body_sum)?;
    let res_sum = v_sum["data"]["result"].as_array().ok_or("sum arr")?;
    assert_eq!(res_sum.len(), 2, "expected 2 quantile series: {body_sum}");
    let q50 = res_sum
        .iter()
        .find(|s| s["metric"]["quantile"] == "0.5")
        .ok_or("q50")?;
    let q99 = res_sum
        .iter()
        .find(|s| s["metric"]["quantile"] == "0.99")
        .ok_or("q99")?;
    assert_eq!(q50["value"][1], json!("12.5"));
    assert_eq!(q99["value"][1], json!("95"));

    // Filtering by `{quantile="0.99"}` returns only the 0.99 quantile series.
    let (st_qf, body_qf) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query",
        &hdrs,
        Some(json!({
            "query": r#"rpc_summary_ms{quantile="0.99"}"#,
            "time": (base_secs + 60).to_string()
        })),
    )
    .await?;
    assert_eq!(st_qf, StatusCode::OK, "summary quantile filter: {body_qf}");
    let v_qf: Value = serde_json::from_str(&body_qf)?;
    let res_qf = v_qf["data"]["result"].as_array().ok_or("qf arr")?;
    assert_eq!(res_qf.len(), 1, "expected only q99: {body_qf}");
    assert_eq!(res_qf[0]["value"][1], json!("95"));

    // After the stale Summary marker at t2 (+120s), the Summary quantile series are suppressed.
    let (st_sstale, body_sstale) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query",
        &hdrs,
        Some(json!({
            "query": "rpc_summary_ms",
            "time": (base_secs + 150).to_string()
        })),
    )
    .await?;
    assert_eq!(st_sstale, StatusCode::OK, "summary stale: {body_sstale}");
    let v_sstale: Value = serde_json::from_str(&body_sstale)?;
    assert_eq!(
        v_sstale["data"]["result"].as_array().map(Vec::len),
        Some(0),
        "stale Summary marker must suppress quantile series: {body_sstale}"
    );

    // A4-T4-13b: Short OTLP Histogram (`bucketCounts.len() == explicitBounds.len()`) synthesizes `+Inf`!
    let (st_hb, body_hb) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query",
        &hdrs,
        Some(json!({
            "query": r#"short_hist_ms_bucket{le="+Inf"}"#,
            "time": base_secs.to_string()
        })),
    )
    .await?;
    assert_eq!(st_hb, StatusCode::OK, "short hist +Inf: {body_hb}");
    let v_hb: Value = serde_json::from_str(&body_hb)?;
    let res_hb = v_hb["data"]["result"].as_array().ok_or("hb arr")?;
    assert_eq!(res_hb.len(), 1, "must synthesize +Inf bucket: {body_hb}");
    assert_eq!(
        res_hb[0]["value"][1],
        json!("7"),
        "+Inf must use total count (7) when present: {body_hb}"
    );

    // Short OTLP Histogram with NULL `count` synthesizes `+Inf` from cumulative bucket sum (2 + 3 = 5).
    let (st_hb2, body_hb2) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query",
        &hdrs,
        Some(json!({
            "query": r#"short_hist_nocount_ms_bucket{le="+Inf"}"#,
            "time": base_secs.to_string()
        })),
    )
    .await?;
    assert_eq!(
        st_hb2,
        StatusCode::OK,
        "short hist nocount +Inf: {body_hb2}"
    );
    let v_hb2: Value = serde_json::from_str(&body_hb2)?;
    let res_hb2 = v_hb2["data"]["result"].as_array().ok_or("hb2 arr")?;
    assert_eq!(
        res_hb2.len(),
        1,
        "must synthesize +Inf from cumulative: {body_hb2}"
    );
    assert_eq!(res_hb2[0]["value"][1], json!("5"));

    // `histogram_quantile(0.5, short_hist_ms_bucket)` succeeds (needs `+Inf` bucket).
    let (st_hq, body_hq) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query",
        &hdrs,
        Some(json!({
            "query": "histogram_quantile(0.5, short_hist_ms_bucket)",
            "time": base_secs.to_string()
        })),
    )
    .await?;
    assert_eq!(st_hq, StatusCode::OK, "histogram_quantile: {body_hq}");
    let v_hq: Value = serde_json::from_str(&body_hq)?;
    assert_eq!(
        v_hq["data"]["result"].as_array().map(Vec::len),
        Some(1),
        "histogram_quantile must succeed with synthesized +Inf: {body_hq}"
    );

    Ok(())
}

/// Regression test for Audit 5 PromQL & LogQL findings against live PG + ClickHouse:
/// - A5-T4-06 (#16850): lowercase metric names, regex `__name__` resolution via PG `MetricType`
///   catalog + canonical suffixes + `MutableMetricItem`, never pushing `le` to ClickHouse.
/// - A5-T4-07 (#16851): `/api/v1/metadata` keyed by Prometheus family names; `/api/v1/labels`
///   and `/api/v1/label/{name}/values` support `MutableMetricItem` and `match[]` synthesized
///   `le`/`quantile` labels.
/// - A5-T4-08 (#16852): `topk` and `bottomk` sort `NaN` values last.
/// - A5-T4-09 (#16853): LogQL `level`/`detected_level` matchers never coerce unrecognized values
///   to `"unknown"`.
#[tokio::test]
async fn a5_t4_06_07_08_09_promql_and_logql_live_parity() -> Result<(), Box<dyn std::error::Error>>
{
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch_client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = uuid::Uuid::new_v4().to_string();

    let mut conn = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1::uuid, NOW(), NOW(), 1, 'A5 PromQL Parity', $2)"#,
    )
    .bind(&project_id)
    .bind(format!("a5-prom-{}", &project_id[..8]))
    .execute(&mut *conn)
    .await?;
    for (name, desc, unit, is_mono) in [
        ("http.server.request.duration", "Request duration", "s", false),
        ("http.requests", "HTTP request count", "", true),
        ("jvm_gc_memoryallocatedbytes", "GC memory", "By", true),
        ("rpc.summary", "RPC latency summary", "s", false),
        ("oneuptime.incident.mtta", "Incident MTTA", "s", false),
    ] {
        sqlx::query(
            r#"INSERT INTO "MetricType" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "description", "unit", "isMonotonic")
               VALUES ($1::uuid, NOW(), NOW(), 1, $2::uuid, $3, $4, $5, $6)"#,
        )
        .bind(uuid::Uuid::new_v4())
        .bind(&project_id)
        .bind(name)
        .bind(desc)
        .bind(unit)
        .bind(is_mono)
        .execute(&mut *conn)
        .await?;
    }
    sqlx::query("RESET session_replication_role")
        .execute(&mut *conn)
        .await?;

    let keep_ret = (Utc::now() + chrono::Duration::days(30))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let base_secs = (Utc::now().timestamp() / 60) * 60 - 600;
    let t0 = Utc
        .timestamp_opt(base_secs, 0)
        .single()
        .ok_or("t0")?
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();

    // Seed MetricItemV3 rows:
    // - native OTLP Histogram (`http.server.request.duration`) with bounds [0.1, 0.5]
    // - counter (`http.requests`) and lowercased mixed-case metric (`jvm_gc_memoryallocatedbytes`)
    // - OTLP Summary (`rpc.summary`) with quantiles [0.5, 0.99]
    // - 3 gauge series (`nan_rank_metric`) where s_nan has value 0 (we'll evaluate `0 / val` -> NaN for 0!)
    ch_client
        .execute(&format!(
            "INSERT INTO `{}`.MetricItemV3 \
             (projectId, primaryEntityId, name, time, timeUnixNano, metricPointType, isMonotonic, value, count, sum, explicitBounds, bucketCounts, summaryQuantiles, summaryValues, attributes, attributeKeys, retentionDate) VALUES \
             ('{project_id}', 'svc-1', 'http.server.request.duration', '{t0}', {base_secs}000000000, 'Histogram', false, NULL, 10, 4.5, [0.1, 0.5], [2, 5, 3], [], [], {{'resource.service.name': 'api'}}, ['resource.service.name'], '{keep_ret}'), \
             ('{project_id}', 'svc-1', 'http.requests', '{t0}', {base_secs}000000000, 'Sum', true, 123.0, NULL, NULL, [], [], [], [], {{'resource.service.name': 'api'}}, ['resource.service.name'], '{keep_ret}'), \
             ('{project_id}', 'svc-1', 'jvm_gc_memoryallocatedbytes', '{t0}', {base_secs}000000000, 'Sum', true, 512.0, NULL, NULL, [], [], [], [], {{'resource.service.name': 'jvm'}}, ['resource.service.name'], '{keep_ret}'), \
             ('{project_id}', 'svc-1', 'rpc.summary', '{t0}', {base_secs}000000000, 'Summary', false, NULL, 20, 12.0, [], [], [0.5, 0.99], [0.2, 0.9], {{'resource.service.name': 'rpc'}}, ['resource.service.name'], '{keep_ret}'), \
             ('{project_id}', 'svc-1', 'nan_rank_num', '{t0}', {base_secs}000000000, 'Gauge', false, 0.0, NULL, NULL, [], [], [], [], {{'slot': 'nan_slot'}}, ['slot'], '{keep_ret}'), \
             ('{project_id}', 'svc-1', 'nan_rank_num', '{t0}', {base_secs}000000000, 'Gauge', false, 10.0, NULL, NULL, [], [], [], [], {{'slot': 'low_slot'}}, ['slot'], '{keep_ret}'), \
             ('{project_id}', 'svc-1', 'nan_rank_num', '{t0}', {base_secs}000000000, 'Gauge', false, 50.0, NULL, NULL, [], [], [], [], {{'slot': 'high_slot'}}, ['slot'], '{keep_ret}'), \
             ('{project_id}', 'svc-1', 'nan_rank_den', '{t0}', {base_secs}000000000, 'Gauge', false, 0.0, NULL, NULL, [], [], [], [], {{'slot': 'nan_slot'}}, ['slot'], '{keep_ret}'), \
             ('{project_id}', 'svc-1', 'nan_rank_den', '{t0}', {base_secs}000000000, 'Gauge', false, 1.0, NULL, NULL, [], [], [], [], {{'slot': 'low_slot'}}, ['slot'], '{keep_ret}'), \
             ('{project_id}', 'svc-1', 'nan_rank_den', '{t0}', {base_secs}000000000, 'Gauge', false, 1.0, NULL, NULL, [], [], [], [], {{'slot': 'high_slot'}}, ['slot'], '{keep_ret}')",
            ch_client.database(),
        ))
        .await?;

    // Seed MutableMetricItem row (`oneuptime.incident.mtta`).
    ch_client
        .execute(&format!(
            "INSERT INTO `{}`.MutableMetricItem \
             (projectId, primaryEntityId, primaryEntityType, metricPointId, name, time, timeUnixNano, value, attributes, attributeKeys, version, isDeleted, retentionDate) VALUES \
             ('{project_id}', 'inc-1', 'Incident', 'pt-1', 'oneuptime.incident.mtta', '{t0}', {base_secs}000000000, 180.0, {{'incident_severity': 'sev1'}}, ['incident_severity'], 1, false, '{keep_ret}')",
            ch_client.database(),
        ))
        .await?;

    // Seed LogItemV3 rows for A5-T4-09:
    // - one log with empty severityText / severityNumber=0 (`detected_level = 'unknown'`)
    // - one log with severityText='Info' and attributes['level'] = 'custom'
    ch_client
        .execute(&format!(
            "INSERT INTO `{}`.LogItemV3 \
             (projectId, primaryEntityId, primaryEntityType, time, timeUnixNano, severityText, severityNumber, body, attributes, attributeKeys, retentionDate) VALUES \
             ('{project_id}', 'svc-1', 'Service', '{t0}', {base_secs}000000000, '', 0, 'unknown severity log', {{'resource.service.name': 'api'}}, ['resource.service.name'], '{keep_ret}'), \
             ('{project_id}', 'svc-1', 'Service', '{t0}', {}000000000, 'Info', 9, 'custom level log', {{'resource.service.name': 'api', 'level': 'custom'}}, ['resource.service.name', 'level'], '{keep_ret}')",
            ch_client.database(),
            base_secs + 1,
        ))
        .await?;

    let state = Arc::new(
        ou_analytics_api::AnalyticsApiState::new(ch_client, Arc::new(common::HeaderCallers))
            .with_pg_pool(pool),
    );
    let router = ou_analytics_api::analytics_router(state);
    let hdrs = [
        ("tenantid", project_id.as_str()),
        ("x-ou-user-id", "33333333-3333-4000-8000-333333333333"),
        ("x-ou-permissions", "ProjectOwner"),
    ];

    // --- A5-T4-06a: Uppercase / mixed-case metric names match lowercased ClickHouse rows ---
    let (st_uc, body_uc) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query",
        &hdrs,
        Some(json!({ "query": "jvm_gc_MemoryAllocatedBytes", "time": base_secs.to_string() })),
    )
    .await?;
    assert_eq!(st_uc, StatusCode::OK, "mixed-case metric: {body_uc}");
    let v_uc: Value = serde_json::from_str(&body_uc)?;
    assert_eq!(v_uc["data"]["result"][0]["value"][1], json!("512"));

    // --- A5-T4-06b: Regex `__name__=~".*_bucket"` + `le="0.5"` hits Histogram via catalog without pushing `le` to CH ---
    let (st_rb, body_rb) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query",
        &hdrs,
        Some(json!({
            "query": r#"{__name__=~".*_bucket", le="0.5"}"#,
            "time": base_secs.to_string()
        })),
    )
    .await?;
    assert_eq!(st_rb, StatusCode::OK, "regex _bucket + le: {body_rb}");
    let v_rb: Value = serde_json::from_str(&body_rb)?;
    let rb_res = v_rb["data"]["result"].as_array().ok_or("rb_res")?;
    assert_eq!(rb_res.len(), 1, "expected 1 le=0.5 bucket series: {body_rb}");
    assert_eq!(
        rb_res[0]["metric"]["__name__"],
        "http_server_request_duration_seconds_bucket"
    );
    assert_eq!(rb_res[0]["metric"]["le"], "0.5");
    assert_eq!(rb_res[0]["value"][1], json!("7")); // cumulative 2 + 5

    // --- A5-T4-06c: Regex `__name__=~"oneuptime_incident_.*"` queries MutableMetricItem ---
    let (st_rm, body_rm) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query",
        &hdrs,
        Some(json!({
            "query": r#"{__name__=~"oneuptime_incident_.*"}"#,
            "time": base_secs.to_string()
        })),
    )
    .await?;
    assert_eq!(st_rm, StatusCode::OK, "regex mutable metric: {body_rm}");
    let v_rm: Value = serde_json::from_str(&body_rm)?;
    let rm_res = v_rm["data"]["result"].as_array().ok_or("rm_res")?;
    assert_eq!(rm_res.len(), 1, "expected 1 mutable series: {body_rm}");
    assert_eq!(rm_res[0]["value"][1], json!("180"));
    assert_eq!(rm_res[0]["metric"]["incident_severity"], "sev1");

    // --- A5-T4-07a: /api/v1/metadata keyed by Prometheus family names (not dotted names) ---
    let (st_md, body_md) = send_json(
        &router,
        Method::GET,
        "/prometheus/api/v1/metadata",
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_md, StatusCode::OK, "metadata: {body_md}");
    let v_md: Value = serde_json::from_str(&body_md)?;
    assert!(
        v_md["data"].get("http_server_request_duration_seconds").is_some(),
        "expected Prometheus family key `http_server_request_duration_seconds`: {body_md}"
    );
    assert_eq!(
        v_md["data"]["http_server_request_duration_seconds"][0]["unit"],
        "seconds"
    );
    assert!(
        v_md["data"].get("http.server.request.duration").is_none(),
        "dotted raw key must NOT be returned: {body_md}"
    );
    assert!(
        v_md["data"].get("http_requests_total").is_some(),
        "expected `_total` family key for monotonic counter: {body_md}"
    );
    assert!(
        v_md["data"].get("oneuptime_incident_mtta_seconds").is_some(),
        "expected mutable metric family key: {body_md}"
    );

    // --- A5-T4-07b: /api/v1/labels (with & without match[]) + /api/v1/label/{name}/values ---
    let (st_l0, body_l0) = send_json(
        &router,
        Method::GET,
        &format!(
            "/prometheus/api/v1/labels?start={}&end={}",
            base_secs - 60,
            base_secs + 60
        ),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_l0, StatusCode::OK, "labels no match: {body_l0}");
    let l0_vals: Vec<String> = serde_json::from_str::<Value>(&body_l0)?["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    for expected in ["__name__", "instance", "job", "le", "quantile", "incident_severity"] {
        assert!(
            l0_vals.contains(&expected.to_string()),
            "missing `{expected}` in /api/v1/labels: {l0_vals:?}"
        );
    }

    let (st_le, body_le) = send_json(
        &router,
        Method::GET,
        &format!(
            "/prometheus/api/v1/label/le/values?match[]=http_server_request_duration_seconds_bucket&start={}&end={}",
            base_secs - 60,
            base_secs + 60
        ),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_le, StatusCode::OK, "label/le/values match[]: {body_le}");
    let v_le: Value = serde_json::from_str(&body_le)?;
    assert_eq!(v_le["data"], json!(["+Inf", "0.1", "0.5"]));

    let (st_q, body_q) = send_json(
        &router,
        Method::GET,
        &format!(
            "/prometheus/api/v1/label/quantile/values?match[]=rpc_summary_seconds&start={}&end={}",
            base_secs - 60,
            base_secs + 60
        ),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_q, StatusCode::OK, "label/quantile/values match[]: {body_q}");
    let v_q: Value = serde_json::from_str(&body_q)?;
    assert_eq!(v_q["data"], json!(["0.5", "0.99"]));

    let (st_nm, body_nm) = send_json(
        &router,
        Method::GET,
        &format!(
            "/prometheus/api/v1/label/__name__/values?start={}&end={}",
            base_secs - 60,
            base_secs + 60
        ),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_nm, StatusCode::OK, "label/__name__/values: {body_nm}");
    assert!(
        body_nm.contains("oneuptime_incident_mtta_seconds"),
        "expected MutableMetricItem name in __name__ values: {body_nm}"
    );

    // --- A5-T4-08: topk / bottomk sort NaN values LAST ---
    // `nan_rank_num / nan_rank_den` yields: nan_slot=NaN (0/0), low_slot=10, high_slot=50.
    let (st_tk, body_tk) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query",
        &hdrs,
        Some(json!({
            "query": "topk(2, nan_rank_num / nan_rank_den)",
            "time": base_secs.to_string()
        })),
    )
    .await?;
    assert_eq!(st_tk, StatusCode::OK, "topk with NaN: {body_tk}");
    let tk_res = serde_json::from_str::<Value>(&body_tk)?["data"]["result"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(tk_res.len(), 2, "topk(2): {body_tk}");
    assert_eq!(tk_res[0]["metric"]["slot"], "high_slot");
    assert_eq!(tk_res[1]["metric"]["slot"], "low_slot");

    let (st_bk, body_bk) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query",
        &hdrs,
        Some(json!({
            "query": "bottomk(2, nan_rank_num / nan_rank_den)",
            "time": base_secs.to_string()
        })),
    )
    .await?;
    assert_eq!(st_bk, StatusCode::OK, "bottomk with NaN: {body_bk}");
    let bk_res = serde_json::from_str::<Value>(&body_bk)?["data"]["result"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(bk_res.len(), 2, "bottomk(2): {body_bk}");
    assert_eq!(bk_res[0]["metric"]["slot"], "low_slot");
    assert_eq!(bk_res[1]["metric"]["slot"], "high_slot");

    let (st_tk3, body_tk3) = send_json(
        &router,
        Method::POST,
        "/prometheus/api/v1/query",
        &hdrs,
        Some(json!({
            "query": "topk(3, nan_rank_num / nan_rank_den)",
            "time": base_secs.to_string()
        })),
    )
    .await?;
    assert_eq!(st_tk3, StatusCode::OK, "topk(3) with NaN: {body_tk3}");
    let tk3_res = serde_json::from_str::<Value>(&body_tk3)?["data"]["result"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(tk3_res.len(), 3);
    assert_eq!(tk3_res[2]["metric"]["slot"], "nan_slot");
    assert_eq!(tk3_res[2]["value"][1], "NaN");

    // --- A5-T4-09: LogQL unrecognized level / detected_level never coerce to "unknown" ---
    let log_start = format!("{}000000000", base_secs - 60);
    let log_end = format!("{}000000000", base_secs + 60);

    // `{detected_level="audit"}` must return 0 logs (NOT the "unknown" severity log!).
    let (st_la, body_la) = send_json(
        &router,
        Method::GET,
        &format!(
            "/loki/loki/api/v1/query_range?query=%7Bdetected_level%3D%22audit%22%7D&start={log_start}&end={log_end}"
        ),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_la, StatusCode::OK, "loki detected_level=audit: {body_la}");
    assert_eq!(
        serde_json::from_str::<Value>(&body_la)?["data"]["result"]
            .as_array()
            .map(Vec::len),
        Some(0),
        "unrecognized detected_level must NOT match unknown logs: {body_la}"
    );

    // `{level="custom"}` must match ONLY the log with `attributes['level'] = 'custom'`.
    let (st_lc, body_lc) = send_json(
        &router,
        Method::GET,
        &format!(
            "/loki/loki/api/v1/query_range?query=%7Blevel%3D%22custom%22%7D&start={log_start}&end={log_end}"
        ),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(st_lc, StatusCode::OK, "loki level=custom: {body_lc}");
    assert!(
        body_lc.contains("custom level log") && !body_lc.contains("unknown severity log"),
        "expected only custom-level log: {body_lc}"
    );

    // `{detected_level!="nonexistent"}` must retain the "unknown" log!
    let (st_ln, body_ln) = send_json(
        &router,
        Method::GET,
        &format!(
            "/loki/loki/api/v1/query_range?query=%7Bdetected_level!%3D%22nonexistent%22%7D&start={log_start}&end={log_end}"
        ),
        &hdrs,
        None,
    )
    .await?;
    assert_eq!(
        st_ln,
        StatusCode::OK,
        "loki detected_level!=nonexistent: {body_ln}"
    );
    assert!(
        body_ln.contains("unknown severity log"),
        "detected_level!=nonexistent must keep unknown logs: {body_ln}"
    );

    Ok(())
}
