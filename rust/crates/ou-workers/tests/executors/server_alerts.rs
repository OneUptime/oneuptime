//! The Outage Notifications card's alert destinations and its Send Test
//! (#14593, #14399), against stand-ins of every receiver - never a real
//! provider:
//! - a destination's test is posted as Node posts it: a webhook signed, in
//!   Node's body; PagerDuty and Opsgenie opened and resolved at once; another
//!   OneUptime asked through its API; Slack and Teams one message - and what
//!   a receiver refused is said in its words;
//! - `ServerAlerts:TellMasterAdmins` tells each destination every finding,
//!   keeps what PagerDuty has open in `serverAlertState`'s `destinations`,
//!   and resolves again what a destination did not take when it cleared;
//! - a message never goes through one of the server's own channels that
//!   cannot send now;
//! - the Send Test texts through the server's SMS gateway and emails the
//!   Admin Notification Email and the admin who pressed it.

use crate::fixtures::{deps, mail_to, server_email, EveryFeature, Mailbox, TestResult};
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::Router;
use chrono::{Duration, Utc};
use ou_admin::health_catalogue::finding;
use ou_admin::health_findings::CHECKS_MADE;
use ou_admin::health_history::{record_check, HealthCheck};
use ou_admin::status_health::InstallationHealthLevel;
use ou_cache::LocalCacheBackend;
use ou_config::setup::InstallKind;
use ou_config::EnvSource;
use ou_db_pg::enterprise_features::{CommunityEditionFeatures, EnterpriseFeatures};
use ou_notifications::workspace_app_health::{
    MicrosoftTeamsAppSettings, SlackAppSettings, WorkspaceAppProblem, WorkspaceAppState,
};
use ou_workers::cron::HandlerError;
use ou_workers::executors::finding_alerts::{
    self, ServerAlertChannel, ServerAlertSenders, ServerSenders, NO_MASTER_ADMIN_DEVICE,
};
use ou_workers::executors::server_alert_destinations::{
    read_destinations, DestinationEndpoints, DestinationLinks, DestinationPoster,
    ServerAlertDestination, ServerAlertDestinationSender,
};
use ou_workers::executors::server_alert_subjects::{
    global_runners_outage, read_subject_signals, BackgroundWorkSignal, GlobalProbesCount,
    PostgresConnectionsSignal, SubjectSignals,
};
use ou_workers::executors::server_alert_test::{
    send_server_alert_test, test_answer, ServerAlertTestResult, NOT_AN_EMAIL, NOT_A_NUMBER,
    NO_OWN_EMAIL,
};
use ou_workers::executors::server_sending_states::{
    read_extended_channel_states, ServerSendingStates, PUSH_TURNED_OFF,
};
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use tokio::net::TcpListener;
use uuid::Uuid;

mod gone;
mod projects;

const SECRET: &str = "a webhook's shared secret";

// ============================================================================
// A receiver that keeps what it is sent
// ============================================================================

/// One request a stand-in was sent.
#[derive(Debug, Clone)]
struct Received {
    method: Method,
    /// The path and query.
    path: String,
    headers: HeaderMap,
    raw: Vec<u8>,
    body: Value,
}

impl Received {
    fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
    }
}

type Answer = Box<dyn FnMut(&Received) -> (StatusCode, Value) + Send>;

#[derive(Clone)]
struct StandIn {
    received: Arc<Mutex<Vec<Received>>>,
    answer: Arc<Mutex<Answer>>,
}

impl StandIn {
    fn take(&self) -> Vec<Received> {
        std::mem::take(&mut *self.received.lock())
    }

    fn answer_with(&self, answer: impl FnMut(&Received) -> (StatusCode, Value) + Send + 'static) {
        *self.answer.lock() = Box::new(answer);
    }
}

async fn keep(
    State(stand_in): State<StandIn>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, axum::Json<Value>) {
    let received = Received {
        method,
        path: uri
            .path_and_query()
            .map(ToString::to_string)
            .unwrap_or_default(),
        headers,
        raw: body.to_vec(),
        body: serde_json::from_slice(&body).unwrap_or(Value::Null),
    };
    let (status, answer) = (stand_in.answer.lock())(&received);
    stand_in.received.lock().push(received);
    (status, axum::Json(answer))
}

/// A receiver at `http://127.0.0.1:<port>` answering 200 `{}` until told otherwise.
async fn stand_in() -> Result<(StandIn, String), std::io::Error> {
    let stand_in = StandIn {
        received: Arc::new(Mutex::new(Vec::new())),
        answer: Arc::new(Mutex::new(Box::new(|_: &Received| {
            (StatusCode::OK, json!({}))
        }))),
    };
    let app = Router::new().fallback(keep).with_state(stand_in.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((stand_in, format!("http://{address}")))
}

// ============================================================================
// The server
// ============================================================================

/// The server's deps: status.example.com, its webhooks allowed to reach this
/// machine, and its email through `mailbox`.
fn server(pool: &PgPool, mailbox: &Arc<Mailbox>) -> ExecutorDeps {
    let (base, _cache) = deps(pool, Vec::new());
    base.with_env(EnvSource::from_pairs([
        ("HOST", "status.example.com"),
        ("HTTP_PROTOCOL", "https"),
        ("ENCRYPTION_SECRET", "an encryption secret"),
        ("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1"),
    ]))
    .with_mail_service(mail_to(pool, mailbox))
}

/// Sends to the destinations as the server does, but at once on a retry, and
/// PagerDuty, Opsgenie, Slack and Teams at `base`.
fn sender(deps: &ExecutorDeps, base: &str) -> ServerAlertDestinationSender {
    ServerAlertDestinationSender::new(deps)
        .with_poster(
            DestinationPoster::from_env(&deps.env)
                .with_retry_delays([StdDuration::ZERO, StdDuration::ZERO]),
        )
        .with_endpoints(DestinationEndpoints {
            pagerduty: [
                format!("{base}/pagerduty/v2/enqueue"),
                format!("{base}/pagerduty-eu/v2/enqueue"),
            ],
            opsgenie: [
                format!("{base}/opsgenie/v2/alerts"),
                format!("{base}/opsgenie-eu/v2/alerts"),
            ],
        })
        .with_chat_hosts_unchecked()
}

fn destination(entry: Value) -> Result<ServerAlertDestination, String> {
    read_destinations(Some(&json!([entry])))
        .into_iter()
        .next()
        .ok_or_else(|| format!("a destination of {entry}"))
}

fn links() -> DestinationLinks {
    DestinationLinks {
        origin: "https://status.example.com".to_string(),
        is_enterprise_edition: false,
    }
}

async fn create_master_admin(pool: &PgPool, email: &str) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "User" (version, email, slug, "isMasterAdmin")
           VALUES (1, $1, $2, TRUE) RETURNING _id"#,
    )
    .bind(email)
    .bind(format!("admin-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
}

async fn server_alert_state(pool: &PgPool) -> Result<Value, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "serverAlertState" FROM "GlobalConfig" WHERE _id = $1"#)
        .bind(Uuid::nil())
        .fetch_one(pool)
        .await
}

// ============================================================================
// Email and push, kept
// ============================================================================

/// Senders that keep the pushes and emails of the job's own channels.
#[derive(Debug, Default)]
struct KeptSenders {
    pushes: Mutex<Vec<String>>,
    /// The tag of each push.
    tags: Mutex<Vec<String>>,
    emails: Mutex<Vec<String>>,
}

#[async_trait]
impl ServerAlertSenders for KeptSenders {
    async fn push(&self, title: &str, _body: &str, _click_action: &str, tag: &str) -> bool {
        self.pushes.lock().push(title.to_string());
        self.tags.lock().push(tag.to_string());
        true
    }

    async fn sms(&self, _to: &str, _text: &str) -> bool {
        false
    }

    async fn email(&self, to: &str, _title: &str, _body: &str) -> bool {
        self.emails.lock().push(to.to_string());
        true
    }
}

/// Senders that nothing gets through.
#[derive(Debug)]
struct DeadSenders;

#[async_trait]
impl ServerAlertSenders for DeadSenders {
    async fn push(&self, _title: &str, _body: &str, _click_action: &str, _tag: &str) -> bool {
        false
    }

    async fn sms(&self, _to: &str, _text: &str) -> bool {
        false
    }

    async fn email(&self, _to: &str, _title: &str, _body: &str) -> bool {
        false
    }
}

// ============================================================================
// A destination's test
// ============================================================================

#[tokio::test]
async fn a_webhook_s_test_is_signed_and_in_node_s_body() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = server(&pool, &Arc::new(Mailbox::default()));
    let (receiver, base) = stand_in().await?;
    let hook = destination(json!({
        "id": "hook", "kind": "webhook", "name": "Ops", "url": format!("{base}/hooks/the-path-secret"), "secret": SECRET,
    }))?;
    let sender = sender(&deps, &base);
    let now = Utc::now();

    let result = sender
        .send_test(&hook, "status.example.com", &links(), now)
        .await;
    assert_eq!((result.took, result.said.clone()), (true, None));
    assert_eq!(result.to_json(), json!({"took": true, "said": null}));
    let received = receiver.take();
    assert_eq!(
        received.len(),
        1,
        "a webhook is never resolved: {received:?}"
    );
    let post = &received[0];
    assert_eq!(post.method, Method::POST);
    assert_eq!(post.path, "/hooks/the-path-secret");
    assert_eq!(post.header("content-type"), "application/json");
    assert_eq!(post.header("user-agent"), "OneUptime-Webhook/1.0");
    assert_eq!(post.header("x-oneuptime-event"), "server-alert.test");
    assert!(ou_http_kit::verify_sha256_signature(
        SECRET,
        &post.raw,
        post.header("x-oneuptime-signature")
    ));
    let at = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    assert_eq!(
        post.body,
        json!({
            "event": "test",
            "findingKey": format!("test-{}", now.timestamp_millis()),
            "level": "warn",
            "title": "Test of an alert destination on status.example.com",
            "words": "This is a test from the Outage Notifications card. Nothing is wrong, and it is resolved at once.",
            "fix": "",
            "adminUrl": "https://status.example.com/admin/health",
            "guideUrl": null,
            "server": "status.example.com",
            "at": at,
            "openedAt": at,
        })
    );

    // A refusal is said in the receiver's words, its address never whole;
    // a server error is tried again, twice.
    receiver.answer_with(|_| (StatusCode::BAD_REQUEST, json!({"message": "Bad signature"})));
    let refused = sender
        .send_test(&hook, "status.example.com", &links(), now)
        .await;
    assert_eq!(
        refused.to_json(),
        json!({"took": false, "said": "The receiver answered 400: Bad signature"})
    );
    assert_eq!(receiver.take().len(), 1);
    receiver.answer_with(|_| (StatusCode::SERVICE_UNAVAILABLE, json!({})));
    let down = sender
        .send_test(&hook, "status.example.com", &links(), now)
        .await;
    assert_eq!(down.said.as_deref(), Some("The receiver answered 503."));
    assert_eq!(receiver.take().len(), 3);

    // Nothing reaches this machine where the server's settings do not let it.
    let strict = ServerAlertDestinationSender::new(
        &deps
            .clone()
            .with_env(EnvSource::from_pairs([("HOST", "status.example.com")])),
    );
    let blocked = strict
        .send_test(&hook, "status.example.com", &links(), now)
        .await;
    assert_eq!(
        blocked.said.as_deref(),
        Some("Alert destination URL points to a private, loopback, or link-local address and is not allowed.")
    );
    assert!(receiver.take().is_empty());
    Ok(())
}

#[tokio::test]
async fn pagerduty_and_opsgenie_open_the_test_and_resolve_it_at_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = server(&pool, &Arc::new(Mailbox::default()));
    let (receiver, base) = stand_in().await?;
    let sender = sender(&deps, &base);
    let now = Utc::now();
    let dedup = format!(
        "oneuptime:status.example.com:test-{}",
        now.timestamp_millis()
    );

    let pagerduty = destination(json!({
        "id": "pd", "kind": "pagerDuty", "name": "PD", "key": "routing-key", "region": "eu",
    }))?;
    let result = sender
        .send_test(&pagerduty, "status.example.com", &links(), now)
        .await;
    assert_eq!(result.to_json(), json!({"took": true, "said": null}));
    let received = receiver.take();
    let paths: Vec<&str> = received.iter().map(|one| one.path.as_str()).collect();
    assert_eq!(
        paths,
        ["/pagerduty-eu/v2/enqueue", "/pagerduty-eu/v2/enqueue"]
    );
    let trigger = &received[0].body;
    assert_eq!(trigger["routing_key"], "routing-key");
    assert_eq!(trigger["event_action"], "trigger");
    assert_eq!(trigger["dedup_key"], dedup);
    assert_eq!(trigger["payload"]["severity"], "info");
    assert_eq!(trigger["payload"]["source"], "status.example.com");
    assert_eq!(
        trigger["client_url"],
        "https://status.example.com/admin/health"
    );
    assert_eq!(
        received[1].body,
        json!({"routing_key": "routing-key", "event_action": "resolve", "dedup_key": dedup})
    );

    let opsgenie = destination(json!({
        "id": "og", "kind": "opsgenie", "name": "OG", "key": "genie-key",
    }))?;
    let result = sender
        .send_test(&opsgenie, "status.example.com", &links(), now)
        .await;
    assert!(result.took, "{result:?}");
    let received = receiver.take();
    assert_eq!(received.len(), 2);
    assert_eq!(received[0].path, "/opsgenie/v2/alerts");
    assert_eq!(received[0].header("authorization"), "GenieKey genie-key");
    assert_eq!(received[0].body["alias"], dedup);
    assert_eq!(received[0].body["priority"], "P5");
    assert_eq!(received[0].body["tags"], json!(["oneuptime-server"]));
    assert_eq!(
        received[1].path,
        format!(
            "/opsgenie/v2/alerts/oneuptime%3Astatus.example.com%3Atest-{}/close?identifierType=alias",
            now.timestamp_millis()
        )
    );
    // Resolved as it clears, as Node resolves its test.
    assert_eq!(
        received[1].body,
        json!({
            "source": "OneUptime (status.example.com)",
            "note": "Cleared: Test of an alert destination on status.example.com",
        })
    );

    // Opened, but the resolve refused: taken, saying so.
    receiver.answer_with(|received| {
        if received.body["event_action"] == "resolve" {
            (
                StatusCode::BAD_REQUEST,
                json!({"message": "Invalid routing key"}),
            )
        } else {
            (StatusCode::ACCEPTED, json!({"status": "success"}))
        }
    });
    let result = sender
        .send_test(&pagerduty, "status.example.com", &links(), now)
        .await;
    assert_eq!(
        result.to_json(),
        json!({
            "took": true,
            "said": "The test was opened, but could not be resolved: The receiver answered 400: Invalid routing key",
        })
    );
    Ok(())
}

#[tokio::test]
async fn another_oneuptime_is_asked_through_its_api_with_the_project_s_key() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = server(&pool, &Arc::new(Mailbox::default()));
    let (receiver, base) = stand_in().await?;
    receiver.answer_with(|received| {
        let answer = match received.path.as_str() {
            "/api/alert-severity/get-list" => json!({"data": [{"_id": "severity-1", "order": 1}]}),
            "/api/label/get-list" => json!({"data": []}),
            "/api/label" => json!({"_id": "label-1"}),
            "/api/on-call-duty-policy/get-list" => json!({"data": [{"_id": "policy-1"}]}),
            "/api/alert" => json!({"_id": {"_type": "ObjectID", "value": "alert-1"}}),
            "/api/alert-state/get-list" => json!({"data": [{"_id": "resolved-1"}]}),
            _ => json!({"_id": "timeline-1"}),
        };
        (StatusCode::OK, answer)
    });
    let remote = destination(json!({
        "id": "remote", "kind": "remoteOneUptime", "name": "Cloud", "url": format!("{base}/"),
        "key": "project-api-key", "onCallPolicyId": "policy-1",
    }))?;
    let result = sender(&deps, &base)
        .send_test(&remote, "status.example.com", &links(), Utc::now())
        .await;
    assert_eq!(result.to_json(), json!({"took": true, "said": null}));
    let received = receiver.take();
    let paths: Vec<&str> = received.iter().map(|one| one.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/api/alert-severity/get-list",
            "/api/label/get-list",
            "/api/label",
            "/api/on-call-duty-policy/get-list",
            "/api/alert",
            "/api/alert-state/get-list",
            "/api/alert-state-timeline",
        ]
    );
    assert!(received
        .iter()
        .all(|one| one.header("apikey") == "project-api-key"));
    // Only what is not archived is picked.
    for (asked, named) in [
        (0, json!({"isArchived": false})),
        (1, json!({"name": "oneuptime-server", "isArchived": false})),
        (3, json!({"_id": "policy-1", "isArchived": false})),
    ] {
        assert_eq!(received[asked].body["query"], named);
    }
    assert_eq!(received[2].body["data"]["name"], "oneuptime-server");
    let alert = &received[4].body["data"];
    assert_eq!(
        alert["title"],
        "Test of an alert destination on status.example.com (status.example.com)"
    );
    assert_eq!(alert["alertSeverityId"], "severity-1");
    assert_eq!(alert["labels"], json!([{"_id": "label-1"}]));
    assert_eq!(alert["onCallDutyPolicies"], json!([{"_id": "policy-1"}]));
    assert_eq!(
        received[6].body,
        json!({"data": {"alertId": "alert-1", "alertStateId": "resolved-1"}})
    );

    // A project with no severity opens nothing, and says why.
    receiver.answer_with(|_| (StatusCode::OK, json!({"data": []})));
    let result = sender(&deps, &base)
        .send_test(&remote, "status.example.com", &links(), Utc::now())
        .await;
    assert_eq!(
        result.said.as_deref(),
        Some("The project has no alert severity to open the alert at.")
    );
    Ok(())
}

#[tokio::test]
async fn slack_and_teams_are_posted_one_message() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = server(&pool, &Arc::new(Mailbox::default()));
    let (receiver, base) = stand_in().await?;
    let sender = sender(&deps, &base);
    for kind in ["slack", "microsoftTeams"] {
        let chat = destination(json!({
            "id": kind, "kind": kind, "name": "Channel", "url": format!("{base}/chat/{kind}/the-secret"),
        }))?;
        let result = sender
            .send_test(&chat, "status.example.com", &links(), Utc::now())
            .await;
        assert_eq!(
            result.to_json(),
            json!({"took": true, "said": null}),
            "{kind}"
        );
        let received = receiver.take();
        assert_eq!(received.len(), 1, "{kind}: {received:?}");
        let text = received[0].body.to_string();
        assert!(
            text.contains("Test of an alert destination on status.example.com")
                && text.contains("https://status.example.com/admin/health"),
            "{kind}: {text}"
        );
    }

    // A channel's address is its credential: never said back.
    receiver.answer_with(|_| (StatusCode::NOT_FOUND, json!({"error": "no_service"})));
    let slack = destination(json!({
        "id": "slack", "kind": "slack", "name": "Channel", "url": format!("{base}/chat/slack/the-secret"),
    }))?;
    let result = sender
        .send_test(&slack, "status.example.com", &links(), Utc::now())
        .await;
    assert_eq!(
        result.to_json(),
        json!({"took": false, "said": "no_service"})
    );
    // On a server, only Slack's own hooks are posted to.
    let live = ServerAlertDestinationSender::new(&deps);
    let result = live
        .send_test(&slack, "status.example.com", &links(), Utc::now())
        .await;
    assert_eq!(
        result.said.as_deref(),
        Some("Slack Webhook URL must start with https://hooks.slack.com/services/")
    );
    Ok(())
}

// ============================================================================
// The job
// ============================================================================

fn check(checked_at: chrono::DateTime<Utc>, found: &[&str]) -> HealthCheck {
    HealthCheck {
        checked_at,
        findings: found
            .iter()
            .map(|id| finding(id, InstallationHealthLevel::Fix, InstallKind::DockerCompose).build())
            .collect(),
        checked: CHECKS_MADE.iter().map(|made| (*made).to_string()).collect(),
        unchecked: Vec::new(),
    }
}

#[tokio::test]
async fn the_job_tells_each_destination_every_finding_and_resolves_what_cleared() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = server(&pool, &Arc::new(Mailbox::default()));
    let (receiver, base) = stand_in().await?;
    create_master_admin(&pool, "admin@example.com").await?;
    let stored = json!([
        {"id": "hook", "kind": "webhook", "name": "Ops", "url": format!("{base}/hooks/in"), "secret": SECRET},
        {"id": "pd", "kind": "pagerDuty", "name": "PD", "key": "routing-key"},
    ]);
    // Kept encrypted, as the Admin Dashboard keeps it; push turned off, and
    // nothing set up for email. This server cannot read ClickHouse's disk.
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version") VALUES ($1, 1)
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "serverAlertDestinations" = $2, "disablePushNotifications" = TRUE,
               "serverAlertState" = $3
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .bind(ou_crypto::encrypt(
        &stored.to_string(),
        "an encryption secret",
    ))
    .bind(json!({"clickhouseDisk": {"told": "failing", "toldAt": "2026-12-01T00:00:00.000Z"}}))
    .execute(&pool)
    .await?;

    let now = Utc::now();
    for at in [now - Duration::minutes(5), now] {
        record_check(&pool, &check(at, &["self-heartbeat-not-taken"])).await?;
    }
    let senders = KeptSenders::default();
    let sender = sender(&deps, &base);
    let told = tell(&deps, &senders, &sender, now).await?;
    assert_eq!(told, 1);
    // Push is turned off and the email is not set up: neither is tried.
    assert!(senders.pushes.lock().is_empty());
    assert!(senders.emails.lock().is_empty());
    let received = receiver.take();
    assert_eq!(received.len(), 2, "{received:?}");
    let hook = received
        .iter()
        .find(|one| one.path == "/hooks/in")
        .ok_or("the webhook was told")?;
    assert_eq!(hook.header("x-oneuptime-event"), "server-alert.opened");
    assert_eq!(hook.body["findingKey"], "self-heartbeat-not-taken");
    assert_eq!(hook.body["level"], "fix");
    assert!(ou_http_kit::verify_sha256_signature(
        SECRET,
        &hook.raw,
        hook.header("x-oneuptime-signature")
    ));
    let trigger = received
        .iter()
        .find(|one| one.path == "/pagerduty/v2/enqueue")
        .ok_or("PagerDuty was told")?;
    assert_eq!(trigger.body["event_action"], "trigger");
    assert_eq!(trigger.body["payload"]["severity"], "critical");
    assert_eq!(
        trigger.body["dedup_key"],
        "oneuptime:status.example.com:self-heartbeat-not-taken"
    );
    let state = server_alert_state(&pool).await?;
    assert_eq!(state["clickhouseDisk"]["told"], "failing");
    assert_eq!(
        state["findings"]["self-heartbeat-not-taken"]["told"],
        "failing"
    );
    let open = &state["destinations"]["pd"]["self-heartbeat-not-taken"];
    assert!(open["openedAt"].is_string(), "{state}");
    // A webhook keeps nothing open.
    assert!(state["destinations"].get("hook").is_none(), "{state}");

    // It clears; PagerDuty does not take the resolve: kept, to resolve again.
    let cleared_at = now + Duration::minutes(5);
    for at in [cleared_at, cleared_at + Duration::minutes(5)] {
        record_check(&pool, &check(at, &[])).await?;
    }
    receiver.answer_with(|received| {
        if received.body["event_action"] == "resolve" {
            (StatusCode::INTERNAL_SERVER_ERROR, json!({}))
        } else {
            (StatusCode::OK, json!({}))
        }
    });
    let later = cleared_at + Duration::minutes(6);
    assert_eq!(tell(&deps, &senders, &sender, later).await?, 1);
    let received = receiver.take();
    assert!(received
        .iter()
        .any(|one| one.header("x-oneuptime-event") == "server-alert.cleared"));
    let state = server_alert_state(&pool).await?;
    assert_eq!(
        state["destinations"]["pd"]["self-heartbeat-not-taken"]["isResolvePending"],
        true
    );
    assert_eq!(
        state["findings"]["self-heartbeat-not-taken"]["told"],
        "working"
    );

    // The next look resolves it again first; taken, nothing is kept open.
    receiver.answer_with(|_| (StatusCode::ACCEPTED, json!({})));
    tell(&deps, &senders, &sender, later + Duration::minutes(1)).await?;
    let received = receiver.take();
    assert_eq!(received.len(), 1, "{received:?}");
    assert_eq!(
        received[0].body,
        json!({
            "routing_key": "routing-key",
            "event_action": "resolve",
            "dedup_key": "oneuptime:status.example.com:self-heartbeat-not-taken",
        })
    );
    let state = server_alert_state(&pool).await?;
    assert!(state.get("destinations").is_none(), "{state}");
    assert_eq!(state["clickhouseDisk"]["told"], "failing");
    Ok(())
}

#[tokio::test]
async fn a_message_goes_only_through_the_server_s_channels_that_can_send_now() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = server(&pool, &Arc::new(Mailbox::default()));
    create_master_admin(&pool, "admin@example.com").await?;
    server_email(&pool).await?;
    let now = Utc::now();
    for at in [now - Duration::minutes(5), now] {
        record_check(&pool, &check(at, &["self-heartbeat-not-taken"])).await?;
    }
    // Push untested and the email set up: a push, which took it, so no
    // master admin is emailed.
    let senders = KeptSenders::default();
    let sender = ServerAlertDestinationSender::new(&deps);
    assert_eq!(tell(&deps, &senders, &sender, now).await?, 1);
    assert_eq!(senders.pushes.lock().len(), 1);
    assert!(senders.emails.lock().is_empty());

    // Push turned off, and the email failing: nothing can carry what opens
    // next, so nothing is tried, and it waits for a channel.
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "disablePushNotifications" = TRUE,
               "serverSendingHealth" = '{"email": {"failingSince": "2026-12-16T00:00:00.000Z"}}'
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    let later = now + Duration::minutes(10);
    for at in [later - Duration::minutes(5), later] {
        record_check(
            &pool,
            &check(at, &["self-heartbeat-not-taken", "background-jobs-failing"]),
        )
        .await?;
    }
    let senders = KeptSenders::default();
    assert_eq!(tell(&deps, &senders, &sender, later).await?, 0);
    assert!(senders.pushes.lock().is_empty());
    assert!(senders.emails.lock().is_empty());
    let state = server_alert_state(&pool).await?;
    assert!(
        state["findings"].get("background-jobs-failing").is_none(),
        "{state}"
    );
    Ok(())
}

/// The log is the only place that says so, at every LOG_LEVEL but OFF.
#[tokio::test]
async fn the_log_says_what_no_master_admin_could_be_told_of() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = server(&pool, &Arc::new(Mailbox::default()));
    create_master_admin(&pool, "admin@example.com").await?;
    server_email(&pool).await?;
    set_email_health(
        &pool,
        json!({"email": {"failingSince": "2026-12-16T09:00:00.000Z", "lastFailure": "550 rejected"}}),
    )
    .await?;
    let now = Utc::now();
    for at in [now - Duration::minutes(5), now] {
        record_check(&pool, &check(at, &["self-heartbeat-not-taken"])).await?;
    }
    let sender = ServerAlertDestinationSender::new(&deps);
    let log = ou_testkit::CapturedLog::default();
    let listening = log.listen();
    assert_eq!(tell(&deps, &DeadSenders, &sender, now).await?, 0);
    drop(listening);

    let mut said = log.lines();
    said.retain(|line| line.contains("Master admins could not be told"));
    assert_eq!(said.len(), 2, "{said:?}");
    for line in &said {
        assert!(line.starts_with("WARN "), "{line}");
        assert!(line.ends_with(" operator_notice=true"), "{line}");
    }
    Ok(())
}

/// One look of the job, the server's own subjects standing where its
/// channels stand and nothing else read.
async fn tell(
    deps: &ExecutorDeps,
    senders: &dyn ServerAlertSenders,
    sender: &ServerAlertDestinationSender,
    now: chrono::DateTime<Utc>,
) -> Result<u64, HandlerError> {
    finding_alerts::tell_master_admins_as(
        deps,
        senders,
        sender,
        Some(&SubjectSignals::of_sending),
        now,
    )
    .await
}

// ============================================================================
// The server's own subjects
// ============================================================================

async fn set_email_health(pool: &PgPool, health: Value) -> TestResult {
    sqlx::query(r#"UPDATE "GlobalConfig" SET "serverSendingHealth" = $2 WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .bind(health)
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn email_that_stops_is_told_by_push_and_to_each_destination_and_again_when_it_works(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = server(&pool, &Arc::new(Mailbox::default()));
    let (receiver, base) = stand_in().await?;
    create_master_admin(&pool, "admin@example.com").await?;
    server_email(&pool).await?;
    sqlx::query(r#"UPDATE "GlobalConfig" SET "serverAlertDestinations" = $2 WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .bind(
            json!([{"id": "hook", "kind": "webhook", "name": "Ops", "url": format!("{base}/hooks/in"), "secret": SECRET}])
                .to_string(),
        )
        .execute(&pool)
        .await?;
    set_email_health(
        &pool,
        json!({"email": {"failingSince": "2026-12-16T09:00:00.000Z", "lastFailure": "550 rejected"}}),
    )
    .await?;
    let sender = sender(&deps, &base);
    let senders = KeptSenders::default();
    let now = Utc::now();

    // Failing at the first look: told once, by push - never by email, and
    // not to each master admin's own, which the push took.
    assert_eq!(tell(&deps, &senders, &sender, now).await?, 1);
    assert_eq!(
        *senders.pushes.lock(),
        vec!["Email from status.example.com stopped working".to_string()]
    );
    // In a browser, that it works again takes the place of this one: both are about email.
    assert_eq!(*senders.tags.lock(), ["outage:email"]);
    assert!(senders.emails.lock().is_empty());
    let received = receiver.take();
    assert_eq!(received.len(), 1, "{received:?}");
    assert_eq!(
        received[0].header("x-oneuptime-event"),
        "server-alert.opened"
    );
    assert_eq!(received[0].body["findingKey"], "outage:email");
    assert_eq!(received[0].body["level"], "fix");
    assert_eq!(
        received[0].body["words"],
        "Email from status.example.com stopped working: nobody gets email from it until it is fixed. See why in the Admin Dashboard, under Settings > Emails."
    );
    let state = server_alert_state(&pool).await?;
    assert_eq!(state["email"]["told"], "failing");
    assert!(state["email"]["since"].is_string(), "{state}");

    // Told once: the next look says nothing.
    assert_eq!(
        tell(&deps, &senders, &sender, now + Duration::minutes(5)).await?,
        0
    );
    assert!(receiver.take().is_empty());

    // It works again: told on the next look.
    set_email_health(
        &pool,
        json!({"email": {"lastSucceededAt": "2026-12-16T10:00:00.000Z"}}),
    )
    .await?;
    let senders = KeptSenders::default();
    assert_eq!(
        tell(&deps, &senders, &sender, now + Duration::minutes(10)).await?,
        1
    );
    assert_eq!(
        *senders.pushes.lock(),
        vec!["Email from status.example.com works again".to_string()]
    );
    assert_eq!(*senders.tags.lock(), ["outage:email"]);
    let received = receiver.take();
    assert_eq!(received.len(), 1, "{received:?}");
    assert_eq!(
        received[0].header("x-oneuptime-event"),
        "server-alert.cleared"
    );
    assert_eq!(received[0].body["findingKey"], "outage:email");
    let state = server_alert_state(&pool).await?;
    assert_eq!(state["email"]["told"], "working");
    assert!(state["email"].get("since").is_none(), "{state}");
    Ok(())
}

#[tokio::test]
async fn global_probes_and_background_work_are_read_from_the_server() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = Utc::now();
    // A server with no global probe has nothing to say of them.
    let signals = read_subject_signals(
        &pool,
        None,
        &LocalCacheBackend::new(10),
        None,
        &EnvSource::new(),
        &CommunityEditionFeatures,
        ServerSendingStates::default(),
        now,
    )
    .await;
    assert_eq!(signals.global_probes, None);
    assert_eq!(signals.clickhouse_disk, None);
    for (connected, name) in [("disconnected", "Probe A"), ("connected", "Probe B")] {
        sqlx::query(
            r#"INSERT INTO "Probe" ("_id", "version", "name", "key", "probeVersion", "isGlobalProbe", "connectionStatus", "slug")
               VALUES ($1, 1, $2, $3, '1.0.0', TRUE, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(name)
        .bind(Uuid::new_v4().to_string())
        .bind(connected)
        .bind(format!("probe-{}", Uuid::new_v4().simple()))
        .execute(&pool)
        .await?;
    }
    // A probe of a project's own is not counted.
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "name", "key", "probeVersion", "isGlobalProbe", "connectionStatus", "slug")
           VALUES ($1, 1, 'Own', $2, '1.0.0', FALSE, 'disconnected', $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4().to_string())
    .bind(format!("probe-{}", Uuid::new_v4().simple()))
    .execute(&pool)
    .await?;

    // No server works paging's, notifications' or the scheduled jobs' queue.
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let signals = read_subject_signals(
        &pool,
        None,
        &LocalCacheBackend::new(10),
        None,
        &EnvSource::new(),
        &CommunityEditionFeatures,
        ServerSendingStates::default(),
        now,
    )
    .await;
    assert_eq!(
        signals.global_probes,
        Some(GlobalProbesCount {
            total: 2,
            reporting: 1
        })
    );
    assert_eq!(
        signals.background_work,
        Some(BackgroundWorkSignal {
            is_failing: true,
            without_workers: vec![
                "WorkerCritical".to_string(),
                "WorkerNotifications".to_string(),
                "Worker".to_string(),
            ],
            overdue: None,
        })
    );
    // PostgreSQL's connections are read (their share is this machine's).
    let read_connections = sqlx::query_scalar::<_, i64>(
        "SELECT COALESCE(sum(numbackends), 0)::bigint FROM pg_stat_database",
    )
    .fetch_one(&pool)
    .await?;
    assert!(read_connections > 0);

    // A worker of each queue: background work runs again.
    for queue in ["WorkerCritical", "WorkerNotifications", "Worker"] {
        sqlx::query(
            r#"INSERT INTO "ou_cron_leases" ("job_name", "owner_id", "lease_expires_at")
               VALUES ($1, 'worker-1', now() + interval '1 minute')"#,
        )
        .bind(format!("queue-worker:{queue}:worker-1"))
        .execute(&pool)
        .await?;
    }
    let signals = read_subject_signals(
        &pool,
        None,
        &LocalCacheBackend::new(10),
        None,
        &EnvSource::new(),
        &CommunityEditionFeatures,
        ServerSendingStates::default(),
        now,
    )
    .await;
    assert_eq!(
        signals.background_work.map(|work| work.is_failing),
        Some(false)
    );
    Ok(())
}

#[tokio::test]
async fn background_work_that_stops_is_told_and_a_capacity_email_speaks_for_postgresql(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = server(&pool, &Arc::new(Mailbox::default()));
    create_master_admin(&pool, "admin@example.com").await?;
    server_email(&pool).await?;
    // Push turned off: each master admin's own email carries it all.
    sqlx::query(r#"UPDATE "GlobalConfig" SET "disablePushNotifications" = TRUE WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .execute(&pool)
        .await?;
    // The capacity email told them PostgreSQL's connections are nearly full.
    sqlx::query(
        r#"INSERT INTO "InstanceHealthLog" ("_id", "createdAt", "updatedAt", "version", "eventType", "status", "message", "metadata")
           VALUES ($1, NOW(), NOW(), 1, 'PostgresConnectionCapacityNotification', 'NotificationActive',
                   'PostgreSQL connections are nearly full.',
                   '{"notifiedAsCritical": true, "capacityCheck": {"setting": "pgbouncer"}}')"#,
    )
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    let stopped = |sending: ServerSendingStates| SubjectSignals {
        background_work: Some(BackgroundWorkSignal {
            is_failing: true,
            without_workers: vec!["WorkerCritical".to_string()],
            overdue: None,
        }),
        postgres_connections: Some(PostgresConnectionsSignal {
            is_failing: true,
            active_connections: 95,
            max_connections: 100,
            utilization_percent: 95,
        }),
        ..SubjectSignals::of_sending(sending)
    };
    let senders = KeptSenders::default();
    let now = Utc::now();
    let told = finding_alerts::tell_master_admins_as(
        &deps,
        &senders,
        &ServerAlertDestinationSender::new(&deps),
        Some(&stopped),
        now,
    )
    .await?;
    // Both told: background work by email to each master admin, PostgreSQL
    // by the capacity email already.
    assert_eq!(told, 2);
    assert!(senders.pushes.lock().is_empty());
    assert_eq!(
        *senders.emails.lock(),
        vec!["admin@example.com".to_string()]
    );
    let state = server_alert_state(&pool).await?;
    assert_eq!(state["backgroundWork"]["told"], "failing");
    assert_eq!(state["postgresConnections"]["told"], "failing");
    let first_told = state["backgroundWork"]["since"].clone();
    assert!(first_told.is_string(), "{state}");

    // A day on, both fail still: each reminded, PostgreSQL too, which no
    // capacity email says twice.
    let senders = KeptSenders::default();
    let day_on = now + Duration::hours(25);
    finding_alerts::tell_master_admins_as(
        &deps,
        &senders,
        &ServerAlertDestinationSender::new(&deps),
        Some(&stopped),
        day_on,
    )
    .await?;
    assert_eq!(senders.emails.lock().len(), 2);
    // Failing since they were first told, told again now.
    let state = server_alert_state(&pool).await?;
    assert_eq!(state["backgroundWork"]["since"], first_told);
    assert_ne!(state["backgroundWork"]["toldAt"], first_told);
    Ok(())
}

// ============================================================================
// The Send Test
// ============================================================================

#[tokio::test]
async fn the_send_test_texts_emails_and_says_what_each_way_did() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mailbox = Arc::new(Mailbox::default());
    let deps = server(&pool, &mailbox);
    let (gateway, base) = stand_in().await?;
    server_email(&pool).await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "serverAlertPhoneNumber" = '+1 415 555 0100', "isServerAlertPushOn" = TRUE,
               "adminNotificationEmail" = ' Ops@Example.com ',
               "callAndSmsProvider" = 'Gateway', "callAndSmsGatewayUrl" = $2,
               "callAndSmsGatewaySecret" = 'gateway-secret'
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .bind(format!("{base}/gateway"))
    .execute(&pool)
    .await?;

    let senders = ServerSenders::new(&deps);
    let results = send_server_alert_test(&deps, &senders, Some("Admin@Example.com")).await?;
    assert_eq!(
        results,
        vec![
            ServerAlertTestResult {
                channel: ServerAlertChannel::Push,
                took: false,
                said: Some(NO_MASTER_ADMIN_DEVICE.to_string()),
            },
            ServerAlertTestResult {
                channel: ServerAlertChannel::Sms,
                took: true,
                said: None,
            },
            ServerAlertTestResult {
                channel: ServerAlertChannel::Email,
                took: true,
                said: None,
            },
            ServerAlertTestResult {
                channel: ServerAlertChannel::MasterAdmins,
                took: true,
                said: None,
            },
        ]
    );
    let texts = gateway.take();
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert_eq!(texts[0].path, "/gateway");
    assert_eq!(texts[0].body["event"], "sms");
    assert_eq!(texts[0].body["to"], "+14155550100");
    assert_eq!(
        texts[0].body["message"],
        "A test from status.example.com: master admins are told this way when its email, probes or datastores stop working."
    );
    let emails = std::mem::take(&mut *mailbox.sent.lock());
    let recipients: Vec<&str> = emails.iter().map(|email| email.to.as_str()).collect();
    assert_eq!(recipients, ["ops@example.com", "admin@example.com"]);
    assert!(emails
        .iter()
        .all(|email| email.subject == "Test outage notification from status.example.com"));
    assert_eq!(
        test_answer(&results)["results"][1],
        json!({"channel": "sms", "took": true, "said": null})
    );

    // Push turned off, a number and an address that are none, and nobody
    // signed in with an email: each says why, and nothing goes out.
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "disablePushNotifications" = TRUE, "serverAlertPhoneNumber" = 'call me',
               "adminNotificationEmail" = 'not-an-email'
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    let results = send_server_alert_test(&deps, &senders, None).await?;
    let said: Vec<(&str, bool, Option<&str>)> = results
        .iter()
        .map(|result| (result.channel.name(), result.took, result.said.as_deref()))
        .collect();
    assert_eq!(
        said,
        [
            ("push", false, Some(PUSH_TURNED_OFF)),
            ("sms", false, Some(NOT_A_NUMBER)),
            ("email", false, Some(NOT_AN_EMAIL)),
            ("masterAdmins", false, Some(NO_OWN_EMAIL)),
        ]
    );
    assert!(gateway.take().is_empty());
    assert!(mailbox.sent.lock().is_empty());
    Ok(())
}

/// No alert to the server's admins is pushed while push is turned off for the whole server
/// (#17958): nobody asks the push relay.
#[tokio::test]
async fn admins_are_not_told_by_push_while_push_is_turned_off() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (relay, base) = stand_in().await?;
    relay.answer_with(|_| {
        (
            StatusCode::OK,
            json!({ "data": [{ "status": "ok", "id": "ticket-1" }] }),
        )
    });
    let url = format!("{base}/push/send");
    let deps = server(&pool, &Arc::new(Mailbox::default())).with_env(EnvSource::from_pairs([
        ("HOST", "status.example.com"),
        ("PUSH_NOTIFICATION_RELAY_URL", url.as_str()),
    ]));
    server_email(&pool).await?;
    let ada = create_master_admin(&pool, "ada@example.com").await?;
    sqlx::query(
        r#"WITH project AS (
             INSERT INTO "Project" (version, name, slug) VALUES (1, 'Phones', 'phones')
             RETURNING _id
           )
           INSERT INTO "UserPush" ("projectId", "userId", "deviceToken", "deviceType",
               "deviceName", "isVerified", "version")
           SELECT _id, $1, 'ExponentPushToken[ada]', 'ios', 'Phone', TRUE, 1 FROM project"#,
    )
    .bind(ada)
    .execute(&pool)
    .await?;
    let senders = ServerSenders::new(&deps);
    let mut told = Vec::new();
    for is_off in [true, false] {
        sqlx::query(r#"UPDATE "GlobalConfig" SET "disablePushNotifications" = $1"#)
            .bind(is_off)
            .execute(&pool)
            .await?;
        let took = senders
            .push(
                "ClickHouse is down",
                "It does not answer.",
                "/admin/health",
                "clickhouse",
            )
            .await;
        told.push((took, relay.take().len()));
    }
    assert_eq!(told, [(false, 0), (true, 1)]);
    Ok(())
}

// ============================================================================
// The Outage Notifications card
// ============================================================================

/// The Outage Notifications card reads, from the server itself, whom its
/// notifications reach (`ServerAlertReachReader`): the master admins who
/// can be told, and the verified devices push reaches, each token once; and
/// what each subject last told and where a message about it goes now
/// (`ServerAlertToldReader`) - nothing for a subject this release does not
/// tell.
#[tokio::test]
async fn the_card_reads_whom_outage_notifications_reach_and_what_they_told() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mailbox = Arc::new(Mailbox::default());
    let deps = server(&pool, &mailbox);
    server_email(&pool).await?;
    let ada = create_master_admin(&pool, "ada@example.com").await?;
    create_master_admin(&pool, "grace@example.com").await?;
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Devices', $1) RETURNING _id"#,
    )
    .bind(format!("devices-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    for (token, is_verified) in [
        ("token-a", true),
        ("token-b", true),
        ("token-a", true),
        ("token-c", false),
    ] {
        sqlx::query(
            r#"INSERT INTO "UserPush" ("_id", "projectId", "userId", "deviceToken", "deviceType",
                   "deviceName", "isVerified", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, 'web', 'Laptop', $5, 1, now(), now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(ada)
        .bind(token)
        .bind(is_verified)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "serverAlertPhoneNumber" = '+1 415 555 0100', "isServerAlertPushOn" = TRUE,
               "serverAlertState" = $2
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .bind(json!({
        "email": { "told": "failing", "toldAt": "2026-12-01T10:00:00.000Z" },
        "backups": { "told": "failing", "toldAt": "2026-11-01T10:00:00.000Z" },
    }))
    .execute(&pool)
    .await?;

    let answer = ou_workers::executors::server_alert_card::read_answer(&deps).await;
    let push = &answer["reach"]["push"];
    assert_eq!(push["isOn"], true);
    assert_eq!(push["devices"], 2, "{answer}");
    assert_eq!(push["masterAdminsWithDevices"], 1);
    assert_eq!(push["masterAdmins"], 2);
    assert_eq!(push["reaches"], push["canSend"]);
    // A number to text, but no SMS provider set up: it reaches nobody.
    assert_eq!(
        answer["reach"]["sms"],
        json!({ "isOn": true, "canSend": false, "reaches": false })
    );
    assert_eq!(answer["reach"]["adminNotificationEmail"]["isOn"], false);
    assert_eq!(answer["reach"]["masterAdminsEmail"]["masterAdmins"], 2);
    assert_eq!(answer["reach"]["reachesWhenEmailFails"], push["reaches"]);

    let rows = answer["told"].as_array().ok_or("no told rows")?;
    assert_eq!(rows.len(), 21);
    let row = |subject: &str| {
        rows.iter()
            .find(|row| row["subject"] == subject)
            .cloned()
            .unwrap_or(Value::Null)
    };
    assert_eq!(row("email")["told"], "failing");
    assert_eq!(row("email")["toldAt"], "2026-12-01T10:00:00.000Z");
    assert_eq!(row("backups")["told"], "failing");
    // Told here, through what carries any subject not about a channel.
    assert_eq!(
        row("backups")["channels"],
        row("clickhouseDisk")["channels"]
    );
    assert_eq!(row("sms")["told"], Value::Null);
    assert_eq!(row("healthFindings")["toldAt"], Value::Null);
    Ok(())
}

/// Where WhatsApp stands, and a custom channel's deliveries, as the senders keep them.
async fn set_whatsapp_and_channel(pool: &PgPool, whatsapp: Value, channel: Value) -> TestResult {
    sqlx::query(r#"UPDATE "GlobalConfig" SET "serverSendingHealth" = $2 WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .bind(json!({ "whatsapp": whatsapp }))
        .execute(pool)
        .await?;
    sqlx::query(r#"UPDATE "CustomNotificationChannel" SET "deliveryHealth" = $1"#)
        .bind(channel)
        .execute(pool)
        .await?;
    Ok(())
}

/// One look of the job, WhatsApp, Telegram and the custom channels read from the server.
async fn tell_with_extended(
    deps: &ExecutorDeps,
    senders: &dyn ServerAlertSenders,
    sender: &ServerAlertDestinationSender,
    now: chrono::DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let extended = read_extended_channel_states(&deps.pool)
        .await
        .map_err(|err| HandlerError::Failed(err.to_string()))?;
    let channels = ou_admin::custom_channels::read_custom_channels(&deps.pool)
        .await
        .map_err(HandlerError::Failed)?;
    let signals = move |sending: ServerSendingStates| {
        let mut signals = SubjectSignals::of_sending(sending);
        signals.extended_channels = Some(extended.clone());
        signals.custom_channels = Some(channels.clone());
        signals
    };
    finding_alerts::tell_master_admins_as(deps, senders, sender, Some(&signals), now).await
}

#[tokio::test]
async fn whatsapp_and_a_custom_channel_that_stop_are_told_to_each_destination() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = server(&pool, &Arc::new(Mailbox::default()));
    let (receiver, base) = stand_in().await?;
    create_master_admin(&pool, "admin@example.com").await?;
    server_email(&pool).await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "serverAlertDestinations" = $2, "metaWhatsAppAccessToken" = 'meta-token',
               "metaWhatsAppPhoneNumberId" = '1234567890'
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .bind(
        json!([{"id": "hook", "kind": "webhook", "name": "Ops", "url": format!("{base}/hooks/in"), "secret": SECRET}])
            .to_string(),
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel"
             ("_id", "version", "name", "webhookUrl", "secret", "isEnabled", "pageEveryoneByDefault")
           VALUES ($1, 1, 'Company app', 'https://hooks.example.com/page?key=secret', 's', TRUE, TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    let sender = sender(&deps, &base);
    let now = Utc::now();

    // Both work at the first look: noted, nothing told.
    set_whatsapp_and_channel(
        &pool,
        json!({"lastSucceededAt": "2026-12-16T09:00:00.000Z"}),
        json!({"lastSucceededAt": "2026-12-16T09:00:00.000Z"}),
    )
    .await?;
    let senders = KeptSenders::default();
    assert_eq!(tell_with_extended(&deps, &senders, &sender, now).await?, 0);
    assert!(receiver.take().is_empty());
    let state = server_alert_state(&pool).await?;
    assert_eq!(state["whatsapp"]["told"], "working", "{state}");
    assert_eq!(state["customChannels"]["told"], "working", "{state}");

    // Both stop: each is told, in Node's words, by push and to the destination.
    set_whatsapp_and_channel(
        &pool,
        json!({"failingSince": "2026-12-16T09:30:00.000Z", "lastFailure": "Meta refused the message."}),
        json!({"failingSince": "2026-12-16T09:30:00.000Z", "failure": "http-status", "statusCode": 503, "lastSucceededAt": "2026-12-16T09:00:00.000Z"}),
    )
    .await?;
    let senders = KeptSenders::default();
    assert_eq!(
        tell_with_extended(&deps, &senders, &sender, now + Duration::minutes(5)).await?,
        2
    );
    assert_eq!(
        *senders.pushes.lock(),
        vec![
            "WhatsApp messages from status.example.com stopped working".to_string(),
            "Custom channel Company app of status.example.com stopped delivering pages".to_string(),
        ]
    );
    let mut received = receiver.take();
    received.sort_by_key(|request| request.body["findingKey"].to_string());
    assert_eq!(received.len(), 2, "{received:?}");
    assert_eq!(received[0].body["findingKey"], "outage:customChannels");
    assert_eq!(
        received[0].body["words"],
        "Custom channel Company app of status.example.com stopped delivering pages (HTTP 503). It pages everyone, so on-call pages may not reach people. See it in the Admin Dashboard, under Settings > Custom Channels."
    );
    // Never the channel's URL, nor what Meta said.
    assert!(!received[0].body.to_string().contains("hooks.example.com"));
    assert_eq!(received[1].body["findingKey"], "outage:whatsapp");
    assert!(received[1].body["words"]
        .as_str()
        .is_some_and(|words| words.starts_with("WhatsApp messages from status.example.com have been failing for ")
            && words.ends_with(", so notifications by WhatsApp do not reach anyone. See why in the Admin Dashboard, under Settings > WhatsApp.")));
    assert!(!received[1].body.to_string().contains("Meta refused"));
    let state = server_alert_state(&pool).await?;
    assert_eq!(state["whatsapp"]["told"], "failing", "{state}");
    assert_eq!(state["customChannels"]["told"], "failing", "{state}");
    Ok(())
}

/// The custom channels the Outage Notifications read from the server: nothing while custom
/// channels are not active - no page goes to them then - and the failing channel once they are.
#[tokio::test]
async fn a_failing_custom_channel_is_read_only_while_custom_channels_are_active() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel"
             ("_id", "version", "name", "webhookUrl", "secret", "isEnabled", "pageEveryoneByDefault",
              "deliveryHealth")
           VALUES ($1, 1, 'Company app', 'https://hooks.example.com/page', 's', TRUE, TRUE, $2)"#,
    )
    .bind(Uuid::new_v4())
    .bind(json!({"failingSince": "2026-12-16T09:30:00.000Z", "failure": "http-status", "statusCode": 503}))
    .execute(&pool)
    .await?;
    let read = |features: &'static dyn EnterpriseFeatures| {
        let pool = pool.clone();
        async move {
            read_subject_signals(
                &pool,
                None,
                &LocalCacheBackend::new(10),
                None,
                &EnvSource::new(),
                features,
                ServerSendingStates::default(),
                Utc::now(),
            )
            .await
            .custom_channels
        }
    };

    // Not active: nothing is said of them, and an alert told before stays as it was.
    assert!(read(&CommunityEditionFeatures).await.is_none());

    let channels = read(&EveryFeature).await.unwrap_or_default();
    assert_eq!(channels.len(), 1, "{channels:?}");
    assert_eq!(channels[0].name, "Company app");
    assert!(channels[0].is_failing());
    Ok(())
}

/// A global Runner that heartbeated `silent_minutes` ago, marked offline or not.
async fn global_runner(
    pool: &PgPool,
    name: &str,
    silent_minutes: Option<i64>,
    is_marked: bool,
) -> Result<Uuid, sqlx::Error> {
    let now = Utc::now();
    sqlx::query_scalar(
        r#"INSERT INTO "Runner" (version, key, name, slug, "connectionStatus", "lastAlive", "markedOfflineAt", "isGlobalRunner")
           VALUES (1, $1, $2, $1, 'connected', $3, $4, TRUE) RETURNING _id"#,
    )
    .bind(format!("runner-{}", Uuid::new_v4().simple()))
    .bind(name)
    .bind(silent_minutes.map(|minutes| now - Duration::minutes(minutes)))
    .bind(is_marked.then_some(now))
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn global_runners_are_read_from_their_offline_marks() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = Utc::now();
    let read = |products: &'static str| {
        let pool = pool.clone();
        async move {
            let env = EnvSource::from_pairs([("SERVER_PRODUCTS", products)]);
            read_subject_signals(
                &pool,
                None,
                &LocalCacheBackend::new(10),
                None,
                &env,
                &CommunityEditionFeatures,
                ServerSendingStates::default(),
                now,
            )
            .await
            .global_runners
        }
    };
    // None ever heartbeated: nothing to say.
    global_runner(&pool, "new", None, false).await?;
    assert_eq!(read("").await, None);

    let eu = global_runner(&pool, "eu-west", Some(30), true).await?;
    global_runner(&pool, "us-east", Some(1), false).await?;
    let outage = read("").await.ok_or("outage")?;
    assert!(outage.is_failing());
    assert_eq!(outage.ran.len(), 2);
    assert_eq!(
        outage
            .offline
            .iter()
            .map(|runner| runner.id)
            .collect::<Vec<_>>(),
        vec![eu]
    );
    // While Runbooks and Code are both switched off, no work runs on a Runner.
    assert_eq!(read("monitors").await, None);
    // Only Code off: Runbooks still run on them.
    assert!(read("monitors runbooks").await.is_some());
    Ok(())
}

#[tokio::test]
async fn a_global_runner_marked_offline_is_told_to_each_destination() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = server(&pool, &Arc::new(Mailbox::default()));
    let (receiver, base) = stand_in().await?;
    create_master_admin(&pool, "admin@example.com").await?;
    server_email(&pool).await?;
    sqlx::query(r#"UPDATE "GlobalConfig" SET "serverAlertDestinations" = $2 WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .bind(
            json!([{"id": "hook", "kind": "webhook", "name": "Ops", "url": format!("{base}/hooks/in"), "secret": SECRET}])
                .to_string(),
        )
        .execute(&pool)
        .await?;
    let sender = sender(&deps, &base);
    let eu = global_runner(&pool, "eu-west", Some(1), false).await?;
    global_runner(&pool, "us-east", Some(1), false).await?;
    // One look of the job, the global Runners read from the server.
    let tell = |now: chrono::DateTime<Utc>| {
        let deps = &deps;
        let sender = &sender;
        async move {
            let runners = ou_admin::own_work::read_global_runners(&deps.pool, "")
                .await
                .map_err(|err| HandlerError::Failed(err.to_string()))?;
            let outage = global_runners_outage(&runners);
            let signals = move |sending: ServerSendingStates| {
                let mut signals = SubjectSignals::of_sending(sending);
                signals.global_runners = outage.clone();
                signals
            };
            let senders = KeptSenders::default();
            let sent =
                finding_alerts::tell_master_admins_as(deps, &senders, sender, Some(&signals), now)
                    .await?;
            let pushes = senders.pushes.lock().clone();
            Ok::<_, HandlerError>((sent, pushes))
        }
    };
    let now = Utc::now();

    // Both heartbeat at the first look: noted, nothing told.
    assert_eq!(tell(now).await?, (0, Vec::new()));
    assert!(receiver.take().is_empty());
    assert_eq!(
        server_alert_state(&pool).await?["globalRunners"]["told"],
        "working"
    );

    // Runner:UpdateLiveStatus marks one offline: told by push and to the destination.
    sqlx::query(r#"UPDATE "Runner" SET "markedOfflineAt" = now(), "lastAlive" = now() - interval '10 minutes' WHERE "_id" = $1"#)
        .bind(eu)
        .execute(&pool)
        .await?;
    assert_eq!(
        tell(now + Duration::minutes(5)).await?,
        (
            1,
            vec!["Global Runner eu-west of status.example.com is offline".to_string()]
        )
    );
    let received = receiver.take();
    assert_eq!(received.len(), 1, "{received:?}");
    assert_eq!(received[0].body["findingKey"], "outage:globalRunners");
    assert!(received[0].body["words"].as_str().is_some_and(|words| words.starts_with(
        "Global Runner eu-west of status.example.com is offline: runbook steps run on the other global Runners. See OneUptime Health"
    )));
    assert_eq!(
        server_alert_state(&pool).await?["globalRunners"]["told"],
        "failing"
    );

    // It heartbeats again and its mark is lifted: told on the next look.
    sqlx::query(
        r#"UPDATE "Runner" SET "markedOfflineAt" = NULL, "lastAlive" = now() WHERE "_id" = $1"#,
    )
    .bind(eu)
    .execute(&pool)
    .await?;
    assert_eq!(
        tell(now + Duration::minutes(10)).await?,
        (
            1,
            vec!["Global Runners of status.example.com heartbeat again".to_string()]
        )
    );
    assert_eq!(
        server_alert_state(&pool).await?["globalRunners"]["told"],
        "working"
    );
    Ok(())
}

#[tokio::test]
async fn valkey_under_pressure_is_told_to_each_destination_with_why() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = server(&pool, &Arc::new(Mailbox::default()));
    let (receiver, base) = stand_in().await?;
    create_master_admin(&pool, "admin@example.com").await?;
    server_email(&pool).await?;
    sqlx::query(r#"UPDATE "GlobalConfig" SET "serverAlertDestinations" = $2 WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .bind(
            json!([{"id": "hook", "kind": "webhook", "name": "Ops", "url": format!("{base}/hooks/in"), "secret": SECRET}])
                .to_string(),
        )
        .execute(&pool)
        .await?;
    let sender = sender(&deps, &base);
    // One look of the job, Valkey judged from what its INFO said.
    let tell = |info: &'static str, now: chrono::DateTime<Utc>| {
        let deps = &deps;
        let sender = &sender;
        async move {
            let pressure = ou_admin::valkey_health::valkey_pressure(
                &ou_admin::valkey_health::ValkeyInfo::parse(info),
                None,
                85,
            );
            let signals = move |sending: ServerSendingStates| {
                let mut signals = SubjectSignals::of_sending(sending);
                signals.valkey_pressure = pressure.clone();
                signals
            };
            let senders = KeptSenders::default();
            let sent =
                finding_alerts::tell_master_admins_as(deps, &senders, sender, Some(&signals), now)
                    .await?;
            let pushes = senders.pushes.lock().clone();
            Ok::<_, HandlerError>((sent, pushes))
        }
    };
    let healthy = "# Memory\r\nused_memory:100\r\nmaxmemory:1000\r\nmaxmemory_policy:noeviction\r\n# Server\r\nuptime_in_seconds:864000\r\n# Stats\r\nevicted_keys:0\r\n";
    let lru = "# Memory\r\nused_memory:100\r\nmaxmemory:1000\r\nmaxmemory_policy:allkeys-lru\r\n# Server\r\nuptime_in_seconds:864000\r\n# Stats\r\nevicted_keys:0\r\n";
    let now = Utc::now();

    // Healthy at the first look: noted, nothing told.
    assert_eq!(tell(healthy, now).await?, (0, Vec::new()));
    assert!(receiver.take().is_empty());
    assert_eq!(
        server_alert_state(&pool).await?["valkeyPressure"]["told"],
        "working"
    );

    // Its eviction policy changed: told by push and to the destination, with why.
    assert_eq!(
        tell(lru, now + Duration::minutes(5)).await?,
        (
            1,
            vec!["Valkey on status.example.com is under pressure".to_string()]
        )
    );
    let received = receiver.take();
    assert_eq!(received.len(), 1, "{received:?}");
    assert_eq!(received[0].body["findingKey"], "outage:valkeyPressure");
    assert!(received[0].body["words"].as_str().is_some_and(|words| words.starts_with(
        "Valkey on status.example.com is under pressure (maxmemory-policy is allkeys-lru, not noeviction), risking lost locks, counts and cached data. See OneUptime Health"
    )));
    assert_eq!(
        server_alert_state(&pool).await?["valkeyPressure"]["told"],
        "failing"
    );

    // Put back: the all-clear goes out on the next look.
    assert_eq!(
        tell(healthy, now + Duration::minutes(10)).await?,
        (
            1,
            vec!["Valkey on status.example.com is healthy again".to_string()]
        )
    );
    Ok(())
}

/// A global probe, Connected or Disconnected, that last reported
/// `silent_minutes` ago (or never).
async fn global_probe(
    pool: &PgPool,
    name: &str,
    connection: &str,
    silent_minutes: Option<i64>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "name", "key", "probeVersion", "isGlobalProbe", "connectionStatus", "slug", "lastAlive")
           VALUES ($1, 1, $2, $3, '1.0.0', TRUE, $4, $5, $6)"#,
    )
    .bind(id)
    .bind(name)
    .bind(Uuid::new_v4().to_string())
    .bind(connection)
    .bind(format!("probe-{}", Uuid::new_v4().simple()))
    .bind(silent_minutes.map(|minutes| Utc::now() - Duration::minutes(minutes)))
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn a_global_probe_that_stops_is_named_to_each_destination_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = server(&pool, &Arc::new(Mailbox::default()));
    let (receiver, base) = stand_in().await?;
    create_master_admin(&pool, "admin@example.com").await?;
    server_email(&pool).await?;
    sqlx::query(r#"UPDATE "GlobalConfig" SET "serverAlertDestinations" = $2 WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .bind(
            json!([{"id": "hook", "kind": "webhook", "name": "Ops", "url": format!("{base}/hooks/in"), "secret": SECRET}])
                .to_string(),
        )
        .execute(&pool)
        .await?;
    let sender = sender(&deps, &base);
    global_probe(&pool, "us-east", "connected", Some(1)).await?;
    let eu = global_probe(&pool, "eu-west", "connected", Some(1)).await?;
    // Never reported: not stopped. Left behind a month ago, no monitor: left out.
    global_probe(&pool, "never", "disconnected", None).await?;
    global_probe(&pool, "old-key", "disconnected", Some(60 * 24 * 40)).await?;
    // One look of the job, the global probes read from the server.
    let tell = |now: chrono::DateTime<Utc>| {
        let deps = &deps;
        let sender = &sender;
        async move {
            let facts = ou_admin::global_probes_disconnected::read_global_probes_disconnected(
                &deps.pool,
                Utc::now(),
            )
            .await
            .map_err(|err| HandlerError::Failed(err.to_string()))?;
            let signals = move |sending: ServerSendingStates| {
                let mut signals = SubjectSignals::of_sending(sending);
                signals.global_probes_disconnected = Some(facts.clone());
                signals
            };
            let senders = KeptSenders::default();
            let sent =
                finding_alerts::tell_master_admins_as(deps, &senders, sender, Some(&signals), now)
                    .await?;
            let pushes = senders.pushes.lock().clone();
            Ok::<_, HandlerError>((sent, pushes))
        }
    };
    let now = Utc::now();

    // All report at the first look: noted, nothing told.
    assert_eq!(tell(now).await?, (0, Vec::new()));
    assert!(receiver.take().is_empty());
    let state = server_alert_state(&pool).await?;
    assert_eq!(
        state["globalProbesDisconnected"]["told"], "working",
        "{state}"
    );

    // eu-west stops while us-east reports: told by name, by push and to the destination.
    sqlx::query(r#"UPDATE "Probe" SET "connectionStatus" = 'disconnected', "lastAlive" = now() - interval '10 minutes' WHERE "_id" = $1"#)
        .bind(eu)
        .execute(&pool)
        .await?;
    assert_eq!(
        tell(now + Duration::minutes(5)).await?,
        (
            1,
            vec!["Global probe eu-west of status.example.com stopped reporting".to_string()]
        )
    );
    let received = receiver.take();
    assert_eq!(received.len(), 1, "{received:?}");
    assert_eq!(
        received[0].body["findingKey"],
        "outage:globalProbesDisconnected"
    );
    assert!(received[0].body["words"].as_str().is_some_and(|words| words
        .starts_with("Global probe eu-west of status.example.com has not reported for ")
        && words.contains(" minutes. No monitor uses it. See OneUptime Health")));
    let state = server_alert_state(&pool).await?;
    assert_eq!(
        state["globalProbesDisconnected"]["told"], "failing",
        "{state}"
    );
    assert_eq!(
        state["globalProbesDisconnected"]["about"],
        json!([eu.to_string()]),
        "{state}"
    );

    // The next look: named already, nothing new.
    assert_eq!(tell(now + Duration::minutes(10)).await?, (0, Vec::new()));

    // It reports again: the all-clear names it, on the next look.
    sqlx::query(r#"UPDATE "Probe" SET "connectionStatus" = 'connected', "lastAlive" = now() WHERE "_id" = $1"#)
        .bind(eu)
        .execute(&pool)
        .await?;
    assert_eq!(
        tell(now + Duration::minutes(15)).await?,
        (
            1,
            vec!["Global probe eu-west of status.example.com reports again".to_string()]
        )
    );
    assert_eq!(
        server_alert_state(&pool).await?["globalProbesDisconnected"]["told"],
        "working"
    );
    Ok(())
}

/// A connected global probe whose checks `Probe:UpdateBehind` found late at
/// readings `late_for_seconds` apart, the longest-waiting one due 10 minutes
/// before the last.
async fn probe_late(
    pool: &PgPool,
    name: &str,
    connection: &str,
    late_for_seconds: Option<i64>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    let last = Utc::now() - Duration::seconds(30);
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "name", "key", "probeVersion", "isGlobalProbe", "connectionStatus", "slug", "lastAlive",
                                "checksLateSince", "checksLastLateAt", "checksLastLateDueAt")
           VALUES ($1, 1, $2, $3, '1.0.0', TRUE, $4, $5, now(), $6, $7, $8)"#,
    )
    .bind(id)
    .bind(name)
    .bind(Uuid::new_v4().to_string())
    .bind(connection)
    .bind(format!("probe-{}", Uuid::new_v4().simple()))
    .bind(late_for_seconds.map(|seconds| last - Duration::seconds(seconds)))
    .bind(late_for_seconds.map(|_| last))
    .bind(late_for_seconds.map(|_| last - Duration::minutes(10)))
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn the_global_probes_behind_are_read_and_told_to_each_destination() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = server(&pool, &Arc::new(Mailbox::default()));
    let (receiver, base) = stand_in().await?;
    create_master_admin(&pool, "admin@example.com").await?;
    server_email(&pool).await?;
    sqlx::query(r#"UPDATE "GlobalConfig" SET "serverAlertDestinations" = $2 WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .bind(
            json!([{"id": "hook", "kind": "webhook", "name": "Ops", "url": format!("{base}/hooks/in"), "secret": SECRET}])
                .to_string(),
        )
        .execute(&pool)
        .await?;
    let sender = sender(&deps, &base);
    let eu = probe_late(&pool, "eu-west", "connected", None).await?;
    probe_late(&pool, "us-east", "connected", None).await?;
    // Late once only: not behind. Disconnected: never behind, Disconnected says more.
    probe_late(&pool, "ap-south", "connected", Some(10)).await?;
    probe_late(&pool, "old", "disconnected", Some(600)).await?;

    let read = || ou_workers::probe_behind::read_global_probes_behind(&pool);
    assert!(read().await?.is_empty());
    // One look of the job, the global probes behind read from the server.
    let tell = |now: chrono::DateTime<Utc>| {
        let deps = &deps;
        let sender = &sender;
        async move {
            let behind = ou_workers::probe_behind::read_global_probes_behind(&deps.pool)
                .await
                .map_err(|err| HandlerError::Failed(err.to_string()))?;
            let signals = move |sending: ServerSendingStates| {
                let mut signals = SubjectSignals::of_sending(sending);
                signals.global_probes = Some(GlobalProbesCount {
                    total: 4,
                    reporting: 3,
                });
                signals.global_probes_behind = Some(behind.clone());
                signals
            };
            let senders = KeptSenders::default();
            let sent =
                finding_alerts::tell_master_admins_as(deps, &senders, sender, Some(&signals), now)
                    .await?;
            let pushes = senders.pushes.lock().clone();
            Ok::<_, HandlerError>((sent, pushes))
        }
    };
    let now = Utc::now();
    assert_eq!(tell(now).await?, (0, Vec::new()));
    assert_eq!(
        server_alert_state(&pool).await?["globalProbesBehind"]["told"],
        "working"
    );

    // eu-west's checks are found late at readings two minutes apart: behind.
    sqlx::query(
        r#"UPDATE "Probe" SET "checksLateSince" = now() - interval '150 seconds',
                              "checksLastLateAt" = now() - interval '30 seconds',
                              "checksLastLateDueAt" = now() - interval '10 minutes'
           WHERE "_id" = $1"#,
    )
    .bind(eu)
    .execute(&pool)
    .await?;
    let behind = read().await?;
    assert_eq!(behind.len(), 1, "{behind:?}");
    assert_eq!((behind[0].id, behind[0].work), (eu, "monitorChecks"));
    assert!(behind[0].behind_by_ms.is_some_and(|by| by >= 9 * 60 * 1000));
    assert_eq!(
        tell(now + Duration::minutes(5)).await?,
        (
            1,
            vec!["Global probe eu-west of status.example.com is behind".to_string()]
        )
    );
    let received = receiver.take();
    assert_eq!(received.len(), 1, "{received:?}");
    assert_eq!(received[0].body["findingKey"], "outage:globalProbesBehind");
    assert!(received[0].body["words"].as_str().is_some_and(|words| words.starts_with(
        "Global probe eu-west of status.example.com is behind: its monitors are checked less often than set. See OneUptime Health"
    )));

    // It keeps up again: told on the next look.
    sqlx::query(
        r#"UPDATE "Probe" SET "checksLateSince" = NULL, "checksLastLateAt" = NULL, "checksLastLateDueAt" = NULL
           WHERE "_id" = $1"#,
    )
    .bind(eu)
    .execute(&pool)
    .await?;
    assert_eq!(
        tell(now + Duration::minutes(10)).await?,
        (
            1,
            vec!["Global probes of status.example.com keep up again".to_string()]
        )
    );
    Ok(())
}

/// The server's environment, with a Microsoft Teams app.
fn with_teams_app() -> EnvSource {
    EnvSource::from_pairs([
        ("HOST", "status.example.com"),
        ("HTTP_PROTOCOL", "https"),
        ("ENCRYPTION_SECRET", "an encryption secret"),
        ("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1"),
        (
            "MICROSOFT_TEAMS_APP_CLIENT_ID",
            "0e5480fd-a9c5-4ad3-9c0b-9f6045318daf",
        ),
        ("MICROSOFT_TEAMS_APP_CLIENT_SECRET", "a client secret"),
        ("MICROSOFT_TEAMS_APP_TENANT_ID", "a tenant"),
    ])
}

/// Writes the Teams app's entry, as `MicrosoftTeams:CheckApp` keeps it,
/// learned with the settings of `env`.
async fn teams_app_entry(pool: &PgPool, env: &EnvSource, entry: Value) -> TestResult {
    let settings = MicrosoftTeamsAppSettings::from_lookup(|name| env.get(name).map(str::to_string));
    let mut entry = entry;
    entry["fingerprint"] = json!(settings.fingerprint());
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version", "microsoftTeamsAppHealth")
           VALUES ($1, NOW(), NOW(), 1, $2)
           ON CONFLICT ("_id") DO UPDATE SET "microsoftTeamsAppHealth" = $2"#,
    )
    .bind(Uuid::nil())
    .bind(entry)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn the_apps_are_read_whole_from_the_entries_their_code_writes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = Utc::now();
    let read = |env: EnvSource| {
        let pool = pool.clone();
        async move {
            read_subject_signals(
                &pool,
                None,
                &LocalCacheBackend::new(10),
                None,
                &env,
                &CommunityEditionFeatures,
                ServerSendingStates::default(),
                now,
            )
            .await
            .microsoft_teams_app
        }
    };
    // No Teams app: not set up, nothing to tell.
    let none = read(EnvSource::new()).await.ok_or("read")?;
    assert_eq!(none.state, WorkspaceAppState::NotSetUp);

    // Entra refuses its expired secret, and the Bot Framework its bot.
    let env = with_teams_app();
    teams_app_entry(
        &pool,
        &env,
        json!({
            "lastSignedInAt": "2026-12-14T12:00:00.000Z",
            "failingSince": "2026-12-16T10:00:00.000Z",
            "lastFailedAt": "2026-12-16T11:00:00.000Z",
            "problem": "secret-expired",
            "errorCode": "AADSTS7000222",
            "lastCheckedAt": "2026-12-16T11:00:00.000Z",
            "botRefusedSince": "2026-12-15T10:00:00.000Z",
            "botRefusal": "403 BotNotRegistered",
        }),
    )
    .await?;
    let failing = read(env.clone()).await.ok_or("read")?;
    assert_eq!(failing.state, WorkspaceAppState::Failing);
    assert_eq!(
        failing
            .failures
            .iter()
            .map(|failure| failure.problem)
            .collect::<Vec<_>>(),
        vec![
            WorkspaceAppProblem::SecretExpired,
            WorkspaceAppProblem::BotRefused
        ]
    );

    // The Slack app, from the entry its requests and exchanges write.
    let slack_env = EnvSource::from_pairs([
        ("ENCRYPTION_SECRET", "an encryption secret"),
        ("SLACK_APP_CLIENT_ID", "1234.5678"),
        ("SLACK_APP_CLIENT_SECRET", "a client secret"),
        ("SLACK_APP_SIGNING_SECRET", "a signing secret"),
    ]);
    let slack_settings =
        SlackAppSettings::from_lookup(|name| slack_env.get(name).map(str::to_string));
    sqlx::query(r#"UPDATE "GlobalConfig" SET "slackAppHealth" = $2 WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .bind(json!({
            "signingSecretFingerprint": slack_settings.signing_secret_fingerprint(),
            "lastAcceptedAt": "2026-12-14T12:00:00.000Z",
            "refusedSince": "2026-12-16T10:00:00.000Z",
            "lastRefusedAt": "2026-12-16T10:30:00.000Z",
            "refusedCount": 12,
            "refusalsOfConnectedWorkspaces": true,
        }))
        .execute(&pool)
        .await?;
    let slack = read_subject_signals(
        &pool,
        None,
        &LocalCacheBackend::new(10),
        None,
        &slack_env,
        &CommunityEditionFeatures,
        ServerSendingStates::default(),
        now,
    )
    .await
    .slack_app
    .ok_or("read")?;
    assert_eq!(slack.state, WorkspaceAppState::Failing);
    assert_eq!(
        slack.failures[0].problem,
        WorkspaceAppProblem::SigningSecretRefused
    );
    assert_eq!(
        slack.last_worked_at.as_deref(),
        Some("2026-12-14T12:00:00.000Z")
    );
    assert_eq!(
        failing.last_worked_at.as_deref(),
        Some("2026-12-14T12:00:00.000Z")
    );

    // Learned with another client secret: nothing known yet.
    let rotated = EnvSource::from_pairs([
        ("ENCRYPTION_SECRET", "an encryption secret"),
        (
            "MICROSOFT_TEAMS_APP_CLIENT_ID",
            "0e5480fd-a9c5-4ad3-9c0b-9f6045318daf",
        ),
        ("MICROSOFT_TEAMS_APP_CLIENT_SECRET", "a new client secret"),
        ("MICROSOFT_TEAMS_APP_TENANT_ID", "a tenant"),
    ]);
    assert_eq!(
        read(rotated).await.map(|status| status.state),
        Some(WorkspaceAppState::Untested)
    );
    Ok(())
}

#[tokio::test]
async fn a_teams_app_entra_refuses_is_told_to_each_destination_and_back() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let env = with_teams_app();
    let deps = server(&pool, &Arc::new(Mailbox::default())).with_env(env.clone());
    let (receiver, base) = stand_in().await?;
    create_master_admin(&pool, "admin@example.com").await?;
    server_email(&pool).await?;
    sqlx::query(r#"UPDATE "GlobalConfig" SET "serverAlertDestinations" = $2 WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .bind(
            json!([{"id": "hook", "kind": "webhook", "name": "Ops", "url": format!("{base}/hooks/in"), "secret": SECRET}])
                .to_string(),
        )
        .execute(&pool)
        .await?;
    let sender = sender(&deps, &base);
    // One look of the job, the Teams app read from the server.
    let tell = |now: chrono::DateTime<Utc>| {
        let deps = &deps;
        let sender = &sender;
        async move {
            let teams = read_subject_signals(
                &deps.pool,
                None,
                &LocalCacheBackend::new(10),
                None,
                &deps.env,
                deps.enterprise_features.as_ref(),
                ServerSendingStates::default(),
                now,
            )
            .await
            .microsoft_teams_app;
            let signals = move |sending: ServerSendingStates| {
                let mut signals = SubjectSignals::of_sending(sending);
                signals.microsoft_teams_app = teams.clone();
                signals
            };
            let senders = KeptSenders::default();
            let sent =
                finding_alerts::tell_master_admins_as(deps, &senders, sender, Some(&signals), now)
                    .await?;
            let pushes = senders.pushes.lock().clone();
            Ok::<_, HandlerError>((sent, pushes))
        }
    };
    let now = Utc::now();

    // Entra signed it in at its last check: noted working, nothing told.
    teams_app_entry(
        &pool,
        &env,
        json!({"lastSignedInAt": "2026-12-14T12:00:00.000Z", "lastCheckedAt": "2026-12-14T12:00:00.000Z"}),
    )
    .await?;
    assert_eq!(tell(now).await?, (0, Vec::new()));
    assert!(receiver.take().is_empty());
    assert_eq!(
        server_alert_state(&pool).await?["microsoftTeamsApp"]["told"],
        "working"
    );

    // The check finds its client secret expired: told by push and to the destination.
    teams_app_entry(
        &pool,
        &env,
        json!({
            "lastSignedInAt": "2026-12-14T12:00:00.000Z",
            "failingSince": "2026-12-16T10:00:00.000Z",
            "lastFailedAt": "2026-12-16T10:00:00.000Z",
            "problem": "secret-expired",
            "errorCode": "AADSTS7000222",
            "errorDescription": "AADSTS7000222: The provided client secret keys for app 'abc' are expired.",
            "lastCheckedAt": "2026-12-16T10:00:00.000Z",
        }),
    )
    .await?;
    assert_eq!(
        tell(now + Duration::minutes(5)).await?,
        (
            1,
            vec!["The Microsoft Teams app of status.example.com stopped working".to_string()]
        )
    );
    let received = receiver.take();
    assert_eq!(received.len(), 1, "{received:?}");
    assert_eq!(received[0].body["findingKey"], "outage:microsoftTeamsApp");
    let words = received[0].body["words"].as_str().unwrap_or_default();
    assert!(
        words.starts_with("The Microsoft Teams app of status.example.com stopped working: its client secret expired. See OneUptime Health"),
        "{words}"
    );
    // Never Entra's own answer, which names the app.
    assert!(!words.contains("AADSTS"), "{words}");
    assert_eq!(
        server_alert_state(&pool).await?["microsoftTeamsApp"]["told"],
        "failing"
    );

    // A new secret, and Entra signs it in at the next check: told on the next look.
    teams_app_entry(
        &pool,
        &env,
        json!({"lastSignedInAt": "2026-12-16T10:30:00.000Z", "lastCheckedAt": "2026-12-16T10:30:00.000Z"}),
    )
    .await?;
    assert_eq!(
        tell(now + Duration::minutes(10)).await?,
        (
            1,
            vec!["The Microsoft Teams app of status.example.com works again".to_string()]
        )
    );
    assert_eq!(
        server_alert_state(&pool).await?["microsoftTeamsApp"]["told"],
        "working"
    );
    Ok(())
}

/// The last run `npm run backup` told the server of, as the job reads it.
async fn backup_script_ran(pool: &PgPool, run: Value) -> TestResult {
    sqlx::query(r#"UPDATE "GlobalConfig" SET "backupScriptLastRun" = $2 WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .bind(run)
        .execute(pool)
        .await?;
    Ok(())
}

/// Backups are read as the server setup checklist's Backups step reads them
/// (`BackupsAlertReader`): a run of `npm run backup` that failed is told to
/// each destination in the step's words, and backups that work again once
/// more; scheduled backups a master admin turned off are told why.
#[tokio::test]
async fn backups_that_fail_are_told_to_each_destination_and_back() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = server(&pool, &Arc::new(Mailbox::default()));
    let (receiver, base) = stand_in().await?;
    create_master_admin(&pool, "admin@example.com").await?;
    server_email(&pool).await?;
    sqlx::query(r#"UPDATE "GlobalConfig" SET "serverAlertDestinations" = $2 WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .bind(
            json!([{"id": "hook", "kind": "webhook", "name": "Ops", "url": format!("{base}/hooks/in"), "secret": SECRET}])
                .to_string(),
        )
        .execute(&pool)
        .await?;
    let sender = sender(&deps, &base);
    // One look of the job, the backups read from the server.
    let tell = |deps: &ExecutorDeps, now: chrono::DateTime<Utc>| {
        let sender = &sender;
        let deps = deps.clone();
        async move {
            let backups = read_subject_signals(
                &deps.pool,
                None,
                &LocalCacheBackend::new(10),
                None,
                &deps.env,
                deps.enterprise_features.as_ref(),
                ServerSendingStates::default(),
                now,
            )
            .await
            .backups;
            let signals = move |sending: ServerSendingStates| {
                let mut signals = SubjectSignals::of_sending(sending);
                signals.backups = backups.clone();
                signals
            };
            let senders = KeptSenders::default();
            let sent =
                finding_alerts::tell_master_admins_as(&deps, &senders, sender, Some(&signals), now)
                    .await?;
            let pushes = senders.pushes.lock().clone();
            Ok::<_, HandlerError>((sent, pushes))
        }
    };
    let now = Utc::now();
    let iso = |at: chrono::DateTime<Utc>| at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    // Never set up: nothing said, nothing kept.
    assert_eq!(tell(&deps, now).await?, (0, Vec::new()));
    let kept: Option<Value> =
        sqlx::query_scalar(r#"SELECT "serverAlertState" FROM "GlobalConfig" WHERE _id = $1"#)
            .bind(Uuid::nil())
            .fetch_one(&pool)
            .await?;
    assert_eq!(kept.as_ref().and_then(|kept| kept.get("backups")), None);

    // The nightly run did not finish: told at the first look, by push and to the destination.
    backup_script_ran(
        &pool,
        json!({"at": iso(now - Duration::hours(3)), "succeeded": false, "sizeInBytes": null}),
    )
    .await?;
    assert_eq!(
        tell(&deps, now + Duration::minutes(5)).await?,
        (
            1,
            vec!["Backups of status.example.com are failing".to_string()]
        )
    );
    let received = receiver.take();
    assert_eq!(received.len(), 1, "{received:?}");
    assert_eq!(received[0].body["findingKey"], "outage:backups");
    let words = received[0].body["words"].as_str().unwrap_or_default();
    assert!(
        words.starts_with("On status.example.com: npm run backup did not finish a backup. Run it on the server to see why. See Server Setup in the Admin Dashboard."),
        "{words}"
    );
    assert_eq!(
        server_alert_state(&pool).await?["backups"]["told"],
        "failing"
    );

    // The next night's run worked: told on the next look.
    backup_script_ran(
        &pool,
        json!({"at": iso(now + Duration::minutes(8)), "succeeded": true, "sizeInBytes": 4096}),
    )
    .await?;
    assert_eq!(
        tell(&deps, now + Duration::minutes(10)).await?,
        (
            1,
            vec!["Backups of status.example.com work again".to_string()]
        )
    );
    assert_eq!(
        server_alert_state(&pool).await?["backups"]["told"],
        "working"
    );
    receiver.take();

    // On the Enterprise Edition, scheduled backups a master admin turned off
    // after their last backup: stopped, and why.
    let enterprise = deps
        .clone()
        .with_enterprise_features(Arc::new(EveryFeature));
    sqlx::query(r#"UPDATE "GlobalConfig" SET "backupScriptLastRun" = NULL WHERE "_id" = $1"#)
        .bind(Uuid::nil())
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "BackupRun" ("version", "kind", "trigger", "status", "createdAt", "finishedAt")
           VALUES (1, 'backup', 'schedule', 'succeeded', $1, $1)"#,
    )
    .bind(now - Duration::hours(3))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "BackupSetting" ("version", "destinationType", "isEnabled")
           VALUES (1, 'local', false)"#,
    )
    .execute(&pool)
    .await?;
    assert_eq!(
        tell(&enterprise, now + Duration::hours(2)).await?,
        (1, vec!["Backups of status.example.com stopped".to_string()])
    );
    let received = receiver.take();
    assert_eq!(received.len(), 1, "{received:?}");
    let words = received[0].body["words"].as_str().unwrap_or_default();
    assert!(
        words.starts_with("Scheduled backups of status.example.com were turned off. The last one finished 5 hours ago. See Server Setup in the Admin Dashboard."),
        "{words}"
    );
    // A master admin chose it: not told again a day on.
    assert_eq!(
        tell(&enterprise, now + Duration::hours(27)).await?,
        (0, Vec::new())
    );
    Ok(())
}
