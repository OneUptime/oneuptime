//! Test connection on the page of a Kubernetes cluster's AI agent, as it goes in production
//! (#17689): a person presses it, the server, as `ou_app::compose` builds it, queues the
//! commands, and the agent, which is the one a chart installs, takes them, puts them through its
//! checks and runs them.

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use ou_agent::config::{AgentRuntimeConfig, CollectorKind};
use ou_agent::framework::{Collector, CollectorContext};
use ou_agent::health::HealthState;
use ou_agent::k8s_ai::{K8sAiCollector, ServiceAccountPaths};
use ou_agent::otlp::{OtlpExporter, OtlpExporterConfig};
use ou_app::AppServer;
use ou_config::EnvSource;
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
/// ServiceAccount is in `pod`. Its kubectl prints the words it is given.
fn start_agent(
    base: &str,
    key: &str,
    pod: &TempDir,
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
        K8sAiCollector::new().with_test_overrides(quickly, quickly, service_account, "/bin/echo");
    let (stop, stopped) = watch::channel(false);
    let agent = tokio::spawn(async move {
        if let Err(error) = collector.run(context, stopped).await {
            tracing::error!("the agent ended: {error}");
        }
    });
    Ok((stop, agent))
}

impl World {
    async fn new() -> TestResult<Option<Self>> {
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
        let (stop, agent) = start_agent(&base, &key, &pod)?;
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
