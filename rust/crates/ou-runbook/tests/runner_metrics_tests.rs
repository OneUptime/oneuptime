//! The Runner's HTTP port, against Node's `packages/Runner/API/Metrics.ts`:
//! the queue size KEDA scales the code-fix lane by.

use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use http_body_util::BodyExt as _;
use ou_runbook::{
    build_metrics_router, CodeFixBackendClient, RunnerCapabilitySet, RunnerMetricsState,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::net::TcpListener;
use tower::ServiceExt as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

type Answers = Arc<(Vec<(StatusCode, Value)>, Mutex<usize>)>;

/// A OneUptime stand-in whose pending-task count answers are `answers` in
/// turn, the last one repeating; it counts the times it is asked.
async fn oneuptime(
    answers: Vec<(StatusCode, Value)>,
) -> Result<(String, Answers), Box<dyn std::error::Error>> {
    let state: Answers = Arc::new((answers, Mutex::new(0)));
    let app = Router::new()
        .route(
            "/api/ai-agent-task/get-pending-task-count",
            post(|State(state): State<Answers>| async move {
                let mut asked = state.1.lock();
                let answer = state.0.get(*asked).or(state.0.last()).cloned();
                *asked += 1;
                let (status, body) = answer.unwrap_or((StatusCode::OK, json!({})));
                (status, Json(body))
            }),
        )
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok((format!("http://{address}"), state))
}

async fn get(
    router: &Router,
    path: &str,
) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
    let response = router
        .clone()
        .oneshot(Request::get(path).body(Body::empty())?)
        .await?;
    let status = response.status();
    let body = response.into_body().collect().await?.to_bytes();
    Ok((status, String::from_utf8(body.to_vec())?))
}

async fn queue_size(router: &Router) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let (status, body) = get(router, "/metrics/queue-size").await?;
    Ok((status, serde_json::from_str(&body)?))
}

const TAKES_CODE_FIXES: RunnerCapabilitySet = RunnerCapabilitySet {
    can_run_runbooks: true,
    can_run_code_fix_tasks: true,
    can_run_ai_commands: false,
};

#[tokio::test]
async fn a_queue_size_oneuptime_does_not_give_is_an_error_and_nothing_is_kept() -> TestResult {
    let (base, asked) = oneuptime(vec![
        (StatusCode::SERVICE_UNAVAILABLE, json!({"error": "down"})),
        (StatusCode::SERVICE_UNAVAILABLE, json!({"error": "down"})),
        (StatusCode::OK, json!({"count": 7})),
    ])
    .await?;
    let state = Arc::new(RunnerMetricsState::new(
        TAKES_CODE_FIXES,
        Some(CodeFixBackendClient::new(&base, "agent", "key")?),
    ));
    let router = build_metrics_router(state.clone());

    // Node hands the failure to Express (`next(err)`): an error, not 0.
    let (status, body) = queue_size(&router).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|error| error.contains("503")),
        "{body}"
    );
    // The Prometheus page leaves the count out instead of reporting 0.
    let (status, page) = get(&router, "/metrics").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("oneuptime_runner_active_jobs 0"), "{page}");
    assert!(
        !page.contains("oneuptime_runner_code_fix_queue_size"),
        "{page}"
    );

    // Nothing was kept: the next request asks again, and that count is
    // kept for 10 seconds.
    assert_eq!(
        queue_size(&router).await?,
        (StatusCode::OK, json!({"queueSize": 7}))
    );
    assert_eq!(
        queue_size(&router).await?,
        (StatusCode::OK, json!({"queueSize": 7}))
    );
    let (_, page) = get(&router, "/metrics").await?;
    assert!(
        page.contains("oneuptime_runner_code_fix_queue_size 7"),
        "{page}"
    );
    assert_eq!(*asked.1.lock(), 3);

    // A Runner that takes no code fixes answers 0 without asking, and
    // forgets the count it kept.
    *state.capabilities.write() = RunnerCapabilitySet {
        can_run_code_fix_tasks: false,
        ..TAKES_CODE_FIXES
    };
    assert_eq!(
        queue_size(&router).await?,
        (StatusCode::OK, json!({"queueSize": 0}))
    );
    *state.capabilities.write() = TAKES_CODE_FIXES;
    assert_eq!(
        queue_size(&router).await?,
        (StatusCode::OK, json!({"queueSize": 7}))
    );
    assert_eq!(*asked.1.lock(), 4);
    Ok(())
}

#[tokio::test]
async fn requests_that_arrive_together_share_one_question_to_oneuptime() -> TestResult {
    let (base, asked) = oneuptime(vec![(StatusCode::OK, json!({"count": "4"}))]).await?;
    let router = build_metrics_router(Arc::new(RunnerMetricsState::new(
        TAKES_CODE_FIXES,
        Some(CodeFixBackendClient::new(&base, "agent", "key")?),
    )));
    let (first, second, third) = tokio::join!(
        queue_size(&router),
        queue_size(&router),
        queue_size(&router)
    );
    for answer in [first?, second?, third?] {
        assert_eq!(answer, (StatusCode::OK, json!({"queueSize": 4})));
    }
    assert_eq!(*asked.1.lock(), 1);
    Ok(())
}

#[tokio::test]
async fn a_runner_with_no_code_fix_client_reports_an_empty_queue() -> TestResult {
    let router = build_metrics_router(Arc::new(RunnerMetricsState::new(TAKES_CODE_FIXES, None)));
    assert_eq!(
        queue_size(&router).await?,
        (StatusCode::OK, json!({"queueSize": 0}))
    );
    Ok(())
}
