//! End-to-end live PostgreSQL tests for cluster, resource, and Runner command remediation rounds
//! (`RemediationExecutionRunner`, `RemediationCommandToolkit`, `target_access`, `breakers`,
//! `fix_rules`, and `verifier` follow-up rounds — #14507, #14877, #14876).

use std::sync::Arc;
use std::time::Duration as StdDuration;

use chrono::{Duration, Utc};
use ou_ai::auto_remediation::command_access::{self, Purpose};
use ou_ai::auto_remediation::command_plan::{
    CommandPlan, CommandStepType, CommandTier, PlanCommand, PolicyVerdict,
};
use ou_ai::auto_remediation::resource_type::AiResourceType;
use ou_ai::auto_remediation::suggestion::{Suggestion, COLUMNS};
use ou_ai::auto_remediation::verifier::verify_remediations;
use ou_ai::evaluate_rules_for_incident;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::plan::{reasons, Answer, ScriptedModel};
use crate::support::{TestResult, World};

/// Spawns a simulated background agent that polls `"RunnerJob"` and settles every pending job
/// targeting `agent_id` (or `kubernetes_agent_id` / `resource_agent_id` / `runner_id`), recording
/// every executed script in order.
pub(crate) struct FakeAgent {
    ran: Arc<Mutex<Vec<(String, String)>>>,
    task: tokio::task::JoinHandle<()>,
}

/// What the agent prints of a long log at its end, behind the first page of it.
pub(crate) const LOG_ENDS_WITH: &str = "\n[stderr]\nerror: the rest of this log is gone";

impl Drop for FakeAgent {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeAgent {
    pub(crate) fn spawn(
        pool: PgPool,
        project_id: Uuid,
        target_col: &'static str,
        agent_id: Uuid,
        fail_if_contains: Option<&'static str>,
    ) -> Self {
        let ran: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let ran_clone = Arc::clone(&ran);
        let task = tokio::spawn(async move {
            loop {
                let query = format!(
                    r#"SELECT "_id", "stepId", "script"
                         FROM "RunnerJob"
                        WHERE "projectId" = $1
                          AND "{target_col}" = $2
                          AND "status" = 'Pending'
                          AND "deletedAt" IS NULL
                        ORDER BY "createdAt" ASC
                        LIMIT 1"#
                );
                let row = sqlx::query(sqlx::AssertSqlSafe(query))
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
                    ran_clone.lock().push((step_id.clone(), script.clone()));

                    let should_fail =
                        fail_if_contains.is_some_and(|needle| script.contains(needle));
                    let long = format!("{}{LOG_ENDS_WITH}", "GET /checkout 200\n".repeat(3_000));
                    let (status, exit_code, output, error_msg) = if should_fail {
                        (
                            "Failed",
                            1i32,
                            "simulated failure",
                            Some("simulated command failure"),
                        )
                    } else if script.starts_with("kubectl get ") {
                        // Return a non-GitOps deployment manifest so inspect passes cleanly.
                        (
                            "Succeeded",
                            0i32,
                            r#"{"kind":"Deployment","metadata":{"name":"api","namespace":"shop"},"spec":{"replicas":2}}"#,
                            None,
                        )
                    } else if script.starts_with("kubectl logs ") {
                        ("Failed", 1i32, long.as_str(), Some("Exit code 1"))
                    } else if script.starts_with("cloud ") {
                        // A cloud account's agent says first what the change replaced.
                        (
                            "Succeeded",
                            0i32,
                            "oneuptime-replaced-value: {\"count\":\"2\",\"state\":\"running\"}\ndone",
                            None,
                        )
                    } else {
                        ("Succeeded", 0i32, "ok", None)
                    };
                    let _ = sqlx::query(
                        r#"UPDATE "RunnerJob"
                              SET "status" = $2,
                                  "exitCode" = $3,
                                  "output" = $4,
                                  "errorMessage" = $5,
                                  "claimedAt" = now(),
                                  "startedAt" = now(),
                                  "completedAt" = now(),
                                  "updatedAt" = now(),
                                  "version" = "version" + 1
                            WHERE "_id" = $1"#,
                    )
                    .bind(job_id)
                    .bind(status)
                    .bind(exit_code)
                    .bind(output)
                    .bind(error_msg)
                    .execute(&pool)
                    .await;
                }
                tokio::time::sleep(StdDuration::from_millis(25)).await;
            }
        });
        Self { ran, task }
    }

    pub(crate) fn ran_scripts(&self) -> Vec<String> {
        self.ran.lock().iter().map(|(_, s)| s.clone()).collect()
    }
}

pub(crate) async fn seed_cluster(
    world: &World,
    name: &str,
    mode: &str,
    posture: Value,
) -> TestResult<(Uuid, Uuid)> {
    let cluster_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "KubernetesCluster" (version, "projectId", name, slug,
               "clusterIdentifier", "aiRemediationMode", "isAiInvestigationEnabled")
           VALUES (1, $1, $2, $3, $2, $4, TRUE) RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(name)
    .bind(format!("cluster-{}", Uuid::new_v4().simple()))
    .bind(mode)
    .fetch_one(&world.pool)
    .await?;
    let agent_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "KubernetesAiAgent" (version, "projectId", "kubernetesClusterId",
               "connectionStatus", "lastAliveAt", posture)
           VALUES (1, $1, $2, 'connected', now(), $3) RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(cluster_id)
    .bind(posture)
    .fetch_one(&world.pool)
    .await?;
    Ok((cluster_id, agent_id))
}

/// The Kubernetes AI agent `agent` of the cluster `cluster` makes way for the Runner that an
/// older chart put in it.
pub(crate) async fn runner_instead_of(
    world: &World,
    cluster: Uuid,
    agent: Uuid,
) -> TestResult<Uuid> {
    let runner: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Runner" (version, "projectId", name, slug, key, "connectionStatus",
               "lastAlive", "canRunAiCommands", "hostInfo")
           SELECT 1, a."projectId", 'kubernetes-agent/' || c."clusterIdentifier", c.slug,
                  a."_id"::text, 'connected', now(), TRUE,
                  jsonb_build_object('kubernetes', COALESCE(a.posture, '{}') || jsonb_build_object(
                      'inCluster', TRUE, 'clusterIdentifier', c."clusterIdentifier"))
             FROM "KubernetesAiAgent" a
             JOIN "KubernetesCluster" c ON c."_id" = a."kubernetesClusterId"
            WHERE a."_id" = $1 AND c."_id" = $2
           RETURNING "_id""#,
    )
    .bind(agent)
    .bind(cluster)
    .fetch_one(&world.pool)
    .await?;
    sqlx::query(r#"UPDATE "KubernetesCluster" SET "aiAccessRunnerId" = $2 WHERE "_id" = $1"#)
        .bind(cluster)
        .bind(runner)
        .execute(&world.pool)
        .await?;
    sqlx::query(r#"DELETE FROM "KubernetesAiAgent" WHERE "_id" = $1"#)
        .bind(agent)
        .execute(&world.pool)
        .await?;
    Ok(runner)
}

pub(crate) async fn link_cluster_to_incident(
    pool: &PgPool,
    incident_id: Uuid,
    cluster_id: Uuid,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "IncidentKubernetesCluster" ("incidentId", "kubernetesClusterId")
           VALUES ($1, $2)"#,
    )
    .bind(incident_id)
    .bind(cluster_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub(crate) async fn seed_docker_host(
    world: &World,
    name: &str,
    mode: &str,
    mut posture: Value,
) -> TestResult<(Uuid, Uuid)> {
    if let Some(report) = posture.as_object_mut() {
        report.insert("resourceType".to_string(), json!("DockerHost"));
        report.insert("resourceIdentifier".to_string(), json!(name));
    }
    let host_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DockerHost" (version, "projectId", name, slug, "hostIdentifier",
               "aiRemediationMode", "isAiInvestigationEnabled")
           VALUES (1, $1, $2, $3, $2, $4, TRUE) RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(name)
    .bind(format!("docker-{}", Uuid::new_v4().simple()))
    .bind(mode)
    .fetch_one(&world.pool)
    .await?;
    let agent_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ResourceAiAgent" (version, "projectId", "resourceType", "resourceId",
               "resourceIdentifier", "connectionStatus", "lastAliveAt", posture)
           VALUES (1, $1, 'DockerHost', $2, $3, 'connected', now(), $4) RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(host_id)
    .bind(name)
    .bind(posture)
    .fetch_one(&world.pool)
    .await?;
    Ok((host_id, agent_id))
}

pub(crate) async fn seed_second_incident(world: &World, title: &str) -> TestResult<Uuid> {
    let id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident" (version, "projectId", title, slug,
               "currentIncidentStateId", "incidentSeverityId")
           SELECT 1, "projectId", $2, $3, "currentIncidentStateId", "incidentSeverityId"
             FROM "Incident" WHERE "_id" = $1 RETURNING "_id""#,
    )
    .bind(world.incident_id)
    .bind(title)
    .bind(format!("inc-{}", Uuid::new_v4().simple()))
    .fetch_one(&world.pool)
    .await?;
    Ok(id)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cluster_round_proposes_and_executes_with_real_agent_and_two_approvals_gate() -> TestResult
{
    let world = ou_testkit::or_skip!(World::new().await?);
    world.llm_provider().await?;

    // 1) RequireApproval cluster: propose_remediation_commands rejects out-of-scope, accepts valid.
    let (cluster_id, agent_id) = seed_cluster(
        &world,
        "prod-eu",
        "RequireApproval",
        json!({
            "inCluster": true,
            "allowWrites": true,
            "writeNamespaces": ["shop"],
            "podNamespace": "oneuptime-agent",
            "allowNodeOperations": false
        }),
    )
    .await?;
    link_cluster_to_incident(&world.pool, world.incident_id, cluster_id).await?;

    let decided =
        evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    assert_eq!(
        reasons(&decided.entries),
        ["ClusterRoundStarted", "ResourceSkippedForClusterRound"]
    );
    let fix_id = world.only_fix().await?;
    let fix = world.fix(fix_id).await?;
    assert_eq!(fix["status"], json!("Planning"));
    assert_eq!(fix["executionMode"], json!("Suggest"));
    assert_eq!(fix["suggestionType"], json!("CommandPlan"));
    assert_eq!(fix["kubernetesClusterId"], json!(cluster_id.to_string()));

    let run_id = world.run_of(fix_id).await?;
    let agent = FakeAgent::spawn(
        world.pool.clone(),
        world.project_id,
        "targetKubernetesAiAgentId",
        agent_id,
        None,
    );
    let model = ScriptedModel::answering(vec![
        Answer::Tool("list_command_targets", json!({})),
        // Out of namespace write scope -> rejected by tool
        Answer::Tool(
            "propose_remediation_commands",
            json!({
                "commands": [{
                    "stepType": "Kubectl",
                    "kubernetesClusterId": cluster_id.to_string(),
                    "command": "kubectl scale deployment/api --replicas=4 -n payments",
                    "rationale": "Scale payments",
                    "expectedEffect": "More replicas"
                }]
            }),
        ),
        // Valid command in allowed namespace "shop"
        Answer::Tool(
            "propose_remediation_commands",
            json!({
                "commands": [{
                    "stepType": "Kubectl",
                    "kubernetesClusterId": cluster_id.to_string(),
                    "command": "kubectl scale deployment/api --replicas=4 -n shop",
                    "rationale": "Scale shop API to absorb spike",
                    "expectedEffect": "Four replicas serve traffic",
                    "rollbackCommand": "kubectl scale deployment/api --replicas=2 -n shop"
                }]
            }),
        ),
        Answer::Text("Proposed scaling deployment/api in shop to 4 replicas.".to_string()),
    ]);
    world.work(run_id, &model).await?;

    let tool_answers = model.tool_answers();
    assert!(
        tool_answers
            .iter()
            .any(|ans| ans.contains("prod-eu") && ans.contains("namespaces=shop")),
        "list_command_targets should list cluster target & write scope: {tool_answers:?}"
    );
    assert!(
        tool_answers
            .iter()
            .any(|ans| ans.contains("outside the namespaces")),
        "out-of-scope namespace proposal should be rejected: {tool_answers:?}"
    );

    let settled = world.fix(fix_id).await?;
    assert_eq!(settled["status"], json!("Suggested"));
    assert_eq!(
        settled["commandPlan"]["commands"][0]["command"],
        json!("kubectl scale deployment/api --replicas=4 -n shop")
    );
    assert_eq!(
        settled["commandPlan"]["commands"][0]["rollbackCommand"],
        json!("kubectl scale deployment/api --replicas=2 -n shop")
    );
    assert!(!world.channels.posted().is_empty());

    // 2) Automatic cluster with live background agent: executes SafeWrite unattended!
    sqlx::query(
        r#"UPDATE "KubernetesCluster" SET "aiRemediationMode" = 'Automatic' WHERE "_id" = $1"#,
    )
    .bind(cluster_id)
    .execute(&world.pool)
    .await?;
    let inc2 = seed_second_incident(&world, "Shop API OOM").await?;
    link_cluster_to_incident(&world.pool, inc2, cluster_id).await?;

    let decided2 = evaluate_rules_for_incident(&world.pool, world.project_id, inc2).await?;
    assert_eq!(
        reasons(&decided2.entries),
        ["ClusterRoundStarted", "ResourceSkippedForClusterRound"]
    );
    let fix2_id = decided2.suggestion_ids[0];
    let run2_id = world.run_of(fix2_id).await?;

    let model2 = ScriptedModel::answering(vec![
        Answer::Tool("list_command_targets", json!({})),
        Answer::Tool(
            "execute_remediation_command",
            json!({
                "stepType": "Kubectl",
                "kubernetesClusterId": cluster_id.to_string(),
                "command": "kubectl rollout restart deployment/api -n shop",
                "rationale": "Clear stuck memory leak",
                "expectedEffect": "Fresh pods start cleanly"
            }),
        ),
        Answer::Text("Restarted deployment/api in namespace shop.".to_string()),
    ]);
    world.work(run2_id, &model2).await?;

    let settled2 = world.fix(fix2_id).await?;
    assert_eq!(settled2["status"], json!("AutoExecuted"));
    assert_eq!(settled2["verificationStatus"], json!("Pending"));
    assert_eq!(
        settled2["commandPlan"]["commands"][0]["execution"]["status"],
        json!("Succeeded")
    );
    assert!(
        agent
            .ran_scripts()
            .iter()
            .any(|s| s == "kubectl rollout restart deployment/api -n shop"),
        "real agent should have executed kubectl command: {:?}",
        agent.ran_scripts()
    );

    // 3) Project requires two approvals for riskier fixes: RiskyWrite on BypassApproval cluster
    //    must NOT run unattended — it records for human approval and settles as Suggested!
    sqlx::query(
        r#"UPDATE "Project" SET "requireTwoApprovalsForRiskierFixes" = TRUE WHERE "_id" = $1"#,
    )
    .bind(world.project_id)
    .execute(&world.pool)
    .await?;
    sqlx::query(
        r#"UPDATE "KubernetesCluster" SET "aiRemediationMode" = 'BypassApproval' WHERE "_id" = $1"#,
    )
    .bind(cluster_id)
    .execute(&world.pool)
    .await?;
    // Mark previous round verified so cluster is not held.
    sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion" SET "verificationStatus" = 'Verified' WHERE "_id" = $1"#,
    )
    .bind(fix2_id)
    .execute(&world.pool)
    .await?;

    let inc3 = seed_second_incident(&world, "Shop API unhealthy").await?;
    link_cluster_to_incident(&world.pool, inc3, cluster_id).await?;
    let decided3 = evaluate_rules_for_incident(&world.pool, world.project_id, inc3).await?;
    let fix3_id = decided3.suggestion_ids[0];
    let run3_id = world.run_of(fix3_id).await?;

    let before_count = agent.ran_scripts().len();
    let model3 = ScriptedModel::answering(vec![
        Answer::Tool(
            "execute_remediation_command",
            json!({
                "stepType": "Kubectl",
                "kubernetesClusterId": cluster_id.to_string(),
                "command": "kubectl set image deployment/api api=shop/api:v2 -n shop",
                "rationale": "Pin to known-good image",
                "expectedEffect": "Traffic served by v2"
            }),
        ),
        Answer::Text("Recorded image update for human approval.".to_string()),
    ]);
    world.work(run3_id, &model3).await?;

    let settled3 = world.fix(fix3_id).await?;
    assert_eq!(settled3["status"], json!("Suggested"));
    assert_eq!(settled3["executionMode"], json!("Suggest"));
    assert_eq!(
        settled3["commandPlan"]["commands"][0]["command"],
        json!("kubectl set image deployment/api api=shop/api:v2 -n shop")
    );
    // Ensure the risky command was never dispatched to the agent (only optional gitops read).
    assert!(
        !agent.ran_scripts()[before_count..]
            .iter()
            .any(|s| s.starts_with("kubectl set image")),
        "risky command must not execute unattended when two approvals required"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resource_round_runs_safe_write_blocks_protected_target_and_fixes_resource_undo_access(
) -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.llm_provider().await?;

    let (host_id, agent_id) = seed_docker_host(
        &world,
        "web-1",
        "Automatic",
        json!({
            "resourceType": "DockerHost",
            "reachable": true,
            "allowWrites": true,
            "writeTargets": ["api-*"],
            "protectedTargets": ["oneuptime-*"]
        }),
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentDockerHost" ("incidentId", "dockerHostId") VALUES ($1, $2)"#,
    )
    .bind(world.incident_id)
    .bind(host_id)
    .execute(&world.pool)
    .await?;

    let decided =
        evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    assert_eq!(
        reasons(&decided.entries),
        ["ClusterNoneLinked", "ResourceRoundStarted"]
    );
    let fix_id = world.only_fix().await?;
    let run_id = world.run_of(fix_id).await?;

    let agent = FakeAgent::spawn(
        world.pool.clone(),
        world.project_id,
        "targetResourceAiAgentId",
        agent_id,
        None,
    );
    let model = ScriptedModel::answering(vec![
        Answer::Tool("list_command_targets", json!({})),
        // Protected target must be refused by write scope!
        Answer::Tool(
            "execute_remediation_command",
            json!({
                "stepType": "ResourceCommand",
                "resourceType": "DockerHost",
                "resourceId": host_id.to_string(),
                "command": "docker restart oneuptime-agent",
                "rationale": "Wrong target",
                "expectedEffect": "Should be refused"
            }),
        ),
        // Allowed SafeWrite target succeeds unattended!
        Answer::Tool(
            "execute_remediation_command",
            json!({
                "stepType": "ResourceCommand",
                "resourceType": "DockerHost",
                "resourceId": host_id.to_string(),
                "command": "docker restart api-worker",
                "rationale": "Restart wedged worker container",
                "expectedEffect": "Worker resumes processing",
                "rollbackCommand": "docker restart api-worker"
            }),
        ),
        Answer::Text("Restarted api-worker on Docker host web-1.".to_string()),
    ]);
    world.work(run_id, &model).await?;

    let answers = model.tool_answers();
    assert!(
        answers
            .iter()
            .any(|a| a.contains("protected") || a.contains("oneuptime-agent")),
        "protected target must be refused: {answers:?}"
    );
    let settled = world.fix(fix_id).await?;
    assert_eq!(settled["status"], json!("AutoExecuted"));
    assert_eq!(settled["verificationStatus"], json!("Pending"));
    assert_eq!(agent.ran_scripts(), vec!["docker restart api-worker"]);

    // Verify our command_access tech-debt fix: SafeWrite undo on Automatic DockerHost is allowed!
    let fix_row = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {COLUMNS} FROM "AutoRemediationSuggestion" s WHERE s."_id" = $1"#
    )))
    .bind(fix_id)
    .fetch_one(&world.pool)
    .await?;
    let suggestion = Suggestion::of_row(&fix_row)?;
    let plan = CommandPlan::parse(suggestion.command_plan.as_ref())
        .ok_or("expected valid stored CommandPlan")?;
    let safe_cmd: &PlanCommand = &plan.commands[0];
    assert_eq!(
        command_access::refusal(
            &world.pool,
            &suggestion,
            safe_cmd,
            "docker restart api-worker",
            Purpose::Undo
        )
        .await,
        None,
        "SafeWrite resource undo must be allowed unattended on Automatic DockerHost"
    );
    let risky_refusal = command_access::refusal(
        &world.pool,
        &suggestion,
        safe_cmd,
        "docker update --memory 1g api-worker",
        Purpose::Undo,
    )
    .await;
    assert!(
        risky_refusal.is_some(),
        "non-allowlisted RiskyWrite resource undo must still require approval on Automatic host"
    );
    Ok(())
}

/// An AI rule of incidents that fixes without asking, with commands on a Runner. The Runner's id.
async fn seed_rule_with_runner(world: &World) -> TestResult<Uuid> {
    let runner_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Runner" (version, "projectId", name, slug, key, "connectionStatus", "lastAlive", "canRunAiCommands")
           VALUES (1, $1, 'ops-runner', $2, $3, 'connected', now(), TRUE) RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(format!("ops-runner-{}", Uuid::new_v4().simple()))
    .bind(format!("key-{}", Uuid::new_v4().simple()))
    .fetch_one(&world.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" (version, "projectId", name, "triggerEntityType",
               "remediationAction", "executionMode", fixes, "runnerId", "commandAllowlist")
           VALUES (1, $1, 'Restart API via Runner', 'Incident', 'OneUptimeAI', 'FullAuto',
                   TRUE, $2, '["systemctl restart api-*"]'::jsonb)"#,
    )
    .bind(world.project_id)
    .bind(runner_id)
    .execute(&world.pool)
    .await?;
    Ok(runner_id)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rule_command_lane_policy_gateway_and_daily_budget_exhaustion_work() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.llm_provider().await?;

    // 1) OneUptimeAI rule with Runner + commandAllowlist executes allowlisted Bash command.
    let runner_id = seed_rule_with_runner(&world).await?;

    let decided =
        evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    assert_eq!(
        reasons(&decided.entries),
        [
            "ClusterNoneLinked",
            "ResourceNoneLinked",
            "RuleMatchedAiFix",
            "RuleAiComposingCommands"
        ]
    );
    let fix_id = decided.suggestion_ids[0];
    let run_id = world.run_of(fix_id).await?;

    let runner_agent = FakeAgent::spawn(
        world.pool.clone(),
        world.project_id,
        "targetAgentId",
        runner_id,
        None,
    );
    let model = ScriptedModel::answering(vec![
        Answer::Tool("list_command_targets", json!({})),
        Answer::Tool(
            "execute_remediation_command",
            json!({
                "stepType": "Bash",
                "runnerId": runner_id.to_string(),
                "command": "systemctl restart api-gateway",
                "rationale": "Restart stuck gateway",
                "expectedEffect": "Gateway responds 200"
            }),
        ),
        Answer::Text("Restarted api-gateway via ops-runner.".to_string()),
    ]);
    world.work(run_id, &model).await?;

    let settled = world.fix(fix_id).await?;
    assert_eq!(settled["status"], json!("AutoExecuted"));
    assert_eq!(
        runner_agent.ran_scripts(),
        vec!["systemctl restart api-gateway"]
    );

    // 2) Exhaust daily autonomous incident token budget (limit = 0): queueing settles NoneApplicable!
    sqlx::query(
        r#"UPDATE "Project" SET "incidentAiDailyAutonomousTokenLimit" = 0 WHERE "_id" = $1"#,
    )
    .bind(world.project_id)
    .execute(&world.pool)
    .await?;
    let inc2 = seed_second_incident(&world, "Budget test incident").await?;
    let decided2 = evaluate_rules_for_incident(&world.pool, world.project_id, inc2).await?;
    assert_eq!(
        reasons(&decided2.entries),
        [
            "ClusterNoneLinked",
            "ResourceNoneLinked",
            "RuleMatchedAiFix",
            "RuleAiRunNotStarted"
        ]
    );
    let unqueued_id = decided2.suggestion_ids[0];
    let unqueued = world.fix(unqueued_id).await?;
    assert_eq!(unqueued["status"], json!("NoneApplicable"));
    assert!(
        unqueued["rationaleMarkdown"]
            .as_str()
            .unwrap_or_default()
            .contains("daily autonomous AI budget"),
        "expected budget rationale: {unqueued}"
    );
    Ok(())
}

/// Of incidents that come at the same moment, a rule runs commands for the first three on its own.
/// A later one asks for approval and says why, also while the first are still being worked out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rules_rounds_under_way_count_towards_its_hourly_limit() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.llm_provider().await?;
    let runner_id = seed_rule_with_runner(&world).await?;
    let mut fixes = Vec::new();
    for number in 1..=4 {
        let incident = seed_second_incident(&world, &format!("API {number} is down")).await?;
        let decided = evaluate_rules_for_incident(&world.pool, world.project_id, incident).await?;
        fixes.extend(decided.suggestion_ids);
    }
    let [_, _, third, fourth] = fixes[..] else {
        return Err(format!("one round for each incident: {fixes:?}").into());
    };

    let model =
        ScriptedModel::answering(vec![Answer::Text("A restart would help here.".to_string())]);
    world.work(world.run_of(fourth).await?, &model).await?;
    assert_eq!(
        world.fix(fourth).await?["executionMode"],
        json!("Suggest"),
        "three came before it"
    );
    let said: Vec<String> = sqlx::query_scalar(
        r#"SELECT f."feedInfoInMarkdown" FROM "IncidentFeed" f
             JOIN "AutoRemediationSuggestion" s ON s."incidentId" = f."incidentId"
            WHERE s."_id" = $1"#,
    )
    .bind(fourth)
    .fetch_all(&world.pool)
    .await?;
    let why = "AI rule \"Restart API via Runner\" reached its hourly auto-execution limit (3/3)";
    assert!(said.iter().any(|line| line.contains(why)), "{said:?}");

    let runner_agent = FakeAgent::spawn(
        world.pool.clone(),
        world.project_id,
        "targetAgentId",
        runner_id,
        None,
    );
    let command = "systemctl restart api-gateway";
    let model = ScriptedModel::answering(vec![
        Answer::Tool(
            "execute_remediation_command",
            json!({
                "stepType": "Bash",
                "runnerId": runner_id.to_string(),
                "command": command,
                "rationale": "Restart stuck gateway",
                "expectedEffect": "Gateway responds 200"
            }),
        ),
        Answer::Text("Restarted api-gateway.".to_string()),
    ]);
    world.work(world.run_of(third).await?, &model).await?;
    assert_eq!(world.fix(third).await?["status"], json!("AutoExecuted"));
    assert_eq!(runner_agent.ran_scripts(), vec![command]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verifier_starts_cluster_and_resource_follow_up_rounds_and_respects_round_cap() -> TestResult
{
    // Part A: Cluster follow-up round (round 1 -> rollback succeeds -> round 2 FullAuto on BypassApproval)
    let world = ou_testkit::or_skip!(World::new().await?);
    world.llm_provider().await?;
    let (cluster_id, agent_id) = seed_cluster(
        &world,
        "prod-cluster",
        "BypassApproval",
        json!({
            "inCluster": true,
            "allowWrites": true,
            "writeNamespaces": ["shop"],
            "allowNodeOperations": false
        }),
    )
    .await?;
    let _agent = FakeAgent::spawn(
        world.pool.clone(),
        world.project_id,
        "targetKubernetesAiAgentId",
        agent_id,
        None,
    );

    let expired_plan = json!({
        "commands": [{
            "sequence": 1,
            "stepType": "Kubectl",
            "runnerId": agent_id.to_string(),
            "runnerNameSnapshot": "Kubernetes AI agent",
            "kubernetesClusterId": cluster_id.to_string(),
            "kubernetesClusterNameSnapshot": "prod-cluster",
            "kubectlTier": "SafeWrite",
            "command": "kubectl scale deployment/api --replicas=4 -n shop",
            "timeoutInMs": 60000,
            "rationale": "Scale up",
            "expectedEffect": "More capacity",
            "rollbackCommand": "kubectl scale deployment/api --replicas=2 -n shop",
            "policyVerdict": "AutoApproved",
            "wasAutoExecuted": true,
            "execution": {
                "status": "Succeeded",
                "exitCode": 0,
                "output": "scaled"
            }
        }],
        "executionStatus": "Completed",
        "rollbackStatus": "NotAttempted"
    });
    // Add an unhealthy monitor linked to the incident so verification fails once deadline passes.
    let degraded_status: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, "isOperationalState", priority)
           VALUES (1, $1, 'Degraded', 'degraded', '#ef4444', FALSE, 2) RETURNING "_id""#,
    )
    .bind(world.project_id)
    .fetch_one(&world.pool)
    .await?;
    let monitor_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           VALUES (1, $1, 'API Health', 'api-health', 'API', $2) RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(degraded_status)
    .fetch_one(&world.pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(world.incident_id)
        .bind(monitor_id)
        .execute(&world.pool)
        .await?;

    let r1_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               version, "projectId", "ruleNameSnapshot", "incidentId", "kubernetesClusterId",
               status, "executionMode", "suggestionType", "commandPlan",
               "verificationStatus", "verificationDeadlineAt", "verificationWindowMinutes"
           )
           VALUES (1, $1, 'AI remediation for cluster "prod-cluster"', $2, $3,
                   'AutoExecuted', 'FullAuto', 'CommandPlan', $4,
                   'Pending', $5, 15)
           RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(world.incident_id)
    .bind(cluster_id)
    .bind(&expired_plan)
    .bind(Utc::now() - Duration::minutes(1))
    .fetch_one(&world.pool)
    .await?;

    let report = verify_remediations(&world.services, Utc::now(), &|| true).await?;
    assert_eq!(report.failed, 1);

    let rounds: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        r#"SELECT "_id", "ruleNameSnapshot", status, "executionMode"
             FROM "AutoRemediationSuggestion"
            WHERE "incidentId" = $1 AND "kubernetesClusterId" = $2
            ORDER BY "createdAt" ASC"#,
    )
    .bind(world.incident_id)
    .bind(cluster_id)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(rounds.len(), 2, "expected follow-up round 2: {rounds:?}");
    assert_eq!(rounds[0].0, r1_id);
    assert_eq!(
        rounds[1].1,
        "AI remediation for cluster \"prod-cluster\" (round 2)"
    );
    assert_eq!(rounds[1].2, "Planning");
    assert_eq!(rounds[1].3, "FullAuto");

    // Part B: Resource round whose rollback FAILS forces round 2 into Suggest mode!
    let world_res = ou_testkit::or_skip!(World::new().await?);
    world_res.llm_provider().await?;
    let (host_id, res_agent_id) = seed_docker_host(
        &world_res,
        "web-1",
        "BypassApproval",
        json!({
            "resourceType": "DockerHost",
            "reachable": true,
            "allowWrites": true
        }),
    )
    .await?;
    // Make rollback command fail!
    let _failing_agent = FakeAgent::spawn(
        world_res.pool.clone(),
        world_res.project_id,
        "targetResourceAiAgentId",
        res_agent_id,
        Some("docker restart api-fail-undo"),
    );
    let degraded2: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, "isOperationalState", priority)
           VALUES (1, $1, 'Down', 'down', '#ef4444', FALSE, 2) RETURNING "_id""#,
    )
    .bind(world_res.project_id)
    .fetch_one(&world_res.pool)
    .await?;
    let monitor2: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           VALUES (1, $1, 'Web Health', 'web-health', 'API', $2) RETURNING "_id""#,
    )
    .bind(world_res.project_id)
    .bind(degraded2)
    .fetch_one(&world_res.pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(world_res.incident_id)
        .bind(monitor2)
        .execute(&world_res.pool)
        .await?;

    let res_plan = json!({
        "commands": [{
            "sequence": 1,
            "stepType": "ResourceCommand",
            "runnerId": res_agent_id.to_string(),
            "runnerNameSnapshot": "Docker AI agent",
            "resourceType": "DockerHost",
            "resourceId": host_id.to_string(),
            "resourceNameSnapshot": "web-1",
            "resourceCommandTier": "SafeWrite",
            "command": "docker restart api",
            "timeoutInMs": 60000,
            "rationale": "Restart api",
            "expectedEffect": "Recovers",
            "rollbackCommand": "docker restart api-fail-undo",
            "policyVerdict": "AutoApproved",
            "wasAutoExecuted": true,
            "execution": {
                "status": "Succeeded",
                "exitCode": 0,
                "output": "ok"
            }
        }],
        "executionStatus": "Completed",
        "rollbackStatus": "NotAttempted"
    });
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               version, "projectId", "ruleNameSnapshot", "incidentId",
               "resourceType", "resourceId",
               status, "executionMode", "suggestionType", "commandPlan",
               "verificationStatus", "verificationDeadlineAt", "verificationWindowMinutes"
           )
           VALUES (1, $1, 'AI remediation for Docker host "web-1"', $2,
                   'DockerHost', $3,
                   'AutoExecuted', 'FullAuto', 'CommandPlan', $4,
                   'Pending', $5, 15)"#,
    )
    .bind(world_res.project_id)
    .bind(world_res.incident_id)
    .bind(host_id)
    .bind(&res_plan)
    .bind(Utc::now() - Duration::minutes(1))
    .execute(&world_res.pool)
    .await?;

    let res_report = verify_remediations(&world_res.services, Utc::now(), &|| true).await?;
    assert_eq!(res_report.failed, 1);

    let res_rounds: Vec<(String, String, String)> = sqlx::query_as(
        r#"SELECT "ruleNameSnapshot", status, "executionMode"
             FROM "AutoRemediationSuggestion"
            WHERE "incidentId" = $1 AND "resourceId" = $2
            ORDER BY "createdAt" ASC"#,
    )
    .bind(world_res.incident_id)
    .bind(host_id)
    .fetch_all(&world_res.pool)
    .await?;
    assert_eq!(
        res_rounds.len(),
        2,
        "expected resource follow-up round 2: {res_rounds:?}"
    );
    assert_eq!(
        res_rounds[1].0,
        "AI remediation for Docker host \"web-1\" (round 2)"
    );
    assert_eq!(res_rounds[1].1, "Planning");
    // Failed rollback must force round 2 to Suggest even on BypassApproval!
    assert_eq!(res_rounds[1].2, "Suggest");
    Ok(())
}

#[test]
fn command_step_type_and_resource_type_smoke() {
    assert_eq!(AiResourceType::DockerHost.noun(), "Docker host");
    assert_eq!(CommandStepType::Kubectl.as_str(), "Kubectl");
    assert_eq!(CommandTier::SafeWrite.as_str(), "SafeWrite");
    assert_eq!(PolicyVerdict::AutoApproved.as_str(), "AutoApproved");
}
