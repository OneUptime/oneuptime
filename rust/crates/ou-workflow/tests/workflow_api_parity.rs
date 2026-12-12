//! The `/workflow/*` HTTP API answered as Node's workflow service answers: its
//! refusals, its statuses and what it hands the runs it queues. Each test names
//! the Node source it pins.

use axum::{
    body::{Body, Bytes},
    http::{header, HeaderMap, Method, Request, StatusCode},
    Router,
};
use http_body_util::BodyExt as _;
use ou_workflow::{
    build_router, AuthenticatedMember, InMemoryBaseModelStore, InMemoryWorkflowQueue,
    InMemoryWorkflowStore, WorkflowDefinition, WorkflowGraph, WorkflowNode, WorkflowRunAs,
    WorkflowState,
};
use serde_json::{Map, Value};
use std::sync::Arc;
use tower::ServiceExt as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TEST_CLUSTER_KEY: &str = "parity-cluster-key-0123456789";

// Common/Types/Workflow/WorkflowArchive.ts
const ARCHIVED: &str =
    "This workflow is archived, so it does not run. Unarchive it to run it again.";
// Common/Types/Workflow/WorkflowEnabled.ts
const TURNED_OFF: &str = "This workflow is turned off, so its trigger can't start it. Turn it on with the Enabled switch at the top of its Builder, then try again.";

struct Fixture {
    store: Arc<InMemoryWorkflowStore>,
    queue: Arc<InMemoryWorkflowQueue>,
    app: Router,
}

fn fixture() -> Fixture {
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let models = Arc::new(InMemoryBaseModelStore::default());
    let state = Arc::new(WorkflowState::in_memory(
        TEST_CLUSTER_KEY,
        Arc::clone(&store),
        Arc::clone(&queue),
        models,
    ));
    state.register_member_token(
        "tok-runner",
        AuthenticatedMember {
            user_id: "user-1".to_string(),
            project_id: "proj-1".to_string(),
            can_run_workflows: true,
            can_read_logs: true,
        },
    );
    let app = build_router(state);
    Fixture { store, queue, app }
}

fn make_wf(id: &str, trigger_id: &str) -> WorkflowDefinition {
    WorkflowDefinition {
        id: id.to_string(),
        project_id: "proj-1".to_string(),
        name: format!("wf-{id}"),
        is_enabled: true,
        is_archived: false,
        trigger_id: Some(trigger_id.to_string()),
        trigger_arguments: Map::new(),
        webhook_secret_key: Some(format!("sec-{id}")),
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
        run_as: WorkflowRunAs::Default,
        graph: WorkflowGraph {
            nodes: vec![WorkflowNode {
                id: "t1".to_string(),
                component_id: trigger_id.to_string(),
                is_trigger: true,
                arguments: Map::new(),
                title: None,
            }],
            edges: vec![],
        },
    }
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

impl Answer {
    fn json(&self) -> Result<Value, serde_json::Error> {
        serde_json::from_slice(&self.body)
    }

    fn message(&self) -> Result<String, Box<dyn std::error::Error>> {
        Ok(self.json()?["message"]
            .as_str()
            .ok_or("the answer has no message")?
            .to_string())
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

async fn send(app: &Router, request: Request<Body>) -> Result<Answer, Box<dyn std::error::Error>> {
    let response = app.clone().oneshot(request).await?;
    let status = response.status();
    let headers = response.headers().clone();
    let body = response.into_body().collect().await?.to_bytes();
    Ok(Answer {
        status,
        headers,
        body,
    })
}

fn post(uri: &str) -> axum::http::request::Builder {
    Request::builder().method(Method::POST).uri(uri)
}

// Common/Server/Types/Workflow/Components/Webhook.ts initTrigger, and the
// gates of App/FeatureSet/Workflow/Services/QueueWorkflow.ts addWorkflowToQueue.
#[tokio::test]
async fn public_webhook_refuses_with_nodes_sentences() -> TestResult {
    let f = fixture();
    f.store
        .upsert_workflow(make_wf("signed", "huntress-incident-report"));
    let mut archived = make_wf("archived", "webhook");
    archived.is_archived = true;
    f.store.upsert_workflow(archived);
    let mut off = make_wf("off", "webhook");
    off.is_enabled = false;
    f.store.upsert_workflow(off);

    let signed = send(
        &f.app,
        post("/workflow/trigger/sec-signed").body(Body::from("{}"))?,
    )
    .await?;
    assert_eq!(signed.status, StatusCode::BAD_REQUEST);
    assert_eq!(signed.header("content-type"), Some("application/json"));
    assert_eq!(
        signed.message()?,
        "This workflow starts from Huntress, which signs its requests. Send them to the URL its Huntress trigger shows."
    );

    let slack = r#"{"type":"url_verification","challenge":"abc"}"#;
    for (key, sentence) in [("sec-archived", ARCHIVED), ("sec-off", TURNED_OFF)] {
        let uri = format!("/workflow/trigger/{key}");
        let handshake = send(
            &f.app,
            post(&uri)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(slack))?,
        )
        .await?;
        assert_eq!(handshake.status, StatusCode::BAD_REQUEST);
        assert_eq!(handshake.message()?, sentence);

        let run = send(&f.app, post(&uri).body(Body::from(r#"{"a":1}"#))?).await?;
        assert_eq!(run.status, StatusCode::BAD_REQUEST);
        assert_eq!(run.message()?, sentence);
    }

    // A key of spaces is a key Node looks up, and no workflow has.
    let spaces = send(
        &f.app,
        post("/workflow/trigger/%20%20").body(Body::empty())?,
    )
    .await?;
    assert_eq!(spaces.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        spaces.message()?,
        "Workflow not found for the provided secret key."
    );
    // An empty key is no route at all.
    let empty = send(&f.app, post("/workflow/trigger/").body(Body::empty())?).await?;
    assert_eq!(empty.status, StatusCode::NOT_FOUND);

    assert!(f.queue.queued_jobs().is_empty());
    Ok(())
}

// A run's "request-headers" are Node's req.headers (Node's http IncomingMessage):
// a repeated header's values joined with ", " ("; " for cookie), set-cookie as a
// list, only the first of the headers Node holds once, and bytes read as Latin-1.
// The verification handshakes read their headers from the same object
// (Common/Server/Utils/WebhookVerification.ts header()).
#[tokio::test]
async fn webhook_runs_get_the_headers_node_reads() -> TestResult {
    let f = fixture();
    f.store.upsert_workflow(make_wf("wh", "webhook"));

    let request = post("/workflow/trigger/sec-wh")
        .header("x-dup", "a")
        .header("x-dup", "b")
        .header(header::COOKIE, "c1=1")
        .header(header::COOKIE, "c2=2")
        .header(header::SET_COOKIE, "s=1")
        .header(header::USER_AGENT, "first-agent")
        .header(header::USER_AGENT, "second-agent")
        .header("x-latin", axum::http::HeaderValue::from_bytes(b"caf\xe9")?)
        .body(Body::from(r#"{"a":1}"#))?;
    let answer = send(&f.app, request).await?;
    assert_eq!(answer.status, StatusCode::OK);
    let job = f.queue.pop_front().ok_or("no run was queued")?;
    let headers = &job.request.data["request-headers"];
    assert_eq!(headers["x-dup"], Value::from("a, b"));
    assert_eq!(headers["cookie"], Value::from("c1=1; c2=2"));
    assert_eq!(headers["set-cookie"], serde_json::json!(["s=1"]));
    assert_eq!(headers["user-agent"], Value::from("first-agent"));
    assert_eq!(headers["x-latin"], Value::from("caf\u{e9}"));

    // Two challenges are one header to Node, "a1, b2", which is no token: so
    // this GET is no Okta verification, and it starts the workflow.
    let okta = send(
        &f.app,
        Request::builder()
            .method(Method::GET)
            .uri("/workflow/trigger/sec-wh")
            .header("x-okta-verification-challenge", "a1")
            .header("x-okta-verification-challenge", "b2")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(okta.status, StatusCode::OK);
    assert_eq!(okta.json()?, serde_json::json!({ "status": "Scheduled" }));
    let job = f.queue.pop_front().ok_or("the GET queued no run")?;
    assert_eq!(
        job.request.data["request-headers"]["x-okta-verification-challenge"],
        Value::from("a1, b2")
    );
    Ok(())
}

// "request-params" is Express 4's req.query, which qs parses: a repeated name is a
// list of its values (an object of them past qs's arrayLimit of 20), a name with no
// value is "", '+' is a space, and a value that is no percent-encoded UTF-8 is kept
// as it came. (qs 6.17, the one App installs; checked with qs.parse itself.)
//
// Microsoft Graph's validation is recognized as Node's WebhookVerification
// recognizeMicrosoftGraph does: a body the parsers leave empty - `{}` too - and one
// validationToken; a repeated one is a list, and no token.
#[tokio::test]
async fn webhook_reads_its_query_as_express_does() -> TestResult {
    let f = fixture();
    f.store.upsert_workflow(make_wf("wh", "webhook"));

    let mut query = "a=1&a=2&b&%61x=1&c=%ZZ&d=x+y&e=caf%C3%A9&f=%E4&=z&g=1]=2".to_string();
    for i in 0..21 {
        query.push_str(&format!("&h={i}"));
    }
    let answer = send(
        &f.app,
        post(&format!("/workflow/trigger/sec-wh?{query}")).body(Body::from(r#"{"x":1}"#))?,
    )
    .await?;
    assert_eq!(answer.status, StatusCode::OK);
    let job = f.queue.pop_front().ok_or("no run was queued")?;
    let mut h = Map::new();
    for i in 0..21 {
        h.insert(i.to_string(), Value::from(i.to_string()));
    }
    assert_eq!(
        job.request.data["request-params"],
        serde_json::json!({
            "a": ["1", "2"], "b": "", "ax": "1", "c": "%ZZ", "d": "x y",
            "e": "caf\u{e9}", "f": "%E4", "g=1]": "2", "h": h
        })
    );

    // `{}` is a body the parsers leave empty: this is Graph's validation.
    let graph = send(
        &f.app,
        post("/workflow/trigger/sec-wh?validationToken=Validation%3A%20OK")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))?,
    )
    .await?;
    assert_eq!(graph.status, StatusCode::OK);
    assert_eq!(
        graph.header("content-type"),
        Some("text/plain; charset=utf-8")
    );
    assert_eq!(graph.body, Bytes::from("Validation: OK"));
    assert!(f.queue.queued_jobs().is_empty());

    // Two tokens are a list, no token: the request starts the workflow.
    let twice = send(
        &f.app,
        post("/workflow/trigger/sec-wh?validationToken=a&validationToken=b").body(Body::empty())?,
    )
    .await?;
    assert_eq!(twice.json()?, serde_json::json!({ "status": "Scheduled" }));
    let job = f.queue.pop_front().ok_or("no run was queued")?;
    assert_eq!(
        job.request.data["request-params"]["validationToken"],
        serde_json::json!(["a", "b"])
    );
    assert_eq!(job.request.data["request-body"], serde_json::json!({}));

    // WebhookVerification.send answers JSON with its charset.
    let slack = send(
        &f.app,
        post("/workflow/trigger/sec-wh")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                r#"{"type":"url_verification","challenge":"c1"}"#,
            ))?,
    )
    .await?;
    assert_eq!(
        slack.header("content-type"),
        Some("application/json; charset=utf-8")
    );
    assert_eq!(slack.json()?, serde_json::json!({ "challenge": "c1" }));
    Ok(())
}

// "request-body" is the body as Node's parsers leave it for the Webhook trigger
// (StartServer's JSON and form parsers, then WebhookRequestBody for text/plain and
// application/*+json): strict JSON for application/json, a qs-parsed object for a
// form, JSON or else the text for text, and `{}` for any other type. A refused body
// is answered as StartServer's error handler answers it (RequestBodyRefusal).
// Each expectation was taken from body-parser 1.x as express 4.22 ships it.
#[tokio::test]
async fn webhook_reads_its_body_as_nodes_parsers_do() -> TestResult {
    let f = fixture();
    f.store.upsert_workflow(make_wf("wh", "webhook"));
    let many: Vec<String> = (0..150).map(|i| format!("z={i}")).collect();
    let cases: Vec<(Option<&str>, String, Value)> = vec![
        (
            Some("application/json"),
            "\u{feff}{\"a\":1}".into(),
            serde_json::json!({"a": 1}),
        ),
        (
            Some("application/json"),
            String::new(),
            serde_json::json!({}),
        ),
        (
            Some("APPLICATION/JSON; charset=utf-8"),
            "[1]".into(),
            serde_json::json!([1]),
        ),
        (
            Some("application/x-www-form-urlencoded"),
            "a=1&a=2&b=x+y".into(),
            serde_json::json!({"a": ["1", "2"], "b": "x y"}),
        ),
        (
            Some("application/x-www-form-urlencoded"),
            many.join("&"),
            serde_json::json!({"z": (0..150).map(|i| i.to_string()).collect::<Vec<_>>()}),
        ),
        (
            Some("text/plain"),
            "\u{feff}{\"t\":1}".into(),
            serde_json::json!({"t": 1}),
        ),
        (Some("text/plain"), "123".into(), Value::from("123")),
        (Some("text/plain"), " \n ".into(), serde_json::json!({})),
        (
            Some("application/cloudevents+json"),
            "{\"c\":1}".into(),
            serde_json::json!({"c": 1}),
        ),
        (
            Some("application/xml"),
            "<a/>".into(),
            serde_json::json!({}),
        ),
        (None, "{\"n\":1}".into(), serde_json::json!({})),
    ];
    for (content_type, body, expected) in cases {
        let mut request = post("/workflow/trigger/sec-wh");
        if let Some(content_type) = content_type {
            request = request.header(header::CONTENT_TYPE, content_type);
        }
        let answer = send(&f.app, request.body(Body::from(body.clone()))?).await?;
        assert_eq!(answer.status, StatusCode::OK, "{content_type:?} {body:?}");
        let job = f.queue.pop_front().ok_or("no run was queued")?;
        assert_eq!(
            job.request.data["request-body"], expected,
            "{content_type:?} {body:?}"
        );
    }

    let invalid_json = "The request body is not valid JSON, so this did not finish. Check the JSON, and that the Content-Type header names what the body is, then send the request again.";
    for body in ["  ", "\"abc\"", "{bad"] {
        let answer = send(
            &f.app,
            post("/workflow/trigger/sec-wh")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body))?,
        )
        .await?;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{body:?}");
        assert_eq!(answer.json()?, serde_json::json!({ "error": invalid_json }));
    }
    let fields: Vec<String> = (0..1001).map(|i| format!("k{i}=1")).collect();
    let too_many = send(
        &f.app,
        post("/workflow/trigger/sec-wh")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(fields.join("&")))?,
    )
    .await?;
    assert_eq!(too_many.status, StatusCode::PAYLOAD_TOO_LARGE);
    // 1,000 parameters are read.
    let thousand = send(
        &f.app,
        post("/workflow/trigger/sec-wh")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(fields[..1000].join("&")))?,
    )
    .await?;
    assert_eq!(thousand.status, StatusCode::OK);
    let job = f.queue.pop_front().ok_or("no run was queued")?;
    assert_eq!(
        job.request.data["request-body"].as_object().map(Map::len),
        Some(1000)
    );
    assert_eq!(
        too_many.json()?,
        serde_json::json!({ "error": "The form sent has more fields than OneUptime reads in one request, so this did not finish. Send fewer fields at once, or send the body as JSON." })
    );
    assert!(f.queue.queued_jobs().is_empty());
    Ok(())
}
