//! The incoming request endpoint's decision on a request before it answers
//! (`IncomingRequestSecretGate.decideAtEdge`), held to Node's decisions on
//! the same requests with the same stores (`fixtures/node_monitor_edge.json`),
//! its count of wrong secrets (`WrongIncomingRequestSecretLimit`), and both
//! monitor endpoints on Node's tables (`MonitorIngestState::on_postgres`).
//!
//! The fixture names every SHA-256 of a project's secret by the secret it
//! was made of (`hashSecret(...)`), so that no digest of one is written
//! down in it.

use async_trait::async_trait;
use axum::body::{Body, Bytes};
use axum::http::{header::RETRY_AFTER, HeaderMap, Method, Request, StatusCode};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use fred::interfaces::KeysInterface;
use fred::types::Builder;
use futures::stream;
use http_body_util::BodyExt;
use ou_cache::testing::each_server_cache;
use ou_cache::{
    CacheBackend, DistributedLock, LocalCacheBackend, LockLease, ServerCache, ValkeyCacheBackend,
};
use ou_crypto::{encrypt, legacy_hash_bare};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_ingest::auth::MemoryJobEnqueuer;
use ou_ingest::monitor_ingest::{
    self, refusal_message, IncomingMonitorAtEdge, IncomingRequestMonitorPolicy, LookupError,
    MonitorIngestState, MonitorKeyLookup, PgMonitorKeys, ServerAtEdge, ServerMonitorRecord,
    WrongIncomingRequestSecretLimit, INCOMING_REQUEST_NOT_QUEUED_MESSAGE,
    INCOMING_REQUEST_SECRET_MISSING_MESSAGE, INCOMING_REQUEST_SECRET_NOT_RECOGNIZED_MESSAGE,
    INCOMING_REQUEST_SIGNATURE_EXPIRED_MESSAGE, INCOMING_REQUEST_SIGNATURE_REPLAYED_MESSAGE,
    MONITOR_NOT_FOUND_MESSAGE, WRONG_INCOMING_REQUEST_SECRETS_MESSAGE,
};
use ou_ingest::wire::UNEXPLAINED_SERVER_ERROR_MESSAGE;
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_monitor::edge::{EdgeKeys, SignatureMemory};
use ou_monitor::incoming_request_stores::{
    IncomingRequestPendingStore, IncomingRequestReceivedAtStore, PendingRequestLimits,
};
use ou_monitor::incoming_secrets::{
    hash_secret, PolicyMonitor, SecretDecision, SecretPolicy, SecretProblem, SecretVerdict,
};
use ou_monitor::incoming_signature::{sign, MatchedSignature, SignatureScheme, SigningSecret};
use ou_monitor::ingest_jobs::jobs;
use ou_monitor::monitor_keys::KeySecrets;
use ou_monitor::server_process_watch::WatchedProcesses;
use ou_security::{
    get_ipv6_network_rate_limit, seconds_until_window_end, window_index_for, ClientIpResolver,
    DistinctRefusal, RateLimitStore, RateLimitStoreError,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::convert::Infallible;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

/// The time Node decided at.
const NOW: i64 = 1_765_627_200;

fn node_now() -> DateTime<Utc> {
    DateTime::from_timestamp(NOW, 0).unwrap_or_default()
}

fn node() -> Result<Value, Box<dyn Error + Send + Sync>> {
    Ok(serde_json::from_str(include_str!(
        "../fixtures/node_monitor_edge.json"
    ))?)
}

fn text<'a>(value: &'a Value, field: &str) -> Result<&'a str, Box<dyn Error + Send + Sync>> {
    Ok(value[field]
        .as_str()
        .ok_or_else(|| format!("no {field} in {value}"))?)
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// A hash the fixture names by the secret it was made of, made here.
fn named_hash(named: &str) -> String {
    if let Some(secret) = named
        .strip_prefix("upper(hashSecret(")
        .and_then(|rest| rest.strip_suffix("))"))
    {
        return hash_secret(secret).to_uppercase();
    }
    named
        .strip_prefix("hashSecret(")
        .and_then(|rest| rest.strip_suffix(')'))
        .map_or_else(|| named.to_string(), hash_secret)
}

/// Every hash the fixture names in `value`, made here.
fn with_hashes(value: &Value) -> Value {
    match value {
        Value::String(named) => Value::String(named_hash(named)),
        Value::Array(items) => Value::Array(items.iter().map(with_hashes).collect()),
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(name, field)| (name.clone(), with_hashes(field)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// The installation's token signing key Node's digests were made under,
/// made at run time.
fn signing_key() -> String {
    "0123456789abcdef".repeat(4)
}

async fn send(
    app: &axum::Router,
    req: Request<Body>,
) -> Result<(StatusCode, HeaderMap, Value), Box<dyn Error + Send + Sync>> {
    let response = app.clone().oneshot(req).await?;
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await?.to_bytes();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, headers, body))
}

// ============================================================================
// Node's decisions, with Node's stores stubbed as Node's run stubbed them
// ============================================================================

/// What the decision asked of its stores.
#[derive(Debug, Default)]
struct Calls {
    signing_secrets_read: bool,
    remembered: Option<Value>,
    recorded: Vec<Value>,
}

/// The stores of one of Node's scenarios.
#[derive(Debug)]
struct ScenarioKeys {
    case: Value,
    values: (String, String),
    calls: Mutex<Calls>,
}

#[async_trait]
impl MonitorKeyLookup for ScenarioKeys {
    async fn find_incoming(
        &self,
        _secret_key: &str,
    ) -> Result<Option<IncomingMonitorAtEdge>, LookupError> {
        if self.case["notFound"] == true {
            return Ok(None);
        }
        if self.case["policyThrows"] == true {
            return Err("unreadable".into());
        }
        let node = node()?;
        let policy: SecretPolicy = serde_json::from_value(with_hashes(&self.case["policy"]))?;
        Ok(Some(IncomingMonitorAtEdge {
            monitor_id: text(&node, "monitor")?.to_string(),
            project_id: text(&node, "project")?.to_string(),
            policy,
            monitor: PolicyMonitor {
                monitor_id: Some(text(&node, "monitor")?.to_string()),
                label_ids: strings(&self.case["labelIds"]),
            },
        }))
    }

    async fn signing_secrets(
        &self,
        _monitor: &IncomingMonitorAtEdge,
    ) -> Result<Vec<SigningSecret>, LookupError> {
        self.calls.lock().signing_secrets_read = true;
        if let Some(secrets) = self.case["signingSecrets"].as_array() {
            return secrets
                .iter()
                .map(|secret| {
                    Ok(SigningSecret {
                        secret_id: text(secret, "secretId")?.to_string(),
                        value: text(secret, "value")?.to_string(),
                    })
                })
                .collect();
        }
        Ok(vec![
            SigningSecret {
                secret_id: "a".to_string(),
                value: self.values.0.clone(),
            },
            SigningSecret {
                secret_id: "b".to_string(),
                value: self.values.1.clone(),
            },
        ])
    }

    async fn remember_accepted(&self, signature: &MatchedSignature) -> SignatureMemory {
        self.calls.lock().remembered = Some(json!({
            "scheme": signature.scheme.as_str(),
            "digest": signature.digest,
            "hasTimestamp": signature.has_timestamp,
        }));
        if self.case["replayed"] == true {
            return SignatureMemory::SeenBefore;
        }
        SignatureMemory::NotKept
    }

    async fn forget_accepted(&self, _remembered: &LockLease) {}

    async fn record_refusal(&self, monitor: &IncomingMonitorAtEdge, decision: &SecretDecision) {
        self.calls.lock().recorded.push(json!({
            "monitorId": monitor.monitor_id,
            "sentValidSecret": decision.sent_valid_secret,
            "problem": decision.problem.map(SecretProblem::as_str),
        }));
    }

    async fn find_server(&self, _secret_key: &str) -> Result<Option<ServerAtEdge>, LookupError> {
        Ok(None)
    }

    async fn record_server_report(&self, _monitor: &ServerAtEdge, _received_at: DateTime<Utc>) {}
}

/// One `check_and_add_distinct` call.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Counted {
    address_key: String,
    network_key: Option<String>,
    value: Option<String>,
    address_limit: u64,
    network_limit: u64,
    ttl_seconds: u64,
}

/// A count of wrong secrets that writes down what it is asked, and refuses
/// as it is told.
#[derive(Debug, Default)]
struct CountingStore {
    refuse_before: bool,
    refuse_count: bool,
    refuse_network: bool,
    fail: bool,
    hang: bool,
    counted: Mutex<Vec<Counted>>,
}

#[async_trait]
impl RateLimitStore for CountingStore {
    fn now_ms(&self) -> u64 {
        u64::try_from(NOW).unwrap_or_default() * 1000 + 123
    }

    async fn get_count(&self, _key: &str) -> Result<u64, RateLimitStoreError> {
        Ok(0)
    }

    async fn increment_by(&self, _: &str, _: u64, _: u64) -> Result<u64, RateLimitStoreError> {
        Ok(0)
    }

    async fn decrement_by(&self, _: &str, _: u64, _: u64) -> Result<u64, RateLimitStoreError> {
        Ok(0)
    }

    async fn check_and_add_distinct(
        &self,
        address_key: &str,
        network_key: Option<&str>,
        value: Option<&str>,
        address_limit: u64,
        network_limit: u64,
        ttl_seconds: u64,
    ) -> Result<DistinctRefusal, RateLimitStoreError> {
        self.counted.lock().push(Counted {
            address_key: address_key.to_string(),
            network_key: network_key.map(str::to_string),
            value: value.map(str::to_string),
            address_limit,
            network_limit,
            ttl_seconds,
        });
        if self.hang {
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
        if self.fail {
            return Err(RateLimitStoreError::Unavailable("down".to_string()));
        }
        let refuses = match value {
            None => self.refuse_before,
            Some(_) => self.refuse_count,
        };
        Ok(match (refuses, self.refuse_network) {
            (false, _) => DistinctRefusal::Allowed,
            (true, false) => DistinctRefusal::Address {
                first_in_window: value.is_some(),
            },
            (true, true) => DistinctRefusal::Ipv6Network {
                first_in_window: value.is_some(),
            },
        })
    }

    async fn claim_once(
        &self,
        _key: &str,
        _value: &str,
        _ttl: u64,
    ) -> Result<bool, RateLimitStoreError> {
        Ok(true)
    }
}

/// The client every scenario's request comes from, through the one proxy
/// trusted by default.
const CLIENT: &str = "198.51.100.20";

#[tokio::test]
async fn decides_on_a_request_at_the_endpoint_as_node_does() -> TestResult {
    let node = node()?;
    assert_eq!(node["now"], json!(NOW));
    let values = (
        text(&node["values"], "a")?.to_string(),
        text(&node["values"], "b")?.to_string(),
    );
    let monitor = text(&node, "monitor")?;
    let messages = &node["messages"];
    // Node's words, every one.
    assert_eq!(messages["missing"], INCOMING_REQUEST_SECRET_MISSING_MESSAGE);
    assert_eq!(
        messages["notRecognized"],
        INCOMING_REQUEST_SECRET_NOT_RECOGNIZED_MESSAGE
    );
    assert_eq!(
        messages["expired"],
        INCOMING_REQUEST_SIGNATURE_EXPIRED_MESSAGE
    );
    assert_eq!(
        messages["replayed"],
        INCOMING_REQUEST_SIGNATURE_REPLAYED_MESSAGE
    );
    let limit_of_node = &node["wrongSecretLimit"];
    assert_eq!(
        limit_of_node["message"],
        WRONG_INCOMING_REQUEST_SECRETS_MESSAGE
    );
    assert_eq!(
        limit_of_node["windowSeconds"],
        json!(WrongIncomingRequestSecretLimit::WINDOW_SECONDS)
    );
    assert_eq!(
        limit_of_node["perAddress"],
        json!(WrongIncomingRequestSecretLimit::PER_ADDRESS)
    );

    let scenarios = node["gate"].as_array().ok_or("the gate")?;
    assert_eq!(scenarios.len(), 26);
    for case in scenarios {
        let name = text(case, "name")?;
        let keys = Arc::new(ScenarioKeys {
            case: case.clone(),
            values: values.clone(),
            calls: Mutex::new(Calls::default()),
        });
        let store = Arc::new(CountingStore {
            refuse_before: case["refuseBefore"] == true,
            refuse_count: case["refuseCount"] == true,
            ..CountingStore::default()
        });
        let limit = Arc::new(WrongIncomingRequestSecretLimit::new(
            store.clone(),
            &signing_key(),
        ));
        let jobs = Arc::new(MemoryJobEnqueuer::new());
        let mut state = MonitorIngestState::with_lookup(keys.clone(), jobs.clone());
        state.wrong_secrets = Some(limit.clone());
        state.clock = node_now;
        let app = monitor_ingest::router(state);

        // A handshake, so that whether the request may count for its
        // monitor shows in the answer.
        let mut req = Request::builder()
            .method(Method::GET)
            .uri(format!("/incoming-request/{monitor}"))
            .header("content-type", "application/json")
            .header("x-forwarded-for", CLIENT)
            .header("x-okta-verification-challenge", "okta-challenge");
        for presented in strings(&case["presented"]) {
            req = req.header("x-oneuptime-secret", presented);
        }
        if let Some(headers) = case["headers"].as_object() {
            for (header, value) in headers {
                req = req.header(header.as_str(), value.as_str().ok_or("a header")?);
            }
        }
        let body = text(&node, "body")?.to_string();
        let (status, headers, answer) = send(&app, req.body(Body::from(body))?).await?;

        let decision = with_hashes(&case["decision"]);
        let may_record_arrival = decision["mayRecordArrival"] == true;
        match decision["refusalKind"].as_str() {
            Some("TooManyWrongSecrets") => {
                assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{name}");
                let retry_after = seconds_until_window_end(
                    store.now_ms(),
                    WrongIncomingRequestSecretLimit::WINDOW_SECONDS,
                );
                assert_eq!(
                    headers.get("retry-after").and_then(|v| v.to_str().ok()),
                    Some(retry_after.to_string().as_str()),
                    "{name}"
                );
                assert_eq!(
                    answer,
                    json!({ "error": decision["refusalMessage"] }),
                    "{name}"
                );
                assert!(jobs.snapshot().is_empty(), "{name}");
            }
            Some(kind) => {
                assert_eq!(kind, "NotAuthenticated", "{name}");
                assert_eq!(status, StatusCode::UNAUTHORIZED, "{name}");
                assert_eq!(
                    answer,
                    json!({ "error": decision["refusalMessage"] }),
                    "{name}"
                );
                assert!(jobs.snapshot().is_empty(), "{name}");
            }
            None => {
                assert_eq!(status, StatusCode::OK, "{name}");
                // The handshake is answered only for a request that counts.
                let answered = json!({ "verification": "okta-challenge" });
                assert_eq!(answer == answered, may_record_arrival, "{name}: {answer}");
                if case["notFound"] == true {
                    // Node's worker dropped it. Nothing is queued for it here.
                    assert!(jobs.snapshot().is_empty(), "{name}");
                    continue;
                }
                let job = jobs.snapshot().pop().ok_or("a job")?;
                let data = &job.payload["data"];
                let mut hashes: Vec<String> = strings(&case["presented"])
                    .iter()
                    .map(|secret| hash_secret(secret))
                    .collect();
                if let Some(signed) = decision["signedWithSecretHash"].as_str() {
                    if !hashes.iter().any(|hash| hash == signed) {
                        hashes.push(signed.to_string());
                    }
                }
                assert_eq!(data["presentedSecretHashes"], json!(hashes), "{name}");
                assert_eq!(
                    data.get("signatureProblem"),
                    decision.get("signatureProblem"),
                    "{name}"
                );
                assert_eq!(
                    data["answeredVerification"] == "Okta",
                    may_record_arrival,
                    "{name}"
                );
                assert_eq!(data["ingestionTimestamp"], "2025-12-13T12:00:00.000Z");
            }
        }

        // What it asked of its stores, as Node's decision asked of them.
        let expected = with_hashes(&case["calls"]);
        let calls = keys.calls.lock();
        assert_eq!(
            json!(calls.signing_secrets_read),
            expected["signingSecretsRead"],
            "{name}"
        );
        assert_eq!(
            calls.remembered.clone().unwrap_or(Value::Null),
            expected["remembered"],
            "{name}"
        );
        // What it wrote down on the monitor: only a refusal that sent no
        // valid secret is written (EdgeKeys.record_refusal, held to Node in
        // ou-monitor's tests).
        let written: Vec<&Value> = calls
            .recorded
            .iter()
            .filter(|recorded| recorded["sentValidSecret"] == false)
            .collect();
        assert_eq!(
            written.first().copied().unwrap_or(&Value::Null),
            &expected["recorded"],
            "{name}"
        );
        assert!(written.len() <= 1, "{name}");
        // Counted, each wrong value once, as its digest; checked before any
        // secret was compared when a credential was presented.
        let counted = store.counted.lock().clone();
        let checked = counted.iter().any(|counted| counted.value.is_none());
        assert_eq!(json!(checked), expected["checkedBeforeComparing"], "{name}");
        let wrong: Vec<String> = counted
            .iter()
            .filter_map(|counted| counted.value.clone())
            .collect();
        let expected_wrong: Vec<String> = strings(&expected["wrongValues"])
            .iter()
            .map(|value| limit.digest_of(monitor, value))
            .collect();
        assert_eq!(wrong, expected_wrong, "{name}");
        let window = window_index_for(
            store.now_ms(),
            WrongIncomingRequestSecretLimit::WINDOW_SECONDS,
        );
        for counted in &counted {
            assert_eq!(
                counted,
                &Counted {
                    address_key: format!(
                        "{}{{{monitor}}}:{CLIENT}:{window}",
                        WrongIncomingRequestSecretLimit::KEY_PREFIX
                    ),
                    network_key: None,
                    value: counted.value.clone(),
                    address_limit: 10,
                    network_limit: get_ipv6_network_rate_limit(10),
                    ttl_seconds: 1800,
                },
                "{name}"
            );
        }
    }
    Ok(())
}

#[test]
fn refuses_in_nodes_words() {
    use SecretVerdict::{Accepted, Missing, NotRecognized};
    let cases = [
        (Missing, None, INCOMING_REQUEST_SECRET_MISSING_MESSAGE),
        (
            Missing,
            Some(SecretProblem::ExpiredSignature),
            INCOMING_REQUEST_SECRET_MISSING_MESSAGE,
        ),
        (
            NotRecognized,
            None,
            INCOMING_REQUEST_SECRET_NOT_RECOGNIZED_MESSAGE,
        ),
        (
            NotRecognized,
            Some(SecretProblem::WrongSecret),
            INCOMING_REQUEST_SECRET_NOT_RECOGNIZED_MESSAGE,
        ),
        (
            NotRecognized,
            Some(SecretProblem::ExpiredSignature),
            INCOMING_REQUEST_SIGNATURE_EXPIRED_MESSAGE,
        ),
        (Accepted, None, INCOMING_REQUEST_SECRET_MISSING_MESSAGE),
    ];
    for (verdict, problem, said) in cases {
        assert_eq!(
            refusal_message(verdict, problem),
            said,
            "{verdict:?} {problem:?}"
        );
    }
}

// ============================================================================
// The count of wrong secrets
// ============================================================================

#[tokio::test]
async fn counts_wrong_secrets_under_nodes_digests() -> TestResult {
    // The warning a client's first refusal in a window logs, with its fields.
    ou_testkit::trace_everything();
    let node = node()?;
    let monitor = text(&node, "monitor")?;
    let store = Arc::new(CountingStore::default());
    let limit = WrongIncomingRequestSecretLimit::new(store.clone(), &signing_key());
    // Node's digest of each wrong value, in any case.
    let digests = node["wrongSecretDigests"].as_array().ok_or("the digests")?;
    assert_eq!(digests.len(), 3);
    for case in digests {
        let value = named_hash(text(case, "value")?);
        assert_eq!(
            limit.digest_of(monitor, &value),
            text(case, "digest")?,
            "{value}"
        );
    }
    // Never the key it is made with.
    let printed = format!("{limit:?}");
    assert!(!printed.contains(&signing_key()), "{printed}");

    // Each different value once, none empty, under the monitor's one
    // spelling: a monitor's id in any spelling is one count.
    let spelt = format!("{{{}}}", monitor.to_uppercase());
    let wrong = ["", "x", "x", "y"].map(str::to_string);
    assert_eq!(limit.count_wrong("203.0.113.9", &spelt, &wrong).await, None);
    let counted: Vec<Option<String>> = store
        .counted
        .lock()
        .iter()
        .map(|counted| counted.value.clone())
        .collect();
    assert_eq!(
        counted,
        vec![
            Some(limit.digest_of(monitor, "x")),
            Some(limit.digest_of(monitor, "y"))
        ]
    );
    // Something that is no monitor's id is never counted.
    assert_eq!(
        limit.check_before_comparing("203.0.113.9", "ir-1").await,
        None
    );
    assert_eq!(limit.count_wrong("203.0.113.9", "ir-1", &wrong).await, None);
    assert_eq!(store.counted.lock().len(), 2);

    // An IPv6 client is counted in its /64 too; refused there, it waits for
    // the window as well.
    let store = Arc::new(CountingStore {
        refuse_count: true,
        refuse_network: true,
        ..CountingStore::default()
    });
    let limit = WrongIncomingRequestSecretLimit::new(store.clone(), &signing_key());
    let retry_after = limit
        .count_wrong("2001:db8::5", monitor, &["z".to_string()])
        .await;
    assert_eq!(
        retry_after,
        Some(seconds_until_window_end(store.now_ms(), 900))
    );
    let counted = store.counted.lock().clone();
    let window = window_index_for(store.now_ms(), 900);
    assert_eq!(
        counted[0].network_key.as_deref(),
        Some(
            format!(
                "{}{{{monitor}}}:2001:db8:0:0::/64:{window}",
                WrongIncomingRequestSecretLimit::KEY_PREFIX
            )
            .as_str()
        )
    );
    assert_eq!(counted[0].network_limit, get_ipv6_network_rate_limit(10));
    Ok(())
}

#[tokio::test]
async fn a_count_that_fails_refuses_nothing() -> TestResult {
    let monitor = Uuid::new_v4().to_string();
    let failing = Arc::new(CountingStore {
        fail: true,
        refuse_before: true,
        ..CountingStore::default()
    });
    let limit = WrongIncomingRequestSecretLimit::new(failing.clone(), &signing_key());
    for _ in 0..2 {
        assert_eq!(
            limit.check_before_comparing("203.0.113.9", &monitor).await,
            None
        );
    }
    // One that takes too long is given up.
    let hanging = Arc::new(CountingStore {
        hang: true,
        refuse_before: true,
        ..CountingStore::default()
    });
    let limit = WrongIncomingRequestSecretLimit::new(hanging.clone(), &signing_key())
        .with_count_timeout(Duration::from_millis(50));
    let started = std::time::Instant::now();
    assert_eq!(
        limit
            .count_wrong("203.0.113.9", &monitor, &["w".to_string()])
            .await,
        None
    );
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(hanging.counted.lock().len(), 1);
    assert_eq!(
        WrongIncomingRequestSecretLimit::COUNT_TIMEOUT,
        Duration::from_millis(2000)
    );
    Ok(())
}

#[tokio::test]
async fn a_monitor_registered_in_memory_is_counted_only_by_its_id() -> TestResult {
    let (state, _jobs) = MonitorIngestState::in_memory();
    let registered = state.register_incoming_monitor(IncomingRequestMonitorPolicy {
        monitor_id: "ir-not-an-id".to_string(),
        secret_key: "memory-key".to_string(),
        require_secret: true,
        project_secrets: vec![concat!("memory", "-secret-", "right").to_string()],
    });
    assert!(registered);
    let app = monitor_ingest::router(state);
    // Its id is no id: nothing is counted, however many guesses.
    for guess in 0..12 {
        let req = Request::builder()
            .method(Method::POST)
            .uri("/incoming-request/memory-key")
            .header("x-forwarded-for", "198.51.100.77")
            .header("x-oneuptime-secret", format!("guess-{guess}"))
            .body(Body::from("{}"))?;
        assert_eq!(send(&app, req).await?.0, StatusCode::UNAUTHORIZED);
    }
    Ok(())
}

/// A request a probe relayed carries the probe's id, and a handshake it
/// relayed is not marked answered: the probe answered its sender itself.
/// A secret a request both presents and signs with is presented once.
#[tokio::test]
async fn queues_what_a_probe_relayed_as_node_does() -> TestResult {
    let (state, jobs) = MonitorIngestState::in_memory();
    let secret = format!("relayed-{}", Uuid::new_v4());
    let key = Uuid::new_v4().to_string();
    assert!(
        state.register_incoming_monitor(IncomingRequestMonitorPolicy {
            monitor_id: Uuid::new_v4().to_string(),
            secret_key: key.clone(),
            require_secret: true,
            project_secrets: vec![secret.clone()],
        })
    );
    let app = monitor_ingest::router(state);
    let answered = json!({ "verification": "okta-challenge" });

    let relayed = okta_from(
        &key,
        "198.51.100.41",
        &[
            ("oneuptime-probe-id", "probe-7"),
            ("x-oneuptime-secret", &secret),
        ],
    )?;
    let (status, _, answer) = send(&app, relayed).await?;
    assert_eq!((status, answer), (StatusCode::OK, answered.clone()));
    let job = jobs.snapshot().pop().ok_or("a job")?;
    assert_eq!(job.payload["data"]["receivedViaProbeId"], "probe-7");
    assert!(job.payload["data"].get("answeredVerification").is_none());

    // An empty probe id names no probe: the handshake was answered here.
    let unnamed = okta_from(
        &key,
        "198.51.100.41",
        &[("oneuptime-probe-id", ""), ("x-oneuptime-secret", &secret)],
    )?;
    let (status, _, answer) = send(&app, unnamed).await?;
    assert_eq!((status, answer), (StatusCode::OK, answered));
    let job = jobs.snapshot().pop().ok_or("a job")?;
    assert!(job.payload["data"].get("receivedViaProbeId").is_none());
    assert_eq!(job.payload["data"]["answeredVerification"], "Okta");

    let body = r#"{"status":"up"}"#;
    let signature = sign(
        SignatureScheme::OneUptime,
        &secret,
        body.as_bytes(),
        Some(Utc::now().timestamp()),
    );
    let both = post(
        &key,
        "198.51.100.41",
        &[
            ("x-oneuptime-secret", &secret),
            ("x-oneuptime-signature", &signature),
        ],
        body,
    )?;
    assert_eq!(send(&app, both).await?.0, StatusCode::OK);
    let job = jobs.snapshot().pop().ok_or("a job")?;
    assert_eq!(
        job.payload["data"]["presentedSecretHashes"],
        json!([hash_secret(&secret)])
    );
    assert!(job.payload["data"].get("signatureProblem").is_none());
    Ok(())
}

// ============================================================================
// On Node's tables
// ============================================================================

/// The secrets keys are kept under, made at run time.
fn key_secrets() -> (String, KeySecrets) {
    let secret = format!("current-{}", Uuid::new_v4());
    let secrets = KeySecrets::new(secret.clone(), Some(format!("previous-{}", Uuid::new_v4())));
    (secret, secrets)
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
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', 1, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .execute(pool)
    .await?;
    Ok(project)
}

/// A monitor of `monitor_type` whose key, kept in `column` as Node keeps
/// it, is a new id.
async fn seed_monitor(
    pool: &PgPool,
    secret: &str,
    project: Uuid,
    monitor_type: &str,
    column: &str,
) -> Result<(Uuid, String), sqlx::Error> {
    let monitor = Uuid::new_v4();
    let key = Uuid::new_v4().to_string();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "{column}", "{column}Hash")
           VALUES ($1, 1, $2, $3, $3, $4,
                   (SELECT "_id" FROM "MonitorStatus" WHERE "projectId" = $2 LIMIT 1), $5, $6)"#
    )))
    .bind(monitor)
    .bind(project)
    .bind(format!("monitor-{monitor}"))
    .bind(monitor_type)
    .bind(encrypt(&key, secret))
    .bind(legacy_hash_bare(&key, secret))
    .execute(pool)
    .await?;
    Ok((monitor, key))
}

async fn seed_secret(
    pool: &PgPool,
    secret: &str,
    project: Uuid,
    value: &str,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncomingRequestSecret" ("_id", "version", "projectId", "name", "secretValue", "monitorAccess")
           VALUES ($1, 1, $2, 'Secret', $3, 'All Monitors')"#,
    )
    .bind(id)
    .bind(project)
    .bind(encrypt(value, secret))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn queued(pool: &PgPool) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "payload" FROM "ou_jobs" ORDER BY "id""#)
        .fetch_all(pool)
        .await
}

fn post(
    key: &str,
    client: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Result<Request<Body>, axum::http::Error> {
    let mut req = Request::builder()
        .method(Method::POST)
        .uri(format!("/incoming-request/{key}"))
        .header("content-type", "application/json")
        .header("x-forwarded-for", client);
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    req.body(Body::from(body.to_string()))
}

/// An Okta handshake.
fn okta(key: &str) -> Result<Request<Body>, axum::http::Error> {
    okta_from(key, "198.51.100.40", &[])
}

fn okta_from(
    key: &str,
    client: &str,
    headers: &[(&str, &str)],
) -> Result<Request<Body>, axum::http::Error> {
    let mut req = Request::builder()
        .method(Method::GET)
        .uri(format!("/incoming-request/{key}"))
        .header("x-forwarded-for", client)
        .header("x-okta-verification-challenge", "okta-challenge");
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    req.body(Body::empty())
}

#[tokio::test]
async fn decides_on_incoming_requests_over_nodes_tables() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let (secret, secrets) = key_secrets();
    let project = seed_project(&pool, true).await?;
    let (_, key) = seed_monitor(
        &pool,
        &secret,
        project,
        "Incoming Request",
        "incomingRequestSecretKey",
    )
    .await?;
    let right = concat!("project", "-secret-", "right");
    seed_secret(&pool, &secret, project, right).await?;
    let valkey = Arc::new(LocalCacheBackend::new(10_000));
    let state = MonitorIngestState::on_postgres(
        pool.clone(),
        secrets.clone(),
        Some(valkey.clone()),
        &signing_key(),
        ClientIpResolver::default(),
    );
    // Its monitors are Node's rows: none is registered in memory.
    assert!(
        !state.register_incoming_monitor(IncomingRequestMonitorPolicy {
            monitor_id: "ir-1".to_string(),
            secret_key: key.clone(),
            require_secret: false,
            project_secrets: Vec::new(),
        })
    );
    assert!(!state.register_server_monitor(ServerMonitorRecord {
        monitor_id: "sm-1".to_string(),
        secret_key: key.clone(),
        watched_processes: WatchedProcesses::default(),
    }));
    let app = monitor_ingest::router(state);

    // The project requires a secret, of a handshake too.
    for request in [okta(&key)?, post(&key, "198.51.100.30", &[], "{}")?] {
        let (status, _, answer) = send(&app, request).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(
            answer,
            json!({ "error": INCOMING_REQUEST_SECRET_MISSING_MESSAGE })
        );
    }
    assert_eq!(queued(&pool).await?.len(), 0);
    let (status, _, _) = send(
        &app,
        post(
            &key,
            "198.51.100.30",
            &[("x-oneuptime-secret", right)],
            "{}",
        )?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    // Signed with the project's secret, accepted once.
    let body = r#"{"status":"up"}"#;
    let signature = sign(SignatureScheme::GitHub, right, body.as_bytes(), None);
    let signed = [("x-hub-signature-256", signature.as_str())];
    let (status, _, _) = send(&app, post(&key, "198.51.100.30", &signed, body)?).await?;
    assert_eq!(status, StatusCode::OK);
    let job = queued(&pool).await?.pop().ok_or("the signed job")?;
    assert_eq!(
        job["data"]["presentedSecretHashes"],
        json!([hash_secret(right)])
    );
    let (status, _, answer) = send(&app, post(&key, "198.51.100.30", &signed, body)?).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        answer,
        json!({ "error": INCOMING_REQUEST_SIGNATURE_REPLAYED_MESSAGE })
    );
    // Ten different wrong secrets from one client, then it is refused, the
    // right secret too, until the window ends; another client is not.
    for guess in 0..10 {
        let wrong = format!("wrong-{guess}");
        let (status, _, _) = send(
            &app,
            post(
                &key,
                "198.51.100.31",
                &[("x-oneuptime-secret", wrong.as_str())],
                "{}",
            )?,
        )
        .await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{guess}");
    }
    let (status, headers, answer) = send(
        &app,
        post(
            &key,
            "198.51.100.31",
            &[("x-oneuptime-secret", "wrong-10")],
            "{}",
        )?,
    )
    .await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(headers.get("retry-after").is_some());
    assert_eq!(
        answer,
        json!({ "error": WRONG_INCOMING_REQUEST_SECRETS_MESSAGE })
    );
    for (client, refused) in [("198.51.100.31", true), ("198.51.100.32", false)] {
        let (status, _, _) = send(
            &app,
            post(&key, client, &[("x-oneuptime-secret", right)], "{}")?,
        )
        .await?;
        assert_eq!(status == StatusCode::TOO_MANY_REQUESTS, refused, "{client}");
    }

    // Without Valkey nothing is counted, as in Node.
    let bare = MonitorIngestState::on_postgres(
        pool.clone(),
        secrets.clone(),
        None::<Arc<LocalCacheBackend>>,
        &signing_key(),
        ClientIpResolver::default(),
    );
    assert!(bare.wrong_secrets.is_none());
    let bare = monitor_ingest::router(bare);
    for guess in 0..12 {
        let wrong = format!("bare-wrong-{guess}");
        let (status, _, _) = send(
            &bare,
            okta_from(
                &key,
                "198.51.100.33",
                &[("x-oneuptime-secret", wrong.as_str())],
            )?,
        )
        .await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{guess}");
    }
    // A handshake with the right secret is answered.
    let (status, _, answer) = send(
        &bare,
        okta_from(&key, "198.51.100.33", &[("x-oneuptime-secret", right)])?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer, json!({ "verification": "okta-challenge" }));

    // The database unreachable: nothing is decided here, the worker decides.
    let mut unreachable = MonitorIngestState::on_postgres(
        pool.clone(),
        secrets.clone(),
        Some(valkey.clone()),
        &signing_key(),
        ClientIpResolver::default(),
    );
    let jobs = Arc::new(MemoryJobEnqueuer::new());
    unreachable.job_enqueuer = jobs.clone();
    let unreachable = monitor_ingest::router(unreachable);
    pool.close().await;
    // Its monitor and policy are kept, its secrets' values are not.
    let resigned = sign(
        SignatureScheme::GitHub,
        right,
        br#"{"status":"again"}"#,
        None,
    );
    let (status, _, answer) = send(
        &unreachable,
        post(
            &key,
            "198.51.100.34",
            &[("x-hub-signature-256", resigned.as_str())],
            r#"{"status":"again"}"#,
        )?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer, json!({}));
    // A handshake for a key nothing kept is looked up, and cannot be.
    let unknown = Uuid::new_v4().to_string();
    let (status, _, answer) = send(&unreachable, okta(&unknown)?).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer, json!({}));
    let snapshot = jobs.snapshot();
    assert_eq!(snapshot.len(), 2);
    assert!(snapshot
        .iter()
        .all(|job| job.payload["data"].get("signatureProblem").is_none()
            && job.payload["data"].get("answeredVerification").is_none()));
    Ok(())
}

/// What a request without a secret is answered at the address of the monitor with `key`.
async fn answer_without_secret(
    app: &axum::Router,
    key: &str,
) -> Result<(StatusCode, Value), Box<dyn Error + Send + Sync>> {
    let (status, _, answer) = send(app, post(key, "198.51.100.30", &[], "{}")?).await?;
    Ok((status, answer))
}

/// The very first request to a monitor is answered as every later one: with `401` when its project
/// requires a secret and the request has none. It was taken for up to a minute after the monitor
/// was created, or its key reset, and then dropped where its sender does not see it.
#[tokio::test]
async fn the_first_request_to_a_saved_monitor_is_refused_without_the_secret() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let (secret, secrets) = key_secrets();
    let project = seed_project(&pool, true).await?;
    let right = concat!("project", "-secret-", "right");
    seed_secret(&pool, &secret, project, right).await?;

    // What saves monitors, and the endpoint, share a cache.
    let cache = Arc::new(LocalCacheBackend::new(10_000));
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_cache(cache.clone());
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks, &deps)?;
    let config = PgServiceConfig {
        encryption_secret: secret,
        hooks,
        ..PgServiceConfig::default()
    };
    let executor = SqlxPgExecutor::new(pool.clone(), None);
    let service = PgService::new(Arc::new(executor), config);
    let app = monitor_ingest::router(MonitorIngestState::on_postgres(
        pool.clone(),
        secrets,
        Some(cache),
        &signing_key(),
        ClientIpResolver::default(),
    ));

    let monitors = find_table("Monitor").ok_or("no monitors")?;
    let root = InteractionProps::root();
    let monitor = Map::from_iter([
        ("projectId".to_string(), json!(project)),
        ("name".to_string(), json!("Orders")),
        ("monitorType".to_string(), json!("Incoming Request")),
    ]);
    let created = service.create(monitors, monitor, &root, Vec::new()).await?;
    let written = |column: &str| created.record.get(column).and_then(Value::as_str);
    let id = Uuid::parse_str(written("_id").ok_or("the monitor has no id")?)?;
    let key = written("incomingRequestSecretKey").ok_or("the monitor has no key")?;

    let refused = (
        StatusCode::UNAUTHORIZED,
        json!({ "error": INCOMING_REQUEST_SECRET_MISSING_MESSAGE }),
    );
    assert_eq!(answer_without_secret(&app, key).await?, refused);
    let with_secret = [("x-oneuptime-secret", right)];
    let accepted = post(key, "198.51.100.30", &with_secret, "{}")?;
    assert_eq!(send(&app, accepted).await?.0, StatusCode::OK);

    let next = Uuid::new_v4().to_string();
    let reset = Map::from_iter([("incomingRequestSecretKey".to_string(), json!(next))]);
    service
        .update_one_by_id(monitors, id, reset, None, &root)
        .await?;
    assert_eq!(answer_without_secret(&app, &next).await?, refused);
    // The earlier address is no monitor's any more. Its requests are taken and dropped, and so are
    // those to a monitor that was deleted.
    let taken = (StatusCode::OK, json!({}));
    assert_eq!(answer_without_secret(&app, key).await?, taken);
    service.delete_one_by_id(monitors, id, false, &root).await?;
    assert_eq!(answer_without_secret(&app, &next).await?, taken);
    Ok(())
}

#[tokio::test]
async fn checks_a_server_monitors_key_over_nodes_tables() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let (secret, secrets) = key_secrets();
    let project = seed_project(&pool, false).await?;
    let (monitor, key) =
        seed_monitor(&pool, &secret, project, "Server", "serverMonitorSecretKey").await?;
    let steps = json!({"_type": "MonitorSteps", "value": {"monitorStepsInstanceArray": [
        {"_type": "MonitorStep", "value": {"monitorCriteria": {"_type": "MonitorCriteria", "value": {
            "monitorCriteriaInstanceArray": [{"_type": "MonitorCriteriaInstance", "value": {
                "filters": [
                    {"checkOn": "Server Process Name", "filterType": "Is Executing", "value": " Nginx "},
                    {"checkOn": "Server Process PID", "filterType": "Is Executing", "value": 42}
                ]
            }}]
        }}}}
    ]}});
    sqlx::query(r#"UPDATE "Monitor" SET "monitorSteps" = $2 WHERE "_id" = $1"#)
        .bind(monitor)
        .bind(&steps)
        .execute(&pool)
        .await?;
    let state = MonitorIngestState::on_postgres(
        pool.clone(),
        secrets,
        None::<Arc<LocalCacheBackend>>,
        &signing_key(),
        ClientIpResolver::default(),
    );
    let app = monitor_ingest::router(state);
    let verify = |key: &str| {
        Request::builder()
            .uri(format!("/server-monitor/secret-key/verify/{key}"))
            .body(Body::empty())
    };

    let (status, _, answer) = send(&app, verify(&key)?).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        answer,
        json!({"watchedProcesses": {"names": ["nginx"], "commands": [], "pids": ["42"]}})
    );
    for unknown in [Uuid::new_v4().to_string(), "not-a-key".to_string()] {
        let (status, _, answer) = send(&app, verify(&unknown)?).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{unknown}");
        assert_eq!(answer, json!({ "error": MONITOR_NOT_FOUND_MESSAGE }));
    }
    let (status, _, answer) = send(&app, verify("%20")?).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(answer, json!({ "error": "Invalid Secret Key" }));
    // The key stays right while the project is blocked: its agents go on running (#18192). A
    // deleted project has no monitors.
    for (set, expected) in [
        (r#""isBlocked" = true"#, StatusCode::OK),
        (r#""deletedAt" = now()"#, StatusCode::BAD_REQUEST),
    ] {
        let sql = format!(r#"UPDATE "Project" SET {set} WHERE "_id" = $1"#);
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(project)
            .execute(&pool)
            .await?;
        let (status, _, answer) = send(&app, verify(&key)?).await?;
        assert_eq!(status, expected, "{set}: {answer}");
    }
    // The database unreachable: the check fails, as Node's does.
    pool.close().await;
    let (status, _, answer) = send(&app, verify(&key)?).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(answer, json!({ "error": UNEXPLAINED_SERVER_ERROR_MESSAGE }));
    Ok(())
}

#[tokio::test]
async fn incoming_request_endpoint_coalesces_and_advances_received_at() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some(valkey_url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;

    let (secret, secrets) = key_secrets();
    let project = seed_project(&pool, false).await?;
    let (_, key) = seed_monitor(
        &pool,
        &secret,
        project,
        "Incoming Request",
        "incomingRequestSecretKey",
    )
    .await?;

    let pending_store =
        IncomingRequestPendingStore::postgres(pool.clone(), PendingRequestLimits::default());
    let received_at_store = IncomingRequestReceivedAtStore::valkey(valkey.client().clone());

    // Pre-track key at t0 so advance_if_tracked advances it when edge accepts a request.
    let t0 = DateTime::from_timestamp(NOW - 300, 0).unwrap_or_default();
    let t1 = DateTime::from_timestamp(NOW, 0).unwrap_or_default();
    received_at_store.track(Some(&key), t0).await;

    // 1. Coalescing enabled (`INCOMING_REQUEST_INGEST_COALESCE_ENABLED=true`):
    let mut coalesced = MonitorIngestState::on_postgres(
        pool.clone(),
        secrets.clone(),
        Some(Arc::clone(&valkey)),
        &signing_key(),
        ClientIpResolver::default(),
    )
    .with_pending_store(pending_store.clone(), true, PendingRequestLimits::default())
    .with_received_at_store(received_at_store.clone());
    coalesced.clock = node_now;
    let app = monitor_ingest::router(coalesced);

    for body in [r#"{"seq":1}"#, r#"{"seq":2}"#] {
        let (status, _, answer) = send(&app, post(&key, "198.51.100.40", &[], body)?).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(answer, json!({}));
    }

    // Both requests wait in the order they came.
    let hash = IncomingRequestPendingStore::get_secret_key_hash(&key);
    let first = pending_store
        .peek_oldest(&hash, None)
        .await?
        .ok_or("first waiting request")?;
    assert_eq!(first.waiting, 2);
    assert_eq!(first.payload["requestBody"]["seq"], 1);
    let newest = pending_store
        .peek_newest(&hash, None)
        .await?
        .ok_or("newest waiting request")?;
    assert_eq!(newest.payload["requestBody"]["seq"], 2);

    // PostgreSQL ou_jobs has ONLY ONE deduplicated `incoming-request-pending` job,
    // carrying `secretKeyHash` (never the raw secretKey credential!).
    let jobs_rows: Vec<(Value, Option<String>)> = sqlx::query_as(
        r#"SELECT "payload", "waiting_dedup_key" FROM "ou_jobs" WHERE "queue" = 'MonitorIngest' AND "status" = 'queued'"#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        jobs_rows.len(),
        1,
        "two bursts must coalesce into 1 waiting job"
    );
    assert_eq!(jobs_rows[0].0["jobName"], jobs::INCOMING_REQUEST_PENDING);
    assert_eq!(jobs_rows[0].0["data"]["secretKeyHash"], hash);
    assert_eq!(jobs_rows[0].0["data"]["projectId"], json!(project));
    assert!(jobs_rows[0].0["data"].get("secretKey").is_none());
    assert!(jobs_rows[0].1.is_some());

    // Edge arrival store advanced to t1 (NOW).
    let tracked = received_at_store
        .track(Some(&key), t0 + ChronoDuration::seconds(1))
        .await;
    assert_eq!(tracked.timestamp_millis(), t1.timestamp_millis());

    // 2. Coalescing disabled (`INCOMING_REQUEST_INGEST_COALESCE_ENABLED=false`):
    sqlx::query(r#"DELETE FROM "ou_jobs""#)
        .execute(&pool)
        .await?;
    let mut uncoalesced = MonitorIngestState::on_postgres(
        pool.clone(),
        secrets,
        Some(Arc::clone(&valkey)),
        &signing_key(),
        ClientIpResolver::default(),
    )
    .with_pending_store(
        pending_store.clone(),
        false,
        PendingRequestLimits::default(),
    )
    .with_received_at_store(received_at_store);
    uncoalesced.clock = node_now;
    let uncoalesced_app = monitor_ingest::router(uncoalesced);

    for body in [r#"{"seq":3}"#, r#"{"seq":4}"#] {
        let (status, _, _) =
            send(&uncoalesced_app, post(&key, "198.51.100.41", &[], body)?).await?;
        assert_eq!(status, StatusCode::OK);
    }
    let direct_jobs: Vec<(Value,)> = sqlx::query_as(
        r#"SELECT "payload" FROM "ou_jobs" WHERE "queue" = 'MonitorIngest' AND "status" = 'queued' ORDER BY "id" ASC"#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        direct_jobs.len(),
        2,
        "uncoalesced mode queues one job per request"
    );
    assert_eq!(direct_jobs[0].0["jobName"], jobs::INCOMING_REQUEST_INGEST);
    assert_eq!(direct_jobs[1].0["jobName"], jobs::INCOMING_REQUEST_INGEST);

    // Cleanup Valkey keys.
    if let Some(rk) = IncomingRequestReceivedAtStore::redis_key(&key) {
        let _: i64 = valkey.client().del(rk).await?;
    }
    Ok(())
}

/// A request is not turned away for a Valkey that is away: no sender but a few sends it again. It
/// waits in PostgreSQL with its monitor's others, or on its own when it cannot be kept with them.
#[tokio::test]
async fn a_request_that_comes_while_valkey_is_away_waits_in_postgresql() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let (secret, secrets) = key_secrets();
    let project = seed_project(&pool, false).await?;
    let (_, key) = seed_monitor(
        &pool,
        &secret,
        project,
        "Incoming Request",
        "incomingRequestSecretKey",
    )
    .await?;

    let limits = PendingRequestLimits::default();
    let kept = IncomingRequestPendingStore::postgres(pool.clone(), limits);
    let nowhere = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(50))
        .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
    let not_kept = IncomingRequestPendingStore::postgres(nowhere, limits);
    for (store, body) in [
        (&kept, r#"{"seq":1}"#),
        (&kept, r#"{"seq":2}"#),
        (&not_kept, r#"{"seq":3}"#),
    ] {
        let mut state = MonitorIngestState::on_postgres(
            pool.clone(),
            secrets.clone(),
            None::<Arc<LocalCacheBackend>>,
            &signing_key(),
            ClientIpResolver::default(),
        )
        .with_pending_store(store.clone(), true, limits)
        .with_received_at_store(IncomingRequestReceivedAtStore::valkey(
            Builder::default_centralized().build()?,
        ));
        state.clock = node_now;
        let app = monitor_ingest::router(state);
        let (status, _, answer) = send(&app, post(&key, "198.51.100.42", &[], body)?).await?;
        assert_eq!((status, answer), (StatusCode::OK, json!({})));
    }

    let hash = IncomingRequestPendingStore::get_secret_key_hash(&key);
    let newest = kept
        .peek_newest(&hash, None)
        .await?
        .ok_or("nothing waits")?;
    assert_eq!(newest.waiting, 2);
    assert_eq!(newest.payload["requestBody"]["seq"], 2);
    let queued: Vec<(Value,)> = sqlx::query_as(
        r#"SELECT "payload" FROM "ou_jobs" WHERE "queue" = 'MonitorIngest' AND "status" = 'queued' ORDER BY "id" ASC"#,
    )
    .fetch_all(&pool)
    .await?;
    let queued: Vec<(&Value, &Value)> = queued
        .iter()
        .map(|(job,)| (&job["jobName"], &job["data"]["requestBodyText"]))
        .collect();
    let (of_the_list, own_job) = (
        json!(jobs::INCOMING_REQUEST_PENDING),
        json!(jobs::INCOMING_REQUEST_INGEST),
    );
    assert_eq!(
        queued,
        [
            (&of_the_list, &Value::Null),
            (&own_job, &json!(r#"{"seq":3}"#))
        ]
    );
    Ok(())
}

/// How many requests, lists of them and jobs for them are in the database.
async fn all_kept(pool: &PgPool) -> Result<[i64; 3], sqlx::Error> {
    let (requests, lists, jobs): (i64, i64, i64) = sqlx::query_as(
        r#"SELECT (SELECT count(*) FROM "ou_incoming_requests"),
                  (SELECT count(*) FROM "ou_incoming_request_lists"),
                  (SELECT count(*) FROM "ou_jobs")"#,
    )
    .fetch_one(pool)
    .await?;
    Ok([requests, lists, jobs])
}

/// An endpoint that keeps the requests of monitors in lists, and what it reads.
async fn endpoint_with_lists(
    pool: &PgPool,
) -> Result<(axum::Router, String, Uuid), Box<dyn Error + Send + Sync>> {
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let (secret, secrets) = key_secrets();
    let project = seed_project(pool, false).await?;
    let limits = PendingRequestLimits::default();
    let state = MonitorIngestState::on_postgres(
        pool.clone(),
        secrets,
        Some(Arc::new(LocalCacheBackend::new(10_000))),
        &signing_key(),
        ClientIpResolver::default(),
    )
    .with_pending_store(
        IncomingRequestPendingStore::postgres(pool.clone(), limits),
        true,
        limits,
    );
    Ok((monitor_ingest::router(state), secret, project))
}

/// Anybody can send a request to the address of an incoming request monitor. One with a key that
/// no monitor has is answered as one that is taken, and nothing is kept of it: else whoever sends
/// enough of them fills the database.
#[tokio::test]
async fn nothing_is_kept_of_a_request_with_a_key_that_no_monitor_has() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let (app, secret, project) = endpoint_with_lists(&pool).await?;
    let taken = (StatusCode::OK, json!({}));
    let (client, body) = ("198.51.100.50", r#"{"status":"down"}"#);
    let digest = format!("sha256={}", "0".repeat(64));
    let nobodys = Uuid::new_v4().to_string();
    for key in [nobodys.as_str(), "not-a-key"] {
        for headers in [
            &[][..],
            &[("x-oneuptime-secret", "a-guess")],
            &[("x-hub-signature-256", digest.as_str())],
        ] {
            let (status, _, answer) = send(&app, post(key, client, headers, body)?).await?;
            assert_eq!((status, answer), taken, "{key}: {headers:?}");
        }
        let (status, _, answer) = send(&app, okta(key)?).await?;
        assert_eq!((status, answer), taken, "{key}");
    }
    assert_eq!(all_kept(&pool).await?, [0, 0, 0]);

    // Nor is its body unpacked.
    let no_gzip = post(&nobodys, client, &[("content-encoding", "gzip")], body)?;
    let (status, _, answer) = send(&app, no_gzip).await?;
    assert_eq!((status, answer), taken);

    // A monitor's are kept, also those to one that was saved a moment ago, or is paused.
    let column = "incomingRequestSecretKey";
    for (monitors, is_paused) in [(1, false), (2, true)] {
        let (monitor, key) =
            seed_monitor(&pool, &secret, project, "Incoming Request", column).await?;
        sqlx::query(r#"UPDATE "Monitor" SET "disableActiveMonitoring" = $2 WHERE "_id" = $1"#)
            .bind(monitor)
            .bind(is_paused)
            .execute(&pool)
            .await?;
        let (status, _, answer) = send(&app, post(&key, client, &[], body)?).await?;
        assert_eq!((status, answer), taken);
        assert_eq!(all_kept(&pool).await?, [monitors; 3]);
    }
    Ok(())
}

const MIB: usize = 1024 * 1024;

/// A request with a body of `mebibytes` of `filler` between `start` and `end`, which comes in
/// chunks, as over a connection.
fn large_request(
    key: &str,
    content_type: &str,
    (start, filler, end): (&'static str, &'static [u8; MIB], &'static str),
    mebibytes: usize,
) -> Result<Request<Body>, axum::http::Error> {
    let filler = vec![Bytes::from_static(filler); mebibytes];
    let ends = [start, end].map(|end| vec![Bytes::from_static(end.as_bytes())]);
    let [start, end] = ends;
    let chunks = [start, filler, end].concat();
    let chunks = chunks.into_iter().map(Ok::<_, Infallible>);
    Request::builder()
        .method(Method::POST)
        .uri(format!("/incoming-request/{key}"))
        .header("content-type", content_type)
        .body(Body::from_stream(stream::iter(chunks)))
}

/// A large request is held as few times as it can be, and what has no monitor not at all.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn a_large_request_is_not_copied_over_and_over() -> TestResult {
    const LARGE: usize = 40;
    const TEXT: (&str, &[u8; MIB], &str) = ("", &[b'x'; MIB], "");
    const JSON: (&str, &[u8; MIB], &str) = (r#"{"text":""#, &[b'x'; MIB], r#""}"#);
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let (app, secret, project) = endpoint_with_lists(&pool).await?;
    let column = "incomingRequestSecretKey";
    let (_, key) = seed_monitor(&pool, &secret, project, "Incoming Request", column).await?;
    let nobodys = Uuid::new_v4().to_string();
    // What is made only once is made first.
    for key in [&nobodys, &key] {
        let request = large_request(key, "text/plain", TEXT, 1)?;
        assert_eq!(send(&app, request).await?.0, StatusCode::OK);
    }
    for (key, content_type, body, copies) in [
        (&nobodys, "text/plain", TEXT, 0),
        (&key, "text/plain", TEXT, 4),
        (&key, "application/json", JSON, 4),
    ] {
        ou_testkit::forget_most_memory()?;
        let before = ou_testkit::most_memory_kb()?;
        let request = large_request(key, content_type, body, LARGE)?;
        let (status, _, answer) = send(&app, request).await?;
        assert_eq!((status, answer), (StatusCode::OK, json!({})));
        let grown = ou_testkit::most_memory_kb()? - before;
        let most = (LARGE * copies + LARGE / 2) * 1024;
        assert!(
            grown < u64::try_from(most)?,
            "{content_type}, {copies} copies: {grown} kB"
        );
    }
    // Its second one was skipped: no more than 16 MB wait for a monitor, but for its oldest and its
    // newest request.
    assert_eq!(all_kept(&pool).await?, [2, 1, 1]);

    // No request is larger than the documentation says, whoever it is for.
    for key in [&nobodys, &key] {
        let too_large = large_request(key, "text/plain", TEXT, 51)?;
        let (status, _, _) = send(&app, too_large).await?;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    }
    Ok(())
}

/// What is no text is several times as long once it is written as one. A large one is refused, and
/// a text with a quote or a line break at every place is not.
#[tokio::test]
async fn a_large_body_that_is_no_text_is_refused() -> TestResult {
    let (state, jobs) = MonitorIngestState::in_memory();
    state.register_incoming_monitor(IncomingRequestMonitorPolicy {
        monitor_id: Uuid::new_v4().to_string(),
        secret_key: "large-key".to_string(),
        require_secret: false,
        project_secrets: Vec::new(),
    });
    let app = monitor_ingest::router(state);
    for (body, expected) in [
        (&[1; MIB], StatusCode::PAYLOAD_TOO_LARGE),
        (&[b'"'; MIB], StatusCode::OK),
    ] {
        let request = large_request("large-key", "text/plain", ("", body, ""), 17)?;
        let (status, _, answer) = send(&app, request).await?;
        assert_eq!(status, expected, "{answer}");
    }
    assert_eq!(jobs.snapshot().len(), 1);
    Ok(())
}

/// The large requests that are read at the same time share the memory there is for them. One that
/// finds none is to come again, and a small one does not wait.
#[tokio::test(start_paused = true)]
async fn a_large_request_waits_for_memory_and_a_small_one_does_not() -> TestResult {
    let (state, jobs) = MonitorIngestState::in_memory();
    state.register_incoming_monitor(IncomingRequestMonitorPolicy {
        monitor_id: Uuid::new_v4().to_string(),
        secret_key: "large-key".to_string(),
        require_secret: false,
        project_secrets: Vec::new(),
    });
    let all_memory = state
        .requests_at_once
        .acquire(usize::MAX, None)
        .await
        .map_err(|error| error.to_string())?;
    let app = monitor_ingest::router(state);
    let text = ("", &[b'x'; MIB], "");
    let large = || large_request("large-key", "text/plain", text, 3);
    let (status, headers, _) = send(&app, large()?).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(headers[RETRY_AFTER], "5");
    let small = large_request("large-key", "text/plain", text, 1)?;
    assert_eq!(send(&app, small).await?.0, StatusCode::OK);
    assert_eq!(jobs.snapshot().len(), 1);

    drop(all_memory);
    assert_eq!(send(&app, large()?).await?.0, StatusCode::OK);
    assert_eq!(jobs.snapshot().len(), 2);
    Ok(())
}

/// A project that requires a secret, and what its senders sign with.
struct SignedProject {
    pool: PgPool,
    secret: String,
    secrets: KeySecrets,
    project: Uuid,
}

const SIGNED_WITH: &str = concat!("project", "-secret-", "right");

/// The four kinds of signature OneUptime checks, and the header of each.
const SIGNATURES: [(SignatureScheme, &str); 4] = [
    (SignatureScheme::OneUptime, "x-oneuptime-signature"),
    (SignatureScheme::GitHub, "x-hub-signature-256"),
    (SignatureScheme::Slack, "x-slack-signature"),
    (SignatureScheme::Stripe, "stripe-signature"),
];

impl SignedProject {
    async fn new(pool: PgPool) -> Result<Self, sqlx::Error> {
        let (secret, secrets) = key_secrets();
        let project = seed_project(&pool, true).await?;
        seed_secret(&pool, &secret, project, SIGNED_WITH).await?;
        Ok(Self {
            pool,
            secret,
            secrets,
            project,
        })
    }

    /// The key of a new monitor of it.
    async fn monitor(&self) -> Result<String, sqlx::Error> {
        let (_, key) = seed_monitor(
            &self.pool,
            &self.secret,
            self.project,
            "Incoming Request",
            "incomingRequestSecretKey",
        )
        .await?;
        Ok(key)
    }

    /// The endpoint of a server with the cache `server` that reads its monitors in `database`.
    fn endpoint(
        &self,
        database: PgPool,
        server: &Arc<dyn ServerCache>,
        jobs: &Arc<MemoryJobEnqueuer>,
    ) -> MonitorIngestState {
        let edge = EdgeKeys::new(
            database,
            self.secrets.clone(),
            Some(Arc::clone(server) as Arc<dyn CacheBackend>),
            Some(Arc::clone(server) as Arc<dyn DistributedLock>),
        );
        let keys = Arc::new(PgMonitorKeys::new(edge));
        let mut state = MonitorIngestState::with_lookup(keys, jobs.clone());
        state.clock = node_now;
        state
    }
}

/// A script signs its alert once and sends it again when it is told to. The alert is taken then,
/// and once, also when two of them come in the same moment, or through a probe (#17511).
#[tokio::test]
async fn a_signed_request_that_was_not_taken_is_taken_when_it_is_sent_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let signed = SignedProject::new(pool.clone()).await?;
    let now = NOW.to_string();
    for server in each_server_cache().await? {
        let key = signed.monitor().await?;
        let jobs = Arc::new(MemoryJobEnqueuer::new());
        let app = monitor_ingest::router(signed.endpoint(pool.clone(), &server, &jobs));
        for (scheme, header) in SIGNATURES {
            for probe in ["", "0a1b2c3d-0000-4000-8000-000000000001"] {
                let case = format!("{scheme:?} {probe} {server:?}");
                let body = json!({ "alert": Uuid::new_v4() }).to_string();
                let signature = sign(scheme, SIGNED_WITH, body.as_bytes(), Some(NOW));
                let headers = [
                    (header, signature.as_str()),
                    ("x-slack-request-timestamp", now.as_str()),
                    ("oneuptime-probe-id", probe),
                ];
                let sent =
                    || async { send(&app, post(&key, "198.51.100.50", &headers, &body)?).await };

                jobs.clear();
                jobs.set_fail_enqueue(true);
                for _ in 0..2 {
                    let (status, _, answer) = sent().await?;
                    let not_queued = json!({ "error": INCOMING_REQUEST_NOT_QUEUED_MESSAGE });
                    assert_eq!(
                        (status, answer),
                        (StatusCode::SERVICE_UNAVAILABLE, not_queued)
                    );
                }
                jobs.set_fail_enqueue(false);
                let (one, other) = tokio::join!(sent(), sent());
                let (one, other) = (one?, other?);
                let refused = if one.0 == StatusCode::OK { other } else { one };
                let replayed = json!({ "error": INCOMING_REQUEST_SIGNATURE_REPLAYED_MESSAGE });
                assert_eq!(
                    (refused.0, refused.2),
                    (StatusCode::UNAUTHORIZED, replayed),
                    "{case}"
                );
                assert_eq!(sent().await?.0, StatusCode::UNAUTHORIZED, "{case}");
                assert_eq!(jobs.snapshot().len(), 1, "{case}");
            }
        }
    }
    Ok(())
}

/// No job can be queued as an alert comes, and the alert is kept: it is taken, as Node took it.
/// The sweep of the heartbeats queues its job (#17511).
#[tokio::test]
async fn a_request_that_is_kept_is_taken_while_no_job_can_be_queued() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let signed = SignedProject::new(pool.clone()).await?;
    let limits = PendingRequestLimits::default();
    let waiting = IncomingRequestPendingStore::postgres(pool.clone(), limits);
    for server in each_server_cache().await? {
        let key = signed.monitor().await?;
        let hash = IncomingRequestPendingStore::get_secret_key_hash(&key);
        let jobs = Arc::new(MemoryJobEnqueuer::new());
        jobs.set_fail_enqueue(true);
        let state = signed.endpoint(pool.clone(), &server, &jobs);
        let app = monitor_ingest::router(state.with_pending_store(waiting.clone(), true, limits));
        // An alert of this run's own: a Valkey that outlives the run knows the signatures of others.
        let body = json!({ "alert": Uuid::new_v4() }).to_string();
        let body = body.as_str();
        let signature = sign(SignatureScheme::GitHub, SIGNED_WITH, body.as_bytes(), None);
        let headers = [("x-hub-signature-256", signature.as_str())];
        for status in [StatusCode::OK, StatusCode::UNAUTHORIZED] {
            let answer = send(&app, post(&key, "198.51.100.51", &headers, body)?).await?;
            assert_eq!(answer.0, status, "{server:?}");
        }
        let kept = waiting
            .peek_newest(&hash, None)
            .await?
            .ok_or("the alert waits")?;
        assert_eq!(kept.waiting, 1);

        // Nobody could check the signature of this one, so its job would refuse it.
        let away = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(50))
            .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
        let state = signed.endpoint(away, &server, &jobs);
        let app = monitor_ingest::router(state.with_pending_store(waiting.clone(), true, limits));
        let other_key = signed.monitor().await?;
        let answer = send(&app, post(&other_key, "198.51.100.51", &headers, body)?).await?;
        assert_eq!(answer.0, StatusCode::SERVICE_UNAVAILABLE, "{server:?}");
        let other_hash = IncomingRequestPendingStore::get_secret_key_hash(&other_key);
        assert!(!waiting.has_pending(&other_hash).await?, "{server:?}");

        waiting.remove(&hash, &kept.request_id).await?;
    }
    Ok(())
}
