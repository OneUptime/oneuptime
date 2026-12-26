//! What OneUptime remembers of a repository and tells a coding agent (Node's
//! `CodeAgentMemoryContextBuilder`, #13191), over a real PostgreSQL: the repository's lessons, its
//! past fixes' outcomes in production, its services' team notes and recurring failures - read as
//! what every reader of the project may see (`ReadAudience`). A private incident, a record an owner
//! or a label sets apart from somebody, and what is read through one never reach the brief.

use std::sync::Arc;

use ou_ai::code_fix::lessons::brief::{
    build, BriefCounts, MemoryBriefInput, MemoryDatabase, MemoryStores,
};
use ou_ai::code_fix::lessons::model::{LessonCandidate, LessonCategory, LessonSource};
use ou_ai::code_fix::lessons::store::LessonStore;
use ou_cache::LocalCacheBackend;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use sqlx::PgPool;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "c0de5000-0000-4000-8000-000000000001";
const REPOSITORY: &str = "c0de5000-0000-4000-8000-000000000002";
const DEV_TEAM: &str = "c0de5000-0000-4000-8000-000000000003";
const OPS_TEAM: &str = "c0de5000-0000-4000-8000-000000000004";
const LABEL: &str = "c0de5000-0000-4000-8000-000000000005";
const CHECKOUT: &str = "c0de5000-0000-4000-8000-0000000000b1";
const PAYROLL: &str = "c0de5000-0000-4000-8000-0000000000b2";
const MONITOR: &str = "c0de5000-0000-4000-8000-0000000000b3";
const RESOLVED: &str = "c0de5000-0000-4000-8000-0000000000e1";
const SEVERITY: &str = "c0de5000-0000-4000-8000-0000000000e2";
const PUBLIC_INCIDENT: &str = "c0de5000-0000-4000-8000-0000000000c1";
const PUBLIC_INCIDENT_AGAIN: &str = "c0de5000-0000-4000-8000-0000000000c2";
const PRIVATE_INCIDENT: &str = "c0de5000-0000-4000-8000-0000000000c3";
const OWNED_INCIDENT: &str = "c0de5000-0000-4000-8000-0000000000c4";
const CURRENT_RUN: &str = "c0de5000-0000-4000-8000-0000000000a9";

/// A project with a repository; two services - checkout, and payroll carrying a label - and a
/// monitor of checkout; four resolved incidents of checkout - two alike and public, one private,
/// one a team owns - and the team's notes on both services; six merged code fixes whose
/// production check settled.
async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    let sql = format!(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ('{PROJECT}', 'Shop', 'shop-memory', 1);
           INSERT INTO "CodeRepository" ("_id", "projectId", "name", "slug", "organizationName", "repositoryName", "repositoryHostedAt", "version")
           VALUES ('{REPOSITORY}', '{PROJECT}', 'shop-api', 'shop-api-memory', 'acme', 'shop-api', 'GitHub', 1);
           INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version")
           VALUES ('{DEV_TEAM}', '{PROJECT}', 'Developers', 'developers-memory', 1),
                  ('{OPS_TEAM}', '{PROJECT}', 'Ops', 'ops-memory', 1);
           INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version")
           VALUES ('{LABEL}', '{PROJECT}', 'payroll', 'payroll-memory', '#0000ff', 1);
           INSERT INTO "Service" ("_id", "projectId", "name", "slug", "version")
           VALUES ('{CHECKOUT}', '{PROJECT}', 'checkout', 'checkout-memory', 1),
                  ('{PAYROLL}', '{PROJECT}', 'payroll', 'payroll-memory', 1);
           INSERT INTO "ServiceLabel" ("serviceId", "labelId") VALUES ('{PAYROLL}', '{LABEL}');
           INSERT INTO "ServiceAINote" ("projectId", "serviceId", "note", "createdAt", "version")
           VALUES ('{PROJECT}', '{CHECKOUT}', 'Always pass idempotencyKey when retrying Stripe charges.', '2026-10-12T00:00:00Z', 1),
                  ('{PROJECT}', '{PAYROLL}', 'Payroll exports run at night from the finance bucket.', '2026-10-13T00:00:00Z', 1);
           INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ('c0de5000-0000-4000-8000-0000000000e3', 1, '{PROJECT}', 'Operational', 'operational-memory', '#22c55e', 1);
           INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           VALUES ('{MONITOR}', 1, '{PROJECT}', 'Checkout API', 'checkout-api-memory', 'Manual', 'c0de5000-0000-4000-8000-0000000000e3');
           INSERT INTO "MonitorService" ("monitorId", "serviceId") VALUES ('{MONITOR}', '{CHECKOUT}');
           INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ('{RESOLVED}', 1, '{PROJECT}', 'Resolved', 'resolved-memory', '#22c55e', 3, false, true);
           INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ('{SEVERITY}', 1, '{PROJECT}', 'Sev1', 'sev1-memory', '#ef4444', 1);
           INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "rootCause", "postmortemNote", "isPrivate", "createdAt")
           VALUES ('{PUBLIC_INCIDENT}', 1, '{PROJECT}', 'Checkout 503 storm', 'public-memory', '{RESOLVED}', '{SEVERITY}', 412,
                   'Unbounded Postgres connection pool exhausted during webhook burst',
                   E'## Action Items\n- Enforce pool cap and release connections in finally blocks\n', false, '2026-10-08T00:00:00Z'),
                  ('{PUBLIC_INCIDENT_AGAIN}', 1, '{PROJECT}', 'Checkout 503 after deploy', 'public-again-memory', '{RESOLVED}', '{SEVERITY}', 390,
                   'Postgres connection pool exhausted after the deploy', NULL, false, '2026-09-20T00:00:00Z'),
                  ('{PRIVATE_INCIDENT}', 1, '{PROJECT}', 'Payroll data leak', 'private-memory', '{RESOLVED}', '{SEVERITY}', 413,
                   'Salaries exported to a public bucket', NULL, true, '2026-10-09T00:00:00Z'),
                  ('{OWNED_INCIDENT}', 1, '{PROJECT}', 'Owned outage', 'owned-memory', '{RESOLVED}', '{SEVERITY}', 414,
                   'Rate limiter misconfigured by the owning team', NULL, false, '2026-10-10T00:00:00Z');
           INSERT INTO "IncidentService" ("incidentId", "serviceId")
           VALUES ('{PUBLIC_INCIDENT}', '{CHECKOUT}'), ('{PUBLIC_INCIDENT_AGAIN}', '{CHECKOUT}'),
                  ('{PRIVATE_INCIDENT}', '{CHECKOUT}'), ('{OWNED_INCIDENT}', '{CHECKOUT}');
           INSERT INTO "IncidentOwnerTeam" ("projectId", "incidentId", "teamId", "version")
           VALUES ('{PROJECT}', '{OWNED_INCIDENT}', '{DEV_TEAM}', 1);"#
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(pool)
        .await?;
    // The code fixes: what started each run, what it carries, and its pull request's outcome.
    let fixes: [(&str, &str, &str, &str, &str, &str, i64); 6] = [
        // A regressed fix of the public incident, touching the task's file.
        (
            "c0de5000-0000-4000-8000-0000000000f1",
            "CodeFix",
            "FixFromIncident",
            PUBLIC_INCIDENT,
            "[]",
            "Regressed|Retry payment webhook synchronously on timeout|Increased p99 checkout latency by 4x.",
            92,
        ),
        // A verified fix nobody's record started.
        (
            "c0de5000-0000-4000-8000-0000000000f2",
            "CodeFix",
            "FixException",
            "",
            "[]",
            "Verified|Guard null invoice customerId before Stripe lookup|Exception rate dropped to zero.",
            85,
        ),
        // The fix of the private incident.
        (
            "c0de5000-0000-4000-8000-0000000000f3",
            "CodeFix",
            "FixFromIncident",
            PRIVATE_INCIDENT,
            "[]",
            "Verified|Fix payroll export permissions|Leak closed.",
            86,
        ),
        // A fix that carries the private incident without being started by it.
        (
            "c0de5000-0000-4000-8000-0000000000f4",
            "CodeFix",
            "FixException",
            "",
            &format!(r#"["{PRIVATE_INCIDENT}"]"#),
            "Verified|Carried a private record along|Fine.",
            87,
        ),
        // A Data Security fix: never in a repository's shared memory.
        (
            "c0de5000-0000-4000-8000-0000000000f5",
            "CodeFix",
            "FixSensitiveDataInTelemetry",
            "",
            "[]",
            "Verified|Mask card numbers in logs|Masked.",
            88,
        ),
        // The task's own run.
        (
            CURRENT_RUN,
            "CodeFix",
            "FixException",
            "",
            "[]",
            "Verified|The task being worked on now|Not yet.",
            89,
        ),
    ];
    for (run, run_type, task_type, incident, carried, outcome, number) in fixes {
        let mut parts = outcome.splitn(3, '|');
        let (status, title, summary) = (
            parts.next().unwrap_or_default(),
            parts.next().unwrap_or_default(),
            parts.next().unwrap_or_default(),
        );
        let triggered = if incident.is_empty() {
            "NULL".to_string()
        } else {
            format!("'{incident}'")
        };
        let sql = format!(
            r#"INSERT INTO "AIRun" ("_id", "projectId", "runType", "codeFixTaskType", "status", "triggeredByIncidentId", "codeRepositoryId", "codeChanges", "version")
               VALUES ('{run}', '{PROJECT}', '{run_type}', '{task_type}', 'Completed', {triggered}, '{REPOSITORY}',
                       '{{"files": [{{"path": "src/payments/webhook.ts"}}]}}'::jsonb, 1);
               INSERT INTO "AIAgentTaskPullRequest" ("projectId", "aiRunId", "codeRepositoryId", "pullRequestNumber", "title", "pullRequestState", "productionStatus", "productionSummary", "productionStatusAt", "mergedAt", "carriedIncidentIds", "version")
               VALUES ('{PROJECT}', '{run}', '{REPOSITORY}', {number}, '{title}', 'merged', '{status}', '{summary}',
                       '2026-10-1{}T00:00:00Z', '2026-10-01T00:00:00Z', '{carried}'::jsonb, 1);"#,
            number % 10
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// The Developers read incidents only as their owners; Ops reads services only for the label.
async fn narrow(pool: &PgPool) -> Result<(), sqlx::Error> {
    let sql = format!(
        r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "scope", "version")
           VALUES ('c0de5000-0000-4000-8000-000000000101', '{PROJECT}', '{DEV_TEAM}', 'IncidentMember', 'Owned', 1),
                  ('c0de5000-0000-4000-8000-000000000102', '{PROJECT}', '{OPS_TEAM}', 'ReadService', 'All', 1);
           INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId")
           VALUES ('c0de5000-0000-4000-8000-000000000102', '{LABEL}');"#
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(pool)
        .await?;
    Ok(())
}

async fn lessons() -> LessonStore {
    let store = LessonStore::new(Arc::new(LocalCacheBackend::new(64)));
    let candidate = LessonCandidate {
        source: LessonSource::HumanMergedEdit,
        category: LessonCategory::CodingConvention,
        summary: "Use OneUptimeDate helpers instead of raw Date.now".to_string(),
        guidance:
            "Reviewers replaced raw Date.now() calls with OneUptimeDate helpers in src/payments."
                .to_string(),
        file_patterns: vec!["src/payments".to_string()],
        pull_request_number: Some(88),
        pull_request_url: None,
        confidence: Some(0.8),
        human_confirmed: true,
    };
    store
        .record(PROJECT, REPOSITORY, &[candidate], chrono::Utc::now())
        .await;
    store
}

fn service(pool: &PgPool) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    )
}

async fn brief_for(
    pool: &PgPool,
    service_ids: &[String],
    service_name: Option<&str>,
) -> Result<(String, BriefCounts), Box<dyn std::error::Error>> {
    let (store, db) = (lessons().await, service(pool));
    let candidates = vec!["src/payments/webhook.ts".to_string()];
    let mut input = MemoryBriefInput::new(
        Uuid::parse_str(PROJECT)?,
        Uuid::parse_str(REPOSITORY)?,
        &candidates,
    );
    input.service_ids = service_ids;
    input.service_name = service_name;
    input.exclude_run_id = Some(Uuid::parse_str(CURRENT_RUN)?);
    Ok(build(
        MemoryStores {
            lessons: &store,
            database: Some(MemoryDatabase { db: &db, pool }),
        },
        &input,
    )
    .await)
}

#[tokio::test]
async fn a_brief_tells_what_every_reader_of_the_project_may_see_and_nothing_private() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    narrow(&pool).await?;
    let (brief, counts) =
        brief_for(&pool, &[CHECKOUT.to_string(), PAYROLL.to_string()], None).await?;

    // 1. The repository's lessons.
    assert!(brief.contains("### Repository lessons"), "{brief}");
    assert!(brief.contains("\"Use OneUptimeDate helpers instead of raw Date.now\""));
    // 2. The past fixes: the regressed warning first, with the task's file, then the verified.
    assert!(
        brief.contains("### Past code-fix outcomes in this repository"),
        "{brief}"
    );
    assert!(brief.contains(
        "- [REGRESSED in production (avoid repeating) | PR #92 | files: src/payments/webhook.ts] \"Retry payment webhook synchronously on timeout\" — \"Increased p99 checkout latency by 4x.\""
    ), "{brief}");
    assert!(brief.contains("VERIFIED in production | PR #85"), "{brief}");
    assert!(brief.find("PR #92") < brief.find("PR #85"));
    // Never the fix of a private incident, one carrying it, a Data Security fix, or the task's own.
    for left_out in [
        "Fix payroll export permissions",
        "Carried a private record along",
        "Mask card numbers in logs",
        "The task being worked on now",
    ] {
        assert!(!brief.contains(left_out), "{left_out}: {brief}");
    }
    assert_eq!(
        (counts.regressed_outcomes, counts.verified_outcomes),
        (1, 1)
    );
    // 3. The team's notes on checkout - never payroll's, which a label sets apart from Ops.
    assert!(brief.contains("### Service team notes"), "{brief}");
    assert!(brief.contains(
        "- [Service \"checkout\" | 2026-10-12] \"Always pass idempotencyKey when retrying Stripe charges.\""
    ), "{brief}");
    assert!(!brief.contains("Payroll exports run at night"), "{brief}");
    assert_eq!(counts.service_notes, 1);
    // 4. Checkout's recurring failure, seen twice, with what its postmortem says prevents it -
    // never the private incident's cause, nor that of the incident a team owns.
    assert!(
        brief.contains("### Recurring service failure modes & postmortem takeaways"),
        "{brief}"
    );
    assert!(
        brief.contains("[Service \"checkout\" | seen 2x | last 2026-10-08]"),
        "{brief}"
    );
    assert!(brief.contains("connection pool exhausted"), "{brief}");
    assert!(
        brief
            .contains("prevention: \"Enforce pool cap and release connections in finally blocks\""),
        "{brief}"
    );
    for left_out in [
        "Salaries exported",
        "Payroll data leak",
        "Rate limiter misconfigured",
    ] {
        assert!(!brief.contains(left_out), "{left_out}: {brief}");
    }
    assert!(brief.chars().count() <= 4_000);
    Ok(())
}

#[tokio::test]
async fn a_project_that_narrows_nobody_tells_every_record_but_a_private_one() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let (brief, counts) =
        brief_for(&pool, &[CHECKOUT.to_string(), PAYROLL.to_string()], None).await?;
    // Both services' notes, and the owned incident's cause: nobody is narrowed on them.
    assert!(brief.contains("Payroll exports run at night"), "{brief}");
    assert!(brief.contains("Rate limiter misconfigured"), "{brief}");
    assert_eq!(counts.service_notes, 2);
    // Never what is private, nor a fix carrying it.
    for left_out in [
        "Salaries exported",
        "Fix payroll export permissions",
        "Carried a private record along",
    ] {
        assert!(!brief.contains(left_out), "{left_out}: {brief}");
    }
    Ok(())
}

/// The fixes for an exception, for an AI insight and for the traces of a service: told of
/// checkout's, and of payroll's, which a label sets apart from Ops, only where nobody reads
/// services for a label. One for an exception that is gone is not told.
#[tokio::test]
async fn a_brief_tells_of_the_fixes_whose_subject_every_reader_may_read() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let id = |number: usize| format!("c0de5000-0000-4000-8000-{number:012x}");
    let mut sql = r#"DELETE FROM "AIAgentTaskPullRequest";"#.to_string();
    // Of each fix: its title, its kind, what it is for, and whether it is told in a project that
    // limits nobody and in one that does.
    let mut fixes = vec![(
        "Look into an error that is gone".to_string(),
        "FixException",
        format!("'{}', NULL, NULL", id(0x700)),
        [false, false],
    )];
    for (name, service, number) in [("checkout", CHECKOUT, 0x500), ("payroll", PAYROLL, 0x600)] {
        let (exception, insight) = (id(number), id(number + 1));
        sql.push_str(&format!(
            r#"INSERT INTO "TelemetryException" ("_id", "projectId", "primaryEntityId", "fingerprint", "version")
               VALUES ('{exception}', '{PROJECT}', '{service}', '{name}', 1);
               INSERT INTO "AIInsight" ("_id", "projectId", "insightType", "status", "severity", "fingerprint", "title",
                      "detailMarkdown", "resourceType", "resourceId", "firstSeenAt", "lastSeenAt", "version")
               VALUES ('{insight}', '{PROJECT}', 'TraceSlowOperation', 'ActionRequired', 'High', '{name}', 'Slow',
                      'Slow', 'Service', '{service}', now(), now(), 1);"#
        ));
        for (what, task_type, about) in [
            (
                "error",
                "FixException",
                format!("'{exception}', NULL, NULL"),
            ),
            (
                "insight",
                "FixPerformance",
                format!("NULL, '{insight}', NULL"),
            ),
            (
                "traces",
                "ImproveTracing",
                format!(r#"NULL, NULL, '{{"telemetryServiceId": "{service}"}}'::jsonb"#),
            ),
        ] {
            let title = format!("Look into the {what} of {name}");
            fixes.push((title, task_type, about, [true, service == CHECKOUT]));
        }
    }
    for (nth, (title, task_type, about, _)) in fixes.iter().enumerate() {
        let (run, number) = (id(0x800 + nth), 200 + nth);
        sql.push_str(&format!(
            r#"INSERT INTO "AIRun" ("_id", "projectId", "runType", "codeFixTaskType", "status", "codeRepositoryId",
                      "version", "triggeredByTelemetryExceptionId", "triggeredByAiInsightId", "taskContext")
               VALUES ('{run}', '{PROJECT}', 'CodeFix', '{task_type}', 'Completed', '{REPOSITORY}', 1, {about});
               INSERT INTO "AIAgentTaskPullRequest" ("projectId", "aiRunId", "codeRepositoryId", "pullRequestNumber",
                      "title", "pullRequestState", "productionStatus", "productionStatusAt", "version")
               VALUES ('{PROJECT}', '{run}', '{REPOSITORY}', {number}, '{title}', 'closed', 'Verified', now(), 1);"#
        ));
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(&pool)
        .await?;

    for is_narrowed in [false, true] {
        if is_narrowed {
            narrow(&pool).await?;
        }
        for (title, _, _, is_told) in &fixes {
            // A brief holds a few fixes: each is asked for by itself.
            sqlx::query(
                r#"UPDATE "AIAgentTaskPullRequest" SET "pullRequestState" =
                     CASE WHEN "title" = $1 THEN 'merged' ELSE 'closed' END"#,
            )
            .bind(title)
            .execute(&pool)
            .await?;
            let (brief, _) = brief_for(&pool, &[CHECKOUT.to_string()], None).await?;
            let is_told = is_told[usize::from(is_narrowed)];
            assert_eq!(brief.contains(title.as_str()), is_told, "{title}: {brief}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_service_is_found_by_its_name_and_one_set_apart_is_not() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    narrow(&pool).await?;
    // Named like the task's service: checkout's notes and failures.
    let (brief, _) = brief_for(&pool, &[], Some("Checkout")).await?;
    assert!(brief.contains("Always pass idempotencyKey"), "{brief}");
    assert!(brief.contains("seen 2x"), "{brief}");
    // Payroll is set apart: named, by id or by name, it is never read.
    let (brief, counts) = brief_for(&pool, &[PAYROLL.to_string()], Some("payroll")).await?;
    assert!(!brief.contains("Payroll exports run at night"), "{brief}");
    assert_eq!((counts.service_notes, counts.service_failure_modes), (0, 0));
    // The repository's own memory is still told.
    assert!(brief.contains("PR #92"), "{brief}");
    Ok(())
}
