//! The Kubernetes and resource AI agent ingresses against Node's
//! `KubernetesAiAgentIngress.ts` / `ResourceAiAgentIngress.ts` and the
//! services behind them (`KubernetesAiAgentService`, `ResourceAiAgentService`).

use crate::server_api_operator_tests::refusal;
use axum::{
    body::Body,
    http::{header, HeaderMap, Method, Request, StatusCode},
    Router,
};
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt as _;
use ou_runbook::{
    build_router, AiCommandQuotaKind, RunbookExecutionEngine, RunbookServerState, RunbookStepType,
    RunnerConnectionStatus, RunnerJobOrigin, RunnerJobStatus,
};
use serde_json::{json, Value};
use std::error::Error;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

const KEY: &str = "ingest-key-1";

struct Ingress {
    app: Router,
    state: Arc<RunbookServerState>,
    engine: Arc<RunbookExecutionEngine>,
    project_id: Uuid,
}

impl Ingress {
    fn new() -> Self {
        let (engine, _queue) = RunbookExecutionEngine::in_memory();
        let engine = Arc::new(engine);
        let state = Arc::new(RunbookServerState::new(engine.clone()));
        let project_id = Uuid::new_v4();
        state.add_telemetry_ingest_key(KEY, project_id);
        Self {
            app: build_router(state.clone()),
            state,
            engine,
            project_id,
        }
    }

    async fn post(
        &self,
        uri: &str,
        body: Value,
    ) -> Result<(StatusCode, HeaderMap, Value), Box<dyn Error>> {
        let request = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header("content-type", "application/json")
            .header("x-oneuptime-ingestion-key", KEY)
            .body(Body::from(serde_json::to_vec(&body)?))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await?.to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, headers, value))
    }

    /// Registers at `prefix` with `body`, answering the identity handed out.
    async fn register(&self, prefix: &str, body: Value) -> Result<(Uuid, String), Box<dyn Error>> {
        let (status, _, answer) = self.post(&format!("{prefix}/register"), body).await?;
        if status != StatusCode::OK {
            return Err(format!("{prefix}/register answered {status}: {answer}").into());
        }
        let id = Uuid::parse_str(answer["agentId"].as_str().ok_or("no agentId")?)?;
        let key = answer["agentKey"]
            .as_str()
            .ok_or("no agentKey")?
            .to_string();
        Ok((id, key))
    }

    /// What a heartbeat with `id` and `key` is answered.
    async fn heartbeat(
        &self,
        prefix: &str,
        id: Uuid,
        key: &str,
    ) -> Result<StatusCode, Box<dyn Error>> {
        let body = json!({ "agentId": id.to_string(), "agentKey": key });
        Ok(self.post(&format!("{prefix}/heartbeat"), body).await?.0)
    }
}

fn with(body: &Value, field: &str, value: &str) -> Value {
    let mut body = body.clone();
    if let Some(object) = body.as_object_mut() {
        object.insert(field.to_string(), json!(value));
    }
    body
}

#[tokio::test]
async fn an_ai_agent_registering_again_keeps_its_identity_under_a_new_key() -> TestResult {
    let ingress = Ingress::new();
    for (prefix, registration, online_message) in [
        (
            "/kubernetes-ai-agent-ingest",
            json!({ "clusterName": "eks-prod" }),
            "Another Kubernetes AI agent for cluster \"eks-prod\" is online. If it is the pod this one replaces, this agent takes its place as soon as it signs off, or once it has sent nothing for 40 seconds (a pod that was deleted with --force, OOM-killed or lost with its node); the agent retries on its own. If it lasts, make sure only one kubernetes-agent release uses clusterName \"eks-prod\".",
        ),
        (
            "/resource-ai-agent-ingest",
            json!({ "resourceType": "Host", "resourceIdentifier": "web-01" }),
            "Another resource AI agent for the Host \"web-01\" is online. If it is the one this agent replaces, this agent takes its place as soon as it signs off, or once it has sent nothing for 40 seconds (a container that was removed with rm -f, killed or crashed); the agent retries on its own. If it lasts, make sure only one resource AI agent is installed for \"web-01\".",
        ),
    ] {
        let (id, first_key) = ingress
            .register(prefix, with(&registration, "agentVersion", "18.8.0"))
            .await?;

        // While it is online, only a registration presenting its key is let
        // in: anyone else holding the ingestion key is refused, and its key
        // keeps working.
        let (status, headers, answer) = ingress
            .post(&format!("{prefix}/register"), registration.clone())
            .await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{prefix}");
        assert_eq!(answer["reason"], "previous_instance_online", "{prefix}");
        assert_eq!(answer["message"], online_message, "{prefix}");
        assert!(headers.contains_key(header::RETRY_AFTER), "{prefix}");
        assert_eq!(ingress.heartbeat(prefix, id, &first_key).await?, StatusCode::OK);

        // Presenting it: the same agent, a new key, and the old key no
        // longer lets anyone in.
        let (again, second_key) = ingress
            .register(prefix, with(&registration, "previousAgentKey", &first_key))
            .await?;
        assert_eq!(again, id, "{prefix}");
        assert_ne!(second_key, first_key, "{prefix}");
        assert_eq!(
            ingress.heartbeat(prefix, id, &first_key).await?,
            StatusCode::UNAUTHORIZED,
            "{prefix}"
        );
        assert_eq!(ingress.heartbeat(prefix, id, &second_key).await?, StatusCode::OK);

        // Signed off, it is replaced in place by the next registration.
        let (status, _, _) = ingress
            .post(
                &format!("{prefix}/disconnect"),
                json!({ "agentId": id.to_string(), "agentKey": second_key }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK);
        let (replaced, third_key) = ingress.register(prefix, registration.clone()).await?;
        assert_eq!(replaced, id, "{prefix}");
        assert_eq!(
            ingress.heartbeat(prefix, id, &second_key).await?,
            StatusCode::UNAUTHORIZED,
            "{prefix}"
        );
        assert_eq!(ingress.heartbeat(prefix, id, &third_key).await?, StatusCode::OK);
    }

    // A registration that names no release keeps the one known. (The server keeps only the
    // key's hash: the agent signs off with the key it was answered.)
    let (k8s_id, k8s_key) = ingress
        .register(
            "/kubernetes-ai-agent-ingest",
            json!({ "clusterName": "gke-dev", "agentVersion": "18.8.0" }),
        )
        .await?;
    let k8s = ingress
        .state
        .get_kubernetes_ai_agent(k8s_id)
        .ok_or("agent not stored")?;
    assert_eq!(k8s.key, ou_runbook::sha256_hex(&k8s_key));
    let disconnect = json!({ "agentId": k8s.id.to_string(), "agentKey": k8s_key });
    ingress
        .post("/kubernetes-ai-agent-ingest/disconnect", disconnect)
        .await?;
    let (id, _) = ingress
        .register(
            "/kubernetes-ai-agent-ingest",
            json!({ "clusterName": "gke-dev", "agentVersion": "" }),
        )
        .await?;
    let agent = ingress
        .state
        .get_kubernetes_ai_agent(id)
        .ok_or("agent not stored")?;
    assert_eq!(agent.version.as_deref(), Some("18.8.0"));
    assert_eq!(agent.connection_status, RunnerConnectionStatus::Connected);
    Ok(())
}

#[tokio::test]
async fn a_kubernetes_ai_agent_without_a_usable_cluster_name_is_refused() -> TestResult {
    let ingress = Ingress::new();
    let uri = "/kubernetes-ai-agent-ingest/register";
    for body in [
        json!({}),
        json!({ "clusterName": "   " }),
        json!({ "clusterName": 42 }),
    ] {
        let (status, headers, answer) = ingress.post(uri, body.clone()).await?;
        assert_eq!(
            (status, answer),
            (
                StatusCode::FORBIDDEN,
                json!({
                    "message": "The Kubernetes AI agent did not send a cluster name. Set clusterName on the kubernetes-agent chart.",
                    "reason": "cluster_name_invalid",
                })
            ),
            "{body}"
        );
        // Nothing clears on its own: no time to try again.
        assert!(!headers.contains_key(header::RETRY_AFTER));
    }

    let (status, _, answer) = ingress
        .post(uri, json!({ "clusterName": "c".repeat(101) }))
        .await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::FORBIDDEN,
            json!({
                "message": "The cluster name is 101 characters long; the limit is 100. Set a shorter clusterName on the kubernetes-agent chart.",
                "reason": "cluster_name_invalid",
            })
        )
    );
    // Counted as Node counts a string's length, in UTF-16 code units.
    let (status, _, _) = ingress
        .post(uri, json!({ "clusterName": "é".repeat(100) }))
        .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = ingress
        .post(
            uri,
            json!({ "clusterName": format!("{}😀", "c".repeat(99)) }),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    Ok(())
}

const CREDENTIAL_REFUSAL: &str = "This command carries a credential, and a resource AI agent runs commands only with the credentials of its own environment. It was not run.";

#[tokio::test]
async fn a_resource_command_carrying_a_credential_is_failed_not_served() -> TestResult {
    let ingress = Ingress::new();
    let prefix = "/resource-ai-agent-ingest";
    let (agent_id, agent_key) = ingress
        .register(
            prefix,
            json!({ "resourceType": "Host", "resourceIdentifier": "web-01" }),
        )
        .await?;
    let auth = json!({ "agentId": agent_id.to_string(), "agentKey": agent_key });

    for (payload, refused) in [
        // A field left empty carries nothing.
        (
            json!({ "argv": ["uptime"], "password": "", "token": null }),
            false,
        ),
        (json!({ "argv": ["uptime"], "apiKey": "k-123" }), true),
        (
            json!({ "argv": ["uptime"], "kubeconfig": { "clusters": [] } }),
            true,
        ),
        (json!({ "argv": ["uptime"], "secret": 0 }), true),
        // No fields at all to carry one.
        (json!("uptime"), false),
    ] {
        let job = ingress.engine.enqueue_ai_job(
            ingress.project_id,
            RunnerJobOrigin::AiInvestigation,
            RunbookStepType::ResourceCommand,
            AiCommandQuotaKind::AiInvestigationResourceCommand,
            "s1".to_string(),
            String::new(),
            payload.clone(),
            None,
            None,
            Some(agent_id),
            None,
            Some("web-01".to_string()),
            30_000,
            Utc::now(),
        )?;
        let (status, _, answer) = ingress
            .post(&format!("{prefix}/claim-next-job"), auth.clone())
            .await?;
        assert_eq!(status, StatusCode::OK);
        let stored = ingress.engine.get_job(job.job_id).ok_or("job gone")?;
        if refused {
            assert_eq!(answer, json!({ "job": null }), "{payload}");
            assert_eq!(stored.status, RunnerJobStatus::Failed, "{payload}");
            assert_eq!(
                stored.result.and_then(|r| r.error_message).as_deref(),
                Some(CREDENTIAL_REFUSAL)
            );
        } else {
            assert_eq!(answer["job"]["jobId"], json!(job.job_id), "{payload}");
            assert_eq!(answer["job"]["payload"], payload);
            assert_eq!(stored.status, RunnerJobStatus::Claimed, "{payload}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn an_ai_agent_registering_again_with_a_release_records_it() -> TestResult {
    let ingress = Ingress::new();
    for (prefix, registration) in [
        (
            "/kubernetes-ai-agent-ingest",
            json!({ "clusterName": "eks-prod", "agentVersion": "18.8.0" }),
        ),
        (
            "/resource-ai-agent-ingest",
            json!({ "resourceType": "Host", "resourceIdentifier": "web-01", "agentVersion": "18.8.0" }),
        ),
    ] {
        let (id, key) = ingress.register(prefix, registration.clone()).await?;
        let again = with(
            &with(&registration, "previousAgentKey", &key),
            "agentVersion",
            "18.9.0",
        );
        let (same, _) = ingress.register(prefix, again).await?;
        assert_eq!(same, id, "{prefix}");
        let version = if prefix.starts_with("/kubernetes") {
            ingress
                .state
                .get_kubernetes_ai_agent(id)
                .and_then(|agent| agent.version)
        } else {
            ingress
                .state
                .get_resource_ai_agent(id)
                .and_then(|agent| agent.version)
        };
        assert_eq!(version.as_deref(), Some("18.9.0"), "{prefix}");
    }
    Ok(())
}

#[tokio::test]
async fn an_ai_agent_with_no_work_is_answered_no_job() -> TestResult {
    let ingress = Ingress::new();
    for (prefix, registration) in [
        (
            "/kubernetes-ai-agent-ingest",
            json!({ "clusterName": "eks-prod" }),
        ),
        (
            "/resource-ai-agent-ingest",
            json!({ "resourceType": "Host", "resourceIdentifier": "web-01" }),
        ),
    ] {
        let (id, key) = ingress.register(prefix, registration).await?;
        let (status, _, body) = ingress
            .post(
                &format!("{prefix}/claim-next-job"),
                json!({ "agentId": id.to_string(), "agentKey": key }),
            )
            .await?;
        assert_eq!((status, body), (StatusCode::OK, json!({ "job": null })));
    }
    let (status, _, body) = ingress
        .post(
            "/resource-ai-agent-ingest/register",
            json!({ "resourceType": " ", "resourceIdentifier": "web-01" }),
        )
        .await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::FORBIDDEN,
            json!({
                "message": "The agent did not say which kind of resource it serves. Set ONEUPTIME_AI_AGENT_RESOURCE_TYPE on the agent to one of: docker, podman, docker-swarm, proxmox, vmware, ceph, database, host, aws, azure, gcp, openstack, xcp-ng.",
                "reason": "resource_type_invalid",
            })
        )
    );
    // A kind OneUptime does not know is refused, and one it knows is kept as its own name.
    let (status, _, body) = ingress
        .post(
            "/resource-ai-agent-ingest/register",
            json!({ "resourceType": "mainframe", "resourceIdentifier": "web-01" }),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["reason"], json!("resource_type_invalid"));
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|message| message.contains("(\"mainframe\" is not one OneUptime knows)")),
        "{body}"
    );
    let (id, _) = ingress
        .register(
            "/resource-ai-agent-ingest",
            json!({ "resourceType": " vMware ", "resourceIdentifier": "vcenter-01" }),
        )
        .await?;
    assert_eq!(
        ingress
            .state
            .get_resource_ai_agent(id)
            .map(|agent| agent.resource_type),
        Some("VMwareVCenter".to_string())
    );
    Ok(())
}

#[tokio::test]
async fn every_ai_agent_route_refuses_a_caller_it_cannot_authenticate() -> TestResult {
    let ingress = Ingress::new();
    let job = Uuid::new_v4();
    let required = refusal("agentId and agentKey are required.");
    for prefix in ["/kubernetes-ai-agent-ingest", "/resource-ai-agent-ingest"] {
        for path in [
            "/claim-next-job".to_string(),
            format!("/job/{job}/heartbeat"),
            format!("/job/{job}/result"),
            "/disconnect".to_string(),
        ] {
            let (status, _, body) = ingress.post(&format!("{prefix}{path}"), json!({})).await?;
            assert_eq!(
                (status, body),
                (StatusCode::UNAUTHORIZED, required.clone()),
                "{prefix}{path}"
            );
        }
    }
    for path in ["work", "result"] {
        let uri = format!("/resource-ai-agent-ingest/data-observability/{path}");
        let (status, _, body) = ingress.post(&uri, json!({})).await?;
        assert_eq!(
            (status, body),
            (StatusCode::UNAUTHORIZED, required.clone()),
            "{uri}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn host_route_ouca_keys_uuid_ids_silent_takeover_long_poll_and_succeeded_status() -> TestResult
{
    let ingress = Ingress::new();
    let cloud_account_id = Uuid::new_v4();
    let ouca_key = format!("ouca_{}_{}", cloud_account_id, "a".repeat(64));
    ingress
        .state
        .add_cloud_ai_agent_key(&ouca_key, ingress.project_id, cloud_account_id);

    // 1. A Cloud AI agent's own key registers its account's Cloud AI agent, with the account as its
    // resource, and nothing else; the project's ingestion key registers the others.
    let post_with_token = |uri: &str, token: &str, body: Value| {
        let app = ingress.app.clone();
        let uri = uri.to_string();
        let token = token.to_string();
        async move {
            let req = Request::builder()
                .method(Method::POST)
                .uri(&uri)
                .header("content-type", "application/json")
                .header("x-oneuptime-token", &token)
                .body(Body::from(serde_json::to_vec(&body)?))?;
            let resp = app.oneshot(req).await?;
            let status = resp.status();
            let bytes = resp.into_body().collect().await?.to_bytes();
            let val: Value = serde_json::from_slice(&bytes)?;
            Ok::<_, Box<dyn Error>>((status, val))
        }
    };

    let (st_k8s, k8s_ans) = post_with_token(
        "/kubernetes-ai-agent-ingest/register",
        &ouca_key,
        json!({ "clusterName": "eks-ouca" }),
    )
    .await?;
    assert_eq!(st_k8s, StatusCode::UNAUTHORIZED, "{k8s_ans}");
    for (uri, body) in [
        (
            "/host-ai-agent-ingest/register",
            json!({ "hostName": "app-node-01" }),
        ),
        (
            "/resource-ai-agent-ingest/register",
            json!({ "resourceType": "Host", "resourceIdentifier": "app-node-01" }),
        ),
        (
            "/resource-ai-agent-ingest/register",
            json!({ "resourceIdentifier": "aws-123456789012" }),
        ),
    ] {
        let (status, refused) = post_with_token(uri, &ouca_key, body).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}: {refused}");
        assert_eq!(
            refused["reason"],
            json!("resource_type_invalid"),
            "{uri}: {refused}"
        );
    }

    let (st_res, res_ans) = post_with_token(
        "/resource-ai-agent-ingest/register",
        &ouca_key,
        json!({ "resourceType": "AwsAccount", "resourceIdentifier": "aws-123456789012" }),
    )
    .await?;
    assert_eq!(st_res, StatusCode::OK, "{res_ans}");
    assert_eq!(res_ans["resourceId"], json!(cloud_account_id));

    let (st_host, host_ans) = post_with_token(
        "/host-ai-agent-ingest/register",
        KEY,
        json!({ "hostName": "app-node-01" }),
    )
    .await?;
    assert_eq!(st_host, StatusCode::OK, "{host_ans}");
    let host_agent_id = Uuid::parse_str(host_ans["agentId"].as_str().ok_or("no agentId")?)?;
    let host_agent_key = host_ans["agentKey"]
        .as_str()
        .ok_or("no agentKey")?
        .to_string();
    assert!(
        Uuid::parse_str(host_ans["resourceId"].as_str().ok_or("no resourceId")?).is_ok(),
        "resourceId must be a UUID: {host_ans}"
    );

    // 2. 40s silent reconnect takeover: make host agent stale (> 40s) and re-register without previousAgentKey.
    let mut stale_host = ingress
        .state
        .get_resource_ai_agent(host_agent_id)
        .ok_or("host agent missing")?;
    stale_host.last_alive = Some(Utc::now() - ChronoDuration::seconds(45));
    ingress.state.upsert_resource_ai_agent(stale_host);

    let (st_takeover, takeover_ans) = post_with_token(
        "/host-ai-agent-ingest/register",
        KEY,
        json!({ "hostName": "app-node-01" }),
    )
    .await?;
    assert_eq!(st_takeover, StatusCode::OK, "{takeover_ans}");
    assert_eq!(takeover_ans["agentId"], json!(host_agent_id));
    let new_host_key = takeover_ans["agentKey"]
        .as_str()
        .ok_or("no rotated agentKey")?
        .to_string();
    assert_ne!(new_host_key, host_agent_key);

    // 3. `waitSeconds` long-poll: returns `pollAfterSeconds: 0` on timeout, and claims early when a job arrives.
    let (st_lp, _, lp_body) = ingress
        .post(
            "/host-ai-agent-ingest/claim-next-job",
            json!({ "agentId": host_agent_id.to_string(), "agentKey": new_host_key, "waitSeconds": 1 }),
        )
        .await?;
    assert_eq!(st_lp, StatusCode::OK);
    assert_eq!(lp_body, json!({ "job": null, "pollAfterSeconds": 0 }));

    let engine_bg = ingress.engine.clone();
    let proj_bg = ingress.project_id;
    let enq_task = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        engine_bg.enqueue_ai_job(
            proj_bg,
            RunnerJobOrigin::AiInvestigation,
            RunbookStepType::ResourceCommand,
            AiCommandQuotaKind::AiInvestigationResourceCommand,
            "s-lp".to_string(),
            String::new(),
            json!({ "argv": ["uptime"] }),
            None,
            None,
            Some(host_agent_id),
            None,
            Some("app-node-01".to_string()),
            30_000,
            Utc::now(),
        )
    });
    let (st_wake, _, wake_body) = ingress
        .post(
            "/host-ai-agent-ingest/claim-next-job",
            json!({ "agentId": host_agent_id.to_string(), "agentKey": new_host_key, "waitSeconds": 3 }),
        )
        .await?;
    let enqueued_job = enq_task.await??;
    assert_eq!(st_wake, StatusCode::OK);
    assert_eq!(wake_body["job"]["jobId"], json!(enqueued_job.job_id));

    // 4. Job result accepts `"status": "Succeeded"` without requiring `"success": true`.
    let (st_res, _, _) = ingress
        .post(
            &format!("/host-ai-agent-ingest/job/{}/result", enqueued_job.job_id),
            json!({
                "agentId": host_agent_id.to_string(),
                "agentKey": new_host_key,
                "status": "Succeeded",
                "output": "up 10 days",
                "exitCode": 0
            }),
        )
        .await?;
    assert_eq!(st_res, StatusCode::OK);
    let done = ingress
        .engine
        .get_job(enqueued_job.job_id)
        .ok_or("job gone")?;
    assert_eq!(done.status, RunnerJobStatus::Completed);
    assert_eq!(done.result.as_ref().map(|r| r.success), Some(true));
    Ok(())
}
