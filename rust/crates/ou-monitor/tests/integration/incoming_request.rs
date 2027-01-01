//! An Incoming Request monitor's request as Node reads it (#14140): the
//! monitor's key swept out of it, the secrets it presents and its project's
//! decision on them, the copies of it kept and its criteria, pinned to
//! Node's own answers (`fixtures/node_incoming_request.json`); and, against
//! PostgreSQL, its monitor found by its key and its secret held to its
//! project's requirement as Node holds it.

use crate::judged::judge_step;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::{CacheError, DistributedLock, LocalCacheBackend, LockLease};
use ou_config::js_json::{self, JsValue};
use ou_crypto::{encrypt, legacy_hash_bare};
use ou_db_pg::presented_keys::{write_down_holders, PRESENTED_KEY_COLUMNS};
use ou_db_pg::testing::fresh_pool;
use ou_model_hooks::latest_incoming_request::readers_copy_for;
use ou_monitor::criteria::types::monitor_type;
use ou_monitor::criteria::{judge_incoming_request_filter, JudgedMonitor};
use ou_monitor::incoming_request::{
    object_id_json, queued_body, redact_monitor_secret, to_storable_json, IncomingMonitorRequest,
    IncomingRequestJobData, INCOMING_REQUEST, INVALID_SECRET_KEY_MESSAGE,
};
use ou_monitor::incoming_secrets::{
    bearer_token, decide, hash_secret, take_presented_secrets, without_secret_in_authorization,
    PolicyMonitor, PolicySecret, SecretGate, SecretPolicy, SecretProblem, SecretVerdict,
};
use ou_monitor::monitor_keys::{
    KeySecrets, MonitorKeyColumn, MonitorKeys, PauseReason, PROTECTED_AT_REST_MARKER,
};
use ou_monitor::record_text::REQUEST_BODY_TEXT;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

const NODE: &str = include_str!("../fixtures/node_incoming_request.json");

// The ids Node's answers were written with.
const PROJECT: &str = "6a0f1c2e-3d4a-4b5c-8d6e-7f8091a2b3c4";
const MONITOR: &str = "6a0f1c2e-3d4a-4b5c-8d6e-7f8091a2b3c5";
const PROBE: &str = "7b0f1c2e-3d4a-4b5c-8d6e-7f8091a2b3c4";

fn node() -> Result<Value, Box<dyn Error>> {
    Ok(serde_json::from_str(NODE)?)
}

fn cases<'a>(node: &'a Value, section: &str) -> Result<&'a [Value], Box<dyn Error>> {
    Ok(node[section]
        .as_array()
        .ok_or("a fixture section")?
        .as_slice())
}

fn at(text: &str) -> Result<DateTime<Utc>, Box<dyn Error>> {
    Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
}

fn id(text: &str) -> Uuid {
    Uuid::parse_str(text).unwrap_or_default()
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

#[test]
fn sweeps_a_monitors_key_out_of_a_request_as_node_does() -> TestResult {
    let node = node()?;
    let cases = cases(&node, "redactions")?;
    assert_eq!(cases.len(), 8);
    for case in cases {
        let secret = case["secret"].as_str().ok_or("a secret")?;
        let redacted = redact_monitor_secret(&case["payload"], secret);
        assert_eq!(redacted, case["redacted"], "{}", case["name"]);
    }
    // The key is redacted wherever it appears, whatever letters come
    // before it.
    let key = "Sup3rSecretValue";
    for before in [
        "İstanbul ".to_string(),
        "Straße ".to_string(),
        "ΣΊΣΥΦΟΣ ".to_string(),
        "İ".repeat(20),
    ] {
        assert_eq!(
            redact_monitor_secret(&json!(format!("{before}{key} İ")), key),
            json!(format!("{before}[REDACTED] İ")),
            "{before}"
        );
    }
    Ok(())
}

#[test]
fn takes_the_secrets_a_request_presents_as_node_does() -> TestResult {
    let node = node()?;
    let cases = cases(&node, "headers")?;
    assert_eq!(cases.len(), 15);
    let project = [hash_secret("tok-1"), hash_secret("tok-2")];
    for case in cases {
        let presented = take_presented_secrets(&case["headers"]);
        let name = &case["name"];
        assert_eq!(
            Value::Object(presented.request_headers.clone()),
            case["requestHeaders"],
            "{name}"
        );
        assert_eq!(
            json!(presented.secret_hashes),
            case["secretHashes"],
            "{name}"
        );
        assert_eq!(
            Value::Object(without_secret_in_authorization(
                &presented.request_headers,
                &project
            )),
            case["masked"],
            "{name}"
        );
    }
    let cases = node["bearer"].as_array().ok_or("the bearer tokens")?;
    assert_eq!(cases.len(), 8);
    for case in cases {
        let value = case["value"].as_str().ok_or("a header")?;
        assert_eq!(json!(bearer_token(value)), case["token"], "{value:?}");
    }
    Ok(())
}

/// A policy of the fixture's with its secrets' hashes made here: the fixture
/// names each by the secret it was made of (`hashSecret(...)`), so that no
/// digest of a secret is written down in it, and the hashes the requests
/// present, which are Node's, hold them to `hash_secret`.
fn with_hashes(policy: &Value) -> Result<Value, Box<dyn Error>> {
    let mut policy = policy.clone();
    for secret in policy["secrets"].as_array_mut().ok_or("the secrets")? {
        let named = secret["secretHash"].as_str().ok_or("a secret's hash")?;
        let made_of = named
            .strip_prefix("hashSecret(")
            .and_then(|rest| rest.strip_suffix(')'))
            .ok_or("a hash named by its secret")?;
        secret["secretHash"] = json!(hash_secret(made_of));
    }
    Ok(policy)
}

#[test]
fn decides_on_a_requests_secret_as_node_does() -> TestResult {
    let node = node()?;
    let cases = cases(&node, "policies")?;
    assert_eq!(cases.len(), 16);
    for case in cases {
        let policy: SecretPolicy = serde_json::from_value(with_hashes(&case["policy"])?)?;
        let presented: Vec<String> = serde_json::from_value(case["presented"].clone())?;
        let monitor = PolicyMonitor {
            monitor_id: Some(MONITOR.to_string()),
            label_ids: serde_json::from_value(case["labelIds"].clone())?,
        };
        let problem = SecretProblem::of_signature(case["signatureProblem"].as_str());
        let decision = decide(&policy, &presented, &monitor, problem);
        assert_eq!(
            serde_json::to_value(&decision)?,
            case["decision"],
            "{}",
            case["name"]
        );
        assert_eq!(json!(decision.verdict.is_refused()), case["isRefused"]);
    }
    // A monitor named by no id is not one a secret for specific monitors is for.
    let specific = PolicySecret {
        secret_id: "s".to_string(),
        secret_hash: hash_secret("a"),
        monitor_access: "Specific Monitors".to_string(),
        monitor_ids: vec![MONITOR.to_string()],
        label_ids: Vec::new(),
    };
    let policy = SecretPolicy {
        is_required: true,
        secrets: vec![specific],
    };
    let decision = decide(
        &policy,
        &[hash_secret("a")],
        &PolicyMonitor::default(),
        None,
    );
    assert_eq!(decision.verdict, SecretVerdict::NotRecognized);
    // What the worker takes of the endpoint's signature check, and the
    // problems in Node's words.
    assert_eq!(
        SecretProblem::of_signature(Some("Wrong Secret")),
        Some(SecretProblem::WrongSecret)
    );
    assert_eq!(SecretProblem::of_signature(Some("No Secret")), None);
    for (problem, words) in [
        (SecretProblem::NoSecret, "No Secret"),
        (SecretProblem::WrongSecret, "Wrong Secret"),
        (SecretProblem::SecretNotForMonitor, "Secret Not For Monitor"),
        (SecretProblem::ExpiredSignature, "Expired Signature"),
    ] {
        assert_eq!(problem.as_str(), words);
    }
    Ok(())
}

/// The requests Node stored, as they were made.
fn stored_request(name: &str) -> Result<IncomingMonitorRequest, Box<dyn Error>> {
    let checked_at = at("2026-12-13T12:00:00.000Z")?;
    let mut request = IncomingMonitorRequest {
        project_id: id(PROJECT),
        monitor_id: id(MONITOR),
        request_headers: Map::new(),
        request_body: Some(JsValue::String("text".to_string())),
        request_method: "GET",
        received_at: at("2026-12-13T11:59:30.000Z")?,
        checked_at,
        received_via_probe_id: None,
        answered_verification: None,
    };
    match name {
        "full" => {
            request.request_headers =
                object(json!({ "Content-Type": "application/json", "X-Nul": "a\u{0}b" }));
            let body = json!({ "k\u{0}": "v\u{0}", "list": ["\u{0}"] });
            request.request_body = Some(JsValue::from(&body));
            request.request_method = "POST";
            request.received_at = at("2026-12-13T11:59:30.123Z")?;
            request.received_via_probe_id = Some(id(PROBE));
            request.answered_verification = Some("Slack");
        }
        "readersFull" => {
            request.request_headers = object(
                json!({ "Content-Type": "application/json", "Authorization": "Bearer abc" }),
            );
            let body = json!({ "status": "ok", "password": "p" });
            request.request_body = Some(JsValue::from(&body));
            request.request_method = "POST";
            request.received_at = at("2026-12-13T11:59:30.123Z")?;
            request.received_via_probe_id = Some(id(PROBE));
            request.answered_verification = Some("Slack");
        }
        "noBody" => request.request_body = None,
        _ => {}
    }
    Ok(request)
}

#[test]
fn keeps_a_request_as_node_keeps_it() -> TestResult {
    let node = node()?;
    let cases = cases(&node, "stored")?;
    assert_eq!(cases.len(), 3);
    for case in &cases[..2] {
        let name = case["name"].as_str().ok_or("a name")?;
        let request = stored_request(name)?;
        // Beside what Node keeps, the text of a JSON body: a `jsonb` column has another order.
        let mut stored = case["stored"].clone();
        if let Some(body) = request
            .request_body
            .as_ref()
            .filter(|body| body.is_object_like())
        {
            stored[REQUEST_BODY_TEXT] = json!(js_json::stringify(body));
        }
        assert_eq!(to_storable_json(&request.into_json()), stored, "{name}");
    }
    let colliding = json!({ "a\u{0}": 1, "a\u{FFFD}": 2, "b\u{0}": 3 });
    assert_eq!(to_storable_json(&colliding), cases[2]["stored"]);
    // The copy the monitor's readers see, without what the request said.
    let cases = node["readersCopies"]
        .as_array()
        .ok_or("the readers' copies")?;
    assert_eq!(cases.len(), 6);
    for case in cases {
        let stored = match case.get("request") {
            // As Node was handed it.
            Some(request) => to_storable_json(request),
            None => {
                let name = match case["name"].as_str() {
                    Some("full") => "readersFull",
                    other => other.ok_or("a name")?,
                };
                to_storable_json(&stored_request(name)?.into_json())
            }
        };
        let seen = readers_copy_for(&stored, false);
        assert_eq!(seen, case["stored"], "{}", case["name"]);
    }
    Ok(())
}

/// A request of Node's, as its criteria were judged on it.
fn judged_request(node: &Value, name: &str) -> Result<Value, Box<dyn Error>> {
    let mut request = node["requests"][name].clone();
    let fields = request.as_object_mut().ok_or("a request")?;
    fields.insert("projectId".to_string(), object_id_json(id(PROJECT)));
    fields.insert("monitorId".to_string(), object_id_json(id(MONITOR)));
    fields.insert("checkedAt".to_string(), node["checkedAt"].clone());
    fields.insert(
        "onlyCheckForIncomingRequestReceivedAt".to_string(),
        json!(false),
    );
    Ok(request)
}

#[test]
fn judges_a_requests_filters_as_node_does() -> TestResult {
    let node = node()?;
    let now = at(node["checkedAt"].as_str().ok_or("a time")?)?;
    let cases = cases(&node, "filters")?;
    assert_eq!(cases.len(), 210);
    for case in cases {
        let name = case["request"].as_str().ok_or("a request")?;
        let request = judged_request(&node, name)?;
        let filter = case["criteriaFilter"].as_object().ok_or("a filter")?;
        let finding = judge_incoming_request_filter(&request, filter, now)?;
        let finding = finding.map(|finding| finding.to_string());
        assert_eq!(json!(finding), case["finding"], "{name} {}", case["filter"]);
    }
    // Without a time it was checked at, a request is judged as of now.
    let mut request = judged_request(&node, "fresh")?;
    if let Some(fields) = request.as_object_mut() {
        fields.remove("checkedAt");
    }
    let filter = object(
        json!({ "checkOn": "Incoming Request", "filterType": "Recieved In Minutes", "value": 1 }),
    );
    let later = now + ChronoDuration::minutes(5);
    assert_eq!(
        judge_incoming_request_filter(&request, &filter, later)?,
        None
    );
    // Windows that are not numbers, and bodies that are other JSON values.
    let more = node["moreFilters"].as_array().ok_or("more filters")?;
    assert_eq!(more.len(), 6);
    for case in more {
        let name = &case["name"];
        let mut request = judged_request(&node, case["request"].as_str().ok_or("a request")?)?;
        if let Some(body) = case.get("requestBody") {
            request["requestBody"] = body.clone();
        }
        let filter = case["criteriaFilter"].as_object().ok_or("a filter")?;
        let finding = judge_incoming_request_filter(&request, filter, now)?;
        let finding = finding.map(|finding| finding.to_string());
        match case.get("error") {
            // Node fails on a body that is a number or `true`, which has no
            // `includes`: searched as its text here.
            Some(error) => {
                assert!(
                    error
                        .as_str()
                        .is_some_and(|error| error.contains("includes is not a function")),
                    "{name} {error}"
                );
                let body = case["requestBody"].to_string();
                let value = filter["value"].as_str().ok_or("a value")?;
                let expected = match (filter["filterType"].as_str(), body.contains(value)) {
                    (Some("Contains"), true) => Some(format!("Request body contains {value}.")),
                    (Some("Not Contains"), false) => {
                        Some(format!("Request body does not contain {value}."))
                    }
                    _ => None,
                };
                assert_eq!(finding, expected, "{name}");
                assert!(finding.is_some(), "{name}");
            }
            None => assert_eq!(json!(finding), case["finding"], "{name}"),
        }
    }
    Ok(())
}

#[tokio::test]
async fn judges_a_requests_step_as_node_does() -> TestResult {
    let node = node()?;
    let now = at(node["checkedAt"].as_str().ok_or("a time")?)?;
    let cases = cases(&node, "steps")?;
    assert_eq!(cases.len(), 8);
    for case in cases {
        let step = case["monitorSteps"]
            .pointer("/value/monitorStepsInstanceArray/0/value")
            .and_then(Value::as_object)
            .ok_or("a step")?;
        let judged = JudgedMonitor {
            monitor_type: INCOMING_REQUEST,
            now,
        };
        let (verdict, _) = judge_step(judged, step, &case["data"]).await?;
        let met = verdict.first_met.ok_or("a criteria met")?;
        let name = format!("{} {}", case["steps"], case["request"]);
        assert_eq!(
            json!(met.criteria_id),
            case["result"]["criteriaMetId"],
            "{name}"
        );
        assert_eq!(json!(met.root_cause), case["result"]["rootCause"], "{name}");
    }
    Ok(())
}

#[test]
fn reads_a_queued_request_as_node_does() -> TestResult {
    let now = at("2026-12-13T12:00:00.123456Z")?;
    let millisecond = at("2026-12-13T12:00:00.123Z")?;
    for data in [
        json!({}),
        json!({ "secretKey": "" }),
        json!({ "secretKey": 5 }),
    ] {
        assert_eq!(
            IncomingRequestJobData::read(&data).err(),
            Some(INVALID_SECRET_KEY_MESSAGE)
        );
    }
    let job = IncomingRequestJobData::read(&json!({
        "secretKey": "key",
        "requestMethod": "POST",
        "requestHeaders": { "a": "b" },
        "requestBody": "body",
        "ingestionTimestamp": "2026-12-13T11:59:30.123456Z",
        "receivedViaProbeId": PROBE,
        "presentedSecretHashes": ["h1", 2, "h2"],
        "signatureProblem": "Expired Signature",
        "answeredVerification": "Okta",
    }))
    .map_err(|message| message.to_string())?;
    assert_eq!(job.http_method(), "POST");
    assert_eq!(job.received_at(now), at("2026-12-13T11:59:30.123Z")?);
    assert_eq!(job.received_via_probe(), Some(id(PROBE)));
    assert_eq!(job.presented_secret_hashes, vec!["h1", "h2"]);
    assert_eq!(job.signature_problem.as_deref(), Some("Expired Signature"));
    assert_eq!(job.answered_verification(), Some("Okta"));
    assert_eq!(job.request_body, Some(JsValue::String("body".to_string())));
    // What does not read as Node writes it.
    let job = IncomingRequestJobData::read(&json!({
        "secretKey": "key",
        "requestMethod": "PUT",
        "ingestionTimestamp": "2026-12-13T12:01:00.000Z",
        "receivedViaProbeId": "probe-1",
        "answeredVerification": "Stripe",
    }))
    .map_err(|message| message.to_string())?;
    assert_eq!(job.http_method(), "GET");
    // A time still to come, or none: when it was taken.
    assert_eq!(job.received_at(now), millisecond);
    assert_eq!(job.received_via_probe(), None);
    assert_eq!(job.answered_verification(), None);
    assert_eq!(job.request_headers, Value::Null);
    let job = IncomingRequestJobData::read(&json!({ "secretKey": "key", "ingestionTimestamp": 5 }))
        .map_err(|message| message.to_string())?;
    assert_eq!(job.received_at(now), millisecond);
    assert_eq!(job.answered_verification(), None);
    // The body as it is queued: the fields of its JSON in the order they were sent, or its text.
    for (sent, field) in [
        (r#"{"b":[2,1],"a":{"d":1,"c":2}}"#, REQUEST_BODY_TEXT),
        (r#""{\"b\":1}""#, "requestBody"),
    ] {
        let sent = js_json::parse(sent).ok_or("the sent body")?;
        let (queued_as, text, json) = queued_body(sent.clone());
        assert_eq!(queued_as, field);
        assert_eq!(json.is_some(), field == REQUEST_BODY_TEXT);
        let job = IncomingRequestJobData::read(&json!({ "secretKey": "key", field: text }))
            .map_err(|message| message.to_string())?;
        assert_eq!(job.request_body, Some(sent));
    }
    Ok(())
}

// What follows runs against PostgreSQL.

/// The secrets keys are kept under, made at run time.
fn key_secrets() -> (String, String) {
    (
        format!("current-{}", Uuid::new_v4()),
        format!("previous-{}", Uuid::new_v4()),
    )
}

async fn seed_project(pool: &PgPool, require_secret: bool) -> Result<Uuid, sqlx::Error> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "requireIncomingRequestSecret")
           VALUES ($1, 1, 'Project', $2, $3)"#,
    )
    .bind(project)
    .bind(format!("project-{project}"))
    .bind(require_secret)
    .execute(pool)
    .await?;
    let status = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', 1, true)"#,
    )
    .bind(status)
    .bind(project)
    .execute(pool)
    .await?;
    Ok(project)
}

async fn seed_monitor(
    pool: &PgPool,
    project: Uuid,
    monitor_type: &str,
) -> Result<Uuid, sqlx::Error> {
    let monitor = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           VALUES ($1, 1, $2, $3, $3, $4,
                   (SELECT "_id" FROM "MonitorStatus" WHERE "projectId" = $2 LIMIT 1))"#,
    )
    .bind(monitor)
    .bind(project)
    .bind(format!("monitor-{monitor}"))
    .bind(monitor_type)
    .execute(pool)
    .await?;
    Ok(monitor)
}

/// Gives the monitor its URL key, stored as `stored`, found by `hash`.
async fn give_key(
    pool: &PgPool,
    monitor: Uuid,
    stored: &str,
    hash: Option<&str>,
) -> Result<(), sqlx::Error> {
    give_key_in(
        pool,
        MonitorKeyColumn::IncomingRequest,
        monitor,
        stored,
        hash,
    )
    .await
}

/// The same of the key in `column`.
async fn give_key_in(
    pool: &PgPool,
    column: MonitorKeyColumn,
    monitor: Uuid,
    stored: &str,
    hash: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "Monitor" SET "{}" = $2, "{}" = $3 WHERE "_id" = $1"#,
        column.column(),
        column.hash_column(),
    )))
    .bind(monitor)
    .bind(stored)
    .bind(hash)
    .execute(pool)
    .await?;
    Ok(())
}

async fn made_days_ago(pool: &PgPool, monitor: Uuid, days: i32) -> Result<(), sqlx::Error> {
    let sql =
        r#"UPDATE "Monitor" SET "createdAt" = now() - make_interval(days => $2) WHERE "_id" = $1"#;
    let update = sqlx::query(sql).bind(monitor).bind(days);
    update.execute(pool).await.map(|_| ())
}

async fn set_flag(pool: &PgPool, monitor: Uuid, column: &str) -> Result<(), sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "Monitor" SET "{column}" = true WHERE "_id" = $1"#
    )))
    .bind(monitor)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn finds_a_monitor_by_its_key_as_node_does() -> TestResult {
    ou_testkit::trace_everything();
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let (secret, previous) = key_secrets();
    let project = seed_project(&pool, false).await?;
    let key = || Uuid::new_v4().to_string();

    // Kept encrypted, found by its hash.
    let current = seed_monitor(&pool, project, INCOMING_REQUEST).await?;
    let current_key = key();
    give_key(
        &pool,
        current,
        &encrypt(&current_key, &secret),
        Some(&legacy_hash_bare(&current_key, &secret)),
    )
    .await?;
    // Written before the secret was rotated.
    let rotated = seed_monitor(&pool, project, INCOMING_REQUEST).await?;
    let rotated_key = key();
    give_key(
        &pool,
        rotated,
        &encrypt(&rotated_key, &previous),
        Some(&legacy_hash_bare(&rotated_key, &previous)),
    )
    .await?;
    // Still stored as written, with no hash.
    let as_written = seed_monitor(&pool, project, INCOMING_REQUEST).await?;
    let written_key = key();
    give_key(&pool, as_written, &written_key, None).await?;
    // Another kind of monitor, and a deleted one.
    let server = seed_monitor(&pool, project, "Server").await?;
    let server_key = key();
    give_key(
        &pool,
        server,
        &encrypt(&server_key, &secret),
        Some(&legacy_hash_bare(&server_key, &secret)),
    )
    .await?;
    let deleted = seed_monitor(&pool, project, INCOMING_REQUEST).await?;
    let deleted_key = key();
    give_key(
        &pool,
        deleted,
        &encrypt(&deleted_key, &secret),
        Some(&legacy_hash_bare(&deleted_key, &secret)),
    )
    .await?;
    sqlx::query(r#"UPDATE "Monitor" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(deleted)
        .execute(&pool)
        .await?;
    // A hash that is the key's, over a key that is another's.
    let swapped = seed_monitor(&pool, project, INCOMING_REQUEST).await?;
    let swapped_key = key();
    give_key(
        &pool,
        swapped,
        &encrypt(&key(), &secret),
        Some(&legacy_hash_bare(&swapped_key, &secret)),
    )
    .await?;

    let secrets = KeySecrets::new(secret.clone(), Some(previous.clone()));
    let debug = format!("{secrets:?}");
    assert!(
        !debug.contains(&secret) && !debug.contains(&previous),
        "{debug}"
    );
    let keys = MonitorKeys::new(pool.clone(), secrets.clone());
    assert!(!format!("{keys:?}").contains(&secret));
    let column = MonitorKeyColumn::IncomingRequest;
    let find = |keys: &MonitorKeys, presented: String| {
        let keys = keys.clone();
        async move {
            keys.find_monitor(column, &presented, INCOMING_REQUEST)
                .await
                .map(|found| found.map(|monitor| monitor.monitor_id))
        }
    };
    // In other letters and with spaces around it, as Postgres matches a uuid.
    assert_eq!(
        find(&keys, format!("  {}\t", current_key.to_uppercase())).await?,
        Some(current)
    );
    assert_eq!(find(&keys, rotated_key.clone()).await?, Some(rotated));
    assert_eq!(find(&keys, written_key.clone()).await?, Some(as_written));
    for missing in [
        server_key.clone(),
        deleted_key,
        swapped_key,
        key(),
        "not-a-key".to_string(),
        "   ".to_string(),
    ] {
        assert_eq!(find(&keys, missing.clone()).await?, None, "{missing}");
    }
    let found = keys
        .find_monitor(column, &current_key, INCOMING_REQUEST)
        .await?
        .ok_or("the monitor")?;
    assert_eq!(found.project_id, project);
    assert_eq!(found.monitor_type.as_deref(), Some(INCOMING_REQUEST));
    assert_eq!(found.pause_reason, None);
    // The server monitor's key is its own column's.
    assert_eq!(
        keys.find_monitor(MonitorKeyColumn::ServerMonitor, &server_key, "Server")
            .await?,
        None
    );
    assert_eq!(
        MonitorKeyColumn::IncomingEmail.column(),
        "incomingEmailSecretKey"
    );
    assert_eq!(
        MonitorKeyColumn::IncomingEmail.hash_column(),
        "incomingEmailSecretKeyHash"
    );
    assert_eq!(
        MonitorKeyColumn::ServerMonitor.column(),
        "serverMonitorSecretKey"
    );

    // Why a monitor is not being checked, in the order Node asks.
    let reasons = [
        (
            vec!["disableActiveMonitoringBecauseOfScheduledMaintenanceEvent"],
            PauseReason::ScheduledMaintenance,
            "ScheduledMaintenance",
        ),
        (
            vec![
                "disableActiveMonitoringBecauseOfManualIncident",
                "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
            ],
            PauseReason::ManualIncident,
            "ManualIncident",
        ),
        (
            vec![
                "disableActiveMonitoring",
                "disableActiveMonitoringBecauseOfManualIncident",
            ],
            PauseReason::Disabled,
            "Disabled",
        ),
        (
            vec!["isArchived", "disableActiveMonitoring"],
            PauseReason::Archived,
            "Archived",
        ),
    ];
    for (flags, reason, words) in reasons {
        let paused = seed_monitor(&pool, project, INCOMING_REQUEST).await?;
        let paused_key = key();
        give_key(
            &pool,
            paused,
            &encrypt(&paused_key, &secret),
            Some(&legacy_hash_bare(&paused_key, &secret)),
        )
        .await?;
        for flag in flags {
            set_flag(&pool, paused, flag).await?;
        }
        let found = keys
            .find_monitor(column, &paused_key, INCOMING_REQUEST)
            .await?
            .ok_or("the paused monitor")?;
        assert_eq!(found.pause_reason, Some(reason));
        assert_eq!(reason.as_str(), words);
    }

    // Once every key is protected at rest, none is looked up as written;
    // a process goes by what it found for a minute, then reads it again.
    let briefly = MonitorKeys::new(pool.clone(), secrets.clone())
        .with_protection_check_every(Duration::from_millis(100));
    assert_eq!(find(&briefly, written_key.clone()).await?, Some(as_written));
    sqlx::query(
        r#"INSERT INTO "DataMigrations" ("version", "name", "executed", "executedAt") VALUES (1, $1, true, now())"#,
    )
    .bind(PROTECTED_AT_REST_MARKER)
    .execute(&pool)
    .await?;
    assert_eq!(find(&keys, written_key.clone()).await?, Some(as_written));
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(find(&briefly, written_key.clone()).await?, None);
    let protected = MonitorKeys::new(pool.clone(), secrets.clone());
    assert_eq!(find(&protected, written_key.clone()).await?, None);
    assert_eq!(find(&protected, current_key.clone()).await?, Some(current));
    // A database that cannot say counts as one that may hold them.
    sqlx::query(r#"DROP TABLE "DataMigrations""#)
        .execute(&pool)
        .await?;
    let unsure = MonitorKeys::new(pool.clone(), secrets.clone());
    assert_eq!(find(&unsure, written_key.clone()).await?, Some(as_written));

    // Without the previous secret, a key written under it is not found.
    let current_only = MonitorKeys::new(pool.clone(), KeySecrets::new(secret.clone(), None));
    assert_eq!(find(&current_only, rotated_key).await?, None);
    // The database gone: an error.
    pool.close().await;
    assert!(find(&keys, current_key).await.is_err());
    Ok(())
}

/// `key` as it is stored under `secret`, with its hash; or as it was written, before keys were
/// encrypted.
fn stored_key(key: &str, secret: Option<&str>) -> (String, Option<String>) {
    match secret {
        Some(secret) => (encrypt(key, secret), Some(legacy_hash_bare(key, secret))),
        None => (key.to_string(), None),
    }
}

/// The records of an older release that have one key, each stored in its own way. What is sent with
/// it is the one's that was made last, as it was until now, whatever an older one is: archived, turned
/// off or another project's. When that one gives the key up, what its senders go on sending is the
/// next one's in its project, and never the other project's.
#[tokio::test]
async fn a_key_that_records_share_is_the_newests() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let (secret, previous) = key_secrets();
    let keys = MonitorKeys::new(
        pool.clone(),
        KeySecrets::new(secret.clone(), Some(previous.clone())),
    );
    let ours = seed_project(&pool, false).await?;
    let theirs = seed_project(&pool, false).await?;
    let (current, rotated) = (Some(secret.as_str()), Some(previous.as_str()));
    let stored = [
        (current, current),
        (rotated, current),
        (None, current),
        (None, None),
    ];
    let secrets = (secret.as_str(), rotated);
    let listed = |table: &str, column: &str| {
        PRESENTED_KEY_COLUMNS
            .iter()
            .find(|listed| (listed.table, listed.column) == (table, column))
            .ok_or("the column is listed")
    };

    for (column, its_type) in [
        (MonitorKeyColumn::IncomingRequest, INCOMING_REQUEST),
        (MonitorKeyColumn::ServerMonitor, monitor_type::SERVER),
        (
            MonitorKeyColumn::IncomingEmail,
            monitor_type::INCOMING_EMAIL,
        ),
    ] {
        let of_the_key = listed("Monitor", column.column())?;
        for (newests, olders) in stored {
            let key = Uuid::new_v4().to_string();
            // One day after the other. The key finds no monitor of another type.
            let mut monitors = Vec::new();
            for (age, (project, monitor_type, flag)) in (0..).zip([
                (theirs, "Website", None),
                (ours, its_type, None),
                (theirs, its_type, None),
                (ours, its_type, Some("isArchived")),
                (ours, its_type, Some("disableActiveMonitoring")),
            ]) {
                let monitor = seed_monitor(&pool, project, monitor_type).await?;
                let (stored, hash) = stored_key(&key, if age == 1 { newests } else { olders });
                give_key_in(&pool, column, monitor, &stored, hash.as_deref()).await?;
                if let Some(flag) = flag {
                    set_flag(&pool, monitor, flag).await?;
                }
                made_days_ago(&pool, monitor, age).await?;
                monitors.push(monitor);
            }
            let found = || async {
                let found = keys.find_monitor(column, &key, its_type).await?;
                Ok::<_, sqlx::Error>(found.map(|found| found.monitor_id))
            };
            let in_use = monitors[1];
            assert_eq!(found().await?, Some(in_use), "before it is written down");
            write_down_holders(&pool, of_the_key, &[(key.clone(), theirs)], secrets).await?;
            for holder in [in_use, monitors[3], monitors[4]] {
                assert_eq!(found().await?, Some(holder), "{column:?} of {monitors:?}");
                let another = encrypt("another", &secret);
                give_key_in(&pool, column, holder, &another, None).await?;
            }
            assert_eq!(found().await?, None, "the other project's");
        }
    }

    // The name in a monitor's address. Of this the database lets two be the same but for their
    // capitals.
    let of_the_key = listed("Monitor", "incomingEmailCustomLocalPart")?;
    let name_it = |monitor: Uuid, name: Option<&'static str>| {
        let sql = r#"UPDATE "Monitor" SET "incomingEmailCustomLocalPart" = $2 WHERE "_id" = $1"#;
        sqlx::query(sql).bind(monitor).bind(name).execute(&pool)
    };
    let mut monitors = Vec::new();
    for (age, (project, name)) in
        (0..).zip([(ours, "Nightly"), (theirs, "nightly"), (ours, "NIGHTLY")])
    {
        let monitor = seed_monitor(&pool, project, monitor_type::INCOMING_EMAIL).await?;
        name_it(monitor, Some(name)).await?;
        made_days_ago(&pool, monitor, age).await?;
        monitors.push(monitor);
    }
    let found = || async {
        let found = keys
            .find_incoming_email_monitor_by_custom_local_part("nightly")
            .await?;
        Ok::<_, sqlx::Error>(found.map(|found| found.monitor_id))
    };
    assert_eq!(found().await?, Some(monitors[0]));
    write_down_holders(
        &pool,
        of_the_key,
        &[("nightly".to_string(), theirs)],
        secrets,
    )
    .await?;
    for holder in [monitors[0], monitors[2]] {
        assert_eq!(found().await?, Some(holder), "of {monitors:?}");
        name_it(holder, None).await?;
    }
    assert_eq!(found().await?, None, "the other project's");

    // A workflow's address. Of this the database lets no two have the same hash, or the same key as
    // it was written.
    let of_the_key = listed("Workflow", "incomingEmailSecretKey")?;
    let key = Uuid::new_v4().to_string();
    let mut workflows = Vec::new();
    for (age, (project, secret)) in (0..).zip([(ours, rotated), (theirs, current), (ours, None)]) {
        let (stored, hash) = stored_key(&key, secret);
        let id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Workflow" ("version", "projectId", "name", "slug", "isEnabled",
                   "incomingEmailSecretKey", "incomingEmailSecretKeyHash", "createdAt")
               VALUES (1, $1, 'W', gen_random_uuid()::text, $4 = 0, $2, $3,
                       now() - make_interval(days => $4))
               RETURNING "_id""#,
        )
        .bind(project)
        .bind(stored)
        .bind(hash)
        .bind(age)
        .fetch_one(&pool)
        .await?;
        workflows.push(id);
    }
    let found = || async {
        let found = keys.find_workflow_by_incoming_email_key(&key).await?;
        Ok::<_, sqlx::Error>(found.map(|found| found.workflow_id))
    };
    assert_eq!(found().await?, Some(workflows[0]));
    write_down_holders(&pool, of_the_key, &[(key.clone(), theirs)], secrets).await?;
    for holder in [workflows[0], workflows[2]] {
        assert_eq!(found().await?, Some(holder), "of {workflows:?}");
        sqlx::query(r#"DELETE FROM "Workflow" WHERE "_id" = $1"#)
            .bind(holder)
            .execute(&pool)
            .await?;
    }
    assert_eq!(found().await?, None, "the other project's");
    Ok(())
}

#[test]
fn reads_a_key_as_node_reads_it() {
    let (secret, previous) = key_secrets();
    // A previous secret that is none, or the current one, is none.
    for given in [Some(String::new()), Some(secret.clone()), None] {
        let secrets = KeySecrets::new(secret.clone(), given);
        assert_eq!(secrets.lookup_hashes("k").1, None);
    }
    let secrets = KeySecrets::new(secret.clone(), Some(previous.clone()));
    assert_eq!(
        secrets.lookup_hashes("k"),
        (
            legacy_hash_bare("k", &secret),
            Some(legacy_hash_bare("k", &previous))
        )
    );
    let key = Uuid::new_v4().to_string();
    assert_eq!(
        secrets.reveal(&encrypt(&key, &secret)).as_deref(),
        Some(key.as_str())
    );
    assert_eq!(
        secrets.reveal(&encrypt(&key, &previous)).as_deref(),
        Some(key.as_str())
    );
    assert_eq!(secrets.reveal(&key).as_deref(), Some(key.as_str()));
    // Under another secret it reads as something else, as crypto-js reads
    // it, never as the key.
    let undecryptable = encrypt(&key, "another-secret");
    assert_ne!(
        secrets.reveal(&undecryptable).as_deref(),
        Some(key.as_str())
    );
    assert!(secrets.holds(&key.to_uppercase(), Some(&encrypt(&key, &secret))));
    assert!(!secrets.holds(&key, Some(&undecryptable)));
    assert!(!secrets.holds(&key, None));
    assert!(!secrets.holds("", Some("")));
}

/// A fence nobody can reach.
#[derive(Debug)]
struct Unreachable;

#[async_trait]
impl DistributedLock for Unreachable {
    async fn acquire(&self, _key: &str, _ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        Err(CacheError::Backend("the cache is unreachable".to_string()))
    }

    async fn release(&self, _lease: &LockLease) -> Result<bool, CacheError> {
        Ok(false)
    }
}

/// Makes every later write of the rows named in `refused_rows` fail, as a
/// database that refuses them would.
async fn refuse_writes(pool: &PgPool, tables: &[&str]) -> Result<(), sqlx::Error> {
    sqlx::query(r#"CREATE TABLE "refused_rows" ("id" uuid PRIMARY KEY)"#)
        .execute(pool)
        .await?;
    sqlx::query(
        r#"CREATE FUNCTION refuse_row() RETURNS trigger LANGUAGE plpgsql AS $body$
           BEGIN
             IF EXISTS (SELECT 1 FROM "refused_rows" WHERE "id" = NEW."_id") THEN
               RAISE EXCEPTION 'this row is refused';
             END IF;
             RETURN NEW;
           END $body$"#,
    )
    .execute(pool)
    .await?;
    for table in tables {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"CREATE TRIGGER "refuse_{table}" BEFORE UPDATE ON "{table}" FOR EACH ROW EXECUTE FUNCTION refuse_row()"#
        )))
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn refuse(pool: &PgPool, row: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(r#"INSERT INTO "refused_rows" ("id") VALUES ($1)"#)
        .bind(row)
        .execute(pool)
        .await?;
    Ok(())
}

struct SeededSecret<'a> {
    project: Uuid,
    stored: &'a str,
    access: &'a str,
    created_at: DateTime<Utc>,
}

async fn seed_secret(pool: &PgPool, secret: SeededSecret<'_>) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncomingRequestSecret" ("_id", "version", "projectId", "name", "secretValue", "monitorAccess", "createdAt")
           VALUES ($1, 1, $2, 'Secret', $3, $4, $5)"#,
    )
    .bind(id)
    .bind(secret.project)
    .bind(secret.stored)
    .bind(secret.access)
    .bind(secret.created_at)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_label(pool: &PgPool, project: Uuid) -> Result<Uuid, sqlx::Error> {
    let label = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color") VALUES ($1, 1, $2, $3, $3, '#000000')"#,
    )
    .bind(label)
    .bind(project)
    .bind(format!("label-{label}"))
    .execute(pool)
    .await?;
    Ok(label)
}

/// When the monitor last received a request with a valid secret, without
/// one and why.
async fn secret_activity(
    pool: &PgPool,
    monitor: Uuid,
) -> Result<(Option<DateTime<Utc>>, Option<DateTime<Utc>>, Option<String>), sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "incomingRequestWithSecretAt", "incomingRequestWithoutSecretAt", "incomingRequestWithoutSecretReason" FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(monitor)
    .fetch_one(pool)
    .await?;
    Ok((row.try_get(0)?, row.try_get(1)?, row.try_get(2)?))
}

async fn last_used(pool: &PgPool, secret: Uuid) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "lastUsedAt" FROM "IncomingRequestSecret" WHERE "_id" = $1"#)
        .bind(secret)
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn holds_a_request_to_its_projects_secret_as_node_does() -> TestResult {
    ou_testkit::trace_everything();
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let (encryption_secret, _) = key_secrets();
    let project = seed_project(&pool, true).await?;
    let monitor = seed_monitor(&pool, project, INCOMING_REQUEST).await?;
    let labelled = seed_monitor(&pool, project, INCOMING_REQUEST).await?;
    let gone = seed_monitor(&pool, project, INCOMING_REQUEST).await?;
    sqlx::query(r#"UPDATE "Monitor" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(gone)
        .execute(&pool)
        .await?;
    let label = seed_label(&pool, project).await?;
    let removed_label = seed_label(&pool, project).await?;
    sqlx::query(r#"UPDATE "Label" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(removed_label)
        .execute(&pool)
        .await?;
    for label in [label, removed_label] {
        sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
            .bind(labelled)
            .bind(label)
            .execute(&pool)
            .await?;
    }
    let now = at("2026-12-13T12:00:00.000Z")?;
    let value = |name: &str| format!("{name}-{}", Uuid::new_v4());
    let (all_value, specific_value, labels_value) =
        (value("all"), value("specific"), value("labels"));
    // Newest first, as Node reads them.
    let all = seed_secret(
        &pool,
        SeededSecret {
            project,
            stored: &encrypt(&all_value, &encryption_secret),
            access: "All Monitors",
            created_at: now - ChronoDuration::minutes(1),
        },
    )
    .await?;
    let specific = seed_secret(
        &pool,
        SeededSecret {
            project,
            stored: &specific_value,
            access: "Specific Monitors",
            created_at: now - ChronoDuration::minutes(2),
        },
    )
    .await?;
    for listed in [monitor, gone] {
        sqlx::query(
            r#"INSERT INTO "IncomingRequestSecretMonitor" ("incomingRequestSecretId", "monitorId") VALUES ($1, $2)"#,
        )
        .bind(specific)
        .bind(listed)
        .execute(&pool)
        .await?;
    }
    let labels = seed_secret(
        &pool,
        SeededSecret {
            project,
            stored: &labels_value,
            access: "Monitors With Labels",
            created_at: now - ChronoDuration::minutes(3),
        },
    )
    .await?;
    for label in [label, removed_label] {
        sqlx::query(
            r#"INSERT INTO "IncomingRequestSecretLabel" ("incomingRequestSecretId", "labelId") VALUES ($1, $2)"#,
        )
        .bind(labels)
        .bind(label)
        .execute(&pool)
        .await?;
    }
    // One whose access is empty is for every monitor, as Node reads it.
    let unlimited_value = value("unlimited");
    let unlimited = seed_secret(
        &pool,
        SeededSecret {
            project,
            stored: &encrypt(&unlimited_value, &encryption_secret),
            access: "",
            created_at: now - ChronoDuration::minutes(4),
        },
    )
    .await?;
    // A blank one and a deleted one are none.
    seed_secret(
        &pool,
        SeededSecret {
            project,
            stored: "   ",
            access: "All Monitors",
            created_at: now,
        },
    )
    .await?;
    let deleted = seed_secret(
        &pool,
        SeededSecret {
            project,
            stored: "deleted-value",
            access: "All Monitors",
            created_at: now,
        },
    )
    .await?;
    sqlx::query(r#"UPDATE "IncomingRequestSecret" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(deleted)
        .execute(&pool)
        .await?;

    let secrets = KeySecrets::new(encryption_secret.clone(), None);
    let fence: Arc<dyn DistributedLock> = Arc::new(LocalCacheBackend::new(100));
    let gate = SecretGate::new(pool.clone(), secrets.clone(), Some(fence));
    assert!(!format!("{gate:?}").contains(&encryption_secret));
    let policy = gate.load_policy(project).await?;
    assert!(policy.is_required);
    let expected = vec![
        PolicySecret {
            secret_id: all.to_string(),
            secret_hash: hash_secret(&all_value),
            monitor_access: "All Monitors".to_string(),
            monitor_ids: Vec::new(),
            label_ids: Vec::new(),
        },
        PolicySecret {
            secret_id: specific.to_string(),
            secret_hash: hash_secret(&specific_value),
            monitor_access: "Specific Monitors".to_string(),
            monitor_ids: vec![monitor.to_string()],
            label_ids: Vec::new(),
        },
        PolicySecret {
            secret_id: labels.to_string(),
            secret_hash: hash_secret(&labels_value),
            monitor_access: "Monitors With Labels".to_string(),
            monitor_ids: Vec::new(),
            label_ids: vec![label.to_string()],
        },
        PolicySecret {
            secret_id: unlimited.to_string(),
            secret_hash: hash_secret(&unlimited_value),
            monitor_access: "All Monitors".to_string(),
            monitor_ids: Vec::new(),
            label_ids: Vec::new(),
        },
    ];
    assert_eq!(policy.secrets, expected);
    // A project that is not there asks for nothing.
    assert_eq!(
        gate.load_policy(Uuid::new_v4()).await?,
        SecretPolicy::default()
    );

    // A valid secret in the header Node reads, and as the bearer token:
    // accepted, the token redacted, and when it was used written down.
    let headers = json!({
        "X-OneUptime-Secret": all_value,
        "Authorization": format!("Bearer {all_value}"),
        "Accept": "*/*",
    });
    let decision = gate
        .decide_in_worker(project, monitor, &[], &headers, None, now)
        .await?;
    assert_eq!(decision.verdict, SecretVerdict::Accepted);
    assert!(!decision.is_refused);
    assert_eq!(
        Value::Object(decision.request_headers),
        json!({ "Authorization": "Bearer [REDACTED]", "Accept": "*/*" })
    );
    assert_eq!(
        secret_activity(&pool, monitor).await?,
        (Some(now), None, None)
    );
    assert_eq!(last_used(&pool, all).await?, Some(now));
    // Written down at most every five minutes.
    let later = now + ChronoDuration::minutes(1);
    gate.decide_in_worker(
        project,
        monitor,
        &[hash_secret(&all_value)],
        &json!({}),
        None,
        later,
    )
    .await?;
    assert_eq!(secret_activity(&pool, monitor).await?.0, Some(now));
    assert_eq!(last_used(&pool, all).await?, Some(now));

    // A secret for another monitor, and none: refused, and why written down.
    let decision = gate
        .decide_in_worker(
            project,
            labelled,
            &[hash_secret(&specific_value)],
            &json!({ "a": "b" }),
            None,
            now,
        )
        .await?;
    assert_eq!(decision.verdict, SecretVerdict::NotRecognized);
    assert!(decision.is_refused);
    assert_eq!(Value::Object(decision.request_headers), json!({ "a": "b" }));
    assert_eq!(
        secret_activity(&pool, labelled).await?,
        (None, Some(now), Some("Secret Not For Monitor".to_string()))
    );
    // The labelled monitor's secret is its label's.
    let decision = gate
        .decide_in_worker(
            project,
            labelled,
            &[hash_secret(&labels_value)],
            &json!({}),
            None,
            now,
        )
        .await?;
    assert_eq!(decision.verdict, SecretVerdict::Accepted);
    assert_eq!(last_used(&pool, labels).await?, Some(now));
    let decision = gate
        .decide_in_worker(
            project,
            monitor,
            &[hash_secret(&specific_value)],
            &json!({}),
            None,
            now,
        )
        .await?;
    assert_eq!(decision.verdict, SecretVerdict::Accepted);

    // Nothing written down without a fence, or when it cannot be reached.
    let quiet = seed_monitor(&pool, project, INCOMING_REQUEST).await?;
    let unfenced = SecretGate::new(pool.clone(), secrets.clone(), None);
    let unreachable = SecretGate::new(pool.clone(), secrets.clone(), Some(Arc::new(Unreachable)));
    for gate in [&unfenced, &unreachable] {
        let decision = gate
            .decide_in_worker(project, quiet, &[], &json!({}), None, now)
            .await?;
        assert_eq!(decision.verdict, SecretVerdict::Missing);
        let decision = gate
            .decide_in_worker(
                project,
                quiet,
                &[hash_secret(&all_value)],
                &json!({}),
                None,
                now,
            )
            .await?;
        assert_eq!(decision.verdict, SecretVerdict::Accepted);
    }
    assert_eq!(secret_activity(&pool, quiet).await?, (None, None, None));

    // A request without a secret: why is written down as "No Secret".
    let fresh_fence: Arc<dyn DistributedLock> = Arc::new(LocalCacheBackend::new(100));
    let gate = SecretGate::new(pool.clone(), secrets.clone(), Some(fresh_fence));
    gate.decide_in_worker(project, quiet, &[], &json!({}), None, now)
        .await?;
    assert_eq!(
        secret_activity(&pool, quiet).await?,
        (None, Some(now), Some("No Secret".to_string()))
    );

    // What cannot be written down is let go.
    refuse_writes(&pool, &["Monitor", "IncomingRequestSecret"]).await?;
    let refused = seed_monitor(&pool, project, INCOMING_REQUEST).await?;
    refuse(&pool, refused).await?;
    refuse(&pool, all).await?;
    let fresh_fence: Arc<dyn DistributedLock> = Arc::new(LocalCacheBackend::new(100));
    let gate = SecretGate::new(pool.clone(), secrets.clone(), Some(fresh_fence));
    let decision = gate
        .decide_in_worker(
            project,
            refused,
            &[hash_secret(&all_value)],
            &json!({}),
            None,
            now,
        )
        .await?;
    assert_eq!(decision.verdict, SecretVerdict::Accepted);
    let decision = gate
        .decide_in_worker(project, refused, &[], &json!({}), None, now)
        .await?;
    assert_eq!(decision.verdict, SecretVerdict::Missing);
    assert_eq!(secret_activity(&pool, refused).await?, (None, None, None));
    assert_eq!(last_used(&pool, all).await?, Some(now));

    // Not required: a request without one is let through.
    let open_project = seed_project(&pool, false).await?;
    let open_monitor = seed_monitor(&pool, open_project, INCOMING_REQUEST).await?;
    let decision = gate
        .decide_in_worker(
            open_project,
            open_monitor,
            &[],
            &json!({}),
            Some("Expired Signature"),
            now,
        )
        .await?;
    assert_eq!(decision.verdict, SecretVerdict::NotRequired);
    assert!(!decision.is_refused);

    // The database gone: an error.
    pool.close().await;
    assert!(gate
        .decide_in_worker(project, monitor, &[], &json!({}), None, now)
        .await
        .is_err());
    Ok(())
}

/// A sender that has one secret for a monitor and sends it to another one: whoever may read that
/// monitor's incidents may not read the project's secrets.
#[tokio::test]
async fn a_secret_of_other_monitors_is_kept_out_of_what_a_monitor_is_judged_on() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let now = at("2026-12-13T12:00:00.000Z")?;
    let fence: Arc<dyn DistributedLock> = Arc::new(LocalCacheBackend::new(100));
    let secrets = KeySecrets::new(key_secrets().0, None);
    let gate = SecretGate::new(pool.clone(), secrets, Some(fence));
    for (is_required, verdict) in [
        (false, SecretVerdict::NotRequired),
        (true, SecretVerdict::NotRecognized),
    ] {
        let project = seed_project(&pool, is_required).await?;
        let covered = seed_monitor(&pool, project, INCOMING_REQUEST).await?;
        let other = seed_monitor(&pool, project, INCOMING_REQUEST).await?;
        let value = Uuid::new_v4().to_string();
        let seeded = SeededSecret {
            project,
            stored: &value,
            access: "Specific Monitors",
            created_at: now,
        };
        let secret = seed_secret(&pool, seeded).await?;
        sqlx::query(
            r#"INSERT INTO "IncomingRequestSecretMonitor" ("incomingRequestSecretId", "monitorId") VALUES ($1, $2)"#,
        )
        .bind(secret)
        .bind(covered)
        .execute(&pool)
        .await?;

        let sent = |token: &str| json!({ "authorization": format!("Bearer {token}"), "a": "b" });
        let judged = gate
            .decide_in_worker(project, other, &[], &sent(&value), None, now)
            .await?;
        assert_eq!(judged.verdict, verdict);
        assert_eq!(Value::Object(judged.request_headers), sent("[REDACTED]"));
        // It was not used: the monitor is none of those it is for.
        assert_eq!(last_used(&pool, secret).await?, None);

        // A token that is none of the project's secrets is the sender's own, as the docs say.
        let of_the_sender = sent("the sender's own");
        let judged = gate
            .decide_in_worker(project, other, &[], &of_the_sender, None, now)
            .await?;
        assert_eq!(Value::Object(judged.request_headers), of_the_sender);
    }
    Ok(())
}
