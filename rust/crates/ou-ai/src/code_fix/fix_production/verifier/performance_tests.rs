use std::sync::Arc;

use chrono::Utc;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map};
use uuid::Uuid;

use super::super::super::check::FixProductionStatus;
use super::super::{FixProductionVerifier, FollowedFix};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn perf_fix(
    project_id: Uuid,
    ai_run_id: Option<Uuid>,
    baseline: Map<String, serde_json::Value>,
) -> FollowedFix {
    FollowedFix {
        id: Uuid::new_v4(),
        project_id,
        ai_run_id,
        data_security_issue_id: None,
        created_by_user_id: None,
        code_repository_id: None,
        created_at: Some(Utc::now()),
        merge_commit_sha: None,
        merged_at: Some(Utc::now()),
        production_status: Some("Watching".to_string()),
        production_status_at: Some(Utc::now()),
        production_summary: None,
        production_check: Some("Performance".to_string()),
        production_baseline: baseline,
        pull_request_number: Some(9),
        pull_request_url: None,
        deployed_at: None,
        deployed_version: None,
        deployed_commit_sha: None,
        repo_organization_name: None,
        repo_name: None,
        repository: None,
        linked_fix_shown_written: false,
    }
}

#[tokio::test]
async fn performance_target_and_insight_target_cover_external_insight_and_task_context_paths(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let verifier = FixProductionVerifier::new(pool.clone(), db, ch);

    let project_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let insight_lat = Uuid::new_v4();
    let insight_slow = Uuid::new_v4();
    let insight_other = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, $2, $2, 1, 'PerfTargetProj', $3)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("perf-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug")
           VALUES ($1, $2, $2, 1, $3, 'checkout-svc', 'checkout-svc')"#,
    )
    .bind(svc_id)
    .bind(now)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Seed 3 insights: TraceLatencyRegression, TraceSlowOperation (serviceId in evidence + performanceFindings fallback), and Other
    sqlx::query(
        r#"INSERT INTO "AIInsight" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "telemetryServiceId",
               "insightType", "fingerprint", "severity", "status", "title", "detailMarkdown",
               "evidence", "firstSeenAt", "lastSeenAt"
           ) VALUES
           ($1, $2, $2, 1, $3, $4, 'TraceLatencyRegression', 'fp-lat', 'High', 'Open', 'Lat', 'd', $5, $2, $2),
           ($6, $2, $2, 1, $3, NULL, 'TraceSlowOperation', 'fp-slow', 'High', 'Open', 'Slow', 'd', $7, $2, $2),
           ($8, $2, $2, 1, $3, $4, 'LogErrorPattern', 'fp-other', 'Low', 'Open', 'Other', 'd', '{}'::jsonb, $2, $2)"#,
    )
    .bind(insight_lat)
    .bind(now)
    .bind(project_id)
    .bind(svc_id)
    .bind(json!({"latency": {"operationName": "GET /cart"}}))
    .bind(insight_slow)
    .bind(json!({
        "trace": {
            "serviceId": svc_id.to_string(),
            "performanceFindings": [{"findingType": "NPlusOne", "parentSpanName": "SELECT items"}]
        }
    }))
    .bind(insight_other)
    .execute(&pool)
    .await?;

    // 1. External watch naming targetServiceId directly
    let mut b1 = Map::new();
    b1.insert(
        "externalWatch".to_string(),
        json!({"targetServiceId": svc_id.to_string(), "targetSpanName": "POST /pay"}),
    );
    let t1 = verifier
        .performance_target(&perf_fix(project_id, None, b1))
        .await?
        .map_err(|v| v.summary)?;
    assert_eq!(t1.service_id, svc_id);
    assert_eq!(t1.service_name.as_deref(), Some("checkout-svc"));
    assert_eq!(t1.span_name.as_deref(), Some("POST /pay"));

    // 2. External watch naming targetInsightId (TraceSlowOperation with evidence.trace.serviceId & performanceFindings fallback)
    let mut b2 = Map::new();
    b2.insert(
        "externalWatch".to_string(),
        json!({"targetInsightId": insight_slow.to_string()}),
    );
    let t2 = verifier
        .performance_target(&perf_fix(project_id, None, b2))
        .await?
        .map_err(|v| v.summary)?;
    assert_eq!(t2.service_id, svc_id);
    assert_eq!(t2.insight_id, Some(insight_slow));

    // 3. External watch naming neither service nor usable insight -> Unverifiable
    let mut b3 = Map::new();
    b3.insert(
        "externalWatch".to_string(),
        json!({"targetInsightId": insight_other.to_string()}),
    );
    let v3 = verifier
        .performance_target(&perf_fix(project_id, None, b3))
        .await?;
    assert!(matches!(
        v3,
        Err(ref v) if v.status == FixProductionStatus::Unverifiable
    ));

    // 4. Missing AI run & no external watch -> Unverifiable
    let v4 = verifier
        .performance_target(&perf_fix(project_id, Some(Uuid::new_v4()), Map::new()))
        .await?;
    assert!(matches!(
        v4,
        Err(ref v) if v.status == FixProductionStatus::Unverifiable
    ));

    // 5. AI run with TraceLatencyRegression insight -> resolves latency.operationName
    let run_lat = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "triggeredByAiInsightId")
           VALUES ($1, 1, $2, 'CodeFix', 'Completed', $3)"#,
    )
    .bind(run_lat)
    .bind(project_id)
    .bind(insight_lat)
    .execute(&pool)
    .await?;
    let t5 = verifier
        .performance_target(&perf_fix(project_id, Some(run_lat), Map::new()))
        .await?
        .map_err(|v| v.summary)?;
    assert_eq!(t5.span_name.as_deref(), Some("GET /cart"));
    assert_eq!(t5.insight_id, Some(insight_lat));

    // 6. AI run without insight: missing finding -> Unverifiable; unknown service -> Unverifiable; known service -> Ok
    let run_nofind = Uuid::new_v4();
    let run_unknown_svc = Uuid::new_v4();
    let run_ok = Uuid::new_v4();
    for (rid, ctx) in [
        (run_nofind, json!({})),
        (
            run_unknown_svc,
            json!({"serviceName": "ghost-svc", "performanceFindings": [{"parentSpanName": "GET /x"}]}),
        ),
        (
            run_ok,
            json!({"serviceName": "checkout-svc", "performanceFindings": [{"parentSpanName": "GET /ok"}]}),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "taskContext")
               VALUES ($1, 1, $2, 'CodeFix', 'Completed', $3)"#,
        )
        .bind(rid)
        .bind(project_id)
        .bind(ctx)
        .execute(&pool)
        .await?;
    }
    assert!(verifier
        .performance_target(&perf_fix(project_id, Some(run_nofind), Map::new()))
        .await?
        .is_err());
    assert!(verifier
        .performance_target(&perf_fix(project_id, Some(run_unknown_svc), Map::new()))
        .await?
        .is_err());
    let t6 = verifier
        .performance_target(&perf_fix(project_id, Some(run_ok), Map::new()))
        .await?
        .map_err(|v| v.summary)?;
    assert_eq!(t6.service_id, svc_id);
    assert_eq!(t6.span_name.as_deref(), Some("GET /ok"));

    Ok(())
}
