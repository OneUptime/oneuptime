use chrono::{Duration, Utc};
use serde_json::json;
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn agent_command_finished_covers_terminal_claim_timeout_run_timeout_and_missing_job(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'AgentCmdProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("acmd-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    // 1. Missing job -> Err
    let missing_job = EnqueuedAgentJob {
        job_id: Uuid::new_v4(),
        target_agent_id: Uuid::new_v4(),
        claim_deadline_at: Utc::now() + Duration::seconds(60),
    };
    assert!(finished(
        &pool,
        &missing_job,
        AgentKind::Kubernetes,
        "kubectl get pods"
    )
    .await
    .is_err());

    let insert_job = |id: Uuid,
                      status: &'static str,
                      output: Option<&'static str>,
                      claimed_at: Option<chrono::DateTime<Utc>>,
                      timeout_ms: i32| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                r#"INSERT INTO "RunnerJob" (
                       "_id", "version", "projectId", "origin", "stepId", "stepType",
                       "runsOnGlobalRunner", "script", "payload", "timeoutInMs",
                       "status", "output", "claimedAt", "claimDeadlineAt"
                   ) VALUES ($1, 1, $2, 'AiInvestigation', 'step-1', 'Kubectl', FALSE,
                             'kubectl get pods', $3, $4, $5, $6, $7, now() + interval '60 seconds')"#,
            )
            .bind(id)
            .bind(project_id)
            .bind(json!({}))
            .bind(timeout_ms)
            .bind(status)
            .bind(output)
            .bind(claimed_at)
            .execute(&pool)
            .await
        }
    };

    // 2. Succeeded job returns immediately with stdout
    let ok_id = Uuid::new_v4();
    insert_job(ok_id, "Succeeded", Some("pod-a Running\n"), None, 5_000).await?;
    let ok_out = finished(
        &pool,
        &EnqueuedAgentJob {
            job_id: ok_id,
            target_agent_id: Uuid::new_v4(),
            claim_deadline_at: Utc::now() + Duration::seconds(60),
        },
        AgentKind::Kubernetes,
        "kubectl get pods",
    )
    .await
    .map_err(|e| format!("{e}"))?;
    assert!(ok_out.success);
    assert!(ok_out.text.contains("pod-a Running"));

    // 3. Cancelled job returns cancelled error
    let cancel_id = Uuid::new_v4();
    insert_job(cancel_id, "Cancelled", None, None, 5_000).await?;
    let cancel_out = finished(
        &pool,
        &EnqueuedAgentJob {
            job_id: cancel_id,
            target_agent_id: Uuid::new_v4(),
            claim_deadline_at: Utc::now() + Duration::seconds(60),
        },
        AgentKind::Resource,
        "df -h",
    )
    .await
    .map_err(|e| format!("{e}"))?;
    assert!(!cancel_out.success);
    assert!(cancel_out.text.contains("cancelled"));

    // 4. Pending job past claim_deadline -> timed out automatically by finished()
    let pending_id = Uuid::new_v4();
    insert_job(pending_id, "Pending", None, None, 5_000).await?;
    let pending_out = finished(
        &pool,
        &EnqueuedAgentJob {
            job_id: pending_id,
            target_agent_id: Uuid::new_v4(),
            claim_deadline_at: Utc::now() - Duration::seconds(5),
        },
        AgentKind::Kubernetes,
        "kubectl get nodes",
    )
    .await
    .map_err(|e| format!("{e}"))?;
    assert!(!pending_out.success);
    assert!(pending_out.text.contains("Nothing was run"));

    // 5. Claimed job past timeout + grace -> timed out automatically by finished()
    let claimed_id = Uuid::new_v4();
    insert_job(
        claimed_id,
        "Running",
        None,
        Some(Utc::now() - Duration::seconds(60)),
        1_000,
    )
    .await?;
    let claimed_out = finished(
        &pool,
        &EnqueuedAgentJob {
            job_id: claimed_id,
            target_agent_id: Uuid::new_v4(),
            claim_deadline_at: Utc::now() + Duration::seconds(60),
        },
        AgentKind::Resource,
        "uptime",
    )
    .await
    .map_err(|e| format!("{e}"))?;
    assert!(!claimed_out.success);
    assert!(claimed_out.text.contains("is unknown"));

    Ok(())
}
