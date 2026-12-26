//! What a webhook is sent reaches the steps of its workflow as it was sent, through the queue and
//! the run's row (#16973).

use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Request};
use axum::routing::get;
use axum::Router;
use http_body_util::BodyExt as _;
use ou_jobs::PgJobQueue;
use ou_workflow::{build_router, InMemoryBaseModelStore, PgWorkflowQueue};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tower::ServiceExt as _;

use crate::runs_cut_off::{chain_of, is, work, LONG};
use crate::workflow_api_parity::{state_with, TEST_CLUSTER_KEY};
use crate::workflow_store::{
    built_step, seed_project, seed_workflow, start, write_key, RunRow, Store, SECRET,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The run that a request with `body` starts, of a new workflow of a webhook named `hook` and
/// `steps` after it, once a worker has taken it and it is over well.
async fn run_of(store: &Store, steps: Vec<Value>, body: &str) -> TestResult<RunRow> {
    let project = seed_project(&store.pool).await?;
    let mut nodes = vec![built_step("hook", "webhook", json!({}))];
    nodes.extend(steps);
    let columns = json!({ "graph": chain_of(nodes), "triggerId": "webhook" });
    let workflow = seed_workflow(&store.pool, &project, columns).await?;
    let hash = ou_crypto::legacy_hash_bare(&workflow, SECRET);
    write_key(
        store,
        &workflow,
        ("webhookSecretKey", &workflow),
        Some(&hash),
    )
    .await?;
    let jobs = PgJobQueue::new(store.pool.clone());
    jobs.ensure_schema().await?;
    let api = build_router(state_with(
        TEST_CLUSTER_KEY,
        Arc::new(store.store.clone()),
        Arc::new(PgWorkflowQueue::new(jobs)),
        Arc::new(InMemoryBaseModelStore::default()),
    ));
    let request = Request::post(format!("/workflow/trigger/{workflow}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))?;
    let answer = api.oneshot(request).await?.into_body().collect().await?;
    assert_eq!(
        serde_json::from_slice::<Value>(&answer.to_bytes())?,
        json!({ "status": "Scheduled" })
    );
    let run: String =
        sqlx::query_scalar(r#"SELECT _id::text FROM "WorkflowLog" WHERE "workflowId" = $1::uuid"#)
            .bind(&workflow)
            .fetch_one(&store.pool)
            .await?;
    work(store, "worker", (LONG, LONG)).await?;
    is(store, &run, "Success").await
}

/// Where an address of this machine answers with `json`.
async fn answering(json: &'static str) -> TestResult<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/", listener.local_addr()?);
    let answer = move || async move { ([(header::CONTENT_TYPE, "application/json")], json) };
    let app = Router::new().route("/", get(answer));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(url)
}

/// PostgreSQL holds no null character: a body with one was answered with the database's error,
/// and its run stayed Scheduled. So was the row of a run that found one on its way.
#[tokio::test]
async fn a_null_character_stops_no_run() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let asked = answering(r#"{"b":"p\u0000q"}"#).await?;
    let steps = vec![
        built_step("ask", "api-get", json!({ "url": asked })),
        built_step(
            "script",
            "javascript",
            json!({
                "arguments": r#"{"sent": {{local.components.hook.returnValues.request-body}}, "answered": {{local.components.ask.returnValues.response-body}}}"#,
                "code": "return { sent: args.sent.a.length, answered: args.answered.b.length, made: 'm\\u0000n' };",
            }),
        ),
        built_step(
            "say",
            "log",
            json!({ "value": "{{local.components.script.returnValues.returnValue.made}}" }),
        ),
    ];
    let row = run_of(&store, steps, r#"{"a":"x\u0000y"}"#).await?;
    let returned = |step: usize, value: &str| {
        let path = format!("/steps/{step}/returnValues/{value}");
        row.step_trace.pointer(&path).cloned().unwrap_or_default()
    };
    // Where the row cannot hold it, it holds U+FFFD.
    assert_eq!(returned(0, "request-body"), json!({ "a": "x\u{fffd}y" }));
    assert_eq!(returned(1, "response-body"), json!({ "b": "p\u{fffd}q" }));
    assert_eq!(
        returned(2, "returnValue"),
        json!({ "sent": 3, "answered": 3, "made": "m\u{fffd}n" })
    );
    assert!(row.logs.ends_with("m\u{fffd}n"), "{}", row.logs);
    Ok(())
}
