//! The job lease routes (`/job/:jobId/heartbeat`, `/job/:jobId/result`) of
//! the Runner and AI agent ingresses, against Node's `RunnerIngress.ts`,
//! `KubernetesAiAgentIngress.ts` and `ResourceAiAgentIngress.ts`
//! (packages/App/FeatureSet/Runbook/API).

use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
    Router,
};
use chrono::Utc;
use http_body_util::BodyExt as _;
use ou_runbook::{
    build_router, AiCommandQuotaKind, RegisteredKubernetesAiAgent, RegisteredResourceAiAgent,
    RegisteredRunner, RunbookExecutionEngine, RunbookServerState, RunbookStepType,
    RunnerCapabilitySet, RunnerConnectionStatus, RunnerJobOrigin, RunnerJobStatus,
};
use serde_json::{json, Value};
use std::error::Error;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

const RUNNER_LOST: &str = "Job is no longer owned by this agent (lease expired or job terminated).";
const AGENT_LOST: &str =
    "This job is no longer this agent's (its lease expired or it already ended).";
const NOT_A_JOB_ID: &str = "jobId is not a valid job id.";

struct Agents {
    app: Router,
    state: Arc<RunbookServerState>,
    engine: Arc<RunbookExecutionEngine>,
    project_id: Uuid,
    k8s_agent_id: Uuid,
    resource_agent_id: Uuid,
}

/// One ingress: its routes, a caller's credentials, and how it says a job
/// is no longer the caller's.
struct Caller<'a> {
    prefix: &'a str,
    id: Uuid,
    key: &'a str,
    lost: &'a str,
}

impl Agents {
    fn new() -> Self {
        let (engine, _queue) = RunbookExecutionEngine::in_memory();
        let engine = Arc::new(engine);
        let state = Arc::new(RunbookServerState::new(engine.clone()));
        let project_id = Uuid::new_v4();
        let k8s_agent_id = Uuid::new_v4();
        state.upsert_kubernetes_ai_agent(RegisteredKubernetesAiAgent {
            id: k8s_agent_id,
            project_id,
            cluster_identifier: "eks-prod".to_string(),
            key: ou_runbook::sha256_hex("kk"),
            connection_status: RunnerConnectionStatus::Connected,
            last_alive: None,
            version: None,
        });
        let resource_agent_id = Uuid::new_v4();
        state.upsert_resource_ai_agent(RegisteredResourceAiAgent {
            id: resource_agent_id,
            project_id,
            resource_type: "Host".to_string(),
            resource_identifier: "web-01".to_string(),
            resource_name: "web-01".to_string(),
            key: ou_runbook::sha256_hex("xk"),
            connection_status: RunnerConnectionStatus::Connected,
            last_alive: None,
            version: None,
        });
        Self {
            app: build_router(state.clone()),
            state,
            engine,
            project_id,
            k8s_agent_id,
            resource_agent_id,
        }
    }

    fn runner(&self, key: &str) -> Uuid {
        let id = Uuid::new_v4();
        self.state.upsert_runner(RegisteredRunner {
            id,
            project_id: Some(self.project_id),
            key: key.to_string(),
            is_global_runner: false,
            is_kubernetes_agent: false,
            cluster_identifier: None,
            capabilities: RunnerCapabilitySet::default(),
            version: None,
            host_info: json!({}),
            takes_code_fixes: false,
            connection_status: RunnerConnectionStatus::Connected,
            last_alive: None,
            diagnostic_log_lines: Vec::new(),
        });
        id
    }

    /// A job waiting for `caller`, of the kind its ingress serves.
    fn job_for(&self, caller: &Caller<'_>) -> Result<Uuid, Box<dyn Error>> {
        // A Runner here runs runbook steps; the AI agents run AI commands.
        let (origin, step_type, runner, k8s, resource, cluster, target) =
            if caller.id == self.k8s_agent_id {
                (
                    RunnerJobOrigin::AiInvestigation,
                    RunbookStepType::Kubectl,
                    None,
                    Some(caller.id),
                    None,
                    Some("eks-prod".to_string()),
                    None,
                )
            } else if caller.id == self.resource_agent_id {
                (
                    RunnerJobOrigin::AiInvestigation,
                    RunbookStepType::ResourceCommand,
                    None,
                    None,
                    Some(caller.id),
                    None,
                    Some("web-01".to_string()),
                )
            } else {
                (
                    RunnerJobOrigin::Runbook,
                    RunbookStepType::Bash,
                    Some(caller.id),
                    None,
                    None,
                    None,
                    None,
                )
            };
        let job = self.engine.enqueue_ai_job(
            self.project_id,
            origin,
            step_type,
            AiCommandQuotaKind::AiInvestigationKubectl,
            "s1".to_string(),
            String::new(),
            json!({}),
            runner,
            k8s,
            resource,
            cluster,
            target,
            30_000,
            Utc::now(),
        )?;
        Ok(job.job_id)
    }

    async fn post(
        &self,
        caller: &Caller<'_>,
        path: &str,
        extra: Value,
    ) -> Result<(StatusCode, Value), Box<dyn Error>> {
        let mut body = json!({ "agentId": caller.id.to_string(), "agentKey": caller.key });
        if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
            body.extend(extra.clone());
        }
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("{}{path}", caller.prefix))
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body)?))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, value))
    }
}

fn callers(agents: &Agents, runner_id: Uuid) -> [Caller<'static>; 3] {
    [
        Caller {
            prefix: "/runner-ingest",
            id: runner_id,
            key: "rk",
            lost: RUNNER_LOST,
        },
        Caller {
            prefix: "/kubernetes-ai-agent-ingest",
            id: agents.k8s_agent_id,
            key: "kk",
            lost: AGENT_LOST,
        },
        Caller {
            prefix: "/resource-ai-agent-ingest",
            id: agents.resource_agent_id,
            key: "xk",
            lost: AGENT_LOST,
        },
    ]
}

#[tokio::test]
async fn a_job_the_caller_does_not_hold_is_answered_as_node_answers() -> TestResult {
    let agents = Agents::new();
    let runner_id = agents.runner("rk");
    for caller in callers(&agents, runner_id) {
        for path in ["/job/job-7/heartbeat", "/job/job-7/result"] {
            let (status, body) = agents.post(&caller, path, json!({})).await?;
            assert_eq!(
                (status, body),
                (StatusCode::BAD_REQUEST, json!({ "message": NOT_A_JOB_ID })),
                "{}{path}",
                caller.prefix
            );
        }
        // A job id no job has: told to stop working on it; its result is
        // answered, and not taken.
        let unknown = Uuid::new_v4();
        let (status, body) = agents
            .post(&caller, &format!("/job/{unknown}/heartbeat"), json!({}))
            .await?;
        assert_eq!(
            (status, body),
            (StatusCode::NOT_FOUND, json!({ "message": caller.lost })),
            "{}",
            caller.prefix
        );
        let (status, body) = agents
            .post(
                &caller,
                &format!("/job/{unknown}/result"),
                json!({ "success": true }),
            )
            .await?;
        assert_eq!(
            (status, body),
            (StatusCode::OK, json!({ "accepted": false })),
            "{}",
            caller.prefix
        );
    }

    // A job another Runner holds is not this one's to renew or finish.
    let other = agents.runner("ok");
    let held = agents.job_for(&Caller {
        prefix: "/runner-ingest",
        id: other,
        key: "ok",
        lost: RUNNER_LOST,
    })?;
    let owner = Caller {
        prefix: "/runner-ingest",
        id: other,
        key: "ok",
        lost: RUNNER_LOST,
    };
    let (status, body) = agents.post(&owner, "/claim-next-job", json!({})).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["job"]["jobId"], json!(held));
    let [runner, ..] = callers(&agents, runner_id);
    let (status, body) = agents
        .post(&runner, &format!("/job/{held}/heartbeat"), json!({}))
        .await?;
    assert_eq!(
        (status, body),
        (StatusCode::NOT_FOUND, json!({ "message": RUNNER_LOST }))
    );
    let (status, body) = agents
        .post(
            &runner,
            &format!("/job/{held}/result"),
            json!({ "success": true }),
        )
        .await?;
    assert_eq!(
        (status, body),
        (StatusCode::OK, json!({ "accepted": false }))
    );
    assert!(agents
        .engine
        .get_job(held)
        .is_some_and(|job| job.status == RunnerJobStatus::Claimed && job.result.is_none()));
    Ok(())
}

#[tokio::test]
async fn a_held_job_is_renewed_and_its_result_taken_once() -> TestResult {
    let agents = Agents::new();
    let runner_id = agents.runner("rk");
    for caller in callers(&agents, runner_id) {
        let job = agents.job_for(&caller)?;
        let (status, body) = agents.post(&caller, "/claim-next-job", json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{}", caller.prefix);
        assert_eq!(body["job"]["jobId"], json!(job), "{}", caller.prefix);

        let (status, body) = agents
            .post(&caller, &format!("/job/{job}/heartbeat"), json!({}))
            .await?;
        assert_eq!((status, body), (StatusCode::OK, json!({ "status": "ok" })));
        let (status, body) = agents
            .post(
                &caller,
                &format!("/job/{job}/result"),
                json!({ "success": true, "output": "done", "exitCode": 0 }),
            )
            .await?;
        assert_eq!(
            (status, body),
            (StatusCode::OK, json!({ "accepted": true }))
        );
        let stored = agents.engine.get_job(job).ok_or("job gone")?;
        assert_eq!(stored.status, RunnerJobStatus::Completed);
        assert_eq!(
            stored.result.map(|r| (r.output, r.exit_code)),
            Some(("done".to_string(), Some(0)))
        );

        // It ended: a second result is not taken, and its lease is over.
        let (status, body) = agents
            .post(
                &caller,
                &format!("/job/{job}/result"),
                json!({ "success": false }),
            )
            .await?;
        assert_eq!(
            (status, body),
            (StatusCode::OK, json!({ "accepted": false }))
        );
        let (status, body) = agents
            .post(&caller, &format!("/job/{job}/heartbeat"), json!({}))
            .await?;
        assert_eq!(
            (status, body),
            (StatusCode::NOT_FOUND, json!({ "message": caller.lost })),
            "{}",
            caller.prefix
        );
    }
    Ok(())
}
