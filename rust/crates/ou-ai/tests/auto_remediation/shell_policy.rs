//! What the Runner refuses in a shell is refused before a command gets there, wherever its fix is
//! by now: when a person approves it, when it is handed over and when it is undone. A plan of an
//! older server may hold such a command.

use axum::http::StatusCode;
use ou_ai::auto_remediation::approved_plan::run_approved_plan;
use ou_db_pg::UserPermission;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::approval::Server;
use crate::command_rounds::{seed_docker_host, FakeAgent};
use crate::commands::approved;
use crate::plan::{Answer, ScriptedModel};
use crate::rollback_rules::{fix_under_way, jobs, restart_on, rule_on_a_runner, time_is_up};
use crate::support::{TestResult, World};

const RESTART: &str = "systemctl restart nginx";
const REFUSED: &str = "rm -rf /srv/app";

/// `command` on the Runner `runner`, as a plan holds it, with its rollback `undo`.
fn planned(runner: Uuid, command: &str, undo: Option<&str>) -> Value {
    json!({
        "sequence": 1,
        "stepType": "Bash",
        "runnerId": runner,
        "runnerNameSnapshot": "web-1",
        "command": command,
        "timeoutInMs": 20_000,
        "rationale": "nginx stopped answering.",
        "expectedEffect": "nginx answers again.",
        "rollbackCommand": undo,
        "policyVerdict": "RequiresApproval",
        "wasAutoExecuted": false
    })
}

/// The agent that does what the Runner `runner` of `world` is handed.
fn at_work(world: &World, runner: Uuid) -> FakeAgent {
    FakeAgent::spawn(
        world.pool.clone(),
        world.project_id,
        "targetAgentId",
        runner,
        None,
    )
}

#[tokio::test]
async fn a_fix_that_a_command_policy_refuses_is_not_approved() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let server = Server::new(&world);
    let member = server
        .member(vec![UserPermission::allow("ProjectMember")])
        .await?;
    let (runner, _) = rule_on_a_runner(&world, "Suggest", &[]).await?;
    let posture = json!({ "reachable": true, "allowWrites": true });
    let (host, agent) = seed_docker_host(&world, "web", "RequireApproval", posture).await?;
    let on_the_host = json!({
        "sequence": 1,
        "stepType": "ResourceCommand",
        "runnerId": agent,
        "runnerNameSnapshot": "Docker AI agent",
        "resourceType": "DockerHost",
        "resourceId": host,
        "resourceNameSnapshot": "web",
        "command": "docker rm -f web",
        "policyVerdict": "RequiresApproval"
    });

    for (command, why) in [
        (
            planned(runner, REFUSED, None),
            "Command 1 cannot run: recursive or forced file deletion. Nothing ran.",
        ),
        (
            planned(runner, RESTART, Some(REFUSED)),
            "Command 1's rollback cannot run: recursive or forced file deletion. Nothing ran.",
        ),
        (
            on_the_host,
            "Command 1 cannot run: docker rm is never allowed for a Docker or Podman host: it deletes containers.",
        ),
    ] {
        let fix: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "incidentId",
                   "suggestionType", status, "executionMode", "commandPlan")
               VALUES (1, $1, $2, 'CommandPlan', 'Suggested', 'Suggest', $3) RETURNING "_id""#,
        )
        .bind(world.project_id)
        .bind(world.incident_id)
        .bind(json!({ "commands": [command] }))
        .fetch_one(&world.pool)
        .await?;
        let press = json!({ "suggestionId": fix });
        let (status, _, answer) = server
            .post("/api/auto-remediation/approve", press, &member)
            .await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
        let said = answer["message"].as_str().unwrap_or_default();
        assert!(said.starts_with(why), "{said}");
        assert!(
            said.ends_with("Dismiss the suggestion and let a new plan be composed."),
            "{said}"
        );
        assert_eq!(world.fix(fix).await?["status"], json!("Suggested"));
    }
    assert_eq!(jobs(&world).await?, 0);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approved_fix_neither_runs_nor_undoes_with_what_the_policy_refuses() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.monitor_down().await?;
    let (runner, _) = rule_on_a_runner(&world, "Suggest", &[]).await?;
    let agent = at_work(&world, runner);

    let fix = approved(&world, &[planned(runner, RESTART, Some(REFUSED))]).await?;
    run_approved_plan(&world.services, fix).await;
    assert_eq!(time_is_up(&world).await?, 1);
    let undone = world.fix(fix).await?["commandPlan"]["commands"][0]["rollbackExecution"].take();
    assert_eq!(undone["status"], json!("Failed"));
    assert_eq!(
        undone["errorMessage"],
        json!("Rollback refused by the command policy: recursive or forced file deletion.")
    );

    let fix = approved(&world, &[planned(runner, REFUSED, None)]).await?;
    run_approved_plan(&world.services, fix).await;
    let ran = world.fix(fix).await?["commandPlan"]["commands"][0]["execution"].take();
    assert_eq!(ran["status"], json!("Failed"));
    assert_eq!(
        ran["errorMessage"],
        json!("Refused by the remediation command policy at execution time: recursive or forced file deletion.")
    );
    assert_eq!(agent.ran_scripts(), [RESTART]);
    assert_eq!(jobs(&world).await?, 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_allowlist_kept_as_text_lets_a_change_and_its_undo_run() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.llm_provider().await?;
    world.monitor_down().await?;
    let (runner, rule) = rule_on_a_runner(&world, "FullAuto", &[]).await?;
    sqlx::query(r#"UPDATE "AutoRemediationRule" SET "commandAllowlist" = $2 WHERE "_id" = $1"#)
        .bind(rule)
        .bind(json!(r#"["systemctl restart *"]"#))
        .execute(&world.pool)
        .await?;
    let (_, run) = fix_under_way(&world).await?;
    let agent = at_work(&world, runner);
    let undo = "systemctl restart nginx-legacy";
    let model = ScriptedModel::answering(vec![
        Answer::Tool("execute_remediation_command", restart_on(runner, undo)),
        Answer::Text("Restarted nginx.".to_string()),
    ]);
    world.work(run, &model).await?;
    assert_eq!(agent.ran_scripts(), [RESTART], "{:?}", model.tool_answers());

    assert_eq!(time_is_up(&world).await?, 1);
    assert_eq!(agent.ran_scripts(), [RESTART, undo]);
    Ok(())
}
