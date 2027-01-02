//! What the ingest endpoint learns of a monitor's key before it answers
//! (`ou_monitor::edge`), and how it reads signatures and process filters,
//! held to Node's answers (`fixtures/node_edge.json`, from Node's
//! IncomingRequestSecretGate, MonitorSecretKeyCache,
//! IncomingRequestKnownKeyStore, IncomingRequestSecretPolicy,
//! IncomingRequestSignature, ServerProcessWatch and WrongComponentKeyLimit)
//! and to Node's tables.
//!
//! The fixture names every SHA-256 of a project's secret by the secret it
//! was made of (`hashSecret(...)`), so that no digest of one is written
//! down in it.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_cache::{CacheBackend, CacheError, DistributedLock, LocalCacheBackend, LockLease};
use ou_crypto::{encrypt, legacy_hash_bare};
use ou_db_pg::testing::fresh_pool;
use ou_monitor::edge::{
    kept_labels_key, kept_monitor_key, kept_policy_key, key_digest, known_key, EdgeKeys, KnownKeys,
    MonitorAtEdge, SignatureMemory, KNOWN_KEY_NAMESPACE, KNOWN_KEY_TTL, LABELS_NAMESPACE,
    LABELS_TTL, MONITOR_SECRET_KEY_NAMESPACE, MONITOR_SECRET_KEY_TTL, POLICY_NAMESPACE, POLICY_TTL,
    SERVER, SIGNING_VALUES_KEEP_FOR, SIGNING_VALUES_MAX_PROJECTS,
};
use ou_monitor::incoming_request::INCOMING_REQUEST;
use ou_monitor::incoming_secrets::{
    hash_secret, monitor_access, PolicyMonitor, PolicySecret, SecretDecision, SecretPolicy,
    SecretProblem, SecretVerdict,
};
use ou_monitor::incoming_signature::{
    read_presented_signatures, seen_for, seen_key, sign, verify, MatchedSignature,
    PresentedSignature, SignatureProblem, SignatureScheme, SignatureVerification, SigningSecret,
    SEEN_NAMESPACE, SIGNATURE_TOLERANCE_SECONDS, UNTIMED_SIGNATURE_MEMORY,
};
use ou_monitor::json::canonical_id;
use ou_monitor::monitor_keys::KeySecrets;
use ou_monitor::server_process_watch::{
    from_monitor_steps, normalize, WatchedProcesses, MAX_WATCHED_VALUES_PER_KIND,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

fn node() -> Result<Value, Box<dyn Error>> {
    Ok(serde_json::from_str(include_str!(
        "../fixtures/node_edge.json"
    ))?)
}

fn cases<'a>(node: &'a Value, section: &str) -> Result<&'a [Value], Box<dyn Error>> {
    Ok(node[section]
        .as_array()
        .ok_or_else(|| format!("no {section} in the fixture"))?)
}

fn text<'a>(value: &'a Value, field: &str) -> Result<&'a str, Box<dyn Error>> {
    Ok(value[field]
        .as_str()
        .ok_or_else(|| format!("no {field} in {value}"))?)
}

/// A hash the fixture names by the secret it was made of, made here.
fn named_hash(named: &str) -> String {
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

// ============================================================================
// What Node names in Valkey
// ============================================================================

#[test]
fn names_a_monitors_key_in_valkey_as_node_does() -> TestResult {
    let node = node()?;
    let digests = cases(&node, "keyDigests")?;
    assert_eq!(digests.len(), 5);
    for case in digests {
        let presented = text(case, "presented")?;
        // A blank key Node never names: never looked up.
        let Some(kept) = case["kept"].as_str() else {
            assert_eq!(key_digest(presented), None, "{presented:?}");
            assert!(case["known"].is_null(), "{presented:?}");
            continue;
        };
        let digest = key_digest(presented).ok_or("a digest")?;
        assert_eq!(kept_monitor_key(&digest), kept, "{presented}");
        // Written down as its namespace and digest apart (`${namespace}-${key}`).
        let known = &case["known"];
        let node_known = format!("{}-{}", text(known, "namespace")?, text(known, "digest")?);
        assert_eq!(known_key(&digest), node_known, "{presented}");
    }
    // An empty key is never looked up, so never named.
    assert_eq!(key_digest(" \u{feff} "), None);

    let ttls = &node["ttls"];
    assert_eq!(json!(MONITOR_SECRET_KEY_TTL.as_secs()), ttls["kept"]);
    assert_eq!(json!(KNOWN_KEY_TTL.as_secs()), ttls["known"]);
    assert_eq!(json!(POLICY_TTL.as_secs()), ttls["policy"]);
    assert_eq!(json!(LABELS_TTL.as_secs()), ttls["labels"]);
    let namespaces = &node["namespaces"];
    assert_eq!(json!(POLICY_NAMESPACE), namespaces["policy"]);
    assert_eq!(json!(LABELS_NAMESPACE), namespaces["labels"]);
    assert_eq!(json!(SEEN_NAMESPACE), namespaces["seen"]);
    assert!(text(&digests[0], "kept")?.starts_with(MONITOR_SECRET_KEY_NAMESPACE));
    assert_eq!(
        text(&digests[0]["known"], "namespace")?,
        KNOWN_KEY_NAMESPACE
    );

    // GlobalCache's `${namespace}-${key}`: a project's id, a monitor's in
    // lower case.
    let id = Uuid::parse_str("6A0F1C2E-3D4A-4B5C-8D6E-7F8091A2B3C5")?;
    assert_eq!(
        kept_policy_key(id),
        "incoming-request-secret-policy-v3-6a0f1c2e-3d4a-4b5c-8d6e-7f8091a2b3c5"
    );
    assert_eq!(
        kept_labels_key(id),
        "incoming-request-monitor-labels-6a0f1c2e-3d4a-4b5c-8d6e-7f8091a2b3c5"
    );
    assert_eq!(SIGNING_VALUES_KEEP_FOR, Duration::from_secs(60));
    assert_eq!(SIGNING_VALUES_MAX_PROJECTS, 1000);
    assert_eq!(SERVER, "Server");
    Ok(())
}

#[test]
fn keeps_a_policy_in_the_words_node_keeps_it() -> TestResult {
    let node = node()?;
    // Node keeps `JSON.stringify(JSONFunctions.serialize(policy))`: the
    // same text, field for field.
    let read: SecretPolicy = serde_json::from_value(node["keptPolicyRead"].clone())?;
    assert_eq!(serde_json::to_string(&read)?, text(&node, "keptPolicy")?);
    Ok(())
}

#[test]
fn reads_ids_as_node_does() -> TestResult {
    let node = node()?;
    let ids = cases(&node, "canonicalIds")?;
    assert_eq!(ids.len(), 12);
    for case in ids {
        let id = text(case, "id")?;
        assert_eq!(json!(canonical_id(id)), case["canonical"], "{id:?}");
    }
    Ok(())
}

// ============================================================================
// Signatures
// ============================================================================

fn header_of(headers: &Value) -> impl Fn(&str) -> Option<String> + '_ {
    move |name| headers[name].as_str().map(str::to_string)
}

fn scheme_of(name: &str) -> Result<SignatureScheme, Box<dyn Error>> {
    [
        SignatureScheme::OneUptime,
        SignatureScheme::GitHub,
        SignatureScheme::Slack,
        SignatureScheme::Stripe,
    ]
    .into_iter()
    .find(|scheme| scheme.as_str() == name)
    .ok_or_else(|| format!("no scheme {name}").into())
}

/// A signature as Node prints it: no time for a scheme without one.
fn signature_json(signature: &PresentedSignature) -> Value {
    let mut printed = json!({
        "scheme": signature.scheme.as_str(),
        "digests": signature.digests,
    });
    if let Some(timestamp) = signature.timestamp_seconds {
        printed["timestampSeconds"] = json!(timestamp);
    }
    printed
}

fn matched_json(matched: &MatchedSignature) -> Value {
    json!({
        "scheme": matched.scheme.as_str(),
        "digest": matched.digest,
        "hasTimestamp": matched.has_timestamp,
    })
}

fn verification_json(verification: &SignatureVerification) -> Value {
    json!({
        "matchedSecretId": verification.matched_secret_id,
        "matchedSignature": verification.matched_signatures.first().map(matched_json),
        "problem": verification.problem.map(|problem| match problem {
            SignatureProblem::Expired => "Expired",
            SignatureProblem::NoMatch => "NoMatch",
            SignatureProblem::TooMuchToTry => "TooMuchToTry",
        }),
        "wrongDigests": verification.wrong_digests,
    })
}

#[test]
fn reads_a_requests_signatures_as_node_does() -> TestResult {
    let node = node()?;
    let reads = cases(&node, "readSignatures")?;
    assert_eq!(reads.len(), 20);
    for case in reads {
        let read = read_presented_signatures(header_of(&case["headers"]));
        let printed: Vec<Value> = read.iter().map(signature_json).collect();
        assert_eq!(json!(printed), case["signatures"], "{}", case["name"]);
    }
    Ok(())
}

#[test]
fn checks_signatures_as_node_does() -> TestResult {
    let node = node()?;
    let now = node["now"].as_i64().ok_or("now")?;
    let default_body = text(&node, "body")?.as_bytes().to_vec();
    let checks = cases(&node, "verify")?;
    assert_eq!(checks.len(), 13);
    for case in checks {
        let signatures = read_presented_signatures(header_of(&case["headers"]));
        let body: Vec<u8> = match case["body"].as_array() {
            Some(bytes) => bytes
                .iter()
                .map(|byte| byte.as_u64().and_then(|byte| u8::try_from(byte).ok()))
                .collect::<Option<_>>()
                .ok_or("a byte")?,
            None => default_body.clone(),
        };
        let secrets: Vec<SigningSecret> = cases(case, "secrets")?
            .iter()
            .map(|secret| {
                Ok(SigningSecret {
                    secret_id: text(secret, "secretId")?.to_string(),
                    value: text(secret, "value")?.to_string(),
                })
            })
            .collect::<Result<_, Box<dyn Error>>>()?;
        let verification = verify(&signatures, &body, &secrets, now);
        assert_eq!(
            verification_json(&verification),
            case["verification"],
            "{}",
            case["name"]
        );
    }
    Ok(())
}

/// A large body is tried with some of a project's secrets only: with those that may be accepted.
#[test]
fn the_secrets_that_are_for_a_monitor_are_tried_first() {
    let secret = |secret_id: &str, access: &str, monitor: &str| PolicySecret {
        secret_id: secret_id.to_string(),
        secret_hash: hash_secret(secret_id),
        monitor_access: access.to_string(),
        monitor_ids: vec![monitor.to_string()],
        label_ids: Vec::new(),
    };
    let policy = SecretPolicy {
        is_required: true,
        secrets: vec![
            secret("of others", monitor_access::SPECIFIC_MONITORS, "shop"),
            secret("of all", monitor_access::ALL_MONITORS, ""),
            secret("of this one", monitor_access::SPECIFIC_MONITORS, "disk"),
        ],
    };
    let monitor = PolicyMonitor {
        monitor_id: Some("disk".to_string()),
        label_ids: Vec::new(),
    };
    let mut values = ["unknown", "of this one", "of others", "of all"].map(|id| SigningSecret {
        secret_id: id.to_string(),
        value: format!("value {id}"),
    });
    policy.put_first_for(&monitor, &mut values);
    let order = values.map(|one| one.secret_id);
    assert_eq!(order, ["of this one", "of all", "unknown", "of others"]);
}

#[test]
fn signs_and_remembers_signatures_as_node_does() -> TestResult {
    let node = node()?;
    let now = node["now"].as_i64().ok_or("now")?;
    let body = text(&node, "body")?.as_bytes();
    let secret = text(&node["values"], "a")?;
    for case in cases(&node, "sign")? {
        let scheme = scheme_of(text(case, "scheme")?)?;
        let timestamp = scheme.has_timestamp().then_some(now);
        assert_eq!(
            sign(scheme, secret, body, timestamp),
            text(case, "signature")?,
            "{case}"
        );
    }
    for case in cases(&node, "seen")? {
        let signature = &case["signature"];
        let matched = MatchedSignature {
            scheme: scheme_of(text(signature, "scheme")?)?,
            digest: text(signature, "digest")?.to_string(),
            has_timestamp: signature["hasTimestamp"].as_bool().ok_or("hasTimestamp")?,
        };
        assert_eq!(seen_key(&matched), text(case, "key")?);
        // Remembered while it could be accepted again.
        let remembered_for = if matched.has_timestamp {
            Duration::from_secs(600)
        } else {
            Duration::from_secs(86_400)
        };
        assert_eq!(seen_for(&matched), remembered_for);
    }
    assert_eq!(SIGNATURE_TOLERANCE_SECONDS, 300);
    assert_eq!(UNTIMED_SIGNATURE_MEMORY, Duration::from_secs(86_400));
    // Its value is a secret: never printed.
    let printed = format!(
        "{:?}",
        SigningSecret {
            secret_id: "a".to_string(),
            value: secret.to_string(),
        }
    );
    assert!(!printed.contains(secret), "{printed}");
    Ok(())
}

// ============================================================================
// Process filters
// ============================================================================

#[test]
fn reads_what_a_server_monitors_process_filters_name_as_node_does() -> TestResult {
    let node = node()?;
    let watched = cases(&node, "watchedProcesses")?;
    assert_eq!(watched.len(), 7);
    for case in watched {
        let read = from_monitor_steps(&case["stored"]);
        assert_eq!(
            serde_json::to_value(&read)?,
            case["watched"],
            "{}",
            case["name"]
        );
    }
    let at_most: WatchedProcesses = serde_json::from_value(
        cases(&node, "watchedProcesses")?
            .iter()
            .find(|case| case["name"] == "atMostFifty")
            .ok_or("atMostFifty")?["watched"]
            .clone(),
    )?;
    assert_eq!(at_most.names.len(), MAX_WATCHED_VALUES_PER_KIND);
    // Steps that are no steps name nothing.
    for steps in [json!(null), json!("x"), json!({"value": 5})] {
        assert_eq!(from_monitor_steps(&steps), WatchedProcesses::default());
    }
    assert_eq!(normalize(&json!(null)), "");
    assert_eq!(normalize(&json!(" A b ")), "a b");
    Ok(())
}

// ============================================================================
// What follows runs against PostgreSQL.
// ============================================================================

/// The secrets keys are kept under, made at run time.
fn key_secrets() -> (String, String) {
    (
        format!("current-{}", Uuid::new_v4()),
        format!("previous-{}", Uuid::new_v4()),
    )
}

struct Seeded {
    pool: PgPool,
    secret: String,
    secrets: KeySecrets,
}

impl Seeded {
    fn new(pool: PgPool) -> Self {
        let (secret, previous) = key_secrets();
        Self {
            pool,
            secrets: KeySecrets::new(secret.clone(), Some(previous)),
            secret,
        }
    }

    async fn project(&self, require_secret: bool) -> Result<Uuid, sqlx::Error> {
        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "requireIncomingRequestSecret")
               VALUES ($1, 1, 'Project', $2, $3)"#,
        )
        .bind(project)
        .bind(format!("project-{project}"))
        .bind(require_secret)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
               VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', 1, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .execute(&self.pool)
        .await?;
        Ok(project)
    }

    /// A monitor of `monitor_type` whose key, kept in `column`, is a new id.
    async fn monitor(
        &self,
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
        .bind(encrypt(&key, &self.secret))
        .bind(legacy_hash_bare(&key, &self.secret))
        .execute(&self.pool)
        .await?;
        Ok((monitor, key))
    }

    async fn incoming(&self, project: Uuid) -> Result<(Uuid, String), sqlx::Error> {
        self.monitor(project, INCOMING_REQUEST, "incomingRequestSecretKey")
            .await
    }

    async fn secret(&self, project: Uuid, value: &str, access: &str) -> Result<Uuid, sqlx::Error> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncomingRequestSecret" ("_id", "version", "projectId", "name", "secretValue", "monitorAccess")
               VALUES ($1, 1, $2, 'Secret', $3, $4)"#,
        )
        .bind(id)
        .bind(project)
        .bind(encrypt(value, &self.secret))
        .bind(access)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn set_secret_value(&self, id: Uuid, stored: &str) -> Result<(), sqlx::Error> {
        sqlx::query(r#"UPDATE "IncomingRequestSecret" SET "secretValue" = $2 WHERE "_id" = $1"#)
            .bind(id)
            .bind(stored)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn label(&self, project: Uuid, monitor: Uuid) -> Result<Uuid, sqlx::Error> {
        let label = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color") VALUES ($1, 1, $2, $3, $3, '#000000')"#,
        )
        .bind(label)
        .bind(project)
        .bind(format!("label-{label}"))
        .execute(&self.pool)
        .await?;
        sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
            .bind(monitor)
            .bind(label)
            .execute(&self.pool)
            .await?;
        Ok(label)
    }

    async fn run(&self, sql: &str, id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

/// A cache that writes down what is kept in it and for how long, and can
/// be made to fail.
#[derive(Debug)]
struct Recorded {
    local: LocalCacheBackend,
    kept: Mutex<Vec<(String, String, Duration)>>,
    fail_reads: bool,
    fail_writes: bool,
}

impl Recorded {
    fn new() -> Arc<Self> {
        Arc::new(Self::with_failures(false, false))
    }

    fn with_failures(fail_reads: bool, fail_writes: bool) -> Self {
        Self {
            local: LocalCacheBackend::new(10_000),
            kept: Mutex::new(Vec::new()),
            fail_reads,
            fail_writes,
        }
    }

    /// How long `key` was last kept for.
    fn kept_for(&self, key: &str) -> Option<Duration> {
        self.kept
            .lock()
            .iter()
            .rev()
            .find(|(kept, _, _)| kept == key)
            .map(|(_, _, ttl)| *ttl)
    }

    fn failed() -> CacheError {
        CacheError::Backend("the cache is down".to_string())
    }
}

#[async_trait]
impl CacheBackend for Recorded {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        if self.fail_reads {
            return Err(Self::failed());
        }
        self.local.get(key).await
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        if self.fail_writes {
            return Err(Self::failed());
        }
        self.kept.lock().push((key.to_string(), value.clone(), ttl));
        self.local.set(key, value, ttl).await
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        if self.fail_writes {
            return Err(Self::failed());
        }
        self.local.delete(key).await
    }
}

#[async_trait]
impl DistributedLock for Recorded {
    async fn acquire(&self, key: &str, ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        if self.fail_writes {
            return Err(Self::failed());
        }
        self.local.acquire(key, ttl).await
    }

    async fn release(&self, lease: &LockLease) -> Result<bool, CacheError> {
        self.local.release(lease).await
    }
}

fn edge_on(seeded: &Seeded, cache: &Arc<Recorded>) -> EdgeKeys {
    EdgeKeys::new(
        seeded.pool.clone(),
        seeded.secrets.clone(),
        Some(cache.clone()),
        Some(cache.clone()),
    )
}

#[tokio::test]
async fn places_an_incoming_request_monitors_key_as_node_does() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = Seeded::new(pool);
    let project = seeded.project(false).await?;
    let (monitor, key) = seeded.incoming(project).await?;
    let cache = Recorded::new();
    let edge = edge_on(&seeded, &cache);
    let digest = key_digest(&key).ok_or("a digest")?;
    let placed = MonitorAtEdge {
        monitor_id: monitor,
        project_id: project,
    };
    assert!(format!("{edge:?}").contains("has_cache: true"));

    // Nothing is kept of a key that no monitor has.
    for nobodys in ["not-a-key", "", &Uuid::new_v4().to_string()] {
        assert_eq!(edge.find_incoming(nobodys).await?, None, "{nobodys}");
    }
    assert!(cache.kept.lock().is_empty());
    // A monitor's is looked up, and Node's keys are written: the monitor for
    // a minute, the key known for a day.
    assert_eq!(edge.find_incoming(&key).await?, Some(placed));
    assert_eq!(
        cache.local.get(&kept_monitor_key(&digest)).await?,
        Some(format!("{monitor}:{project}"))
    );
    assert_eq!(
        cache.kept_for(&kept_monitor_key(&digest)),
        Some(MONITOR_SECRET_KEY_TTL)
    );
    assert_eq!(
        cache.local.get(&known_key(&digest)).await?,
        Some("1".to_string())
    );
    assert_eq!(cache.kept_for(&known_key(&digest)), Some(KNOWN_KEY_TTL));

    // Kept, it is found without the database: the key in any case.
    seeded
        .run(
            r#"UPDATE "Monitor" SET "deletedAt" = now() WHERE "_id" = $1"#,
            monitor,
        )
        .await?;
    assert_eq!(edge.find_incoming(&key.to_uppercase()).await?, Some(placed));
    // Gone from what is kept, it is looked up, and found to be no monitor's
    // any more.
    cache.local.delete(&kept_monitor_key(&digest)).await?;
    assert_eq!(edge.find_incoming(&key).await?, None);

    // What Node kept is read: `<monitorId>:<projectId>`, more after it
    // ignored; anything else is not a monitor, and is looked up.
    let (other_monitor, other_key) = seeded.incoming(project).await?;
    let other_digest = key_digest(&other_key).ok_or("a digest")?;
    let (node_monitor, node_project) = (Uuid::new_v4(), Uuid::new_v4());
    cache
        .local
        .set(
            &kept_monitor_key(&other_digest),
            format!("{node_monitor}:{node_project}:more"),
            Duration::from_secs(60),
        )
        .await?;
    assert_eq!(
        edge.find_incoming(&other_key).await?,
        Some(MonitorAtEdge {
            monitor_id: node_monitor,
            project_id: node_project,
        })
    );
    for not_kept in [
        "x:y".to_string(),
        format!("{node_monitor}"),
        format!("{node_monitor}:x"),
    ] {
        cache
            .local
            .set(
                &kept_monitor_key(&other_digest),
                not_kept.clone(),
                Duration::from_secs(60),
            )
            .await?;
        assert_eq!(
            edge.find_incoming(&other_key).await?,
            Some(MonitorAtEdge {
                monitor_id: other_monitor,
                project_id: project,
            }),
            "{not_kept}"
        );
    }
    // The save of a monitor marks each key it writes as known. An empty one
    // is none.
    cache.local.delete(&known_key(&other_digest)).await?;
    let known_keys = KnownKeys::new(cache.clone());
    known_keys.remember(&[" ", &other_key]).await;
    assert_eq!(
        cache.kept_for(&known_key(&other_digest)),
        Some(KNOWN_KEY_TTL)
    );
    // A key need not be written with the hyphens of an id.
    let (plain, _) = seeded.incoming(project).await?;
    let plain_key = Uuid::new_v4().simple().to_string();
    sqlx::query(
        r#"UPDATE "Monitor" SET "incomingRequestSecretKey" = $2, "incomingRequestSecretKeyHash" = $3
           WHERE "_id" = $1"#,
    )
    .bind(plain)
    .bind(encrypt(&plain_key, &seeded.secret))
    .bind(legacy_hash_bare(&plain_key, &seeded.secret))
    .execute(&seeded.pool)
    .await?;
    let found = edge.find_incoming(&plain_key).await?;
    assert_eq!(found.map(|m| m.monitor_id), Some(plain));

    // A paused monitor is placed, and known, but not kept: it is looked up
    // again once it is not paused.
    for flag in [
        "isArchived",
        "disableActiveMonitoring",
        "disableActiveMonitoringBecauseOfManualIncident",
        "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
    ] {
        let (paused, paused_key) = seeded.incoming(project).await?;
        seeded
            .run(
                &format!(r#"UPDATE "Monitor" SET "{flag}" = true WHERE "_id" = $1"#),
                paused,
            )
            .await?;
        let paused_digest = key_digest(&paused_key).ok_or("a digest")?;
        assert_eq!(
            edge.find_incoming(&paused_key).await?.map(|m| m.monitor_id),
            Some(paused),
            "{flag}"
        );
        assert_eq!(
            cache.local.get(&kept_monitor_key(&paused_digest)).await?,
            None
        );
        assert_eq!(
            cache.local.get(&known_key(&paused_digest)).await?,
            Some("1".to_string())
        );
    }
    // Another kind of monitor's key is no Incoming Request monitor's.
    let (_, server_key) = seeded
        .monitor(project, SERVER, "incomingRequestSecretKey")
        .await?;
    assert_eq!(edge.find_incoming(&server_key).await?, None);
    Ok(())
}

#[tokio::test]
async fn without_valkey_nothing_is_kept_as_in_node() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = Seeded::new(pool);
    let project = seeded.project(true).await?;
    let (monitor, key) = seeded.incoming(project).await?;
    let edge = EdgeKeys::new(seeded.pool.clone(), seeded.secrets.clone(), None, None);
    assert!(format!("{edge:?}").contains("has_cache: false"));
    // A key is looked up each time.
    for _ in 0..2 {
        let found = edge.find_incoming(&key).await?;
        assert_eq!(found.map(|m| m.monitor_id), Some(monitor));
    }
    // Every signature is accepted: one with a time still expires.
    let signature = MatchedSignature {
        scheme: SignatureScheme::GitHub,
        digest: "0b".repeat(32),
        has_timestamp: false,
    };
    for _ in 0..2 {
        let remembered = edge.remember_accepted(&signature).await;
        assert_eq!(remembered, SignatureMemory::NotKept);
    }
    assert!(edge.policy(project).await?.is_required);
    Ok(())
}

#[tokio::test]
async fn a_failing_cache_is_read_past_as_node_reads_past_it() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = Seeded::new(pool);
    let project = seeded.project(true).await?;
    let (monitor, key) = seeded.incoming(project).await?;
    seeded
        .secret(project, "first-value", monitor_access::MONITORS_WITH_LABELS)
        .await?;
    let label = seeded.label(project, monitor).await?;

    // Nothing reads: the database answers.
    let unreadable = Arc::new(Recorded::with_failures(true, false));
    let edge = edge_on(&seeded, &unreadable);
    assert_eq!(
        edge.find_incoming(&key).await?.map(|m| m.monitor_id),
        Some(monitor)
    );
    let policy = edge.policy(project).await?;
    assert_eq!(policy.secrets.len(), 1);
    assert_eq!(
        edge.policy_monitor(&policy, monitor).await?.label_ids,
        vec![label.to_string()]
    );

    // Nothing writes: still answered, a signature accepted.
    let unwritable = Arc::new(Recorded::with_failures(false, true));
    let edge = edge_on(&seeded, &unwritable);
    assert_eq!(
        edge.find_incoming(&key).await?.map(|m| m.monitor_id),
        Some(monitor)
    );
    assert!(edge.policy(project).await?.is_required);
    let signature = MatchedSignature {
        scheme: SignatureScheme::OneUptime,
        digest: "0a".repeat(32),
        has_timestamp: true,
    };
    for _ in 0..2 {
        let remembered = edge.remember_accepted(&signature).await;
        assert_eq!(remembered, SignatureMemory::NotKept);
    }
    Ok(())
}

#[tokio::test]
async fn keeps_a_projects_policy_and_a_monitors_labels_as_node_does() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = Seeded::new(pool);
    let project = seeded.project(true).await?;
    let (monitor, _) = seeded.incoming(project).await?;
    let all = seeded
        .secret(
            project,
            " all-monitors-value ",
            monitor_access::ALL_MONITORS,
        )
        .await?;
    let cache = Recorded::new();
    let edge = edge_on(&seeded, &cache);
    let node = node()?;

    // Read from the database, and kept for a minute as Node keeps it.
    let policy = edge.policy(project).await?;
    let expected = SecretPolicy {
        is_required: true,
        secrets: vec![PolicySecret {
            secret_id: all.to_string(),
            secret_hash: hash_secret("all-monitors-value"),
            monitor_access: monitor_access::ALL_MONITORS.to_string(),
            monitor_ids: Vec::new(),
            label_ids: Vec::new(),
        }],
    };
    assert_eq!(policy, expected);
    assert_eq!(
        cache.local.get(&kept_policy_key(project)).await?,
        Some(serde_json::to_string(&expected)?)
    );
    assert_eq!(cache.kept_for(&kept_policy_key(project)), Some(POLICY_TTL));
    // No secret is for monitors with labels: no label is read.
    let for_policy = edge.policy_monitor(&policy, monitor).await?;
    assert_eq!(for_policy.monitor_id, Some(monitor.to_string()));
    assert!(for_policy.label_ids.is_empty());
    assert_eq!(cache.kept_for(&kept_labels_key(monitor)), None);

    // What Node kept is read in its place.
    let node_policy = with_hashes(&node["keptPolicyRead"]);
    cache
        .local
        .set(
            &kept_policy_key(project),
            serde_json::to_string(&node_policy)?,
            POLICY_TTL,
        )
        .await?;
    let kept = edge.policy(project).await?;
    assert_eq!(serde_json::to_value(&kept)?, node_policy);
    // What Node would not read is read again from the database.
    for refused in cases(&node, "keptPolicyRefused")? {
        assert_eq!(refused["read"], Value::Null);
        cache
            .local
            .set(
                &kept_policy_key(project),
                text(refused, "kept")?.to_string(),
                POLICY_TTL,
            )
            .await?;
        assert_eq!(edge.policy(project).await?, expected, "{refused}");
    }

    // A secret for monitors with labels: the monitor's labels are read,
    // and kept for a minute, in lower case, as Node keeps them.
    let label = seeded.label(project, monitor).await?;
    let for_policy = edge.policy_monitor(&kept, monitor).await?;
    assert_eq!(for_policy.label_ids, vec![label.to_string()]);
    assert_eq!(
        cache.local.get(&kept_labels_key(monitor)).await?,
        Some(json!([label.to_string()]).to_string())
    );
    assert_eq!(cache.kept_for(&kept_labels_key(monitor)), Some(LABELS_TTL));
    // What Node kept is read; what it would not read is read again.
    let node_label = Uuid::new_v4().to_string();
    cache
        .local
        .set(
            &kept_labels_key(monitor),
            json!([node_label]).to_string(),
            LABELS_TTL,
        )
        .await?;
    assert_eq!(
        edge.policy_monitor(&kept, monitor).await?.label_ids,
        vec![node_label]
    );
    for refused in ["[1]", "{}", "not json"] {
        cache
            .local
            .set(&kept_labels_key(monitor), refused.to_string(), LABELS_TTL)
            .await?;
        assert_eq!(
            edge.policy_monitor(&kept, monitor).await?.label_ids,
            vec![label.to_string()],
            "{refused}"
        );
    }

    // A project that is gone asks for nothing.
    assert_eq!(edge.policy(Uuid::new_v4()).await?, SecretPolicy::default());
    Ok(())
}

#[tokio::test]
async fn keeps_a_projects_secret_values_in_the_process_as_node_does() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = Seeded::new(pool);
    let project = seeded.project(true).await?;
    let first = seeded
        .secret(project, " first-value ", monitor_access::ALL_MONITORS)
        .await?;
    let second = seeded
        .secret(project, "second-value", monitor_access::ALL_MONITORS)
        .await?;
    // A secret with no value, and one that cannot be read, are none.
    seeded
        .secret(project, "   ", monitor_access::ALL_MONITORS)
        .await?;
    let unreadable = seeded
        .secret(project, "x", monitor_access::ALL_MONITORS)
        .await?;
    seeded
        .set_secret_value(
            unreadable,
            &format!("{}not-ciphertext", ou_crypto::ENCRYPTED_VALUE_PREFIX),
        )
        .await?;
    let deleted = seeded
        .secret(project, "deleted-value", monitor_access::ALL_MONITORS)
        .await?;
    seeded
        .run(
            r#"UPDATE "IncomingRequestSecret" SET "deletedAt" = now() WHERE "_id" = $1"#,
            deleted,
        )
        .await?;
    let cache = Recorded::new();
    let edge = edge_on(&seeded, &cache);
    let policy = edge.policy(project).await?;
    let values = |secrets: Vec<SigningSecret>| -> HashMap<String, String> {
        secrets
            .into_iter()
            .map(|secret| (secret.secret_id, secret.value))
            .collect()
    };
    let both = HashMap::from([
        (first.to_string(), "first-value".to_string()),
        (second.to_string(), "second-value".to_string()),
    ]);
    assert_eq!(values(edge.signing_secrets(project, &policy).await?), both);
    assert_eq!(
        edge.signing_secrets(project, &SecretPolicy::default())
            .await?,
        Vec::new()
    );

    // Kept a minute: a value changed since is not read while every secret
    // of the policy is kept with its hash.
    seeded
        .set_secret_value(first, &encrypt("first-value-rotated", &seeded.secret))
        .await?;
    assert_eq!(values(edge.signing_secrets(project, &policy).await?), both);
    // A policy that names a hash not kept reads them again; a secret whose
    // value is not the policy's is left out.
    let mut rotated = policy.clone();
    for secret in &mut rotated.secrets {
        if secret.secret_id == first.to_string() {
            secret.secret_hash = hash_secret("first-value-rotated");
        }
    }
    let read_again = HashMap::from([
        (first.to_string(), "first-value-rotated".to_string()),
        (second.to_string(), "second-value".to_string()),
    ]);
    assert_eq!(
        values(edge.signing_secrets(project, &rotated).await?),
        read_again
    );
    assert_eq!(
        values(edge.signing_secrets(project, &policy).await?),
        HashMap::from([(second.to_string(), "second-value".to_string())])
    );
    // So does one that names a secret not kept.
    let mut more = rotated.clone();
    more.secrets.push(PolicySecret {
        secret_id: Uuid::new_v4().to_string(),
        secret_hash: hash_secret("never-written"),
        monitor_access: monitor_access::ALL_MONITORS.to_string(),
        monitor_ids: Vec::new(),
        label_ids: Vec::new(),
    });
    assert_eq!(
        values(edge.signing_secrets(project, &more).await?),
        read_again
    );

    // Past its time a project's values are read again.
    let brief = edge_on(&seeded, &cache).with_signing_values_kept(10, Duration::from_millis(1));
    assert_eq!(
        values(brief.signing_secrets(project, &rotated).await?),
        read_again
    );
    seeded
        .set_secret_value(second, &encrypt("second-value-rotated", &seeded.secret))
        .await?;
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(
        values(brief.signing_secrets(project, &rotated).await?),
        HashMap::from([(first.to_string(), "first-value-rotated".to_string())])
    );

    // Past the most projects, the one read longest ago goes first.
    let other = seeded.project(true).await?;
    let other_secret = seeded
        .secret(other, "other-value", monitor_access::ALL_MONITORS)
        .await?;
    let other_policy = edge.policy(other).await?;
    let one = edge_on(&seeded, &cache).with_signing_values_kept(1, SIGNING_VALUES_KEEP_FOR);
    let mut current = rotated.clone();
    for secret in &mut current.secrets {
        if secret.secret_id == second.to_string() {
            secret.secret_hash = hash_secret("second-value-rotated");
        }
    }
    let current_values = HashMap::from([
        (first.to_string(), "first-value-rotated".to_string()),
        (second.to_string(), "second-value-rotated".to_string()),
    ]);
    assert_eq!(
        values(one.signing_secrets(project, &current).await?),
        current_values
    );
    assert_eq!(
        values(one.signing_secrets(other, &other_policy).await?),
        HashMap::from([(other_secret.to_string(), "other-value".to_string())])
    );
    // The first project's were let go: changed meanwhile, they are read again.
    seeded
        .set_secret_value(first, &encrypt("first-value-third", &seeded.secret))
        .await?;
    assert_eq!(
        values(one.signing_secrets(project, &current).await?),
        HashMap::from([(second.to_string(), "second-value-rotated".to_string())])
    );
    // None kept at all: each is read every time.
    let none = edge_on(&seeded, &cache).with_signing_values_kept(0, SIGNING_VALUES_KEEP_FOR);
    assert_eq!(
        values(none.signing_secrets(other, &other_policy).await?),
        HashMap::from([(other_secret.to_string(), "other-value".to_string())])
    );
    Ok(())
}

#[tokio::test]
async fn remembers_an_accepted_signature_once_under_nodes_key_until_it_is_forgotten() -> TestResult
{
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = Seeded::new(pool);
    let cache = Recorded::new();
    let edge = edge_on(&seeded, &cache);
    let timed = MatchedSignature {
        scheme: SignatureScheme::Stripe,
        digest: "0c".repeat(32),
        has_timestamp: true,
    };
    for _ in 0..2 {
        let remembered = edge.remember_accepted(&timed).await;
        let SignatureMemory::Kept(lease) = remembered else {
            return Err(format!("{remembered:?}").into());
        };
        let again = edge.remember_accepted(&timed).await;
        assert_eq!(again, SignatureMemory::SeenBefore);
        // Its request was not taken: it may come again.
        edge.forget_accepted(&lease).await;
    }
    edge.remember_accepted(&timed).await;
    // In any case: one signature.
    let shouted = MatchedSignature {
        digest: timed.digest.to_uppercase(),
        ..timed.clone()
    };
    let again = edge.remember_accepted(&shouted).await;
    assert_eq!(again, SignatureMemory::SeenBefore);
    // Under Node's key: whoever holds it, Node or Rust, accepts it once.
    let untimed = MatchedSignature {
        scheme: SignatureScheme::GitHub,
        digest: "0d".repeat(32),
        has_timestamp: false,
    };
    let node_took = cache
        .local
        .acquire(&seen_key(&untimed), seen_for(&untimed))
        .await?;
    assert!(node_took.is_some());
    let again = edge.remember_accepted(&untimed).await;
    assert_eq!(again, SignatureMemory::SeenBefore);
    Ok(())
}

async fn secret_activity(
    pool: &PgPool,
    monitor: Uuid,
) -> Result<(Option<DateTime<Utc>>, Option<String>), sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "incomingRequestWithoutSecretAt", "incomingRequestWithoutSecretReason" FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(monitor)
    .fetch_one(pool)
    .await?;
    Ok((row.try_get(0)?, row.try_get(1)?))
}

#[tokio::test]
async fn writes_a_refusal_on_its_monitor_as_node_does() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = Seeded::new(pool.clone());
    let project = seeded.project(true).await?;
    let (monitor, _) = seeded.incoming(project).await?;
    let cache = Recorded::new();
    let edge = edge_on(&seeded, &cache);
    let refused = |sent_valid_secret, problem| SecretDecision {
        verdict: SecretVerdict::NotRecognized,
        matched_secret_id: None,
        wrong_secret_hashes: Vec::new(),
        sent_valid_secret,
        problem,
    };
    let now = Utc::now();
    // Only a request that sent no valid secret is written down.
    for (sent, problem) in [(None, None), (Some(true), Some(SecretProblem::WrongSecret))] {
        edge.record_refusal(monitor, &refused(sent, problem), now)
            .await;
        assert_eq!(secret_activity(&pool, monitor).await?, (None, None));
    }
    edge.record_refusal(
        monitor,
        &refused(Some(false), Some(SecretProblem::ExpiredSignature)),
        now,
    )
    .await;
    let (at, reason) = secret_activity(&pool, monitor).await?;
    assert!(at.is_some());
    assert_eq!(reason.as_deref(), Some("Expired Signature"));
    // At most every five minutes, across every server.
    edge.record_refusal(monitor, &refused(Some(false), None), now)
        .await;
    assert_eq!(
        secret_activity(&pool, monitor).await?.1.as_deref(),
        Some("Expired Signature")
    );
    Ok(())
}

#[tokio::test]
async fn finds_a_server_monitor_and_says_whether_its_project_is_active() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let seeded = Seeded::new(pool.clone());
    let node = node()?;
    let process_filters = cases(&node, "watchedProcesses")?
        .iter()
        .find(|case| case["name"] == "processFilters")
        .ok_or("processFilters")?;
    let edge = EdgeKeys::new(pool.clone(), seeded.secrets.clone(), None, None);
    let project = seeded.project(false).await?;
    let (monitor, key) = seeded
        .monitor(project, SERVER, "serverMonitorSecretKey")
        .await?;
    sqlx::query(r#"UPDATE "Monitor" SET "monitorSteps" = $2 WHERE "_id" = $1"#)
        .bind(monitor)
        .bind(&process_filters["stored"])
        .execute(&pool)
        .await?;

    let found = edge.find_server(&key).await?.ok_or("the server monitor")?;
    assert_eq!(found.monitor_id, monitor);
    assert!(found.is_project_active);
    assert_eq!(
        serde_json::to_value(&found.watched_processes)?,
        process_filters["watched"]
    );
    assert_eq!(edge.find_server(&Uuid::new_v4().to_string()).await?, None);
    // Without steps, it names nothing.
    let (bare, bare_key) = seeded
        .monitor(project, SERVER, "serverMonitorSecretKey")
        .await?;
    let found = edge
        .find_server(&bare_key)
        .await?
        .ok_or("the bare monitor")?;
    assert_eq!(found.monitor_id, bare);
    assert_eq!(found.watched_processes, WatchedProcesses::default());

    // Which project is active (`getActiveProjectStatusQuery`). One that is not keeps its monitors
    // (#18192); a deleted one has none.
    let statuses = [
        (
            r#""paymentProviderSubscriptionStatus" = 'active'"#,
            Some(true),
        ),
        (
            r#""paymentProviderSubscriptionStatus" = 'trialing'"#,
            Some(true),
        ),
        (
            r#""paymentProviderSubscriptionStatus" = 'past_due'"#,
            Some(true),
        ),
        (
            r#""paymentProviderSubscriptionStatus" = 'canceled'"#,
            Some(false),
        ),
        (
            r#""paymentProviderMeteredSubscriptionStatus" = 'unpaid'"#,
            Some(false),
        ),
        (
            r#""paymentProviderMeteredSubscriptionStatus" = 'active'"#,
            Some(true),
        ),
        (r#""isBlocked" = true"#, Some(false)),
        (r#""deletedAt" = now()"#, None),
    ];
    for (set, is_active) in statuses {
        let project = seeded.project(false).await?;
        let (monitor, key) = seeded
            .monitor(project, SERVER, "serverMonitorSecretKey")
            .await?;
        seeded
            .run(
                &format!(r#"UPDATE "Project" SET {set} WHERE "_id" = $1"#),
                project,
            )
            .await?;
        let found = edge.find_server(&key).await?;
        let found = found.map(|found| (found.monitor_id, found.is_project_active));
        assert_eq!(
            found,
            is_active.map(|is_active| (monitor, is_active)),
            "{set}"
        );
    }
    // Another kind of monitor's key, or a deleted one's, is none.
    let (_, incoming_key) = seeded
        .monitor(project, INCOMING_REQUEST, "serverMonitorSecretKey")
        .await?;
    assert_eq!(edge.find_server(&incoming_key).await?, None);
    seeded
        .run(
            r#"UPDATE "Monitor" SET "deletedAt" = now() WHERE "_id" = $1"#,
            monitor,
        )
        .await?;
    assert_eq!(edge.find_server(&key).await?, None);
    Ok(())
}
