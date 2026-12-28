//! AI Insights' scan on Postgres and ClickHouse: what it files, routes, refreshes and leaves
//! alone (#14466 finding 6).

use super::llm_company_tools::chat_importer;
use super::record_defaults::told;
use super::shared_reads::{fields, install};
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use ou_ai::adaptive_autonomy::detectors::{DetectorTuning, Tuned, TuningAction};
use ou_ai::adaptive_autonomy::kept::Kept;
use ou_ai::code_task::telemetry::{LogLine, LogSearch, TelemetryReads, TraceSpan};
use ou_ai::insight_scan::InsightScanner;
use ou_ai::llm_connections::chat_import::ChatSpanImporter;
use ou_ai::toolbox::{HttpClickHouseQueryClient, PgClickHouseToolExecutor, ToolCallerContext};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

mod about;
mod attention;
mod compose;
mod first_day;
mod over;
mod turns;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

mod set_apart;

fn products(pool: &PgPool, starting_value: &str) -> ServerProducts {
    ServerProducts::new(
        Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        )),
        starting_value,
        false,
    )
}

fn never_out_of_time() -> bool {
    false
}

async fn seed_project(
    pool: &PgPool,
    ai_insights: bool,
    exception_insights: bool,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAiInsights",
               "enableProfileInsights", "enableTraceInsights", "enableExceptionInsights",
               "enableLogInsights", "enableMetricInsights")
           VALUES ($1, 1, 'Insights', $2, $3, FALSE, FALSE, $4, FALSE, FALSE)"#,
    )
    .bind(id)
    .bind(format!("insights-{id}"))
    .bind(ai_insights)
    .bind(exception_insights)
    .execute(pool)
    .await?;
    Ok(id)
}

/// Minutes go by: what the project's scans found so far is that much older.
async fn time_passes(pool: &PgPool, project_id: Uuid, minutes: i32) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "AIInsight"
              SET "createdAt" = "createdAt" - make_interval(mins => $2),
                  "firstSeenAt" = "firstSeenAt" - make_interval(mins => $2),
                  "lastSeenAt" = "lastSeenAt" - make_interval(mins => $2)
            WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .bind(minutes)
    .execute(pool)
    .await?;
    Ok(())
}

/// A service that OneUptime has known for a month.
async fn seed_service(pool: &PgPool, project_id: Uuid, name: &str) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "createdAt")
           VALUES ($1, 1, $2, $3, $4, NOW() - INTERVAL '30 days')"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("{name}-{id}"))
    .execute(pool)
    .await?;
    Ok(id)
}

struct ExceptionSeed<'a> {
    project_id: Uuid,
    entity_id: Uuid,
    message: &'a str,
    fingerprint: &'a str,
    count: i32,
    first_seen_at: DateTime<Utc>,
    error_class: &'a str,
    merged_into: Option<Uuid>,
}

async fn seed_exception(pool: &PgPool, seed: ExceptionSeed<'_>) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId",
               "message", "exceptionType", "stackTrace", "fingerprint", "occuranceCount",
               "firstSeenAt", "lastSeenAt", "errorClass", "mergedIntoTelemetryExceptionId")
           VALUES ($1, 1, $2, $3, $4, 'TypeError', $5, $6, $7, $8, NOW(), $9, $10)"#,
    )
    .bind(id)
    .bind(seed.project_id)
    .bind(seed.entity_id)
    .bind(seed.message)
    .bind(format!(
        "TypeError: {}\n    at getOrder (/app/src/orders.ts:42:7)\n    at Layer.handle (/app/node_modules/express/lib/router/layer.js:95:5)",
        seed.message
    ))
    .bind(seed.fingerprint)
    .bind(seed.count)
    .bind(seed.first_seen_at)
    .bind(seed.error_class)
    .bind(seed.merged_into)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insights(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<sqlx::postgres::PgRow>, sqlx::Error> {
    sqlx::query(
        r#"SELECT "_id", "insightType", "status", "severity", "fingerprint", "title",
                  "detailMarkdown", "evidence", "occurrenceCount", "telemetryServiceId",
                  "telemetryExceptionId", "serviceName", "createdByActorType",
                  "resourceType", "resourceId", "dataStoreId"
           FROM "AIInsight" WHERE "projectId" = $1 ORDER BY "createdAt" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
}

/// What an insight's row says it is about: the kind, the resource, and the data store of a table.
type About = (Option<String>, Option<Uuid>, Option<Uuid>);

fn about_of(row: &sqlx::postgres::PgRow) -> Result<About, sqlx::Error> {
    Ok((
        row.try_get("resourceType")?,
        row.try_get("resourceId")?,
        row.try_get("dataStoreId")?,
    ))
}

#[tokio::test]
async fn a_new_exception_is_noted_asks_once_it_lasts_and_is_quiet_after_a_dismissal() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, true, false).await?;
    let service_id = seed_service(&pool, project_id, "checkout").await?;
    let now = Utc::now();

    // One failure mode raised from two call sites, a user's error and an old exception.
    seed_exception(
        &pool,
        ExceptionSeed {
            project_id,
            entity_id: service_id,
            message: "order 1234567 not found",
            fingerprint: "fp-new-1",
            count: 3,
            first_seen_at: now - Duration::hours(3),
            error_class: "unknown",
            merged_into: None,
        },
    )
    .await?;
    let loudest = seed_exception(
        &pool,
        ExceptionSeed {
            project_id,
            entity_id: service_id,
            message: "order 9876543 not found",
            fingerprint: "fp-new-2",
            count: 5,
            first_seen_at: now - Duration::hours(2),
            error_class: "code-fault",
            merged_into: None,
        },
    )
    .await?;
    seed_exception(
        &pool,
        ExceptionSeed {
            project_id,
            entity_id: service_id,
            message: "password is wrong",
            fingerprint: "fp-user",
            count: 40,
            first_seen_at: now - Duration::hours(1),
            error_class: "user-error",
            merged_into: None,
        },
    )
    .await?;
    seed_exception(
        &pool,
        ExceptionSeed {
            project_id,
            entity_id: service_id,
            message: "old failure",
            fingerprint: "fp-old",
            count: 40,
            first_seen_at: now - Duration::days(3),
            error_class: "unknown",
            merged_into: None,
        },
    )
    .await?;
    // A project with every switch off is not scanned.
    let quiet_project = seed_project(&pool, false, false).await?;
    let quiet_service = seed_service(&pool, quiet_project, "quiet").await?;
    seed_exception(
        &pool,
        ExceptionSeed {
            project_id: quiet_project,
            entity_id: quiet_service,
            message: "order 1 not found",
            fingerprint: "fp-quiet",
            count: 9,
            first_seen_at: now - Duration::hours(1),
            error_class: "unknown",
            merged_into: None,
        },
    )
    .await?;

    let scanner = InsightScanner::new(pool.clone(), None, products(&pool, ""), None);
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(summary.skipped, None);
    assert_eq!(summary.projects_scanned, 1);
    assert_eq!((summary.created, summary.now_asking), (1, 0));

    let rows = insights(&pool, project_id).await?;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.try_get::<String, _>("insightType")?, "NewException");
    assert_eq!(row.try_get::<String, _>("status")?, "Detected");
    assert_eq!(row.try_get::<String, _>("severity")?, "Medium");
    assert_eq!(row.try_get::<i32, _>("occurrenceCount")?, 1);
    assert_eq!(
        row.try_get::<Option<Uuid>, _>("telemetryServiceId")?,
        Some(service_id)
    );
    assert_eq!(
        row.try_get::<Option<Uuid>, _>("telemetryExceptionId")?,
        Some(loudest)
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("serviceName")?.as_deref(),
        Some("checkout")
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("createdByActorType")?
            .as_deref(),
        Some("System")
    );
    let fingerprint: String = row.try_get("fingerprint")?;
    assert!(
        fingerprint.starts_with(&format!("new-exception:{service_id}:")),
        "{fingerprint}"
    );
    // Named by the loudest group's message, its id folded.
    let title: String = row.try_get("title")?;
    assert_eq!(
        title,
        "New exception: TypeError: order <NUMBER> not found in checkout"
    );
    let detail: String = row.try_get("detailMarkdown")?;
    assert!(detail.starts_with("**New exception detected**"), "{detail}");
    assert!(detail.contains("- Occurrences so far: 8"), "{detail}");
    assert!(
        detail.contains("- Raised from 2 distinct stack traces"),
        "{detail}"
    );
    assert!(
        detail.contains("`getOrder` at `/app/src/orders.ts:42`"),
        "{detail}"
    );
    let evidence: Value = row.try_get("evidence")?;
    assert_eq!(evidence["exception"]["totalOccurrenceCount"], 8);
    assert_eq!(evidence["exception"]["distinctExceptionGroupCount"], 2);
    assert_eq!(
        evidence["exception"]["serviceId"],
        json!(service_id.to_string())
    );
    assert_eq!(evidence["exception"]["ownCodeFrames"][0]["lineNumber"], 42);
    assert!(insights(&pool, quiet_project).await?.is_empty());

    // The next scan refreshes the open row, but for whose its files are: its triage found that.
    let owners = json!({ "teamHandles": ["@acme/payments"] });
    sqlx::query(
        r#"UPDATE "AIInsight" SET evidence = jsonb_build_object('codeOwners', $2::jsonb)
            WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .bind(&owners)
    .execute(&pool)
    .await?;
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!((summary.created, summary.refreshed), (0, 1));
    assert_eq!(summary.now_asking, 0);
    let rows = insights(&pool, project_id).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].try_get::<i32, _>("occurrenceCount")?, 2);
    assert_eq!(rows[0].try_get::<String, _>("status")?, "Detected");
    let kept: Value = rows[0].try_get("evidence")?;
    assert_eq!(kept["exception"]["totalOccurrenceCount"], 8);
    assert_eq!(kept["codeOwners"], owners);

    // It goes on, so it asks for attention, once.
    time_passes(&pool, project_id, 75).await?;
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!((summary.refreshed, summary.now_asking), (1, 1));
    let rows = insights(&pool, project_id).await?;
    assert_eq!(rows[0].try_get::<String, _>("status")?, "ActionRequired");
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!((summary.refreshed, summary.now_asking), (1, 0));

    // Dismissed: quiet for 30 days, then filed again.
    let insight_id: Uuid = rows[0].try_get("_id")?;
    for (days_ago, filed) in [(0, 0), (29, 0), (31, 1)] {
        sqlx::query(
            r#"UPDATE "AIInsight" SET "status" = 'Dismissed', "humanVerdict" = 'Dismissed',
                   "humanVerdictAt" = $2 WHERE "_id" = $1"#,
        )
        .bind(insight_id)
        .bind(Utc::now() - Duration::days(days_ago))
        .execute(&pool)
        .await?;
        let summary = scanner.scan_all_projects(&never_out_of_time).await;
        assert_eq!(
            (summary.created, summary.suppressed),
            (filed, 1 - filed),
            "{days_ago} days"
        );
    }
    let rows = insights(&pool, project_id).await?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].try_get::<String, _>("status")?, "Dismissed");
    assert_eq!(rows[1].try_get::<String, _>("status")?, "Detected");
    Ok(())
}

/// One exception group as the stack trace detector reads it.
struct BareExceptionSeed<'a> {
    project_id: Uuid,
    entity_id: Uuid,
    message: &'a str,
    stack_trace: Option<&'a str>,
    count: i32,
    last_seen_at: DateTime<Utc>,
    error_class: &'a str,
    is_resolved: bool,
    merged_into: Option<Uuid>,
}

async fn seed_bare_exception(
    pool: &PgPool,
    seed: BareExceptionSeed<'_>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId",
               "message", "exceptionType", "stackTrace", "fingerprint", "occuranceCount",
               "firstSeenAt", "lastSeenAt", "errorClass", "isResolved",
               "mergedIntoTelemetryExceptionId")
           VALUES ($1, 1, $2, $3, $4, 'TimeoutError', $5, $6, $7, NOW() - INTERVAL '10 days',
                   $8, $9, $10, $11)"#,
    )
    .bind(id)
    .bind(seed.project_id)
    .bind(seed.entity_id)
    .bind(seed.message)
    .bind(seed.stack_trace)
    .bind(format!("fp-{id}"))
    .bind(seed.count)
    .bind(seed.last_seen_at)
    .bind(seed.error_class)
    .bind(seed.is_resolved)
    .bind(seed.merged_into)
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn the_exceptions_lane_files_a_service_whose_exceptions_carry_no_stack_trace() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    // The Exceptions product's AI on, AI Insights off.
    let project_id = seed_project(&pool, false, true).await?;
    let checkout = seed_service(&pool, project_id, "checkout").await?;
    let payments = seed_service(&pool, project_id, "payments").await?;
    let now = Utc::now();
    let bare = |entity_id: Uuid, message: &'static str, count: i32| BareExceptionSeed {
        project_id,
        entity_id,
        message,
        stack_trace: None,
        count,
        last_seen_at: now - Duration::hours(2),
        error_class: "unknown",
        is_resolved: false,
        merged_into: None,
    };

    // checkout: two exceptions without a stack trace (none and empty), 25 times together.
    let loudest =
        seed_bare_exception(&pool, bare(checkout, "deadline 1234567 exceeded", 15)).await?;
    let quieter = seed_bare_exception(
        &pool,
        BareExceptionSeed {
            stack_trace: Some(""),
            ..bare(checkout, "pool exhausted", 10)
        },
    )
    .await?;
    // One of its exceptions of the day did carry one.
    seed_bare_exception(
        &pool,
        BareExceptionSeed {
            stack_trace: Some("TimeoutError: slow\n    at pay (/app/src/pay.ts:9:3)"),
            ..bare(checkout, "slow", 4)
        },
    )
    .await?;
    // Never counted: resolved, a user's error, last seen two days ago.
    seed_bare_exception(
        &pool,
        BareExceptionSeed {
            is_resolved: true,
            ..bare(checkout, "resolved", 500)
        },
    )
    .await?;
    seed_bare_exception(
        &pool,
        BareExceptionSeed {
            error_class: "user-error",
            ..bare(checkout, "bad input", 500)
        },
    )
    .await?;
    seed_bare_exception(
        &pool,
        BareExceptionSeed {
            last_seen_at: now - Duration::hours(48),
            ..bare(checkout, "old", 500)
        },
    )
    .await?;
    // Nor what was merged into another one, which counts it: without a stack trace or with one.
    for stack_trace in [
        None,
        Some("TimeoutError: slow\n    at refund (/app/src/refund.ts:4:1)"),
    ] {
        seed_bare_exception(
            &pool,
            BareExceptionSeed {
                stack_trace,
                merged_into: Some(loudest),
                ..bare(checkout, "deadline 7654321 was exceeded", 500)
            },
        )
        .await?;
    }
    // payments: 19 times is a one-off, and the 10 of the one merged into it are among them.
    // A host's exceptions are nobody's code.
    let one_off = seed_bare_exception(&pool, bare(payments, "card declined", 19)).await?;
    seed_bare_exception(
        &pool,
        BareExceptionSeed {
            merged_into: Some(one_off),
            ..bare(payments, "card was declined", 10)
        },
    )
    .await?;
    seed_bare_exception(&pool, bare(Uuid::new_v4(), "disk full", 900)).await?;

    let scanner = InsightScanner::new(pool.clone(), None, products(&pool, ""), None);
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!((summary.created, summary.now_asking), (1, 0));
    // A suggestion is noted, however long it holds.
    time_passes(&pool, project_id, 75).await?;
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!((summary.refreshed, summary.now_asking), (1, 0));

    let rows = insights(&pool, project_id).await?;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(
        row.try_get::<String, _>("insightType")?,
        "ExceptionMissingStackTrace"
    );
    assert_eq!(row.try_get::<String, _>("status")?, "Detected");
    assert_eq!(row.try_get::<String, _>("severity")?, "Low");
    assert_eq!(
        row.try_get::<String, _>("fingerprint")?,
        format!("exception-missing-stack-trace:{checkout}")
    );
    assert_eq!(
        row.try_get::<String, _>("title")?,
        "2 exceptions in checkout have no stack trace"
    );
    assert_eq!(
        row.try_get::<Option<Uuid>, _>("telemetryServiceId")?,
        Some(checkout)
    );
    // It names no exception of its own: the triage's verdict is about instrumentation.
    assert_eq!(
        row.try_get::<Option<Uuid>, _>("telemetryExceptionId")?,
        None
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("serviceName")?.as_deref(),
        Some("checkout")
    );
    let detail: String = row.try_get("detailMarkdown")?;
    assert_eq!(
        detail,
        [
            "**Missing stack traces in checkout**",
            "",
            "- Seen in the last day: 2 exceptions with no stack trace",
            "- Together they have happened 25 times since they were first seen",
            "- 1 of its other exceptions seen that day carried a stack trace",
            "- Without a stack trace, nothing shows where in its code they were raised",
            "",
            "**The exceptions**",
            "",
            // A tag's opening is kept from reading as HTML, as Node's FeedMarkdown keeps it.
            "- `TimeoutError: deadline <\u{2060}NUMBER> exceeded` (15 times)",
            "- `TimeoutError: pool exhausted` (10 times)",
        ]
        .join("\n")
    );
    let evidence: Value = row.try_get("evidence")?;
    let found = &evidence["exceptionStackTrace"];
    assert_eq!(found["serviceId"], json!(checkout.to_string()));
    assert_eq!(found["exceptionCount"], 2);
    assert_eq!(found["occurrenceCount"], 25);
    assert_eq!(found["withStackTraceCount"], 1);
    assert_eq!(
        found["exceptions"][0]["telemetryExceptionId"],
        json!(loudest.to_string())
    );
    assert_eq!(
        found["exceptions"][1]["telemetryExceptionId"],
        json!(quieter.to_string())
    );
    assert_eq!(found["exceptions"][1]["exceptionMessage"], "pool exhausted");

    // The next look refreshes the same finding.
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!((summary.created, summary.refreshed), (0, 1));

    // With the lane off and AI Insights on, nobody looks for it.
    let other = seed_project(&pool, true, false).await?;
    let api = seed_service(&pool, other, "api").await?;
    for message in ["a", "b"] {
        seed_bare_exception(
            &pool,
            BareExceptionSeed {
                project_id: other,
                ..bare(api, message, 30)
            },
        )
        .await?;
    }
    scanner.scan_all_projects(&never_out_of_time).await;
    assert!(insights(&pool, other).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn the_server_switch_stops_the_scan_and_what_was_noted_asks_on_the_next() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    // The Exceptions lane alone has the scan run.
    let project_id = seed_project(&pool, false, true).await?;
    let noted = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIInsight" ("_id", "version", "projectId", "insightType", "status",
               "severity", "fingerprint", "title", "detailMarkdown", "firstSeenAt", "lastSeenAt")
           VALUES ($1, 1, $2, 'NewException', 'Detected', 'Medium', 'new-exception:x', 'x', 'x',
                   NOW() - INTERVAL '75 minutes', NOW())"#,
    )
    .bind(noted)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // AI Insights switched off on the server: nothing is read or written.
    let off = InsightScanner::new(pool.clone(), None, products(&pool, "monitors"), None);
    let summary = off.scan_all_projects(&never_out_of_time).await;
    assert!(summary.skipped.is_some());
    assert_eq!(summary.projects_scanned, 0);
    let status: String = sqlx::query_scalar(r#"SELECT "status" FROM "AIInsight" WHERE "_id" = $1"#)
        .bind(noted)
        .fetch_one(&pool)
        .await?;
    assert_eq!(status, "Detected");

    // Out of time before the first project: nothing scanned either.
    let on = InsightScanner::new(pool.clone(), None, products(&pool, ""), None);
    let summary = on.scan_all_projects(&|| true).await;
    assert!(summary.stopped_early);
    assert_eq!(summary.projects_scanned, 0);

    let summary = on.scan_all_projects(&never_out_of_time).await;
    assert_eq!(summary.projects_scanned, 1);
    assert_eq!(summary.now_asking, 1);
    let status: String = sqlx::query_scalar(r#"SELECT "status" FROM "AIInsight" WHERE "_id" = $1"#)
        .bind(noted)
        .fetch_one(&pool)
        .await?;
    assert_eq!(status, "ActionRequired");
    Ok(())
}

#[tokio::test]
async fn at_most_ten_new_insights_a_project_a_scan() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, false, true).await?;
    let now = Utc::now();
    for index in 0..12 {
        let service_id = seed_service(&pool, project_id, &format!("svc{index}")).await?;
        seed_exception(
            &pool,
            ExceptionSeed {
                project_id,
                entity_id: service_id,
                message: "boom",
                fingerprint: &format!("fp-{index}"),
                count: 3 + index,
                first_seen_at: now - Duration::hours(1),
                error_class: "unknown",
                merged_into: None,
            },
        )
        .await?;
    }
    let scanner = InsightScanner::new(pool.clone(), None, products(&pool, ""), None);
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!((summary.created, summary.dropped_by_cap), (10, 2));
    assert_eq!(insights(&pool, project_id).await?.len(), 10);
    // The two left out are the quietest; the next scan files them.
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!((summary.created, summary.refreshed), (2, 10));
    Ok(())
}

fn ch_time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S%.6f").to_string()
}

fn ndjson(rows: &[Value]) -> String {
    rows.iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

#[tokio::test]
async fn spiking_exceptions_and_error_logs_are_counted_in_clickhouse() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_project(&pool, true, false).await?;
    let service_id = seed_service(&pool, project_id, "payments").await?;
    let now = Utc::now();

    // An exception known for days, and one merged into it: their occurrences count together.
    let spiking = seed_exception(
        &pool,
        ExceptionSeed {
            project_id,
            entity_id: service_id,
            message: "card declined",
            fingerprint: "fp-spike",
            count: 500,
            first_seen_at: now - Duration::days(3),
            error_class: "unknown",
            merged_into: None,
        },
    )
    .await?;
    seed_exception(
        &pool,
        ExceptionSeed {
            project_id,
            entity_id: service_id,
            message: "card declined again",
            fingerprint: "fp-merged",
            count: 5,
            first_seen_at: now - Duration::days(3),
            error_class: "unknown",
            merged_into: Some(spiking),
        },
    )
    .await?;
    // Steady: 2 an hour for a day, 2 in the last hour.
    let steady = seed_exception(
        &pool,
        ExceptionSeed {
            project_id,
            entity_id: service_id,
            message: "timeout",
            fingerprint: "fp-steady",
            count: 50,
            first_seen_at: now - Duration::days(3),
            error_class: "unknown",
            merged_into: None,
        },
    )
    .await?;

    let mut exceptions = Vec::new();
    let mut occurrence = |fingerprint: &str, at: DateTime<Utc>| {
        exceptions.push(json!({
            "_id": Uuid::new_v4().to_string(),
            "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
            "time": ch_time(at),
            "timeUnixNano": at.timestamp_nanos_opt().unwrap_or(0),
            "projectId": project_id.to_string(),
            "primaryEntityId": service_id.to_string(),
            "fingerprint": fingerprint,
            "exceptionType": "TypeError",
            "retentionDate": "2099-01-01 00:00:00"
        }));
    };
    for minute in 0..8 {
        occurrence("fp-spike", now - Duration::minutes(5 + minute));
    }
    for minute in 0..4 {
        occurrence("fp-merged", now - Duration::minutes(20 + minute));
    }
    for hour in 2..26 {
        occurrence("fp-steady", now - Duration::hours(hour));
        occurrence(
            "fp-steady",
            now - Duration::hours(hour) - Duration::minutes(10),
        );
    }
    occurrence("fp-steady", now - Duration::minutes(10));
    occurrence("fp-steady", now - Duration::minutes(15));
    clickhouse
        .insert_json_each_row_bytes("ExceptionItemV3", ndjson(&exceptions).as_bytes())
        .await?;

    // 150 Error lines in the last half hour against 1 an hour before.
    let mut logs = Vec::new();
    let mut log = |severity: &str, at: DateTime<Utc>| {
        logs.push(json!({
            "_id": Uuid::new_v4().to_string(),
            "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
            "time": ch_time(at),
            "timeUnixNano": at.timestamp_nanos_opt().unwrap_or(0),
            "projectId": project_id.to_string(),
            "primaryEntityId": service_id.to_string(),
            "severityText": severity,
            "severityNumber": 17,
            "body": "payment failed",
            "retentionDate": "2099-01-01 00:00:00"
        }));
    };
    for index in 0..150 {
        log("Error", now - Duration::seconds(10 + index * 10));
    }
    for hour in 2..26 {
        log("Error", now - Duration::hours(hour));
    }
    for index in 0..500 {
        log("Information", now - Duration::seconds(5 + index));
    }
    clickhouse
        .insert_json_each_row_bytes("LogItemV3", ndjson(&logs).as_bytes())
        .await?;

    let scanner = InsightScanner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        products(&pool, ""),
        None,
    );
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(summary.created, 2, "{summary:?}");

    let rows = insights(&pool, project_id).await?;
    let spike = rows
        .iter()
        .find(|row| {
            row.try_get::<String, _>("insightType").ok().as_deref() == Some("ExceptionSpike")
        })
        .ok_or("no exception spike filed")?;
    assert_eq!(
        spike.try_get::<String, _>("fingerprint")?,
        format!("exception-spike:{spiking}")
    );
    assert_eq!(spike.try_get::<String, _>("status")?, "Detected");
    assert_eq!(spike.try_get::<String, _>("severity")?, "High");
    assert_eq!(
        spike.try_get::<String, _>("title")?,
        "Exception spike: TypeError: card declined at 12.0x normal rate in payments"
    );
    let detail: String = spike.try_get("detailMarkdown")?;
    assert!(
        detail.starts_with("**Dormant exception woke up**"),
        "{detail}"
    );
    assert!(
        detail.contains("- Occurrences in the last 1h: 12"),
        "{detail}"
    );
    for row in &rows {
        let of_payments = (Some("Service".to_string()), Some(service_id), None);
        assert_eq!(about_of(row)?, of_payments);
    }
    let evidence: Value = spike.try_get("evidence")?;
    assert_eq!(evidence["exception"]["recentOccurrenceCount"], 12);
    assert_eq!(evidence["exception"]["totalOccurrenceCount"], 500);
    assert!(rows.iter().all(|row| row
        .try_get::<Option<Uuid>, _>("telemetryExceptionId")
        .ok()
        .flatten()
        != Some(steady)));

    let log_spike = rows
        .iter()
        .find(|row| {
            row.try_get::<String, _>("insightType").ok().as_deref() == Some("ErrorLogSpike")
        })
        .ok_or("no error log spike filed")?;
    assert_eq!(
        log_spike.try_get::<String, _>("fingerprint")?,
        format!("error-log-spike:{service_id}")
    );
    assert_eq!(log_spike.try_get::<String, _>("severity")?, "High");
    assert_eq!(
        log_spike.try_get::<String, _>("title")?,
        "Error-log spike: 150.0x normal volume in payments"
    );
    assert_eq!(
        log_spike.try_get::<Option<Uuid>, _>("telemetryServiceId")?,
        Some(service_id)
    );
    let evidence: Value = log_spike.try_get("evidence")?;
    assert_eq!(evidence["logSpike"]["recentErrorCount"], 150);
    Ok(())
}

#[tokio::test]
async fn a_merged_exception_is_found_once_as_the_one_it_was_merged_into() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_project(&pool, true, false).await?;
    let service_id = seed_service(&pool, project_id, "payments").await?;
    let now = Utc::now();
    let seed = |message: &'static str,
                fingerprint: &'static str,
                count: i32,
                hours: i64,
                merged_into: Option<Uuid>| ExceptionSeed {
        project_id,
        entity_id: service_id,
        message,
        fingerprint,
        count,
        first_seen_at: now - Duration::hours(hours),
        error_class: "unknown",
        merged_into,
    };

    // One known for days and one that is new, each with another merged into it, whose
    // occurrences its own count holds as well.
    let rising = seed_exception(&pool, seed("card declined", "fp-rising", 60, 72, None)).await?;
    seed_exception(
        &pool,
        seed(
            "card was declined",
            "fp-rising-merged",
            30,
            72,
            Some(rising),
        ),
    )
    .await?;
    let new = seed_exception(&pool, seed("order 12 not found", "fp-new", 40, 3, None)).await?;
    seed_exception(
        &pool,
        seed("order 34 not found", "fp-new-merged", 20, 2, Some(new)),
    )
    .await?;
    // A row that only keeps a fingerprint the exception had before.
    let former = seed_exception(&pool, seed("card declined", "fp-former", 30, 72, None)).await?;
    sqlx::query(
        r#"UPDATE "TelemetryException" SET "formerFingerprintOfTelemetryExceptionId" = $2
            WHERE "_id" = $1"#,
    )
    .bind(former)
    .bind(rising)
    .execute(&pool)
    .await?;

    // Each rose enough in the last hour to be a spike of its own.
    let mut occurrences = Vec::new();
    for fingerprint in ["fp-rising", "fp-rising-merged", "fp-former"] {
        for minute in 0..10 {
            let at = now - Duration::minutes(5 + minute);
            occurrences.push(json!({
                "_id": Uuid::new_v4().to_string(),
                "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
                "time": ch_time(at),
                "timeUnixNano": at.timestamp_nanos_opt().unwrap_or(0),
                "projectId": project_id.to_string(),
                "primaryEntityId": service_id.to_string(),
                "fingerprint": fingerprint,
                "exceptionType": "TypeError",
                "retentionDate": "2099-01-01 00:00:00"
            }));
        }
    }
    clickhouse
        .insert_json_each_row_bytes("ExceptionItemV3", ndjson(&occurrences).as_bytes())
        .await?;

    let scanner = InsightScanner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        products(&pool, ""),
        None,
    );
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    let mut found = Vec::new();
    for row in insights(&pool, project_id).await? {
        let evidence: Value = row.try_get("evidence")?;
        let exception = &evidence["exception"];
        found.push((
            row.try_get::<String, _>("insightType")?,
            row.try_get::<Option<Uuid>, _>("telemetryExceptionId")?,
            row.try_get::<String, _>("severity")?,
            exception["recentOccurrenceCount"].as_i64(),
            exception["totalOccurrenceCount"].as_i64(),
        ));
    }
    found.sort();
    assert_eq!(
        found,
        [
            (
                "ExceptionSpike".to_string(),
                Some(rising),
                "High".to_string(),
                Some(20),
                Some(60)
            ),
            (
                "NewException".to_string(),
                Some(new),
                "Medium".to_string(),
                None,
                Some(40)
            ),
        ]
    );
    assert_eq!(summary.created, 2, "{summary:?}");

    // Archived, neither is found again, nor what was merged into it.
    sqlx::query(r#"UPDATE "TelemetryException" SET "isArchived" = TRUE WHERE "_id" = ANY($1)"#)
        .bind(vec![rising, new])
        .execute(&pool)
        .await?;
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!((summary.created, summary.refreshed), (0, 0), "{summary:?}");
    Ok(())
}

async fn seed_lane_project(
    pool: &PgPool,
    traces: bool,
    profiles: bool,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAiInsights",
               "enableProfileInsights", "enableTraceInsights", "enableExceptionInsights",
               "enableLogInsights", "enableMetricInsights")
           VALUES ($1, 1, 'Lanes', $2, FALSE, $3, $4, FALSE, FALSE, FALSE)"#,
    )
    .bind(id)
    .bind(format!("lanes-{id}"))
    .bind(profiles)
    .bind(traces)
    .execute(pool)
    .await?;
    Ok(id)
}

/// One span as the ingest writes it.
struct SpanSeed<'a> {
    project_id: Uuid,
    service_id: Uuid,
    trace_id: &'a str,
    span_id: String,
    parent_span_id: Option<&'a str>,
    name: &'a str,
    kind: &'a str,
    start: DateTime<Utc>,
    duration_ms: i64,
    status_code: i32,
    status_message: &'a str,
    events: Value,
    attributes: Value,
}

fn span_row(seed: SpanSeed<'_>) -> Value {
    let end = seed.start + Duration::milliseconds(seed.duration_ms);
    let nanos = |at: DateTime<Utc>| at.timestamp_nanos_opt().unwrap_or(0);
    json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": seed.project_id.to_string(),
        "primaryEntityId": seed.service_id.to_string(),
        "primaryEntityType": "OpenTelemetry",
        "startTime": ch_time(seed.start),
        "endTime": ch_time(end),
        "startTimeUnixNano": nanos(seed.start),
        "endTimeUnixNano": nanos(end),
        "durationUnixNano": seed.duration_ms * 1_000_000,
        "traceId": seed.trace_id,
        "spanId": seed.span_id,
        "parentSpanId": seed.parent_span_id,
        "statusCode": seed.status_code,
        "statusMessage": seed.status_message,
        "name": seed.name,
        "kind": seed.kind,
        "hasException": seed.events.to_string().contains("\"exception\""),
        "isRootSpan": seed.parent_span_id.is_none(),
        "events": seed.events.to_string(),
        "attributes": seed.attributes,
        "entityKeys": [],
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": seed.start.format("%Y-%m-%d %H:%M:%S").to_string(),
    })
}

/// The Traces lane reads the span table's aggregates and spans in ClickHouse and the services in
/// Postgres, and files a slow operation, a failing one and missing tracing (#14466 finding 6):
/// once an hour, the look claimed in the cache.
#[tokio::test]
async fn the_traces_lane_files_slow_failing_and_untraced_operations() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_lane_project(&pool, true, false).await?;
    let checkout = seed_service(&pool, project_id, "checkout").await?;
    let payments = seed_service(&pool, project_id, "payments").await?;
    let edge = seed_service(&pool, project_id, "edge").await?;
    let now = Utc::now();
    let mut spans = Vec::new();

    // checkout: GET /orders takes 2 s; its slowest request runs the same query 40 times.
    for index in 0..80 {
        let trace_id = format!("{index:032x}");
        spans.push(span_row(SpanSeed {
            project_id,
            service_id: checkout,
            trace_id: &trace_id,
            span_id: format!("root{index}"),
            parent_span_id: None,
            name: "GET /orders",
            kind: "SPAN_KIND_SERVER",
            start: now - Duration::minutes(50) + Duration::seconds(index * 30),
            duration_ms: 2000,
            status_code: 1,
            status_message: "",
            events: json!([]),
            attributes: json!({}),
        }));
    }
    let slowest = "4bf92f3577b34da6a3ce929d0e0e4736";
    let slowest_start = now - Duration::minutes(20);
    spans.push(span_row(SpanSeed {
        project_id,
        service_id: checkout,
        trace_id: slowest,
        span_id: "slowest".to_string(),
        parent_span_id: None,
        name: "GET /orders",
        kind: "SPAN_KIND_SERVER",
        start: slowest_start,
        duration_ms: 2100,
        status_code: 1,
        status_message: "",
        events: json!([]),
        attributes: json!({}),
    }));
    for index in 0..40 {
        spans.push(span_row(SpanSeed {
            project_id,
            service_id: checkout,
            trace_id: slowest,
            span_id: format!("query{index}"),
            parent_span_id: Some("slowest"),
            name: "SELECT orders",
            kind: "SPAN_KIND_CLIENT",
            start: slowest_start + Duration::milliseconds(100 + index * 45),
            duration_ms: 40,
            status_code: 1,
            status_message: "",
            events: json!([]),
            attributes: json!({
                "db.system": "postgresql",
                "db.statement": format!("SELECT * FROM orders WHERE id = {index}"),
                "code.filepath": "src/orders/list.ts",
                "code.function": "listOrders",
                "code.lineno": "42",
            }),
        }));
    }

    // payments: 30 of POST /charge's 100 requests fail, each saying why.
    for index in 0..100 {
        let failed = index % 10 < 3;
        let trace_id = format!("{:032x}", 1000 + index);
        spans.push(span_row(SpanSeed {
            project_id,
            service_id: payments,
            trace_id: &trace_id,
            span_id: format!("charge{index}"),
            parent_span_id: None,
            name: "POST /charge",
            kind: "SPAN_KIND_SERVER",
            start: now - Duration::minutes(55) + Duration::seconds(index * 30),
            duration_ms: 120,
            status_code: if failed { 2 } else { 1 },
            status_message: "",
            events: if failed {
                json!([{
                    "name": "exception",
                    "time": ch_time(now),
                    "timeUnixNano": 0,
                    "attributes": {
                        "exception.type": "TimeoutError",
                        "exception.message": "payment provider did not answer",
                        "exception.stacktrace": "TimeoutError: payment provider did not answer\n    at charge (src/pay.ts:9:3)",
                    },
                }])
            } else {
                json!([])
            },
            attributes: if failed {
                json!({ "http.response.status_code": "503" })
            } else {
                json!({})
            },
        }));
    }

    // edge: 520 spans of the hour, each its trace's only one.
    for index in 0..520 {
        let trace_id = format!("{:032x}", 5000 + index);
        spans.push(span_row(SpanSeed {
            project_id,
            service_id: edge,
            trace_id: &trace_id,
            span_id: format!("edge{index}"),
            parent_span_id: None,
            name: if index % 4 == 0 {
                "POST /login"
            } else {
                "GET /"
            },
            kind: "SPAN_KIND_SERVER",
            start: now - Duration::minutes(58) + Duration::seconds(index * 6),
            duration_ms: 10,
            status_code: 1,
            status_message: "",
            events: json!([]),
            attributes: json!({}),
        }));
    }
    clickhouse
        .insert_json_each_row_bytes("SpanItemV3", ndjson(&spans).as_bytes())
        .await?;

    let claims: Arc<dyn ou_cache::AtomicCacheBackend> =
        Arc::new(ou_cache::LocalCacheBackend::new(1000));
    let scanner = InsightScanner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        products(&pool, ""),
        None,
    )
    .with_look_claims(Arc::clone(&claims));
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(summary.created, 3, "{summary:?}");
    assert_eq!(summary.now_asking, 0, "{summary:?}");

    let rows = insights(&pool, project_id).await?;
    let of = |insight_type: &str| {
        rows.iter()
            .find(|row| {
                row.try_get::<String, _>("insightType").ok().as_deref() == Some(insight_type)
            })
            .ok_or(format!("no {insight_type} filed"))
    };

    let slow = of("TraceSlowOperation")?;
    assert_eq!(
        slow.try_get::<String, _>("title")?,
        "GET /orders in checkout runs the same database query 40 times"
    );
    assert_eq!(
        slow.try_get::<String, _>("fingerprint")?,
        format!("trace-slow:{checkout}:GET /orders")
    );
    assert_eq!(slow.try_get::<String, _>("status")?, "Detected");
    assert_eq!(slow.try_get::<String, _>("severity")?, "High");
    assert_eq!(
        slow.try_get::<Option<Uuid>, _>("telemetryServiceId")?,
        Some(checkout)
    );
    assert_eq!(
        slow.try_get::<Option<String>, _>("serviceName")?.as_deref(),
        Some("checkout")
    );
    let evidence: Value = slow.try_get("evidence")?;
    assert_eq!(evidence["trace"]["kind"], "Slow");
    assert_eq!(evidence["trace"]["spanCount"], 81);
    assert_eq!(evidence["trace"]["sampleTraceId"], slowest);
    assert_eq!(evidence["trace"]["sampleSpanId"], "slowest");
    // Read from the spans' start and end, as nanoseconds since the epoch in a double.
    let duration = evidence["trace"]["sampleDurationMs"]
        .as_f64()
        .unwrap_or_default();
    assert!((duration - 2100.0).abs() < 0.01, "{duration}");
    assert_eq!(
        evidence["trace"]["performanceFindings"][0]["findingType"],
        "NPlusOneQuery"
    );
    assert_eq!(evidence["trace"]["performanceFindings"][0]["spanCount"], 40);
    assert_eq!(
        evidence["trace"]["codeLocations"],
        json!([{ "filePath": "src/orders/list.ts", "functionName": "listOrders", "lineNumber": 42 }])
    );
    let detail: String = slow.try_get("detailMarkdown")?;
    assert!(
        detail.starts_with("**Slow operation in checkout**"),
        "{detail}"
    );
    assert!(detail.contains("- Operation: `GET /orders`"), "{detail}");
    assert!(
        detail.contains(&format!("- Slowest request: trace `{slowest}`, 2.1\u{a0}s")),
        "{detail}"
    );
    assert!(
        detail.contains("  - Query: `SELECT * FROM orders WHERE id = ?`"),
        "{detail}"
    );
    let trace_id: Option<String> =
        sqlx::query_scalar(r#"SELECT "traceId" FROM "AIInsight" WHERE "_id" = $1"#)
            .bind(slow.try_get::<Uuid, _>("_id")?)
            .fetch_one(&pool)
            .await?;
    assert_eq!(trace_id.as_deref(), Some(slowest));

    let failing = of("TraceFailingOperation")?;
    assert_eq!(
        failing.try_get::<String, _>("title")?,
        "POST /charge in payments fails 30% of the time"
    );
    assert_eq!(failing.try_get::<String, _>("severity")?, "High");
    assert_eq!(
        failing.try_get::<Option<Uuid>, _>("telemetryServiceId")?,
        Some(payments)
    );
    let evidence: Value = failing.try_get("evidence")?;
    assert_eq!(evidence["trace"]["failedSpanCount"], 30);
    assert_eq!(evidence["trace"]["spanCount"], 100);
    assert_eq!(evidence["trace"]["error"]["exceptionType"], "TimeoutError");
    assert_eq!(evidence["trace"]["error"]["statusCode"], "503");
    assert_eq!(evidence["trace"]["error"]["sampleMatches"], 5);
    assert_eq!(evidence["trace"]["error"]["sampleSize"], 5);
    assert_eq!(evidence["trace"]["sampleDurationMs"], 120);
    let detail: String = failing.try_get("detailMarkdown")?;
    assert!(detail.contains("- Failed: 30 (30%)"), "{detail}");
    assert!(
        detail.contains("- In each of the 5 most recent failures"),
        "{detail}"
    );

    let missing = of("TraceMissingTracing")?;
    assert_eq!(
        missing.try_get::<String, _>("title")?,
        "edge's requests have no spans inside them"
    );
    assert_eq!(missing.try_get::<String, _>("severity")?, "Low");
    assert_eq!(
        missing.try_get::<String, _>("fingerprint")?,
        format!("trace-missing-tracing:{edge}:NoChildSpans:")
    );
    let evidence: Value = missing.try_get("evidence")?;
    assert_eq!(evidence["trace"]["gap"], "NoChildSpans");
    assert_eq!(evidence["trace"]["spanCount"], 520);
    assert_eq!(
        evidence["trace"]["topOperations"],
        json!([
            { "name": "GET /", "spanCount": 390 },
            { "name": "POST /login", "spanCount": 130 }
        ])
    );

    // The hour's look is claimed: a second scan in the hour reads no trace again.
    let again = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(again.created, 0, "{again:?}");
    assert_eq!(again.refreshed, 0, "{again:?}");
    Ok(())
}

/// The Profiler's reads, as the Profiles lane asks them: a checkout service whose own
/// `parseOrder` takes 30% of the hour, 5% the day before. It keeps the services it was asked
/// about.
#[derive(Debug, Default)]
struct Profiler {
    asked: parking_lot::Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl TelemetryReads for Profiler {
    async fn trace_spans(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        _trace_id: &str,
        _limit: u32,
    ) -> Result<Vec<TraceSpan>, DbError> {
        Ok(Vec::new())
    }

    async fn log_lines(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        _search: &LogSearch,
    ) -> Result<Vec<LogLine>, DbError> {
        Ok(Vec::new())
    }

    async fn profile_types(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        body: &Value,
    ) -> Result<Value, DbError> {
        for id in body["serviceIds"].as_array().into_iter().flatten() {
            self.asked
                .lock()
                .push(id.as_str().unwrap_or_default().to_string());
        }
        Ok(json!({ "profileTypes": [
            { "profileType": "cpu", "unit": "nanoseconds", "sampleCount": "4000", "profileCount": 40 }
        ] }))
    }

    async fn function_list(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        body: &Value,
    ) -> Result<Value, DbError> {
        // The hour is read with 50 functions, the day before with 200.
        Ok(if body["limit"] == json!(50) {
            json!({ "functions": [
                { "functionName": "parseOrder", "fileName": "src/orders.ts", "frameType": "", "ownValue": 30_000_000, "sampleCount": 300 },
                { "functionName": "JSON.parse", "fileName": "node:internal/json", "frameType": "", "ownValue": 20_000_000, "sampleCount": 200 }
            ], "windowTotal": 100_000_000, "windowSampleCount": 1000 })
        } else {
            json!({ "functions": [
                { "functionName": "parseOrder", "fileName": "src/orders.ts", "frameType": "", "ownValue": 5_000_000, "sampleCount": 50 }
            ], "windowTotal": 100_000_000, "windowSampleCount": 1000 })
        })
    }

    async fn function_focus(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        body: &Value,
    ) -> Result<Value, DbError> {
        // The day before's window ends an hour before the hour's starts.
        let recent = body["endTime"]
            .as_str()
            .and_then(|end| DateTime::parse_from_rfc3339(end).ok())
            .is_some_and(|end| end.with_timezone(&Utc) > Utc::now() - Duration::hours(2));
        // In the hour, two thirds of its time is the runtime's JSON.parse it calls: its own code's
        // share counts it, 30%.
        let (self_value, total, samples, runtime) = if recent {
            (10_000_000, 30_000_000, 300, 20_000_000)
        } else {
            (5_000_000, 5_000_000, 50, 0)
        };
        let children = match runtime {
            0 => json!([]),
            runtime => json!([
                { "functionName": "JSON.parse", "fileName": "node:internal/json", "selfValue": runtime, "totalValue": runtime, "children": [] }
            ]),
        };
        Ok(json!({
            "functionName": "parseOrder", "fileName": "src/orders.ts", "lineNumber": 42,
            "selfValue": self_value, "totalValue": total, "sampleCount": samples,
            "windowTotal": 100_000_000, "windowSampleCount": 1000, "truncated": false,
            "callees": { "functionName": "parseOrder", "fileName": "src/orders.ts", "selfValue": self_value, "totalValue": total, "children": children },
            "callers": { "children": [
                { "functionName": "handleOrder", "fileName": "src/routes.ts", "selfValue": 0, "totalValue": total, "children": [] }
            ] }
        }))
    }
}

fn profile_row(
    project_id: Uuid,
    entity_id: Uuid,
    entity_type: &str,
    start: DateTime<Utc>,
    samples: i32,
) -> Value {
    let end = start + Duration::seconds(10);
    let nanos = |at: DateTime<Utc>| at.timestamp_nanos_opt().unwrap_or(0);
    json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project_id.to_string(),
        "primaryEntityId": entity_id.to_string(),
        "primaryEntityType": entity_type,
        "profileId": Uuid::new_v4().to_string(),
        "startTime": ch_time(start),
        "endTime": ch_time(end),
        "startTimeUnixNano": nanos(start),
        "endTimeUnixNano": nanos(end),
        "durationNano": 10_000_000_000_i64,
        "profileType": "cpu",
        "unit": "nanoseconds",
        "attributes": {},
        "entityKeys": [],
        "sampleCount": samples,
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": start.format("%Y-%m-%d %H:%M:%S").to_string(),
    })
}

/// The Profiles lane reads which services were profiled in ClickHouse and the services and the
/// company AI tools' connections in Postgres, and files slow code for the busiest service only
/// (#14466 finding 6): never a host's profiles, never a company AI tool's private service.
#[tokio::test]
async fn the_profiles_lane_reads_the_profiled_services_and_files_slow_code() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_lane_project(&pool, false, true).await?;
    let checkout = seed_service(&pool, project_id, "checkout").await?;
    let assistant = seed_service(&pool, project_id, "assistant").await?;
    let quiet = seed_service(&pool, project_id, "quiet").await?;
    let host = Uuid::new_v4();
    // The company AI tool's conversations are read by admins only: its service is private.
    sqlx::query(
        r#"INSERT INTO "LlmObservabilityConnection" (version, "projectId", name, provider, secrets,
               "serviceId", "conversationReaders")
           VALUES (1, $1, 'Claude', 'claude-enterprise', '{}', $2, 'admins')"#,
    )
    .bind(project_id)
    .bind(assistant)
    .execute(&pool)
    .await?;

    let now = Utc::now();
    let rows = vec![
        profile_row(
            project_id,
            checkout,
            "OpenTelemetry",
            now - Duration::minutes(30),
            400,
        ),
        profile_row(project_id, checkout, "", now - Duration::minutes(20), 400),
        profile_row(
            project_id,
            assistant,
            "OpenTelemetry",
            now - Duration::minutes(25),
            9000,
        ),
        profile_row(project_id, host, "Host", now - Duration::minutes(25), 9000),
        // Under the hour's floor of samples.
        profile_row(
            project_id,
            quiet,
            "OpenTelemetry",
            now - Duration::minutes(25),
            300,
        ),
        // Before the hour.
        profile_row(
            project_id,
            quiet,
            "OpenTelemetry",
            now - Duration::minutes(90),
            9000,
        ),
    ];
    clickhouse
        .insert_json_each_row_bytes("ProfileItemV3", ndjson(&rows).as_bytes())
        .await?;

    let profiler = Arc::new(Profiler::default());
    let scanner = InsightScanner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        products(&pool, ""),
        None,
    )
    .with_telemetry_reads(Arc::clone(&profiler) as Arc<dyn TelemetryReads>)
    .with_look_claims(Arc::new(ou_cache::LocalCacheBackend::new(1000)));
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(summary.created, 1, "{summary:?}");

    // Only the busiest service of the project's own, profiled enough, was read closely.
    let asked = profiler.asked.lock().clone();
    assert!(!asked.is_empty());
    assert!(
        asked.iter().all(|id| *id == checkout.to_string()),
        "{asked:?}"
    );

    let rows = insights(&pool, project_id).await?;
    assert_eq!(rows.len(), 1);
    let insight = &rows[0];
    assert_eq!(
        insight.try_get::<String, _>("insightType")?,
        "ProfileHotspot"
    );
    assert_eq!(insight.try_get::<String, _>("status")?, "Detected");
    assert_eq!(
        insight.try_get::<String, _>("title")?,
        "parseOrder grew to 30% of the CPU time in checkout, from 5.0%"
    );
    assert_eq!(
        insight.try_get::<String, _>("fingerprint")?,
        format!("profile-hotspot:{checkout}:cpu:parseOrder:src/orders.ts")
    );
    assert_eq!(
        insight.try_get::<Option<Uuid>, _>("telemetryServiceId")?,
        Some(checkout)
    );
    let evidence: Value = insight.try_get("evidence")?;
    assert_eq!(evidence["profile"]["reason"], "Grew");
    assert_eq!(evidence["profile"]["serviceId"], checkout.to_string());

    // The hour's look is claimed: a second scan in the hour reads no profile again.
    let again = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(again.created + again.refreshed, 0, "{again:?}");
    assert_eq!(profiler.asked.lock().len(), asked.len());
    Ok(())
}

/// One log line as the ingest writes it.
fn log_row(
    project_id: Uuid,
    service_id: Uuid,
    severity: &str,
    body: &str,
    trace_id: &str,
    attributes: Value,
    at: DateTime<Utc>,
) -> Value {
    let keys: Vec<String> = attributes
        .as_object()
        .map(|attributes| attributes.keys().cloned().collect())
        .unwrap_or_default();
    json!({
        "_id": Uuid::new_v4().to_string(),
        "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
        "time": ch_time(at),
        "timeUnixNano": at.timestamp_nanos_opt().unwrap_or(0),
        "projectId": project_id.to_string(),
        "primaryEntityId": service_id.to_string(),
        "severityText": severity,
        "severityNumber": if severity == "Error" { 17 } else { 9 },
        "body": body,
        "traceId": trace_id,
        "attributes": attributes,
        "attributeKeys": keys,
        "retentionDate": "2099-01-01 00:00:00"
    })
}

/// The Logs lane reads every service's logs and spans in ClickHouse and the services in
/// Postgres, and files an error logged again and again, failures that write no log line, logs
/// with no trace context and a line that floods a service's logs (#14466 finding 6): once an
/// hour, the look claimed in the cache.
#[tokio::test]
async fn the_logs_lane_files_error_missing_and_noisy_logs() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_lane_project(&pool, false, false).await?;
    sqlx::query(r#"UPDATE "Project" SET "enableLogInsights" = TRUE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let checkout = seed_service(&pool, project_id, "checkout").await?;
    let payments = seed_service(&pool, project_id, "payments").await?;
    let edge = seed_service(&pool, project_id, "edge").await?;
    let chatty = seed_service(&pool, project_id, "chatty").await?;
    let now = Utc::now();
    let mut logs = Vec::new();

    // checkout: one error logged 30 times, where its code says; and 8 errors that carry an
    // exception, which the Exceptions product groups instead.
    for index in 0..30 {
        logs.push(log_row(
            project_id,
            checkout,
            "Error",
            &format!(
                "payment {} failed for order {}",
                4700 + index,
                Uuid::new_v4()
            ),
            "",
            json!({ "code.filepath": "src/pay.ts", "code.lineno": "42", "code.function": "charge" }),
            now - Duration::minutes(40) + Duration::seconds(index * 30),
        ));
    }
    for index in 0..8 {
        logs.push(log_row(
            project_id,
            checkout,
            "Error",
            "TypeError: cannot read properties of undefined",
            "",
            json!({ "exception.type": "TypeError" }),
            now - Duration::minutes(30) + Duration::seconds(index),
        ));
    }

    // payments: 150 lines, every one in a request of its own - none in the failed ones.
    for index in 0..150 {
        logs.push(log_row(
            project_id,
            payments,
            "Information",
            "charge accepted",
            &format!("{:032x}", 90_000 + index),
            json!({}),
            now - Duration::minutes(50) + Duration::seconds(index * 10),
        ));
    }

    // edge: 600 lines, none with a trace id, while it sends spans.
    for index in 0..600 {
        logs.push(log_row(
            project_id,
            edge,
            "Information",
            "request served",
            "",
            json!({}),
            now - Duration::minutes(55) + Duration::seconds(index * 5),
        ));
    }

    // chatty: 14,000 lines, 11,000 of them one Information message.
    for index in 0..14_000 {
        let body = if index % 14 < 11 {
            format!("cache refreshed for tenant {index}")
        } else {
            "user signed in".to_string()
        };
        logs.push(log_row(
            project_id,
            chatty,
            "Information",
            &body,
            "",
            json!({}),
            now - Duration::minutes(55) + Duration::milliseconds(index * 200),
        ));
    }
    clickhouse
        .insert_json_each_row_bytes("LogItemV3", ndjson(&logs).as_bytes())
        .await?;

    let mut spans = Vec::new();
    // payments: 30 of POST /charge's 100 requests fail, saying why - and write no log line.
    for index in 0..100 {
        let failed = index % 10 < 3;
        let trace_id = format!("{:032x}", 1000 + index);
        spans.push(span_row(SpanSeed {
            project_id,
            service_id: payments,
            trace_id: &trace_id,
            span_id: format!("charge{index}"),
            parent_span_id: None,
            name: "POST /charge",
            kind: "SPAN_KIND_SERVER",
            start: now - Duration::minutes(55) + Duration::seconds(index * 25),
            duration_ms: 120,
            status_code: if failed { 2 } else { 1 },
            status_message: "",
            events: if failed {
                json!([{
                    "name": "exception",
                    "time": ch_time(now),
                    "timeUnixNano": 0,
                    "attributes": {
                        "exception.type": "TimeoutError",
                        "exception.message": "payment provider did not answer",
                    },
                }])
            } else {
                json!([])
            },
            attributes: json!({}),
        }));
    }
    // edge: 150 spans.
    for index in 0..150 {
        let trace_id = format!("{:032x}", 7000 + index);
        spans.push(span_row(SpanSeed {
            project_id,
            service_id: edge,
            trace_id: &trace_id,
            span_id: format!("edge{index}"),
            parent_span_id: None,
            name: "GET /",
            kind: "SPAN_KIND_SERVER",
            start: now - Duration::minutes(50) + Duration::seconds(index * 10),
            duration_ms: 10,
            status_code: 1,
            status_message: "",
            events: json!([]),
            attributes: json!({}),
        }));
    }
    clickhouse
        .insert_json_each_row_bytes("SpanItemV3", ndjson(&spans).as_bytes())
        .await?;

    let claims: Arc<dyn ou_cache::AtomicCacheBackend> =
        Arc::new(ou_cache::LocalCacheBackend::new(1000));
    let scanner = InsightScanner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        products(&pool, ""),
        None,
    )
    .with_look_claims(Arc::clone(&claims));
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(summary.created, 4, "{summary:?}");

    let rows = insights(&pool, project_id).await?;
    let of = |fingerprint_start: String| {
        rows.iter()
            .find(|row| {
                row.try_get::<String, _>("fingerprint")
                    .is_ok_and(|fingerprint| fingerprint.starts_with(&fingerprint_start))
            })
            .ok_or(format!("no {fingerprint_start} filed"))
    };

    let error = of(format!("log-error:{checkout}:"))?;
    assert_eq!(
        error.try_get::<String, _>("insightType")?,
        "LogErrorPattern"
    );
    assert_eq!(
        error.try_get::<String, _>("title")?,
        "checkout logged \"payment <num> failed for order <uuid>\" 30 times in an hour"
    );
    assert_eq!(
        error.try_get::<String, _>("fingerprint")?,
        format!("log-error:{checkout}:payment <num> failed for order <uuid>")
    );
    assert_eq!(error.try_get::<String, _>("severity")?, "Medium");
    assert_eq!(error.try_get::<String, _>("status")?, "Detected");
    assert_eq!(
        error.try_get::<Option<Uuid>, _>("telemetryServiceId")?,
        Some(checkout)
    );
    let evidence: Value = error.try_get("evidence")?;
    assert_eq!(evidence["log"]["kind"], "Error");
    assert_eq!(evidence["log"]["patternCount"], 30);
    assert_eq!(evidence["log"]["errorLogCount"], 38);
    assert_eq!(evidence["log"]["logCount"], 38);
    assert_eq!(evidence["log"]["severities"], json!(["Error"]));
    assert_eq!(evidence["log"]["searchText"], "failed for order");
    assert_eq!(
        evidence["log"]["codeLocations"],
        json!([{ "filePath": "src/pay.ts", "functionName": "charge", "lineNumber": 42 }])
    );
    let detail: String = error.try_get("detailMarkdown")?;
    assert!(detail.starts_with("**Error log in checkout**"), "{detail}");
    assert!(
        detail.contains("- In the last hour: 30 times, at Error"),
        "{detail}"
    );
    assert!(detail.contains("- Code: `src/pay.ts:42`"), "{detail}");

    let silent = of(format!("log-missing-logging:{payments}:SilentFailures:"))?;
    assert_eq!(
        silent.try_get::<String, _>("insightType")?,
        "LogMissingLogging"
    );
    assert_eq!(
        silent.try_get::<String, _>("title")?,
        "POST /charge in payments fails without logging"
    );
    assert_eq!(silent.try_get::<String, _>("severity")?, "Medium");
    let evidence: Value = silent.try_get("evidence")?;
    assert_eq!(evidence["log"]["gap"], "SilentFailures");
    assert_eq!(evidence["log"]["operationSpanCount"], 100);
    assert_eq!(evidence["log"]["failedSpanCount"], 30);
    assert_eq!(evidence["log"]["failedSampleSize"], 20);
    assert_eq!(evidence["log"]["error"]["exceptionType"], "TimeoutError");
    assert!(evidence["log"]["sampleTraceId"].is_string());

    let untraced = of(format!("log-missing-logging:{edge}:NoTraceContext:"))?;
    assert_eq!(
        untraced.try_get::<String, _>("title")?,
        "edge's logs carry no trace context"
    );
    assert_eq!(untraced.try_get::<String, _>("severity")?, "Low");
    let evidence: Value = untraced.try_get("evidence")?;
    assert_eq!(evidence["log"]["logCount"], 600);
    assert_eq!(evidence["log"]["tracedLogCount"], 0);
    assert_eq!(evidence["log"]["serviceSpanCount"], 150);

    let noisy = of(format!("log-noisy:{chatty}:"))?;
    assert_eq!(
        noisy.try_get::<String, _>("insightType")?,
        "LogNoisyPattern"
    );
    assert_eq!(
        noisy.try_get::<String, _>("title")?,
        "\"cache refreshed for tenant <num>\" is 79% of chatty's logs"
    );
    let evidence: Value = noisy.try_get("evidence")?;
    assert_eq!(evidence["log"]["patternCount"], 11_000);
    assert_eq!(evidence["log"]["patternPercent"], 78.6);
    assert_eq!(evidence["log"]["sampledLogCount"], 14_000);
    assert_eq!(evidence["log"]["severities"], json!(["Information"]));

    // The hour's look is claimed: a second scan in the hour reads no log again.
    let again = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(again.created + again.refreshed, 0, "{again:?}");
    Ok(())
}

/// One data point as the ingest writes it: `point` holds its kind's own columns.
fn metric_row(
    project_id: Uuid,
    entity: &str,
    name: &str,
    at: DateTime<Utc>,
    attributes: Value,
    point: Value,
) -> Value {
    let mut row = json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project_id.to_string(),
        "primaryEntityId": entity,
        "primaryEntityType": "Service",
        "name": name,
        "time": ch_time(at),
        "timeUnixNano": at.timestamp_nanos_opt().unwrap_or(0),
        "attributes": attributes,
        "entityKeys": [],
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
    });
    for (key, value) in point.as_object().into_iter().flatten() {
        row[key] = value.clone();
    }
    row
}

/// A metric the catalog records for a service.
async fn seed_metric_type(
    pool: &PgPool,
    project_id: Uuid,
    service_id: Uuid,
    name: &str,
    unit: Option<&str>,
) -> Result<(), sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MetricType" ("_id", "version", "projectId", "name", "unit")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(unit)
    .execute(pool)
    .await?;
    sqlx::query(r#"INSERT INTO "MetricTypeService" ("metricTypeId", "serviceId") VALUES ($1, $2)"#)
        .bind(id)
        .bind(service_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// The start of the hour that a look at the metrics reads: the clock hour before the scan's. The
/// seed and the scans stay in one hour.
async fn hour_of_metrics() -> Result<DateTime<Utc>, &'static str> {
    let into_hour = Utc::now().timestamp().rem_euclid(3600);
    if into_hour >= 3540 {
        tokio::time::sleep(std::time::Duration::from_secs(
            u64::try_from(3601 - into_hour).unwrap_or(61),
        ))
        .await;
    }
    let hour = Utc::now().timestamp().div_euclid(3600) * 3600 - 3600;
    DateTime::<Utc>::from_timestamp(hour, 0).ok_or("no hour")
}

/// The Metrics lane reads the hour that ended last from the metrics' hourly rollup and the
/// metric table in ClickHouse, the spans of the services that send none, and the metric catalog
/// in Postgres, and files a high-cardinality metric, metric names with ids in them, a histogram
/// whose buckets do not fit, a busy service with no metrics and one with no request metrics
/// (#14466 finding 6): once an hour, the look claimed in the cache.
#[tokio::test]
async fn the_metrics_lane_files_cardinality_buckets_and_missing_metrics() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let hour_start = hour_of_metrics().await?;

    let project_id = seed_lane_project(&pool, false, false).await?;
    sqlx::query(r#"UPDATE "Project" SET "enableMetricInsights" = TRUE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let checkout = seed_service(&pool, project_id, "checkout").await?;
    let payments = seed_service(&pool, project_id, "payments").await?;
    let edge = seed_service(&pool, project_id, "edge").await?;
    let legacy = seed_service(&pool, project_id, "legacy").await?;
    let orders = seed_service(&pool, project_id, "orders").await?;
    sqlx::query(r#"UPDATE "Service" SET "telemetrySdkLanguage" = 'go' WHERE "_id" = $1"#)
        .bind(edge)
        .execute(&pool)
        .await?;
    // The catalog: checkout's metric and its unit; legacy sent a metric once, and orders a
    // request metric - neither is missing what it sent before.
    seed_metric_type(
        &pool,
        project_id,
        checkout,
        "http.client.duration",
        Some("ms"),
    )
    .await?;
    seed_metric_type(&pool, project_id, legacy, "legacy.requests", None).await?;
    seed_metric_type(
        &pool,
        project_id,
        orders,
        "http.server.request.duration",
        Some("s"),
    )
    .await?;

    let mut metrics = Vec::new();
    // checkout: a gauge recorded with a user id on every point.
    for index in 0..1200 {
        metrics.push(metric_row(
            project_id,
            &checkout.to_string(),
            "http.client.duration",
            hour_start + Duration::minutes(5) + Duration::seconds(index),
            json!({ "user.id": format!("{}", 100_000 + index), "http.method": "GET" }),
            json!({ "metricPointType": "Gauge", "value": 12.5 }),
        ));
    }
    // checkout: a histogram on the SDKs' default buckets, made for milliseconds, recording
    // seconds: 95% of its values fall in its smallest bucket.
    let default_bounds =
        json!([0, 5, 10, 25, 50, 75, 100, 250, 500, 750, 1000, 2500, 5000, 7500, 10000]);
    for index in 0..1000 {
        let mut buckets = vec![0; 16];
        let (bucket, min, max) = if index % 20 == 0 {
            (2, 6.0, 8.0)
        } else {
            (1, 0.002, 0.004)
        };
        buckets[bucket] = 1;
        metrics.push(metric_row(
            project_id,
            &checkout.to_string(),
            "orders.placed",
            hour_start + Duration::minutes(10) + Duration::seconds(index),
            json!({}),
            json!({
                "metricPointType": "Histogram", "aggregationTemporality": "Delta",
                "count": 1, "sum": min, "min": min, "max": max,
                "bucketCounts": buckets, "explicitBounds": default_bounds,
            }),
        ));
    }
    // payments: a metric named for each job it runs.
    for job in 0..60 {
        metrics.push(metric_row(
            project_id,
            &payments.to_string(),
            &format!("job.{}.duration", 1001 + job),
            hour_start + Duration::minutes(20) + Duration::seconds(job),
            json!({}),
            json!({ "metricPointType": "Gauge", "value": 3.0 }),
        ));
    }
    // orders: a queue gauge of its own.
    for index in 0..5 {
        metrics.push(metric_row(
            project_id,
            &orders.to_string(),
            "orders.queue",
            hour_start + Duration::minutes(25) + Duration::seconds(index),
            json!({}),
            json!({ "metricPointType": "Gauge", "value": 1.0 }),
        ));
    }
    // A host's metric: no service's.
    for index in 0..1000 {
        metrics.push(metric_row(
            project_id,
            "host-1",
            "cpu.usage",
            hour_start + Duration::minutes(30) + Duration::seconds(index),
            json!({}),
            json!({ "metricPointType": "Gauge", "value": 0.5 }),
        ));
    }
    clickhouse
        .insert_json_each_row_bytes("MetricItemV3", ndjson(&metrics).as_bytes())
        .await?;

    let mut spans = Vec::new();
    for (service_id, count, name, attributes) in [
        // payments and orders serve HTTP requests; edge's are served, but it sends no metric.
        (
            payments,
            1100,
            "POST /charge",
            json!({ "http.request.method": "POST" }),
        ),
        (
            orders,
            1100,
            "GET /orders",
            json!({ "http.request.method": "GET" }),
        ),
        (edge, 1200, "GET /", json!({})),
        (legacy, 1200, "GET /legacy", json!({})),
    ] {
        for index in 0..count {
            let trace_id = format!("{:032x}", index);
            spans.push(span_row(SpanSeed {
                project_id,
                service_id,
                trace_id: &trace_id,
                span_id: format!("{service_id}-{index}"),
                parent_span_id: None,
                name,
                kind: "SPAN_KIND_SERVER",
                start: hour_start + Duration::minutes(2) + Duration::seconds(index * 2),
                duration_ms: 15,
                status_code: 1,
                status_message: "",
                events: json!([]),
                attributes: attributes.clone(),
            }));
        }
    }
    clickhouse
        .insert_json_each_row_bytes("SpanItemV3", ndjson(&spans).as_bytes())
        .await?;

    let claims: Arc<dyn ou_cache::AtomicCacheBackend> =
        Arc::new(ou_cache::LocalCacheBackend::new(1000));
    let scanner = InsightScanner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        products(&pool, ""),
        None,
    )
    .with_look_claims(Arc::clone(&claims));
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(summary.created, 5, "{summary:?}");

    let rows = insights(&pool, project_id).await?;
    let of = |fingerprint: String| {
        rows.iter()
            .find(|row| row.try_get::<String, _>("fingerprint").ok() == Some(fingerprint.clone()))
            .ok_or(format!("no {fingerprint} filed"))
    };
    let window_start = hour_start.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();

    let attribute = of(format!(
        "metric-high-cardinality:{checkout}:attribute:http.client.duration"
    ))?;
    assert_eq!(
        attribute.try_get::<String, _>("insightType")?,
        "MetricHighCardinality"
    );
    assert_eq!(
        attribute.try_get::<String, _>("title")?,
        "http.client.duration in checkout records 1,200 different user.id values an hour"
    );
    assert_eq!(attribute.try_get::<String, _>("severity")?, "Low");
    assert_eq!(attribute.try_get::<String, _>("status")?, "Detected");
    assert_eq!(
        attribute.try_get::<Option<Uuid>, _>("telemetryServiceId")?,
        Some(checkout)
    );
    let evidence: Value = attribute.try_get("evidence")?;
    assert_eq!(evidence["metric"]["windowStartTime"], json!(window_start));
    assert_eq!(evidence["metric"]["dataPointCount"], 1200);
    assert_eq!(evidence["metric"]["attributeKey"], "user.id");
    assert_eq!(evidence["metric"]["attributeValueCount"], 1200);
    assert_eq!(evidence["metric"]["valueShape"], "Number");
    assert_eq!(evidence["metric"]["unit"], "ms");
    // The attribute's values are never kept: only what they look like.
    assert!(!evidence.to_string().contains("100000"), "{evidence}");
    let detail: String = attribute.try_get("detailMarkdown")?;
    assert!(
        detail.starts_with("**High-cardinality metric in checkout**"),
        "{detail}"
    );
    assert!(
        detail.contains("- Attribute: `user.id`, 1,200 different values"),
        "{detail}"
    );

    let histogram = of(format!("metric-histogram-buckets:{checkout}:orders.placed"))?;
    assert_eq!(
        histogram.try_get::<String, _>("title")?,
        "orders.placed in checkout puts 95% of its values in its smallest bucket"
    );
    assert_eq!(histogram.try_get::<String, _>("severity")?, "Low");
    let evidence: Value = histogram.try_get("evidence")?;
    assert_eq!(evidence["metric"]["bucketProblem"], "BelowSmallestBucket");
    assert_eq!(evidence["metric"]["bucketShare"], 95);
    assert_eq!(evidence["metric"]["valueCount"], 1000);
    assert_eq!(evidence["metric"]["boundCount"], 15);
    assert_eq!(evidence["metric"]["smallestBound"], 5);
    assert_eq!(evidence["metric"]["largestBound"], 10000);
    assert_eq!(evidence["metric"]["hasDefaultBounds"], true);
    assert_eq!(evidence["metric"]["minValue"], 0.002);
    assert_eq!(evidence["metric"]["maxValue"], 8);
    let detail: String = histogram.try_get("detailMarkdown")?;
    assert!(
        detail.contains("- Buckets: 15 bounds, from 5 to 10,000 - the OpenTelemetry SDKs' default ones, made for milliseconds"),
        "{detail}"
    );

    let names = of(format!(
        "metric-high-cardinality:{payments}:name:job.{{id}}.duration"
    ))?;
    assert_eq!(
        names.try_get::<String, _>("title")?,
        "payments sends 60 metrics named like job.{id}.duration"
    );
    let evidence: Value = names.try_get("evidence")?;
    assert_eq!(evidence["metric"]["shape"], "Name");
    assert_eq!(evidence["metric"]["nameCount"], 60);
    assert_eq!(evidence["metric"]["dataPointCount"], 60);

    let missing = of(format!("metric-missing-metrics:{edge}"))?;
    assert_eq!(
        missing.try_get::<String, _>("title")?,
        "edge sends traces but no metrics"
    );
    assert_eq!(missing.try_get::<String, _>("severity")?, "Low");
    let evidence: Value = missing.try_get("evidence")?;
    assert_eq!(evidence["metric"]["spanCount"], 1200);
    assert_eq!(evidence["metric"]["failedSpanCount"], 0);
    assert_eq!(
        evidence["metric"]["topOperations"],
        json!([{ "name": "GET /", "spanCount": 1200 }])
    );
    assert_eq!(evidence["metric"]["sdkLanguage"], "go");
    let detail: String = missing.try_get("detailMarkdown")?;
    assert!(detail.contains("- Telemetry SDK: Go"), "{detail}");

    let request = of(format!("metric-missing-request-metrics:{payments}"))?;
    assert_eq!(
        request.try_get::<String, _>("title")?,
        "payments sends no metrics for the HTTP requests it handles"
    );
    let evidence: Value = request.try_get("evidence")?;
    assert_eq!(evidence["metric"]["servedProtocols"], json!(["Http"]));
    assert_eq!(
        evidence["metric"]["sentMetricNames"],
        json!(["job.{id}.duration"])
    );
    assert_eq!(evidence["metric"]["sentMetricCount"], 60);
    assert_eq!(
        evidence["metric"]["topOperations"],
        json!([{ "name": "POST /charge", "spanCount": 1100 }])
    );

    // Nothing of the host's, of legacy's stopped metrics, or of orders' stopped request metrics.
    assert_eq!(rows.len(), 5);
    assert!(rows.iter().all(|row| {
        row.try_get::<String, _>("fingerprint")
            .is_ok_and(|fingerprint| {
                !fingerprint.contains("host-1")
                    && !fingerprint.contains(&legacy.to_string())
                    && !fingerprint.contains(&orders.to_string())
            })
    }));

    // The hour's look is claimed: a second scan in the hour reads no metric again.
    let again = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(again.created + again.refreshed, 0, "{again:?}");
    Ok(())
}

/// AI Insights' metric drift and data drift read two weeks of the project's metrics, from the
/// hourly rollup and from the metric table, and file a metric whose mean moved half its size and
/// a table whose rows moved a fifth (#14466 finding 6): once a day, each look claimed in the
/// cache.
#[tokio::test]
async fn ai_insights_files_metric_and_data_drift_once_a_day() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_project(&pool, true, false).await?;
    let (store, table) = about::seed_table(&pool, project_id).await?;
    let now = Utc::now();
    let mut metrics = Vec::new();
    for index in 0..150 {
        // A queue's depth: a mean of 100 the week before, 162 this week.
        for (days_ago, value) in [(10, 100.0), (2, 162.0)] {
            metrics.push(metric_row(
                project_id,
                "queue-worker",
                "queue.depth",
                now - Duration::days(days_ago) + Duration::minutes(index),
                json!({}),
                json!({ "metricPointType": "Gauge", "value": value }),
            ));
        }
        // A table's rows: 100 the week before, 70 this week.
        for (days_ago, value) in [(10, 100.0), (3, 70.0)] {
            metrics.push(metric_row(
                project_id,
                "store-1",
                "oneuptime.data.table.row_count",
                now - Duration::days(days_ago) + Duration::minutes(index * 10),
                json!({ "oneuptime.data.table.id": table, "oneuptime.data.table.key": "public.orders" }),
                json!({ "metricPointType": "Gauge", "value": value }),
            ));
        }
    }
    clickhouse
        .insert_json_each_row_bytes("MetricItemV3", ndjson(&metrics).as_bytes())
        .await?;

    let claims: Arc<dyn ou_cache::AtomicCacheBackend> =
        Arc::new(ou_cache::LocalCacheBackend::new(1000));
    let scanner = InsightScanner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        products(&pool, ""),
        None,
    )
    .with_look_claims(Arc::clone(&claims));
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(summary.created, 2, "{summary:?}");

    let rows = insights(&pool, project_id).await?;
    let drift = rows
        .iter()
        .find(|row| row.try_get::<String, _>("insightType").ok().as_deref() == Some("MetricDrift"))
        .ok_or("no metric drift filed")?;
    assert_eq!(
        drift.try_get::<String, _>("title")?,
        "Metric drift: queue.depth +62% week-over-week"
    );
    assert_eq!(
        drift.try_get::<String, _>("fingerprint")?,
        "metric-drift:queue.depth:queue-worker"
    );
    assert_eq!(drift.try_get::<String, _>("severity")?, "Low");
    let evidence: Value = drift.try_get("evidence")?;
    assert_eq!(evidence["metricDrift"]["recentWeekMean"], 162);
    assert_eq!(evidence["metricDrift"]["priorWeekMean"], 100);
    assert_eq!(evidence["metricDrift"]["recentSampleCount"], 150);
    assert_eq!(evidence["metricDrift"]["primaryEntityId"], "queue-worker");
    // No resource of the project has that name for an id.
    assert_eq!(about_of(drift)?, (None, None, None));

    let data = rows
        .iter()
        .find(|row| row.try_get::<String, _>("insightType").ok().as_deref() == Some("DataDrift"))
        .ok_or("no data drift filed")?;
    assert_eq!(
        data.try_get::<String, _>("title")?,
        "Rows in public.orders moved -30% in a week"
    );
    assert_eq!(
        data.try_get::<String, _>("fingerprint")?,
        format!("data-drift:oneuptime.data.table.row_count:{table}")
    );
    let of_table = (Some("DataAsset".to_string()), Some(table), Some(store));
    assert_eq!(about_of(data)?, of_table);
    let evidence: Value = data.try_get("evidence")?;
    assert_eq!(evidence["dataDrift"]["subject"], "public.orders");
    assert_eq!(evidence["dataDrift"]["recentMean"], 70);

    // The day's looks are claimed: a second scan reads no two weeks again.
    let again = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(again.created + again.refreshed, 0, "{again:?}");
    Ok(())
}

/// Hardened MetricDrift (#14347): excludes monotonic/cumulative counters (from both ClickHouse
/// `MetricItemV3` and PostgreSQL `"MetricType"`), uptime series, near-zero idle jitter,
/// high-variance bursty series (via `MetricBaselineHourly`'s `stddevPopMerge` and quantiles), and
/// ephemeral/unattached containers or pod UIDs, while still filing genuine step-change
/// regressions on stable workloads.
#[tokio::test]
async fn ai_insights_metric_drift_excludes_counters_uptime_jitter_bursty_and_ephemeral_containers(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_project(&pool, true, false).await?;
    let now = Utc::now();

    // Seed PostgreSQL `"MetricType"` catalog entries for unit + monotonicity metadata.
    for (name, unit, is_monotonic, temporality) in [
        ("custom.requests", Some("1"), Some(true), Some("Cumulative")),
        ("container.cpu.utilization", Some("1"), Some(false), None),
        ("http.server.duration", Some("ms"), Some(false), None),
        ("container.memory.percent", Some("%"), Some(false), None),
    ] {
        sqlx::query(
            r#"INSERT INTO "MetricType" ("_id", "version", "projectId", "name", "unit", "isMonotonic", "aggregationTemporality")
               VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(name)
        .bind(unit)
        .bind(is_monotonic)
        .bind(temporality)
        .execute(&pool)
        .await?;
    }

    let stable_service_id = Uuid::new_v4().to_string();
    let stable_docker_host_id = Uuid::new_v4().to_string();
    let unattached_docker_host_id = Uuid::new_v4().to_string();
    let oneoff_docker_host_id = Uuid::new_v4().to_string();
    let ephemeral_pod_uid = Uuid::new_v4().to_string();

    let mut metrics = Vec::new();
    for index in 0..150_i64 {
        let prior_at = now - Duration::days(10) + Duration::minutes(index);
        let recent_at = now - Duration::days(2) + Duration::minutes(index);
        let small_jitter = ((index % 5) - 2) as f64; // -2, -1, 0, +1, +2

        // 1. Uptime clock (`container.uptime`) growing monotonically across weeks -> EXCLUDED.
        for (at, value) in [
            (prior_at, 100_000.0 + index as f64 * 60.0),
            (recent_at, 800_000.0 + index as f64 * 60.0),
        ] {
            metrics.push(metric_row(
                project_id,
                &stable_docker_host_id,
                "container.uptime",
                at,
                json!({ "resource.container.label.com.docker.compose.service": "api" }),
                json!({ "primaryEntityType": "DockerHost", "metricPointType": "Gauge", "value": value }),
            ));
        }

        // 2. Cumulative counter (`container.cpu.usage.total`, Sum + isMonotonic + Cumulative) -> EXCLUDED.
        for (at, value) in [
            (prior_at, 50_000.0 + index as f64 * 10.0),
            (recent_at, 200_000.0 + index as f64 * 10.0),
        ] {
            metrics.push(metric_row(
                project_id,
                &stable_docker_host_id,
                "container.cpu.usage.total",
                at,
                json!({ "resource.container.label.com.docker.compose.service": "api" }),
                json!({
                    "primaryEntityType": "DockerHost",
                    "metricPointType": "Sum",
                    "isMonotonic": true,
                    "aggregationTemporality": "Cumulative",
                    "value": value,
                }),
            ));
        }

        // 3. Non-obvious metric name marked monotonic+cumulative in PostgreSQL `"MetricType"` -> EXCLUDED.
        for (at, value) in [(prior_at, 10_000.0), (recent_at, 25_000.0)] {
            metrics.push(metric_row(
                project_id,
                &stable_service_id,
                "custom.requests",
                at,
                json!({}),
                json!({
                    "primaryEntityType": "OpenTelemetry",
                    "serviceEntityKey": "ek-svc-1",
                    "metricPointType": "Gauge",
                    "value": value,
                }),
            ));
        }

        // 4. Idle container gauge near-zero jitter (`0.01 -> 0.02`, +100% ratio) -> EXCLUDED.
        for (at, value) in [(prior_at, 0.01), (recent_at, 0.02)] {
            metrics.push(metric_row(
                project_id,
                &stable_docker_host_id,
                "container.cpu.utilization",
                at,
                json!({ "resource.container.label.com.docker.compose.service": "api" }),
                json!({
                    "primaryEntityType": "DockerHost",
                    "containerEntityKey": "ek-compose-1",
                    "metricPointType": "Gauge",
                    "value": value,
                }),
            ));
        }

        // 5. High-variance spiky batch CPU: prior 30% spikes (mean ~32, stddev ~41),
        //    recent 50% spikes (mean ~50, +56%, stddev ~45) -> separation ~0.42σ < 1.0σ -> EXCLUDED.
        let prior_burst = if index % 10 < 3 { 95.0 } else { 5.0 };
        let recent_burst = if index % 10 < 5 { 95.0 } else { 5.0 };
        for (at, value) in [(prior_at, prior_burst), (recent_at, recent_burst)] {
            metrics.push(metric_row(
                project_id,
                &stable_service_id,
                "batch.cpu.percent",
                at,
                json!({}),
                json!({
                    "primaryEntityType": "OpenTelemetry",
                    "serviceEntityKey": "ek-svc-1",
                    "metricPointType": "Gauge",
                    "value": value,
                }),
            ));
        }

        // 6. Unattached ephemeral container on a DockerHost (no compose/deployment/service) -> EXCLUDED.
        for (at, value) in [(prior_at, 30.0), (recent_at, 80.0)] {
            metrics.push(metric_row(
                project_id,
                &unattached_docker_host_id,
                "container.memory.percent",
                at,
                json!({ "resource.container.id": "a1b2c3d4e5f6" }),
                json!({
                    "primaryEntityType": "DockerHost",
                    "containerEntityKey": "ek-unattached-1",
                    "metricPointType": "Gauge",
                    "value": value,
                }),
            ));
        }

        // 7. Docker Compose one-off container (`com.docker.compose.oneoff = "True"`) -> EXCLUDED.
        for (at, value) in [(prior_at, 30.0), (recent_at, 80.0)] {
            metrics.push(metric_row(
                project_id,
                &oneoff_docker_host_id,
                "container.memory.percent",
                at,
                json!({
                    "resource.container.label.com.docker.compose.service": "migrate",
                    "resource.container.label.com.docker.compose.oneoff": "True",
                }),
                json!({
                    "primaryEntityType": "DockerHost",
                    "containerEntityKey": "ek-oneoff-1",
                    "metricPointType": "Gauge",
                    "value": value,
                }),
            ));
        }

        // 8. Series keyed by an ephemeral Kubernetes pod UID -> EXCLUDED.
        for (at, value) in [(prior_at, 30.0), (recent_at, 80.0)] {
            metrics.push(metric_row(
                project_id,
                &ephemeral_pod_uid,
                "container.memory.percent",
                at,
                json!({
                    "resource.k8s.pod.uid": ephemeral_pod_uid,
                    "resource.k8s.deployment.name": "api",
                }),
                json!({
                    "primaryEntityType": "KubernetesCluster",
                    "k8sPodEntityKey": "ek-pod-1",
                    "metricPointType": "Gauge",
                    "value": value,
                }),
            ));
        }

        // 9. Genuine low-variance step-change latency regression on a stable service -> DETECTED!
        for (at, value) in [
            (prior_at, 100.0 + small_jitter * 2.0),
            (recent_at, 170.0 + small_jitter * 2.0),
        ] {
            metrics.push(metric_row(
                project_id,
                &stable_service_id,
                "http.server.duration",
                at,
                json!({}),
                json!({
                    "primaryEntityType": "OpenTelemetry",
                    "serviceEntityKey": "ek-svc-1",
                    "metricPointType": "Gauge",
                    "value": value,
                }),
            ));
        }

        // 10. Genuine memory regression on a stable Docker Compose workload -> DETECTED!
        for (at, value) in [
            (prior_at, 30.0 + small_jitter),
            (recent_at, 80.0 + small_jitter),
        ] {
            metrics.push(metric_row(
                project_id,
                &stable_docker_host_id,
                "container.memory.percent",
                at,
                json!({
                    "resource.container.id": "fedcba987654",
                    "resource.container.label.com.docker.compose.service": "api",
                }),
                json!({
                    "primaryEntityType": "DockerHost",
                    "containerEntityKey": "ek-compose-1",
                    "metricPointType": "Gauge",
                    "value": value,
                }),
            ));
        }
    }

    clickhouse
        .insert_json_each_row_bytes("MetricItemV3", ndjson(&metrics).as_bytes())
        .await?;

    let claims: Arc<dyn ou_cache::AtomicCacheBackend> =
        Arc::new(ou_cache::LocalCacheBackend::new(1000));
    let scanner = InsightScanner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        products(&pool, ""),
        None,
    )
    .with_look_claims(Arc::clone(&claims));
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(summary.created, 2, "{summary:?}");

    let rows = insights(&pool, project_id).await?;
    let mut fingerprints: Vec<String> = rows
        .iter()
        .filter(|row| {
            row.try_get::<String, _>("insightType").ok().as_deref() == Some("MetricDrift")
        })
        .map(|row| row.try_get::<String, _>("fingerprint"))
        .collect::<Result<_, _>>()?;
    fingerprints.sort();
    let mut expected = vec![
        format!("metric-drift:container.memory.percent:{stable_docker_host_id}"),
        format!("metric-drift:http.server.duration:{stable_service_id}"),
    ];
    expected.sort();
    assert_eq!(fingerprints, expected);

    let latency_row = rows
        .iter()
        .find(|row| {
            row.try_get::<String, _>("fingerprint").ok().as_deref()
                == Some(format!("metric-drift:http.server.duration:{stable_service_id}").as_str())
        })
        .ok_or("no http.server.duration drift filed")?;
    let latency_evidence: Value = latency_row.try_get("evidence")?;
    assert!(
        latency_evidence["metricDrift"]["stddevSeparation"]
            .as_f64()
            .is_some_and(|s| s > 10.0),
        "expected strong statistical separation in evidence: {latency_evidence}"
    );
    Ok(())
}

/// AI Insights' trace latency regression reads each service's p99 over the last hour and the
/// 24 hours before from the span table's projection, and drills a regressed service down to
/// its slowest operation's slowest trace and what that trace's span tree says (#14466 finding
/// 6).
#[tokio::test]
async fn ai_insights_files_a_trace_latency_regression_with_its_slowest_trace() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_project(&pool, true, false).await?;
    let checkout = seed_service(&pool, project_id, "checkout").await?;
    let steady = seed_service(&pool, project_id, "steady").await?;
    let now = Utc::now();
    let mut spans = Vec::new();
    let root = |trace: usize, name: &'static str, service_id: Uuid, start, duration_ms| {
        (
            format!("{trace:032x}"),
            name,
            service_id,
            start,
            duration_ms,
        )
    };
    let mut roots = Vec::new();
    // The day before: GET /orders took 400 ms, in both services.
    for index in 0..200 {
        for (offset, service_id) in [(0, checkout), (10_000, steady)] {
            roots.push(root(
                offset + index,
                "GET /orders",
                service_id,
                now - Duration::hours(24) + Duration::minutes(index as i64 * 5),
                400,
            ));
        }
    }
    // The last hour: checkout's took 2.4 s, its slowest 2.5 s; steady's are as they were.
    for index in 0..120 {
        roots.push(root(
            20_000 + index,
            "GET /orders",
            checkout,
            now - Duration::minutes(50) + Duration::seconds(index as i64 * 20),
            if index == 119 { 2500 } else { 2400 },
        ));
        roots.push(root(
            30_000 + index,
            "GET /orders",
            steady,
            now - Duration::minutes(50) + Duration::seconds(index as i64 * 20),
            400,
        ));
    }
    for (trace_id, name, service_id, start, duration_ms) in &roots {
        spans.push(span_row(SpanSeed {
            project_id,
            service_id: *service_id,
            trace_id,
            span_id: format!("root-{trace_id}"),
            parent_span_id: None,
            name,
            kind: "SPAN_KIND_SERVER",
            start: *start,
            duration_ms: *duration_ms,
            status_code: 1,
            status_message: "",
            events: json!([]),
            attributes: json!({ "http.request.method": "GET" }),
        }));
    }
    // The slowest request loads each order on its own: an N+1 the span tree tells.
    let (slow_trace, _, _, slow_start, _) = roots
        .iter()
        .find(|(_, _, service_id, _, duration_ms)| *service_id == checkout && *duration_ms == 2500)
        .cloned()
        .ok_or("no slowest request")?;
    let slow_parent = format!("root-{slow_trace}");
    for index in 0..30 {
        spans.push(span_row(SpanSeed {
            project_id,
            service_id: checkout,
            trace_id: &slow_trace,
            span_id: format!("q{index}"),
            parent_span_id: Some(&slow_parent),
            name: "SELECT order",
            kind: "SPAN_KIND_CLIENT",
            start: slow_start + Duration::milliseconds(10 + index * 80),
            duration_ms: 70,
            status_code: 1,
            status_message: "",
            events: json!([]),
            attributes: json!({
                "db.system": "postgresql",
                "db.statement": format!("SELECT * FROM orders WHERE id = {index}"),
                "code.function": "loadOrder",
                "code.filepath": "src/orders.ts",
            }),
        }));
    }
    clickhouse
        .insert_json_each_row_bytes("SpanItemV3", ndjson(&spans).as_bytes())
        .await?;

    let scanner = InsightScanner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        products(&pool, ""),
        None,
    );
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(summary.created, 1, "{summary:?}");

    let rows = insights(&pool, project_id).await?;
    let regression = rows.first().ok_or("no regression filed")?;
    assert_eq!(
        regression.try_get::<String, _>("insightType")?,
        "TraceLatencyRegression"
    );
    let title: String = regression.try_get("title")?;
    assert!(
        title.starts_with("Latency regression: p99 ")
            && title.ends_with("x on GET /orders in checkout"),
        "{title}"
    );
    assert_eq!(regression.try_get::<String, _>("severity")?, "High");
    assert_eq!(
        regression.try_get::<String, _>("fingerprint")?,
        format!("latency:{checkout}:GET /orders")
    );
    assert_eq!(
        regression.try_get::<Option<Uuid>, _>("telemetryServiceId")?,
        Some(checkout)
    );
    let evidence: Value = regression.try_get("evidence")?;
    assert_eq!(evidence["latency"]["baselineP99Ms"], 400);
    assert_eq!(evidence["latency"]["operationName"], "GET /orders");
    assert_eq!(evidence["latency"]["sampleTraceId"], json!(slow_trace));
    let found: Vec<&str> = evidence["latency"]["performanceFindings"]
        .as_array()
        .map(|findings| {
            findings
                .iter()
                .filter_map(|finding| finding["findingType"].as_str())
                .collect()
        })
        .unwrap_or_default();
    assert!(found.contains(&"NPlusOneQuery"), "{found:?}");
    let detail: String = regression.try_get("detailMarkdown")?;
    assert!(
        detail.starts_with("**Trace latency regression detected**\n\n- Service: checkout\n"),
        "{detail}"
    );
    assert!(
        detail.contains("## Span-tree findings (representative trace)"),
        "{detail}"
    );
    Ok(())
}

/// Checkout's requests around a deploy: before it every one succeeded, after it one in five failed.
fn requests_around(deployed: DateTime<Utc>, project_id: Uuid, checkout: Uuid) -> Vec<Value> {
    let mut spans = Vec::new();
    for index in 0..600_i64 {
        for (offset, before) in [(0, true), (1_000_000, false)] {
            let start = if before {
                deployed - Duration::minutes(29) + Duration::seconds(index * 2)
            } else {
                deployed + Duration::minutes(1) + Duration::seconds(index * 2)
            };
            let trace_id = format!("{:032x}", offset + index);
            spans.push(span_row(SpanSeed {
                project_id,
                service_id: checkout,
                trace_id: &trace_id,
                span_id: format!("span-{offset}-{index}"),
                parent_span_id: None,
                name: "POST /checkout",
                kind: "SPAN_KIND_SERVER",
                start,
                duration_ms: 50,
                status_code: if !before && index % 5 == 0 { 2 } else { 1 },
                status_message: "",
                events: json!([]),
                attributes: json!({}),
            }));
        }
    }
    spans
}

/// AI Insights' deploy regression reads the changes recorded an hour ago, and its service's
/// spans in the 30 minutes on either side of each, and files a service whose requests began to
/// fail right after a deploy, naming the deploy (#14466 finding 6): each change checked once,
/// the check kept in the cache.
#[tokio::test]
async fn ai_insights_files_a_service_that_got_worse_right_after_a_deploy() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_project(&pool, true, false).await?;
    let checkout = seed_service(&pool, project_id, "checkout").await?;
    let now = Utc::now();
    let deployed = now - Duration::minutes(60);
    let change_id = Uuid::new_v4().to_string();
    let mut changes = Vec::new();
    for (id, source) in [(change_id.as_str(), "github"), ("own-fix", "oneuptime-ai")] {
        changes.push(json!({
            "_id": id,
            "projectId": project_id.to_string(),
            "primaryEntityId": checkout.to_string(),
            "primaryEntityType": "Service",
            "time": ch_time(deployed),
            "eventType": "deployment",
            "title": "Deploy checkout v2.4.1",
            "attributes": {
                "service.version": "v2.4.1",
                "oneuptime.change.previous_version": "v2.4.0",
                "deployment.environment.name": "production",
                "oneuptime.change.source": source,
            },
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": deployed.format("%Y-%m-%d %H:%M:%S").to_string(),
        }));
    }
    clickhouse
        .insert_json_each_row_bytes("ChangeEventV1", ndjson(&changes).as_bytes())
        .await?;

    let spans = requests_around(deployed, project_id, checkout);
    clickhouse
        .insert_json_each_row_bytes("SpanItemV3", ndjson(&spans).as_bytes())
        .await?;

    let claims: Arc<dyn ou_cache::AtomicCacheBackend> =
        Arc::new(ou_cache::LocalCacheBackend::new(1000));
    let scanner = InsightScanner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        products(&pool, ""),
        None,
    )
    .with_look_claims(Arc::clone(&claims));
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(summary.created, 1, "{summary:?}");

    let rows = insights(&pool, project_id).await?;
    let regression = rows.first().ok_or("no regression filed")?;
    assert_eq!(
        regression.try_get::<String, _>("insightType")?,
        "DeployRegression"
    );
    assert_eq!(
        regression.try_get::<String, _>("title")?,
        "checkout got worse right after deploying v2.4.1"
    );
    assert_eq!(
        regression.try_get::<String, _>("fingerprint")?,
        format!("deploy-regression:{checkout}:{change_id}")
    );
    assert_eq!(regression.try_get::<String, _>("severity")?, "High");
    assert_eq!(
        regression.try_get::<Option<Uuid>, _>("telemetryServiceId")?,
        Some(checkout)
    );
    let evidence: Value = regression.try_get("evidence")?;
    let regression_evidence = &evidence["deployRegression"];
    assert_eq!(regression_evidence["version"], "v2.4.1");
    assert_eq!(regression_evidence["previousVersion"], "v2.4.0");
    assert_eq!(regression_evidence["environment"], "production");
    assert_eq!(regression_evidence["before"]["spanCount"], 600);
    assert_eq!(regression_evidence["before"]["errorSpanCount"], 0);
    assert_eq!(regression_evidence["after"]["spanCount"], 600);
    assert_eq!(regression_evidence["after"]["errorSpanCount"], 120);
    let detail: String = regression.try_get("detailMarkdown")?;
    assert!(
        detail.starts_with(
            "**checkout got worse right after a deploy**\n\n- Change: `Deploy checkout v2.4.1` at "
        ),
        "{detail}"
    );
    assert!(
        detail.contains("- Version: `v2.4.0` → `v2.4.1`"),
        "{detail}"
    );

    // Each change is checked once: the next scan reads it no more.
    let again = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(again.created + again.refreshed, 0, "{again:?}");
    Ok(())
}

/// A deploy nobody told OneUptime of (#16980): checkout's spans began to name another
/// `service.version`. An investigation's `recent_changes` lists it, and an hour later AI
/// Insights files checkout, whose requests fail since.
#[tokio::test]
async fn a_deploy_that_only_telemetry_showed_is_found() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_project(&pool, true, false).await?;
    let dir = tempfile::tempdir()?;
    let ingest =
        chat_importer(&pool, &clickhouse, dir.path()).map_err(|error| error.to_string())?;
    for version in ["v2.4.0", "v2.4.1"] {
        let now = Utc::now().timestamp_nanos_opt().unwrap_or_default();
        let says = |key: &str, text: &str| json!({ "key": key, "value": { "stringValue": text } });
        let sent = json!({ "resourceSpans": [{
            "resource": {
                "attributes": [says("service.name", "checkout"), says("service.version", version)],
            },
            "scopeSpans": [{ "spans": [{
                "traceId": Uuid::new_v4().simple().to_string(),
                "spanId": "00f067aa0ba902b7",
                "name": "POST /checkout",
                "kind": 2,
                "startTimeUnixNano": now.to_string(),
                "endTimeUnixNano": now.to_string(),
            }] }],
        }] });
        ingest
            .import_spans(project_id, Uuid::new_v4(), &sent)
            .await?;
    }

    let server = ch_db.server();
    let queries = HttpClickHouseQueryClient::new(
        server.base_url.clone(),
        server.username.clone(),
        server.password.clone(),
        ch_db.database(),
    )?
    .with_native_client(clickhouse.clone());
    let tools = PgClickHouseToolExecutor::new(
        pool.clone(),
        Some(Arc::new(queries)),
        ToolCallerContext {
            project_id,
            user_id: None,
            ai_run_id: None,
            allow_mutations: false,
            shared_report_of: None,
        },
    );
    install();
    let read = told(&tools, project_id, "recent_changes", json!({})).await?;
    let [change] = fields(&read, "detail")[..] else {
        return Err(read.into());
    };
    assert!(
        change.contains("Deployed checkout v2.4.1 (v2.4.0 \u{2192} v2.4.1"),
        "{read}"
    );

    // The same change an hour later, and what checkout's requests did meanwhile.
    let recorded: Vec<Value> = clickhouse
        .query_json_rows("SELECT * FROM ChangeEventV1")
        .await?;
    let [mut change] = <[Value; 1]>::try_from(recorded).map_err(|all| format!("{all:?}"))?;
    let deployed = Utc::now() - Duration::minutes(60);
    change["time"] = json!(ch_time(deployed));
    clickhouse
        .insert_json_each_row_bytes("ChangeEventV1", ndjson(&[change.clone()]).as_bytes())
        .await?;
    let checkout = change["primaryEntityId"].as_str().ok_or("no service")?;
    let spans = requests_around(deployed, project_id, checkout.parse()?);
    clickhouse
        .insert_json_each_row_bytes("SpanItemV3", ndjson(&spans).as_bytes())
        .await?;
    let scanner = InsightScanner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        products(&pool, ""),
        None,
    );
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(summary.created, 1, "{summary:?}");
    let filed = insights(&pool, project_id).await?;
    let filed = filed.first().ok_or("nothing filed")?;
    assert_eq!(
        filed.try_get::<String, _>("title")?,
        "checkout got worse right after deploying v2.4.1"
    );
    let evidence: Value = filed.try_get("evidence")?;
    assert_eq!(evidence["deployRegression"]["previousVersion"], "v2.4.0");
    Ok(())
}

/// One AI call as the ingest writes it: a span with the `gen_ai.*` columns denormalized.
struct LlmCallSeed<'a> {
    service_id: Uuid,
    trace_id: String,
    start: DateTime<Utc>,
    kind: &'a str,
    model: &'a str,
    operation: &'a str,
    agent: &'a str,
    tool: &'a str,
    conversation: &'a str,
    issues: &'a [&'a str],
    status_code: i32,
    attributes: Value,
    span_id: Option<String>,
    parent_span_id: Option<String>,
    duration_ms: i64,
    input_tokens: i32,
    output_tokens: i32,
    total_tokens: i32,
    cost: f64,
}

impl Default for LlmCallSeed<'_> {
    fn default() -> Self {
        Self {
            service_id: Uuid::nil(),
            trace_id: String::new(),
            start: Utc::now(),
            kind: "answer",
            model: "gpt-4o",
            operation: "chat",
            agent: "",
            tool: "",
            conversation: "",
            issues: &[],
            status_code: 1,
            attributes: json!({}),
            span_id: None,
            parent_span_id: None,
            duration_ms: 800,
            input_tokens: 0,
            output_tokens: 0,
            total_tokens: 0,
            cost: 0.0,
        }
    }
}

fn llm_call_row(project_id: Uuid, seed: LlmCallSeed<'_>) -> Value {
    let span_id = seed
        .span_id
        .clone()
        .unwrap_or_else(|| format!("{:016x}", rand_span_id()));
    let mut row = span_row(SpanSeed {
        project_id,
        service_id: seed.service_id,
        trace_id: &seed.trace_id,
        span_id,
        parent_span_id: seed.parent_span_id.as_deref(),
        name: if seed.tool.is_empty() {
            seed.operation
        } else {
            seed.tool
        },
        kind: "SPAN_KIND_CLIENT",
        start: seed.start,
        duration_ms: seed.duration_ms,
        status_code: seed.status_code,
        status_message: "",
        events: json!([]),
        attributes: seed.attributes,
    });
    if let Some(row) = row.as_object_mut() {
        for (key, value) in [
            ("isLlmSpan", json!(true)),
            ("llmSystem", json!("openai")),
            ("llmOperation", json!(seed.operation)),
            ("llmRequestModel", json!(seed.model)),
            ("llmResponseModel", json!(seed.model)),
            ("llmAgentName", json!(seed.agent)),
            ("llmToolName", json!(seed.tool)),
            ("llmConversationId", json!(seed.conversation)),
            ("llmCallKind", json!(seed.kind)),
            ("llmIssues", json!(seed.issues)),
            ("llmInputTokens", json!(seed.input_tokens)),
            ("llmOutputTokens", json!(seed.output_tokens)),
            ("llmTotalTokens", json!(seed.total_tokens)),
            ("llmCost", json!(seed.cost)),
            ("llmUserEmail", json!("bob@example.com")),
            ("llmUserMessagePreview", json!("my card number is on file")),
        ] {
            row.insert(key.to_string(), value);
        }
    }
    row
}

fn rand_span_id() -> u64 {
    let id = Uuid::new_v4();
    let bytes = id.as_bytes();
    u64::from_be_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ])
}

async fn restrict_to_admins(
    pool: &PgPool,
    project_id: Uuid,
    service_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "LlmObservabilityConnection" (version, "projectId", name, provider, secrets,
               "serviceId", "conversationReaders")
           VALUES (1, $1, 'Claude', 'claude-enterprise', '{}', $2, 'admins')"#,
    )
    .bind(project_id)
    .bind(service_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// AI Insights' bad AI answers count each service's model's answers and bad answers in the last
/// hour against the 24 hours before in ClickHouse, read why the bad ones ended, and file a
/// service whose answers went bad - never a company AI tool's private one, and never a person or
/// a prompt (#14466 finding 6).
#[tokio::test]
async fn ai_insights_files_an_ai_service_whose_answers_went_bad() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_project(&pool, true, false).await?;
    let copilot = seed_service(&pool, project_id, "support-copilot").await?;
    let assistant = seed_service(&pool, project_id, "assistant").await?;
    restrict_to_admins(&pool, project_id, assistant).await?;
    let now = Utc::now();
    let mut spans = Vec::new();
    let mut trace = 0_u32;
    let mut next_trace = || {
        trace += 1;
        format!("{trace:032x}")
    };
    for service_id in [copilot, assistant] {
        // The day before: 4 of 200 answers refused.
        for index in 0..200_i64 {
            spans.push(llm_call_row(
                project_id,
                LlmCallSeed {
                    service_id,
                    trace_id: next_trace(),
                    start: now - Duration::hours(24) + Duration::minutes(index * 6),
                    issues: if index % 50 == 0 { &["refused"] } else { &[] },
                    ..LlmCallSeed::default()
                },
            ));
        }
        // The last hour: 12 of 40 bad - 10 cut off at the token limit, 2 refused by a filter.
        for index in 0..40_i64 {
            let (issues, reason): (&[&str], &str) = match index {
                0..=9 => (&["cut_off"], "[\"length\"]"),
                10 | 11 => (&["refused"], "content_filter"),
                _ => (&[], "stop"),
            };
            spans.push(llm_call_row(
                project_id,
                LlmCallSeed {
                    service_id,
                    trace_id: next_trace(),
                    start: now - Duration::minutes(50) + Duration::minutes(index),
                    issues,
                    attributes: json!({ "gen_ai.response.finish_reasons": reason }),
                    ..LlmCallSeed::default()
                },
            ));
        }
        // Tool runs are no answers, whatever their status.
        for index in 0..30_i64 {
            spans.push(llm_call_row(
                project_id,
                LlmCallSeed {
                    service_id,
                    trace_id: next_trace(),
                    start: now - Duration::minutes(40) + Duration::seconds(index * 10),
                    kind: "tool",
                    tool: "lookup_order",
                    status_code: 2,
                    ..LlmCallSeed::default()
                },
            ));
        }
    }
    // The latest bad answer of support-copilot's: the trace the insight names.
    let latest_bad = "5e1ec7ed5e1ec7ed5e1ec7ed5e1ec7ed";
    spans.push(llm_call_row(
        project_id,
        LlmCallSeed {
            service_id: copilot,
            trace_id: latest_bad.to_string(),
            start: now - Duration::minutes(5),
            issues: &["cut_off"],
            attributes: json!({ "gen_ai.response.finish_reasons": "[\"length\"]" }),
            ..LlmCallSeed::default()
        },
    ));
    clickhouse
        .insert_json_each_row_bytes("SpanItemV3", ndjson(&spans).as_bytes())
        .await?;

    let scanner = InsightScanner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        products(&pool, ""),
        None,
    );
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(summary.created, 1, "{summary:?}");

    let rows = insights(&pool, project_id).await?;
    let spike = rows.first().ok_or("no bad answers filed")?;
    assert_eq!(
        spike.try_get::<String, _>("insightType")?,
        "LlmBadAnswerSpike"
    );
    assert_eq!(spike.try_get::<String, _>("status")?, "Detected");
    assert_eq!(
        spike.try_get::<String, _>("title")?,
        "AI bad answers spiked to 31.7% (Cut off) on gpt-4o chat in support-copilot"
    );
    assert_eq!(
        spike.try_get::<String, _>("fingerprint")?,
        format!("llm-bad-answer:{copilot}:gpt-4o:chat")
    );
    assert_eq!(spike.try_get::<String, _>("severity")?, "High");
    assert_eq!(
        spike.try_get::<Option<Uuid>, _>("telemetryServiceId")?,
        Some(copilot)
    );
    assert_eq!(
        spike
            .try_get::<Option<String>, _>("serviceName")?
            .as_deref(),
        Some("support-copilot")
    );
    let evidence: Value = spike.try_get("evidence")?;
    let bad = &evidence["llmBadAnswer"];
    assert_eq!(bad["serviceId"], json!(copilot.to_string()));
    assert_eq!(bad["model"], "gpt-4o");
    assert_eq!(bad["operationName"], "chat");
    assert_eq!(bad["provider"], "openai");
    assert_eq!(bad["recentCallCount"], 41);
    assert_eq!(bad["recentBadAnswerCount"], 13);
    assert_eq!(bad["baselineCallCount"], 200);
    assert_eq!(bad["baselineBadAnswerCount"], 4);
    assert_eq!(bad["baselineBadAnswerRatePercent"], 2);
    assert_eq!(bad["recentBadAnswerRatePercent"], 31.7073);
    assert_eq!(bad["rateMultiplier"], 15.8537);
    assert_eq!(
        bad["issueBreakdown"],
        json!({ "failed": 0, "refused": 2, "cutOff": 11, "empty": 0, "flagged": 0 })
    );
    assert_eq!(bad["topIssue"], "cut_off");
    assert_eq!(
        bad["topFinishReasons"],
        json!([
            { "reason": "length", "count": 11 },
            { "reason": "content_filter", "count": 2 }
        ])
    );
    assert_eq!(bad["sampleTraceId"], latest_bad);
    let detail: String = spike.try_get("detailMarkdown")?;
    assert!(
        detail.starts_with("**AI bad-answer rate spike detected**\n\n- Service: support-copilot\n- Model: `gpt-4o`\n- Operation: `chat`\n- Provider: `openai`\n- Recent bad-answer rate (last 1h): 31.7% (13/41 calls)\n- Baseline bad-answer rate (prior 24h): 2.0% (4/200 calls)\n- Jump: 15.9x (+29.7pp)\n- Bad-answer breakdown: Refused: 2, Cut off: 11\n- Top finish reasons: `length` (11), `content_filter` (2)\n"),
        "{detail}"
    );
    // Nothing of who asked, or what, is in it.
    let everything = format!("{detail} {evidence}");
    assert!(!everything.contains("bob@example.com"), "{everything}");
    assert!(!everything.contains("card number"), "{everything}");
    Ok(())
}

/// AI Insights' runaway agents read each conversation's tool calls of the last hour - the
/// arguments hashed inside ClickHouse - and each agent's turns per conversation against the 24
/// hours before, and file an agent that calls one tool the same way again and again, and one
/// whose conversations take four times the turns they did (#14466 finding 6).
#[tokio::test]
async fn ai_insights_files_an_ai_agent_that_loops_and_one_that_runs_long() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_project(&pool, true, false).await?;
    let billing = seed_service(&pool, project_id, "billing-copilot").await?;
    let research = seed_service(&pool, project_id, "research-agent").await?;
    let assistant = seed_service(&pool, project_id, "assistant").await?;
    restrict_to_admins(&pool, project_id, assistant).await?;
    let now = Utc::now();
    let mut spans = Vec::new();
    let mut trace = 0_u32;
    let mut next_trace = || {
        trace += 1;
        format!("{trace:032x}")
    };

    // billing-copilot's agent looks the same invoice up six times in one conversation, and
    // pages through tickets once each in another.
    let arguments = "{\"invoiceId\":\"inv-42\",\"customer\":\"bob@example.com\"}";
    for service_id in [billing, assistant] {
        let loop_trace = next_trace();
        for index in 0..6_i64 {
            spans.push(llm_call_row(
                project_id,
                LlmCallSeed {
                    service_id,
                    trace_id: loop_trace.clone(),
                    start: now - Duration::minutes(30) + Duration::seconds(index * 5),
                    kind: "tool",
                    agent: "billing-agent",
                    tool: "query_invoice",
                    conversation: "conv-of-bob@example.com",
                    attributes: json!({ "gen_ai.tool.call.arguments": arguments }),
                    ..LlmCallSeed::default()
                },
            ));
        }
        let paging_trace = next_trace();
        for page in 0..6_i64 {
            spans.push(llm_call_row(
                project_id,
                LlmCallSeed {
                    service_id,
                    trace_id: paging_trace.clone(),
                    start: now - Duration::minutes(25) + Duration::seconds(page * 5),
                    kind: "tool",
                    agent: "billing-agent",
                    tool: "list_tickets",
                    conversation: "conv-paging",
                    attributes: json!({ "gen_ai.tool.call.arguments": format!("{{\"page\":{page}}}") }),
                    ..LlmCallSeed::default()
                },
            ));
        }
    }

    // research-agent's planner: 3 answers a conversation the day before, 12 in the last hour.
    for conversation in 0..12_i64 {
        let trace_id = next_trace();
        let started = now - Duration::hours(20) + Duration::hours(conversation);
        for turn in 0..3_i64 {
            spans.push(llm_call_row(
                project_id,
                LlmCallSeed {
                    service_id: research,
                    trace_id: trace_id.clone(),
                    start: started + Duration::minutes(turn),
                    agent: "planner",
                    conversation: &format!("before-{conversation}"),
                    model: "claude-sonnet-4-5",
                    ..LlmCallSeed::default()
                },
            ));
        }
    }
    let longest = "10a9e510a9e510a9e510a9e510a9e5aa";
    for conversation in 0..6_i64 {
        let trace_id = if conversation == 2 {
            longest.to_string()
        } else {
            next_trace()
        };
        let started = now - Duration::minutes(55) + Duration::minutes(conversation * 5);
        let turns = if conversation == 2 { 17 } else { 12 };
        for turn in 0..turns {
            spans.push(llm_call_row(
                project_id,
                LlmCallSeed {
                    service_id: research,
                    trace_id: trace_id.clone(),
                    start: started + Duration::seconds(turn * 30),
                    agent: "planner",
                    conversation: &format!("now-{conversation}"),
                    model: "claude-sonnet-4-5",
                    ..LlmCallSeed::default()
                },
            ));
        }
    }
    clickhouse
        .insert_json_each_row_bytes("SpanItemV3", ndjson(&spans).as_bytes())
        .await?;

    let scanner = InsightScanner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        products(&pool, ""),
        None,
    );
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(summary.created, 2, "{summary:?}");

    let rows = insights(&pool, project_id).await?;
    let of = |fingerprint: &str| {
        rows.iter()
            .find(|row| {
                row.try_get::<String, _>("fingerprint").ok().as_deref() == Some(fingerprint)
            })
            .ok_or(format!("no {fingerprint} filed"))
    };

    let tool_loop = of(&format!(
        "llm-tool-loop:{billing}:billing-agent:tool:query_invoice"
    ))?;
    assert_eq!(
        tool_loop.try_get::<String, _>("insightType")?,
        "LlmToolLoop"
    );
    assert_eq!(
        tool_loop.try_get::<String, _>("title")?,
        "AI tool loop: query_invoice repeated 6x in billing-copilot (agent billing-agent)"
    );
    assert_eq!(tool_loop.try_get::<String, _>("severity")?, "Medium");
    assert_eq!(
        tool_loop.try_get::<Option<Uuid>, _>("telemetryServiceId")?,
        Some(billing)
    );
    let evidence: Value = tool_loop.try_get("evidence")?;
    let looped = &evidence["llmToolLoop"];
    assert_eq!(looped["detectionMode"], "repeated_tool_call");
    assert_eq!(looped["agentName"], "billing-agent");
    assert_eq!(looped["loopedToolName"], "query_invoice");
    assert_eq!(looped["maxConsecutiveRepeats"], 6);
    assert_eq!(looped["maxRepeatedCallsInConversation"], 6);
    assert_eq!(looped["affectedConversationCount"], 1);
    assert_eq!(looped["totalLoopToolCalls"], 6);
    // The digest ClickHouse made of the tool and its arguments, and nothing of the arguments.
    let digest = clickhouse
        .query_statement_json_values(
            &{
                let mut statement = ou_db_ch::Statement::new();
                statement.push_sql("SELECT lower(hex(cityHash64('query_invoice', ");
                statement.push_text_param(arguments, ou_db_ch::ParamOptions::plain());
                statement.push_sql("))) AS digest");
                statement
            },
            &ou_db_ch::QuerySettings::default(),
        )
        .await?;
    let digest = digest
        .first()
        .and_then(|row| row["digest"].as_str())
        .ok_or("no digest")?
        .to_string();
    assert_eq!(
        looped["loopedSignatureHash"],
        json!(format!("sig:{digest}"))
    );
    let detail: String = tool_loop.try_get("detailMarkdown")?;
    assert!(
        detail.contains(&format!(
            "- Looped tool: `query_invoice` (redacted signature `sig:{digest}`)\n- Max repeats in one conversation: 6 (6 consecutive)\n- Affected conversations (last 1h): 1 (6 loop tool calls)"
        )),
        "{detail}"
    );
    let everything = format!("{detail} {evidence}");
    for private in ["bob@example.com", "inv-42", "conv-of-bob", "card number"] {
        assert!(!everything.contains(private), "{private} in {everything}");
    }

    let turns = of(&format!("llm-tool-loop:{research}:planner:turns-spike"))?;
    assert_eq!(
        turns.try_get::<String, _>("title")?,
        "AI agent turns spiked 4.3x to 12.8 avg turns/conversation in research-agent (agent planner)"
    );
    assert_eq!(turns.try_get::<String, _>("severity")?, "High");
    let evidence: Value = turns.try_get("evidence")?;
    let spike = &evidence["llmToolLoop"];
    assert_eq!(spike["detectionMode"], "turns_spike");
    assert_eq!(spike["recentConversationCount"], 6);
    assert_eq!(spike["recentAvgTurnsPerConversation"], 12.83);
    assert_eq!(spike["recentMaxTurnsPerConversation"], 17);
    assert_eq!(spike["baselineConversationCount"], 12);
    assert_eq!(spike["baselineAvgTurnsPerConversation"], 3);
    assert_eq!(spike["turnsMultiplier"], 4.28);
    assert_eq!(spike["model"], "claude-sonnet-4-5");
    assert_eq!(spike["sampleTraceId"], longest);
    assert!(spike.get("loopedToolName").is_none());
    Ok(())
}

/// AI Insights' AI cost regressions add each service's model's calls up in ClickHouse - each
/// model call once, an agent run that wraps calls not counted again - over the last hour
/// against the 24 hours before, or the week before when the day had too few calls, and file
/// what got dearer, naming the deploy of the last two hours (#14466 finding 6).
#[tokio::test]
async fn ai_insights_files_ai_calls_that_got_dearer_naming_the_deploy() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_project(&pool, true, false).await?;
    let chat = seed_service(&pool, project_id, "chat-api").await?;
    let summarizer = seed_service(&pool, project_id, "summarizer").await?;
    let assistant = seed_service(&pool, project_id, "assistant").await?;
    restrict_to_admins(&pool, project_id, assistant).await?;
    let now = Utc::now();
    let mut spans = Vec::new();
    let mut trace = 0_u32;
    let mut next_trace = || {
        trace += 1;
        format!("{trace:032x}")
    };
    let call = |service_id: Uuid,
                trace_id: String,
                start: DateTime<Utc>,
                conversation: &str,
                cost: f64,
                tokens: i32| {
        llm_call_row(
            project_id,
            LlmCallSeed {
                service_id,
                trace_id,
                start,
                conversation,
                input_tokens: tokens * 3 / 4,
                output_tokens: tokens / 4,
                total_tokens: tokens,
                cost,
                ..LlmCallSeed::default()
            },
        )
    };

    for service_id in [chat, assistant] {
        // The day before: a cent a call, two calls a conversation.
        for index in 0..200_i64 {
            spans.push(call(
                service_id,
                next_trace(),
                now - Duration::hours(23) + Duration::minutes(index * 6),
                &format!("day-{}", index / 2),
                0.01,
                500,
            ));
        }
        // The last hour: four cents a call.
        for index in 0..40_i64 {
            spans.push(call(
                service_id,
                next_trace(),
                now - Duration::minutes(50) + Duration::minutes(index),
                &format!("hour-{}", index / 2),
                0.04,
                2000,
            ));
        }
    }
    // An agent run of chat-api's that reports the cost and tokens of the two calls it made:
    // they are counted once, as the calls.
    let run_trace = "a9e47a9e47a9e47a9e47a9e47a9e47a9";
    spans.push(llm_call_row(
        project_id,
        LlmCallSeed {
            service_id: chat,
            trace_id: run_trace.to_string(),
            span_id: Some("agentrun00000001".to_string()),
            start: now - Duration::minutes(20),
            kind: "agent",
            conversation: "hour-run",
            input_tokens: 3000,
            output_tokens: 1000,
            total_tokens: 4000,
            cost: 0.08,
            ..LlmCallSeed::default()
        },
    ));
    for index in 0..2_i64 {
        spans.push(llm_call_row(
            project_id,
            LlmCallSeed {
                service_id: chat,
                trace_id: run_trace.to_string(),
                parent_span_id: Some("agentrun00000001".to_string()),
                start: now - Duration::minutes(20) + Duration::milliseconds(100 + index * 200),
                conversation: "hour-run",
                input_tokens: 1500,
                output_tokens: 500,
                total_tokens: 2000,
                cost: 0.04,
                ..LlmCallSeed::default()
            },
        ));
    }
    // summarizer: 5 calls the day before - too few - and 300 the week before, at half a cent;
    // 30 in the last hour at two cents.
    for index in 0..5_i64 {
        spans.push(call(
            summarizer,
            next_trace(),
            now - Duration::hours(10) + Duration::minutes(index),
            "",
            0.005,
            400,
        ));
    }
    for index in 0..300_i64 {
        spans.push(call(
            summarizer,
            next_trace(),
            now - Duration::days(6) + Duration::minutes(index * 19),
            "",
            0.005,
            400,
        ));
    }
    for index in 0..30_i64 {
        spans.push(call(
            summarizer,
            next_trace(),
            now - Duration::minutes(45) + Duration::minutes(index),
            "",
            0.02,
            400,
        ));
    }
    clickhouse
        .insert_json_each_row_bytes("SpanItemV3", ndjson(&spans).as_bytes())
        .await?;

    // chat-api was deployed 100 minutes ago - before the window the deploy regression reads -
    // and OneUptime's own fix since names no deploy.
    let deployed = now - Duration::minutes(100);
    let deploy_id = Uuid::new_v4().to_string();
    let mut changes = Vec::new();
    for (id, at, source, version) in [
        (deploy_id.as_str(), deployed, "github", "v3.1.0"),
        (
            "own-fix",
            now - Duration::minutes(10),
            "oneuptime-ai",
            "v3.1.1",
        ),
    ] {
        changes.push(json!({
            "_id": id,
            "projectId": project_id.to_string(),
            "primaryEntityId": chat.to_string(),
            "primaryEntityType": "Service",
            "time": ch_time(at),
            "eventType": "deployment",
            "title": format!("Deploy chat-api {version}"),
            "attributes": {
                "service.version": version,
                "vcs.ref.head.revision": "1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b",
                "oneuptime.change.source": source,
            },
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
        }));
    }
    clickhouse
        .insert_json_each_row_bytes("ChangeEventV1", ndjson(&changes).as_bytes())
        .await?;

    let scanner = InsightScanner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        products(&pool, ""),
        None,
    );
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    let rows = insights(&pool, project_id).await?;
    let filed: Vec<String> = rows
        .iter()
        .filter_map(|row| row.try_get::<String, _>("fingerprint").ok())
        .collect();
    assert_eq!(summary.created, 2, "{summary:?} {filed:?}");
    let of = |fingerprint: &str| {
        rows.iter()
            .find(|row| {
                row.try_get::<String, _>("fingerprint").ok().as_deref() == Some(fingerprint)
            })
            .ok_or(format!("no {fingerprint} filed: {filed:?}"))
    };

    let dearer = of(&format!("llm-cost-regression:{chat}:gpt-4o:chat"))?;
    assert_eq!(
        dearer.try_get::<String, _>("insightType")?,
        "LlmCostRegression"
    );
    assert_eq!(
        dearer.try_get::<String, _>("title")?,
        "AI cost per call jumped 4.0x on gpt-4o chat in chat-api after deploy v3.1.0"
    );
    assert_eq!(dearer.try_get::<String, _>("severity")?, "High");
    assert_eq!(
        dearer.try_get::<Option<Uuid>, _>("telemetryServiceId")?,
        Some(chat)
    );
    let evidence: Value = dearer.try_get("evidence")?;
    let cost = &evidence["llmCostRegression"];
    assert_eq!(cost["regressionDriver"], "cost_per_call");
    assert_eq!(cost["baselineKind"], "post_deploy");
    // The run's own cost and tokens are its calls': 42 calls, not 43.
    assert_eq!(cost["recentCallCount"], 42);
    assert_eq!(cost["recentConversationCount"], 21);
    assert_eq!(cost["baselineCallCount"], 200);
    assert_eq!(cost["baselineConversationCount"], 100);
    assert_eq!(cost["recentTotalCostUsd"], 1.68);
    assert_eq!(cost["recentAvgCostPerCallUsd"], 0.04);
    assert_eq!(cost["baselineAvgCostPerCallUsd"], 0.01);
    assert_eq!(cost["costPerCallMultiplier"], 4);
    assert_eq!(cost["recentAvgTokensPerCall"], 2000);
    assert_eq!(cost["baselineAvgTokensPerCall"], 500);
    assert_eq!(cost["estimatedDailyCostIncreaseUsd"], 30.24);
    assert_eq!(cost["costIncreasePercent"], 300);
    assert_eq!(cost["deployChangeId"], json!(deploy_id));
    assert_eq!(cost["deployVersion"], "v3.1.0");
    assert_eq!(cost["deployCommitSha"], "1a2b3c4");
    let detail: String = dearer.try_get("detailMarkdown")?;
    assert!(
        detail.starts_with("**AI cost / token regression detected**\n\n- Service: chat-api\n- Model: `gpt-4o`\n- Operation: `chat`\n- Provider: `openai`\n- Regression driver: cost per call (4.0x vs prior 24h baseline)\n- Avg cost per call: $0.0400 vs $0.0100 (4.0x) across 42 recent calls (200 baseline)\n- Avg tokens per call: 2000 (1500 in / 500 out) vs 500 baseline (4.0x)\n- Avg cost per conversation: $0.0800 vs $0.0200 (4.0x) across 21 recent conversations\n- Avg tokens per conversation: 4000 vs 1000 (4.0x)\n- Recent total spend (last 1h): $1.68 (est. +$30.24/day above baseline)\n- Recent deploy: `v3.1.0` (commit `1a2b3c4`) at "),
        "{detail}"
    );

    let weekly = of(&format!("llm-cost-regression:{summarizer}:gpt-4o:chat"))?;
    assert_eq!(
        weekly.try_get::<String, _>("title")?,
        "AI cost per call jumped 4.0x on gpt-4o chat in summarizer"
    );
    let evidence: Value = weekly.try_get("evidence")?;
    let cost = &evidence["llmCostRegression"];
    assert_eq!(cost["baselineKind"], "prior_7d");
    assert_eq!(cost["baselineCallCount"], 305);
    assert_eq!(cost["recentCallCount"], 30);
    assert_eq!(cost["baselineAvgCostPerCallUsd"], 0.005);
    assert!(cost.get("deployChangeId").is_none());
    let detail: String = weekly.try_get("detailMarkdown")?;
    assert!(
        detail.contains("- Regression driver: cost per call (4.0x vs prior 7d baseline)"),
        "{detail}"
    );
    let everything = format!("{evidence} {detail}");
    for private in ["bob@example.com", "card number"] {
        assert!(!everything.contains(private), "{private} in {everything}");
    }
    Ok(())
}

/// A RUM application of the project.
async fn seed_rum_application(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    is_archived: bool,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "RumApplication" ("_id", "version", "projectId", "name", "slug",
               "appIdentifier", "isArchived")
           VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("{}-{id}", name.to_lowercase().replace(' ', "-")))
    .bind(name.to_lowercase().replace(' ', "-"))
    .bind(is_archived)
    .execute(pool)
    .await?;
    Ok(id)
}

/// One write of the header of a session of a project's RUM application, as the session replay
/// ingest writes it.
fn rum_session_row(
    (project_id, application_id): (Uuid, Uuid),
    session_id: &str,
    start: DateTime<Utc>,
    version: u64,
    rage_clicks: i32,
    routes: &[String],
    app_version: &str,
) -> Value {
    json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project_id.to_string(),
        "rumApplicationId": application_id.to_string(),
        "primaryEntityId": application_id.to_string(),
        "primaryEntityType": "RealUserMonitor",
        "sessionId": session_id,
        "startTime": ch_time(start),
        "version": version,
        "isFinalized": version > 1,
        "rageClickCount": rage_clicks,
        "entryUrl": routes.first().cloned().unwrap_or_default(),
        "routes": routes,
        "appVersion": app_version,
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": start.format("%Y-%m-%d %H:%M:%S").to_string(),
    })
}

/// AI Insights reads a project's RUM applications in Postgres, and their sessions, web vital
/// metrics and changes in ClickHouse, and files a page whose users rage-click far more than the
/// day before and a page whose Largest Contentful Paint crossed into Poor, each with the deploy
/// it came with (#14466 finding 6): an archived app is not read, a vital an SDK reports twice is
/// one insight, a steady vital is none, nor is one that was measured once and is sent again and
/// again, and the next scan refreshes both.
#[tokio::test]
async fn ai_insights_files_rum_frustration_spikes_and_web_vitals_regressions() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_project(&pool, true, false).await?;
    let storefront = seed_rum_application(&pool, project_id, "Storefront", false).await?;
    let archived = seed_rum_application(&pool, project_id, "Old shop", true).await?;
    let now = Utc::now();
    let page = |path: &str| format!("https://shop.example.com{path}");

    let mut sessions = Vec::new();
    for application_id in [storefront, archived] {
        // The day before: 64 sessions through the checkout, 4 rage clicks among them.
        for index in 0..64_i64 {
            let session = format!("{application_id}-before-{index}");
            sessions.push(rum_session_row(
                (project_id, application_id),
                &session,
                now - Duration::hours(2) - Duration::minutes(index * 20),
                2,
                i32::from(index % 16 == 0),
                &[page("/checkout"), page(&format!("/orders/{index}"))],
                "2.4.0",
            ));
        }
        // The last hour: 32 sessions, half of them rage-clicking twice - each session written
        // first without its clicks, then finalized with them.
        for index in 0..32_i64 {
            let session = format!("{application_id}-after-{index}");
            let start = now - Duration::minutes(55) + Duration::minutes(index);
            let rage_clicks = if index % 2 == 0 { 2 } else { 0 };
            for (version, clicks) in [(1, 0), (2, rage_clicks)] {
                sessions.push(rum_session_row(
                    (project_id, application_id),
                    &session,
                    start,
                    version,
                    clicks,
                    &[page("/checkout?step=pay")],
                    "2.4.1",
                ));
            }
        }
    }
    clickhouse
        .insert_json_each_row_bytes("RumSessionV1", ndjson(&sessions).as_bytes())
        .await?;

    // The checkout's LCP: 2.4 s the day before, 4.5 s in the last hour, reported under two names;
    // its INP did not change.
    let mut points = Vec::new();
    for name in [
        "web_vital.lcp",
        "browser.largest_contentful_paint",
        "web_vital.inp",
    ] {
        for (count, recent) in [(64_i64, false), (32, true)] {
            for index in 0..count {
                let (at, value, version) = if recent {
                    (
                        now - Duration::minutes(50) + Duration::minutes(index),
                        if name == "web_vital.inp" {
                            150.0
                        } else {
                            4500.0
                        },
                        "2.4.1",
                    )
                } else {
                    (
                        now - Duration::hours(2) - Duration::minutes(index * 20),
                        if name == "web_vital.inp" {
                            150.0
                        } else {
                            2400.0
                        },
                        "2.4.0",
                    )
                };
                let mut point = metric_row(
                    project_id,
                    &storefront.to_string(),
                    name,
                    at,
                    json!({ "app.route": "/checkout", "app.version": version }),
                    json!({ "value": value }),
                );
                point["primaryEntityType"] = json!("RealUserMonitor");
                points.push(point);
            }
        }
    }
    // Its layout shifted far once in the last hour, on a page that sends all it has measured again
    // every minute: one measurement, which is too few to tell anything.
    let mut layout_shift = |at: DateTime<Utc>, shift: Value| {
        let route = json!({ "app.route": "/checkout" });
        let app = storefront.to_string();
        let mut point = metric_row(project_id, &app, "web_vital.cls", at, route, shift);
        point["primaryEntityType"] = json!("RealUserMonitor");
        points.push(point);
    };
    for index in 0..64 {
        let at = now - Duration::hours(2) - Duration::minutes(index * 20);
        layout_shift(at, json!({ "value": 0.05 }));
    }
    let opened = now - Duration::minutes(52);
    for minutes in 1..50 {
        let measured = json!({
            "metricPointType": "Histogram", "aggregationTemporality": "Cumulative",
            "startTimeUnixNano": opened.timestamp_nanos_opt(),
            "count": 1, "sum": 0.6, "value": 0.6, "min": 0.6, "max": 0.6,
            "explicitBounds": [0.1, 0.25], "bucketCounts": [0, 0, 1],
        });
        layout_shift(opened + Duration::minutes(minutes), measured);
    }
    clickhouse
        .insert_json_each_row_bytes("MetricItemV3", ndjson(&points).as_bytes())
        .await?;

    // The deploy of the app 40 minutes ago.
    let deployed = now - Duration::minutes(40);
    let change_id = Uuid::new_v4().to_string();
    let change = json!({
        "_id": change_id,
        "projectId": project_id.to_string(),
        "primaryEntityId": storefront.to_string(),
        "primaryEntityType": "RealUserMonitor",
        "time": ch_time(deployed),
        "eventType": "deployment",
        "title": "Deploy storefront 2.4.1",
        "attributes": {
            "service.version": "2.4.1",
            "oneuptime.change.previous_version": "2.4.0",
            "git.sha": "0123456789abcdef0123",
        },
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": deployed.format("%Y-%m-%d %H:%M:%S").to_string(),
    });
    clickhouse
        .insert_json_each_row_bytes("ChangeEventV1", ndjson(&[change]).as_bytes())
        .await?;

    let scanner = InsightScanner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        products(&pool, ""),
        None,
    );
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(summary.created, 2, "{summary:?}");

    let rows = insights(&pool, project_id).await?;
    let of_type = |insight_type: &str| {
        rows.iter().find(|row| {
            row.try_get::<String, _>("insightType").ok().as_deref() == Some(insight_type)
        })
    };
    let release = json!({
        "changeId": change_id,
        "changeTime": deployed.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "changeTitle": "Deploy storefront 2.4.1",
        "changeType": "deployment",
        "commitSha": "0123456",
        "appVersion": "2.4.1",
        "previousAppVersion": "2.4.0",
    });

    for row in &rows {
        let of_storefront = (Some("RumApplication".to_string()), Some(storefront), None);
        assert_eq!(about_of(row)?, of_storefront);
    }

    let spike = of_type("RumFrustrationSpike").ok_or("no frustration spike filed")?;
    assert_eq!(
        spike.try_get::<String, _>("title")?,
        "RUM frustration spike: rage clicks 16.0x on /checkout in Storefront"
    );
    assert_eq!(
        spike.try_get::<String, _>("fingerprint")?,
        format!("rum-frustration:{storefront}:/checkout")
    );
    assert_eq!(spike.try_get::<String, _>("severity")?, "High");
    assert_eq!(spike.try_get::<String, _>("status")?, "Detected");
    assert_eq!(
        spike
            .try_get::<Option<String>, _>("serviceName")?
            .as_deref(),
        Some("Storefront")
    );
    let evidence: Value = spike.try_get("evidence")?;
    let frustration = &evidence["rumFrustration"];
    assert_eq!(frustration["rumApplicationId"], storefront.to_string());
    assert_eq!(frustration["dominantSignal"], "rageClick");
    assert_eq!(frustration["recentSessionCount"], 32);
    assert_eq!(frustration["recentFrustratedSessionCount"], 16);
    assert_eq!(frustration["recentSignals"]["rageClicks"], 32);
    assert_eq!(frustration["baselineSessionCount"], 64);
    assert_eq!(frustration["baselineSignals"]["rageClicks"], 4);
    assert_eq!(frustration["spikeMultiplier"], 16);
    assert_eq!(frustration["recentFrustrationRatePerSession"], 1);
    assert_eq!(frustration["baselineFrustrationRatePerSession"], 0.0625);
    assert_eq!(
        frustration["sampleSessionIds"].as_array().map(Vec::len),
        Some(5)
    );
    assert_eq!(frustration["releaseCorrelation"], release);
    let detail: String = spike.try_get("detailMarkdown")?;
    assert!(
        detail.starts_with("**User frustration spike on `/checkout` in `Storefront`**\n\n- Dominant signal: **rage clicks** jumped **16.0x** vs prior 24h baseline\n- Recent (60m): 32 rage clicks across 32 sessions (1.00/session; 16 frustrated sessions, 50.0%)"),
        "{detail}"
    );
    assert!(
        detail.contains("- Correlated release: deployment `Deploy storefront 2.4.1`, version `2.4.0` -> `2.4.1`, commit `0123456`, at "),
        "{detail}"
    );

    let regression = of_type("RumWebVitalsRegression").ok_or("no web vitals regression filed")?;
    assert_eq!(
        regression.try_get::<String, _>("title")?,
        "Web Vitals regression: LCP p75 2400\u{a0}ms -> 4500\u{a0}ms (Poor) on /checkout in Storefront"
    );
    assert_eq!(
        regression.try_get::<String, _>("fingerprint")?,
        format!("rum-web-vitals:{storefront}:lcp:/checkout")
    );
    assert_eq!(regression.try_get::<String, _>("severity")?, "High");
    let evidence: Value = regression.try_get("evidence")?;
    let vitals = &evidence["rumWebVitals"];
    assert_eq!(vitals["metricName"], "web_vital.lcp");
    assert_eq!(vitals["route"], "/checkout");
    assert_eq!(vitals["routeAttribute"], "app.route");
    assert_eq!(vitals["recentP75"], 4500);
    assert_eq!(vitals["baselineP75"], 2400);
    assert_eq!(vitals["recentSampleCount"], 32);
    assert_eq!(vitals["baselineSampleCount"], 64);
    assert_eq!(vitals["recentRating"], "Poor");
    assert_eq!(vitals["baselineRating"], "Good");
    assert_eq!(vitals["releaseCorrelation"], release);
    let metric_name: Option<String> =
        sqlx::query_scalar(r#"SELECT "metricName" FROM "AIInsight" WHERE "_id" = $1"#)
            .bind(regression.try_get::<Uuid, _>("_id")?)
            .fetch_one(&pool)
            .await?;
    assert_eq!(metric_name.as_deref(), Some("web_vital.lcp"));

    // Nothing of the archived app, nor of a vital that did not change.
    assert_eq!(
        rows.len(),
        2,
        "{:?}",
        rows.iter()
            .map(|row| row.try_get::<String, _>("title"))
            .collect::<Vec<_>>()
    );

    // Still found on the next scan: refreshed, not filed again, and asking for attention once
    // they lasted.
    let again = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!((again.created, again.refreshed), (0, 2), "{again:?}");
    assert_eq!(again.now_asking, 0, "{again:?}");
    time_passes(&pool, project_id, 75).await?;
    let later = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!((later.refreshed, later.now_asking), (2, 2), "{later:?}");
    Ok(())
}

/// A saved funnel of a RUM application.
async fn seed_saved_funnel(
    pool: &PgPool,
    project_id: Uuid,
    application_id: Uuid,
    name: &str,
    definition: Value,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "RumProductAnalyticsSavedView" ("_id", "version", "projectId",
               "rumApplicationId", "name", "viewType", "definition")
           VALUES ($1, 1, $2, $3, $4, 'funnel', $5)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(application_id)
    .bind(name)
    .bind(definition)
    .execute(pool)
    .await?;
    Ok(id)
}

/// One product analytics event, as the recorder's ingest writes it.
fn product_event_row(
    project_id: Uuid,
    application_id: Uuid,
    session_id: &str,
    visitor_id: &str,
    kind: &str,
    name: &str,
    at: DateTime<Utc>,
) -> Value {
    json!({
        "projectId": project_id.to_string(),
        "rumApplicationId": application_id.to_string(),
        "kind": kind,
        "name": name,
        "time": ch_time(at),
        "sessionId": session_id,
        "visitorId": visitor_id,
        "identifiedUserKey": "",
        "page": if kind == "page" { name } else { "" },
    })
}

/// AI Insights reads a project's RUM applications and saved funnels in Postgres, and their
/// product analytics events, sessions and changes in ClickHouse, and files a saved funnel whose
/// checkout step's conversion fell, with the client errors it came with, and, for an app with no
/// saved funnel, the flow most of its people took that fell (#14466 finding 6): one insight per
/// app, funnel and step, refreshed on the next scan.
#[tokio::test]
async fn ai_insights_files_product_funnel_drops_of_saved_funnels_and_flows() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_project(&pool, true, false).await?;
    let storefront = seed_rum_application(&pool, project_id, "Storefront", false).await?;
    let docs = seed_rum_application(&pool, project_id, "Docs", false).await?;
    let funnel = seed_saved_funnel(
        &pool,
        project_id,
        storefront,
        "Checkout",
        json!({
            "steps": [
                { "kind": "page", "name": "/cart" },
                { "kind": "custom", "name": "checkout_started" },
            ],
            "windowMs": 3_600_000,
        }),
    )
    .await?;
    let now = Utc::now();

    let mut events = Vec::new();
    let mut sessions = Vec::new();
    // The day before: 40 people put something in the cart, 30 of them started the checkout five
    // minutes later; in the last hours, 40 did and 10 started it.
    for (window, offset, converted) in [
        ("before", Duration::hours(20), 30),
        ("after", Duration::hours(6), 10),
    ] {
        for index in 0..40_i64 {
            let session = format!("cart-{window}-{index}");
            let visitor = format!("visitor-{window}-{index}");
            let at = now - offset + Duration::minutes(index * 5);
            events.push(product_event_row(
                project_id, storefront, &session, &visitor, "page", "/cart", at,
            ));
            if index < converted {
                events.push(product_event_row(
                    project_id,
                    storefront,
                    &session,
                    &visitor,
                    "custom",
                    "checkout_started",
                    at + Duration::minutes(5),
                ));
            }
            // Half of the last hours' sessions met an error, none the day before.
            let mut row = rum_session_row(
                (project_id, storefront),
                &session,
                at,
                2,
                0,
                &["https://shop.example.com/cart".to_string()],
                "2.4.1",
            );
            row["errorCount"] = json!(if window == "after" && index % 2 == 0 {
                1
            } else {
                0
            });
            row["visitorId"] = json!(visitor);
            sessions.push(row);
        }
    }
    // Docs has no saved funnel: 30 of 40 readers went from the docs to the install guide, then
    // 8 of 40.
    for (window, offset, converted) in [
        ("before", Duration::hours(20), 30),
        ("after", Duration::hours(5), 8),
    ] {
        for index in 0..40_i64 {
            let session = format!("docs-{window}-{index}");
            let visitor = format!("reader-{window}-{index}");
            let at = now - offset + Duration::minutes(index * 5);
            events.push(product_event_row(
                project_id, docs, &session, &visitor, "page", "/docs", at,
            ));
            if index < converted {
                events.push(product_event_row(
                    project_id,
                    docs,
                    &session,
                    &visitor,
                    "page",
                    "/docs/install",
                    at + Duration::minutes(1),
                ));
            }
        }
    }
    clickhouse
        .insert_json_each_row_bytes("RumProductAnalyticsEventV1", ndjson(&events).as_bytes())
        .await?;
    clickhouse
        .insert_json_each_row_bytes("RumSessionV1", ndjson(&sessions).as_bytes())
        .await?;

    let scanner = InsightScanner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        products(&pool, ""),
        None,
    );
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(summary.created, 2, "{summary:?}");
    let rows = insights(&pool, project_id).await?;
    let fingerprint =
        |row: &sqlx::postgres::PgRow| row.try_get::<String, _>("fingerprint").unwrap_or_default();

    let saved = rows
        .iter()
        .find(|row| fingerprint(row) == format!("product-funnel:{storefront}:view-{funnel}:step-1"))
        .ok_or("no drop of the saved funnel filed")?;
    assert_eq!(
        saved.try_get::<String, _>("insightType")?,
        "ProductFunnelDrop"
    );
    assert_eq!(
        saved.try_get::<String, _>("title")?,
        "Funnel conversion drop: Checkout (/cart -> checkout_started) fell -50.0pp in Storefront"
    );
    assert_eq!(saved.try_get::<String, _>("severity")?, "High");
    let of_app = |app| (Some("RumApplication".to_string()), Some(app), None);
    assert_eq!(about_of(saved)?, of_app(storefront));
    let evidence: Value = saved.try_get("evidence")?;
    let drop = &evidence["productFunnel"];
    assert_eq!(drop["funnelSource"], "saved-funnel");
    assert_eq!(drop["savedViewId"], funnel.to_string());
    assert_eq!(drop["recentEnteredCount"], 40);
    assert_eq!(drop["recentConvertedCount"], 10);
    assert_eq!(drop["baselineEnteredCount"], 40);
    assert_eq!(drop["baselineConvertedCount"], 30);
    assert_eq!(drop["percentagePointDrop"], 50);
    assert_eq!(drop["correlation"]["recentErrorSessionRatePercent"], 50);
    assert_eq!(drop["correlation"]["baselineErrorSessionRatePercent"], 0);
    let detail: String = saved.try_get("detailMarkdown")?;
    assert!(
        detail.contains("**Correlated signals:**\n- client error session rate rose from 0.0% to 50.0% (+50.0pp)"),
        "{detail}"
    );

    let inferred = rows
        .iter()
        .find(|row| {
            fingerprint(row)
                == format!("product-funnel:{docs}:page:/docs->page:/docs/install:step-1")
        })
        .ok_or("no drop of the flow filed")?;
    assert_eq!(
        inferred.try_get::<String, _>("title")?,
        "Funnel conversion drop: /docs -> /docs/install (/docs -> /docs/install) fell -55.0pp in Docs"
    );
    assert_eq!(about_of(inferred)?, of_app(docs));
    let evidence: Value = inferred.try_get("evidence")?;
    assert_eq!(
        evidence["productFunnel"]["funnelSource"],
        "inferred-transition"
    );
    assert_eq!(evidence["productFunnel"]["recentConvertedCount"], 8);
    assert_eq!(rows.len(), 2);

    let again = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!((again.created, again.refreshed), (0, 2), "{again:?}");
    Ok(())
}

/// AI Insights' feature flag regressions read the spans of the last hour that carry an
/// OpenTelemetry `feature_flag.*` evaluation in ClickHouse, compare each flag's variants of each
/// service, and file the variant that fails, slows and throws against the flag's control - and
/// nothing for a flag whose variants fare alike (#14466 finding 6).
#[tokio::test]
async fn ai_insights_files_the_feature_flag_variant_that_regressed_a_service() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_project(&pool, true, false).await?;
    let checkout = seed_service(&pool, project_id, "checkout-api").await?;
    let now = Utc::now();
    let mut spans = Vec::new();
    let flagged = |flag: &str, variant: &str| {
        json!({
            "feature_flag.key": flag,
            "feature_flag.variant": variant,
            "feature_flag.provider.name": "launchdarkly",
        })
    };
    let mut first_failure: Option<String> = None;
    for index in 0..200_i64 {
        // checkout-v2's control: 2 of 200 requests fail, 150 ms.
        let trace_id = format!("{:032x}", 10_000 + index);
        spans.push(span_row(SpanSeed {
            project_id,
            service_id: checkout,
            trace_id: &trace_id,
            span_id: format!("off-{index}"),
            parent_span_id: None,
            name: "POST /checkout",
            kind: "SPAN_KIND_SERVER",
            start: now - Duration::minutes(50) + Duration::seconds(index * 12),
            duration_ms: 150,
            status_code: if index % 100 == 0 { 2 } else { 1 },
            status_message: "",
            events: json!([]),
            attributes: flagged("checkout-v2", "false"),
        }));
        // Its new variant: 40 fail, 30 throw, 900 ms.
        let failed = index < 40;
        let trace_id = format!("{:032x}", 20_000 + index);
        if failed && first_failure.is_none() {
            first_failure = Some(trace_id.clone());
        }
        spans.push(span_row(SpanSeed {
            project_id,
            service_id: checkout,
            trace_id: &trace_id,
            span_id: format!("on-{index}"),
            parent_span_id: None,
            name: "POST /checkout",
            kind: "SPAN_KIND_SERVER",
            start: now - Duration::minutes(50) + Duration::seconds(index * 12),
            duration_ms: 900,
            status_code: if failed { 2 } else { 1 },
            status_message: "",
            events: if index < 30 {
                json!([{
                    "name": "exception",
                    "time": ch_time(now),
                    "timeUnixNano": 0,
                    "attributes": { "exception.type": "TypeError", "exception.message": "cart is undefined" },
                }])
            } else {
                json!([])
            },
            attributes: flagged("checkout-v2", "true"),
        }));
        // dark-mode: both variants fare alike.
        for (offset, variant) in [(30_000, "on"), (40_000, "off")] {
            let trace_id = format!("{:032x}", offset + index);
            spans.push(span_row(SpanSeed {
                project_id,
                service_id: checkout,
                trace_id: &trace_id,
                span_id: format!("dark-{variant}-{index}"),
                parent_span_id: None,
                name: "GET /",
                kind: "SPAN_KIND_SERVER",
                start: now - Duration::minutes(45) + Duration::seconds(index * 10),
                duration_ms: 80,
                status_code: 1,
                status_message: "",
                events: json!([]),
                attributes: flagged("dark-mode", variant),
            }));
        }
    }
    clickhouse
        .insert_json_each_row_bytes("SpanItemV3", ndjson(&spans).as_bytes())
        .await?;

    let scanner = InsightScanner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        products(&pool, ""),
        None,
    );
    let summary = scanner.scan_all_projects(&never_out_of_time).await;
    let rows = insights(&pool, project_id).await?;
    let filed: Vec<String> = rows
        .iter()
        .filter_map(|row| row.try_get::<String, _>("fingerprint").ok())
        .collect();
    assert_eq!(summary.created, 1, "{summary:?} {filed:?}");
    let regression = rows.first().ok_or("no feature flag regression filed")?;
    assert_eq!(
        regression.try_get::<String, _>("insightType")?,
        "FeatureFlagRegression"
    );
    assert_eq!(
        regression.try_get::<String, _>("fingerprint")?,
        format!("feature-flag-regression:{checkout}:checkout-v2:true")
    );
    assert_eq!(
        regression.try_get::<String, _>("title")?,
        "Feature flag \"checkout-v2\" (true) regressed checkout-api"
    );
    assert_eq!(regression.try_get::<String, _>("severity")?, "High");
    assert_eq!(regression.try_get::<String, _>("status")?, "ActionRequired");
    assert_eq!(
        regression.try_get::<Option<Uuid>, _>("telemetryServiceId")?,
        Some(checkout)
    );
    let evidence: Value = regression.try_get("evidence")?;
    let flag = &evidence["featureFlagRegression"];
    assert_eq!(flag["serviceId"], json!(checkout.to_string()));
    assert_eq!(flag["flagKey"], "checkout-v2");
    assert_eq!(flag["providerName"], "launchdarkly");
    assert_eq!(flag["suspectVariant"], "true");
    assert_eq!(flag["baselineVariant"], "false");
    assert_eq!(
        flag["signals"],
        json!(["error_rate", "p99_latency", "exception_rate"])
    );
    assert_eq!(
        flag["reasons"],
        json!([
            "span error rate 1% -> 20% (+19 pp, 20x, 40/200 spans)",
            "p99 latency 150\u{a0}ms -> 900\u{a0}ms (+750\u{a0}ms, 6x)",
            "exception rate 0% -> 15% (+15 pp, 30 exceptions)",
        ])
    );
    assert_eq!(
        flag["suspect"],
        json!({
            "variant": "true",
            "spanCount": 200,
            "errorSpanCount": 40,
            "errorRatePercent": 20,
            "p99LatencyMs": 900,
            "exceptionCount": 30,
            "exceptionRatePercent": 15,
        })
    );
    assert_eq!(flag["baseline"]["errorRatePercent"], 1);
    assert_eq!(flag["variantCount"], 2);
    // The suspect's failed request read last stands for it: its earliest.
    assert_eq!(flag["sampleTraceId"], json!(first_failure));
    let detail: String = regression.try_get("detailMarkdown")?;
    assert!(
        detail.starts_with(
            "**Feature flag `checkout-v2` degraded checkout-api for variant `true`**\n\n- Flag: `checkout-v2`\n- Suspect variant: `true` vs baseline `false`\n- Provider: `launchdarkly`\n- Window: "
        ),
        "{detail}"
    );
    assert!(
        detail.contains("| Spans | 200 | 200 |\n| Span error rate | 1% | 20% |\n| p99 latency | 150\u{a0}ms | 900\u{a0}ms |\n| Exceptions | 0 (0%) | 30 (15%) |"),
        "{detail}"
    );
    Ok(())
}

/// People's verdicts on what a detector filed tune it (`AI:EvaluateAdaptiveAutonomy` keeps each
/// detector's tuning in the shared cache): the scan runs no detector they silenced, as Node's scan
/// read `getAllDetectorTunings` (#14466 finding 6).
#[tokio::test]
async fn the_scan_runs_each_detector_as_peoples_verdicts_tuned_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, true, false).await?;
    let service_id = seed_service(&pool, project_id, "checkout").await?;
    let now = Utc::now();
    seed_exception(
        &pool,
        ExceptionSeed {
            project_id,
            entity_id: service_id,
            message: "order 9876543 not found",
            fingerprint: "fp-tuned",
            count: 5,
            first_seen_at: now - Duration::hours(2),
            error_class: "code-fault",
            merged_into: None,
        },
    )
    .await?;
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let kept = Kept(cache.as_ref());
    let scanner = InsightScanner::new(
        pool.clone(),
        None,
        products(&pool, ""),
        Some(Arc::clone(&cache) as Arc<dyn CacheBackend>),
    );

    // People dismissed nearly all it filed: the detector does not run.
    kept.keep_detector_tuning(
        project_id,
        "NewException",
        &Tuned {
            tuning: DetectorTuning {
                bar: 1.5,
                is_silenced: true,
                dismissed_share: Some(0.9),
                verdicts: 30,
                evaluated_at: Some(now),
                last_verdict_at: Some(now),
                raised_at: Some(now),
            },
            action: TuningAction::Silenced,
            has_changed: true,
        },
    )
    .await;
    let silenced = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(silenced.created, 0, "{silenced:?}");
    assert!(insights(&pool, project_id).await?.is_empty());

    // Nobody judged it: it files the new exception.
    kept.keep_detector_tuning(
        project_id,
        "NewException",
        &Tuned {
            tuning: DetectorTuning {
                bar: 1.0,
                ..DetectorTuning::default()
            },
            action: TuningAction::Baseline,
            has_changed: true,
        },
    )
    .await;
    let filed = scanner.scan_all_projects(&never_out_of_time).await;
    assert_eq!(filed.created, 1, "{filed:?}");
    assert_eq!(insights(&pool, project_id).await?.len(), 1);
    Ok(())
}

/// Issue #14348: benign Docker Compose stderr chatter (Postgres/Redis/Nginx/startup lines at
/// non-Error severities) and stream-inferred stderr fallback records carrying
/// `oneuptime.severity.inferred = "true"` must NEVER trigger `ErrorLogSpike` or `LogErrorPattern`
/// insights, while explicitly parsed `Error`/`Fatal` lines on stderr still fire both.
#[tokio::test]
async fn inferred_stderr_chatter_does_not_trigger_error_log_spike_or_log_error_pattern(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = seed_project(&pool, true, false).await?;
    sqlx::query(r#"UPDATE "Project" SET "enableLogInsights" = TRUE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let compose_db = seed_service(&pool, project_id, "compose-postgres").await?;
    let real_api = seed_service(&pool, project_id, "orders-api").await?;
    let now = Utc::now();
    let mut logs = Vec::new();
    // Both have sent logs for days: what is usual in them is known.
    for service_id in [compose_db, real_api] {
        let (body, nothing) = ("ready", json!({}));
        let at = now - Duration::days(2);
        logs.push(log_row(
            project_id,
            service_id,
            "Information",
            body,
            "",
            nothing,
            at,
        ));
    }

    // 1. Flood `compose-postgres` with 180 benign Docker Compose stderr lines (Unspecified /
    //    Information / Warning) PLUS 180 legacy stream-inferred stderr ERROR lines tagged with
    //    `oneuptime.severity.inferred = "true"`. Neither may trigger ErrorLogSpike or
    //    LogErrorPattern.
    for index in 0..180 {
        let at = now - Duration::minutes(40) + Duration::seconds(index * 10);
        logs.push(log_row(
            project_id,
            compose_db,
            "Unspecified",
            "2026-11-26 03:59:26.552 UTC [77] DETAIL:  Key (email)=(a@b.com) already exists.",
            "",
            json!({
                "log.iostream": "stderr",
                "oneuptime.severity.inferred": "true",
            }),
            at,
        ));
        logs.push(log_row(
            project_id,
            compose_db,
            "Error",
            "2026-11-26 03:59:26.552 UTC [77] HINT:  Future log output will appear in directory \"log\".",
            "",
            json!({
                "log.iostream": "stderr",
                "oneuptime.severity.inferred": "true",
            }),
            at + Duration::seconds(1),
        ));
    }
    clickhouse
        .insert_json_each_row_bytes("LogItemV3", ndjson(&logs).as_bytes())
        .await?;

    let scanner_before = InsightScanner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        products(&pool, ""),
        None,
    )
    .with_look_claims(Arc::new(LocalCacheBackend::new(1000)));
    let first = scanner_before.scan_all_projects(&never_out_of_time).await;
    assert_eq!(first.created, 0, "{first:?}");
    let first_rows = insights(&pool, project_id).await?;
    assert!(
        first_rows.is_empty(),
        "benign & inferred stderr logs must not file ErrorLogSpike or LogErrorPattern: {first_rows:?}"
    );

    // 2. Now ingest 150 real explicitly parsed Error lines on stderr for `orders-api`
    //    (without `oneuptime.severity.inferred = "true"`). Both ErrorLogSpike and
    //    LogErrorPattern MUST fire for `orders-api` and NOT attribute `compose-postgres`.
    let mut real_logs = Vec::new();
    for index in 0..150 {
        let at = now - Duration::minutes(35) + Duration::seconds(index * 10);
        real_logs.push(log_row(
            project_id,
            real_api,
            "Error",
            &format!("database connection refused while charging order {index}"),
            "",
            json!({ "log.iostream": "stderr" }),
            at,
        ));
    }
    clickhouse
        .insert_json_each_row_bytes("LogItemV3", ndjson(&real_logs).as_bytes())
        .await?;

    let scanner_after = InsightScanner::new(
        pool.clone(),
        Some(clickhouse.clone()),
        products(&pool, ""),
        None,
    )
    .with_look_claims(Arc::new(LocalCacheBackend::new(1000)));
    let second = scanner_after.scan_all_projects(&never_out_of_time).await;
    assert_eq!(second.created, 2, "{second:?}");
    let second_rows = insights(&pool, project_id).await?;
    let spike = second_rows
        .iter()
        .find(|row| {
            row.try_get::<String, _>("insightType").ok().as_deref() == Some("ErrorLogSpike")
        })
        .ok_or("expected ErrorLogSpike for explicit stderr errors")?;
    assert_eq!(
        spike.try_get::<String, _>("fingerprint")?,
        format!("error-log-spike:{real_api}")
    );
    assert_eq!(spike.try_get::<String, _>("serviceName")?, "orders-api");
    let spike_evidence: Value = spike.try_get("evidence")?;
    assert_eq!(spike_evidence["logSpike"]["recentErrorCount"], 150);

    let error_pattern = second_rows
        .iter()
        .find(|row| {
            row.try_get::<String, _>("insightType").ok().as_deref() == Some("LogErrorPattern")
        })
        .ok_or("expected LogErrorPattern for explicit stderr errors")?;
    assert_eq!(
        error_pattern.try_get::<String, _>("serviceName")?,
        "orders-api"
    );
    assert_eq!(
        error_pattern.try_get::<Option<Uuid>, _>("telemetryServiceId")?,
        Some(real_api)
    );
    let pattern_evidence: Value = error_pattern.try_get("evidence")?;
    assert_eq!(pattern_evidence["log"]["errorLogCount"], 150);
    Ok(())
}
