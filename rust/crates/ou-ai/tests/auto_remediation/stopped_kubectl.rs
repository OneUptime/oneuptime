//! A kubectl that the cluster's own agent had to end before it had finished: from the agent, over
//! its endpoints of this server, to what OneUptime AI reads and to what people see of the fix.

use std::future::IntoFuture;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration as StdDuration;

use chrono::{Duration, Utc};
use ou_agent::k8s_ai::{
    parse_claimed_k8s_job, K8sAiCredentials, K8sAiIngestClient, KubectlExecutor,
    ServiceAccountPaths,
};
use ou_ai::auto_remediation::verifier::verify_remediations;
use ou_ai::evaluate_rules_for_incident;
use ou_runbook::{
    DefaultWorkerStepExecutor, PgRunbookServerState, PgRunbookStore, ServerSecurityConfig,
};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use uuid::Uuid;

use crate::command_rounds::{link_cluster_to_incident, seed_cluster};
use crate::plan::{Answer, ScriptedModel};
use crate::support::{TestResult, World};

const CLUSTER: &str = "prod-eu";
const RESTART: &str = "kubectl rollout restart deployment/checkout -n shop";
const UNDO: &str = "kubectl rollout undo deployment/checkout -n shop";

/// An executor of the cluster's agent, all of it in `dir`. Its kubectl shows a deployment. Told
/// to change one it does `change`, and then never comes to an end.
fn executor(dir: &Path, change: &str) -> TestResult<KubectlExecutor> {
    let deployment = json!({
        "kind": "Deployment",
        "metadata": { "name": "checkout", "namespace": "shop" },
        "spec": { "replicas": 2 }
    });
    let kubectl = dir.join("kubectl");
    // Written by a process of its own: no other test's child holds it open when it is run.
    let written = Command::new("/bin/sh")
        .args(["-c", r#"printf '%s' "$1" > "$0" && chmod 755 "$0""#])
        .arg(&kubectl)
        .arg(format!(
            "#!/bin/sh\ncase \"$*\" in\n*' get '*) echo '{deployment}' ;;\n*) {change}; sleep 60 ;;\nesac\n"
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
    Ok(KubectlExecutor {
        cluster_name: CLUSTER.to_string(),
        writes_off: None,
        allow_node_operations: false,
        write_namespaces: Vec::new(),
        pod_namespace: None,
        api_server: Some(("192.0.2.1".to_string(), "443".to_string())),
        service_account,
        kubectl_binary: kubectl.to_string_lossy().into_owned(),
        tmp_dir: dir.to_path_buf(),
        spawn_path: "/usr/bin:/bin".to_string(),
    })
}

/// The endpoints the agents of clusters ask, served on the database of `world`.
async fn agents_endpoints(world: &World) -> TestResult<String> {
    let router = PgRunbookServerState::with_store(
        Arc::new(PgRunbookStore::new(world.pool.clone())),
        Arc::new(DefaultWorkerStepExecutor::default()),
        ServerSecurityConfig::default(),
        None,
        None,
        format!("stopped-kubectl-{}:", Uuid::new_v4().simple()),
        Arc::new(ou_cache::LocalCacheBackend::new(64)),
    )
    .router();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(axum::serve(listener, router).into_future());
    Ok(url)
}

/// Runs what the server hands the agent, and reports it.
async fn work(client: K8sAiIngestClient, agent: K8sAiCredentials, kubectl: KubectlExecutor) {
    loop {
        let answer = client.claim_next_job(&agent, 0).await;
        let job = answer
            .body
            .as_ref()
            .and_then(|body| parse_claimed_k8s_job(body.get("job")?));
        match job {
            Some(job) => {
                let result = kubectl.execute(&job).await;
                client.submit_job_result(&agent, &job.job_id, &result).await;
            }
            None => tokio::time::sleep(StdDuration::from_millis(25)).await,
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_that_the_agent_had_to_end_is_told_as_one_that_started() -> TestResult {
    for (change, limit_ms, told) in [
        (
            "echo deployment.apps/checkout restarted",
            3_000,
            "Error: Killed (timeout 3000ms)\nOutput:\n[stdout]\ndeployment.apps/checkout restarted",
        ),
        (
            ":",
            1_000,
            "Error: Killed (timeout 1000ms): kubectl produced no output at all, so the in-cluster Kubernetes API server is probably unreachable from this agent. Check network policies that apply to the agent's pod.\nOutput:\n(no output)",
        ),
        (
            "kill -9 $$",
            60_000,
            "Error: Killed (signal 9): kubectl was ended before it had finished. The agent's pod may have run out of memory.\nOutput:\n(no output)",
        ),
    ] {
        let world = ou_testkit::or_skip!(World::new().await?);
        world.llm_provider().await?;
        world.monitor_down().await?;
        let posture = json!({ "inCluster": true, "allowWrites": true });
        let (cluster, agent) = seed_cluster(&world, CLUSTER, "Automatic", posture).await?;
        link_cluster_to_incident(&world.pool, world.incident_id, cluster).await?;
        sqlx::query(
            r#"UPDATE "KubernetesAiAgent"
               SET "keyHash" = encode(sha256(convert_to($2, 'UTF8')), 'hex') WHERE "_id" = $1"#,
        )
        .bind(agent)
        .bind("the agent's key")
        .execute(&world.pool)
        .await?;
        let agent = K8sAiCredentials {
            agent_id: agent.to_string(),
            agent_key: "the agent's key".to_string(),
            cluster_id: Some(cluster.to_string()),
        };
        let client =
            K8sAiIngestClient::new(&agents_endpoints(&world).await?, "key", "18.8.0", None)?;
        let pod = tempfile::tempdir()?;
        let working = tokio::spawn(work(client, agent, executor(pod.path(), change)?));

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
        let started = format!("Command #1 FAILED: `{RESTART}`\nThe command started and was interrupted before completing. Inspect target state before trying anything else.\n{told}");
        assert!(
            answers.iter().any(|answer| answer.starts_with(&started)),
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
        working.abort();
    }
    Ok(())
}
