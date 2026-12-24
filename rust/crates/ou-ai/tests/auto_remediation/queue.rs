//! What OneUptime AI starts reaches the workers: it is queued on the queue the server makes when
//! it starts, and taken as a worker takes it.

use std::time::Duration;

use ou_ai::auto_remediation::approval::Approver;
use ou_ai::{approve_and_execute_suggestion_pg, evaluate_rules_for_incident};
use ou_jobs::{ClaimedJob, PgJobQueue};
use serde_json::json;
use uuid::Uuid;

use crate::command_rounds::{link_cluster_to_incident, seed_cluster};
use crate::mcp_round::FakeServer;
use crate::plan::ScriptedModel;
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
        &world.feeds(),
        world.project_id,
        fix,
        Approver::NotSignedIn(None),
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

/// What OneUptime AI works a fix out with.
#[derive(Debug, Clone, Copy)]
enum FixWith {
    ARunbook,
    McpServers,
    Commands,
}

/// A fix waits for a worker for as long as it takes (#18700). An incident that somebody resolved
/// meanwhile needs none any more.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fix_of_an_incident_resolved_while_it_waited_is_not_worked_out() -> TestResult {
    for with in [FixWith::ARunbook, FixWith::McpServers, FixWith::Commands] {
        let world = ou_testkit::or_skip!(World::new().await?);
        world.llm_provider().await?;
        let server = FakeServer::start().await?;
        match with {
            FixWith::ARunbook => {
                let restart = world
                    .described_runbook("Restart checkout", "Rolls the pods.", true)
                    .await?;
                world
                    .picking_rule("Fix checkout", "FullAuto", &[restart])
                    .await?;
            }
            FixWith::McpServers => {
                let server = world.mcp_server(&server).await?;
                world.mcp_rule("FullAuto", &[server]).await?;
            }
            FixWith::Commands => {
                let grants = json!({ "inCluster": true, "allowWrites": true });
                let (cluster, _) =
                    seed_cluster(&world, "prod-eu", "RequireApproval", grants).await?;
                link_cluster_to_incident(&world.pool, world.incident_id, cluster).await?;
            }
        }
        evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
        let fix = world.only_fix().await?;
        let run = world.run_of(fix).await?;
        sqlx::query(
            r#"UPDATE "Incident" SET "currentIncidentStateId" =
                   (SELECT "_id" FROM "IncidentState" WHERE "projectId" = $2 AND "isResolvedState")
                WHERE "_id" = $1"#,
        )
        .bind(world.incident_id)
        .bind(world.project_id)
        .execute(&world.pool)
        .await?;

        let model = ScriptedModel::answering(Vec::new());
        world
            .work_reaching(run, &model, Some(world.mcp_access()))
            .await?;

        assert_eq!(model.times_asked(), 0, "{with:?}");
        let fix = world.fix(fix).await?;
        assert_eq!(fix["status"], json!("NoneApplicable"), "{with:?}");
        assert_eq!(
            fix["rationaleMarkdown"],
            json!("This incident was resolved before a fix was worked out, so nothing was run or proposed."),
            "{with:?}"
        );
        assert_eq!(world.run_state(run).await?.0, "Completed", "{with:?}");
    }
    Ok(())
}
