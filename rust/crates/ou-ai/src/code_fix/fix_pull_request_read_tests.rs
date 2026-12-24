use std::sync::Arc;

use chrono::{Duration, Utc};
use ou_code_host::ci_status::{CodeHostCiSummary, FixPullRequestCiStatus};
use ou_code_host::pull_request_state::PullRequestState;
use ou_db_pg::{
    PgService, PgServiceConfig, RecordingAuditEmitter, RecordingRealtimeEmitter,
    RecordingWorkflowEmitter, SqlxPgExecutor,
};
use serde_json::json;
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn fix_pull_request_reads_covers_ci_red_regression_close_decline_merge_resolve_and_action_items(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let reads = FixPullRequestReads::new(pool.clone(), Arc::clone(&service));
    assert!(format!("{reads:?}").contains("FixPullRequestReads"));

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'PrReadProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("prread-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let svc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'checkout', 'checkout')"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Seed two TelemetryExceptions (one for Merged auto-resolve, one for Closed aiFixDeclinedAt)
    let exc_merge = Uuid::new_v4();
    let exc_close = Uuid::new_v4();
    for (eid, fp) in [(exc_merge, "fp-m"), (exc_close, "fp-c")] {
        sqlx::query(
            r#"INSERT INTO "TelemetryException" (
                   "_id", "version", "projectId", "primaryEntityId", "exceptionType",
                   "message", "stackTrace", "fingerprint", "occuranceCount", "firstSeenAt", "lastSeenAt"
               ) VALUES ($1, 1, $2, $3, 'TypeError', 'boom', '', $4, 5, NOW(), NOW())"#,
        )
        .bind(eid)
        .bind(project_id)
        .bind(svc_id)
        .bind(fp)
        .execute(&pool)
        .await?;
    }

    // Seed an Incident + open IncidentPostmortemActionItem linked to merge run
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Created', 'created', '#ff0000', 1)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber")
           VALUES ($1, 1, $2, 'Checkout outage', 'checkout-outage', $3, $4, 1)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;

    let run_merge = Uuid::new_v4();
    let run_close = Uuid::new_v4();
    let run_regtest = Uuid::new_v4();
    for (rid, ttype, exc) in [
        (run_merge, "FixException", Some(exc_merge)),
        (run_close, "FixException", Some(exc_close)),
        (run_regtest, "WriteRegressionTest", None),
    ] {
        sqlx::query(
            r#"INSERT INTO "AIRun" (
                   "_id", "version", "projectId", "runType", "status",
                   "codeFixTaskType", "triggeredByTelemetryExceptionId"
               ) VALUES ($1, 1, $2, 'CodeFix', 'Completed', $3, $4)"#,
        )
        .bind(rid)
        .bind(project_id)
        .bind(ttype)
        .bind(exc)
        .execute(&pool)
        .await?;
    }

    let action_item_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentPostmortemActionItem" (
               "_id", "version", "projectId", "incidentId", "title", "status", "codeTaskId"
           ) VALUES ($1, 1, $2, $3, 'Add null guard', 'Open', $4)"#,
    )
    .bind(action_item_id)
    .bind(project_id)
    .bind(inc_id)
    .bind(run_merge)
    .execute(&pool)
    .await?;

    let insert_pr = |id: Uuid, run_id: Option<Uuid>, num: i32, baseline: Option<Value>| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                r#"INSERT INTO "AIAgentTaskPullRequest" (
                       "_id", "version", "projectId", "aiRunId", "title", "pullRequestState",
                       "pullRequestNumber", "productionBaseline"
                   ) VALUES ($1, 1, $2, $3, 'PR title', 'open', $4, $5)"#,
            )
            .bind(id)
            .bind(project_id)
            .bind(run_id)
            .bind(num)
            .bind(baseline)
            .execute(&pool)
            .await
        }
    };

    let pr_reg = Uuid::new_v4();
    let pr_merge = Uuid::new_v4();
    let pr_close = Uuid::new_v4();
    let pr_ext = Uuid::new_v4();
    insert_pr(pr_reg, Some(run_regtest), 10, None).await?;
    insert_pr(pr_merge, Some(run_merge), 11, None).await?;
    insert_pr(pr_close, Some(run_close), 12, None).await?;
    insert_pr(
        pr_ext,
        None,
        13,
        Some(json!({
            "externalWatch": {
                "productionCheck": "Exception",
                "mode": "DeployGuardrail"
            }
        })),
    )
    .await?;

    let mut task_types = RunTaskTypes::new();
    let now = Utc::now();

    // 1. No-op Open read with no CI or next_read_at
    reads
        .record(
            &FixPullRequestRow {
                id: pr_reg,
                project_id,
                ai_run_id: Some(run_regtest),
                number: Some(10),
                ci_status: None,
            },
            FixPullRequestRead {
                state: PullRequestState::Open,
                merge_commit_sha: None,
                merged_at: None,
                ci: None,
                label: "acme/api#10".to_string(),
            },
            None,
            &mut task_types,
        )
        .await?;

    // 2. Open read with CI Red on WriteRegressionTest -> mapped to ExpectedFailure + ProgressLog event
    reads
        .record(
            &FixPullRequestRow {
                id: pr_reg,
                project_id,
                ai_run_id: Some(run_regtest),
                number: Some(10),
                ci_status: None,
            },
            FixPullRequestRead {
                state: PullRequestState::Open,
                merge_commit_sha: None,
                merged_at: None,
                ci: Some(CodeHostCiSummary {
                    conclusion: FixPullRequestCiStatus::Red,
                    total: 2,
                    completed: 2,
                    failed: 1,
                    pending: 0,
                }),
                label: "acme/api#10".to_string(),
            },
            Some(now + Duration::minutes(10)),
            &mut task_types,
        )
        .await?;

    // 3. Merged FixException PR -> auto-resolves exception, closes postmortem action item, starts production watch
    reads
        .record(
            &FixPullRequestRow {
                id: pr_merge,
                project_id,
                ai_run_id: Some(run_merge),
                number: Some(11),
                ci_status: None,
            },
            FixPullRequestRead {
                state: PullRequestState::Merged,
                merge_commit_sha: Some("deadbeef1234".to_string()),
                merged_at: Some(now),
                ci: None,
                label: "acme/api#11".to_string(),
            },
            None,
            &mut task_types,
        )
        .await?;

    let is_resolved: Option<bool> =
        sqlx::query_scalar(r#"SELECT "isResolved" FROM "TelemetryException" WHERE "_id" = $1"#)
            .bind(exc_merge)
            .fetch_one(&pool)
            .await?;
    assert_eq!(is_resolved, Some(true));

    let item_status: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "IncidentPostmortemActionItem" WHERE "_id" = $1"#,
    )
    .bind(action_item_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(item_status, "Done");

    // 4. Closed FixException PR -> sets aiFixDeclinedAt
    reads
        .record(
            &FixPullRequestRow {
                id: pr_close,
                project_id,
                ai_run_id: Some(run_close),
                number: Some(12),
                ci_status: None,
            },
            FixPullRequestRead {
                state: PullRequestState::Closed,
                merge_commit_sha: None,
                merged_at: None,
                ci: None,
                label: "acme/api#12".to_string(),
            },
            None,
            &mut task_types,
        )
        .await?;
    let declined: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "aiFixDeclinedAt" FROM "TelemetryException" WHERE "_id" = $1"#,
    )
    .bind(exc_close)
    .fetch_one(&pool)
    .await?;
    assert!(declined.is_some());

    // 5. External watch PR without ai_run_id -> reads productionCheck from productionBaseline
    reads
        .record(
            &FixPullRequestRow {
                id: pr_ext,
                project_id,
                ai_run_id: None,
                number: Some(13),
                ci_status: None,
            },
            FixPullRequestRead {
                state: PullRequestState::Merged,
                merge_commit_sha: Some("cafebabe".to_string()),
                merged_at: Some(now),
                ci: None,
                label: "acme/api#13".to_string(),
            },
            None,
            &mut task_types,
        )
        .await?;
    let prod_check: Option<String> = sqlx::query_scalar(
        r#"SELECT "productionCheck" FROM "AIAgentTaskPullRequest" WHERE "_id" = $1"#,
    )
    .bind(pr_ext)
    .fetch_one(&pool)
    .await?;
    assert_eq!(prod_check.as_deref(), Some("Exception"));

    // 6. is_watched_here returns true for every locally implemented check
    assert!(
        reads
            .is_watched_here(
                &FixPullRequestRow {
                    id: pr_reg,
                    project_id,
                    ai_run_id: Some(run_regtest),
                    number: Some(10),
                    ci_status: None,
                },
                FixProductionCheck::TelemetryLeak,
            )
            .await
    );

    // 7. apply_exception_feedback with missing run & non-FixException run (WriteRegressionTest)
    reads
        .apply_exception_feedback(Uuid::new_v4(), PullRequestState::Merged)
        .await;
    reads
        .apply_exception_feedback(run_regtest, PullRequestState::Merged)
        .await;

    Ok(())
}

/// The open action items a merged pull request was asked for are done as by any other change:
/// workflows, open pages and the audit log are told of each once, however often the merge is
/// read. An item somebody decided against stays as it is.
#[tokio::test]
async fn a_merged_pull_request_tells_of_the_action_items_it_does() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let workflows = Arc::new(RecordingWorkflowEmitter::default());
    let pages = Arc::new(RecordingRealtimeEmitter::default());
    let audit_log = Arc::new(RecordingAuditEmitter::default());
    let config = PgServiceConfig {
        workflow_emitter: Some(workflows.clone()),
        realtime_emitter: Some(pages.clone()),
        audit_emitter: Some(audit_log.clone()),
        ..PgServiceConfig::default()
    };
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let reads = FixPullRequestReads::new(pool.clone(), Arc::new(PgService::new(executor, config)));
    let [project, state, severity, incident, run, open, decided] = [(); 7].map(|()| Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r##"INSERT INTO "Project" ("_id", "version", "name", "slug")
            VALUES ('{project}', 1, 'Shop', 'shop-{project}');
            INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
            VALUES ('{state}', 1, '{project}', 'Resolved', 'resolved', '#22c55e', 1);
            INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
            VALUES ('{severity}', 1, '{project}', 'Major', 'major', '#dc2626', 1);
            INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
            VALUES ('{incident}', 1, '{project}', 'Checkout is down', 'incident-{incident}', '{state}', '{severity}');
            INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "codeFixTaskType")
            VALUES ('{run}', 1, '{project}', 'CodeFix', 'Completed', 'CodeRequest');
            INSERT INTO "IncidentPostmortemActionItem" ("_id", "version", "projectId", "incidentId", "title", "status", "codeTaskId")
            VALUES ('{open}', 1, '{project}', '{incident}', 'Retry the queue', 'Open', '{run}'),
                   ('{decided}', 1, '{project}', '{incident}', 'Rewrite the queue', 'WontDo', '{run}')"##
    )))
    .execute(&pool)
    .await?;
    for _ in 0..2 {
        reads.close_action_items_of(run, Some(7)).await;
    }

    let items: Vec<(Uuid, String, bool)> = sqlx::query_as(
        r#"SELECT "_id", "status", "closedAt" IS NOT NULL FROM "IncidentPostmortemActionItem"
           ORDER BY "status""#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        items,
        vec![
            (open, "Done".to_string(), true),
            (decided, "WontDo".to_string(), false)
        ]
    );
    let table = "IncidentPostmortemActionItem";
    let done = (open.to_string(), json!("Done"));
    let started: Vec<(String, Value)> = (workflows.events().into_iter())
        .filter(|event| event.table_name == table && event.trigger == "on-update")
        .map(|event| (event.record_id, event.data["status"].clone()))
        .collect();
    assert_eq!(started, vec![done.clone()]);
    let recorded: Vec<(String, Value)> = (audit_log.updates().into_iter())
        .filter(|update| update.event.table_name == table && update.event.actor_type == "System")
        .map(|update| (update.event.record_id, update.after["status"].clone()))
        .collect();
    assert_eq!(recorded, vec![done]);
    let told: Vec<String> = (pages.events().into_iter())
        .filter(|event| event.table_name == table)
        .map(|event| event.record_id)
        .collect();
    assert_eq!(told, vec![open.to_string()]);
    let feed: Vec<String> =
        sqlx::query_scalar(r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed""#)
            .fetch_all(&pool)
            .await?;
    assert_eq!(
        feed,
        vec![action_item_done_by_pull_request_markdown(
            "Retry the queue",
            Some(7)
        )]
    );
    Ok(())
}
