//! An investigation of an incident or alert looks into the clusters that it is linked to, and into
//! no others (Node's `InvestigationClusterAccessWiring` test), on PostgreSQL: which tools it is
//! offered, what it is told of each cluster, and how its commands keep to its time limit.

use crate::investigation_engine::{Reply, ScriptedProjectLlm};
use ou_ai::service::{AiLogRequest, ProjectLlm};
use ou_ai::{
    execute_queued_ai_run, MessageRole, PgAiRunLimitsReader, QueuedRunServices,
    AI_ALERT_INVESTIGATION_FEATURE, AI_INCIDENT_INVESTIGATION_FEATURE,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type Failure = Box<dyn std::error::Error>;
type TestResult<T = ()> = Result<T, Failure>;

/// The tools a run gets with a cluster it reaches.
const COMMAND_TOOLS: [&str; 2] = ["list_command_targets", "run_kubectl"];

/// What a run looks into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Incident,
    Alert,
}

impl Kind {
    const BOTH: [Self; 2] = [Self::Incident, Self::Alert];

    const fn name(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
        }
    }

    const fn feature(self) -> &'static str {
        match self {
            Self::Incident => AI_INCIDENT_INVESTIGATION_FEATURE,
            Self::Alert => AI_ALERT_INVESTIGATION_FEATURE,
        }
    }
}

/// A project with an incident and alerts.
struct Shop {
    pool: PgPool,
    project: Uuid,
}

impl Shop {
    async fn over(pool: PgPool) -> TestResult<Self> {
        let project = Uuid::new_v4();
        let slug = project.simple();
        let sql = format!(
            r##"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi") VALUES ('{project}', 1, 'Shop', 'shop-{slug}', TRUE);
               INSERT INTO "LlmProvider" ("version", "projectId", "name", "slug", "llmType", "isGlobalLlm") VALUES (1, '{project}', 'Project model', 'model-{slug}', 'OpenAI', FALSE);
               INSERT INTO "IncidentState" ("version", "projectId", "name", "slug", "color", "order", "isCreatedState") VALUES (1, '{project}', 'Open', 'open-{slug}', '#ef4444', 1, TRUE);
               INSERT INTO "IncidentSeverity" ("version", "projectId", "name", "slug", "color", "order") VALUES (1, '{project}', 'Major', 'major-{slug}', '#ef4444', 1);
               INSERT INTO "AlertState" ("version", "projectId", "name", "color", "order", "isCreatedState") VALUES (1, '{project}', 'Open', '#ef4444', 1, TRUE);
               INSERT INTO "AlertSeverity" ("version", "projectId", "name", "slug", "color", "order") VALUES (1, '{project}', 'Major', 'alert-major-{slug}', '#ef4444', 1);"##
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&pool)
            .await?;
        Ok(Self { pool, project })
    }

    async fn run_sql(&self, sql: String) -> TestResult {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// An incident or alert of the project's.
    async fn record(&self, kind: Kind) -> TestResult<Uuid> {
        let kind = kind.name();
        let (id, project) = (Uuid::new_v4(), self.project);
        let state = format!("current{kind}StateId");
        let severity = kind.to_lowercase();
        let (column, value) = if kind == "Incident" {
            (r#", "slug""#, format!(", 'pods-{}'", id.simple()))
        } else {
            ("", String::new())
        };
        self.run_sql(format!(
            r#"INSERT INTO "{kind}" ("_id", "version", "projectId", "title", "{state}", "{severity}SeverityId"{column})
               SELECT '{id}', 1, '{project}', 'Pods restart', s."_id", v."_id"{value}
               FROM "{kind}State" s, "{kind}Severity" v
               WHERE s."projectId" = '{project}' AND v."projectId" = '{project}';"#
        ))
        .await?;
        Ok(id)
    }

    /// A cluster named `name` that the record is linked to. Its AI agent answers when `has_agent`.
    async fn cluster(&self, name: &str, has_agent: bool) -> TestResult<Uuid> {
        let (id, project) = (Uuid::new_v4(), self.project);
        let agent = if has_agent {
            format!(
                r#"INSERT INTO "KubernetesAiAgent" ("version", "projectId", "kubernetesClusterId", "connectionStatus", "lastAliveAt")
                   VALUES (1, '{project}', '{id}', 'connected', NOW());"#
            )
        } else {
            String::new()
        };
        self.run_sql(format!(
            r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier")
               VALUES ('{id}', 1, '{project}', '{name}', '{name}-{slug}', '{name}');
               {agent}"#,
            slug = id.simple()
        ))
        .await?;
        Ok(id)
    }

    async fn link(&self, kind: Kind, record: Uuid, cluster: Uuid) -> TestResult {
        let (kind, column) = (kind.name(), kind.name().to_lowercase());
        self.run_sql(format!(
            r#"INSERT INTO "{kind}KubernetesCluster" ("{column}Id", "kubernetesClusterId")
               VALUES ('{record}', '{cluster}');"#
        ))
        .await
    }

    /// Investigates `record`, covering the alerts `covered`, the model answering with `script` and
    /// then its report. What the model was asked, in turn, and the run.
    async fn investigate(
        &self,
        kind: Kind,
        record: Uuid,
        covered: &[Uuid],
        script: Vec<Reply>,
    ) -> TestResult<(Uuid, Vec<AiLogRequest>)> {
        let run = Uuid::new_v4();
        let sql = format!(
            r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "triggeredBy{}Id", "coveredAlertIds", "startedAt")
               VALUES ($1, 1, $2, 'Investigation', 'Running', $3, $4, NOW())"#,
            kind.name()
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(run)
            .bind(self.project)
            .bind(record)
            .bind((!covered.is_empty()).then(|| json!(covered)))
            .execute(&self.pool)
            .await?;
        let model = ScriptedProjectLlm::judging(&self.pool, script, "NO_CODE_FIX");
        let services = QueuedRunServices {
            pool: self.pool.clone(),
            clickhouse: None,
            project_llm: Arc::clone(&model) as Arc<dyn ProjectLlm>,
            run_limits: Arc::new(PgAiRunLimitsReader::new(self.pool.clone())),
            external_mcp: None,
            model_service: None,
            remediation: None,
            recording_sample_percent: 0,
        };
        execute_queued_ai_run(&services, Some(run), None, Some(self.project)).await?;
        let status: String = sqlx::query_scalar(r#"SELECT "status" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(run)
            .fetch_one(&self.pool)
            .await?;
        assert_eq!(status, "Completed", "{kind:?}");
        Ok((run, model.calls_of(kind.feature())))
    }

    /// The events of `run`'s activity of `event_type`: each its citation and what it says.
    async fn events(
        &self,
        run: Uuid,
        event_type: &str,
    ) -> TestResult<Vec<(Option<String>, Option<Value>)>> {
        Ok(sqlx::query_as(
            r#"SELECT "citationId", "resultSummary" FROM "AIRunEvent"
               WHERE "aiRunId" = $1 AND "eventType" = $2 ORDER BY "sequence""#,
        )
        .bind(run)
        .bind(event_type)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The commands that were handed to a cluster's agent so far.
    async fn commands(&self) -> TestResult<i64> {
        Ok(
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RunnerJob" WHERE "projectId" = $1"#)
                .bind(self.project)
                .fetch_one(&self.pool)
                .await?,
        )
    }
}

/// The clusters' agents: each command that is asked for is run, and prints one pod.
struct Agents(tokio::task::JoinHandle<()>);

impl Agents {
    fn of(pool: &PgPool) -> Self {
        let pool = pool.clone();
        Self(tokio::spawn(async move {
            loop {
                let _ = sqlx::query(
                    r#"UPDATE "RunnerJob" SET "status" = 'Succeeded', "output" = E'web-1   1/1   Running\n',
                           "exitCode" = 0, "claimedAt" = NOW(), "completedAt" = NOW()
                       WHERE "status" = 'Pending'"#,
                )
                .execute(&pool)
                .await;
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }))
    }
}

impl Drop for Agents {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The names of the tools `request` offers that look into the project's infrastructure.
fn command_tools(request: &AiLogRequest) -> Vec<String> {
    let offered = request.tools.iter().flatten();
    offered
        .map(|tool| tool.name.clone())
        .filter(|name| {
            matches!(
                name.as_str(),
                "list_command_targets" | "run_kubectl" | "run_infrastructure_command"
            )
        })
        .collect()
}

/// What the run was told at first: its instructions, and its question.
fn told(asked: &[AiLogRequest]) -> TestResult<(String, String)> {
    let first = asked.first().ok_or("the model was not asked")?;
    let of = |role: MessageRole| {
        let mut messages = first.messages.iter();
        let message = messages.find(|message| message.role == role);
        message.map(|message| message.content.clone())
    };
    let instructions = of(MessageRole::System).ok_or("no instructions")?;
    Ok((instructions, of(MessageRole::User).ok_or("no question")?))
}

fn kubectl(cluster: Uuid, command: &str) -> Reply {
    Reply::Tool(
        "run_kubectl",
        json!({ "clusterId": cluster, "command": command, "rationale": "See the pods" }),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn both_kinds_of_investigation_look_into_the_cluster_they_are_linked_to() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::over(pool).await?;
    let _agents = Agents::of(&shop.pool);
    let cluster = shop.cluster("prod-us", true).await?;
    // One of the project's that neither is linked to.
    let other = shop.cluster("staging", true).await?;
    let mut sections = Vec::new();
    for kind in Kind::BOTH {
        let record = shop.record(kind).await?;
        shop.link(kind, record, cluster).await?;
        let script = vec![
            kubectl(cluster, "kubectl get pods"),
            kubectl(other, "kubectl get nodes"),
            Reply::Report,
        ];
        let (run, asked) = shop.investigate(kind, record, &[], script).await?;
        let first = asked.first().ok_or("the model was not asked")?;
        let mut offered = command_tools(first);
        offered.sort();
        assert_eq!(offered, COMMAND_TOOLS, "{kind:?}");
        let (instructions, question) = told(&asked)?;
        assert!(
            instructions.contains(r#"can inspect directly: "prod-us""#),
            "{instructions}"
        );
        let line = format!(
            r#"- Cluster "prod-us" (clusterId: {cluster}): kubectl READ access available via run_kubectl"#
        );
        let section = question
            .find("# Cluster access")
            .and_then(|at| question.get(at..))
            .ok_or("no section on the clusters")?;
        assert!(section.contains(&line), "{section}");
        assert!(!question.contains("staging"), "{question}");
        sections.push(section.split("\n\n").next().map(str::to_string));

        // The command that ran is a citation of the run's; the one that was refused is none.
        let ran = shop.events(run, "ToolCallCompleted").await?;
        assert_eq!(ran.len(), 1, "{ran:?}");
        assert_eq!(ran[0].0.as_deref(), Some("C1"));
        let refused = shop.events(run, "ToolCallFailed").await?;
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert_eq!(refused[0].0, None);
        assert!(
            refused[0]
                .1
                .as_ref()
                .is_some_and(|said| said.to_string().contains("not one of the clusters")),
            "{refused:?}"
        );
        let of_the_run: Vec<(String, Uuid)> = sqlx::query_as(
            r#"SELECT "script", "kubernetesClusterId" FROM "RunnerJob" WHERE "aiRunId" = $1"#,
        )
        .bind(run)
        .fetch_all(&shop.pool)
        .await?;
        assert_eq!(of_the_run, [("kubectl get pods".to_string(), cluster)]);
    }
    assert_eq!(
        sections[0], sections[1],
        "both are told the same of the same cluster"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cluster_nothing_reaches_is_no_tool_but_the_reason_and_no_cluster_is_nothing(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::over(pool).await?;
    let silent = shop.cluster("prod-us", false).await?;
    for kind in Kind::BOTH {
        let linked = shop.record(kind).await?;
        shop.link(kind, linked, silent).await?;
        let (_, asked) = shop.investigate(kind, linked, &[], Vec::new()).await?;
        assert!(command_tools(&asked[0]).is_empty(), "{kind:?}");
        let (instructions, question) = told(&asked)?;
        assert!(
            instructions.contains(r#"CANNOT reach with kubectl: "prod-us""#),
            "{instructions}"
        );
        assert!(question.contains("NO kubectl access — "), "{question}");

        let unlinked = shop.record(kind).await?;
        let (_, asked) = shop.investigate(kind, unlinked, &[], Vec::new()).await?;
        assert!(command_tools(&asked[0]).is_empty(), "{kind:?}");
        let (instructions, question) = told(&asked)?;
        assert!(
            !instructions.contains("Kubernetes cluster(s)"),
            "{instructions}"
        );
        assert!(!question.contains("# Cluster access"), "{question}");
    }

    // Whether it reaches the cluster cannot be read: it goes by what OneUptime knows, and ends.
    shop.run_sql(r#"ALTER TABLE "KubernetesAiAgent" RENAME TO "Elsewhere";"#.to_string())
        .await?;
    for kind in Kind::BOTH {
        let record = shop.record(kind).await?;
        shop.link(kind, record, silent).await?;
        let (_, asked) = shop.investigate(kind, record, &[], Vec::new()).await?;
        assert!(command_tools(&asked[0]).is_empty(), "{kind:?}");
        let (_, question) = told(&asked)?;
        assert!(!question.contains("# Cluster access"), "{question}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_keeps_to_the_time_limit_of_its_own_kind_of_investigation() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::over(pool).await?;
    let _agents = Agents::of(&shop.pool);
    let cluster = shop.cluster("prod-us", true).await?;
    // Two minutes are too few for an agent to take a command and to run it.
    shop.run_sql(format!(
        r#"UPDATE "Project" SET "incidentAiInvestigationTimeLimitInMinutes" = 2, "alertAiInvestigationTimeLimitInMinutes" = 15 WHERE "_id" = '{}';"#,
        shop.project
    ))
    .await?;
    for (kind, ran) in [(Kind::Incident, 0), (Kind::Alert, 1)] {
        let record = shop.record(kind).await?;
        shop.link(kind, record, cluster).await?;
        let script = vec![kubectl(cluster, "kubectl get pods"), Reply::Report];
        let (_, asked) = shop.investigate(kind, record, &[], script).await?;
        assert_eq!(shop.commands().await?, ran, "{kind:?}");
        let answers: Vec<&str> = asked
            .iter()
            .flat_map(|request| &request.messages)
            .filter(|message| message.role == MessageRole::Tool)
            .map(|message| message.content.as_str())
            .collect();
        let is_refused = answers.iter().any(|answer| {
            answer.contains("Not enough time is left before this investigation's time limit")
        });
        assert_eq!(is_refused, ran == 0, "{kind:?}: {answers:?}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_alerts_investigation_reaches_the_clusters_of_the_alerts_it_covers_too() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::over(pool).await?;
    let us = shop.cluster("prod-us", true).await?;
    let eu = shop.cluster("prod-eu", true).await?;
    let mut alerts = Vec::new();
    for cluster in [us, us, eu] {
        let alert = shop.record(Kind::Alert).await?;
        shop.link(Kind::Alert, alert, cluster).await?;
        alerts.push(alert);
    }
    // One that is gone by now reaches nothing, and stops nothing.
    alerts.push(Uuid::new_v4());
    let (_, asked) = shop
        .investigate(Kind::Alert, alerts[0], &alerts[1..], Vec::new())
        .await?;
    let (instructions, question) = told(&asked)?;
    for (name, cluster) in [("prod-us", us), ("prod-eu", eu)] {
        let line = format!(r#"- Cluster "{name}" (clusterId: {cluster})"#);
        assert_eq!(question.matches(&line).count(), 1, "{line} in {question}");
    }
    assert!(
        instructions.contains(r#"can inspect directly: "prod-us", "prod-eu""#),
        "{instructions}"
    );
    Ok(())
}
