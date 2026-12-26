//! What runs a command of OneUptime AI in a Kubernetes cluster (Node's
//! `resolveKubernetesAiAccessTarget`): the cluster's Kubernetes AI agent or, where the chart of
//! the Kubernetes agent is an older one, the Runner that chart put in the cluster.
//!
//! Every way a command takes to a cluster asks here: an investigation, Ask AI and a report's
//! thread, and a fix with its reads, its approval and its undo.

use chrono::{DateTime, Duration, Utc};
use ou_model_hooks::resource_ai_access::settings::{self, SettingsSource};
use ou_model_hooks::resource_ai_access::{cluster_steps, readiness};
use ou_model_hooks::runner::{is_kubernetes_agent_runner_of, reports_to_be_in};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgExecutor, Row};
use uuid::Uuid;

use crate::agent_command::Place;

use super::target_access::{AiAccessGap, GapBlocks, KubernetesAgentPosture};

/// How long one counts as connected after it was last heard of.
const ALIVE_MINUTES: i64 = 5;

/// What a cluster's Kubernetes AI agent is called wherever what runs a command is named.
pub(crate) const KUBERNETES_AI_AGENT: &str = "Kubernetes AI agent";

/// What runs OneUptime AI's commands in a cluster.
#[derive(Debug, Clone)]
pub struct ClusterExecutorSummary {
    /// Row `_id` (used as `runnerId` in `PlanCommand`).
    pub id: Uuid,
    /// Its name: `Kubernetes AI agent`, or the Runner's.
    pub name: String,
    /// Whether it is connected.
    pub is_online: bool,
    /// Whether it is the Runner of an older chart, not the Kubernetes AI agent.
    pub is_legacy_runner: bool,
    /// Whether it takes commands of OneUptime AI: a Runner has a switch for it.
    pub takes_ai_commands: bool,
    /// Whether it says that it runs in this cluster. A Runner that does not may be in another.
    pub is_in_its_cluster: bool,
    /// What it says it may do there.
    pub posture: Option<KubernetesAgentPosture>,
    /// When it was last heard of.
    pub last_alive_at: Option<DateTime<Utc>>,
}

impl ClusterExecutorSummary {
    /// Whether it runs a command now.
    pub(crate) const fn is_ready(&self) -> bool {
        self.is_online && self.takes_ai_commands && self.is_in_its_cluster
    }

    /// Why it runs no command now, as every reader of an incident of the cluster may know it;
    /// none when it does.
    pub(crate) fn refusal(&self) -> Option<String> {
        if self.is_ready() {
            return None;
        }
        if !self.is_legacy_runner {
            return Some(format!("its {} is not connected", self.name));
        }
        let titles: Vec<String> = self.gaps("").into_iter().map(|gap| gap.title).collect();
        Some(titles.join("; "))
    }

    /// What keeps it from running a command in the cluster `cluster` now, in the words of the
    /// cluster's AI agent page. The titles, which everybody reads who may read an incident of the
    /// cluster, do not name the Runner.
    pub(crate) fn gaps(&self, cluster: &str) -> Vec<AiAccessGap> {
        let name = &self.name;
        let gap = |code, title: &str, description: String, next_step: String| AiAccessGap {
            code,
            title: title.to_string(),
            description,
            next_step,
            blocks: GapBlocks::Both,
        };
        let mut gaps = Vec::new();
        let last = readiness::last_report(self.last_alive_at);
        let namespace = self
            .posture
            .as_ref()
            .and_then(|it| it.pod_namespace.as_deref());
        let replace_it = || cluster_steps::replace_the_runner(cluster_steps::running_version());
        if !self.is_online && !self.is_legacy_runner {
            gaps.push(gap(
                readiness::AGENT_OFFLINE,
                &format!("The {name} is offline"),
                format!("The {name} last reported in at {last}."),
                cluster_steps::check_the_agent(namespace),
            ));
        }
        if !self.is_online && self.is_legacy_runner {
            gaps.push(gap(
                "runner_offline",
                "The previous in-cluster Runner is offline",
                format!("Runner \"{name}\" last reported in at {last}."),
                replace_it(),
            ));
        }
        if !self.takes_ai_commands {
            gaps.push(gap(
                "runner_ai_commands_disabled",
                "The Runner does not accept AI commands",
                format!("Runner \"{name}\" does not run OneUptime AI's commands yet, so it will not be served kubectl work."),
                cluster_steps::choose_the_runner_again(),
            ));
        }
        if !self.is_in_its_cluster {
            gaps.push(gap(
                "runner_cluster_mismatch",
                "The previous in-cluster Runner has not reported this cluster",
                format!("Runner \"{name}\" has not reported that it runs in cluster \"{cluster}\", so OneUptime AI does not use it."),
                replace_it(),
            ));
        }
        gaps
    }

    /// That it says it changes nothing in its cluster, where it does. One that has not reported
    /// what it may do is not taken for one that may only read.
    pub(crate) fn read_only_gap(&self) -> Option<AiAccessGap> {
        self.posture
            .as_ref()
            .filter(|posture| !posture.allow_writes)?;
        let (title, description, next_step) = if self.is_legacy_runner {
            (
                "The previous in-cluster Runner is read-only".to_string(),
                "The Kubernetes agent was installed without write access, so kubectl changes would be refused by the cluster.".to_string(),
                cluster_steps::let_the_runner_make_changes(),
            )
        } else {
            let name = &self.name;
            (
                format!("The {name} is read-only"),
                format!("The {name} was installed without write access, so it cannot apply fixes."),
                cluster_steps::let_the_agent_make_changes(),
            )
        };
        Some(AiAccessGap {
            code: "remediation_write_access_missing",
            title,
            description,
            next_step,
            blocks: GapBlocks::Remediation,
        })
    }
}

/// A cluster, and what runs its commands.
#[derive(Debug, Clone)]
pub(crate) struct ClusterCommands {
    pub(crate) cluster_id: Uuid,
    pub(crate) name: Option<String>,
    pub(crate) identifier: String,
    /// The version of its Kubernetes AI agent; none behind a Runner.
    pub(crate) agent_version: Option<String>,
    /// None where nothing reaches the cluster.
    pub(crate) executor: Option<ClusterExecutorSummary>,
    /// Where its AI investigation and its fixes are set.
    pub(crate) settings: SettingsSource,
    /// Whether the cluster is bound to a Runner that is not the one in it.
    pub(crate) has_a_foreign_runner: bool,
}

/// What is said of a cluster that is bound to a Runner outside it.
pub(crate) const FOREIGN_RUNNER: &str =
    "The Runner selected for it is not the one in this cluster, so OneUptime AI does not use it.";

impl ClusterCommands {
    /// The Runner in the cluster, where that is what runs its commands.
    pub(crate) fn runner(&self) -> Option<&ClusterExecutorSummary> {
        self.executor.as_ref().filter(|it| it.is_legacy_runner)
    }

    /// Where its commands run, as what is said of them names it.
    pub(crate) fn place(&self) -> Place {
        Place::cluster(self.cluster_id, self.name.clone()).through_a_runner(self.runner().is_some())
    }

    /// What runs a command there now.
    ///
    /// # Errors
    ///
    /// Nothing does: why.
    pub(crate) fn ready(&self) -> Result<&ClusterExecutorSummary, String> {
        const NO_AGENT: &str =
            "No connected Kubernetes AI Agent is currently online for this cluster.";
        let Some(executor) = &self.executor else {
            return Err(if self.has_a_foreign_runner {
                format!("{NO_AGENT} {FOREIGN_RUNNER}")
            } else {
                NO_AGENT.to_string()
            });
        };
        match executor.refusal() {
            None => Ok(executor),
            Some(why) if executor.is_legacy_runner => Err(format!("{why}.")),
            Some(_) => Err(NO_AGENT.to_string()),
        }
    }

    fn of_row(row: &PgRow, now: DateTime<Utc>) -> Result<Self, sqlx::Error> {
        let identifier: Option<String> = row.try_get("clusterIdentifier")?;
        let identifier = identifier.unwrap_or_default();
        let posture: Option<Value> = row.try_get("agentPosture")?;
        let agent = agent_of(row, posture.as_ref(), now)?;
        let runner = runner_of(row, &identifier, now)?;
        let bound_to: Option<Uuid> = row.try_get("runnerId")?;
        let has_a_foreign_runner = bound_to.is_some() && runner.is_none();
        // The agent takes over as it connects, and the Runner again where the agent is gone.
        let executor = match (agent, runner) {
            (Some(agent), Some(runner)) if !agent.is_online && runner.is_online => Some(runner),
            (Some(agent), _) => Some(agent),
            (None, runner) => runner,
        };
        let is_behind_a_runner = executor.as_ref().is_some_and(|it| it.is_legacy_runner);
        let agent_version: Option<String> = row.try_get("agentVersion")?;
        Ok(Self {
            cluster_id: row.try_get("clusterId")?,
            name: row.try_get("name")?,
            identifier,
            agent_version: agent_version.filter(|_| !is_behind_a_runner),
            executor,
            settings: SettingsSource::reported(
                settings::Place::KubernetesCluster,
                posture.as_ref(),
                row.try_get("isConfigured")?,
            ),
            has_a_foreign_runner,
        })
    }
}

/// Whether one whose row says `status` is connected: one that stopped without a word still says
/// so for a while after `last_alive_at`.
fn is_online(
    status: Option<&str>,
    last_alive_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> bool {
    let since = now - Duration::minutes(ALIVE_MINUTES);
    status == Some("connected") && last_alive_at.is_none_or(|at| at >= since)
}

fn agent_of(
    row: &PgRow,
    posture: Option<&Value>,
    now: DateTime<Utc>,
) -> Result<Option<ClusterExecutorSummary>, sqlx::Error> {
    let Some(id) = row.try_get::<Option<Uuid>, _>("agentId")? else {
        return Ok(None);
    };
    let status: Option<String> = row.try_get("agentStatus")?;
    let last_alive_at = row.try_get("agentAliveAt")?;
    Ok(Some(ClusterExecutorSummary {
        id,
        name: KUBERNETES_AI_AGENT.to_string(),
        is_online: is_online(status.as_deref(), last_alive_at, now),
        is_legacy_runner: false,
        takes_ai_commands: true,
        is_in_its_cluster: true,
        posture: KubernetesAgentPosture::parse(posture),
        last_alive_at,
    }))
}

/// The Runner the cluster `identifier` is bound to, if it is the one its chart installed: any
/// other never reaches the cluster.
fn runner_of(
    row: &PgRow,
    identifier: &str,
    now: DateTime<Utc>,
) -> Result<Option<ClusterExecutorSummary>, sqlx::Error> {
    let Some(id) = row.try_get::<Option<Uuid>, _>("runnerId")? else {
        return Ok(None);
    };
    let name: Option<String> = row.try_get("runnerName")?;
    let name = name.unwrap_or_default();
    let host: Option<Value> = row.try_get("hostInfo")?;
    let host = host.unwrap_or_default();
    if !is_kubernetes_agent_runner_of(&name, &host, identifier) {
        return Ok(None);
    }
    let status: Option<String> = row.try_get("runnerStatus")?;
    let last_alive_at = row.try_get("runnerAliveAt")?;
    let takes_ai_commands: Option<bool> = row.try_get("canRunAiCommands")?;
    Ok(Some(ClusterExecutorSummary {
        id,
        name,
        is_online: is_online(status.as_deref(), last_alive_at, now),
        is_legacy_runner: true,
        takes_ai_commands: takes_ai_commands == Some(true),
        is_in_its_cluster: reports_to_be_in(&host, identifier),
        posture: KubernetesAgentPosture::parse(host.get("kubernetes")),
        last_alive_at,
    }))
}

/// The clusters of the project `$1`, each with its agent and the Runner it is bound to: all, or
/// the one `$2` names.
const CLUSTERS: &str = r#"SELECT c."_id" AS "clusterId", c."name", c."clusterIdentifier",
       c."aiAccessConfiguredAt" IS NOT NULL AS "isConfigured",
       a."_id" AS "agentId", a."agentVersion", a."connectionStatus" AS "agentStatus",
       a."lastAliveAt" AS "agentAliveAt", a."posture" AS "agentPosture",
       r."_id" AS "runnerId", r."name" AS "runnerName", r."connectionStatus" AS "runnerStatus",
       r."lastAlive" AS "runnerAliveAt", r."canRunAiCommands", r."hostInfo"
  FROM "KubernetesCluster" c
  LEFT JOIN LATERAL (
      SELECT * FROM "KubernetesAiAgent"
       WHERE "projectId" = c."projectId" AND "kubernetesClusterId" = c."_id"
         AND "deletedAt" IS NULL
       ORDER BY ("connectionStatus" = 'connected') DESC NULLS LAST, "lastAliveAt" DESC NULLS LAST
       LIMIT 1
  ) a ON TRUE
  LEFT JOIN "Runner" r ON r."_id" = c."aiAccessRunnerId" AND r."projectId" = c."projectId"
   AND r."deletedAt" IS NULL
 WHERE c."projectId" = $1 AND c."deletedAt" IS NULL AND ($2::uuid IS NULL OR c."_id" = $2)
 ORDER BY c."name", c."_id""#;

/// The cluster `cluster_id` of the project, and what runs its commands; none when it is gone.
pub(crate) async fn of_cluster(
    database: impl PgExecutor<'_>,
    project_id: Uuid,
    cluster_id: Uuid,
) -> Result<Option<ClusterCommands>, sqlx::Error> {
    let row = sqlx::query(CLUSTERS)
        .bind(project_id)
        .bind(Some(cluster_id))
        .fetch_optional(database)
        .await?;
    row.map(|row| ClusterCommands::of_row(&row, Utc::now()))
        .transpose()
}

/// The clusters of the project something runs a command in now.
pub(crate) async fn ready_in_project(
    database: impl PgExecutor<'_>,
    project_id: Uuid,
) -> Result<Vec<ClusterCommands>, sqlx::Error> {
    let rows = sqlx::query(CLUSTERS)
        .bind(project_id)
        .bind(None::<Uuid>)
        .fetch_all(database)
        .await?;
    let now = Utc::now();
    let mut ready = Vec::new();
    for row in &rows {
        let cluster = ClusterCommands::of_row(row, now)?;
        if cluster.ready().is_ok() {
            ready.push(cluster);
        }
    }
    Ok(ready)
}
