//! The first hours of a Docker Compose project, with a scan every quarter of an hour and the
//! project's AI answering in between (#14370). Each thing that is wrong with it asks for attention
//! in one row. Nothing else does: not what was over in two minutes, not what is meant to happen,
//! not what a fault shows as elsewhere, and no advice.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{execute_queued_ai_run, PgAiRunLimitsReader, QueuedRunServices, StopReason};
use ou_cache::{AtomicCacheBackend, CacheError};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use parking_lot::Mutex;

use super::attention::asking;
use super::*;

/// When each thing goes wrong, in minutes after the project was started. The catalog loads its
/// prices one by one from the start.
const ORDERS_FAIL: i64 = 125;
const SHOP_IS_DEPLOYED: i64 = 200;
const ORDER_PAGE_FAILS: i64 = 250;

/// An error that is raised: its type and its message.
type Thrown = (&'static str, &'static str);

const REFUSED: Thrown = ("Error", "connect ECONNREFUSED 192.0.2.5:5432");
const WRONG_PASSWORD: Thrown = ("Error", "Wrong email or password");
const NO_TOTAL: Thrown = (
    "TypeError",
    "Cannot read properties of undefined (reading 'total')",
);
const NO_BANNER: Thrown = ("ReferenceError", "banner is not defined");
const NO_DATE: Thrown = ("RangeError", "Invalid time value");

fn stack_trace((kind, message): Thrown) -> String {
    format!("{kind}: {message}\n    at handle (/app/src/server.ts:42:7)")
}

/// What the server's cache answers in one scan: whether the looks of the hour are due. A deploy is
/// checked once.
#[derive(Debug, Default)]
struct Claims {
    is_the_hour_up: AtomicBool,
    claimed: Mutex<BTreeSet<String>>,
}

#[async_trait]
impl AtomicCacheBackend for Claims {
    async fn set_if_absent(
        &self,
        key: &str,
        _value: String,
        _ttl: StdDuration,
    ) -> Result<bool, CacheError> {
        if key.starts_with("ai-insight-scan-look-") {
            let is_of_the_hour = key.contains("-every-60-");
            return Ok(is_of_the_hour && self.is_the_hour_up.load(Ordering::Relaxed));
        }
        Ok(self.claimed.lock().insert(key.to_string()))
    }

    async fn take(&self, key: &str) -> Result<Option<String>, CacheError> {
        Ok(self.claimed.lock().take(key))
    }

    async fn delete_if_value(&self, key: &str, _expected: &str) -> Result<bool, CacheError> {
        Ok(self.claimed.lock().remove(key))
    }
}

/// The project's AI. A missing icon and a row that is there already are meant to be refused, it
/// says, and all else is a fault of the code.
#[derive(Debug, Default)]
struct Model {
    asked: Mutex<Vec<AiLogRequest>>,
}

#[async_trait]
impl ProjectLlm for Model {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let is_told_of = |what: &str| {
            let mut messages = request.messages.iter();
            messages.any(|message| message.content.contains(what))
        };
        let verdict = if is_told_of("favicon.ico") || is_told_of("duplicate key") {
            "expected-denial"
        } else {
            "code-fault"
        };
        let llm_log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        self.asked.lock().push(request);
        Ok(AiLogResponse {
            content: format!("It is as the finding says.\n\nClassification: {verdict}"),
            tool_calls: None,
            stop_reason: Some(StopReason::Stop),
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log,
        })
    }
}

/// What the project has sent.
#[derive(Default)]
struct Sent {
    spans: Vec<Value>,
    logs: Vec<Value>,
    /// When each service raised each error.
    raised: BTreeMap<(Uuid, Thrown), Vec<DateTime<Utc>>>,
}

/// One minute of the project, and what is sent in it.
struct Minute<'a> {
    project_id: Uuid,
    number: i64,
    starts: DateTime<Utc>,
    sent: &'a mut Sent,
}

impl Minute<'_> {
    fn at(&self, second: i64) -> DateTime<Utc> {
        self.starts + Duration::seconds(second)
    }

    /// A request that a service answers in 50 ms.
    fn request<'s>(
        &self,
        service_id: Uuid,
        trace_id: &'s str,
        name: &'s str,
        second: i64,
    ) -> SpanSeed<'s> {
        SpanSeed {
            project_id: self.project_id,
            service_id,
            trace_id,
            span_id: name.to_string(),
            parent_span_id: None,
            name,
            kind: "SPAN_KIND_SERVER",
            start: self.at(second),
            duration_ms: 50,
            status_code: 1,
            status_message: "",
            events: json!([]),
            attributes: json!({}),
        }
    }

    /// A query that the request `parent` runs.
    fn query<'s>(
        &self,
        service_id: Uuid,
        trace_id: &'s str,
        parent: &'s str,
        statement: &str,
        second: i64,
    ) -> SpanSeed<'s> {
        SpanSeed {
            parent_span_id: Some(parent),
            kind: "SPAN_KIND_CLIENT",
            duration_ms: 20,
            attributes: json!({ "db.system": "postgresql", "db.statement": statement }),
            ..self.request(service_id, trace_id, "SELECT", second)
        }
    }

    fn send(&mut self, span: SpanSeed<'_>) {
        self.sent.spans.push(span_row(span));
    }

    fn log_error(&mut self, service_id: Uuid, body: &str, second: i64) {
        let (at, nothing) = (self.at(second), json!({}));
        let row = log_row(self.project_id, service_id, "Error", body, "", nothing, at);
        self.sent.logs.push(row);
    }

    fn raise(&mut self, service_id: Uuid, thrown: Thrown, second: i64) {
        let at = self.at(second);
        let raised = &mut self.sent.raised;
        raised.entry((service_id, thrown)).or_default().push(at);
    }
}

fn new_trace() -> String {
    Uuid::new_v4().simple().to_string()
}

/// The request, when it fails with an error that is raised in it.
fn failed(request: SpanSeed<'_>, thrown: Thrown) -> SpanSeed<'_> {
    let (kind, message) = thrown;
    SpanSeed {
        status_code: 2,
        events: json!([{
            "name": "exception",
            "timeUnixNano": 0,
            "attributes": {
                "exception.type": kind,
                "exception.message": message,
                "exception.stacktrace": stack_trace(thrown),
            },
        }]),
        ..request
    }
}

/// The project: a shop that calls the checkout and the catalog, which keep their data in
/// PostgreSQL, and nginx in front of it.
struct Compose {
    pool: PgPool,
    clickhouse: ClickHouseClient,
    id: Uuid,
    shop: Uuid,
    checkout: Uuid,
    catalog: Uuid,
    postgres: Uuid,
    nginx: Uuid,
}

impl Compose {
    async fn start(pool: PgPool, clickhouse: ClickHouseClient) -> Result<Self, sqlx::Error> {
        let id = Uuid::new_v4();
        // A new project has its AI Insights on, and those of the products are on by themselves.
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAiInsights")
               VALUES ($1, 1, 'Compose', $2, TRUE)"#,
        )
        .bind(id)
        .bind(format!("compose-{id}"))
        .execute(&pool)
        .await?;
        let project = Self {
            shop: seed_service(&pool, id, "shop").await?,
            checkout: seed_service(&pool, id, "checkout").await?,
            catalog: seed_service(&pool, id, "catalog").await?,
            postgres: seed_service(&pool, id, "postgres").await?,
            nginx: seed_service(&pool, id, "nginx").await?,
            pool,
            clickhouse,
            id,
        };
        project.draw_the_service_map().await?;
        Ok(project)
    }

    async fn draw_the_service_map(&self) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"INSERT INTO "InventoryItem" ("_id", "version", "projectId", "entityKey",
                   "entityType", "resourceType", "resourceId")
               SELECT gen_random_uuid(), 1, "projectId", "_id"::text, 'service', 'Service', "_id"
                 FROM "Service" WHERE "projectId" = $1"#,
        )
        .bind(self.id)
        .execute(&self.pool)
        .await?;
        for (caller, called) in [
            (self.shop, self.checkout),
            (self.shop, self.catalog),
            (self.checkout, self.postgres),
            (self.catalog, self.postgres),
        ] {
            sqlx::query(
                r#"INSERT INTO "InventoryItemRelationship" ("_id", "version", "projectId",
                       "fromEntityKey", "toEntityKey", "relationshipType")
                   VALUES (gen_random_uuid(), 1, $1, $2, $3, 'depends-on')"#,
            )
            .bind(self.id)
            .bind(caller.to_string())
            .bind(called.to_string())
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Its front page ten times a minute, and an order that the checkout takes.
    fn shop_sends(&self, minute: &mut Minute<'_>) {
        for visit in 0..10 {
            let (trace, second) = (new_trace(), 3 + visit * 6);
            let mut page = minute.request(self.shop, &trace, "GET /", second);
            // Three are slow, as a cache fills.
            if visit == 0 && (100..103).contains(&minute.number) {
                page.duration_ms = 3000;
            }
            if visit % 2 == 0 && minute.number >= SHOP_IS_DEPLOYED {
                minute.raise(self.shop, NO_BANNER, second);
                page = failed(page, NO_BANNER);
            }
            minute.send(page);
        }
        if minute.number % 12 == 0 {
            minute.raise(self.shop, WRONG_PASSWORD, 45);
        }

        let trace = new_trace();
        let mut order = minute.request(self.shop, &trace, "POST /checkout", 20);
        let mut call = SpanSeed {
            parent_span_id: Some("POST /checkout"),
            kind: "SPAN_KIND_CLIENT",
            ..minute.request(self.shop, &trace, "POST", 20)
        };
        let mut taken = SpanSeed {
            parent_span_id: Some("POST"),
            ..minute.request(self.checkout, &trace, "POST /orders", 20)
        };
        if minute.number >= ORDERS_FAIL {
            minute.raise(self.checkout, NO_TOTAL, 20);
            let logged = format!("order failed: {}", NO_TOTAL.1);
            minute.log_error(self.checkout, &logged, 20);
            taken = failed(taken, NO_TOTAL);
            for span in [&mut order, &mut call] {
                span.status_code = 2;
                span.status_message = "Request failed with status code 500";
            }
        }
        for span in [order, call, taken] {
            minute.send(span);
        }
    }

    /// The page of an order twice a minute. As it starts, its database does not answer yet.
    fn checkout_sends(&self, minute: &mut Minute<'_>) {
        if minute.number < 2 {
            for second in 0..60 {
                let trace = new_trace();
                let connects = minute.request(self.checkout, &trace, "pg.connect", second);
                minute.send(failed(connects, REFUSED));
                minute.raise(self.checkout, REFUSED, second);
                minute.log_error(self.checkout, REFUSED.1, second);
            }
        }
        for second in [25, 55] {
            let (trace, name) = (new_trace(), "GET /orders/:id");
            let loads = "SELECT * FROM orders WHERE id = 7";
            let loads = minute.query(self.checkout, &trace, name, loads, second);
            minute.send(loads);
            let mut page = minute.request(self.checkout, &trace, name, second);
            if minute.number >= ORDER_PAGE_FAILS {
                minute.raise(self.checkout, NO_DATE, second);
                page = failed(page, NO_DATE);
            }
            minute.send(page);
        }
    }

    /// Its list of products once a minute, which loads the price of each in a query of its own.
    fn catalog_sends(&self, minute: &mut Minute<'_>) {
        let (trace, name) = (new_trace(), "GET /products");
        let mut list = minute.request(self.catalog, &trace, name, 10);
        list.duration_ms = 1600;
        minute.send(list);
        for product in 0..20 {
            let loads = format!("SELECT amount FROM prices WHERE product_id = {product}");
            let mut price = minute.query(self.catalog, &trace, name, &loads, 10);
            price.span_id = format!("price {product}");
            price.start += Duration::milliseconds(20 + product * 75);
            price.duration_ms = 70;
            minute.send(price);
        }
    }

    /// nginx has no icon to answer with, and PostgreSQL is asked to add a row that is there.
    fn others_send(&self, minute: &mut Minute<'_>) {
        for second in [5, 35] {
            let no_icon = r#"open() "/srv/www/favicon.ico" failed (2: No such file or directory)"#;
            minute.log_error(self.nginx, no_icon, second);
        }
        if minute.number % 2 == 0 {
            let is_there = r#"duplicate key value violates unique constraint "visits_pkey""#;
            minute.log_error(self.postgres, is_there, 15);
        }
    }

    /// Has it be this many minutes after the project was started, and all of them sent.
    async fn is_at(&self, minutes: i64) -> TestResult {
        let started = Utc::now() - Duration::minutes(minutes);
        let mut sent = Sent::default();
        for number in 0..minutes {
            let mut minute = Minute {
                project_id: self.id,
                number,
                starts: started + Duration::minutes(number),
                sent: &mut sent,
            };
            self.shop_sends(&mut minute);
            self.checkout_sends(&mut minute);
            self.catalog_sends(&mut minute);
            self.others_send(&mut minute);
        }

        let mut raised = Vec::new();
        for ((service_id, (kind, message)), times) in &sent.raised {
            raised.extend(times.iter().map(|at| {
                json!({
                    "_id": Uuid::new_v4().to_string(),
                    "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
                    "time": ch_time(*at),
                    "timeUnixNano": at.timestamp_nanos_opt().unwrap_or(0),
                    "projectId": self.id.to_string(),
                    "primaryEntityId": service_id.to_string(),
                    "fingerprint": message,
                    "exceptionType": kind,
                    "retentionDate": "2099-01-01 00:00:00",
                })
            }));
        }
        let mut changes = Vec::new();
        if minutes > SHOP_IS_DEPLOYED {
            let at = started + Duration::minutes(SHOP_IS_DEPLOYED);
            changes.push(json!({
                "_id": "deploy-of-the-shop",
                "projectId": self.id.to_string(),
                "primaryEntityId": self.shop.to_string(),
                "primaryEntityType": "Service",
                "time": ch_time(at),
                "eventType": "deployment",
                "title": "Deploy shop v1.4.1",
                "attributes": { "service.version": "v1.4.1", "oneuptime.change.source": "github" },
                "retentionDate": "2099-01-01 00:00:00",
                "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
            }));
        }
        self.clickhouse
            .execute("TRUNCATE TABLE LogCountBaselineLocal")
            .await?;
        for (table, rows) in [
            ("SpanItemV3", sent.spans),
            ("LogItemV3", sent.logs),
            ("ExceptionItemV3", raised),
            ("ChangeEventV1", changes),
        ] {
            let empty = format!("TRUNCATE TABLE {table}Local");
            self.clickhouse.execute(&empty).await?;
            if !rows.is_empty() {
                self.clickhouse
                    .insert_json_each_row_bytes(table, ndjson(&rows).as_bytes())
                    .await?;
            }
        }

        sqlx::query(r#"UPDATE "Service" SET "createdAt" = $2 WHERE "projectId" = $1"#)
            .bind(self.id)
            .bind(started)
            .execute(&self.pool)
            .await?;
        for ((service_id, thrown), times) in &sent.raised {
            let (kind, message) = *thrown;
            sqlx::query(
                r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId",
                       "primaryEntityId", "message", "exceptionType", "stackTrace", "fingerprint",
                       "occuranceCount", "firstSeenAt", "lastSeenAt", "errorClass",
                       "firstSeenInRelease")
                   VALUES (md5($3)::uuid, 1, $1, $2, $3, $4, $5, $3, $6, $7, $8, 'unknown', $9)
                   ON CONFLICT ("_id") DO UPDATE
                      SET "occuranceCount" = EXCLUDED."occuranceCount",
                          "firstSeenAt" = EXCLUDED."firstSeenAt",
                          "lastSeenAt" = EXCLUDED."lastSeenAt""#,
            )
            .bind(self.id)
            .bind(service_id)
            .bind(message)
            .bind(kind)
            .bind(stack_trace(*thrown))
            .bind(i32::try_from(times.len())?)
            .bind(times.first().copied())
            .bind(times.last().copied())
            .bind((*thrown == NO_BANNER).then_some("v1.4.1"))
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Whatever its scans found is a quarter of an hour older, and so is what that says of when an
    /// exception was first raised or a service deployed.
    async fn a_quarter_of_an_hour_passes(&self) -> Result<(), sqlx::Error> {
        time_passes(&self.pool, self.id, 15).await?;
        for told in [
            ["exception", "firstSeenAt"],
            ["deployRegression", "changeTime"],
        ] {
            sqlx::query(
                r#"UPDATE "AIInsight"
                      SET "evidence" = jsonb_set("evidence", $2, to_jsonb(
                            ("evidence" #>> $2)::timestamptz - INTERVAL '15 minutes'))
                    WHERE "projectId" = $1 AND "evidence" #>> $2 IS NOT NULL"#,
            )
            .bind(self.id)
            .bind(&told[..])
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// The AI works every triage that waits to its end, as the queue's worker does.
    async fn triage(&self, model: &Arc<Model>) -> TestResult {
        let waiting: Vec<Uuid> = sqlx::query_scalar(
            r#"UPDATE "AIRun" SET "status" = 'Running', "attemptCount" = 1, "startedAt" = NOW()
                WHERE "projectId" = $1 AND "status" = 'Queued' RETURNING "_id""#,
        )
        .bind(self.id)
        .fetch_all(&self.pool)
        .await?;
        let services = QueuedRunServices {
            pool: self.pool.clone(),
            clickhouse: None,
            project_llm: Arc::clone(model) as Arc<dyn ProjectLlm>,
            run_limits: Arc::new(PgAiRunLimitsReader::new(self.pool.clone())),
            external_mcp: None,
            model_service: Some(Arc::new(PgService::new(
                Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
                PgServiceConfig::default(),
            ))),
            remediation: None,
            recording_sample_percent: 0,
        };
        for run in waiting {
            execute_queued_ai_run(&services, Some(run), None, None).await?;
        }
        Ok(())
    }

    /// All that its scans found: what in which service, how it stands or why it is only noted, and
    /// whether the AI was asked about it.
    async fn found(&self) -> Result<Vec<(String, String, bool)>, sqlx::Error> {
        let mut found: Vec<(String, String, bool)> = sqlx::query_as(
            r#"SELECT concat(i."insightType", ' in ', i."serviceName"),
                      CASE WHEN i."status" <> 'Detected' THEN i."status"::text
                           WHEN first."_id" IS NOT NULL THEN concat('behind ', first."title")
                           WHEN i."severity" = 'Low' THEN 'advice'
                           ELSE COALESCE(i."classification"::text, 'over') END,
                      i."triageAiRunId" IS NOT NULL
                 FROM "AIInsight" i
                 LEFT JOIN "AIInsight" first
                        ON first."_id"::text = i."evidence" ->> 'relatedTo'
                WHERE i."projectId" = $1"#,
        )
        .bind(self.id)
        .fetch_all(&self.pool)
        .await?;
        found.sort();
        Ok(found)
    }
}

#[tokio::test]
async fn each_fault_of_a_compose_project_asks_in_one_row_and_nothing_else_asks() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let read = [
        "ChangeEventV1",
        "ExceptionItemV3",
        "LogItemV3",
        "LogCountBaseline",
        "LogCountBaseline_mv",
        "MetricItemV3",
        "MetricBaselineHourly",
        "ProfileItemV3",
        "SpanItemV3",
    ];
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&read).await?);
    let project = Compose::start(pool.clone(), clickhouse.clone()).await?;
    let (claims, model) = (Arc::new(Claims::default()), Arc::new(Model::default()));
    let scanner = InsightScanner::new(pool.clone(), Some(clickhouse), products(&pool, ""), None)
        .with_look_claims(Arc::clone(&claims) as Arc<dyn AtomicCacheBackend>)
        .with_project_llm(Arc::clone(&model) as Arc<dyn ProjectLlm>);

    // What asks for attention once the AI has answered, whenever that changes.
    let mut asks: Vec<(i64, Vec<String>)> = Vec::new();
    for minutes in (5..=365).step_by(15) {
        project.a_quarter_of_an_hour_passes().await?;
        project.is_at(minutes).await?;
        let is_the_hour_up = minutes % 60 == 5;
        claims
            .is_the_hour_up
            .store(is_the_hour_up, Ordering::Relaxed);
        scanner.scan_all_projects(&never_out_of_time).await;
        project.triage(&model).await?;
        let now_asking = asking(&pool, project.id).await?;
        if asks.last().is_none_or(|(_, before)| *before != now_asking) {
            asks.push((minutes, now_asking));
        }
    }

    let slow = "GET /products in catalog runs the same database query 20 times";
    let no_total = "New exception: TypeError: Cannot read properties of undefined (reading 'total') in checkout";
    let no_date = "New exception: RangeError: Invalid time value in checkout";
    let deployed = "shop got worse right after deploying v1.4.1";
    let asks_since = |minutes: i64, what: &[&str]| {
        let titles: Vec<String> = what.iter().map(ToString::to_string).collect();
        (minutes, titles)
    };
    let found = project.found().await?;
    assert_eq!(
        asks,
        [
            asks_since(5, &[]),
            asks_since(185, &[slow]),
            // At once: somebody can still take it back.
            asks_since(230, &[slow, deployed]),
            asks_since(260, &[slow, no_total, deployed]),
            asks_since(350, &[slow, no_date, no_total, deployed]),
        ],
        "{found:#?}"
    );

    // The AI was asked about what asks, what turned out to be meant so, and the advice: not about
    // what was over, nor again for what a fault shows as elsewhere.
    let refused = "New exception: Error: connect ECONNREFUSED <IP>:<PORT> in checkout";
    let mut expected: Vec<(String, String, bool)> = [
        ("TraceSlowOperation in catalog", "", true),
        ("NewException in checkout", "", true),
        ("NewException in checkout", "", true),
        ("DeployRegression in shop", "", true),
        ("LogErrorPattern in nginx", "expected-denial", true),
        ("LogErrorPattern in postgres", "expected-denial", true),
        ("MetricMissingMetrics in catalog", "advice", true),
        ("NewException in checkout", "over", false),
        ("TraceFailingOperation in checkout", refused, false),
        ("LogErrorPattern in checkout", refused, false),
        ("TraceFailingOperation in checkout", no_total, false),
        ("LogErrorPattern in checkout", no_total, false),
        // The order that fails, and the call that it fails with.
        ("TraceFailingOperation in shop", no_total, false),
        ("TraceFailingOperation in shop", no_total, false),
        ("TraceFailingOperation in checkout", no_date, false),
        ("NewException in shop", deployed, false),
        ("TraceFailingOperation in shop", deployed, false),
    ]
    .into_iter()
    .map(|(what, stands, is_triaged)| {
        let stands = match stands {
            "" => "ActionRequired".to_string(),
            "expected-denial" | "advice" | "over" => stands.to_string(),
            first => format!("behind {first}"),
        };
        (what.to_string(), stands, is_triaged)
    })
    .collect();
    expected.sort();
    assert_eq!(found, expected);

    // Once about each, and nothing of how an incident is reported.
    let asked = model.asked.lock();
    assert_eq!(asked.len(), 7);
    for message in asked.iter().flat_map(|request| &request.messages) {
        for part in [
            "**Most likely root cause**",
            "**Ruled out**",
            "impact-numbers",
        ] {
            assert!(!message.content.contains(part), "{}", message.content);
        }
    }
    Ok(())
}
