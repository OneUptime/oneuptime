//! What OneUptime AI starts reaches the workers: it is queued on the queue the server makes when
//! it starts, and taken as a worker takes it.

use std::time::Duration;

use ou_ai::{approve_and_execute_suggestion_pg, evaluate_rules_for_incident};
use ou_jobs::{ClaimedJob, PgJobQueue};
use serde_json::json;
use uuid::Uuid;

use crate::support::{TestResult, World};

/// The next job of `queue`, as a worker takes it.
async fn taken(world: &World, queue: &str) -> TestResult<ClaimedJob> {
    let job = PgJobQueue::new(world.pool.clone())
        .claim_next(queue, "a-worker", Duration::from_secs(60))
        .await?;
    Ok(job.ok_or(format!("nothing waits on {queue}"))?)
}

/// The one fix the project's rules make for its incident.
async fn fix_of(world: &World) -> TestResult<Uuid> {
    let made =
        evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    match made.suggestion_ids[..] {
        [fix] => Ok(fix),
        _ => Err(format!("one fix was expected: {made:?}").into()),
    }
}

#[tokio::test]
async fn a_runbook_a_person_approved_waits_for_a_worker() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let runbook = world.runbook("Restart checkout").await?;
    world
        .runbook_rule("Incident", "Checkout is down", runbook, false)
        .await?;
    sqlx::query(r#"UPDATE "AutoRemediationRule" SET "executionMode" = 'Suggest'"#)
        .execute(&world.pool)
        .await?;
    let fix = fix_of(&world).await?;
    assert_eq!(world.fix(fix).await?["status"], json!("Suggested"));

    let approved = approve_and_execute_suggestion_pg(
        &world.pool,
        world.project_id,
        fix,
        None,
        None,
        None,
        "Dashboard",
    )
    .await
    .map_err(|(status, why)| format!("{status}: {why}"))?;

    let run = approved.runbook_execution_id.ok_or("a run")?.to_string();
    assert_eq!(
        taken(&world, "Runbook").await?.payload["runbookExecutionId"],
        json!(run)
    );
    let fix = world.fix(fix).await?;
    assert_eq!(fix["status"], json!("Approved"));
    assert_eq!(fix["runbookExecutionId"], json!(run));
    Ok(())
}

#[tokio::test]
async fn a_runbook_a_rule_runs_without_asking_waits_for_a_worker_and_its_fix_is_kept() -> TestResult
{
    let world = ou_testkit::or_skip!(World::new().await?);
    let runbook = world.runbook("Restart checkout").await?;
    world
        .runbook_rule("Incident", "Checkout is down", runbook, false)
        .await?;

    let fix = world.fix(fix_of(&world).await?).await?;
    assert_eq!(fix["status"], json!("AutoExecuted"));
    assert_eq!(
        taken(&world, "Runbook").await?.payload["runbookExecutionId"],
        fix["runbookExecutionId"]
    );
    Ok(())
}

#[tokio::test]
async fn the_run_that_picks_a_runbook_waits_for_a_worker() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.ai_rule("Incident", "Checkout is down").await?;

    let fix = fix_of(&world).await?;
    let run = world.run_of(fix).await?.to_string();
    let job = taken(&world, "AIInvestigation").await?;
    assert_eq!(job.payload["runId"], json!(run));
    Ok(())
}
