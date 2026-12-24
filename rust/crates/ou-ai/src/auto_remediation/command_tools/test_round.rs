//! A round of a fix for the tests of its tools, over a PostgreSQL database of each test's own and
//! an agent that answers what it is handed.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::Utc;
use ou_resource_policy::cloud_catalog::format_cloud_replaced_value;
use ou_resource_policy::openstack::{
    build_openstack_change_reach, describe_openstack_change_reach_counts,
    render_openstack_change_reach, OpenStackChangeReach, OpenStackChangeReachInput,
    OpenStackReachHost, OpenStackReachInstance, OpenStackReachKind,
};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::tests::{obj, spawn_job_responder};
use super::{
    ClusterTarget, CommandToolkitConfig, RemediationCommandToolkit, ResourceTarget, ToolkitMode,
};
use crate::auto_remediation::cloud_targets::tests::list_in_account;
use crate::auto_remediation::command_plan::{CommandPlan, PlanCommand};
use crate::auto_remediation::resource_type::AiResourceType;
use crate::auto_remediation::suggestion::{Suggestion, COLUMNS};
use crate::auto_remediation::target_access::{
    KubernetesAgentPosture, ResourceAiAgentPosture, TargetRemediationMode,
};
use crate::investigation_engine::RunToolOutcome;

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn names(of: &[&str]) -> Vec<String> {
    of.iter().map(ToString::to_string).collect()
}

/// A cluster in `mode` whose agent changes only `namespaces`, every one with none.
pub(in crate::auto_remediation) fn cluster(
    mode: TargetRemediationMode,
    namespaces: &[&str],
) -> ClusterTarget {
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
pub(in crate::auto_remediation) fn resource(
    kind: AiResourceType,
    mode: TargetRemediationMode,
    targets: &[&str],
) -> ResourceTarget {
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
    }
}

/// A command of a plan: `command` on the cluster `prod`, with what `change` says otherwise.
pub(in crate::auto_remediation) fn planned(command: &str, change: Value) -> PlanCommand {
    let mut of = json!({
        "sequence": 1,
        "stepType": "Kubectl",
        "runnerId": Uuid::from_u128(1),
        "runnerNameSnapshot": "Kubernetes AI agent",
        "kubernetesClusterId": Uuid::from_u128(2),
        "kubernetesClusterNameSnapshot": "prod",
        "command": command,
        "timeoutInMs": 30_000,
        "policyVerdict": "AutoApproved",
        "wasAutoExecuted": true
    });
    if let (Value::Object(of), Value::Object(change)) = (&mut of, change) {
        of.extend(change);
    }
    let plan = CommandPlan::parse(Some(&json!({ "commands": [of] })));
    let Some(command) = plan.and_then(|plan| plan.commands.into_iter().next()) else {
        unreachable!("it is a command of a plan");
    };
    command
}

/// What an account's agent prints of a change that replaced `value` of `key`.
pub(super) fn replaced(key: &str, value: &str) -> String {
    let values = BTreeMap::from([(key.to_string(), value.to_string())]);
    format!("{}\nIt is done.", format_cloud_replaced_value(&values))
}

/// The id of an instance of an OpenStack cloud.
pub(super) fn openstack_id(number: usize) -> String {
    format!("{number:08}-1111-4111-8111-111111111111")
}

/// What an OpenStack cloud's agent prints of what the evacuation of its first three instances
/// touches, once `adapt` changed what it read: a fourth stays on their host.
pub(super) fn openstack_dry_run(adapt: impl FnOnce(&mut OpenStackChangeReach)) -> String {
    let instance = |number: usize, project: &str| OpenStackReachInstance {
        id: openstack_id(number),
        name: Some(format!("web-{number}")),
        project_id: Some(project.to_string()),
        project_name: None,
        host: Some("compute-01".to_string()),
        status: Some("ACTIVE".to_string()),
    };
    let mut reach = build_openstack_change_reach(OpenStackChangeReachInput {
        route: "server evacuate",
        kind: OpenStackReachKind::Changes,
        instances: &[
            instance(1, "payments"),
            instance(2, "payments"),
            instance(3, "research"),
        ],
        project_names: &HashMap::from([("payments".to_string(), "Payments".to_string())]),
        hosts: &[OpenStackReachHost {
            name: "compute-01".to_string(),
            state: Some("down".to_string()),
            status: Some("enabled".to_string()),
            forced_down: Some(false),
            disabled_reason: None,
        }],
        agent: None,
        left_behind: &[instance(4, "research")],
        is_complete: true,
        problems: &[],
        would_be_refused: None,
    });
    adapt(&mut reach);
    let counts = describe_openstack_change_reach_counts(&reach);
    let lines = render_openstack_change_reach(&reach);
    format!("Nothing was changed. {counts}\n{lines}")
}

/// A fix OneUptime AI makes on its own, on a cluster or a resource whose agent does what it is
/// handed.
pub(super) struct Round {
    // Dropped with the test, and its database with it.
    _database: TestPgDatabase,
    pub(super) pool: PgPool,
    pub(super) fix: Suggestion,
    run_id: Uuid,
    pub(super) cluster: Option<ClusterTarget>,
    resource: Option<ResourceTarget>,
    agent: JoinHandle<()>,
}

impl Drop for Round {
    fn drop(&mut self) {
        self.agent.abort();
    }
}

impl Round {
    /// A round on a cluster, or on a resource of `kind`, whose agent does what it is handed, or
    /// none where the test has no PostgreSQL.
    pub(super) async fn new(kind: Option<AiResourceType>) -> TestResult<Option<Self>> {
        Self::with_agent(kind, |script| {
            let output = if script.starts_with("kubectl get ") {
                r#"{"kind":"Deployment","metadata":{"name":"web","namespace":"web"}}"#.to_string()
            } else {
                replaced("count", "2")
            };
            (true, output, None)
        })
        .await
    }

    /// The same, whose agent answers a command as `answer` says: whether it succeeded, what it
    /// printed, and why it failed.
    pub(super) async fn with_agent<F>(
        kind: Option<AiResourceType>,
        answer: F,
    ) -> TestResult<Option<Self>>
    where
        F: Fn(&str) -> (bool, String, Option<String>) + Send + Sync + 'static,
    {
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
            let (columns, values) = match (target.resource_type, target.resource_type.cloud()) {
                (_, Some(cloud)) => (
                    r#"provider, "accountId""#,
                    format!("'{}', '123456789012'", cloud.key()),
                ),
                (AiResourceType::OpenStackCloud, None) => ("slug", "'prod'".to_string()),
                _ => (r#"slug, "hostIdentifier""#, "'prod', 'prod'".to_string()),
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
                   VALUES ($1, 1, $2, $3, $4, 'prod', 'connected', now(), $5)"#,
            )
            .bind(target.agent_id)
            .bind(project)
            .bind(target.resource_type.as_str())
            .bind(target.resource_id)
            .bind(json!({
                "resourceType": target.resource_type.as_str(),
                "resourceIdentifier": "prod",
                "reachable": true,
                "allowWrites": true,
            }))
            .execute(&pool)
            .await?;
        }
        let agent = spawn_job_responder(pool.clone(), project, move |_, script| answer(script));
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
    pub(super) async fn set_up(&self, mode: &str, allowlist: &[&str]) -> TestResult {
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

    /// Lists the resource `id`, with `tags`, in the inventory of its cloud account.
    pub(super) async fn list(&self, id: &str, tags: Value) -> TestResult {
        let account = self.resource.as_ref().ok_or("an account")?;
        list_in_account(&self.pool, account.resource_id, id, tags).await?;
        Ok(())
    }

    /// The project asks two people to approve a riskier fix, or no longer does.
    pub(super) async fn ask_two_people(&self, asks: bool) -> TestResult {
        sqlx::query(r#"UPDATE "Project" SET "requireTwoApprovalsForRiskierFixes" = $1"#)
            .bind(asks)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// OneUptime AI's tools for a fix it makes on its own, from when its cluster or resource
    /// bypassed approvals.
    pub(super) fn toolkit(&self) -> RemediationCommandToolkit {
        self.toolkit_in(ToolkitMode::FullAuto)
    }

    /// The same in `mode`.
    pub(super) fn toolkit_in(&self, mode: ToolkitMode) -> RemediationCommandToolkit {
        RemediationCommandToolkit::new(self.config_in(mode))
    }

    /// What that is made of.
    fn config_in(&self, mode: ToolkitMode) -> CommandToolkitConfig {
        CommandToolkitConfig {
            pool: self.pool.clone(),
            clickhouse: None,
            suggestion: self.fix.clone(),
            run_id: self.run_id,
            created_at: Utc::now(),
            mode,
            allow_bash: false,
            allowed_runner_ids: HashSet::new(),
            bash_allowlist: Vec::new(),
            clusters: self.cluster.iter().cloned().collect(),
            held_clusters: Vec::new(),
            breaker_tripped_clusters: Vec::new(),
            resources: self.resource.iter().cloned().collect(),
            held_resources: Vec::new(),
            breaker_tripped_resources: Vec::new(),
        }
    }

    /// A Runner of the project that takes OneUptime AI's commands.
    pub(super) async fn runner(&self) -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "Runner" (version, "projectId", name, slug, key, "connectionStatus", "lastAlive", "canRunAiCommands")
               VALUES (1, $1, 'web-1', 'web-1', $2, 'connected', now(), TRUE) RETURNING "_id""#,
        )
        .bind(self.fix.project_id)
        .bind(format!("key-{}", Uuid::new_v4().simple()))
        .fetch_one(&self.pool)
        .await?)
    }

    /// OneUptime AI's tools in `mode` for a rule that names `runner`, and `allowlist` for what
    /// runs there with nobody asked.
    pub(super) fn toolkit_on(
        &self,
        runner: Uuid,
        mode: ToolkitMode,
        allowlist: &[&str],
    ) -> RemediationCommandToolkit {
        RemediationCommandToolkit::new(CommandToolkitConfig {
            allow_bash: true,
            allowed_runner_ids: HashSet::from([runner]),
            bash_allowlist: names(allowlist),
            ..self.config_in(mode)
        })
    }

    /// The change `command`, whose rollback is `undo`, as OneUptime AI asks for it.
    pub(super) fn asked(&self, command: &str, undo: Option<&str>) -> Map<String, Value> {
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
        obj(asked)
    }

    /// What `toolkit` answers the change `command`, whose rollback is `undo`.
    pub(super) async fn change(
        &self,
        toolkit: &RemediationCommandToolkit,
        command: &str,
        undo: Option<&str>,
    ) -> RunToolOutcome {
        let asked = self.asked(command, undo);
        toolkit.execute_single_command(&asked, None).await
    }

    /// The changes the agent was handed, the first first.
    pub(super) async fn made(&self) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT script FROM "RunnerJob" WHERE origin = 'AiRemediation' ORDER BY "createdAt""#,
        )
        .fetch_all(&self.pool)
        .await?)
    }
}
