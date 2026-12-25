//! Test connection on the page of a Kubernetes cluster's AI agent, as it goes in production
//! (#17689): a person presses it, the server, as `ou_app::compose` builds it, queues the
//! commands, and the agent's own client takes them, puts them through the agent's own checks and
//! runs them.

use std::time::Duration;

use axum::http::StatusCode;
use ou_agent::k8s_ai::{
    parse_claimed_k8s_job, K8sAgentPosture, K8sAiCredentials, K8sAiIngestClient, KubectlExecutor,
    ServiceAccountPaths, WritesOff,
};
use ou_agent::resource_ai::{AgentAiFixesMode, AgentAiSettings};
use ou_app::AppServer;
use serde_json::{json, Value};
use sqlx::PgPool;
use tempfile::TempDir;
use uuid::Uuid;

use crate::data_observability_agent::{ingestion_key, serve, CLUSTER_KEY, ENCRYPTION_SECRET};
use crate::support::{
    compose, image, mounted, on_a_stack_of_its_own, post_json, signed_in_owner, Services,
    TestResult,
};

const CLUSTER: &str = "prod";
const VERSION: &str = "18.8.0";

/// A server, an owner who is signed in, and a cluster of theirs whose AI agent has registered.
struct World {
    pool: PgPool,
    server: AppServer,
    project: Uuid,
    cookie: String,
    client: K8sAiIngestClient,
    agent: K8sAiCredentials,
    posture: K8sAgentPosture,
    cluster: String,
    // Go after everything that uses them.
    _files: TempDir,
    _services: Services,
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
        let client = K8sAiIngestClient::new(&base, key, VERSION, None)?;
        let posture = K8sAgentPosture {
            cluster_identifier: CLUSTER.to_string(),
            in_cluster: true,
            allow_writes: false,
            allow_node_operations: false,
            write_namespaces: Vec::new(),
            pod_namespace: None,
            kubectl_version: None,
            agent_chart_version: None,
            ai_settings: AgentAiSettings {
                investigation: true,
                fixes: AgentAiFixesMode::Disabled,
                is_configured: false,
            },
        };
        let registered = client.register(CLUSTER, VERSION, None, &posture).await;
        let identity = registered.body.ok_or(registered.message)?;
        let agent: K8sAiCredentials = serde_json::from_value(Value::Object(identity))?;
        let cluster = agent.cluster_id.clone().ok_or("no cluster")?;
        sqlx::query(r#"UPDATE "KubernetesAiAgent" SET "posture" = $2 WHERE "_id" = $1::uuid"#)
            .bind(&agent.agent_id)
            .bind(json!(posture))
            .execute(&pool)
            .await?;
        Ok(Some(Self {
            pool,
            server,
            project,
            cookie,
            client,
            agent,
            posture,
            cluster,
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

/// Runs what the server hands the agent.
async fn work(client: K8sAiIngestClient, agent: K8sAiCredentials, kubectl: KubectlExecutor) {
    loop {
        let answer = client.claim_next_job(&agent, 5).await;
        let job = answer
            .body
            .as_ref()
            .and_then(|body| body.get("job"))
            .and_then(parse_claimed_k8s_job);
        match job {
            Some(job) => {
                let result = kubectl.execute(&job).await;
                client.submit_job_result(&agent, &job.job_id, &result).await;
            }
            None => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

#[test]
fn test_connection_runs_kubectl_through_the_agent_of_the_cluster() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(world) = World::new().await? else {
            return Ok(());
        };
        let pod = tempfile::tempdir()?;
        let file = |name: &str| pod.path().join(name);
        for name in ["token", "ca.crt", "namespace"] {
            std::fs::write(file(name), "of the pod")?;
        }
        let kubectl = KubectlExecutor {
            cluster_name: CLUSTER.to_string(),
            writes_off: Some(WritesOff::BySwitch(None)),
            allow_node_operations: false,
            write_namespaces: Vec::new(),
            pod_namespace: None,
            api_server: Some(("192.0.2.1".to_string(), "443".to_string())),
            service_account: ServiceAccountPaths {
                token: file("token"),
                ca: file("ca.crt"),
                namespace: file("namespace"),
            },
            // Prints the words it is given.
            kubectl_binary: "/bin/echo".to_string(),
            tmp_dir: pod.path().to_path_buf(),
            spawn_path: "/usr/bin:/bin".to_string(),
        };
        let working = tokio::spawn(work(world.client.clone(), world.agent.clone(), kubectl));
        let tested = world.press().await?;
        working.abort();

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
        let Some(world) = World::new().await? else {
            return Ok(());
        };
        world.client.disconnect(&world.agent).await;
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
        sqlx::query(
            r#"UPDATE "KubernetesCluster" SET "aiAccessRunnerId" = $2 WHERE "_id" = $1::uuid"#,
        )
        .bind(&world.cluster)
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
