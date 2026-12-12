mod common;

use axum::http::{Method, StatusCode};
use base64::Engine;
use chrono::{TimeZone, Utc};
use common::{ndjson, owner_headers, send_json, send_raw, MockClickHouse, TEST_TENANT_ID};
use ou_analytics_api::promql_loki::{
    build_logql_where_sql, build_promql_selector_sql, compute_histogram_quantile,
    parse_duration_ms, parse_logql, parse_promql, BinaryOp, EvalSeries, Grouping, LineFilterOp,
    LogMetricFn, LogQLExpr, MatchOp, PromAggOp, PromExpr, SamplePoint,
};
use ou_analytics_api::scope::TelemetryServiceFilter;
use ou_db_ch::Statement;
use serde_json::{json, Value};
use std::collections::BTreeMap;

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
            assert!(stmt.sql.contains("ILIKE"));
            assert!(stmt.sql.contains("match(coalesce(body"));
        }
        other => return Err(format!("expected Logs, got {other:?}").into()),
    }

    let q2 = parse_logql(r#"sum by (detected_level) (rate({level="error"} |= "500" [5m]))"#)?;
    assert!(matches!(
        q2,
        LogQLExpr::Metric {
            outer_agg: Some((PromAggOp::Sum, Some(Grouping::By(_)))),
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
            return (504, "Code: 159. TIMEOUT_EXCEEDED".to_string());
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

    let (st_lq_bad, _) = send_json(
        &router,
        Method::POST,
        "/loki/loki/api/v1/query",
        &hdrs,
        Some(json!({"query": "{level=\"error\"}"})),
    )
    .await?;
    assert_eq!(st_lq_bad, StatusCode::BAD_REQUEST);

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

    mock.set_responder(|_| (504, "TIMEOUT_EXCEEDED".to_string()));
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
        ou_analytics_api::AnalyticsApiState::new(client),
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
        ("/prometheus/api/v1/labels", json!(["__name__", "job"])),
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
            json!([{"metric": {"detected_level": "error"}}]),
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
        (buckets[0]["count"].clone(), buckets[0]["series"].clone()),
        (json!(1), json!("ERROR")),
        "{body}"
    );
    Ok(())
}
