//! The canary release gate over PostgreSQL and ClickHouse: whose requests it weighs, who may ask
//! it, and that it decides nothing it cannot tell. Its statistics are compared with Node's beside
//! its code.

use crate::common::{
    api_key_holding, labelled_member_headers, master_api_key_headers, mcp_member_headers,
    member_headers, outsider_headers, resolver, send, send_json, HttpResponse, TestResult,
};
use crate::hooked_platform::HookedPlatform;
use axum::http::Method;
use axum::Router;
use chrono::{DateTime, Duration, SubsecRound, Utc};
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient, ClickHouseConfig,
};
use ou_db_pg::UserPermission;
use ou_domain_platform::testing::ensure_project;
use ou_domain_platform::{build_api_router, PlatformAuth};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

const EVALUATE: &str = "/api/canary-gate/evaluate";
const FLAGGER: &str = "/api/canary-gate/flagger";
const TABLES: [&str; 3] = ["SpanItemV3", "ExceptionItemV3", "MetricItemV3"];

const BASELINE: &str = "1.4.0";
/// As good as the baseline.
const GOOD: &str = "1.5.0";
/// One of its requests in five fails.
const FAILING: &str = "1.6.0";
/// Nothing was heard of it.
const UNSEEN: &str = "1.7.0";

/// The buckets each version has requests in, and the requests of each.
const BUCKETS: i32 = 12;
const REQUESTS: i32 = 25;

/// A project with a service, and the server its gate is asked of.
struct Gate {
    pool: PgPool,
    router: Router,
    project: String,
    service: String,
    now: DateTime<Utc>,
}

impl Gate {
    /// The routes as ou-app mounts them, reading their telemetry from `clickhouse`.
    async fn over(pool: &PgPool, clickhouse: Option<ClickHouseClient>) -> TestResult<Self> {
        let project_id = Uuid::new_v4();
        ensure_project(pool, project_id).await?;
        let platform = HookedPlatform::reading(pool, clickhouse)?;
        let now = Utc::now().trunc_subsecs(0);
        platform.state.config.set_now(Some(now));
        let mut gate = Self {
            pool: pool.clone(),
            router: build_api_router(platform.state, PlatformAuth::new(resolver())),
            project: project_id.to_string(),
            service: String::new(),
            now,
        };
        gate.service = gate.add_service(&gate.project).await?;
        Ok(gate)
    }

    async fn add_service(&self, project_id: &str) -> TestResult<String> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2::uuid, $3, $3, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(format!("checkout-{}", id.simple()))
        .execute(&self.pool)
        .await?;
        Ok(id.to_string())
    }

    /// Whether `canary` may go on, `more` said beside it.
    fn question(&self, canary: &str, more: Value) -> Value {
        let mut question = json!({
            "serviceId": self.service,
            "baselineVersion": BASELINE,
            "canaryVersion": canary,
        });
        if let (Some(fields), Value::Object(more)) = (question.as_object_mut(), more) {
            fields.extend(more);
        }
        question
    }

    fn key(&self, permission: &str) -> Vec<(&str, &str)> {
        let id = Uuid::new_v4().to_string();
        let permissions = vec![UserPermission::allow(permission)];
        api_key_holding(&self.project, &id, permissions, true)
    }

    async fn ask(
        &self,
        path: &str,
        headers: &[(&str, &str)],
        question: &Value,
    ) -> TestResult<HttpResponse> {
        send_json(&self.router, Method::POST, path, headers, question).await
    }

    /// The status and answer to a key that may read the project's services.
    async fn answer(&self, path: &str, question: &Value) -> TestResult<(u16, Value)> {
        let answer = self.ask(path, &self.key("ReadService"), question).await?;
        Ok((answer.status.as_u16(), answer.json()?))
    }

    /// A row of the service's telemetry about `version`, `at` some seconds before now.
    fn row(&self, version: &str, at: i64, more: Value) -> Value {
        let time = format_clickhouse_datetime64(self.now - Duration::seconds(at));
        let mut row = json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": self.project,
            "primaryEntityId": self.service,
            "startTime": time,
            "endTime": time,
            "time": time,
            "attributes": { "resource.service.version": version },
            "retentionDate": format_clickhouse_datetime(Utc::now() + Duration::days(30)),
        });
        if let (Some(fields), Value::Object(more)) = (row.as_object_mut(), more) {
            fields.extend(more);
        }
        row
    }

    /// The requests of `version`: `failed` of each bucket's fail.
    fn requests(&self, version: &str, failed: i32) -> Vec<Value> {
        let mut rows = Vec::new();
        for bucket in 0..BUCKETS {
            for request in 0..REQUESTS {
                let took = 100 + bucket % 5 + request;
                let row = json!({
                    "durationUnixNano": i64::from(took) * 1_000_000,
                    "statusCode": if request < failed { 2 } else { 1 },
                    "isEntrySpan": true,
                });
                rows.push(self.row(version, i64::from(bucket + 1) * 30, row));
            }
        }
        rows
    }
}

/// `row` with `field` set to `value`.
fn with(mut row: Value, field: &str, value: Value) -> Value {
    row[field] = value;
    row
}

async fn store(clickhouse: &ClickHouseClient, table: &str, rows: &[Value]) -> TestResult {
    let lines: String = rows.iter().map(|row| format!("{row}\n")).collect();
    clickhouse
        .insert_json_each_row_bytes(&format!("{table}Local"), lines.as_bytes())
        .await?;
    Ok(())
}

/// What the scorecard says of the metric `id`.
fn finding<'a>(answer: &'a Value, id: &str) -> &'a str {
    let metrics = answer["metrics"].as_array().map_or(&[][..], Vec::as_slice);
    metrics
        .iter()
        .find(|metric| metric["id"] == id)
        .and_then(|metric| metric["explanation"].as_str())
        .unwrap_or("nothing")
}

/// Both versions are judged by the requests that entered the service in the window, each counted
/// once, and by the exceptions of their release, whichever way it is named; and the decision is
/// said the way each caller reads it.
#[tokio::test]
async fn a_canary_is_judged_by_its_own_requests() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    let gate = Gate::over(&pool, Some(clickhouse.clone())).await?;

    let mut spans = gate.requests(BASELINE, 0);
    spans.extend(gate.requests(GOOD, 0));
    spans.extend(gate.requests(FAILING, 5));
    // Failures of the good release that are not its service's, or not of this window.
    let failure = |at: i64| {
        let row = json!({ "durationUnixNano": 1_000_000, "statusCode": 2, "isEntrySpan": true });
        gate.row(GOOD, at, row)
    };
    let somewhere_else = json!(Uuid::new_v4().to_string());
    for _ in 0..50 {
        spans.push(with(failure(60), "isEntrySpan", json!(false)));
        spans.push(with(failure(60), "primaryEntityId", somewhere_else.clone()));
        spans.push(with(failure(60), "projectId", somewhere_else.clone()));
        let yesterday = format_clickhouse_datetime(gate.now - Duration::days(1));
        spans.push(with(failure(60), "retentionDate", json!(yesterday)));
        // The window ends before now, and starts 15 minutes before that.
        spans.push(failure(0));
        spans.push(failure(901));
    }
    store(&clickhouse, "SpanItemV3", &spans).await?;

    let raised = |version: &str, release: Value, duplicate_of: &str| {
        let row = json!({ "release": release, "duplicateOf": duplicate_of });
        gate.row(version, 45, row)
    };
    let mut exceptions = vec![
        raised(BASELINE, Value::Null, ""),
        raised(BASELINE, json!(""), ""),
        raised(BASELINE, json!(BASELINE), ""),
        // The release an exception names comes before its attribute.
        raised(BASELINE, json!(GOOD), ""),
        raised("", json!(GOOD), ""),
        raised(GOOD, Value::Null, ""),
        raised(GOOD, Value::Null, ""),
    ];
    for _ in 0..50 {
        exceptions.push(raised(GOOD, json!(GOOD), "the-first-report"));
        exceptions.push(raised(GOOD, json!("0.1.0"), ""));
    }
    store(&clickhouse, "ExceptionItemV3", &exceptions).await?;

    let (status, answer) = gate
        .answer(EVALUATE, &gate.question(GOOD, json!({})))
        .await?;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["decision"], "promote", "{answer}");
    assert_eq!(answer["serviceId"], json!(gate.service));
    assert_eq!(
        finding(&answer, "error_rate"),
        "Error Rate passed: canary 0% (0/300) vs baseline 0% (0/300; +0%, p=1, h=0)."
    );
    let exceptions = finding(&answer, "exception_rate");
    let expected = "Exception Rate passed: canary 1.333% (4/300) vs baseline 1% (3/300; +33.3%,";
    assert!(exceptions.starts_with(expected), "{exceptions}");
    // The middle request of a bucket took 112 to 116 ms.
    assert_eq!(
        finding(&answer, "latency_p50"),
        "Latency p50 passed: canary median 113.5\u{a0}ms vs baseline 113.5\u{a0}ms (+0%, p=1, r=0)."
    );
    let window = &answer["window"];
    assert_eq!(window["bucketSizeInSeconds"], 30);
    let sent = window["endTime"].as_str().unwrap_or_default();
    assert_eq!(sent.parse::<DateTime<Utc>>()?, gate.now);

    // The same through Flagger, which reads the status alone.
    let asked = |version: &str, more: Value| json!({ "name": "checkout", "phase": "rollout", "metadata": gate.question(version, more) });
    for (version, more, status, decision) in [
        (GOOD, json!({}), 200, "promote"),
        (FAILING, json!({}), 500, "abort"),
        (FAILING, json!({ "failHttpStatusCode": 409 }), 409, "abort"),
        (UNSEEN, json!({}), 500, "hold"),
        (UNSEEN, json!({ "holdHttpStatusCode": "503" }), 503, "hold"),
    ] {
        let (answered, answer) = gate.answer(FLAGGER, &asked(version, more.clone())).await?;
        assert_eq!(answered, status, "{version} {more}: {answer}");
        assert_eq!(answer["decision"], decision, "{version} {more}");
        assert_eq!(answer["name"], "checkout");
        let (answered, answer) = gate
            .answer(EVALUATE, &gate.question(version, more.clone()))
            .await?;
        assert_eq!(answered, 200, "{version} {more}: {answer}");
        assert_eq!(answer["decision"], decision, "{version} {more}");
    }
    let (_, answer) = gate
        .answer(EVALUATE, &gate.question(FAILING, json!({})))
        .await?;
    assert_eq!(answer["criticalFailures"], json!(["error_rate"]));
    let errors = finding(&answer, "error_rate");
    let expected = "Error Rate degraded: canary 20% (60/300) vs baseline 0% (0/300;";
    assert!(errors.starts_with(expected), "{errors}");
    Ok(())
}

/// A request that asks for it has the service's machines weighed too: gauges by their values and
/// histograms by their means, and the points that say they have no value left out.
#[tokio::test]
async fn a_canary_is_judged_by_its_machines_when_asked() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    let gate = Gate::over(&pool, Some(clickhouse.clone())).await?;
    let spans = [gate.requests(BASELINE, 0), gate.requests(GOOD, 0)].concat();
    store(&clickhouse, "SpanItemV3", &spans).await?;

    let mut points = Vec::new();
    for bucket in 0..BUCKETS {
        let at = i64::from(bucket + 1) * 30;
        let used = f64::from(bucket) / 1000.0;
        for (version, more) in [
            (BASELINE, json!({ "value": 0.4 + used })),
            (GOOD, json!({ "sum": (0.9 + used) * 4.0, "count": 4 })),
            (GOOD, json!({ "value": null, "count": null, "sum": null })),
        ] {
            let row = gate.row(version, at, more);
            points.push(with(row, "name", json!("process.cpu.utilization")));
        }
        let elsewhere = gate.row(GOOD, at, json!({ "value": 99.0 }));
        points.push(with(elsewhere, "name", json!("system.cpu.utilization")));
    }
    store(&clickhouse, "MetricItemV3", &points).await?;

    let asks = json!({ "includeDefaultSaturationMetrics": true });
    let (status, answer) = gate.answer(EVALUATE, &gate.question(GOOD, asks)).await?;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["counts"]["total"], 7);
    let cpu = finding(&answer, "cpu_utilization");
    let expected =
        "CPU Utilization degraded: canary mean 0.91\u{a0}ratio vs baseline 0.41\u{a0}ratio (+";
    assert!(cpu.starts_with(expected), "{cpu}");
    assert_eq!(
        finding(&answer, "memory_usage"),
        "Memory Usage has insufficient samples (baseline n=0, canary n=0; minimum required n=10)."
    );
    let (_, answer) = gate
        .answer(EVALUATE, &gate.question(GOOD, json!({})))
        .await?;
    assert_eq!(answer["counts"]["total"], 5);
    Ok(())
}

/// Who may read a service may ask of it, signed in or with a key of the project, one that only
/// reads too; nobody else learns whether it exists.
#[tokio::test]
async fn who_may_read_a_service_may_ask_of_its_canary() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    let gate = Gate::over(&pool, Some(clickhouse)).await?;
    let question = gate.question(GOOD, json!({}));
    let user = Uuid::new_v4().to_string();
    let other_user = Uuid::new_v4().to_string();
    let third_user = Uuid::new_v4().to_string();

    let member = member_headers(&user, &gate.project, "ReadService");
    let assistant = mcp_member_headers(&user, &gate.project, "ReadService", false);
    for headers in [member, assistant, gate.key("ReadService")] {
        let answer = gate.ask(EVALUATE, &headers, &question).await?;
        assert_eq!(answer.status, 200, "{headers:?}: {}", answer.text()?);
        assert_eq!(answer.json()?["decision"], "hold");
        let answer = gate.ask(FLAGGER, &headers, &question).await?;
        assert_eq!(answer.status, 500, "{headers:?}: {}", answer.text()?);
        assert_eq!(answer.json()?["decision"], "hold");
    }

    let may_not_read =
        "Evaluating a canary release gate requires permission to read Services in this project.";
    let not_theirs = "You are not authorized to access this project's data.";
    let not_found = "Service not found. Check the serviceId and verify that your user or API key has access to this service in the project.";
    let reads_incidents = member_headers(&other_user, &gate.project, "ReadProjectIncident");
    let master = master_api_key_headers(&gate.project);
    let of_no_project: Vec<_> = master
        .iter()
        .copied()
        .filter(|(name, _)| *name != "tenantid")
        .collect();
    let labelled_user = Uuid::new_v4().to_string();
    for (headers, status, message) in [
        (reads_incidents, 422, may_not_read),
        (gate.key("ReadProjectIncident"), 422, may_not_read),
        (
            outsider_headers(&third_user, &gate.project),
            422,
            not_theirs,
        ),
        (master, 422, not_theirs),
        (of_no_project, 400, "Project ID is required"),
        (
            labelled_member_headers(&labelled_user, &gate.project, "ReadService"),
            404,
            not_found,
        ),
    ] {
        for path in [EVALUATE, FLAGGER] {
            let answer = gate.ask(path, &headers, &question).await?;
            assert_eq!(answer.status, status, "{message}: {}", answer.text()?);
            assert_eq!(answer.json()?, json!({ "error": message }));
        }
    }
    for path in [EVALUATE, FLAGGER] {
        let answer = gate.ask(path, &[], &question).await?;
        assert_eq!(answer.status, 401);
    }

    // A service of another project is as good as none, whichever project is named.
    let other_project = Uuid::new_v4();
    ensure_project(&pool, other_project).await?;
    let other_project = other_project.to_string();
    let theirs = gate.add_service(&other_project).await?;
    for service_id in [theirs, Uuid::new_v4().to_string()] {
        let question = with(question.clone(), "serviceId", json!(service_id));
        let (status, answer) = gate.answer(EVALUATE, &question).await?;
        assert_eq!((status, &answer["error"]), (404, &json!(not_found)));
        let question = with(question, "projectId", json!(other_project));
        let (status, answer) = gate.answer(EVALUATE, &question).await?;
        assert_eq!(status, 422, "{answer}");
    }

    // The caller is asked for before the question is, and a body that is no JSON before either.
    let anonymous = gate.ask(EVALUATE, &[], &json!({})).await?;
    assert_eq!(anonymous.status, 401);
    let json_type = [("content-type", "application/json")];
    let body = Some(b"{".to_vec());
    let answer = send(&gate.router, Method::POST, EVALUATE, &json_type, body).await?;
    assert_eq!(answer.status, 400);
    let said = answer.json()?["error"].to_string();
    assert!(said.contains("is not valid JSON"), "{said}");
    Ok(())
}

/// A gate that cannot read its telemetry says so, even to a rollout that wants to go on without
/// data: it never lets a release through unseen.
#[tokio::test]
async fn a_gate_without_its_telemetry_lets_nothing_through() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    // No table of metrics: that read is refused.
    let (_ch, half) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&["SpanItemV3", "ExceptionItemV3"]).await?
    );
    let away = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let blindly = json!({
        "insufficientDataPolicy": "promote",
        "marginalPolicy": "promote",
        "includeDefaultSaturationMetrics": true,
    });
    for (clickhouse, status, retry_after) in [
        (None, 500, None),
        (Some(away), 503, Some("10")),
        (Some(half), 500, None),
    ] {
        let gate = Gate::over(&pool, clickhouse).await?;
        let question = gate.question(GOOD, blindly.clone());
        for path in [EVALUATE, FLAGGER] {
            let headers = gate.key("ReadService");
            let answer = gate.ask(path, &headers, &question).await?;
            let said = answer.text()?;
            assert_eq!(answer.status, status, "{said}");
            assert_eq!(answer.header("retry-after"), retry_after);
            assert!(answer.json()?["error"].is_string(), "{said}");
            assert!(!said.contains("decision"), "{said}");
            for detail in ["MetricItem", "DB::Exception", "127.0.0.1"] {
                assert!(!said.contains(detail), "{said}");
            }
        }
    }
    Ok(())
}
