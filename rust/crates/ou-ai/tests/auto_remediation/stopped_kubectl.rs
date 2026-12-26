//! A kubectl that the cluster's own agent had to end before it had finished: from the agent that a
//! chart installs, over its endpoints of this server, to what OneUptime AI reads and to what
//! people see of the fix.

use std::future::IntoFuture;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant};

use chrono::{Duration, Utc};
use ou_agent::config::{AgentRuntimeConfig, CollectorKind};
use ou_agent::framework::{Collector, CollectorContext};
use ou_agent::health::HealthState;
use ou_agent::k8s_ai::{K8sAiCollector, ServiceAccountPaths};
use ou_agent::otlp::{OtlpExporter, OtlpExporterConfig};
use ou_ai::auto_remediation::verifier::verify_remediations;
use ou_ai::evaluate_rules_for_incident;
use ou_config::EnvSource;
use ou_crypto::{encrypt, legacy_hash_bare};
use ou_runbook::{
    DefaultWorkerStepExecutor, PgRunbookServerState, PgRunbookStore, ServerSecurityConfig,
};
use ou_telemetry::{BillingDisabled, KeySecrets, PgIngestionKeys, ProjectAdmission, SystemClock};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::command_rounds::{link_cluster_to_incident, seed_cluster};
use crate::plan::{Answer, ScriptedModel};
use crate::support::{TestResult, World};

const CLUSTER: &str = "prod-eu";
const RESTART: &str = "kubectl rollout restart deployment/checkout -n shop";
const UNDO: &str = "kubectl rollout undo deployment/checkout -n shop";
/// What the server keeps the agent's ingestion key with.
const SECRET: &str = "stopped-kubectl-secret";

/// The cluster's agent, which starts in a pod whose files are in `dir`. Its kubectl shows a
/// deployment. Told to change one it does `change`, and then never comes to an end.
fn start_agent(
    url: &str,
    key: &str,
    dir: &Path,
    change: &str,
) -> TestResult<(watch::Sender<bool>, JoinHandle<()>)> {
    let deployment = json!({
        "kind": "Deployment",
        "metadata": { "name": "checkout", "namespace": "shop" },
        "spec": { "replicas": 2 }
    });
    let version = json!({ "clientVersion": { "gitVersion": "v1.37.4" } });
    let kubectl = dir.join("kubectl");
    // Written by a process of its own: no other test's child holds it open when it is run.
    let written = Command::new("/bin/sh")
        .args(["-c", r#"printf '%s' "$1" > "$0" && chmod 755 "$0""#])
        .arg(&kubectl)
        .arg(format!(
            "#!/bin/sh\ncase \"$*\" in\nversion*) echo '{version}' ;;\n*' get '*) echo '{deployment}' ;;\n*) {change}; sleep 60 ;;\nesac\n"
        ))
        .status()?;
    assert!(written.success());
    let service_account = ServiceAccountPaths {
        token: dir.join("token"),
        ca: dir.join("ca.crt"),
        namespace: dir.join("namespace"),
    };
    std::fs::write(&service_account.token, "of the pod")?;
    std::fs::write(&service_account.ca, "of the pod")?;
    let env = EnvSource::from_pairs([
        ("ONEUPTIME_URL", url),
        ("ONEUPTIME_AI_AGENT_KEY", key),
        ("ONEUPTIME_KUBERNETES_CLUSTER_NAME", CLUSTER),
        ("ONEUPTIME_KUBECTL_ALLOW_WRITES", "true"),
        ("ONEUPTIME_AI_FIXES", "automatic"),
        ("KUBERNETES_SERVICE_HOST", "192.0.2.1"),
        ("KUBERNETES_SERVICE_PORT", "443"),
        ("PATH", "/usr/bin:/bin"),
    ]);
    let context = CollectorContext {
        config: Arc::new(AgentRuntimeConfig::from_env(
            vec![CollectorKind::K8sAi],
            &env,
        )?),
        env: Arc::new(env),
        otlp: Arc::new(OtlpExporter::new(OtlpExporterConfig::new(url, key))?),
        health: Arc::new(HealthState::new("18.8.0")),
        http: reqwest::Client::new(),
    };
    let quickly = StdDuration::from_millis(50);
    let agent = K8sAiCollector::new().with_test_overrides(
        quickly,
        quickly,
        service_account,
        kubectl.to_string_lossy(),
    );
    let (stop, stopped) = watch::channel(false);
    let working = tokio::spawn(async move {
        if let Err(error) = agent.run(context, stopped).await {
            eprintln!("the agent ended: {error}");
        }
    });
    Ok((stop, working))
}

/// The endpoints the agents of clusters ask, served on the database of `world`.
async fn agents_endpoints(world: &World) -> TestResult<String> {
    let pool = &world.pool;
    let server = PgRunbookServerState::with_store(
        Arc::new(PgRunbookStore::new(pool.clone())),
        Arc::new(DefaultWorkerStepExecutor::default()),
        ServerSecurityConfig::default(),
        None,
        None,
        format!("stopped-kubectl-{}:", Uuid::new_v4().simple()),
        Arc::new(ou_cache::LocalCacheBackend::new(64)),
    );
    let clock = Arc::new(SystemClock);
    let admission = ProjectAdmission::new(pool.clone(), Arc::new(BillingDisabled), clock.clone());
    let keys = PgIngestionKeys::new(
        pool.clone(),
        KeySecrets::new(SECRET, None),
        None,
        None,
        Arc::new(admission),
        clock,
    );
    server.server_state().set_ingestion_keys(Arc::new(keys));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(axum::serve(listener, server.router()).into_future());
    Ok(url)
}

/// Waits until the agent of `cluster` has registered.
async fn registered(world: &World, cluster: Uuid) -> TestResult {
    let deadline = Instant::now() + StdDuration::from_secs(60);
    loop {
        let is_there: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "KubernetesAiAgent"
               WHERE "kubernetesClusterId" = $1 AND "connectionStatus" = 'connected'
                 AND "posture" IS NOT NULL)"#,
        )
        .bind(cluster)
        .fetch_one(&world.pool)
        .await?;
        if is_there {
            return Ok(());
        }
        if Instant::now() > deadline {
            return Err("the agent did not register".into());
        }
        tokio::time::sleep(StdDuration::from_millis(25)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_that_the_agent_had_to_end_is_told_as_one_that_started() -> TestResult {
    let goes_on = "The change may already have reached the cluster, which goes on with it when kubectl is gone: read with kubectl get what the command changes before running it again.";
    for (change, limit_ms, why, printed) in [
        (
            "echo deployment.apps/checkout restarted",
            3_000,
            format!("Killed (timeout 3000ms). {goes_on}"),
            "[stdout]\ndeployment.apps/checkout restarted",
        ),
        (
            ":",
            1_000,
            format!("Killed (timeout 1000ms). {goes_on}"),
            "(no output)",
        ),
        (
            "kill -9 $$",
            60_000,
            "Killed (by a signal): kubectl did not come to its end.".to_string(),
            "(no output)",
        ),
    ] {
        let world = ou_testkit::or_skip!(World::new().await?);
        world.llm_provider().await?;
        world.monitor_down().await?;
        let (cluster, seeded) = seed_cluster(&world, CLUSTER, "Automatic", json!({})).await?;
        link_cluster_to_incident(&world.pool, world.incident_id, cluster).await?;
        // The agent of the test takes this one's place.
        sqlx::query(r#"DELETE FROM "KubernetesAiAgent" WHERE "_id" = $1"#)
            .bind(seeded)
            .execute(&world.pool)
            .await?;
        let key = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "TelemetryIngestionKey"
               (version, "projectId", name, "secretKey", "secretKeyHash", "keyType", "isEnabled")
               VALUES (1, $1, 'Agents', $2, $3, 'Server', TRUE)"#,
        )
        .bind(world.project_id)
        .bind(encrypt(&key, SECRET))
        .bind(legacy_hash_bare(&key, SECRET))
        .execute(&world.pool)
        .await?;
        let pod = tempfile::tempdir()?;
        let url = agents_endpoints(&world).await?;
        let (stop, working) = start_agent(&url, &key, pod.path(), change)?;
        registered(&world, cluster).await?;

        evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
        let fix = world.only_fix().await?;
        let model = ScriptedModel::answering(vec![
            Answer::Tool(
                "execute_remediation_command",
                json!({
                    "stepType": "Kubectl",
                    "kubernetesClusterId": cluster.to_string(),
                    "command": RESTART,
                    "rationale": "Checkout stopped answering.",
                    "expectedEffect": "Fresh pods answer.",
                    "rollbackCommand": UNDO,
                    "timeoutInMs": limit_ms
                }),
            ),
            Answer::Text("The restart did not finish.".to_string()),
        ]);
        world.work(world.run_of(fix).await?, &model).await?;

        // What OneUptime AI reads.
        let answers = model.tool_answers();
        let started = format!("{RESTART}\nFAILED (exit code: n/a, error: {why}).\n<tool_result source=\"untrusted_cluster_output\">\n{printed}\n");
        let in_part = "\nThe command did not finish (its Kubernetes AI agent stopped it before it reported an exit code), so it MAY have changed the cluster. ";
        assert!(
            answers
                .iter()
                .any(|answer| answer.contains(&started) && answer.contains(in_part)),
            "{answers:#?}"
        );

        // It did not help: nobody can say whether there is something to undo, and people are
        // told how.
        let after = Utc::now() + Duration::minutes(60);
        let checked = verify_remediations(&world.services, after, &|| true).await?;
        assert_eq!(checked.failed, 1);
        let card = world.fix(fix).await?;
        let undo = &card["commandPlan"]["commands"][0]["rollbackExecution"];
        assert_eq!(undo["status"], json!("Skipped"));
        let left = format!("Rollback not run: the command reached its agent but it did not report a finished result, so whether it changed the cluster is unknown. If it did, undo it manually: {UNDO}");
        assert_eq!(undo["errorMessage"], Value::String(left.clone()));
        let feed = world.incident_feed().await?;
        assert!(feed.iter().any(|entry| entry.markdown.contains(&left)));
        let posted = world.channels.posted();
        assert!(posted.iter().any(|message| message.markdown.contains(UNDO)));
        stop.send(true)?;
        working.await?;
    }
    Ok(())
}
