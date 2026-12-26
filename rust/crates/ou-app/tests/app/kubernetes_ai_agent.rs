//! Test connection on the page of a Kubernetes cluster's AI agent, as it goes in production
//! (#17689): a person presses it, the server, as `ou_app::compose` builds it, queues the
//! commands, and the agent, which is the one a chart installs, takes them, puts them through its
//! checks and runs them. And an investigation that reads the cluster the same way (#18148), from
//! its incident to what a person whose role is Viewer sees of it.

use std::os::unix::fs::PermissionsExt as _;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::http::StatusCode;
use ou_agent::config::{AgentRuntimeConfig, CollectorKind};
use ou_agent::framework::{Collector, CollectorContext};
use ou_agent::health::HealthState;
use ou_agent::k8s_ai::{K8sAiCollector, ServiceAccountPaths};
use ou_agent::otlp::{OtlpExporter, OtlpExporterConfig};
use ou_ai::run_limits::PgAiRunLimitsReader;
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{execute_queued_ai_run, LLMToolCall, MessageRole, QueuedRunServices, StopReason};
use ou_app::AppServer;
use ou_config::EnvSource;
use ou_db_pg::DbError;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use tempfile::TempDir;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::data_observability_agent::{ingestion_key, serve, CLUSTER_KEY, ENCRYPTION_SECRET};
use crate::support::{
    compose, image, mounted, on_a_stack_of_its_own, post_json, signed_in_owner, Services,
    TestResult,
};

const CLUSTER: &str = "prod";
const VERSION: &str = "18.8.0";

/// A server, an owner who is signed in, and a cluster of theirs whose AI agent runs.
struct World {
    pool: PgPool,
    server: AppServer,
    project: Uuid,
    cookie: String,
    cluster: Uuid,
    /// What the agent told the server of itself.
    posture: Value,
    stop: watch::Sender<bool>,
    agent: JoinHandle<()>,
    // Go after everything that uses them.
    _pod: TempDir,
    _files: TempDir,
    _services: Services,
}

/// The AI agent of [`CLUSTER`] at work against the server at `base`, in a pod whose
/// ServiceAccount is in `pod`. Its kubectl is the program `kubectl`.
fn start_agent(
    base: &str,
    key: &str,
    pod: &TempDir,
    kubectl: &str,
) -> TestResult<(watch::Sender<bool>, JoinHandle<()>)> {
    let file = |name: &str| pod.path().join(name);
    for name in ["token", "ca.crt", "namespace"] {
        std::fs::write(file(name), "of-the-pod")?;
    }
    let service_account = ServiceAccountPaths {
        token: file("token"),
        ca: file("ca.crt"),
        namespace: file("namespace"),
    };
    let env = EnvSource::from_pairs([
        ("ONEUPTIME_URL", base),
        ("ONEUPTIME_AI_AGENT_KEY", key),
        ("ONEUPTIME_KUBERNETES_CLUSTER_NAME", CLUSTER),
        ("KUBERNETES_SERVICE_HOST", "192.0.2.1"),
        ("KUBERNETES_SERVICE_PORT", "443"),
    ]);
    let collectors = vec![CollectorKind::K8sAi];
    let context = CollectorContext {
        config: Arc::new(AgentRuntimeConfig::from_env(collectors, &env)?),
        env: Arc::new(env),
        otlp: Arc::new(OtlpExporter::new(OtlpExporterConfig::new(base, key))?),
        health: Arc::new(HealthState::new(VERSION)),
        http: reqwest::Client::new(),
    };
    let quickly = Duration::from_millis(100);
    let collector =
        K8sAiCollector::new().with_test_overrides(quickly, quickly, service_account, kubectl);
    let (stop, stopped) = watch::channel(false);
    let agent = tokio::spawn(async move {
        if let Err(error) = collector.run(context, stopped).await {
            tracing::error!("the agent ended: {error}");
        }
    });
    Ok((stop, agent))
}

impl World {
    /// The agent's kubectl prints the words it is given.
    async fn new() -> TestResult<Option<Self>> {
        Self::whose_kubectl_is("/bin/echo").await
    }

    async fn whose_kubectl_is(kubectl: &str) -> TestResult<Option<Self>> {
        let Some(services) = Services::start().await? else {
            return Ok(None);
        };
        let pool = services.db.connect().await?;
        let env = services.env(&[
            ("ONEUPTIME_SECRET", CLUSTER_KEY),
            ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
        ]);
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let project = Uuid::new_v4();
        let cookie = signed_in_owner(&pool, &env, Uuid::new_v4(), project).await?;

        let (base, _) = serve(server.router.clone()).await?;
        let key = ingestion_key(&pool, project).await?;
        let pod = tempfile::tempdir()?;
        let (stop, agent) = start_agent(&base, &key, &pod, kubectl)?;
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        let (cluster, posture) = loop {
            let connected: Option<(Uuid, Value)> = sqlx::query_as(
                r#"SELECT "kubernetesClusterId", "posture" FROM "KubernetesAiAgent"
                   WHERE "projectId" = $1 AND "connectionStatus" = 'connected'
                     AND "posture" IS NOT NULL"#,
            )
            .bind(project)
            .fetch_optional(&pool)
            .await?;
            if let Some(connected) = connected {
                break connected;
            }
            if std::time::Instant::now() > deadline {
                return Err("the agent did not register".into());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        Ok(Some(Self {
            pool,
            server,
            project,
            cookie,
            cluster,
            posture,
            stop,
            agent,
            _pod: pod,
            _files: files,
            _services: services,
        }))
    }

    /// Presses Test connection on the cluster's page.
    async fn press(&self) -> TestResult<Value> {
        let project = self.project.to_string();
        let owner = [
            ("cookie", self.cookie.as_str()),
            ("tenantid", project.as_str()),
        ];
        let path = "/api/kubernetes-cluster/ai-access/test";
        let body = json!({ "clusterId": self.cluster });
        let answer = post_json(&self.server.router, path, &body, &owner).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        answer.json()
    }
}

/// What each of the test's commands printed.
fn printed(tested: &Value) -> Vec<&str> {
    tested["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|result| result["output"].as_str())
        .map(str::trim_end)
        .collect()
}

#[test]
fn test_connection_runs_kubectl_through_the_agent_of_the_cluster() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(world) = World::new().await? else {
            return Ok(());
        };
        let tested = world.press().await?;

        assert_eq!(tested["ok"], true, "{tested}");
        assert_eq!(
            tested["message"],
            "OneUptime AI can run kubectl on \"prod\" through the Kubernetes AI agent."
        );
        let [version, may] = printed(&tested)[..] else {
            return Err(format!("not two commands: {tested}").into());
        };
        assert!(version.ends_with(" version"), "{version}");
        assert!(may.ends_with(" auth can-i --list"), "{may}");
        assert!(tested["status"]["lastVerifiedAt"].is_string(), "{tested}");
        assert_eq!(tested["status"]["lastError"], Value::Null);
        Ok(())
    })
}

/// A cluster that an older chart installed a Runner in is reached through that one.
#[test]
fn test_connection_gives_the_runner_in_the_cluster_the_words_of_its_commands() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(mut world) = World::new().await? else {
            return Ok(());
        };
        // The agent signs off as it stops.
        world.stop.send(true)?;
        (&mut world.agent).await?;
        let runner = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key",
                                     "connectionStatus", "lastAlive", "canRunAiCommands", "hostInfo")
               VALUES ($1, 1, $2, 'kubernetes-agent/prod', 'prod', $3, 'connected', now(), true, $4)"#,
        )
        .bind(runner)
        .bind(world.project)
        .bind(Uuid::new_v4().to_string())
        .bind(json!({ "kubernetes": world.posture }))
        .execute(&world.pool)
        .await?;
        sqlx::query(r#"UPDATE "KubernetesCluster" SET "aiAccessRunnerId" = $2 WHERE "_id" = $1"#)
            .bind(world.cluster)
            .bind(runner)
            .execute(&world.pool)
            .await?;

        // Answers each command with what its job carries.
        let pool = world.pool.clone();
        let answering = tokio::spawn(async move {
            loop {
                let answered = sqlx::query(
                    r#"UPDATE "RunnerJob" SET "status" = 'Succeeded', "exitCode" = 0,
                              "output" = "payload"::text
                       WHERE "targetAgentId" = $1 AND "status" = 'Pending'"#,
                )
                .bind(runner)
                .execute(&pool)
                .await;
                if answered.is_err() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        let tested = world.press().await?;
        answering.abort();

        assert_eq!(tested["ok"], true, "{tested}");
        let carried = printed(&tested)
            .into_iter()
            .map(serde_json::from_str)
            .collect::<Result<Vec<Value>, _>>()?;
        let words: Vec<&Value> = carried.iter().map(|payload| &payload["args"]).collect();
        assert_eq!(
            words,
            [&json!(["version"]), &json!(["auth", "can-i", "--list"])]
        );
        assert!(carried
            .iter()
            .all(|payload| payload["clusterIdentifier"] == CLUSTER));
        Ok(())
    })
}

const COMMAND: &str = "kubectl get pods -n shop";

/// A model that sends one command, reads on to the end of what it printed, and answers.
#[derive(Debug)]
struct Reader {
    cluster: Uuid,
    /// What its two calls were answered.
    told: Mutex<Vec<String>>,
}

#[async_trait]
impl ProjectLlm for Reader {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let answers = request.messages.iter();
        let told: Vec<String> = answers
            .filter(|message| message.role == MessageRole::Tool)
            .map(|message| message.content.clone())
            .collect();
        let call = match told.len() {
            0 => Some((
                "run_kubectl",
                json!({ "clusterId": self.cluster, "command": COMMAND, "rationale": "Its pods" }),
            )),
            1 => Some((
                "read_tool_output",
                json!({ "outputId": "out-1", "offset": -200 }),
            )),
            _ => {
                self.told.lock().clone_from(&told);
                None
            }
        };
        let call = call.filter(|_| request.tools.is_some());
        let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        log.total_tokens = 100;
        Ok(AiLogResponse {
            content: match call {
                Some(_) => String::new(),
                None => {
                    "**Summary** — the agent may not read the pods of payments [C1].".to_string()
                }
            },
            stop_reason: Some(match call {
                Some(_) => StopReason::ToolUse,
                None => StopReason::Stop,
            }),
            tool_calls: call.map(|(name, arguments)| {
                vec![LLMToolCall {
                    id: format!("call-{}", told.len()),
                    name: name.to_string(),
                    arguments: arguments.as_object().cloned().unwrap_or_default(),
                    arguments_parse_error: None,
                }]
            }),
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: log,
        })
    }
}

/// An incident on the cluster, and its investigation, which a worker has taken.
async fn investigation(world: &World) -> TestResult<(Uuid, Uuid)> {
    let (pool, project) = (&world.pool, world.project);
    sqlx::query(
        r#"INSERT INTO "LlmProvider" (version, "projectId", name, slug, "llmType", "isGlobalLlm")
           VALUES (1, $1, 'Model', 'model', 'OpenAI', FALSE)"#,
    )
    .bind(project)
    .execute(pool)
    .await?;
    let incident: Uuid = sqlx::query_scalar(
        r#"WITH state AS (
             INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isCreatedState")
             VALUES (1, $1, 'Investigating', 'investigating', '#ef4444', 1, TRUE) RETURNING "_id"),
           severity AS (
             INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
             VALUES (1, $1, 'Sev1', 'sev1', '#ef4444', 1) RETURNING "_id")
           INSERT INTO "Incident" (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId")
           SELECT 1, $1, 'Checkout is down', 'checkout-is-down', state."_id", severity."_id"
             FROM state, severity
           RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentKubernetesCluster" ("incidentId", "kubernetesClusterId") VALUES ($1, $2)"#,
    )
    .bind(incident)
    .bind(world.cluster)
    .execute(pool)
    .await?;
    let run = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "triggeredByIncidentId", "startedAt")
           VALUES (1, $1, 'Investigation', 'Running', $2, now()) RETURNING "_id""#,
    )
    .bind(project)
    .bind(incident)
    .fetch_one(pool)
    .await?;
    Ok((incident, run))
}

/// What a command printed is read to its end by the model alone: whoever may only view the
/// project reads which command ran and that it ended with an error, and the page of the cluster
/// says that the access failed.
#[test]
fn a_command_of_an_investigation_is_read_to_its_end_and_shows_its_output_to_nobody() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let bin = tempfile::tempdir()?;
        let kubectl = bin.path().join("kubectl");
        std::fs::write(
            &kubectl,
            "#!/bin/sh\ni=0\nwhile [ $i -lt 2000 ]; do echo \"made-up-pod-$i   1/1   Running   0   90d\"; i=$((i+1)); done\necho 'Error from server (Forbidden): the pods of payments are forbidden' >&2\nexit 1\n",
        )?;
        std::fs::set_permissions(&kubectl, std::fs::Permissions::from_mode(0o755))?;
        let kubectl = kubectl.display().to_string();
        let Some(world) = World::whose_kubectl_is(&kubectl).await? else {
            return Ok(());
        };
        sqlx::query(r#"UPDATE "TeamPermission" SET permission = 'Viewer' WHERE "projectId" = $1"#)
            .bind(world.project)
            .execute(&world.pool)
            .await?;
        let model = Arc::new(Reader {
            cluster: world.cluster,
            told: Mutex::default(),
        });
        let services = QueuedRunServices {
            pool: world.pool.clone(),
            clickhouse: None,
            project_llm: Arc::clone(&model) as Arc<dyn ProjectLlm>,
            run_limits: Arc::new(PgAiRunLimitsReader::new(world.pool.clone())),
            external_mcp: None,
            model_service: None,
            remediation: None,
            recording_sample_percent: 0,
        };
        let (incident, run) = investigation(&world).await?;
        execute_queued_ai_run(&services, Some(run), None, None).await?;

        let told = model.told.lock().clone();
        let [first, end] = &told[..] else {
            return Err(format!("not two answers: {told:?}").into());
        };
        assert!(
            first.contains("FAILED (exit code: 1")
                && first.contains("made-up-pod-1 ")
                && first.contains("and offset=40000")
                && first.contains("kubectl's stderr starts at offset "),
            "{first}"
        );
        assert!(
            end.contains("made-up-pod-1999 ")
                && end
                    .contains("Error from server (Forbidden): the pods of payments are forbidden"),
            "{end}"
        );

        let project = world.project.to_string();
        let viewer = [
            ("cookie", world.cookie.as_str()),
            ("tenantid", project.as_str()),
        ];
        let path = "/api/ai-investigation/incident";
        let body = json!({ "incidentId": incident });
        let answer = post_json(&world.server.router, path, &body, &viewer).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        let card: Value = answer.json()?;
        let ran = card["events"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|event| event["eventType"] == "ToolCallCompleted")
            .ok_or("the command is in the activity")?;
        assert_eq!(ran["toolName"], "run_kubectl");
        assert_eq!(ran["resultSummary"]["rowCount"], 0);
        let report = card["analysisMarkdown"].as_str().unwrap_or_default();
        assert!(
            report.contains(&format!(
                "- **[C1]** {COMMAND} on cluster \"{CLUSTER}\" \u{2014} kubectl returned an error"
            )),
            "{report}"
        );
        for shown in ["events", "analysisMarkdown", "evidence"] {
            let shown = card[shown].to_string();
            for printed in ["made-up-pod", "Error from server", "forbidden"] {
                assert!(!shown.contains(printed), "{printed}: {shown}");
            }
        }

        let (is_verified, error): (bool, Option<String>) = sqlx::query_as(
            r#"SELECT "aiAccessLastVerifiedAt" IS NOT NULL, "aiAccessLastError"
                 FROM "KubernetesCluster" WHERE "_id" = $1"#,
        )
        .bind(world.cluster)
        .fetch_one(&world.pool)
        .await?;
        assert!(!is_verified);
        assert_eq!(
            error.as_deref(),
            Some("Exit code 1: Error from server (Forbidden): the pods of payments are forbidden")
        );
        Ok(())
    })
}
