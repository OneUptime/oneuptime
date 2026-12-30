use std::sync::Arc;

use chrono::Utc;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map};
use uuid::Uuid;

use super::super::super::check::FixProductionStatus;
use super::super::super::side_effect_guard::GuardedFixProductionVerdict;
use super::super::super::telemetry_verdict::TelemetryFixSignal;
use super::super::super::verdict::FixProductionVerdict;
use super::super::{FixProductionVerifier, FixRun, FollowedFix};

#[tokio::test]
async fn telemetry_target_and_post_telemetry_verdict_cover_all_recipes_and_verdict_leads(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let verifier = FixProductionVerifier::new(pool.clone(), db, ch);

    let project_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let insight_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let sev_id = Uuid::new_v4();
    let state_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, $2, $2, 1, 'TelFix Test', $3)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("tf-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AIInsight" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "insightType", "status", "severity", "fingerprint", "title",
               "detailMarkdown", "evidence", "occurrenceCount", "firstSeenAt", "lastSeenAt"
           ) VALUES ($1, $2, $2, 1, $3, 'TraceMissingTracing', 'FixOpened', 'Medium', 'fp-tmt',
                     'Missing tracing', 'Details', $4::jsonb, 1, $2, $2)"#,
    )
    .bind(insight_id)
    .bind(now)
    .bind(project_id)
    .bind(json!({ "trace": { "serviceId": svc_id.to_string() } }))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "order", "color")
           VALUES ($1, $2, $2, 1, $3, 'Sev1', 'sev1', 1, '#ff0000')"#,
    )
    .bind(sev_id)
    .bind(now)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "order", "color")
           VALUES ($1, $2, $2, 1, $3, 'Investigating', 'investigating', 1, '#ffaa00')"#,
    )
    .bind(state_id)
    .bind(now)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "createdAt", "updatedAt", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber")
           VALUES ($1, $2, $2, 1, $3, 'Missing spans', 'missing-spans', $4, $5, 1)"#,
    )
    .bind(inc_id)
    .bind(now)
    .bind(project_id)
    .bind(state_id)
    .bind(sev_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "createdAt", "updatedAt", "version", "projectId", "runType", "status", "triggeredByIncidentId")
           VALUES ($1, $2, $2, 1, $3, 'CodeFix', 'Completed', $4)"#,
    )
    .bind(run_id)
    .bind(now)
    .bind(project_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;

    let fix = FollowedFix {
        id: Uuid::new_v4(),
        project_id,
        ai_run_id: Some(run_id),
        data_security_issue_id: None,
        created_by_user_id: None,
        code_repository_id: None,
        created_at: Some(now),
        merge_commit_sha: None,
        merged_at: Some(now),
        production_status: Some("Watching".to_string()),
        production_status_at: Some(now),
        production_summary: None,
        production_check: Some("Telemetry".to_string()),
        production_baseline: Map::new(),
        pull_request_number: Some(9),
        pull_request_url: Some("https://github.com/acme/api/pull/9".to_string()),
        deployed_at: None,
        deployed_version: None,
        deployed_commit_sha: None,
        repo_organization_name: None,
        repo_name: None,
        repository: None,
        linked_fix_shown_written: false,
    };

    // 1. CodeRequest backed by TraceMissingTracing insight
    let code_req_run = FixRun {
        task_type: Some("CodeRequest".to_string()),
        insight_id: Some(insight_id),
        exception_id: None,
        incident_id: None,
        alert_id: None,
        task_context: None,
    };
    let t1 = verifier.telemetry_target(&fix, &code_req_run).await?;
    assert_eq!(t1.service_id, Some(svc_id));
    assert_eq!(t1.signals, vec![TelemetryFixSignal::Spans]);
    assert_eq!(t1.insight_id, Some(insight_id));

    // 2. ImproveLogging & ImproveTracing & fallback instrumentation
    let log_run = FixRun {
        task_type: Some("ImproveLogging".to_string()),
        insight_id: None,
        exception_id: None,
        incident_id: None,
        alert_id: None,
        task_context: Some(json!({ "telemetryServiceId": svc_id.to_string() })),
    };
    let t_log = verifier.telemetry_target(&fix, &log_run).await?;
    assert_eq!(t_log.signals, vec![TelemetryFixSignal::Logs]);

    let trace_run = FixRun {
        task_type: Some("ImproveTracing".to_string()),
        ..log_run.clone()
    };
    let t_trace = verifier.telemetry_target(&fix, &trace_run).await?;
    assert_eq!(t_trace.signals, vec![TelemetryFixSignal::Spans]);

    let other_run = FixRun {
        task_type: Some("Other".to_string()),
        ..log_run
    };
    let t_other = verifier.telemetry_target(&fix, &other_run).await?;
    assert_eq!(
        t_other.signals,
        vec![TelemetryFixSignal::Spans, TelemetryFixSignal::Logs]
    );

    // 3. post_telemetry_verdict: Verified, Side-effect Regressed, and Telemetry Regressed
    for (status, side_eff, summary) in [
        (FixProductionStatus::Verified, false, "Spans arriving now."),
        (FixProductionStatus::Regressed, true, "Error rate spiked."),
        (FixProductionStatus::Regressed, false, "Telemetry dropped."),
    ] {
        verifier
            .post_telemetry_verdict(
                &fix,
                &GuardedFixProductionVerdict {
                    verdict: FixProductionVerdict::new(status, summary),
                    side_effect_regressed: side_eff,
                    side_effect_reasons: Vec::new(),
                },
            )
            .await?;
    }
    Ok(())
}
