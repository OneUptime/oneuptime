//! What a rollback has to pass, judged on its own and by the toolkit while a fix is under way,
//! over a PostgreSQL database of each test's own and an agent that does what it is handed.

use std::collections::{BTreeMap, HashSet};

use chrono::Utc;
use ou_resource_policy::cloud_catalog::format_cloud_replaced_value;
use ou_testkit::TestPgDatabase;
use serde_json::json;
use sqlx::PgPool;
use tokio::task::JoinHandle;

use super::super::tests::{obj, spawn_job_responder};
use super::super::{CommandToolkitConfig, ToolkitMode};
use super::*;
use crate::auto_remediation::command_plan::CommandPlan;
use crate::auto_remediation::suggestion::{Suggestion, COLUMNS};
use crate::investigation_engine::RunToolOutcome;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const EVERY_MODE: [TargetRemediationMode; 3] = [
    TargetRemediationMode::RequireApproval,
    TargetRemediationMode::Automatic,
    TargetRemediationMode::BypassApproval,
];
const RESTART: &str = "kubectl rollout restart deployment/web -n web";
const UNDO_ROLLOUT: &str = "kubectl rollout undo deployment/web -n web";
const SET_IMAGE: &str = "kubectl set image deployment/web web=img:2 -n web";
const SET_IMAGE_BACK: &str = "kubectl set image deployment/web web=img:1 -n web";
const SERVICE: &str = "arn:aws:ecs:us-east-1:123456789012:service/prod/web";
const INSTANCE: &str = "arn:aws:ec2:us-east-1:123456789012:instance/i-0abc1234def567890";

fn names(of: &[&str]) -> Vec<String> {
    of.iter().map(ToString::to_string).collect()
}

/// A cluster in `mode` whose agent changes only `namespaces`, every one with none.
fn cluster(mode: TargetRemediationMode, namespaces: &[&str]) -> ClusterTarget {
    ClusterTarget {
        cluster_id: Uuid::new_v4(),
        cluster_name: "prod".to_string(),
        cluster_identifier: "prod".to_string(),
        runner_id: Uuid::new_v4(),
        runner_name: "Kubernetes AI agent".to_string(),
        is_legacy_runner: false,
        mode,
        allowlist: Vec::new(),
        posture: Some(KubernetesAgentPosture {
            in_cluster: true,
            allow_writes: true,
            write_namespaces: names(namespaces),
            pod_namespace: None,
            allow_node_operations: false,
            cluster_identifier: Some("prod".to_string()),
        }),
    }
}

/// A resource of `kind` in `mode` whose agent changes only `targets`, every one with none.
fn resource(kind: AiResourceType, mode: TargetRemediationMode, targets: &[&str]) -> ResourceTarget {
    ResourceTarget {
        resource_type: kind,
        resource_id: Uuid::new_v4(),
        resource_name: "prod".to_string(),
        agent_id: Uuid::new_v4(),
        agent_name: kind.agent_display_name().to_string(),
        mode,
        allowlist: Vec::new(),
        posture: Some(ResourceAiAgentPosture {
            resource_type: Some(kind.as_str().to_string()),
            reachable: true,
            reach_error: None,
            allow_writes: true,
            writes_off_reason: None,
            write_targets: names(targets),
            protected_targets: Vec::new(),
            details: None,
        }),
        linked_cloud_resources: Vec::new(),
    }
}

#[test]
fn a_rollback_on_a_runner_is_a_single_command_that_is_not_forbidden() {
    assert_eq!(refuse_shell_rollback("systemctl restart nginx"), None);
    let denied = refuse_shell_rollback("shutdown -h now").unwrap_or_default();
    assert!(
        denied.starts_with("The rollbackCommand is denied by the remediation command policy: ")
            && denied.ends_with(". Provide a safe rollback or omit it."),
        "{denied}"
    );
    for several in [
        "systemctl stop web; systemctl start web-old",
        "systemctl start web && curl evil.example.com",
        "systemctl start $(cat unit)",
    ] {
        let refusal = refuse_shell_rollback(several).unwrap_or_default();
        assert!(
            refusal.starts_with("The rollbackCommand must be a single simple command because it runs unattended if verification fails — ")
                && refusal.ends_with(". Simplify it or omit it."),
            "{refusal}"
        );
    }
}

#[test]
fn a_rollback_on_a_cluster_is_a_safe_change_unless_the_cluster_bypasses_approvals() {
    for mode in EVERY_MODE {
        let everywhere = cluster(mode, &[]);
        assert_eq!(refuse_kubectl_rollback(&everywhere, UNDO_ROLLOUT), None);
        let denied = refuse_kubectl_rollback(&everywhere, "kubectl delete namespace web")
            .unwrap_or_default();
        assert!(
            denied.starts_with("The rollbackCommand is denied by the kubectl command policy: "),
            "{denied}"
        );
        let elsewhere =
            refuse_kubectl_rollback(&cluster(mode, &["shop"]), UNDO_ROLLOUT).unwrap_or_default();
        assert!(
            elsewhere.starts_with("The rollbackCommand would be refused when it has to run: ")
                && elsewhere.ends_with(". The command was neither run nor recorded — give a rollback the Runner may run, or omit it."),
            "{elsewhere}"
        );

        let riskier = refuse_kubectl_rollback(&everywhere, SET_IMAGE_BACK);
        if mode == TargetRemediationMode::BypassApproval {
            assert_eq!(riskier, None);
            continue;
        }
        let riskier = riskier.unwrap_or_default();
        assert!(
            riskier.starts_with(&format!(
                "The rollbackCommand \"{SET_IMAGE_BACK}\" is a risky change ("
            )) && riskier.contains(
                ") and rollbacks run unattended. Use a safe undo for ONE named object instead"
            ),
            "{riskier}"
        );
    }
}

#[test]
fn a_rollback_on_a_resource_is_a_safe_change_unless_the_resource_bypasses_approvals() {
    let docker = AiResourceType::DockerHost;
    for mode in EVERY_MODE {
        let everything = resource(docker, mode, &[]);
        assert_eq!(
            refuse_resource_rollback(&everything, "docker start web"),
            None
        );
        let denied = refuse_resource_rollback(&everything, "docker rm -f web").unwrap_or_default();
        assert!(
            denied.starts_with("The rollbackCommand is denied by the Docker host command policy: "),
            "{denied}"
        );
        let another = resource(docker, mode, &["shop-*"]);
        let elsewhere = refuse_resource_rollback(&another, "docker start web").unwrap_or_default();
        assert!(
            elsewhere.starts_with("The rollbackCommand would be refused when it has to run: ")
                && elsewhere.ends_with(". The command was neither run nor recorded — give a rollback the agent may run, or omit it."),
            "{elsewhere}"
        );

        let riskier = refuse_resource_rollback(&everything, "docker stop web");
        if mode == TargetRemediationMode::BypassApproval {
            assert_eq!(riskier, None);
        } else {
            let riskier = riskier.unwrap_or_default();
            assert!(
                riskier.starts_with("The rollbackCommand \"docker stop web\" is a risky change (")
                    && riskier.contains(") and rollbacks run unattended. "),
                "{riskier}"
            );
        }

        // What a person always approves is no rollback, however the resource is set up.
        let host = resource(AiResourceType::Host, mode, &[]);
        let asks = refuse_resource_rollback(&host, "kill -TERM 1234").unwrap_or_default();
        assert!(
            asks.starts_with("The rollbackCommand \"kill -TERM 1234\" always needs a human (")
                && asks.contains("), and rollbacks run unattended. "),
            "{asks}"
        );
    }
}

/// The change `command` on a resource of `kind`, as its plan keeps it.
fn change_on(kind: AiResourceType, command: &str) -> TestResult<PlanCommand> {
    let plan = CommandPlan::parse(Some(&json!({
        "commands": [{
            "sequence": 1,
            "stepType": "ResourceCommand",
            "runnerId": Uuid::new_v4().to_string(),
            "runnerNameSnapshot": kind.agent_display_name(),
            "resourceType": kind.as_str(),
            "resourceId": Uuid::new_v4().to_string(),
            "resourceNameSnapshot": "prod",
            "resourceCommandTier": "SafeWrite",
            "command": command,
            "timeoutInMs": 30000,
            "rationale": "It ran out of capacity.",
            "expectedEffect": "It answers again.",
            "policyVerdict": "AutoApproved",
            "wasAutoExecuted": true
        }]
    })));
    let command = plan.and_then(|plan| plan.commands.into_iter().next());
    Ok(command.ok_or("the plan has no command")?)
}

/// What an account's agent prints of a change that replaced `value` of `key`.
fn replaced(key: &str, value: &str) -> String {
    let values = BTreeMap::from([(key.to_string(), value.to_string())]);
    format!("{}\nIt is done.", format_cloud_replaced_value(&values))
}

#[test]
fn the_undo_of_a_cloud_change_is_kept_only_where_it_may_run_without_asking() -> TestResult {
    let aws = AiResourceType::AwsAccount;
    let undo =
        |command: &str, output: &str, mode, targets: &[&str]| -> TestResult<Option<String>> {
            let account = resource(aws, mode, targets);
            let change = change_on(aws, command)?;
            Ok(undo_of_cloud_change(
                &change,
                output,
                mode,
                account.posture.as_ref(),
            ))
        };
    let scale_out = format!("cloud scale-out {SERVICE} --count 4");
    let bypass = TargetRemediationMode::BypassApproval;
    for mode in EVERY_MODE {
        // A start is a safe change; a scale-in is a riskier one.
        assert_eq!(
            undo(
                &format!("cloud stop-instance {INSTANCE}"),
                &replaced("state", "running"),
                mode,
                &[]
            )?,
            Some(format!("cloud start-instance {INSTANCE}"))
        );
        assert_eq!(
            undo(&scale_out, &replaced("count", "2"), mode, &[])?,
            (mode == bypass).then(|| format!("cloud scale-in {SERVICE} --count 2"))
        );
        // A person always approves a stop.
        assert_eq!(
            undo(
                &format!("cloud start-instance {INSTANCE}"),
                &replaced("state", "stopped"),
                mode,
                &[]
            )?,
            None
        );
    }
    // The agent does not say what it replaced, the change replaces nothing, or its undo is not
    // one the agent makes.
    assert_eq!(
        undo(&scale_out, "ECS service web: 2 to 4", bypass, &[])?,
        None
    );
    assert_eq!(
        undo(
            &format!("cloud restart-service {SERVICE}"),
            &format_cloud_replaced_value(&BTreeMap::new()),
            bypass,
            &[]
        )?,
        None
    );
    assert_eq!(
        undo(
            &scale_out,
            &replaced("count", "2"),
            bypass,
            &["arn:aws:ecs:*:*:service/staging/*"]
        )?,
        None
    );
    // The undo of a change elsewhere is the one it was given.
    let docker = change_on(AiResourceType::DockerHost, "docker stop web")?;
    assert_eq!(
        undo_of_cloud_change(&docker, &replaced("state", "running"), bypass, None),
        None
    );
    Ok(())
}

/// A fix OneUptime AI makes on its own, on a cluster or a resource whose agent does what it is
/// handed.
struct Round {
    // Dropped with the test, and its database with it.
    _database: TestPgDatabase,
    pool: PgPool,
    fix: Suggestion,
    run_id: Uuid,
    cluster: Option<ClusterTarget>,
    resource: Option<ResourceTarget>,
    agent: JoinHandle<()>,
}

impl Drop for Round {
    fn drop(&mut self) {
        self.agent.abort();
    }
}

impl Round {
    /// A round on a cluster, or on a resource of `kind`, or none where the test has no
    /// PostgreSQL.
    async fn new(kind: Option<AiResourceType>) -> TestResult<Option<Self>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let project: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Project" (version, name, slug, "enableAi")
               VALUES (1, 'Shop', $1, TRUE) RETURNING "_id""#,
        )
        .bind(format!("shop-{}", Uuid::new_v4().simple()))
        .fetch_one(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "LlmProvider" (version, "projectId", name, slug, "llmType", "isDefault", "isGlobalLlm")
               VALUES (1, $1, 'Model', 'model', 'OpenAI', TRUE, FALSE)"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;
        let run_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AIRun" (version, "projectId", "runType", status)
               VALUES (1, $1, 'RemediationExecution', 'Running') RETURNING "_id""#,
        )
        .bind(project)
        .fetch_one(&pool)
        .await?;
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "AutoRemediationSuggestion" AS s (version, "projectId", status, "executionMode", "suggestionType", "aiRunId")
               VALUES (1, $1, 'Planning', 'FullAuto', 'CommandPlan', $2) RETURNING {COLUMNS}"#
        )))
        .bind(project)
        .bind(run_id)
        .fetch_one(&pool)
        .await?;
        let fix = Suggestion::of_row(&row)?;
        let started_in = TargetRemediationMode::BypassApproval;
        let target = kind.map(|kind| resource(kind, started_in, &[]));
        let cluster = kind.is_none().then(|| cluster(started_in, &[]));
        if let Some(cluster) = &cluster {
            sqlx::query(
                r#"INSERT INTO "KubernetesCluster" ("_id", version, "projectId", name, slug, "clusterIdentifier")
                   VALUES ($1, 1, $2, 'prod', 'prod', 'prod')"#,
            )
            .bind(cluster.cluster_id)
            .bind(project)
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "KubernetesAiAgent" ("_id", version, "projectId", "kubernetesClusterId", "connectionStatus", "lastAliveAt", posture)
                   VALUES ($1, 1, $2, $3, 'connected', now(), '{"inCluster":true,"allowWrites":true}'::jsonb)"#,
            )
            .bind(cluster.runner_id)
            .bind(project)
            .bind(cluster.cluster_id)
            .execute(&pool)
            .await?;
        }
        if let Some(target) = &target {
            let (columns, values) = if target.resource_type.is_cloud() {
                (r#"provider, "accountId""#, "'AWS', '123456789012'")
            } else {
                (r#"slug, "hostIdentifier""#, "'prod', 'prod'")
            };
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "{}" ("_id", version, "projectId", name, {columns})
                   VALUES ($1, 1, $2, 'prod', {values})"#,
                target.resource_type.table()
            )))
            .bind(target.resource_id)
            .bind(project)
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "ResourceAiAgent" ("_id", version, "projectId", "resourceType", "resourceId", "resourceIdentifier", "connectionStatus", "lastAliveAt", posture)
                   VALUES ($1, 1, $2, $3, $4, 'prod', 'connected', now(), '{"reachable":true,"allowWrites":true}'::jsonb)"#,
            )
            .bind(target.agent_id)
            .bind(project)
            .bind(target.resource_type.as_str())
            .bind(target.resource_id)
            .execute(&pool)
            .await?;
        }
        let agent = spawn_job_responder(pool.clone(), project, |_, script| {
            let output = if script.starts_with("kubectl get ") {
                r#"{"kind":"Deployment","metadata":{"name":"web","namespace":"web"}}"#.to_string()
            } else {
                replaced("count", "2")
            };
            (true, output, None)
        });
        let round = Self {
            _database: database,
            pool,
            fix,
            run_id,
            cluster,
            resource: target,
            agent,
        };
        round.set_up("BypassApproval", &[]).await?;
        Ok(Some(round))
    }

    /// Its cluster or resource is set up again: the mode of its fixes, and its allowlist.
    async fn set_up(&self, mode: &str, allowlist: &[&str]) -> TestResult {
        let (table, column) = match &self.resource {
            Some(resource) => (resource.resource_type.table(), "aiCommandAllowlist"),
            None => ("KubernetesCluster", "aiKubectlCommandAllowlist"),
        };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{table}" SET "aiRemediationMode" = $1, "{column}" = $2"#
        )))
        .bind(mode)
        .bind(json!(allowlist))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The project asks two people to approve a riskier fix, or no longer does.
    async fn ask_two_people(&self, asks: bool) -> TestResult {
        sqlx::query(r#"UPDATE "Project" SET "requireTwoApprovalsForRiskierFixes" = $1"#)
            .bind(asks)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// OneUptime AI's tools, from when its cluster or resource bypassed approvals.
    fn toolkit(&self) -> RemediationCommandToolkit {
        RemediationCommandToolkit::new(CommandToolkitConfig {
            pool: self.pool.clone(),
            clickhouse: None,
            suggestion: self.fix.clone(),
            run_id: self.run_id,
            created_at: Utc::now(),
            mode: ToolkitMode::FullAuto,
            allow_bash: false,
            allowed_runner_ids: HashSet::new(),
            bash_allowlist: Vec::new(),
            clusters: self.cluster.iter().cloned().collect(),
            held_clusters: Vec::new(),
            breaker_tripped_clusters: Vec::new(),
            resources: self.resource.iter().cloned().collect(),
            held_resources: Vec::new(),
            breaker_tripped_resources: Vec::new(),
            is_cluster_round: self.cluster.is_some(),
        })
    }

    /// What `toolkit` answers the change `command`, whose rollback is `undo`.
    async fn change(
        &self,
        toolkit: &RemediationCommandToolkit,
        command: &str,
        undo: Option<&str>,
    ) -> RunToolOutcome {
        let mut asked = json!({
            "stepType": "Kubectl",
            "command": command,
            "rationale": "It stopped answering.",
            "expectedEffect": "It answers again."
        });
        if let Some(cluster) = &self.cluster {
            asked["kubernetesClusterId"] = json!(cluster.cluster_id);
        }
        if let Some(resource) = &self.resource {
            asked["stepType"] = json!("ResourceCommand");
            asked["resourceType"] = json!(resource.resource_type.as_str());
            asked["resourceId"] = json!(resource.resource_id);
        }
        if let Some(undo) = undo {
            asked["rollbackCommand"] = json!(undo);
        }
        toolkit.execute_single_command(&obj(asked), None).await
    }

    /// The changes the agent was handed, the first first.
    async fn made(&self) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT script FROM "RunnerJob" WHERE origin = 'AiRemediation' ORDER BY "createdAt""#,
        )
        .fetch_all(&self.pool)
        .await?)
    }
}

/// On a cluster or a resource of `kind` that asks for approvals again since the round started,
/// the safe change `command` runs with the riskier rollback `undo` only once `allowed` lets that
/// run without asking.
async fn a_change_waits_for_a_rollback_that_may_run(
    kind: Option<AiResourceType>,
    command: &str,
    undo: &str,
    allowed: &str,
) -> TestResult {
    let round = ou_testkit::or_skip!(Round::new(kind).await?);
    round.set_up("Automatic", &[]).await?;
    let toolkit = round.toolkit();
    let told = round.change(&toolkit, command, Some(undo)).await;
    assert!(!told.success, "{told:?}");
    assert!(
        told.text
            .starts_with("The rollbackCommand does not qualify for automatic execution: ")
            && told
                .text
                .contains(". Nothing was executed. Provide a safe "),
        "{told:?}"
    );
    assert_eq!(round.made().await?, Vec::<String>::new());
    // The change may run without asking: nobody is asked to approve it.
    assert_eq!(toolkit.commands_needing_approval().await, Vec::new());

    round.set_up("Automatic", &[allowed]).await?;
    let told = round.change(&round.toolkit(), command, Some(undo)).await;
    assert!(told.success, "{told:?}");
    assert_eq!(round.made().await?, [command]);
    Ok(())
}

#[tokio::test]
async fn a_change_on_a_cluster_waits_for_a_rollback_that_may_run_without_asking() -> TestResult {
    let allowed = "kubectl set image deployment/web * -n web";
    a_change_waits_for_a_rollback_that_may_run(None, RESTART, SET_IMAGE_BACK, allowed).await
}

#[tokio::test]
async fn a_change_on_a_resource_waits_for_a_rollback_that_may_run_without_asking() -> TestResult {
    let docker = Some(AiResourceType::DockerHost);
    let (start, stop) = ("docker start web", "docker stop web");
    a_change_waits_for_a_rollback_that_may_run(docker, start, stop, "docker stop *").await
}

/// Where the project asks two people to approve a riskier fix, the safe change `command` runs on
/// its own with the rollback `safe`, and not with the riskier `riskier`, although its cluster or
/// resource of `kind` bypasses approvals.
async fn two_people_approve_a_riskier_rollback(
    kind: Option<AiResourceType>,
    command: &str,
    safe: &str,
    riskier: &str,
) -> TestResult {
    let round = ou_testkit::or_skip!(Round::new(kind).await?);
    round.ask_two_people(true).await?;
    let toolkit = round.toolkit();
    let told = round.change(&toolkit, command, Some(riskier)).await;
    assert!(!told.success, "{told:?}");
    assert_eq!(told.text, RISKIER_ROLLBACK_NEEDS_TWO_PEOPLE);
    assert_eq!(round.made().await?, Vec::<String>::new());
    assert_eq!(toolkit.commands_needing_approval().await, Vec::new());

    let told = round.change(&toolkit, command, Some(safe)).await;
    assert!(told.success, "{told:?}");
    round.ask_two_people(false).await?;
    let told = round.change(&toolkit, command, Some(riskier)).await;
    assert!(told.success, "{told:?}");
    assert_eq!(round.made().await?, [command, command]);
    Ok(())
}

#[tokio::test]
async fn two_people_approve_a_riskier_rollback_on_a_cluster() -> TestResult {
    two_people_approve_a_riskier_rollback(None, RESTART, UNDO_ROLLOUT, SET_IMAGE_BACK).await
}

#[tokio::test]
async fn two_people_approve_a_riskier_rollback_on_a_resource() -> TestResult {
    let docker = Some(AiResourceType::DockerHost);
    let (start, restart, stop) = ("docker start web", "docker restart web", "docker stop web");
    two_people_approve_a_riskier_rollback(docker, start, restart, stop).await
}

#[tokio::test]
async fn whether_two_people_approve_a_riskier_change_is_read_before_each() -> TestResult {
    let round = ou_testkit::or_skip!(Round::new(None).await?);
    let toolkit = round.toolkit();
    let told = round
        .change(&toolkit, SET_IMAGE, Some(SET_IMAGE_BACK))
        .await;
    assert!(told.success, "{told:?}");

    // Turned on while the fix is under way, and then not readable.
    round.ask_two_people(true).await?;
    for waiting in 1..=2 {
        let told = round.change(&toolkit, SET_IMAGE_BACK, None).await;
        assert!(
            !told.success
                && told
                    .text
                    .contains("requires two approvals for riskier fixes"),
            "{told:?}"
        );
        // Two people are asked to approve it.
        assert_eq!(toolkit.commands_needing_approval().await.len(), waiting);
        sqlx::query(
            r#"ALTER TABLE "Project" DROP COLUMN IF EXISTS "requireTwoApprovalsForRiskierFixes""#,
        )
        .execute(&round.pool)
        .await?;
    }
    assert_eq!(round.made().await?, [SET_IMAGE]);
    Ok(())
}

#[tokio::test]
async fn the_undo_of_a_cloud_change_is_the_value_it_replaced_not_what_the_model_wrote() -> TestResult
{
    let round = ou_testkit::or_skip!(Round::new(Some(AiResourceType::AwsAccount)).await?);
    let toolkit = round.toolkit();
    let guess = format!("cloud scale-in {SERVICE} --count 1");
    for count in [4, 6] {
        let scale_out = format!("cloud scale-out {SERVICE} --count {count}");
        let told = round.change(&toolkit, &scale_out, Some(&guess)).await;
        assert!(told.success, "{told:?}");
        round.ask_two_people(true).await?;
    }
    let undos: Vec<Option<String>> = toolkit
        .executed_commands()
        .await
        .into_iter()
        .map(|command| command.rollback_command)
        .collect();
    // Two people have to approve a scale-in once the project asks them to: it is not run alone.
    assert_eq!(
        undos,
        [Some(format!("cloud scale-in {SERVICE} --count 2")), None]
    );
    Ok(())
}
