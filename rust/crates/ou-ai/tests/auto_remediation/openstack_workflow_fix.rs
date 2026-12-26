//! End-to-end live PostgreSQL tests for `OpenStackWorkflowFix` (`#14835` & `#14886`):
//! - OpenStack Propose Fix records its `AIRun` as root with Node's exact columns and links
//!   `triggeredByAutoRemediationSuggestionId` (`#14835`).
//! - The `AutoRemediationSuggestion` it creates holds a valid `CommandPlan` (`status: Suggested`,
//!   `suggestionType: CommandPlan`, `executionMode: Suggest`), posts Slack/Teams approval buttons
//!   with `keep_posts_as: RemediationFix:<id>`, deduplicates repeated proposals, and can be
//!   approved and executed by the real OpenStack AI agent via `RunnerJob` (`#14886`).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration as StdDuration;

use ou_ai::approve_and_execute_suggestion_pg;
use ou_ai::auto_remediation::approval::Approver;
use ou_ai::auto_remediation::approved_plan::run_approved_plan;
use ou_ai::auto_remediation::command_plan::CommandPlan;
use ou_ai::auto_remediation::openstack_workflow_fix::PgOpenStackFixProposer;
use ou_db_pg::workspace_messaging::WorkspaceMessageBlocks;
use ou_resource_policy::openstack::{
    build_openstack_change_reach, render_openstack_change_reach, OpenStackChangeReachInput,
    OpenStackReachInstance, OpenStackReachKind,
};
use ou_workflow::{OpenStackFixProposalOutcome, OpenStackFixProposalRequest, OpenStackFixProposer};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::support::{TestResult, World};

/// Background agent that polls `"RunnerJob"` for `resourceAgentId = agent_id` and records scripts.
struct FakeOpenStackAgent {
    ran: Arc<Mutex<Vec<(String, String)>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeOpenStackAgent {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeOpenStackAgent {
    /// An agent that says `touches` of what a change would touch, and makes every change.
    fn spawn(pool: PgPool, project_id: Uuid, agent_id: Uuid, touches: String) -> Self {
        let ran: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let ran_clone = Arc::clone(&ran);
        let task = tokio::spawn(async move {
            loop {
                let row = sqlx::query(
                    r#"SELECT "_id", "stepId", "script"
                         FROM "RunnerJob"
                        WHERE "projectId" = $1
                          AND "targetResourceAiAgentId" = $2
                          AND "status" = 'Pending'
                          AND "deletedAt" IS NULL
                        ORDER BY "createdAt" ASC
                        LIMIT 1"#,
                )
                .bind(project_id)
                .bind(agent_id)
                .fetch_optional(&pool)
                .await
                .ok()
                .flatten();
                if let Some(row) = row {
                    let job_id: Uuid = row.try_get("_id").unwrap_or(Uuid::nil());
                    let step_id: String = row
                        .try_get::<Option<String>, _>("stepId")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let script: String = row
                        .try_get::<Option<String>, _>("script")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    ran_clone.lock().push((step_id, script.clone()));

                    let output = if script.starts_with("openstack dry-run ") {
                        touches.as_str()
                    } else {
                        "ok"
                    };
                    let _ = sqlx::query(
                        r#"UPDATE "RunnerJob"
                              SET "status" = 'Succeeded',
                                  "exitCode" = 0,
                                  "output" = $2,
                                  "claimedAt" = now(),
                                  "startedAt" = now(),
                                  "completedAt" = now(),
                                  "updatedAt" = now(),
                                  "version" = "version" + 1
                            WHERE "_id" = $1"#,
                    )
                    .bind(job_id)
                    .bind(output)
                    .execute(&pool)
                    .await;
                } else {
                    tokio::time::sleep(StdDuration::from_millis(25)).await;
                }
            }
        });
        Self { ran, task }
    }

    fn ran(&self) -> Vec<(String, String)> {
        self.ran.lock().clone()
    }
}

async fn seed_openstack_cloud(world: &World, name: &str, mode: &str) -> TestResult<(Uuid, Uuid)> {
    let cloud_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "OpenStackCloud" (version, "projectId", name, slug,
               "aiRemediationMode", "isAiInvestigationEnabled")
           VALUES (1, $1, $2, $3, $4, TRUE) RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(name)
    .bind(format!("os-cloud-{}", Uuid::new_v4().simple()))
    .bind(mode)
    .fetch_one(&world.pool)
    .await?;

    let posture = json!({
        "resourceType": "OpenStackCloud",
        "resourceIdentifier": name,
        "allowWrites": true,
        "writeScope": "all"
    });
    let agent_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ResourceAiAgent" (version, "projectId", "resourceType", "resourceId",
               "resourceIdentifier", "connectionStatus", "lastAliveAt", posture)
           VALUES (1, $1, 'OpenStackCloud', $2, $3, 'connected', now(), $4) RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(cloud_id)
    .bind(name)
    .bind(posture)
    .fetch_one(&world.pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AlertOpenStackCloud" ("alertId", "openStackCloudId")
           VALUES ($1, $2)"#,
    )
    .bind(world.alert_id)
    .bind(cloud_id)
    .execute(&world.pool)
    .await?;

    Ok((cloud_id, agent_id))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openstack_propose_fix_records_ai_run_and_can_be_approved_and_executed() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.llm_provider().await?;
    let (cloud_id, agent_id) = seed_openstack_cloud(&world, "prod-os", "RequireApproval").await?;
    // What this change touches its agent does not say: that is on the card, and it can be proposed.
    let agent = FakeOpenStackAgent::spawn(
        world.pool.clone(),
        world.project_id,
        agent_id,
        String::new(),
    );

    let mut services = world.services.clone();
    services.dashboard_url = Some("https://oneuptime.test".to_owned());
    let proposer = PgOpenStackFixProposer::new(services.clone());

    let command =
        "openstack compute service set --disable --disable-reason \"failing health checks\" compute-01 nova-compute";
    let request = OpenStackFixProposalRequest {
        project_id: world.project_id,
        workflow_name: "Drain unhealthy hypervisor".to_owned(),
        alert_id: Some(world.alert_id),
        incident_id: None,
        cloud_id: None,
        command: command.to_owned(),
        reason: "Compute node failing health checks".to_owned(),
    };

    let outcome = proposer.propose(request.clone()).await?;
    let (suggestion_id_str, tier_name, was_already_waiting) = match outcome {
        OpenStackFixProposalOutcome::Proposed {
            suggestion_id,
            tier_name,
            was_already_waiting,
        } => (suggestion_id, tier_name, was_already_waiting),
        OpenStackFixProposalOutcome::Refused(message) => {
            return Err(
                format!("expected OpenStack proposal to succeed, refused: {message}").into(),
            );
        }
    };
    assert!(!was_already_waiting);
    assert_eq!(tier_name, "Riskier");
    let suggestion_id = Uuid::parse_str(&suggestion_id_str)?;

    // #14835: Verify AIRun was recorded with Node's exact columns and linked to the suggestion.
    let run_row = sqlx::query(
        r#"SELECT "_id", "runType", "status", "codeFixRecommendation", "title",
                  "startedAt", "completedAt", "triggeredByAlertId",
                  "triggeredByAutoRemediationSuggestionId"
             FROM "AIRun"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(world.project_id)
    .fetch_one(&world.pool)
    .await?;
    let ai_run_id: Uuid = run_row.try_get("_id")?;
    assert_eq!(
        run_row.try_get::<Option<String>, _>("runType")?.as_deref(),
        Some("RemediationExecution")
    );
    assert_eq!(
        run_row.try_get::<Option<String>, _>("status")?.as_deref(),
        Some("Completed")
    );
    assert_eq!(
        run_row
            .try_get::<Option<String>, _>("codeFixRecommendation")?
            .as_deref(),
        Some("NotRecommended")
    );
    assert!(run_row
        .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("startedAt")?
        .is_some());
    assert!(run_row
        .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("completedAt")?
        .is_some());
    assert_eq!(
        run_row.try_get::<Option<Uuid>, _>("triggeredByAlertId")?,
        Some(world.alert_id)
    );
    assert_eq!(
        run_row.try_get::<Option<Uuid>, _>("triggeredByAutoRemediationSuggestionId")?,
        Some(suggestion_id)
    );

    // #14886: Verify AutoRemediationSuggestion has valid CommandPlan & exact schema columns.
    let sug_row = sqlx::query(
        r#"SELECT "status", "suggestionType", "executionMode", "resourceType", "resourceId",
                  "aiRunId", "alertId", "commandPlan"
             FROM "AutoRemediationSuggestion"
            WHERE "_id" = $1"#,
    )
    .bind(suggestion_id)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(
        sug_row.try_get::<Option<String>, _>("status")?.as_deref(),
        Some("Suggested")
    );
    assert_eq!(
        sug_row
            .try_get::<Option<String>, _>("suggestionType")?
            .as_deref(),
        Some("CommandPlan")
    );
    assert_eq!(
        sug_row
            .try_get::<Option<String>, _>("executionMode")?
            .as_deref(),
        Some("Suggest")
    );
    assert_eq!(
        sug_row
            .try_get::<Option<String>, _>("resourceType")?
            .as_deref(),
        Some("OpenStackCloud")
    );
    assert_eq!(
        sug_row.try_get::<Option<Uuid>, _>("resourceId")?,
        Some(cloud_id)
    );
    assert_eq!(
        sug_row.try_get::<Option<Uuid>, _>("aiRunId")?,
        Some(ai_run_id)
    );
    assert_eq!(
        sug_row.try_get::<Option<Uuid>, _>("alertId")?,
        Some(world.alert_id)
    );
    let raw_plan: Option<Value> = sug_row.try_get("commandPlan")?;
    let parsed_plan = CommandPlan::parse(raw_plan.as_ref())
        .ok_or("OpenStack workflow suggestion commandPlan must parse with CommandPlan::parse")?;
    assert_eq!(parsed_plan.commands.len(), 1);
    assert_eq!(parsed_plan.commands[0].command, command);

    // #15545: Verify the chat proposal message carries keep_posts_as & approval buttons.
    let posted = world.channels.posted();
    let fix_msg = posted
        .iter()
        .find(|m| m.keep_posts_as.as_deref() == Some(&format!("RemediationFix:{suggestion_id}")))
        .ok_or("expected kept RemediationFix message on alert channels")?;
    let button_ids: Vec<&str> = fix_msg
        .blocks
        .iter()
        .filter_map(|block| match block {
            WorkspaceMessageBlocks::Buttons(buttons) => Some(buttons.iter()),
            _ => None,
        })
        .flatten()
        .map(|b| b.action_id.as_str())
        .collect();
    assert!(
        button_ids.contains(&"ViewApproveRemediation")
            && button_ids.contains(&"DismissRemediation")
            && button_ids.contains(&"OpenInOneUptime"),
        "expected Review and approve, Dismiss, and View in OneUptime buttons: {button_ids:?}"
    );

    // Deduplication: calling propose again returns already-waiting without creating another AIRun.
    let dup = proposer.propose(request).await?;
    match dup {
        OpenStackFixProposalOutcome::Proposed {
            suggestion_id: dup_id,
            was_already_waiting,
            ..
        } => {
            assert!(was_already_waiting);
            assert_eq!(dup_id, suggestion_id_str);
        }
        other => return Err(format!("expected deduped proposal, got {other:?}").into()),
    }
    let run_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AIRun" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(world.project_id)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(
        run_count, 1,
        "deduped proposal must not record a second AIRun"
    );

    // #14886: Approving the suggestion succeeds and executing it runs the exact OpenStack command
    // through a real RunnerJob on the OpenStack AI agent!
    let approver_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" ("_id", version, email, slug) VALUES ($1, 1, $2, $2)"#)
        .bind(approver_id)
        .bind(format!("os-approver-{}@example.test", approver_id.simple()))
        .execute(&world.pool)
        .await?;

    let approved = approve_and_execute_suggestion_pg(
        &world.pool,
        &world.feeds(),
        world.project_id,
        suggestion_id,
        Approver::NotSignedIn(Some(approver_id)),
        None,
        None,
        "dashboard",
    )
    .await
    .map_err(|(status, msg)| format!("approve failed ({status}): {msg}"))?;
    assert_eq!(approved.status, "Approved");

    run_approved_plan(&services, suggestion_id).await;

    let ran = agent.ran();
    assert!(
        ran.iter().any(|(_, script)| script.contains(command)),
        "expected OpenStack AI agent to execute approved command '{command}', ran: {ran:?}"
    );
    Ok(())
}

/// What a cloud's agent prints of what the evacuation of `web-1` and `web-2` touches.
fn two_instances(is_complete: bool) -> String {
    let instance = |name: &str, project: &str| OpenStackReachInstance {
        id: Uuid::new_v4().to_string(),
        name: Some(name.to_owned()),
        project_id: Some(project.to_owned()),
        host: Some("compute-01".to_owned()),
        ..OpenStackReachInstance::default()
    };
    let problem = "Nova did not answer for one of them.".to_owned();
    let problems = if is_complete { vec![] } else { vec![problem] };
    let reach = build_openstack_change_reach(OpenStackChangeReachInput {
        route: "server evacuate",
        kind: OpenStackReachKind::Changes,
        instances: &[instance("web-1", "payments"), instance("web-2", "research")],
        project_names: &HashMap::new(),
        hosts: &[],
        agent: None,
        left_behind: &[],
        is_complete,
        problems: &problems,
        would_be_refused: None,
    });
    format!(
        "Nothing was changed.\n{}",
        render_openstack_change_reach(&reach)
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_workflow_proposes_an_evacuation_only_with_the_instances_it_touches() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.llm_provider().await?;
    let (_, agent_id) = seed_openstack_cloud(&world, "prod-os", "RequireApproval").await?;
    let proposer = PgOpenStackFixProposer::new(world.services.clone());
    let request = OpenStackFixProposalRequest {
        project_id: world.project_id,
        workflow_name: "Evacuate a dead host".to_owned(),
        alert_id: Some(world.alert_id),
        incident_id: None,
        cloud_id: None,
        command: format!(
            "openstack server evacuate {} {}",
            Uuid::new_v4(),
            Uuid::new_v4()
        ),
        reason: "compute-01 is dead".to_owned(),
    };
    let agent = |touches: String| {
        FakeOpenStackAgent::spawn(world.pool.clone(), world.project_id, agent_id, touches)
    };

    // The agent could not read them all: whoever approved it would not know what they approve.
    let half = agent(two_instances(false));
    assert_eq!(
        proposer.propose(request.clone()).await?,
        OpenStackFixProposalOutcome::Refused("An evacuation always asks a person, who is told which instances it touches and whose they are, and the OpenStack AI agent could not read them all: Nova did not answer for one of them. Nothing was proposed.".to_owned())
    );
    drop(half);
    let _all = agent(two_instances(true));
    let OpenStackFixProposalOutcome::Proposed { suggestion_id, .. } =
        proposer.propose(request).await?
    else {
        return Err("the evacuation was not proposed".into());
    };

    // The card of the fix, the message in the chat channels and the entry in the feed.
    let fix = world.fix(Uuid::parse_str(&suggestion_id)?).await?;
    let reach = &fix["commandPlan"]["commands"][0]["reach"];
    assert_eq!(reach["instanceCount"], json!(2));
    assert_eq!(reach["projectCount"], json!(2));
    assert_eq!(reach["isComplete"], json!(true));
    assert_eq!(reach["instances"][1]["name"], json!("web-2"));
    assert_eq!(reach["projects"][1]["id"], json!("research"));
    let posted = world.channels.posted();
    let says_what_it_touches = |block: &WorkspaceMessageBlocks| {
        matches!(block, WorkspaceMessageBlocks::Markdown { text, .. } if text.contains(
            "This changes 2 instances in 2 projects. Projects: payments (1), research (1). Instances: web-1, web-2."
        ))
    };
    assert!(
        posted
            .iter()
            .any(|message| message.blocks.iter().any(says_what_it_touches)),
        "{posted:?}"
    );
    let feed = world.alert_feed().await?;
    assert!(
        feed.iter().any(|entry| entry.markdown.contains(
            "proposes a fix.** It changes 2 instances in 2 projects. Review the exact command"
        )),
        "{feed:?}"
    );
    Ok(())
}
