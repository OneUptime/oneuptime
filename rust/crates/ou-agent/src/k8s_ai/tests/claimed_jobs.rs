//! A claimed job, from the question whether it is still wanted to the delivery of its result.

use super::*;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;

/// What OneUptime answers to a job's heartbeat.
#[derive(Clone, Copy, Debug)]
enum Answer {
    Yes,
    /// To stop, for this reason.
    Stop(&'static str),
    /// The job has ended, or is another agent's.
    NotYours,
    KeyRefused,
    /// None, for as long as the test runs.
    Nothing,
}

/// The server's side of a job.
struct OneUptime {
    client: K8sAiIngestClient,
    results: Arc<Mutex<Vec<Value>>>,
}

impl OneUptime {
    /// One that gives every heartbeat `answer`, and each delivery of a result the next of
    /// `deliveries`, the last of them again and again.
    async fn new(
        answer: Answer,
        deliveries: &'static [StatusCode],
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let results = Arc::new(Mutex::new(Vec::<Value>::new()));
        let taken = Arc::clone(&results);
        let app = Router::new()
            .route(
                "/kubernetes-ai-agent-ingest/job/{id}/heartbeat",
                post(move || async move {
                    match answer {
                        Answer::Yes => Json(json!({"status": "ok"})).into_response(),
                        Answer::Stop(reason) => {
                            Json(json!({"status": "ok", "stop": true, "reason": reason}))
                                .into_response()
                        }
                        Answer::NotYours => {
                            let said = json!({"message": "Job not found or not running."});
                            (StatusCode::NOT_FOUND, Json(said)).into_response()
                        }
                        Answer::KeyRefused => {
                            let said = json!({"message": "Invalid agent key."});
                            (StatusCode::UNAUTHORIZED, Json(said)).into_response()
                        }
                        Answer::Nothing => std::future::pending().await,
                    }
                }),
            )
            .route(
                "/kubernetes-ai-agent-ingest/job/{id}/result",
                post(move |Json(result): Json<Value>| async move {
                    let mut results = taken.lock();
                    let status = deliveries.get(results.len()).or(deliveries.last());
                    results.push(result);
                    let status = status.copied().unwrap_or(StatusCode::OK);
                    (status, Json(json!({"accepted": true})))
                }),
            );
        let url = format!("http://{}", serve(app).await?);
        Ok(Self {
            client: K8sAiIngestClient::new(&url, "key", "1.0", None)?,
            results,
        })
    }

    /// Lets an agent run a job whose kubectl is `script`, and gives back the results it sent.
    /// The script finds its test's directory in `$0`.
    async fn run(
        &self,
        dir: &Path,
        script: &str,
        pace: JobPace,
        is_shutting_down: bool,
    ) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
        let kubectl = dir.join("kubectl");
        write_script(&kubectl, &format!("#!/bin/sh\n{script}\n"))?;
        let job = parse_claimed_k8s_job(&json!({
            "jobId": "j-1",
            "origin": "AiInvestigation",
            "stepType": "Kubectl",
            "payload": {"clusterIdentifier": "prod-k8s", "args": ["get", "pods"]}
        }))
        .ok_or("no job")?;
        let runner = Arc::new(JobRunner {
            client: self.client.clone(),
            agent: test_creds(),
            agent_version: "1.0".to_string(),
            posture: K8sAgentPosture {
                cluster_identifier: "prod-k8s".to_string(),
                in_cluster: true,
                allow_writes: false,
                allow_node_operations: false,
                write_namespaces: Vec::new(),
                pod_namespace: None,
                kubectl_version: None,
                agent_chart_version: None,
                ai_settings: UNTOLD,
            },
            pace,
            agent_heartbeat_every: Duration::from_secs(60),
        });
        let executor = executor_in(dir, &kubectl)?;
        runner.run(&executor, &job, is_shutting_down).await;
        Ok(self.results.lock().clone())
    }
}

fn pace() -> JobPace {
    JobPace {
        lease: Duration::from_secs(60),
        renew_every: Duration::from_millis(20),
        start_answer_within: Duration::from_millis(100),
        first_result_pause: Duration::from_millis(5),
    }
}

#[tokio::test]
async fn a_command_that_may_not_start_any_more_is_reported_as_not_run() -> TestResult {
    let not_ours = "The Kubernetes AI agent did not run this command: when it was about to start, OneUptime answered that the job is no longer this agent's (its lease lapsed, or it already ended).";
    for (answer, is_shutting_down, why) in [
        (
            Answer::Stop(" Enable AI is off for this project. "),
            false,
            "The Kubernetes AI agent did not run this command: when it was about to start, OneUptime said to stop: Enable AI is off for this project.",
        ),
        (
            Answer::Stop(""),
            false,
            "The Kubernetes AI agent did not run this command: when it was about to start, OneUptime said to stop: OneUptime said to stop this command.",
        ),
        (Answer::NotYours, false, not_ours),
        (Answer::KeyRefused, false, not_ours),
        (
            Answer::Yes,
            true,
            "The Kubernetes AI agent did not run this command: it was shutting down (a restart or a chart upgrade). Try again in a minute.",
        ),
    ] {
        let dir = tempdir()?;
        let server = OneUptime::new(answer, &[]).await?;
        let pace = JobPace {
            // Every one of these answers comes, however slow the machine is.
            start_answer_within: Duration::from_secs(60),
            ..pace()
        };
        let told = server
            .run(dir.path(), "touch \"$(dirname \"$0\")/ran\"", pace, is_shutting_down)
            .await?;
        assert_eq!(
            told,
            [json!({
                "agentId": "a1",
                "agentKey": "k1",
                "success": false,
                "output": "",
                "errorMessage": why,
            })],
            "{answer:?}"
        );
        assert!(!dir.path().join("ran").exists(), "{answer:?}");
    }
    Ok(())
}

/// Every request of the client waits a minute for its answer: neither the start of a command nor
/// the delivery of its result does.
#[tokio::test]
async fn no_answer_to_a_heartbeat_holds_up_neither_the_command_nor_its_result() -> TestResult {
    let dir = tempdir()?;
    let server = OneUptime::new(Answer::Nothing, &[]).await?;
    let running = server.run(dir.path(), "sleep 0.2; echo web-1 Running", pace(), false);
    let told = tokio::time::timeout(Duration::from_secs(40), running).await??;
    let [result] = told.as_slice() else {
        return Err(format!("not one result: {told:?}").into());
    };
    assert_eq!(result["success"], true);
    assert_eq!(result["output"], "[stdout]\nweb-1 Running\n");
    Ok(())
}

#[tokio::test]
async fn a_result_is_sent_again_for_as_long_as_the_job_is_the_agents() -> TestResult {
    const AWAY: StatusCode = StatusCode::SERVICE_UNAVAILABLE;
    const TAKEN: StatusCode = StatusCode::OK;
    const NOT_TAKEN: StatusCode = StatusCode::BAD_REQUEST;
    let one_second = JobPace {
        lease: Duration::from_secs(1),
        ..pace()
    };
    let longer_than_that = "sleep 1.5; echo ok";
    for (answer, deliveries, pace, kubectl, times) in [
        (Answer::Yes, &[AWAY, AWAY, TAKEN][..], pace(), "echo ok", 3),
        (Answer::Yes, &[NOT_TAKEN][..], pace(), "echo ok", 1),
        // Six times at most.
        (Answer::Yes, &[AWAY][..], pace(), "echo ok", 6),
        (Answer::NotYours, &[AWAY][..], pace(), "echo ok", 1),
        // While kubectl runs the heartbeats keep the job, and without their answers it goes.
        (
            Answer::Yes,
            &[AWAY, TAKEN][..],
            one_second,
            longer_than_that,
            2,
        ),
        (
            Answer::Nothing,
            &[AWAY][..],
            one_second,
            longer_than_that,
            1,
        ),
    ] {
        let dir = tempdir()?;
        let server = OneUptime::new(answer, deliveries).await?;
        let told = server.run(dir.path(), kubectl, pace, false).await?;
        assert_eq!(told.len(), times, "{answer:?} {deliveries:?} {kubectl}");
        assert!(told.iter().all(|result| *result == told[0]));
    }
    Ok(())
}
