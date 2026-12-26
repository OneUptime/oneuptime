//! The `/workflow/*` HTTP API answered as Node's workflow service answers: its
//! refusals, its statuses and what it hands the runs it queues. Each test names
//! the Node source it pins.

use axum::{
    body::{Body, Bytes},
    http::{header, HeaderMap, Method, Request, StatusCode},
    Router,
};
use http_body_util::BodyExt as _;
use ou_config::js_json::{self, JsObject, JsValue};
use ou_http_kit::{encode_cluster_key_header_value, CLUSTER_KEY_HEADER};
use ou_security::{
    ClientIpResolver, ClusterKeyAuthorization, InMemoryRateLimitStore, WrongClusterKeyLimit,
};
use ou_workflow::WorkflowStore as _;
use ou_workflow::{
    build_router, AuthenticatedMember, HuntressDeliveryStore, InMemoryBaseModelStore,
    InMemoryWorkflowQueue, InMemoryWorkflowStore, WorkflowDefinition, WorkflowGraph, WorkflowNode,
    WorkflowRunAs, WorkflowState,
};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use tower::ServiceExt as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

pub(crate) const TEST_CLUSTER_KEY: &str = "parity-cluster-key-0123456789";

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
            can_edit_workflows: true,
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

fn cluster_key() -> Result<String, Box<dyn std::error::Error>> {
    Ok(encode_cluster_key_header_value(TEST_CLUSTER_KEY)?)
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

// "request-params" is Express 4's req.query, which qs parses: brackets in a name nest, a
// repeated name is a list of its values, a name with no value is "", '+' is a space, and a
// value that is no percent-encoded UTF-8 is kept as it came. (Checked with Express 4.22.3 and
// qs 6.17 themselves; ou-security's table of qs has the limits.)
//
// Microsoft Graph's validation is recognized as Node's WebhookVerification
// recognizeMicrosoftGraph does: a body the parsers leave empty - `{}` too - and one
// validationToken; a repeated one is a list, and no token.
#[tokio::test]
async fn webhook_reads_its_query_as_express_does() -> TestResult {
    let f = fixture();
    f.store.upsert_workflow(make_wf("wh", "webhook"));

    let mut query = "a=1&a=2&b&%61x=1&c=%ZZ&d=x+y&e=caf%C3%A9&f=%E4&=z&g=1]=2".to_string();
    for i in 0..23 {
        query.push_str(&format!("&h={i}"));
    }
    let answer = send(
        &f.app,
        post(&format!("/workflow/trigger/sec-wh?{query}")).body(Body::from(r#"{"x":1}"#))?,
    )
    .await?;
    assert_eq!(answer.status, StatusCode::OK);
    let job = f.queue.pop_front().ok_or("no run was queued")?;
    let h: Vec<String> = (0..23).map(|i| i.to_string()).collect();
    assert_eq!(
        job.request.data["request-params"],
        serde_json::json!({
            "a": ["1", "2"], "b": "", "ax": "1", "c": "%ZZ", "d": "x y",
            "e": "caf\u{e9}", "f": "%E4", "g=1]": "2", "h": h
        })
    );

    // What a page's script, PHP and many monitoring tools write; no name reaches a prototype.
    for (query, read) in [
        (
            "filter[state]=open&ids[]=1&ids[]=2",
            json!({ "filter": { "state": "open" }, "ids": ["1", "2"] }),
        ),
        (
            "a[b][c]=1&a[__proto__][d]=2&__proto__[x]=1&constructor=3&toString[a]=4",
            json!({ "a": { "b": { "c": "1" } }, "constructor": "3", "toString": { "a": "4" } }),
        ),
    ] {
        let uri = format!("/workflow/trigger/sec-wh?{query}");
        let answer = send(&f.app, post(&uri).body(Body::empty())?).await?;
        assert_eq!(answer.status, StatusCode::OK, "{query}");
        let job = f.queue.pop_front().ok_or("no run was queued")?;
        assert_eq!(job.request.data["request-params"], read, "{query}");
    }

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
            Some("application/x-www-form-urlencoded"),
            "alert[name]=CPU&alert[tags][]=a&alert[tags][]=b&items[0][id]=1&items[1][id]=2&x=1"
                .into(),
            json!({
                "alert": { "name": "CPU", "tags": ["a", "b"] },
                "items": [{ "id": "1" }, { "id": "2" }],
                "x": "1"
            }),
        ),
        (
            Some("application/x-www-form-urlencoded"),
            "a[b][c]=1&a[__proto__][d]=2&__proto__[x]=1".into(),
            json!({ "a": { "b": { "c": "1" } } }),
        ),
        // JavaScript reads all three; half of a surrogate pair is no text here.
        (
            Some("application/json"),
            r#"{"a":"x\u0000y","b":"\ud800x","c":1e400}"#.into(),
            json!({ "a": "x\u{0}y", "b": "\u{fffd}x", "c": null }),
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

    // Text is read in the character set it names. A form in another one is refused, not changed.
    let latin = |content_type: &str, body: &'static [u8]| {
        post("/workflow/trigger/sec-wh")
            .header(header::CONTENT_TYPE, content_type)
            .body(Body::from(body))
    };
    let text = latin("text/plain; charset=iso-8859-1", b"caf\xe9")?;
    assert_eq!(send(&f.app, text).await?.status, StatusCode::OK);
    let job = f.queue.pop_front().ok_or("no run was queued")?;
    assert_eq!(job.request.data["request-body"], Value::from("caf\u{e9}"));
    let form = "application/x-www-form-urlencoded; charset=iso-8859-1";
    let refused = send(&f.app, latin(form, b"a=caf%E9")?).await?;
    assert_eq!(refused.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(
        refused.json()?,
        json!({ "error": ou_security::request_body::BodyRefusal::CharacterSet.to_string() })
    );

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
        job.request.data["request-body"]
            .as_object()
            .map(JsObject::len),
        Some(1000)
    );
    assert_eq!(
        too_many.json()?,
        serde_json::json!({ "error": "The form sent has more fields than OneUptime reads in one request, so this did not finish. Send fewer fields at once, or send the body as JSON." })
    );
    assert!(f.queue.queued_jobs().is_empty());
    Ok(())
}

const HUNTRESS_KEY: [u8; 31] = [
    0xd7, 0x14, 0x27, 0xa0, 0xae, 0xb3, 0xfe, 0xe9, 0x23, 0x2f, 0x8a, 0xf2, 0x21, 0x1f, 0x9e, 0xe4,
    0x91, 0xc5, 0xb1, 0x0b, 0xec, 0xb5, 0x56, 0x3b, 0xfc, 0x1e, 0x6f, 0x93, 0x42, 0x7e, 0xcb,
];

fn huntress_secret() -> String {
    use base64::Engine as _;
    format!(
        "whsec_{}",
        base64::engine::general_purpose::STANDARD.encode(HUNTRESS_KEY)
    )
}

fn svix_signature(
    id: &str,
    timestamp: &str,
    body: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    use base64::Engine as _;
    use hmac::Mac as _;
    let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(&HUNTRESS_KEY)?;
    mac.update(format!("{id}.{timestamp}.{body}").as_bytes());
    Ok(format!(
        "v1,{}",
        base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes())
    ))
}

fn huntress_workflow(id: &str) -> WorkflowDefinition {
    let mut wf = make_wf(id, "huntress-incident-report");
    wf.webhook_signing_secret = Some(huntress_secret());
    wf
}

// Common/Server/Utils/Webhook/StandardWebhookSignature.ts verify, as
// HuntressWebhookHandler.handle calls it: svix-* headers first, the timestamp
// as sent, Buffer.from's lenient base64 for the secret, Node's sentences, and
// no other scheme - a request signed only with x-huntress-signature (no id, no
// timestamp: it can be replayed for ever) is refused.
#[tokio::test]
async fn huntress_requests_are_verified_as_node_verifies_them() -> TestResult {
    let f = fixture();
    f.store.upsert_workflow(huntress_workflow("h"));
    let mut unpadded = huntress_workflow("h-unpadded");
    unpadded.webhook_signing_secret = Some(huntress_secret().trim_end_matches('=').to_string());
    f.store.upsert_workflow(unpadded);
    let mut short = huntress_workflow("h-short");
    short.webhook_signing_secret = Some("whsec_c2hvcnQ=".to_string());
    f.store.upsert_workflow(short);

    let body = r#"{"event_type":"incident_report.created","id":7}"#;
    let now = chrono::Utc::now().timestamp().to_string();
    let signed = svix_signature("msg_1", &now, body)?;
    let huntress = |uri: &str| post(uri).header(header::CONTENT_TYPE, "application/json");

    // svix-id is read before webhook-id.
    let svix_first = send(
        &f.app,
        huntress("/workflow/huntress/sec-h")
            .header("svix-id", "msg_1")
            .header("webhook-id", "msg_other")
            .header("svix-timestamp", now.as_str())
            .header("svix-signature", signed.as_str())
            .body(Body::from(body))?,
    )
    .await?;
    assert_eq!(svix_first.status, StatusCode::OK);
    assert_eq!(
        f.queue
            .pop_front()
            .map(|job| job.request.data["report-id"].clone()),
        Some("7".into())
    );

    // The timestamp is signed as it was sent, leading zero and all.
    let zero_led = format!("0{now}");
    let answer = send(
        &f.app,
        huntress("/workflow/huntress/sec-h-unpadded")
            .header("webhook-id", "msg_2")
            .header("webhook-timestamp", zero_led.as_str())
            .header(
                "webhook-signature",
                svix_signature("msg_2", &zero_led, body)?,
            )
            .body(Body::from(body))?,
    )
    .await?;
    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.json());
    assert!(f.queue.pop_front().is_some());

    type Refusal<'a> = (&'a str, Vec<(&'a str, String)>, &'a str);
    let refusals: Vec<Refusal> = vec![
        (
            "/workflow/huntress/sec-h",
            vec![("x-huntress-signature", ou_http_kit::sign_oneuptime_webhook(&huntress_secret(), body.as_bytes()))],
            "The request has no webhook signature. Its svix-id, svix-timestamp and svix-signature headers are missing.",
        ),
        (
            "/workflow/huntress/sec-h",
            vec![("svix-id", "msg_3".into()), ("svix-timestamp", format!("+{now}")), ("svix-signature", signed.clone())],
            "The request's signature timestamp is not a number of seconds.",
        ),
        (
            "/workflow/huntress/sec-h",
            vec![("svix-id", "msg_3".into()), ("svix-timestamp", "1".repeat(16)), ("svix-signature", signed.clone())],
            "The request's signature timestamp is not a number of seconds.",
        ),
        (
            "/workflow/huntress/sec-h",
            vec![("svix-id", "msg_3".into()), ("svix-timestamp", "1000".into()), ("svix-signature", signed.clone())],
            "The request was signed more than five minutes from now. Check that this server's clock is right; a replayed request is refused this way too.",
        ),
        (
            "/workflow/huntress/sec-h-short",
            vec![("svix-id", "msg_1".into()), ("svix-timestamp", now.clone()), ("svix-signature", signed.clone())],
            "The saved signing secret is not a valid webhook secret.",
        ),
        (
            "/workflow/huntress/sec-h",
            vec![("svix-id", "msg_3".into()), ("svix-timestamp", now.clone()), ("svix-signature", format!("v2,x {signed}x v1"))],
            "The request's signature does not match the signing secret. Copy the endpoint's signing secret from Huntress again.",
        ),
    ];
    for (uri, headers, sentence) in refusals {
        let mut request = huntress(uri);
        for (name, value) in &headers {
            request = request.header(*name, value.as_str());
        }
        let answer = send(&f.app, request.body(Body::from(body))?).await?;
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{headers:?}");
        assert_eq!(answer.message()?, sentence, "{headers:?}");
    }
    assert!(f.queue.queued_jobs().is_empty());
    Ok(())
}

// Common/Server/Utils/Huntress/HuntressWebhookHandler.ts handle: its addresses
// (/workflow/huntress/<key>, and /api/huntress/webhook/<key> for the old
// connections), the key trimmed, a body only for application/json - the raw
// body is what StartServer's JSON parser keeps, after refusing JSON that does
// not parse - and Node's sentences for every answer.
#[tokio::test]
async fn huntress_requests_are_answered_as_node_answers_them() -> TestResult {
    let f = fixture();
    f.store.upsert_workflow(huntress_workflow("h"));
    let mut no_secret = huntress_workflow("h-nosecret");
    no_secret.webhook_signing_secret = Some(String::new());
    f.store.upsert_workflow(no_secret);
    let mut off = huntress_workflow("h-off");
    off.is_enabled = false;
    f.store.upsert_workflow(off);

    let body = r#"{"event_type":"incident_report.created","id":8}"#;
    let now = chrono::Utc::now().timestamp().to_string();
    let signed =
        |uri: &str, id: &str, body: &str| -> Result<Request<Body>, Box<dyn std::error::Error>> {
            Ok(post(uri)
                .header(header::CONTENT_TYPE, "application/json")
                .header("svix-id", id)
                .header("svix-timestamp", now.as_str())
                .header("svix-signature", svix_signature(id, &now, body)?)
                .body(Body::from(body.to_string()))?)
        };

    // The key is trimmed; the old address answers as the trigger's own does.
    let first = send(
        &f.app,
        signed("/workflow/huntress/%20sec-h%20", "m1", body)?,
    )
    .await?;
    assert_eq!(first.status, StatusCode::OK);
    assert_eq!(
        first.json()?,
        serde_json::json!({ "received": true, "event": "created", "reportId": "8", "status": "Scheduled" })
    );
    assert!(f.queue.pop_front().is_some());
    let again = send(&f.app, signed("/api/huntress/webhook/sec-h", "m1", body)?).await?;
    assert_eq!(again.status, StatusCode::OK);
    assert_eq!(
        again.json()?,
        serde_json::json!({
            "received": true,
            "event": "created",
            "reportId": "8",
            "duplicate": true,
            "message": "Received before. This event already started the workflow, so it starts nothing more."
        })
    );
    assert!(f.queue.queued_jobs().is_empty());

    let no_workflow = "No Huntress workflow has this address.";
    let cases: Vec<(Request<Body>, StatusCode, &str)> = vec![
        // Not an address Node has.
        (signed("/workflow/huntress-webhook/sec-h", "m2", body)?, StatusCode::NOT_FOUND, ""),
        (signed("/workflow/huntress/%20", "m2", body)?, StatusCode::NOT_FOUND, no_workflow),
        (signed(&format!("/workflow/huntress/{}", "k".repeat(501)), "m2", body)?, StatusCode::NOT_FOUND, no_workflow),
        (
            signed("/workflow/huntress/sec-h-nosecret", "m2", body)?,
            StatusCode::UNAUTHORIZED,
            "A request arrived but was refused, because no signing secret is saved for this workflow yet. In Huntress, open the endpoint's menu (\u{22ef}), choose View Signing Secret, and save it in the workflow's Huntress trigger. Huntress sends the refused request again.",
        ),
        (
            post("/workflow/huntress/sec-h").header(header::CONTENT_TYPE, "text/plain").body(Body::from(body))?,
            StatusCode::BAD_REQUEST,
            "The request has no JSON body. Huntress sends every event as JSON.",
        ),
        (
            signed("/workflow/huntress/sec-h", "m2", "")?,
            StatusCode::BAD_REQUEST,
            "The request has no JSON body. Huntress sends every event as JSON.",
        ),
        (
            signed("/workflow/huntress/sec-h", "m2", "\u{feff}{\"a\":1}")?,
            StatusCode::BAD_REQUEST,
            "The request body is not valid JSON.",
        ),
        (
            signed("/workflow/huntress/sec-h-off", "m2", body)?,
            StatusCode::SERVICE_UNAVAILABLE,
            "A request arrived while this workflow is off, so it started nothing. Turn the workflow on: Huntress sends the request again.",
        ),
    ];
    for (request, status, sentence) in cases {
        let uri = request.uri().to_string();
        let answer = send(&f.app, request).await?;
        assert_eq!(answer.status, status, "{uri}");
        if !sentence.is_empty() {
            assert_eq!(answer.message()?, sentence, "{uri}");
        }
    }

    // JSON that does not parse is refused by StartServer's parser, before the
    // handler looks for the workflow.
    let invalid = send(
        &f.app,
        post("/workflow/huntress/no-such-key")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{bad"))?,
    )
    .await?;
    assert_eq!(invalid.status, StatusCode::BAD_REQUEST);
    assert!(invalid.json()?["error"]
        .as_str()
        .is_some_and(|e| e.starts_with("The request body is not valid JSON, so")));

    // Larger than any Huntress event: refused by the handler, under the App's 50 MB.
    let large = format!("[\"{}\"]", "x".repeat(5 * 1024 * 1024));
    let too_large = send(&f.app, signed("/workflow/huntress/sec-h", "m3", &large)?).await?;
    assert_eq!(too_large.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        too_large.message()?,
        "The request body is larger than any Huntress event, so it was refused."
    );
    assert!(f.queue.queued_jobs().is_empty());
    Ok(())
}

/// A queue that fails each enqueue with the next of `failures`, then takes jobs.
#[derive(Debug, Default)]
struct ScriptedQueue {
    failures: parking_lot::Mutex<Vec<ou_workflow::WorkflowError>>,
    jobs: parking_lot::Mutex<Vec<ou_workflow::QueuedWorkflowJob>>,
}

#[async_trait::async_trait]
impl ou_workflow::WorkflowQueue for ScriptedQueue {
    async fn enqueue(
        &self,
        job: ou_workflow::QueuedWorkflowJob,
    ) -> Result<(), ou_workflow::WorkflowError> {
        if let Some(error) = self.failures.lock().pop() {
            return Err(error);
        }
        self.jobs.lock().push(job);
        Ok(())
    }
}

pub(crate) fn state_with(
    cluster_key: &str,
    store: Arc<dyn ou_workflow::WorkflowStore>,
    queue: Arc<dyn ou_workflow::WorkflowQueue>,
    models: Arc<dyn ou_workflow::BaseModelStore>,
) -> Arc<WorkflowState> {
    let deliveries = Arc::new(ou_cache::LocalCacheBackend::new(1));
    state_with_deliveries(cluster_key, store, queue, models, deliveries)
}

/// [`state_with`], remembering Huntress deliveries in `huntress_deliveries`.
fn state_with_deliveries(
    cluster_key: &str,
    store: Arc<dyn ou_workflow::WorkflowStore>,
    queue: Arc<dyn ou_workflow::WorkflowQueue>,
    models: Arc<dyn ou_workflow::BaseModelStore>,
    huntress_deliveries: Arc<dyn HuntressDeliveryStore>,
) -> Arc<WorkflowState> {
    let engine = ou_workflow::WorkflowEngine::in_memory(Arc::clone(&store), Arc::clone(&queue));
    Arc::new(WorkflowState {
        cluster_key: cluster_key.to_string(),
        server_products: None,
        store,
        queue,
        model_store: models,
        engine: Arc::new(engine),
        schedule_reconciler: parking_lot::Mutex::new(Default::default()),
        huntress_deliveries,
        member_tokens: parking_lot::Mutex::new(Default::default()),
        auth_resolver: None,
        cluster_key_authorization: None,
    })
}

// HuntressWebhookHandler.handle: a delivery whose run could not be queued is
// forgotten (forgetDelivery), so Huntress's next try starts the run; and the
// answer is the refusal's own sentence for a BadDataException, else
// HUNTRESS_NOT_STARTED_MESSAGE.
#[tokio::test]
async fn a_huntress_delivery_that_was_not_queued_is_forgotten() -> TestResult {
    let store = Arc::new(InMemoryWorkflowStore::default());
    store.upsert_workflow(huntress_workflow("h"));
    let queue = Arc::new(ScriptedQueue::default());
    queue.failures.lock().extend([
        ou_workflow::WorkflowError::Internal("connection refused".to_string()),
        ou_workflow::WorkflowError::BadData("Workflow not found".to_string()),
    ]);
    let app = build_router(state_with(
        TEST_CLUSTER_KEY,
        store,
        Arc::clone(&queue) as Arc<dyn ou_workflow::WorkflowQueue>,
        Arc::new(InMemoryBaseModelStore::default()),
    ));

    let body = r#"{"event_type":"incident_report.created","id":9}"#;
    let now = chrono::Utc::now().timestamp().to_string();
    let delivery = || -> Result<Request<Body>, Box<dyn std::error::Error>> {
        Ok(post("/workflow/huntress/sec-h")
            .header(header::CONTENT_TYPE, "application/json")
            .header("svix-id", "msg_retry")
            .header("svix-timestamp", now.as_str())
            .header("svix-signature", svix_signature("msg_retry", &now, body)?)
            .body(Body::from(body))?)
    };

    let bad_data = send(&app, delivery()?).await?;
    assert_eq!(bad_data.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(bad_data.message()?, "Workflow not found");
    let internal = send(&app, delivery()?).await?;
    assert_eq!(internal.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        internal.message()?,
        "The workflow could not be started. Huntress sends the event again."
    );
    let retried = send(&app, delivery()?).await?;
    assert_eq!(retried.status, StatusCode::OK);
    assert_eq!(retried.json()?["status"], Value::from("Scheduled"));
    assert_eq!(queue.jobs.lock().len(), 1);
    Ok(())
}

/// One event Node's Huntress handler was sent, and what it answered.
struct HuntressVector {
    name: &'static str,
    body: &'static str,
    /// The trigger's settings (`triggerArguments`), as JSON.
    settings: &'static str,
    enabled: bool,
    status: u16,
    answer: &'static str,
    /// What the run started with.
    values: Option<&'static str>,
    /// The answer to the same delivery sent again.
    again: Option<&'static str>,
}

/// `text` with each `{c*N}` in it written out as N of c.
fn expand(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('{') {
        let run = rest[start + 1..].split_once('}').and_then(|(inner, _)| {
            let (character, count) = inner.split_once('*')?;
            let mut characters = character.chars();
            let character = characters.next().filter(|_| characters.next().is_none())?;
            Some((character, count.parse::<usize>().ok()?, inner.len()))
        });
        match run {
            Some((character, count, length)) => {
                out.push_str(&rest[..start]);
                out.extend(std::iter::repeat_n(character, count));
                rest = &rest[start + length + 2..];
            }
            None => {
                out.push_str(&rest[..=start]);
                rest = &rest[start + 1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// `body` signed now with the Huntress workflow's secret, sent as delivery `id` to the
/// address of the workflow `h`.
fn huntress_delivery(id: &str, body: &str) -> Result<Request<Body>, Box<dyn std::error::Error>> {
    let now = chrono::Utc::now().timestamp().to_string();
    Ok(post("/workflow/huntress/sec-h")
        .header(header::CONTENT_TYPE, "application/json")
        .header("svix-id", id)
        .header("svix-timestamp", now.as_str())
        .header("svix-signature", svix_signature(id, &now, body)?)
        .body(Body::from(body.to_string()))?)
}

/// The values a run started with, its received-at checked to be when the request was
/// handled and written as Node's.
fn delivered_values(
    job: &ou_workflow::QueuedWorkflowJob,
) -> Result<Value, Box<dyn std::error::Error>> {
    let mut values = Value::from(job.request.data.clone());
    let received_at = values["received-at"].as_str().ok_or("no received-at")?;
    let at = chrono::DateTime::parse_from_rfc3339(received_at)?;
    // `toISOString()`: milliseconds, and Z.
    assert_eq!(
        at.to_utc()
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        received_at
    );
    assert!((chrono::Utc::now() - at.to_utc()).num_seconds().abs() < 60);
    values["received-at"] = NODE_HUNTRESS_RECEIVED_AT.into();
    Ok(values)
}

// Common/Server/Utils/Huntress/HuntressWebhookHandler.ts handle, after the signature:
// the event read as Types/Huntress/HuntressWebhook.ts parseHuntressWebhook reads it,
// an event that is no incident report or one from an organization the trigger's Only
// These Organizations leaves out (Types/Huntress/HuntressOrganizationFilter.ts) answered
// without a run, the workflow off, what the run starts with
// (Types/Workflow/HuntressTrigger.ts getHuntressDeliveryValues), and the same delivery
// sent again.
#[tokio::test]
async fn huntress_events_are_read_and_filtered_as_node_reads_them() -> TestResult {
    for vector in NODE_HUNTRESS_EVENTS {
        let f = fixture();
        let mut workflow = huntress_workflow("h");
        workflow.is_enabled = vector.enabled;
        workflow.trigger_arguments = serde_json::from_str(vector.settings)?;
        f.store.upsert_workflow(workflow);
        let body = expand(vector.body);
        let name = vector.name;

        let answer = send(&f.app, huntress_delivery("msg_1", &body)?).await?;
        assert_eq!(answer.status.as_u16(), vector.status, "{name}");
        let expected: Value = serde_json::from_str(&expand(vector.answer))?;
        assert_eq!(answer.json()?, expected, "{name}");
        let jobs = f.queue.queued_jobs();
        match vector.values {
            Some(values) => {
                let [job] = jobs.as_slice() else {
                    return Err(format!("{name}: {} runs", jobs.len()).into());
                };
                let expected: Value = serde_json::from_str(&expand(values))?;
                assert_eq!(delivered_values(job)?, expected, "{name}");
            }
            None => assert!(jobs.is_empty(), "{name}"),
        }

        if let Some(again) = vector.again {
            let answer = send(&f.app, huntress_delivery("msg_1", &body)?).await?;
            assert_eq!(answer.status, StatusCode::OK, "{name}");
            let expected: Value = serde_json::from_str(&expand(again))?;
            assert_eq!(answer.json()?, expected, "{name}");
            assert_eq!(f.queue.queued_jobs().len(), 1, "{name}");
        }
    }
    Ok(())
}

/// A delivery store that cannot be reached, or that remembers deliveries but cannot
/// forget one.
#[derive(Debug)]
struct BrokenDeliveries {
    remembered: ou_cache::LocalCacheBackend,
    unreachable: bool,
}

impl BrokenDeliveries {
    fn new(unreachable: bool) -> Self {
        Self {
            remembered: ou_cache::LocalCacheBackend::new(1),
            unreachable,
        }
    }
}

#[async_trait::async_trait]
impl ou_cache::DistributedLock for BrokenDeliveries {
    async fn acquire(
        &self,
        key: &str,
        ttl: std::time::Duration,
    ) -> Result<Option<ou_cache::LockLease>, ou_cache::CacheError> {
        if self.unreachable {
            return Err(ou_cache::CacheError::Backend("connection lost".to_string()));
        }
        self.remembered.acquire(key, ttl).await
    }

    async fn release(&self, _lease: &ou_cache::LockLease) -> Result<bool, ou_cache::CacheError> {
        Err(ou_cache::CacheError::Backend("connection lost".to_string()))
    }
}

// HuntressWebhookHandler.handle: while the deliveries already seen cannot be checked,
// an event is refused with a 503, which Svix sends again; a delivery that could not be
// forgotten after its run failed to start is answered as if it had been.
#[tokio::test]
async fn a_huntress_event_is_refused_while_its_deliveries_cannot_be_checked() -> TestResult {
    let body = expand(NODE_HUNTRESS_EVENTS[0].body);
    let store = Arc::new(InMemoryWorkflowStore::default());
    store.upsert_workflow(huntress_workflow("h"));
    let queue = Arc::new(ScriptedQueue::default());
    let app = |deliveries: BrokenDeliveries| {
        build_router(state_with_deliveries(
            TEST_CLUSTER_KEY,
            Arc::clone(&store) as Arc<dyn ou_workflow::WorkflowStore>,
            Arc::clone(&queue) as Arc<dyn ou_workflow::WorkflowQueue>,
            Arc::new(InMemoryBaseModelStore::default()),
            Arc::new(deliveries),
        ))
    };

    let unreachable = app(BrokenDeliveries::new(true));
    let answer = send(&unreachable, huntress_delivery("msg_1", &body)?).await?;
    assert_eq!(answer.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        answer.json()?,
        serde_json::from_str::<Value>(NODE_HUNTRESS_STORE_DOWN)?
    );
    assert!(queue.jobs.lock().is_empty());

    queue
        .failures
        .lock()
        .push(ou_workflow::WorkflowError::Internal(
            "connection refused".to_string(),
        ));
    let unforgetting = app(BrokenDeliveries::new(false));
    let answer = send(&unforgetting, huntress_delivery("msg_1", &body)?).await?;
    assert_eq!(answer.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        answer.message()?,
        "The workflow could not be started. Huntress sends the event again."
    );
    Ok(())
}

/// The Valkey to test against (`OU_TEST_VALKEY_URL`), or `None`, after saying so, when
/// there is none and `OU_TEST_REQUIRE_SERVICES` does not ask for one.
fn valkey_url(test: &str) -> Result<Option<String>, Box<dyn std::error::Error>> {
    match std::env::var(ou_testkit::VALKEY_URL_VAR) {
        Ok(url) if !url.trim().is_empty() => Ok(Some(url)),
        _ if ou_testkit::services_required() => {
            Err(format!("{test}: {} is not set", ou_testkit::VALKEY_URL_VAR).into())
        }
        _ => {
            println!(
                "skipped {test}: set {} to run it",
                ou_testkit::VALKEY_URL_VAR
            );
            Ok(None)
        }
    }
}

// HuntressWebhookHandler.handle remembers each delivery in Valkey
// (GlobalCache.setStringIfNotExists) under huntress-workflow-delivery-<workflow id>:
// <svix-id>, for a week (HUNTRESS_DELIVERY_REMEMBERED_FOR_SECONDS): a delivery
// replayed to another replica, as Svix and Huntress replay them, starts nothing more.
#[tokio::test]
async fn a_huntress_delivery_replayed_to_another_replica_starts_nothing_more() -> TestResult {
    let test = "a_huntress_delivery_replayed_to_another_replica_starts_nothing_more";
    let Some(url) = valkey_url(test)? else {
        return Ok(());
    };
    let store = Arc::new(InMemoryWorkflowStore::default());
    let mut workflow = huntress_workflow("h");
    // A workflow of this run's own: suites share the Valkey they run against.
    workflow.id = format!("huntress-{}", uuid::Uuid::new_v4());
    store.upsert_workflow(workflow.clone());
    let replica = |queue: &Arc<InMemoryWorkflowQueue>, valkey: ou_cache::ValkeyCacheBackend| {
        build_router(state_with_deliveries(
            TEST_CLUSTER_KEY,
            Arc::clone(&store) as Arc<dyn ou_workflow::WorkflowStore>,
            Arc::clone(queue) as Arc<dyn ou_workflow::WorkflowQueue>,
            Arc::new(InMemoryBaseModelStore::default()),
            Arc::new(valkey),
        ))
    };
    let (first_queue, second_queue) = (Arc::default(), Arc::default());
    let first = replica(
        &first_queue,
        ou_cache::ValkeyCacheBackend::connect(&url).await?,
    );
    let second = replica(
        &second_queue,
        ou_cache::ValkeyCacheBackend::connect(&url).await?,
    );

    let body = expand(NODE_HUNTRESS_EVENTS[0].body);
    let started = send(&first, huntress_delivery("msg_replayed", &body)?).await?;
    assert_eq!(started.status, StatusCode::OK);
    assert_eq!(started.json()?["status"], Value::from("Scheduled"));
    assert_eq!(first_queue.queued_jobs().len(), 1);
    let replayed = send(&second, huntress_delivery("msg_replayed", &body)?).await?;
    assert_eq!(replayed.status, StatusCode::OK);
    let expected: Value = serde_json::from_str(NODE_HUNTRESS_EVENTS[0].again.unwrap_or_default())?;
    assert_eq!(replayed.json()?, expected);
    assert!(second_queue.queued_jobs().is_empty());

    // Kept as Node keeps it, where Node's replicas find it too.
    let valkey =
        fred::prelude::Builder::from_config(fred::prelude::Config::from_url(&url)?).build()?;
    fred::prelude::ClientLike::init(&valkey).await?;
    let key = format!("huntress-workflow-delivery-{}:msg_replayed", workflow.id);
    let ttl: i64 = fred::prelude::KeysInterface::pttl(&valkey, &key).await?;
    let _: i64 = fred::prelude::KeysInterface::del(&valkey, &key).await?;
    let week: i64 = 7 * 24 * 60 * 60 * 1000;
    assert!((week - 60_000..=week).contains(&ttl), "{ttl}");
    Ok(())
}

// Common/Server/Middleware/ClusterKeyAuthorization.ts authorize: a key named in
// the URL is refused whatever else is sent; the key is read from clusterkey, or
// x-clusterkey when clusterkey is empty; a value the repository ships is refused
// as such, raw or URI-decoded; and every refusal is a 400 (BadDataException) in
// Node's words.
#[tokio::test]
async fn the_cluster_key_is_checked_as_node_checks_it() -> TestResult {
    let f = fixture();
    f.store.upsert_workflow(make_wf("wf", "webhook"));
    let key = cluster_key()?;
    let update = |uri: &str| post(uri);

    let in_url = r#"OneUptime takes the cluster key only in the "clusterkey" request header, never in the URL, which proxies and access logs keep. Send it in the header, and if it was sent in a URL, change ONEUPTIME_SECRET on the OneUptime app and on every service that uses it."#;
    let not_found = r#"Cluster key not found. OneUptime's services send it in the "clusterkey" request header."#;
    let shipped = r#"This cluster key is a value the OneUptime repository ships ("secret", or a "please-change-this-to-random-value" placeholder), so OneUptime does not accept it. Set ONEUPTIME_SECRET to the same long random value on the OneUptime app and on this service."#;
    let invalid = "Invalid cluster key provided";

    let cases: Vec<(Request<Body>, &str)> = vec![
        (
            update("/workflow/update/wf?clusterkey=x")
                .header(CLUSTER_KEY_HEADER, key.as_str())
                .body(Body::empty())?,
            in_url,
        ),
        (
            update("/workflow/update/wf?a=1&X-Cluster_Key")
                .header(CLUSTER_KEY_HEADER, key.as_str())
                .body(Body::empty())?,
            in_url,
        ),
        (
            update("/workflow/update/wf").body(Body::empty())?,
            not_found,
        ),
        (
            update("/workflow/update/wf")
                .header(CLUSTER_KEY_HEADER, "")
                .body(Body::empty())?,
            not_found,
        ),
        (
            update("/workflow/update/wf")
                .header(CLUSTER_KEY_HEADER, "secret")
                .body(Body::empty())?,
            shipped,
        ),
        (
            update("/workflow/update/wf")
                .header("x-clusterkey", "please%2Dchange%2Dthis%2Dkey")
                .body(Body::empty())?,
            shipped,
        ),
        (
            update("/workflow/update/wf")
                .header(CLUSTER_KEY_HEADER, "wrong-key")
                .body(Body::empty())?,
            invalid,
        ),
        // Two keys are one header to Node, "key, key", which is no key.
        (
            update("/workflow/update/wf")
                .header(CLUSTER_KEY_HEADER, key.as_str())
                .header(CLUSTER_KEY_HEADER, key.as_str())
                .body(Body::empty())?,
            invalid,
        ),
    ];
    for (request, sentence) in cases {
        let uri = request.uri().to_string();
        let answer = send(&f.app, request).await?;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{uri}");
        assert_eq!(answer.message()?, sentence, "{uri}");
    }

    // An empty clusterkey is no key, so x-clusterkey is read.
    let prefixed = send(
        &f.app,
        update("/workflow/update/wf")
            .header(CLUSTER_KEY_HEADER, "")
            .header("x-clusterkey", key.as_str())
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(prefixed.status, StatusCode::OK);

    // An installation whose own key is a shipped value accepts no key here: Node
    // presents a key derived from its token signing key then, which this does not
    // hold, so every key is a wrong one.
    let store = Arc::new(InMemoryWorkflowStore::default());
    store.upsert_workflow(make_wf("wf", "webhook"));
    let shipped_install = build_router(state_with(
        "please-change-this-to-random-value",
        store,
        Arc::new(InMemoryWorkflowQueue::default()),
        Arc::new(InMemoryBaseModelStore::default()),
    ));
    let refused = send(
        &shipped_install,
        update("/workflow/update/wf")
            .header(CLUSTER_KEY_HEADER, "please-change-this-to-random-value")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(refused.message()?, shipped);
    let refused = send(
        &shipped_install,
        update("/workflow/update/wf")
            .header(CLUSTER_KEY_HEADER, key.as_str())
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert_eq!(refused.message()?, invalid);
    Ok(())
}

// Server/Utils/RateLimit/WrongClusterKeyLimit.ts, which ClusterKeyAuthorization keeps on every
// route that takes the cluster key, the workflow routes among them: one address may present ten
// different wrong keys in a quarter of an hour; the eleventh is refused 429 with Retry-After,
// and so is every request that address sends until the window ends, its right key too. The
// same wrong key sent again is one key, and a private network address is never counted.
#[tokio::test]
async fn too_many_different_wrong_cluster_keys_are_refused_on_the_workflow_routes() -> TestResult {
    let store = Arc::new(InMemoryWorkflowStore::default());
    store.upsert_workflow(make_wf("wf", "webhook"));
    let mut state = WorkflowState::in_memory(
        TEST_CLUSTER_KEY,
        store,
        Arc::new(InMemoryWorkflowQueue::default()),
        Arc::new(InMemoryBaseModelStore::default()),
    );
    state.cluster_key_authorization = Some(Arc::new(ClusterKeyAuthorization::new(
        Some(TEST_CLUSTER_KEY.to_string()),
        "workflow-test-signing-key",
        Arc::new(WrongClusterKeyLimit::new(Arc::new(
            InMemoryRateLimitStore::new(),
        ))),
        ClientIpResolver::default(),
    )));
    let app = build_router(Arc::new(state));
    let key = cluster_key()?;
    let invalid = "Invalid cluster key provided";
    // Each of the three routes that take the cluster key, from `client` with `presented`.
    let routes = [
        "/workflow/update/wf",
        "/workflow/incoming-email/deliver",
        "/workflow/model/proj-1/incident/on-create",
    ];
    let from = |client: &str, presented: &str, n: usize| {
        post(routes[n % routes.len()])
            .header("x-forwarded-for", client)
            .header(header::CONTENT_TYPE, "application/json")
            .header(CLUSTER_KEY_HEADER, presented)
            .body(Body::from("{}"))
    };

    // A private network address is compared as it always was, however many keys it tries.
    for n in 0..15 {
        let answer = send(&app, from("10.0.0.9", &format!("wrong-{n}"), n)?).await?;
        assert_eq!(
            (answer.status, answer.message()?),
            (StatusCode::BAD_REQUEST, invalid.to_string())
        );
    }
    // A service that still holds an old key sends that one key: refused as a wrong key, never
    // more.
    for n in 0..12 {
        let answer = send(&app, from("203.0.113.70", "an-old-key", n)?).await?;
        assert_eq!(
            (answer.status, answer.message()?),
            (StatusCode::BAD_REQUEST, invalid.to_string())
        );
    }
    // Nine more different wrong keys make ten: still answered as wrong keys.
    for n in 0..9 {
        let answer = send(&app, from("203.0.113.70", &format!("guess-{n}"), n)?).await?;
        assert_eq!(
            (answer.status, answer.message()?),
            (StatusCode::BAD_REQUEST, invalid.to_string()),
            "guess {n}"
        );
    }
    // The eleventh is refused, and so is the right key on every route, until the window ends.
    let refused = |answer: &Answer| -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(answer.status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(answer.message()?, WrongClusterKeyLimit::REFUSAL_MESSAGE);
        let retry_after: u64 = answer
            .header("retry-after")
            .ok_or("no Retry-After")?
            .parse()?;
        assert!((1..=15 * 60).contains(&retry_after));
        Ok(())
    };
    refused(&send(&app, from("203.0.113.70", "guess-9", 0)?).await?)?;
    for n in 0..routes.len() {
        refused(&send(&app, from("203.0.113.70", &key, n)?).await?)?;
    }
    // Another address with the right key goes on.
    let answer = send(&app, from("198.51.100.70", &key, 0)?).await?;
    assert_eq!(answer.status, StatusCode::OK);
    Ok(())
}

const WF_1: &str = "6f9b2c1e-0000-4000-8000-000000000001";
const WF_OTHER: &str = "6f9b2c1e-0000-4000-8000-000000000002";
const WF_MISSING: &str = "6f9b2c1e-0000-4000-8000-000000000003";

fn member(user: &str, project: &str, run: bool, edit: bool, read: bool) -> AuthenticatedMember {
    AuthenticatedMember {
        user_id: user.to_string(),
        project_id: project.to_string(),
        can_run_workflows: run,
        can_edit_workflows: edit,
        can_read_logs: read,
    }
}

/// A state whose sessions are tok-runner (runs and reads), tok-editor (edits and runs),
/// tok-viewer (neither) and tok-other (another project's runner).
fn member_state(
    store: &Arc<InMemoryWorkflowStore>,
    queue: &Arc<InMemoryWorkflowQueue>,
    models: &Arc<InMemoryBaseModelStore>,
) -> WorkflowState {
    let state = WorkflowState::in_memory(
        TEST_CLUSTER_KEY,
        Arc::clone(store),
        Arc::clone(queue),
        Arc::clone(models),
    );
    state.register_member_token("tok-runner", member("user-1", "proj-1", true, false, true));
    state.register_member_token("tok-editor", member("user-3", "proj-1", true, true, false));
    state.register_member_token(
        "tok-viewer",
        member("user-2", "proj-1", false, false, false),
    );
    state.register_member_token("tok-other", member("user-9", "proj-2", true, true, true));
    state
}

/// A POST to a member route: the session token and tenant given, and a JSON body when
/// there is one.
fn member_post(
    uri: &str,
    token: Option<&str>,
    tenant: Option<&str>,
    body: &str,
) -> Result<Request<Body>, Box<dyn std::error::Error>> {
    let mut request = post(uri);
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    if let Some(tenant) = tenant {
        request = request.header("tenantid", tenant);
    }
    if !body.is_empty() {
        request = request.header(header::CONTENT_TYPE, "application/json");
    }
    Ok(request.body(Body::from(body.to_string()))?)
}

fn run_log(
    id: &str,
    project_id: &str,
    workflow_id: &str,
    trigger_values: Value,
) -> ou_workflow::WorkflowLogRecord {
    let now = chrono::Utc::now();
    ou_workflow::WorkflowLogRecord {
        id: id.to_string(),
        project_id: project_id.to_string(),
        workflow_id: workflow_id.to_string(),
        workflow_status: ou_workflow::WorkflowStatus::Success,
        logs: String::new(),
        step_trace: ou_workflow::WorkflowStepTrace::default(),
        trigger_values: trigger_values.into(),
        resume_data: None,
        resume_at: None,
        created_at: now,
        started_at: Some(now),
        updated_at: now,
        completed_at: Some(now),
        started_by_user_id: None,
        run_as: WorkflowRunAs::Default,
        run_as_given_by_user_id: None,
        run_as_given_by_api_key_id: None,
        run_as_given_by_api_key_name: None,
        is_test_run: false,
        is_dry_run: false,
    }
}

// Common/Server/Middleware/UserAuthorization.ts getUserMiddleware,
// CommonAPI.assertAuthenticatedProjectMember and assertResourceBelongsToProject, and
// App/FeatureSet/Workflow/Utils/WorkflowRunAccess.ts: who may use the member routes, asked
// in Node's order and answered in its words. ServerProductRoutes.refuseWhileOff, which
// reads the server's switches from PostgreSQL, is tested in workflows_switched_off.rs.
#[tokio::test]
async fn member_routes_refuse_as_nodes_middleware_does() -> TestResult {
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let models = Arc::new(InMemoryBaseModelStore::default());
    store.upsert_workflow(make_wf(WF_1, "manual"));
    let mut other = make_wf(WF_OTHER, "manual");
    other.project_id = "proj-2".to_string();
    store.upsert_workflow(other);
    store
        .save_log(run_log(
            "log-1",
            "proj-1",
            WF_1,
            serde_json::json!({ "a": 1 }),
        ))
        .await?;
    store
        .save_log(run_log(
            "log-2",
            "proj-2",
            WF_OTHER,
            serde_json::json!({ "a": 2 }),
        ))
        .await?;
    let app = build_router(Arc::new(member_state(&store, &queue, &models)));

    let run = format!("/workflow/manual/run/{WF_1}");
    let step = format!("/workflow/run-step/{WF_1}");
    let samples = format!("/workflow/step-samples/{WF_1}");
    let records = format!("/workflow/run-records/{WF_1}");
    let unauthorized = "You are not authorized to access this project's data.";
    let invalid_token = "AccessToken is invalid or expired. Please refresh your token.";
    let sign_in = "Authentication required. Please sign in to access this resource.";
    let may_not_run = "You do not have permission to run this workflow.";
    let step_refused = "Running one step on its own takes permission to edit this workflow.";

    let cases: Vec<(&Router, Request<Body>, StatusCode, &str)> = vec![
        (
            &app,
            member_post(&samples, None, None, "")?,
            StatusCode::UNAUTHORIZED,
            sign_in,
        ),
        (
            &app,
            member_post(&run, None, Some("proj-1"), "")?,
            StatusCode::UNAUTHORIZED,
            sign_in,
        ),
        (
            &app,
            member_post(&run, Some("nope"), Some("proj-1"), "")?,
            StatusCode::UNAUTHORIZED,
            invalid_token,
        ),
        (
            &app,
            member_post(&run, Some("tok-runner"), None, "")?,
            StatusCode::BAD_REQUEST,
            "Project ID is required",
        ),
        (
            &app,
            member_post(&run, Some("tok-runner"), Some("proj-2"), "")?,
            StatusCode::UNPROCESSABLE_ENTITY,
            unauthorized,
        ),
        (
            &app,
            member_post(&run, Some("tok-viewer"), Some("proj-1"), "")?,
            StatusCode::UNPROCESSABLE_ENTITY,
            may_not_run,
        ),
        (
            &app,
            member_post(
                &format!("/workflow/manual/run/{WF_OTHER}"),
                Some("tok-runner"),
                Some("proj-1"),
                "",
            )?,
            StatusCode::UNPROCESSABLE_ENTITY,
            unauthorized,
        ),
        (
            &app,
            member_post(
                &format!("/workflow/manual/run/{WF_MISSING}"),
                Some("tok-runner"),
                Some("proj-1"),
                "",
            )?,
            StatusCode::UNPROCESSABLE_ENTITY,
            unauthorized,
        ),
        // A run of another project is refused before the permission is asked.
        (
            &app,
            member_post(
                "/workflow/manual/run-again/log-2",
                Some("tok-viewer"),
                Some("proj-1"),
                "",
            )?,
            StatusCode::UNPROCESSABLE_ENTITY,
            unauthorized,
        ),
        (
            &app,
            member_post(
                "/workflow/manual/run-again/log-1",
                Some("tok-viewer"),
                Some("proj-1"),
                "",
            )?,
            StatusCode::UNPROCESSABLE_ENTITY,
            may_not_run,
        ),
        // The step is asked for before the member.
        (
            &app,
            member_post(&step, None, None, r#"{"componentId":7}"#)?,
            StatusCode::BAD_REQUEST,
            "componentId is required",
        ),
        (
            &app,
            member_post(
                &step,
                Some("tok-runner"),
                Some("proj-1"),
                r#"{"componentId":"t1"}"#,
            )?,
            StatusCode::UNPROCESSABLE_ENTITY,
            step_refused,
        ),
        (
            &app,
            member_post(&samples, Some("tok-editor"), Some("proj-1"), "")?,
            StatusCode::UNPROCESSABLE_ENTITY,
            "You do not have permission to read this workflow's runs.",
        ),
        (
            &app,
            member_post(&records, Some("tok-viewer"), Some("proj-1"), "")?,
            StatusCode::UNPROCESSABLE_ENTITY,
            may_not_run,
        ),
    ];
    for (app, request, status, sentence) in cases {
        let uri = request.uri().to_string();
        let answer = send(app, request).await?;
        assert_eq!(answer.status, status, "{uri}");
        assert_eq!(answer.message()?, sentence, "{uri}");
    }
    assert!(queue.queued_jobs().is_empty());

    // StartServer's parser refuses JSON that does not parse before anything else.
    let bad_json = send(&app, member_post(&run, None, None, "{bad")?).await?;
    assert_eq!(bad_json.status, StatusCode::BAD_REQUEST);
    assert!(bad_json.json()?["error"]
        .as_str()
        .is_some_and(|e| e.starts_with("The request body is not valid JSON")));

    // The project may be named in the query, the projectid header or the body; a
    // body Node does not parse is an empty one. An editor may run, and run one step.
    let accepted = vec![
        member_post(
            &format!("{run}?tenantid=proj-1"),
            Some("tok-runner"),
            None,
            "",
        )?,
        post(&run)
            .header(header::AUTHORIZATION, "Bearer tok-runner")
            .header("projectid", "proj-1")
            .header(header::CONTENT_TYPE, "text/plain")
            .body(Body::from("data=1"))?,
        member_post(&run, Some("tok-editor"), None, r#"{"projectId":"proj-1"}"#)?,
        member_post(
            &step,
            Some("tok-editor"),
            Some("proj-1"),
            r#"{"componentId":" "}"#,
        )?,
    ];
    for request in accepted {
        let uri = request.uri().to_string();
        let answer = send(&app, request).await?;
        assert_eq!(answer.status, StatusCode::OK, "{uri} {:?}", answer.json());
    }
    assert_eq!(queue.queued_jobs().len(), 4);

    // The model schema needs no member, but refuses a token that is no session's.
    let schema = |token: Option<&str>| -> Result<Request<Body>, axum::http::Error> {
        let mut request = Request::builder().uri("/workflow/model-schema/Incident");
        if let Some(token) = token {
            request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        request.body(Body::empty())
    };
    assert_eq!(send(&app, schema(None)?).await?.status, StatusCode::OK);
    let refused = send(&app, schema(Some("nope"))?).await?;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert_eq!(refused.message()?, invalid_token);
    Ok(())
}

// App/FeatureSet/Workflow/API/Manual.ts and RunStep.ts, and the gates of
// Services/QueueWorkflow.ts addWorkflowToQueue: what a run a member starts is
// queued with.
#[tokio::test]
async fn member_runs_are_queued_as_node_queues_them() -> TestResult {
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let models = Arc::new(InMemoryBaseModelStore::default());
    store.upsert_workflow(make_wf(WF_1, "manual"));
    let mut off = make_wf(WF_OTHER, "manual");
    off.is_enabled = false;
    store.upsert_workflow(off);
    let mut archived = make_wf(WF_MISSING, "manual");
    archived.is_archived = true;
    store.upsert_workflow(archived);
    store
        .save_log(run_log(
            "kept",
            "proj-1",
            WF_1,
            serde_json::json!({ "a": 1 }),
        ))
        .await?;
    store
        .save_log(run_log("not-kept", "proj-1", WF_1, Value::Null))
        .await?;
    store
        .save_log(run_log("listed", "proj-1", WF_1, serde_json::json!([1])))
        .await?;
    store
        .save_log(run_log(
            "of-archived",
            "proj-1",
            WF_MISSING,
            serde_json::json!({}),
        ))
        .await?;
    let app = build_router(Arc::new(member_state(&store, &queue, &models)));

    let queued = |body: &str, uri: &str| -> Result<Request<Body>, Box<dyn std::error::Error>> {
        member_post(uri, Some("tok-editor"), Some("proj-1"), body)
    };
    let run = format!("/workflow/manual/run/{WF_1}");
    let expected: Vec<(Request<Body>, Value, bool, bool)> = vec![
        // `data || {}`, and a dry run only for `true`.
        (queued("", &run)?, serde_json::json!({}), false, false),
        (
            queued(r#"{"data":0,"isDryRun":"true"}"#, &run)?,
            serde_json::json!({}),
            false,
            false,
        ),
        (
            queued(r#"{"data":"x","isDryRun":true}"#, &run)?,
            Value::from("x"),
            false,
            true,
        ),
        // A workflow that is off runs as a test run.
        (
            queued(
                r#"{"data":{"b":2}}"#,
                &format!("/workflow/manual/run/{WF_OTHER}"),
            )?,
            serde_json::json!({ "b": 2 }),
            true,
            false,
        ),
        (
            queued("", "/workflow/manual/run-again/kept")?,
            serde_json::json!({ "a": 1 }),
            false,
            false,
        ),
        (
            queued(
                r#"{"componentId":"t1","isDryRun":true}"#,
                &format!("/workflow/run-step/{WF_OTHER}"),
            )?,
            serde_json::json!({}),
            true,
            true,
        ),
    ];
    for (request, data, is_test_run, is_dry_run) in expected {
        let uri = request.uri().to_string();
        let answer = send(&app, request).await?;
        assert_eq!(answer.status, StatusCode::OK, "{uri} {:?}", answer.json());
        let job = f_job(&queue)?;
        assert_eq!(job.request.data, data, "{uri}");
        assert_eq!(job.request.is_test_run, is_test_run, "{uri}");
        assert_eq!(job.request.is_dry_run, is_dry_run, "{uri}");
        assert_eq!(
            job.request.started_by_user_id.as_deref(),
            Some("user-3"),
            "{uri}"
        );
    }

    let cannot_run_again = "This run cannot be run again, because what it started with was not kept. A test of one step, a run that started with too much to keep, and a run from before OneUptime kept these are not kept.";
    let refused = vec![
        (
            queued("", &format!("/workflow/manual/run/{WF_MISSING}"))?,
            ARCHIVED,
        ),
        (
            queued(
                r#"{"componentId":"t1"}"#,
                &format!("/workflow/run-step/{WF_MISSING}"),
            )?,
            ARCHIVED,
        ),
        (
            queued("", "/workflow/manual/run-again/of-archived")?,
            ARCHIVED,
        ),
        (
            queued("", "/workflow/manual/run-again/not-kept")?,
            cannot_run_again,
        ),
        (
            queued("", "/workflow/manual/run-again/listed")?,
            cannot_run_again,
        ),
    ];
    for (request, sentence) in refused {
        let uri = request.uri().to_string();
        let answer = send(&app, request).await?;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{uri}");
        assert_eq!(answer.message()?, sentence, "{uri}");
    }
    assert!(queue.queued_jobs().is_empty());
    Ok(())
}

fn f_job(queue: &InMemoryWorkflowQueue) -> Result<ou_workflow::QueuedWorkflowJob, &'static str> {
    queue.pop_front().ok_or("no run was queued")
}

// Manual.ts and RunStep.ts: `req.body?.failOnUnresolvedReferences === true` goes on the run's
// job, so the run fails on a reference that resolves to nothing; run again takes none.
#[tokio::test]
async fn a_run_by_hand_fails_on_unresolved_references_only_when_asked_with_true() -> TestResult {
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let models = Arc::new(InMemoryBaseModelStore::default());
    store.upsert_workflow(make_wf(WF_1, "manual"));
    store
        .save_log(run_log(
            "kept",
            "proj-1",
            WF_1,
            serde_json::json!({ "a": 1 }),
        ))
        .await?;
    let app = build_router(Arc::new(member_state(&store, &queue, &models)));
    let queued = |body: &str, uri: &str| -> Result<Request<Body>, Box<dyn std::error::Error>> {
        member_post(uri, Some("tok-editor"), Some("proj-1"), body)
    };
    let run = format!("/workflow/manual/run/{WF_1}");
    let step = format!("/workflow/run-step/{WF_1}");
    let expected = vec![
        (queued("", &run)?, false),
        (
            queued(r#"{"failOnUnresolvedReferences":true}"#, &run)?,
            true,
        ),
        (
            queued(r#"{"failOnUnresolvedReferences":"true"}"#, &run)?,
            false,
        ),
        (queued(r#"{"failOnUnresolvedReferences":1}"#, &run)?, false),
        (
            queued(
                r#"{"componentId":"t1","failOnUnresolvedReferences":true}"#,
                &step,
            )?,
            true,
        ),
        (queued(r#"{"componentId":"t1"}"#, &step)?, false),
        (
            queued(
                r#"{"failOnUnresolvedReferences":true}"#,
                "/workflow/manual/run-again/kept",
            )?,
            false,
        ),
    ];
    for (request, fails) in expected {
        let uri = request.uri().to_string();
        let answer = send(&app, request).await?;
        assert_eq!(answer.status, StatusCode::OK, "{uri} {:?}", answer.json());
        let job = f_job(&queue)?;
        assert_eq!(job.request.fail_on_unresolved_references, fails, "{uri}");
        // The worker reads it back off the job as it was queued.
        let payload = ou_workflow::PgWorkflowQueue::build_enqueue_job(&job).payload;
        let read = ou_workflow::WorkflowJobExecutor::parse_job_payload(&payload)?;
        assert_eq!(read.fail_on_unresolved_references, fails, "{uri}");
    }
    Ok(())
}

// App/FeatureSet/Workflow/API/RunStep.ts parsePinnedStepOutputs.
#[tokio::test]
async fn run_step_reads_pinned_outputs_as_node_does() -> TestResult {
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let models = Arc::new(InMemoryBaseModelStore::default());
    store.upsert_workflow(make_wf(WF_1, "manual"));
    let mut archived = make_wf(WF_MISSING, "manual");
    archived.is_archived = true;
    store.upsert_workflow(archived);
    let app = build_router(Arc::new(member_state(&store, &queue, &models)));
    let step =
        |pinned: &str, workflow: &str| -> Result<Request<Body>, Box<dyn std::error::Error>> {
            member_post(
                &format!("/workflow/run-step/{workflow}"),
                Some("tok-editor"),
                Some("proj-1"),
                &format!(r#"{{"componentId":"t9","pinnedStepOutputs":{pinned}}}"#),
            )
        };

    let accepted = vec![
        ("null", serde_json::json!({})),
        ("{}", serde_json::json!({})),
        (
            r#"{" t1 ":{"returnValues":{"v":1}},"t2":{"returnValues":{"v":2},"x":1},"t3":{"returnValues":[1]}}"#,
            serde_json::json!({
                "t1": { "v": 1 },
                "t2": { "returnValues": { "v": 2 }, "x": 1 },
                "t3": { "returnValues": [1] }
            }),
        ),
    ];
    for (pinned, expected) in accepted {
        let answer = send(&app, step(pinned, WF_1)?).await?;
        assert_eq!(answer.status, StatusCode::OK, "{pinned}");
        let job = f_job(&queue)?;
        assert_eq!(
            serde_json::to_value(&job.request.pinned_step_outputs)?,
            expected,
            "{pinned}"
        );
    }

    let fifty_one: Map<String, Value> = (0..51)
        .map(|i| (format!("s{i}"), serde_json::json!({})))
        .collect();
    let large = serde_json::json!({ "t1": { "text": "x".repeat(100 * 1024) } });
    let not_object =
        "Pinned step outputs must be a JSON object mapping step IDs to their return values.";
    let bad_id = "Each key in pinnedStepOutputs must be a valid step ID.";
    let refusals = vec![
        (r#""x""#.to_string(), WF_1, not_object.to_string()),
        ("[1]".to_string(), WF_1, not_object.to_string()),
        (
            Value::Object(fifty_one).to_string(),
            WF_1,
            "Pinned step outputs can include at most 50 upstream steps.".to_string(),
        ),
        (
            large.to_string(),
            WF_1,
            "Pinned step outputs must be smaller than 100\u{a0}KB.".to_string(),
        ),
        (r#"{"  ":{}}"#.to_string(), WF_1, bad_id.to_string()),
        (
            format!(r#"{{"{}":{{}}}}"#, "k".repeat(201)),
            WF_1,
            bad_id.to_string(),
        ),
        (
            r#"{" t1 ":5}"#.to_string(),
            WF_1,
            r#"Pinned output for step "t1" must be a JSON object."#.to_string(),
        ),
        (
            r#"{"t1":[]}"#.to_string(),
            WF_1,
            r#"Pinned output for step "t1" must be a JSON object."#.to_string(),
        ),
        (
            r#"{"t1":null}"#.to_string(),
            WF_1,
            r#"Pinned output for step "t1" must be a JSON object."#.to_string(),
        ),
        // Read before the workflow's archive is asked about.
        (r#""x""#.to_string(), WF_MISSING, not_object.to_string()),
    ];
    for (pinned, workflow, sentence) in refusals {
        let answer = send(&app, step(&pinned, workflow)?).await?;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{sentence}");
        assert_eq!(answer.message()?, sentence);
    }
    assert!(queue.queued_jobs().is_empty());
    Ok(())
}

// App/FeatureSet/Workflow/API/StepSamples.ts parseComponentIds and RunRecords.ts
// parseSearch, ObjectID.validateUUID, and Utils/RunRecordTrigger.ts: what the two
// lookups read before they look anything up.
#[tokio::test]
async fn step_samples_and_run_records_read_their_input_as_node_does() -> TestResult {
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let models = Arc::new(InMemoryBaseModelStore::default());
    let triggers = [
        ("manual", false),
        ("email-log-on-update", false),
        ("incoming-call-log-on-delete", false),
        ("data-asset-on-create-or-update", false),
        ("no-such-table-on-create", false),
        ("incident-on-create-or-update", true),
        ("incident-on-update", true),
        ("incident-on-delete", true),
        ("email-log-on-create", true),
    ];
    for (at, (trigger, _)) in triggers.iter().enumerate() {
        store.upsert_workflow(make_wf(
            &format!("6f9b2c1e-0000-4000-8000-1000000000{at:02}"),
            trigger,
        ));
    }
    let app = build_router(Arc::new(member_state(&store, &queue, &models)));
    let runner = |uri: &str, body: &str| member_post(uri, Some("tok-runner"), Some("proj-1"), body);

    for (at, (trigger, is_record_trigger)) in triggers.iter().enumerate() {
        let uri = format!("/workflow/run-records/6f9b2c1e-0000-4000-8000-1000000000{at:02}");
        let answer = send(&app, runner(&uri, "")?).await?;
        if *is_record_trigger {
            assert_eq!(answer.status, StatusCode::OK, "{trigger}");
        } else {
            assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{trigger}");
            assert_eq!(
                answer.message()?,
                "This workflow's trigger doesn't run on a record, so there is nothing to look up.",
                "{trigger}"
            );
        }
    }
    // A UUID in capitals is a UUID (the in-memory store keeps ids as text, so finds none).
    let capitals = send(
        &app,
        runner(
            "/workflow/run-records/6F9B2C1E-0000-4000-8000-100000000005",
            "",
        )?,
    )
    .await?;
    assert_eq!(capitals.status, StatusCode::UNPROCESSABLE_ENTITY);
    let record_workflow = "/workflow/run-records/6f9b2c1e-0000-4000-8000-100000000005";
    assert_eq!(
        send(&app, runner(record_workflow, r#"{"search":null}"#)?)
            .await?
            .status,
        StatusCode::OK
    );

    let long_id = "x".repeat(100);
    let samples = "/workflow/step-samples/6f9b2c1e-0000-4000-8000-100000000005";
    let not_a_list = "componentIds must be a list of step IDs.";
    let too_many: Vec<String> = (0..201).map(|i| format!("s{i}")).collect();
    let refusals = vec![
        // The id is checked before the session's member.
        (member_post("/workflow/step-samples/not-a-uuid", None, None, "")?, r#"Invalid ID format: "not-a-uuid". Expected a valid UUID (e.g., "550e8400-e29b-41d4-a716-446655440000")."#.to_string()),
        (member_post(&format!("/workflow/run-records/{long_id}"), None, None, "")?, format!(r#"Invalid ID format: "{}…". Expected a valid UUID (e.g., "550e8400-e29b-41d4-a716-446655440000")."#, "x".repeat(80))),
        (member_post(&format!("/workflow/run-records/{}", "\u{1f600}".repeat(41)), None, None, "")?, format!(r#"Invalid ID format: "{}…". Expected a valid UUID (e.g., "550e8400-e29b-41d4-a716-446655440000")."#, "\u{1f600}".repeat(40))),
        (member_post(samples, None, None, r#"{"componentIds":"t1"}"#)?, not_a_list.to_string()),
        (member_post(samples, None, None, &serde_json::json!({ "componentIds": too_many }).to_string())?, "componentIds can name at most 200 steps.".to_string()),
        (member_post(samples, None, None, r#"{"componentIds":["t1"," "]}"#)?, not_a_list.to_string()),
        (member_post(samples, None, None, r#"{"componentIds":[5]}"#)?, not_a_list.to_string()),
        (member_post(samples, None, None, &format!(r#"{{"componentIds":["{}"]}}"#, "k".repeat(201)))?, not_a_list.to_string()),
        (member_post(record_workflow, None, None, r#"{"search":5}"#)?, "search must be text.".to_string()),
        (member_post(record_workflow, None, None, &format!(r#"{{"search":"{}"}}"#, "s".repeat(201)))?, "Type at most 200 characters.".to_string()),
    ];
    for (request, sentence) in refusals {
        let answer = send(&app, request).await?;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{sentence}");
        assert_eq!(answer.message()?, sentence);
    }
    let wanted = send(
        &app,
        member_post(
            samples,
            Some("tok-runner"),
            Some("proj-1"),
            r#"{"componentIds":["t1","t1"," t2"]}"#,
        )?,
    )
    .await?;
    assert_eq!(wanted.status, StatusCode::OK);
    Ok(())
}

// App/FeatureSet/Workflow/API/Workflow.ts updateWorkflow: what the update route
// answers, and nothing more.
#[tokio::test]
async fn update_answers_as_node_does() -> TestResult {
    let f = fixture();
    f.store.upsert_workflow(make_wf("wf", "manual"));
    let mut no_trigger = make_wf("no-trigger", "manual");
    no_trigger.trigger_id = None;
    f.store.upsert_workflow(no_trigger);
    let mut blank_trigger = make_wf("blank-trigger", "manual");
    blank_trigger.trigger_id = Some(String::new());
    f.store.upsert_workflow(blank_trigger);
    f.store
        .upsert_workflow(make_wf("unknown", "no-such-component"));
    let key = cluster_key()?;
    for (id, status) in [
        ("wf", "Updated"),
        ("no-trigger", "Trigger not found in workflow"),
        ("blank-trigger", "Trigger not found in workflow"),
        ("unknown", "Component not found"),
        ("missing", "Workflow not found"),
    ] {
        let answer = send(
            &f.app,
            post(&format!("/workflow/update/{id}"))
                .header(CLUSTER_KEY_HEADER, key.as_str())
                .body(Body::empty())?,
        )
        .await?;
        assert_eq!(answer.status, StatusCode::OK, "{id}");
        assert_eq!(
            answer.json()?,
            serde_json::json!({ "status": status }),
            "{id}"
        );
    }
    Ok(())
}

// App/FeatureSet/Workflow/API/ModelSchema.ts getModelSchema: its refusal, its
// access and which columns it reads.
#[tokio::test]
async fn model_schema_answers_as_node_does() -> TestResult {
    let f = fixture();
    let get = |uri: &str| Request::builder().uri(uri).body(Body::empty());
    let missing = send(&f.app, get("/workflow/model-schema/NoSuchTable")?).await?;
    assert_eq!(missing.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        missing.message()?,
        "No model found for tableName: NoSuchTable"
    );

    for (query, access) in [
        ("", "read"),
        ("?access=write", "write"),
        ("?access=WRITE", "read"),
        ("?access[]=write", "read"),
    ] {
        let answer = send(
            &f.app,
            get(&format!("/workflow/model-schema/Monitor{query}"))?,
        )
        .await?;
        assert_eq!(answer.status, StatusCode::OK, "{query}");
        let body = answer.json()?;
        assert_eq!(body["access"], Value::from(access), "{query}");
        assert_eq!(body["tableName"], Value::from("Monitor"));
        assert!(body.get("singularName").is_none());
        let columns = body["columns"].as_array().ok_or("no columns")?;
        assert!(!columns.is_empty(), "{query}");
        let ids: Vec<&str> = columns.iter().filter_map(|c| c["id"].as_str()).collect();
        if access == "read" {
            assert!(ids.contains(&"_id"), "{query}");
            assert!(ids.contains(&"createdAt"), "{query}");
            assert!(ids.contains(&"name"), "{query}");
        } else {
            assert!(ids.contains(&"name"), "{query}");
        }

        // User's titled columns are CurrentUser-only on read (excluded from
        // workflow read pickers) and include writable fields such as email on write.
        let user_answer =
            send(&f.app, get(&format!("/workflow/model-schema/User{query}"))?).await?;
        assert_eq!(user_answer.status, StatusCode::OK, "User {query}");
        let user_body = user_answer.json()?;
        assert_eq!(user_body["access"], Value::from(access), "User {query}");
        let user_ids: Vec<&str> = user_body["columns"]
            .as_array()
            .ok_or("no user columns")?
            .iter()
            .filter_map(|column| column["id"].as_str())
            .collect();
        if access == "read" {
            // Read by the user alone: no workflow reads it for anyone else.
            assert!(!user_ids.contains(&"companyName"), "{query}");
            assert!(!user_ids.contains(&"email"), "{query}");
        } else {
            assert!(user_ids.contains(&"email"), "{query}");
        }
    }
    Ok(())
}

// Contract test matching packages/Common/UI/Components/Workflow/ModelSchema.ts
// and packages/App/Tests/FeatureSet/Workflow/ModelSchema{,LinkedRecords}.test.ts.
#[tokio::test]
async fn model_schema_matches_node_contract_for_incident_monitor_and_secrets() -> TestResult {
    let f = fixture();
    let get = |uri: &str| Request::builder().uri(uri).body(Body::empty());
    let find = |columns: &[Value], id: &str| -> Option<Value> {
        columns.iter().find(|c| c["id"] == id).cloned()
    };

    // 1. Incident (read)
    let resp = send(&f.app, get("/workflow/model-schema/Incident")?).await?;
    assert_eq!(resp.status, StatusCode::OK);
    let body = resp.json()?;
    assert_eq!(body["tableName"], json!("Incident"));
    assert_eq!(body["access"], json!("read"));
    let columns = body["columns"].as_array().ok_or("Incident columns")?;
    assert!(!columns.is_empty());

    // Every descriptor emits `type` (never `columnType`) and a non-empty `title`.
    for col in columns {
        assert!(
            col.get("type").and_then(Value::as_str).is_some(),
            "missing type: {col}"
        );
        assert!(
            col.get("columnType").is_none(),
            "unexpected columnType: {col}"
        );
        assert!(
            col.get("title")
                .and_then(Value::as_str)
                .is_some_and(|t| !t.is_empty()),
            "missing title: {col}"
        );
    }

    // Sorted by title (case-insensitive).
    let titles: Vec<String> = columns
        .iter()
        .filter_map(|c| c["title"].as_str().map(str::to_ascii_lowercase))
        .collect();
    let mut sorted_titles = titles.clone();
    sorted_titles.sort();
    assert_eq!(titles, sorted_titles);

    let id_col = find(columns, "_id").ok_or("Incident._id missing")?;
    assert_eq!(id_col["title"], json!("ID"));
    assert_eq!(id_col["type"], json!("Object ID"));
    assert_eq!(id_col["isRelation"], json!(false));
    assert_eq!(id_col["isSystemColumn"], json!(true));
    assert_eq!(id_col["linkedTableName"], json!("Incident"));
    assert!(id_col.get("linkedTitle").is_none());

    let title_col = find(columns, "title").ok_or("Incident.title missing")?;
    assert_eq!(title_col["type"], json!("Long Text"));
    assert_eq!(title_col["required"], json!(true));
    assert_eq!(title_col["isRelation"], json!(false));
    assert_eq!(title_col["canCreate"], json!(true));
    assert_eq!(title_col["canUpdate"], json!(true));
    assert!(title_col.get("linkedTableName").is_none());
    assert!(title_col
        .get("hasDefault")
        .and_then(Value::as_bool)
        .is_some());

    let project_id = find(columns, "projectId").ok_or("Incident.projectId missing")?;
    assert_eq!(project_id["isTenantColumn"], json!(true));
    assert!(project_id.get("linkedTableName").is_none());

    let severity_id =
        find(columns, "incidentSeverityId").ok_or("Incident.incidentSeverityId missing")?;
    assert_eq!(severity_id["type"], json!("Object ID"));
    assert_eq!(severity_id["linkedTableName"], json!("IncidentSeverity"));
    assert_eq!(severity_id["linkedTitle"], json!("Incident Severity"));

    let created_by_id =
        find(columns, "createdByUserId").ok_or("Incident.createdByUserId missing")?;
    assert_eq!(created_by_id["linkedTableName"], json!("User"));

    // Many-to-one relation carries relatedTableName, relationIdColumn, and readable relatedColumns.
    let severity_rel =
        find(columns, "incidentSeverity").ok_or("Incident.incidentSeverity missing")?;
    assert_eq!(severity_rel["type"], json!("Entity"));
    assert_eq!(severity_rel["isRelation"], json!(true));
    assert_eq!(severity_rel["relatedTableName"], json!("IncidentSeverity"));
    assert_eq!(
        severity_rel["relationIdColumn"],
        json!("incidentSeverityId")
    );
    let severity_nested = severity_rel["relatedColumns"]
        .as_array()
        .ok_or("incidentSeverity.relatedColumns missing")?;
    assert!(find(severity_nested, "_id").is_some());
    for nested in severity_nested {
        assert!(nested.get("linkedTableName").is_none());
        assert_eq!(nested["isRelation"], json!(false));
    }

    let state_rel =
        find(columns, "currentIncidentState").ok_or("Incident.currentIncidentState missing")?;
    assert_eq!(state_rel["type"], json!("Entity"));
    assert_eq!(state_rel["isRelation"], json!(true));
    assert_eq!(state_rel["relatedTableName"], json!("IncidentState"));
    assert_eq!(
        state_rel["relationIdColumn"],
        json!("currentIncidentStateId")
    );

    // Many-to-many relation emits Entity Array + linkedTableName + no relationIdColumn.
    let labels_rel = find(columns, "labels").ok_or("Incident.labels missing")?;
    assert_eq!(labels_rel["type"], json!("Entity Array"));
    assert_eq!(labels_rel["isRelation"], json!(true));
    assert_eq!(labels_rel["relatedTableName"], json!("Label"));
    assert_eq!(labels_rel["linkedTableName"], json!("Label"));
    assert_eq!(labels_rel["linkedTitle"], json!("Labels"));
    assert!(labels_rel.get("relationIdColumn").is_none());

    // 2. MonitorSecret read vs write: write-only secretValue appears ONLY under ?access=write.
    let secret_read = send(&f.app, get("/workflow/model-schema/MonitorSecret")?).await?;
    assert_eq!(secret_read.status, StatusCode::OK);
    let secret_read_cols = secret_read.json()?["columns"]
        .as_array()
        .cloned()
        .ok_or("MonitorSecret read columns")?;
    assert!(find(&secret_read_cols, "secretValue").is_none());

    let secret_write = send(
        &f.app,
        get("/workflow/model-schema/MonitorSecret?access=write")?,
    )
    .await?;
    assert_eq!(secret_write.status, StatusCode::OK);
    let secret_write_cols = secret_write.json()?["columns"]
        .as_array()
        .cloned()
        .ok_or("MonitorSecret write columns")?;
    let secret_value =
        find(&secret_write_cols, "secretValue").ok_or("MonitorSecret.secretValue missing")?;
    assert_eq!(secret_value["canCreate"], json!(true));
    assert_eq!(secret_value["canUpdate"], json!(true));

    Ok(())
}

// ModelSchema.ts describeColumns: the builder shows a field's example in gray in its empty box, or
// else what the field says there.
#[tokio::test]
async fn model_schema_gives_what_the_empty_box_of_a_field_shows() -> TestResult {
    let f = fixture();
    for (table, field, example, placeholder) in [
        ("Monitor", "name", Some("Production API Server"), None),
        ("Monitor", "monitoringInterval", Some("*/5 * * * *"), None),
        ("Monitor", "disableActiveMonitoring", None, None),
        (
            "Incident",
            "title",
            Some("Database connection failure in production"),
            None,
        ),
        ("Incident", "labels", None, None),
        (
            "StatusPage",
            "masterPassword",
            None,
            Some("Enter a new master password"),
        ),
    ] {
        let uri = format!("/workflow/model-schema/{table}?access=write");
        let request = Request::builder().uri(uri).body(Body::empty())?;
        let answer = send(&f.app, request).await?.json()?;
        let mut fields = answer["columns"].as_array().ok_or(table)?.iter();
        let described = fields.find(|it| it["id"] == field).ok_or(field)?;
        let shown = [("example", example), ("placeholder", placeholder)];
        for (key, text) in shown {
            assert_eq!(
                described.get(key),
                text.map(Value::from).as_ref(),
                "{table}.{field}: {key}"
            );
        }
    }

    // The fields of a related record are described with theirs too.
    let request = Request::builder().uri("/workflow/model-schema/Incident");
    let answer = send(&f.app, request.body(Body::empty())?).await?.json()?;
    let mut fields = answer["columns"].as_array().ok_or("columns")?.iter();
    let severity = fields.find(|it| it["id"] == "incidentSeverity");
    let severity = severity.ok_or("the severity")?;
    let mut fields = severity["relatedColumns"]
        .as_array()
        .ok_or("its fields")?
        .iter();
    let name = fields.find(|it| it["id"] == "name").ok_or("its name")?;
    assert!(name["example"].is_string(), "{name}");
    Ok(())
}

// Common/Server/Types/Workflow/Components/IncomingEmail.ts init and deliverEmail.
#[tokio::test]
async fn incoming_email_is_delivered_as_node_delivers_it() -> TestResult {
    let f = fixture();
    let address = "0e3f6a2c-1b2d-4c5e-8f90-a1b2c3d4e5f6";
    let mailbox = |id: &str, key: &str, trigger: &str| {
        let mut wf = make_wf(id, trigger);
        wf.incoming_email_secret_key = Some(key.to_string());
        wf
    };
    f.store
        .upsert_workflow(mailbox("mail", address, "incoming-email"));
    f.store.upsert_workflow(mailbox(
        "hook",
        "0e3f6a2c-1b2d-4c5e-8f90-000000000001",
        "webhook",
    ));
    let mut archived = mailbox(
        "archived",
        "0e3f6a2c-1b2d-4c5e-8f90-000000000002",
        "incoming-email",
    );
    archived.is_archived = true;
    f.store.upsert_workflow(archived);
    let mut off = mailbox(
        "off",
        "0e3f6a2c-1b2d-4c5e-8f90-000000000003",
        "incoming-email",
    );
    off.is_enabled = false;
    f.store.upsert_workflow(off);
    let key = cluster_key()?;
    let deliver = |uri: &str, body: String| -> Result<Request<Body>, axum::http::Error> {
        post(uri)
            .header(CLUSTER_KEY_HEADER, key.as_str())
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body))
    };
    let email = serde_json::json!({ "to": format!("workflow-{address}@in.example.com"), "subject": "Disk full" });

    let answers = vec![
        (
            serde_json::json!({ "secretKey": format!(" {} ", address.to_uppercase()), "email": email }),
            "Scheduled",
        ),
        // An address that cannot be a workflow's is no workflow, before the email is read.
        (serde_json::json!({ "secretKey": 5 }), "NoWorkflow"),
        (
            serde_json::json!({ "secretKey": "not-a-uuid" }),
            "NoWorkflow",
        ),
        (
            serde_json::json!({ "secretKey": "0e3f6a2c-1b2d-4c5e-8f90-0000000000ff", "email": {} }),
            "NoWorkflow",
        ),
        (
            serde_json::json!({ "secretKey": "0e3f6a2c-1b2d-4c5e-8f90-000000000001", "email": {} }),
            "NotIncomingEmailTrigger",
        ),
        (
            serde_json::json!({ "secretKey": "0e3f6a2c-1b2d-4c5e-8f90-000000000002", "email": {} }),
            "WorkflowArchived",
        ),
        (
            serde_json::json!({ "secretKey": "0e3f6a2c-1b2d-4c5e-8f90-000000000003", "email": {} }),
            "WorkflowDisabled",
        ),
    ];
    for (body, status) in answers {
        let answer = send(
            &f.app,
            deliver("/workflow/incoming-email/deliver", body.to_string())?,
        )
        .await?;
        assert_eq!(answer.status, StatusCode::OK, "{body}");
        assert_eq!(
            answer.json()?,
            serde_json::json!({ "status": status }),
            "{body}"
        );
    }
    let job = f_job(&f.queue)?;
    assert_eq!(job.request.data["subject"], Value::from("Disk full"));
    assert!(!js_json::stringify(&job.request.data).contains(address));
    assert!(!job.request.is_test_run);

    for email in [Value::Null, serde_json::json!([]), Value::from("mail")] {
        let body = serde_json::json!({ "secretKey": address, "email": email });
        let answer = send(
            &f.app,
            deliver("/workflow/incoming-email/deliver", body.to_string())?,
        )
        .await?;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(answer.message()?, "The email to deliver is missing.");
    }
    // Node delivers at /workflow/incoming-email/deliver only.
    let elsewhere = send(
        &f.app,
        deliver("/workflow/incoming-email/trigger", "{}".to_string())?,
    )
    .await?;
    assert_eq!(elsewhere.status, StatusCode::NOT_FOUND);
    assert!(f.queue.queued_jobs().is_empty());
    Ok(())
}

fn queued_ids(queue: &InMemoryWorkflowQueue) -> Vec<String> {
    let mut ids = Vec::new();
    while let Some(job) = queue.pop_front() {
        ids.push(job.request.workflow_id);
    }
    ids.sort();
    ids
}

// Common/Server/Types/Workflow/Components/BaseModel/OnTriggerBaseModel.ts init,
// initTrigger and isUpdateWatched, and Common/Types/Workflow/WatchedFields.ts.
#[tokio::test]
async fn record_events_start_workflows_as_node_does() -> TestResult {
    let f = fixture();
    let listening = [
        ("a-none", None),
        ("b-false", Some(serde_json::json!({ "title": false }))),
        ("c-other", Some(serde_json::json!({ "description": true }))),
        ("d-text", Some(Value::from(r#"{"title":true}"#))),
        ("e-not-json", Some(Value::from("not json"))),
        (
            "f-relation",
            Some(serde_json::json!({ "currentIncidentState": true })),
        ),
        (
            "g-custom",
            Some(serde_json::json!({ "customFields.Region": true })),
        ),
        (
            "h-unnamed",
            Some(serde_json::json!({ "customFields.": true })),
        ),
        (
            "i-custom-other",
            Some(serde_json::json!({ "customFields.Other": true })),
        ),
        ("j-number", Some(serde_json::json!(5))),
        ("m-list", Some(serde_json::json!(["title"]))),
        (
            "n-both",
            Some(
                serde_json::json!({ "currentIncidentState": true, "currentIncidentStateId": true }),
            ),
        ),
    ];
    for (id, listen_on) in &listening {
        let mut wf = make_wf(id, "incident-on-update");
        if let Some(listen_on) = listen_on {
            wf.trigger_arguments
                .insert("listen-on".to_string(), listen_on.clone());
        }
        f.store.upsert_workflow(wf);
    }
    let key = cluster_key()?;
    let event = |uri: &str, body: Value| -> Result<Request<Body>, axum::http::Error> {
        post(uri)
            .header(CLUSTER_KEY_HEADER, key.as_str())
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
    };
    let update = "/workflow/model/proj-1/incident/on-update";
    let ids = |names: &[&str]| {
        names
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>()
    };

    let heard = vec![
        (
            serde_json::json!({ "data": { "miscData": {
                "updatedFields": { "title": 1, "currentIncidentStateId": 1, "customFields": 1 },
                "updatedCustomFields": ["Region"]
            } } }),
            ids(&[
                "a-none",
                "b-false",
                "d-text",
                "f-relation",
                "g-custom",
                "j-number",
                "n-both",
            ]),
        ),
        // Heard only where watched, with no changes named: nothing hears it.
        (
            serde_json::json!({ "data": { "miscData": { "heardOnlyWhereWatched": true, "updatedFields": {} } } }),
            ids(&[]),
        ),
        // No changes named at all: every workflow hears it, its listen-on unread.
        (
            serde_json::json!({ "data": {} }),
            ids(&[
                "a-none",
                "b-false",
                "c-other",
                "d-text",
                "e-not-json",
                "f-relation",
                "g-custom",
                "h-unnamed",
                "i-custom-other",
                "j-number",
                "m-list",
                "n-both",
            ]),
        ),
        // Custom fields changed, without saying which.
        (
            serde_json::json!({ "data": { "miscData": { "updatedFields": { "customFields": 1 }, "updatedCustomFields": "Region" } } }),
            ids(&["a-none", "g-custom", "i-custom-other", "j-number"]),
        ),
    ];
    for (body, expected) in heard {
        let answer = send(&f.app, event(update, body.clone())?).await?;
        assert_eq!(answer.status, StatusCode::OK, "{body}");
        assert_eq!(answer.json()?, serde_json::json!({ "status": "Triggered" }));
        assert_eq!(queued_ids(&f.queue), expected, "{body}");
    }

    // Create-or-update: started with what happened, and not by an update made while
    // creating; the data is handed on as it came.
    f.store
        .upsert_workflow(make_wf("k-either", "incident-on-create-or-update"));
    f.store
        .upsert_workflow(make_wf("l-create", "incident-on-create"));
    let create = send(
        &f.app,
        event(
            "/workflow/model/proj-1/incident/on-create",
            serde_json::json!({ "data": [1] }),
        )?,
    )
    .await?;
    assert_eq!(create.json()?, serde_json::json!({ "status": "Triggered" }));
    let mut jobs = f.queue.queued_jobs();
    jobs.sort_by(|a, b| a.request.workflow_id.cmp(&b.request.workflow_id));
    let data: Vec<Value> = jobs
        .iter()
        .map(|job| job.request.data.clone().into())
        .collect();
    assert_eq!(
        data,
        vec![
            serde_json::json!({ "data": [1], "what-happened": "created" }),
            serde_json::json!({ "data": [1] })
        ]
    );
    let _ = queued_ids(&f.queue);
    send(
        &f.app,
        event(update, serde_json::json!({ "isPartOfCreate": true }))?,
    )
    .await?;
    assert!(!queued_ids(&f.queue).contains(&"k-either".to_string()));
    send(
        &f.app,
        event(update, serde_json::json!({ "isPartOfCreate": "true" }))?,
    )
    .await?;
    let either: Vec<Value> = f
        .queue
        .queued_jobs()
        .into_iter()
        .filter(|job| job.request.workflow_id == "k-either")
        .map(|job| job.request.data.into())
        .collect();
    assert_eq!(
        either,
        vec![serde_json::json!({ "what-happened": "updated" })]
    );
    let _ = queued_ids(&f.queue);

    // Node has a route only for a table's own triggers, and answers any other before
    // the cluster key is asked for.
    for uri in [
        "/workflow/model/proj-1/email-log/on-update",
        "/workflow/model/proj-1/incident/on-create-or-update",
        "/workflow/model/proj-1/no-such-model/on-create",
    ] {
        let answer = send(&f.app, post(uri).body(Body::empty())?).await?;
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(answer.message()?, format!("Page not found - {uri}"));
    }
    let no_key = send(
        &f.app,
        post("/workflow/model/proj-1/email-log/on-create").body(Body::empty())?,
    )
    .await?;
    assert_eq!(no_key.status, StatusCode::BAD_REQUEST);
    Ok(())
}

/// A store that is down: every call fails.
#[derive(Debug)]
struct DownStore;

fn down() -> ou_workflow::WorkflowError {
    ou_workflow::WorkflowError::Internal("store down".to_string())
}

#[async_trait::async_trait]
impl ou_workflow::WorkflowStore for DownStore {
    async fn get_workflow(
        &self,
        _: &str,
    ) -> Result<Option<WorkflowDefinition>, ou_workflow::WorkflowError> {
        Err(down())
    }
    async fn find_workflow_by_webhook_key(
        &self,
        _: &str,
    ) -> Result<Option<WorkflowDefinition>, ou_workflow::WorkflowError> {
        Err(down())
    }
    async fn find_workflow_by_incoming_email_key(
        &self,
        _: &str,
    ) -> Result<Option<WorkflowDefinition>, ou_workflow::WorkflowError> {
        Err(down())
    }
    async fn find_workflows_by_triggers(
        &self,
        _: &str,
        _: &[String],
    ) -> Result<Vec<WorkflowDefinition>, ou_workflow::WorkflowError> {
        Err(down())
    }
    async fn list_variables(
        &self,
        _: &str,
        _: &str,
    ) -> Result<Vec<ou_workflow::WorkflowVariable>, ou_workflow::WorkflowError> {
        Err(down())
    }
    async fn save_log(
        &self,
        _: ou_workflow::WorkflowLogRecord,
    ) -> Result<(), ou_workflow::WorkflowError> {
        Err(down())
    }
    async fn get_log(
        &self,
        _: &str,
    ) -> Result<Option<ou_workflow::WorkflowLogRecord>, ou_workflow::WorkflowError> {
        Err(down())
    }
    async fn take_waiting_run(
        &self,
        _: &str,
        _: chrono::DateTime<chrono::Utc>,
    ) -> Result<Option<ou_workflow::WorkflowLogRecord>, ou_workflow::WorkflowError> {
        Err(down())
    }
    async fn list_logs_for_workflow(
        &self,
        _: &str,
        _: usize,
    ) -> Result<Vec<ou_workflow::WorkflowLogRecord>, ou_workflow::WorkflowError> {
        Err(down())
    }
    async fn find_stuck_log_ids(
        &self,
        _: ou_workflow::WorkflowStatus,
        _: chrono::DateTime<chrono::Utc>,
        _: Option<&str>,
        _: usize,
    ) -> Result<Vec<String>, ou_workflow::WorkflowError> {
        Err(down())
    }
    async fn mark_timed_out_atomic(
        &self,
        _: &str,
        _: ou_workflow::WorkflowStatus,
        _: &str,
        _: bool,
        _: chrono::DateTime<chrono::Utc>,
    ) -> Result<bool, ou_workflow::WorkflowError> {
        Err(down())
    }
    async fn is_done_once(&self, _: &str) -> Result<bool, ou_workflow::WorkflowError> {
        Err(down())
    }
    async fn record_done_once(&self, _: &str) -> Result<(), ou_workflow::WorkflowError> {
        Err(down())
    }
}

// What each route answers when its store or queue fails: Node's error handler tells a
// webhook's sender that something failed, and the log what; the record route has already
// answered Triggered, so it only logs, and still starts the runs it can (Promise.all).
#[tokio::test]
async fn store_and_queue_failures_are_answered_or_logged() -> TestResult {
    let down_app = build_router(state_with(
        TEST_CLUSTER_KEY,
        Arc::new(DownStore),
        Arc::new(InMemoryWorkflowQueue::default()),
        Arc::new(InMemoryBaseModelStore::default()),
    ));
    let key = cluster_key()?;
    let unexplained = json!({ "error": "The server ran into a problem it could not explain, so this did not finish. Try again in a moment." });
    let json_post = |uri: &str| post(uri).header(header::CONTENT_TYPE, "application/json");
    let webhook = send(
        &down_app,
        json_post("/workflow/trigger/sec-x").body(Body::from("{}"))?,
    )
    .await?;
    assert_eq!(webhook.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(webhook.json()?, unexplained);
    let huntress = send(
        &down_app,
        json_post("/workflow/huntress/sec-x").body(Body::from("{}"))?,
    )
    .await?;
    assert_eq!(huntress.status, StatusCode::INTERNAL_SERVER_ERROR);
    let record = send(
        &down_app,
        json_post("/workflow/model/proj-1/incident/on-create")
            .header(CLUSTER_KEY_HEADER, key.as_str())
            .body(Body::from("{}"))?,
    )
    .await?;
    assert_eq!(record.json()?, serde_json::json!({ "status": "Triggered" }));

    let store = Arc::new(InMemoryWorkflowStore::default());
    store.upsert_workflow(make_wf("wh", "webhook"));
    store.upsert_workflow(make_wf("first", "incident-on-create"));
    store.upsert_workflow(make_wf("second", "incident-on-create"));
    let queue = Arc::new(ScriptedQueue::default());
    queue.failures.lock().extend([
        ou_workflow::WorkflowError::Internal("queue down".to_string()),
        ou_workflow::WorkflowError::Internal("queue down".to_string()),
    ]);
    let app = build_router(state_with(
        TEST_CLUSTER_KEY,
        store,
        Arc::clone(&queue) as Arc<dyn ou_workflow::WorkflowQueue>,
        Arc::new(InMemoryBaseModelStore::default()),
    ));
    let webhook = send(
        &app,
        json_post("/workflow/trigger/sec-wh").body(Body::from("{}"))?,
    )
    .await?;
    assert_eq!(webhook.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(webhook.json()?, unexplained);
    let record = send(
        &app,
        json_post("/workflow/model/proj-1/incident/on-create")
            .header(CLUSTER_KEY_HEADER, key.as_str())
            .body(Body::from("{}"))?,
    )
    .await?;
    assert_eq!(record.json()?, serde_json::json!({ "status": "Triggered" }));
    assert_eq!(queue.jobs.lock().len(), 1);
    Ok(())
}

// Common/Server/Utils/WebhookVerification.ts: requests that are almost a handshake
// are ordinary requests, and start the workflow.
#[tokio::test]
async fn near_handshakes_start_the_workflow() -> TestResult {
    let f = fixture();
    f.store.upsert_workflow(make_wf("wh", "webhook"));
    let event_grid = |body: Value| -> Result<Request<Body>, axum::http::Error> {
        post("/workflow/trigger/sec-wh")
            .header("aeg-event-type", "SubscriptionValidation")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
    };
    let validation = serde_json::json!({
        "eventType": "Microsoft.EventGrid.SubscriptionValidationEvent",
        "data": { "validationCode": "code-1" }
    });
    let near = vec![
        event_grid(serde_json::json!([validation, validation]))?,
        event_grid(
            serde_json::json!([{ "eventType": "Other", "data": { "validationCode": "code-1" } }]),
        )?,
        post("/workflow/trigger/sec-wh")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                r#"{"type":"url_verification","challenge":"not a token"}"#,
            ))?,
        // Graph's token comes with a body the parsers left empty, and no other.
        post("/workflow/trigger/sec-wh?validationToken=ok")
            .header(header::CONTENT_TYPE, "text/plain")
            .body(Body::from("hello"))?,
        post("/workflow/trigger/sec-wh?validationToken=ok")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("[1]"))?,
    ];
    for request in near {
        let answer = send(&f.app, request).await?;
        assert_eq!(answer.status, StatusCode::OK);
        assert!(f.queue.pop_front().is_some());
    }
    let answer = send(&f.app, event_grid(serde_json::json!([validation]))?).await?;
    assert_eq!(
        answer.json()?,
        serde_json::json!({ "validationResponse": "code-1" })
    );

    // An OPTIONS that is no CloudEvents validation is answered, and starts nothing.
    for origin in [None, Some("")] {
        let mut request = Request::builder()
            .method(Method::OPTIONS)
            .uri("/workflow/trigger/sec-wh");
        if let Some(origin) = origin {
            request = request.header("webhook-request-origin", origin);
        }
        let answer = send(&f.app, request.body(Body::empty())?).await?;
        assert_eq!(answer.status, StatusCode::OK);
        assert_eq!(answer.header("webhook-allowed-origin"), None);
    }
    assert!(f.queue.queued_jobs().is_empty());

    // A body the parsers left as nothing at all is an empty one.
    let query = JsObject::from([("validationToken", "ok".into())]);
    assert_eq!(
        ou_workflow::recognize_webhook_handshake(
            &Method::POST,
            &HeaderMap::new(),
            &query,
            &JsValue::Null
        ),
        Some(ou_workflow::WebhookHandshakeAnswer::Text("ok".to_string()))
    );
    // Only POST, GET and OPTIONS carry handshakes.
    assert_eq!(
        ou_workflow::recognize_webhook_handshake(
            &Method::PUT,
            &HeaderMap::new(),
            &query,
            &JsValue::Null
        ),
        None
    );
    Ok(())
}

// StepSamples.ts: only the steps asked for, with what may not be shown masked.
#[tokio::test]
async fn step_samples_name_only_the_steps_asked_for() -> TestResult {
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let models = Arc::new(InMemoryBaseModelStore::default());
    store.upsert_workflow(make_wf(WF_1, "manual"));
    let mut log = run_log("log-1", "proj-1", WF_1, serde_json::json!({}));
    let step = |node_id: &str, return_values: Value| ou_workflow::WorkflowStepTraceEntry {
        node_id: node_id.to_string(),
        component_id: "log".to_string(),
        status: "Success".to_string(),
        execute_port: "out".to_string(),
        return_values: return_values.into(),
        completed_at: chrono::Utc::now(),
        ..ou_workflow::WorkflowStepTraceEntry::default()
    };
    log.step_trace = [
        step(
            "t1",
            serde_json::json!({ "list": [{ "apiToken": "hidden" }, 1] }),
        ),
        step("t2", serde_json::json!({ "x": 1 })),
    ]
    .into_iter()
    .collect();
    store.save_log(log).await?;
    let app = build_router(Arc::new(member_state(&store, &queue, &models)));
    let answer = send(
        &app,
        member_post(
            &format!("/workflow/step-samples/{WF_1}"),
            Some("tok-runner"),
            Some("proj-1"),
            r#"{"componentIds":["t1"]}"#,
        )?,
    )
    .await?;
    assert_eq!(answer.status, StatusCode::OK);
    let payload = answer.json()?;
    let samples = payload["samples"]
        .as_array()
        .ok_or("samples must be an array")?;
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0]["componentId"], serde_json::json!("t1"));
    let list_sample = &samples[0]["returnValues"]["list"];
    assert_eq!(list_sample["kind"], serde_json::json!("List"));
    assert_eq!(list_sample["preview"], serde_json::json!("2 items"));
    assert!(list_sample["ranAt"].is_string());
    assert_eq!(
        list_sample["fields"],
        serde_json::json!([
            { "path": "[0]", "kind": "Object", "preview": "1 field" },
            { "path": "[0].apiToken", "kind": "Text", "isHidden": true }
        ])
    );
    Ok(())
}

// HuntressWebhookHandler: no workflow at the address, and a saved secret that is
// no base64 at all.
#[tokio::test]
async fn huntress_refuses_unknown_addresses_and_unreadable_secrets() -> TestResult {
    let f = fixture();
    let mut unreadable = huntress_workflow("h-bad");
    unreadable.webhook_signing_secret = Some("whsec_not*base64".to_string());
    f.store.upsert_workflow(unreadable);
    let body = r#"{"event_type":"incident_report.created"}"#;
    let now = chrono::Utc::now().timestamp().to_string();
    let signed = |uri: &str| -> Result<Request<Body>, Box<dyn std::error::Error>> {
        Ok(post(uri)
            .header(header::CONTENT_TYPE, "application/json")
            .header("svix-id", "m1")
            .header("svix-timestamp", now.as_str())
            .header("svix-signature", svix_signature("m1", &now, body)?)
            .body(Body::from(body))?)
    };
    let unknown = send(&f.app, signed("/workflow/huntress/no-such-key")?).await?;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    assert_eq!(unknown.message()?, "No Huntress workflow has this address.");
    let bad_secret = send(&f.app, signed("/workflow/huntress/sec-h-bad")?).await?;
    assert_eq!(bad_secret.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        bad_secret.message()?,
        "The saved signing secret is not a valid webhook secret."
    );
    Ok(())
}

/// What Node's `HuntressWebhookHandler.handle` (run over the stubs of Common's own
/// tests) answered to each event, signed and sent once and then again: the body, the
/// trigger's settings, whether the workflow is on, the status and answer, the values
/// the run started with, and the answer to the same delivery sent again. A run of one
/// character is written `{c*N}`.
const NODE_HUNTRESS_EVENTS: &[HuntressVector] = &[
    HuntressVector {
        name: "created",
        body: r#"{"event_type":"incident_report.created","id":1234,"account":{"id":5,"name":"Example MSP"},"account_id":5,"organization":{"id":4,"name":"Acme Corp"},"organization_id":4,"agent_id":12,"api_url":"https://api.huntress.io/v1/incident_reports/1234","body":"<p>Autogenerated report content.</p>","closed_at":null,"created_at":"2026-10-09T03:00:00Z","indicator_counts":{"footholds":1,"monitored_files":0,"process_detections":2,"ransomware_canaries":0,"antivirus_detections":0},"platform":"windows","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host."}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"event":"created","reportId":"1234","status":"Scheduled"}"#,
        values: Some(
            r#"{"event":"created","report-id":"1234","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host.","organization":"Acme Corp","organization-id":"4","platform":"windows","comment":"","indicator-counts":{"footholds":1,"process_detections":2},"received-at":"2026-10-09T10:00:00.000Z"}"#,
        ),
        again: Some(
            r#"{"received":true,"event":"created","reportId":"1234","duplicate":true,"message":"Received before. This event already started the workflow, so it starts nothing more."}"#,
        ),
    },
    HuntressVector {
        name: "closed",
        body: r#"{"event_type":"incident_report.closed","id":1234,"account":{"id":5,"name":"Example MSP"},"account_id":5,"organization":{"id":4,"name":"Acme Corp"},"organization_id":4,"agent_id":12,"api_url":"https://api.huntress.io/v1/incident_reports/1234","body":"<p>Autogenerated report content.</p>","closed_at":"2026-10-09T05:00:00Z","created_at":"2026-10-09T03:00:00Z","indicator_counts":{"footholds":1,"monitored_files":0,"process_detections":2,"ransomware_canaries":0,"antivirus_detections":0},"platform":"windows","severity":"critical","status":"closed","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host."}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"event":"closed","reportId":"1234","status":"Scheduled"}"#,
        values: Some(
            r#"{"event":"closed","report-id":"1234","severity":"critical","status":"closed","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host.","organization":"Acme Corp","organization-id":"4","platform":"windows","comment":"","indicator-counts":{"footholds":1,"process_detections":2},"received-at":"2026-10-09T10:00:00.000Z"}"#,
        ),
        again: Some(
            r#"{"received":true,"event":"closed","reportId":"1234","duplicate":true,"message":"Received before. This event already started the workflow, so it starts nothing more."}"#,
        ),
    },
    HuntressVector {
        name: "comment",
        body: r#"{"event_type":"incident_report.comment_added","id":1234,"account":{"id":5,"name":"Example MSP"},"account_id":5,"organization":{"id":4,"name":"Acme Corp"},"organization_id":4,"agent_id":12,"api_url":"https://api.huntress.io/v1/incident_reports/1234","body":"<p>Autogenerated report content.</p>","closed_at":null,"created_at":"2026-10-09T03:00:00Z","indicator_counts":{"footholds":1,"monitored_files":0,"process_detections":2,"ransomware_canaries":0,"antivirus_detections":0},"platform":"windows","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host.","comment":"  Isolated the host.\n "}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"event":"comment-added","reportId":"1234","status":"Scheduled"}"#,
        values: Some(
            r#"{"event":"comment-added","report-id":"1234","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host.","organization":"Acme Corp","organization-id":"4","platform":"windows","comment":"Isolated the host.","indicator-counts":{"footholds":1,"process_detections":2},"received-at":"2026-10-09T10:00:00.000Z"}"#,
        ),
        again: Some(
            r#"{"received":true,"event":"comment-added","reportId":"1234","duplicate":true,"message":"Received before. This event already started the workflow, so it starts nothing more."}"#,
        ),
    },
    HuntressVector {
        name: "finishedStatus",
        body: r#"{"event_type":"incident_report.created","id":1234,"account":{"id":5,"name":"Example MSP"},"account_id":5,"organization":{"id":4,"name":"Acme Corp"},"organization_id":4,"agent_id":12,"api_url":"https://api.huntress.io/v1/incident_reports/1234","body":"<p>Autogenerated report content.</p>","closed_at":null,"created_at":"2026-10-09T03:00:00Z","indicator_counts":{"footholds":1,"monitored_files":0,"process_detections":2,"ransomware_canaries":0,"antivirus_detections":0},"platform":"windows","severity":"critical","status":" Partner_Dismissed ","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host."}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"event":"closed","reportId":"1234","status":"Scheduled"}"#,
        values: Some(
            r#"{"event":"closed","report-id":"1234","severity":"critical","status":"partner_dismissed","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host.","organization":"Acme Corp","organization-id":"4","platform":"windows","comment":"","indicator-counts":{"footholds":1,"process_detections":2},"received-at":"2026-10-09T10:00:00.000Z"}"#,
        ),
        again: Some(
            r#"{"received":true,"event":"closed","reportId":"1234","duplicate":true,"message":"Received before. This event already started the workflow, so it starts nothing more."}"#,
        ),
    },
    HuntressVector {
        name: "sparse",
        body: r#"{"event_type":"incident_report.created","id":"77"}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"event":"created","reportId":"77","status":"Scheduled"}"#,
        values: Some(
            r#"{"event":"created","report-id":"77","severity":"","status":"","subject":"","summary":"","organization":"","organization-id":"","platform":"","comment":"","indicator-counts":{},"received-at":"2026-10-09T10:00:00.000Z"}"#,
        ),
        again: Some(
            r#"{"received":true,"event":"created","reportId":"77","duplicate":true,"message":"Received before. This event already started the workflow, so it starts nothing more."}"#,
        ),
    },
    HuntressVector {
        name: "escalation",
        body: r#"{"event_type":"escalation.created","id":84938}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"eventType":"escalation.created","message":"Received. Only incident report events start this workflow, so this event changes nothing."}"#,
        values: None,
        again: None,
    },
    HuntressVector {
        name: "spacedType",
        body: r#"{"event_type":"  incident_report.created  ","id":1}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"eventType":"incident_report.created","message":"Received. Only incident report events start this workflow, so this event changes nothing."}"#,
        values: None,
        again: None,
    },
    HuntressVector {
        name: "longType",
        body: r#"{"event_type":"{x*150}","id":1}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"eventType":"{x*100}","message":"Received. Only incident report events start this workflow, so this event changes nothing."}"#,
        values: None,
        again: None,
    },
    HuntressVector {
        name: "array",
        body: r#"[{"event_type":"incident_report.created","id":1}]"#,
        settings: r#"{}"#,
        enabled: true,
        status: 400,
        answer: r#"{"message":"The request body is not a JSON object."}"#,
        values: None,
        again: None,
    },
    HuntressVector {
        name: "noType",
        body: r#"{"id":1}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 400,
        answer: r#"{"message":"The request body has no event_type."}"#,
        values: None,
        again: None,
    },
    HuntressVector {
        name: "blankType",
        body: r#"{"event_type":" \t ","id":1}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 400,
        answer: r#"{"message":"The request body has no event_type."}"#,
        values: None,
        again: None,
    },
    HuntressVector {
        name: "numberType",
        body: r#"{"event_type":5,"id":1}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 400,
        answer: r#"{"message":"The request body has no event_type."}"#,
        values: None,
        again: None,
    },
    HuntressVector {
        name: "noId",
        body: r#"{"event_type":"incident_report.created"}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 400,
        answer: r#"{"message":"The incident_report.created event has no incident report id."}"#,
        values: None,
        again: None,
    },
    HuntressVector {
        name: "zeroLedId",
        body: r#"{"event_type":"incident_report.created","id":"0012"}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 400,
        answer: r#"{"message":"The incident_report.created event has no incident report id."}"#,
        values: None,
        again: None,
    },
    HuntressVector {
        name: "zeroId",
        body: r#"{"event_type":"incident_report.created","id":0}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 400,
        answer: r#"{"message":"The incident_report.created event has no incident report id."}"#,
        values: None,
        again: None,
    },
    HuntressVector {
        name: "fractionId",
        body: r#"{"event_type":"incident_report.created","id":12.5}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 400,
        answer: r#"{"message":"The incident_report.created event has no incident report id."}"#,
        values: None,
        again: None,
    },
    HuntressVector {
        name: "negativeId",
        body: r#"{"event_type":"incident_report.created","id":-3}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 400,
        answer: r#"{"message":"The incident_report.created event has no incident report id."}"#,
        values: None,
        again: None,
    },
    HuntressVector {
        name: "unsafeId",
        body: r#"{"event_type":"incident_report.created","id":9007199254740993}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 400,
        answer: r#"{"message":"The incident_report.created event has no incident report id."}"#,
        values: None,
        again: None,
    },
    HuntressVector {
        name: "longStringId",
        body: r#"{"event_type":"incident_report.created","id":"12345678901234567890"}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 400,
        answer: r#"{"message":"The incident_report.created event has no incident report id."}"#,
        values: None,
        again: None,
    },
    HuntressVector {
        name: "wordId",
        body: r#"{"event_type":"incident_report.created","id":"12a"}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 400,
        answer: r#"{"message":"The incident_report.created event has no incident report id."}"#,
        values: None,
        again: None,
    },
    HuntressVector {
        name: "boolId",
        body: r#"{"event_type":"incident_report.created","id":true}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 400,
        answer: r#"{"message":"The incident_report.created event has no incident report id."}"#,
        values: None,
        again: None,
    },
    HuntressVector {
        name: "floatIntId",
        body: r#"{"event_type":"incident_report.created","id":12.0,"organization_id":1e3}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"event":"created","reportId":"12","status":"Scheduled"}"#,
        values: Some(
            r#"{"event":"created","report-id":"12","severity":"","status":"","subject":"","summary":"","organization":"","organization-id":"1000","platform":"","comment":"","indicator-counts":{},"received-at":"2026-10-09T10:00:00.000Z"}"#,
        ),
        again: Some(
            r#"{"received":true,"event":"created","reportId":"12","duplicate":true,"message":"Received before. This event already started the workflow, so it starts nothing more."}"#,
        ),
    },
    HuntressVector {
        name: "spacedStringId",
        body: r#"{"event_type":"incident_report.created","id":" 42 ","organization":{"id":"0","name":"  Acme  Corp  "},"organization_id":"9"}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"event":"created","reportId":"42","status":"Scheduled"}"#,
        values: Some(
            r#"{"event":"created","report-id":"42","severity":"","status":"","subject":"","summary":"","organization":"Acme  Corp","organization-id":"9","platform":"","comment":"","indicator-counts":{},"received-at":"2026-10-09T10:00:00.000Z"}"#,
        ),
        again: Some(
            r#"{"received":true,"event":"created","reportId":"42","duplicate":true,"message":"Received before. This event already started the workflow, so it starts nothing more."}"#,
        ),
    },
    HuntressVector {
        name: "nineteenDigits",
        body: r#"{"event_type":"incident_report.created","id":"1234567890123456789","organization":"Acme","organization_id":[3]}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"event":"created","reportId":"1234567890123456789","status":"Scheduled"}"#,
        values: Some(
            r#"{"event":"created","report-id":"1234567890123456789","severity":"","status":"","subject":"","summary":"","organization":"","organization-id":"","platform":"","comment":"","indicator-counts":{},"received-at":"2026-10-09T10:00:00.000Z"}"#,
        ),
        again: Some(
            r#"{"received":true,"event":"created","reportId":"1234567890123456789","duplicate":true,"message":"Received before. This event already started the workflow, so it starts nothing more."}"#,
        ),
    },
    HuntressVector {
        name: "severities",
        body: r#"{"event_type":"incident_report.created","id":1234,"account":{"id":5,"name":"Example MSP"},"account_id":5,"organization":{"id":4,"name":"Acme Corp"},"organization_id":4,"agent_id":12,"api_url":"https://api.huntress.io/v1/incident_reports/1234","body":"<p>Autogenerated report content.</p>","closed_at":null,"created_at":"2026-10-09T03:00:00Z","indicator_counts":{"footholds":1,"monitored_files":0,"process_detections":2,"ransomware_canaries":0,"antivirus_detections":0},"platform":" {p*70}","severity":" HIGH ","status":"  Sent  ","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host."}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"event":"created","reportId":"1234","status":"Scheduled"}"#,
        values: Some(
            r#"{"event":"created","report-id":"1234","severity":"high","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host.","organization":"Acme Corp","organization-id":"4","platform":"{p*63}…","comment":"","indicator-counts":{"footholds":1,"process_detections":2},"received-at":"2026-10-09T10:00:00.000Z"}"#,
        ),
        again: Some(
            r#"{"received":true,"event":"created","reportId":"1234","duplicate":true,"message":"Received before. This event already started the workflow, so it starts nothing more."}"#,
        ),
    },
    HuntressVector {
        name: "unknownSeverity",
        body: r#"{"event_type":"incident_report.created","id":1234,"account":{"id":5,"name":"Example MSP"},"account_id":5,"organization":{"id":4,"name":"Acme Corp"},"organization_id":4,"agent_id":12,"api_url":"https://api.huntress.io/v1/incident_reports/1234","body":"<p>Autogenerated report content.</p>","closed_at":null,"created_at":"2026-10-09T03:00:00Z","indicator_counts":{"footholds":1,"monitored_files":0,"process_detections":2,"ransomware_canaries":0,"antivirus_detections":0},"platform":5,"severity":"urgent","status":"sent","subject":"","summary":"   "}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"event":"created","reportId":"1234","status":"Scheduled"}"#,
        values: Some(
            r#"{"event":"created","report-id":"1234","severity":"","status":"sent","subject":"","summary":"","organization":"Acme Corp","organization-id":"4","platform":"","comment":"","indicator-counts":{"footholds":1,"process_detections":2},"received-at":"2026-10-09T10:00:00.000Z"}"#,
        ),
        again: Some(
            r#"{"received":true,"event":"created","reportId":"1234","duplicate":true,"message":"Received before. This event already started the workflow, so it starts nothing more."}"#,
        ),
    },
    HuntressVector {
        name: "numberSeverity",
        body: r#"{"event_type":"incident_report.created","id":1234,"account":{"id":5,"name":"Example MSP"},"account_id":5,"organization":{"id":4,"name":"Acme Corp"},"organization_id":4,"agent_id":12,"api_url":"https://api.huntress.io/v1/incident_reports/1234","body":"<p>Autogenerated report content.</p>","closed_at":null,"created_at":"2026-10-09T03:00:00Z","indicator_counts":{"footholds":1,"monitored_files":0,"process_detections":2,"ransomware_canaries":0,"antivirus_detections":0},"platform":"windows","severity":5,"status":"sent","subject":null,"summary":"Huntress detected a malicious scheduled task on this host.","comment":7}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"event":"created","reportId":"1234","status":"Scheduled"}"#,
        values: Some(
            r#"{"event":"created","report-id":"1234","severity":"","status":"sent","subject":"","summary":"Huntress detected a malicious scheduled task on this host.","organization":"Acme Corp","organization-id":"4","platform":"windows","comment":"","indicator-counts":{"footholds":1,"process_detections":2},"received-at":"2026-10-09T10:00:00.000Z"}"#,
        ),
        again: Some(
            r#"{"received":true,"event":"created","reportId":"1234","duplicate":true,"message":"Received before. This event already started the workflow, so it starts nothing more."}"#,
        ),
    },
    HuntressVector {
        name: "longSubject",
        body: r#"{"event_type":"incident_report.created","id":1234,"account":{"id":5,"name":"Example MSP"},"account_id":5,"organization":{"id":4,"name":"Acme Corp"},"organization_id":4,"agent_id":12,"api_url":"https://api.huntress.io/v1/incident_reports/1234","body":"<p>Autogenerated report content.</p>","closed_at":null,"created_at":"2026-10-09T03:00:00Z","indicator_counts":{"footholds":1,"monitored_files":0,"process_detections":2,"ransomware_canaries":0,"antivirus_detections":0},"platform":"windows","severity":"critical","status":"sent","subject":"{a*290}               bbbbbbbbbb","summary":"{s*20000}"}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"event":"created","reportId":"1234","status":"Scheduled"}"#,
        values: Some(
            r#"{"event":"created","report-id":"1234","severity":"critical","status":"sent","subject":"{a*290}…","summary":"{s*20000}","organization":"Acme Corp","organization-id":"4","platform":"windows","comment":"","indicator-counts":{"footholds":1,"process_detections":2},"received-at":"2026-10-09T10:00:00.000Z"}"#,
        ),
        again: Some(
            r#"{"received":true,"event":"created","reportId":"1234","duplicate":true,"message":"Received before. This event already started the workflow, so it starts nothing more."}"#,
        ),
    },
    HuntressVector {
        name: "longSummary",
        body: r#"{"event_type":"incident_report.created","id":1234,"account":{"id":5,"name":"Example MSP"},"account_id":5,"organization":{"id":4,"name":"Acme Corp"},"organization_id":4,"agent_id":12,"api_url":"https://api.huntress.io/v1/incident_reports/1234","body":"<p>Autogenerated report content.</p>","closed_at":null,"created_at":"2026-10-09T03:00:00Z","indicator_counts":{"footholds":1,"monitored_files":0,"process_detections":2,"ransomware_canaries":0,"antivirus_detections":0},"platform":"windows","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"  {s*20001}  ","comment":"{c*20001}"}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"event":"created","reportId":"1234","status":"Scheduled"}"#,
        values: Some(
            r#"{"event":"created","report-id":"1234","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"{s*19999}…","organization":"Acme Corp","organization-id":"4","platform":"windows","comment":"{c*19999}…","indicator-counts":{"footholds":1,"process_detections":2},"received-at":"2026-10-09T10:00:00.000Z"}"#,
        ),
        again: Some(
            r#"{"received":true,"event":"created","reportId":"1234","duplicate":true,"message":"Received before. This event already started the workflow, so it starts nothing more."}"#,
        ),
    },
    HuntressVector {
        name: "indicators",
        body: r#"{"event_type":"incident_report.created","id":1234,"account":{"id":5,"name":"Example MSP"},"account_id":5,"organization":{"id":4,"name":"Acme Corp"},"organization_id":4,"agent_id":12,"api_url":"https://api.huntress.io/v1/incident_reports/1234","body":"<p>Autogenerated report content.</p>","closed_at":null,"created_at":"2026-10-09T03:00:00Z","indicator_counts":{"footholds":1,"Bad":2,"zero":0,"frac":1.5,"neg":-1,"str":"3","__proto__":3,"9":4,"big":9007199254740992,"a-b":1,"{k*65}":1,"{k*64}":2},"platform":"windows","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host."}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"event":"created","reportId":"1234","status":"Scheduled"}"#,
        values: Some(
            r#"{"event":"created","report-id":"1234","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host.","organization":"Acme Corp","organization-id":"4","platform":"windows","comment":"","indicator-counts":{"9":4,"footholds":1,"{k*64}":2},"received-at":"2026-10-09T10:00:00.000Z"}"#,
        ),
        again: Some(
            r#"{"received":true,"event":"created","reportId":"1234","duplicate":true,"message":"Received before. This event already started the workflow, so it starts nothing more."}"#,
        ),
    },
    HuntressVector {
        name: "manyIndicators",
        body: r#"{"event_type":"incident_report.created","id":1234,"account":{"id":5,"name":"Example MSP"},"account_id":5,"organization":{"id":4,"name":"Acme Corp"},"organization_id":4,"agent_id":12,"api_url":"https://api.huntress.io/v1/incident_reports/1234","body":"<p>Autogenerated report content.</p>","closed_at":null,"created_at":"2026-10-09T03:00:00Z","indicator_counts":{"k01":1,"k02":2,"k03":3,"k04":4,"k05":5,"k06":6,"k07":7,"k08":8,"k09":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16,"k17":17,"k18":18,"k19":19,"k20":20,"k21":21,"k22":22,"k23":23,"k24":24,"k25":25},"platform":"windows","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host."}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"event":"created","reportId":"1234","status":"Scheduled"}"#,
        values: Some(
            r#"{"event":"created","report-id":"1234","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host.","organization":"Acme Corp","organization-id":"4","platform":"windows","comment":"","indicator-counts":{"k01":1,"k02":2,"k03":3,"k04":4,"k05":5,"k06":6,"k07":7,"k08":8,"k09":9,"k10":10,"k11":11,"k12":12,"k13":13,"k14":14,"k15":15,"k16":16,"k17":17,"k18":18,"k19":19,"k20":20},"received-at":"2026-10-09T10:00:00.000Z"}"#,
        ),
        again: Some(
            r#"{"received":true,"event":"created","reportId":"1234","duplicate":true,"message":"Received before. This event already started the workflow, so it starts nothing more."}"#,
        ),
    },
    HuntressVector {
        name: "indicatorList",
        body: r#"{"event_type":"incident_report.created","id":1234,"account":{"id":5,"name":"Example MSP"},"account_id":5,"organization":{"id":4,"name":"Acme Corp"},"organization_id":4,"agent_id":12,"api_url":"https://api.huntress.io/v1/incident_reports/1234","body":"<p>Autogenerated report content.</p>","closed_at":null,"created_at":"2026-10-09T03:00:00Z","indicator_counts":[1,2],"platform":"windows","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host."}"#,
        settings: r#"{}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"event":"created","reportId":"1234","status":"Scheduled"}"#,
        values: Some(
            r#"{"event":"created","report-id":"1234","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host.","organization":"Acme Corp","organization-id":"4","platform":"windows","comment":"","indicator-counts":{},"received-at":"2026-10-09T10:00:00.000Z"}"#,
        ),
        again: Some(
            r#"{"received":true,"event":"created","reportId":"1234","duplicate":true,"message":"Received before. This event already started the workflow, so it starts nothing more."}"#,
        ),
    },
    HuntressVector {
        name: "watchedByName",
        body: r#"{"event_type":"incident_report.created","id":1234,"account":{"id":5,"name":"Example MSP"},"account_id":5,"organization":{"id":4,"name":"Acme Corp"},"organization_id":4,"agent_id":12,"api_url":"https://api.huntress.io/v1/incident_reports/1234","body":"<p>Autogenerated report content.</p>","closed_at":null,"created_at":"2026-10-09T03:00:00Z","indicator_counts":{"footholds":1,"monitored_files":0,"process_detections":2,"ransomware_canaries":0,"antivirus_detections":0},"platform":"windows","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host."}"#,
        settings: r#"{"organizations":"  acme corp \n\n 77\nAcme Corp"}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"event":"created","reportId":"1234","status":"Scheduled"}"#,
        values: Some(
            r#"{"event":"created","report-id":"1234","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host.","organization":"Acme Corp","organization-id":"4","platform":"windows","comment":"","indicator-counts":{"footholds":1,"process_detections":2},"received-at":"2026-10-09T10:00:00.000Z"}"#,
        ),
        again: Some(
            r#"{"received":true,"event":"created","reportId":"1234","duplicate":true,"message":"Received before. This event already started the workflow, so it starts nothing more."}"#,
        ),
    },
    HuntressVector {
        name: "watchedById",
        body: r#"{"event_type":"incident_report.created","id":1234,"account":{"id":5,"name":"Example MSP"},"account_id":5,"organization":{"id":77,"name":"Other"},"organization_id":4,"agent_id":12,"api_url":"https://api.huntress.io/v1/incident_reports/1234","body":"<p>Autogenerated report content.</p>","closed_at":null,"created_at":"2026-10-09T03:00:00Z","indicator_counts":{"footholds":1,"monitored_files":0,"process_detections":2,"ransomware_canaries":0,"antivirus_detections":0},"platform":"windows","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host."}"#,
        settings: r#"{"organizations":"  acme corp \n\n 77\nAcme Corp"}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"event":"created","reportId":"1234","status":"Scheduled"}"#,
        values: Some(
            r#"{"event":"created","report-id":"1234","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host.","organization":"Other","organization-id":"77","platform":"windows","comment":"","indicator-counts":{"footholds":1,"process_detections":2},"received-at":"2026-10-09T10:00:00.000Z"}"#,
        ),
        again: Some(
            r#"{"received":true,"event":"created","reportId":"1234","duplicate":true,"message":"Received before. This event already started the workflow, so it starts nothing more."}"#,
        ),
    },
    HuntressVector {
        name: "watchedByDeprecatedId",
        body: r#"{"event_type":"incident_report.created","id":1234,"account":{"id":5,"name":"Example MSP"},"account_id":5,"organization":{"name":"Other"},"organization_id":77,"agent_id":12,"api_url":"https://api.huntress.io/v1/incident_reports/1234","body":"<p>Autogenerated report content.</p>","closed_at":null,"created_at":"2026-10-09T03:00:00Z","indicator_counts":{"footholds":1,"monitored_files":0,"process_detections":2,"ransomware_canaries":0,"antivirus_detections":0},"platform":"windows","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host."}"#,
        settings: r#"{"organizations":"77"}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"event":"created","reportId":"1234","status":"Scheduled"}"#,
        values: Some(
            r#"{"event":"created","report-id":"1234","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host.","organization":"Other","organization-id":"77","platform":"windows","comment":"","indicator-counts":{"footholds":1,"process_detections":2},"received-at":"2026-10-09T10:00:00.000Z"}"#,
        ),
        again: Some(
            r#"{"received":true,"event":"created","reportId":"1234","duplicate":true,"message":"Received before. This event already started the workflow, so it starts nothing more."}"#,
        ),
    },
    HuntressVector {
        name: "notWatched",
        body: r#"{"event_type":"incident_report.created","id":1234,"account":{"id":5,"name":"Example MSP"},"account_id":5,"organization":{"id":5,"name":"Other"},"organization_id":5,"agent_id":12,"api_url":"https://api.huntress.io/v1/incident_reports/1234","body":"<p>Autogenerated report content.</p>","closed_at":null,"created_at":"2026-10-09T03:00:00Z","indicator_counts":{"footholds":1,"monitored_files":0,"process_detections":2,"ransomware_canaries":0,"antivirus_detections":0},"platform":"windows","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host."}"#,
        settings: r#"{"organizations":"  acme corp \n\n 77\nAcme Corp"}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"event":"created","reportId":"1234","skipped":true,"message":"Received. The report's organization is not in this workflow's Only These Organizations, so it started nothing."}"#,
        values: None,
        again: None,
    },
    HuntressVector {
        name: "noOrganizationNotWatched",
        body: r#"{"event_type":"incident_report.created","id":3}"#,
        settings: r#"{"organizations":"Acme Corp"}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"event":"created","reportId":"3","skipped":true,"message":"Received. The report's organization is not in this workflow's Only These Organizations, so it started nothing."}"#,
        values: None,
        again: None,
    },
    HuntressVector {
        name: "blankFilter",
        body: r#"{"event_type":"incident_report.created","id":1234,"account":{"id":5,"name":"Example MSP"},"account_id":5,"organization":{"id":5,"name":"Other"},"organization_id":4,"agent_id":12,"api_url":"https://api.huntress.io/v1/incident_reports/1234","body":"<p>Autogenerated report content.</p>","closed_at":null,"created_at":"2026-10-09T03:00:00Z","indicator_counts":{"footholds":1,"monitored_files":0,"process_detections":2,"ransomware_canaries":0,"antivirus_detections":0},"platform":"windows","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host."}"#,
        settings: r#"{"organizations":" \n \n"}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"event":"created","reportId":"1234","status":"Scheduled"}"#,
        values: Some(
            r#"{"event":"created","report-id":"1234","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host.","organization":"Other","organization-id":"5","platform":"windows","comment":"","indicator-counts":{"footholds":1,"process_detections":2},"received-at":"2026-10-09T10:00:00.000Z"}"#,
        ),
        again: Some(
            r#"{"received":true,"event":"created","reportId":"1234","duplicate":true,"message":"Received before. This event already started the workflow, so it starts nothing more."}"#,
        ),
    },
    HuntressVector {
        name: "filterNotText",
        body: r#"{"event_type":"incident_report.created","id":1234,"account":{"id":5,"name":"Example MSP"},"account_id":5,"organization":{"id":5,"name":"Other"},"organization_id":4,"agent_id":12,"api_url":"https://api.huntress.io/v1/incident_reports/1234","body":"<p>Autogenerated report content.</p>","closed_at":null,"created_at":"2026-10-09T03:00:00Z","indicator_counts":{"footholds":1,"monitored_files":0,"process_detections":2,"ransomware_canaries":0,"antivirus_detections":0},"platform":"windows","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host."}"#,
        settings: r#"{"organizations":5}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"event":"created","reportId":"1234","status":"Scheduled"}"#,
        values: Some(
            r#"{"event":"created","report-id":"1234","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host.","organization":"Other","organization-id":"5","platform":"windows","comment":"","indicator-counts":{"footholds":1,"process_detections":2},"received-at":"2026-10-09T10:00:00.000Z"}"#,
        ),
        again: Some(
            r#"{"received":true,"event":"created","reportId":"1234","duplicate":true,"message":"Received before. This event already started the workflow, so it starts nothing more."}"#,
        ),
    },
    HuntressVector {
        name: "idNotNameMatch",
        body: r#"{"event_type":"incident_report.created","id":1234,"account":{"id":5,"name":"Example MSP"},"account_id":5,"organization":{"id":5,"name":"77"},"organization_id":4,"agent_id":12,"api_url":"https://api.huntress.io/v1/incident_reports/1234","body":"<p>Autogenerated report content.</p>","closed_at":null,"created_at":"2026-10-09T03:00:00Z","indicator_counts":{"footholds":1,"monitored_files":0,"process_detections":2,"ransomware_canaries":0,"antivirus_detections":0},"platform":"windows","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host."}"#,
        settings: r#"{"organizations":"77"}"#,
        enabled: true,
        status: 200,
        answer: r#"{"received":true,"event":"created","reportId":"1234","status":"Scheduled"}"#,
        values: Some(
            r#"{"event":"created","report-id":"1234","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host.","organization":"77","organization-id":"5","platform":"windows","comment":"","indicator-counts":{"footholds":1,"process_detections":2},"received-at":"2026-10-09T10:00:00.000Z"}"#,
        ),
        again: Some(
            r#"{"received":true,"event":"created","reportId":"1234","duplicate":true,"message":"Received before. This event already started the workflow, so it starts nothing more."}"#,
        ),
    },
    HuntressVector {
        name: "offNotWatched",
        body: r#"{"event_type":"incident_report.created","id":1234,"account":{"id":5,"name":"Example MSP"},"account_id":5,"organization":{"id":5,"name":"Other"},"organization_id":4,"agent_id":12,"api_url":"https://api.huntress.io/v1/incident_reports/1234","body":"<p>Autogenerated report content.</p>","closed_at":null,"created_at":"2026-10-09T03:00:00Z","indicator_counts":{"footholds":1,"monitored_files":0,"process_detections":2,"ransomware_canaries":0,"antivirus_detections":0},"platform":"windows","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host."}"#,
        settings: r#"{"organizations":"Acme Corp"}"#,
        enabled: false,
        status: 200,
        answer: r#"{"received":true,"event":"created","reportId":"1234","skipped":true,"message":"Received. The report's organization is not in this workflow's Only These Organizations, so it started nothing."}"#,
        values: None,
        again: None,
    },
    HuntressVector {
        name: "offWatched",
        body: r#"{"event_type":"incident_report.created","id":1234,"account":{"id":5,"name":"Example MSP"},"account_id":5,"organization":{"id":4,"name":"Acme Corp"},"organization_id":4,"agent_id":12,"api_url":"https://api.huntress.io/v1/incident_reports/1234","body":"<p>Autogenerated report content.</p>","closed_at":null,"created_at":"2026-10-09T03:00:00Z","indicator_counts":{"footholds":1,"monitored_files":0,"process_detections":2,"ransomware_canaries":0,"antivirus_detections":0},"platform":"windows","severity":"critical","status":"sent","subject":"CRITICAL - Incident on DESKTOP-ARL0EQ1 (Acme Corp)","summary":"Huntress detected a malicious scheduled task on this host."}"#,
        settings: r#"{"organizations":"Acme Corp"}"#,
        enabled: false,
        status: 503,
        answer: r#"{"message":"A request arrived while this workflow is off, so it started nothing. Turn the workflow on: Huntress sends the request again."}"#,
        values: None,
        again: None,
    },
    HuntressVector {
        name: "offNotAReport",
        body: r#"{"event_type":"escalation.created"}"#,
        settings: r#"{}"#,
        enabled: false,
        status: 200,
        answer: r#"{"received":true,"eventType":"escalation.created","message":"Received. Only incident report events start this workflow, so this event changes nothing."}"#,
        values: None,
        again: None,
    },
];

/// Node's answer while the deliveries already seen cannot be checked.
const NODE_HUNTRESS_STORE_DOWN: &str = r#"{"message":"OneUptime cannot take Huntress events right now. Huntress sends this one again."}"#;

/// The time Node received each event at: its `now`.
const NODE_HUNTRESS_RECEIVED_AT: &str = "2026-10-09T10:00:00.000Z";
