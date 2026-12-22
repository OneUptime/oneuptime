//! A project's incoming request secrets, held to a request as Node's worker
//! holds them (`IncomingRequestSecretGate.decideInWorker`): the secrets the
//! request presents (`IncomingRequestSecretRequest`), the project's policy
//! (`IncomingRequestSecretPolicy`), and what is written down of a request
//! that sent one or did not (`IncomingRequestSecretActivity`, `recordUse`).
//!
//! When configured with a [`ou_cache::CacheBackend`] via [`SecretGate::with_cache`],
//! `SecretGate` shares Node's and [`crate::edge::EdgeKeys`]'s 60 s Valkey keys
//! (`incoming-request-secret-policy-v3-<project>` and
//! `incoming-request-monitor-labels-<monitor>`) and caches decrypted signing
//! secret values per process (60 s TTL, max 1000 projects). Without a cache,
//! it falls back to PostgreSQL on every call (as Node does when Valkey is unreachable).

use crate::edge::{
    kept_labels_key, kept_policy_key, LABELS_TTL, POLICY_TTL, SIGNING_VALUES_KEEP_FOR,
    SIGNING_VALUES_MAX_PROJECTS,
};
use crate::incoming_request::REDACTED;
use crate::incoming_signature::SigningSecret;
use crate::monitor_keys::KeySecrets;
use chrono::{DateTime, Utc};
use ou_cache::{CacheBackend, DistributedLock};
use ou_config::js::{is_whitespace as is_js_whitespace, trim as js_trim};
use ou_crypto::timing_safe_equal;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// The header a sender puts a project secret in (`INCOMING_REQUEST_SECRET_HEADER`).
pub const SECRET_HEADER: &str = "X-OneUptime-Secret";

/// The other place a sender may put it: `Authorization: Bearer <secret>`.
pub const AUTHORIZATION_SCHEME: &str = "Bearer";

/// At most this many presented secrets are held to the project's
/// (`MAX_PRESENTED_SECRETS`).
pub const MAX_PRESENTED_SECRETS: usize = 10;

/// How often what a request did with its secret is written down per monitor,
/// and a secret's use (`EVERY_SECONDS`, `LAST_USED_EVERY_SECONDS`).
pub const RECORD_EVERY: Duration = Duration::from_secs(5 * 60);

/// Which monitors a secret is for (`MonitorSecretAccess`).
pub mod monitor_access {
    pub const ALL_MONITORS: &str = "All Monitors";
    pub const SPECIFIC_MONITORS: &str = "Specific Monitors";
    pub const MONITORS_WITH_LABELS: &str = "Monitors With Labels";
}

/// The hex SHA-256 of a secret, trimmed (`hashSecret`).
pub fn hash_secret(secret: &str) -> String {
    format!("{:x}", Sha256::digest(js_trim(secret).as_bytes()))
}

/// The token of an `Authorization: Bearer <token>` value, or `None`
/// (`getBearerToken`).
pub fn bearer_token(value: &str) -> Option<String> {
    let trimmed = js_trim(value);
    let scheme = trimmed.get(..AUTHORIZATION_SCHEME.len())?;
    let rest = trimmed.get(AUTHORIZATION_SCHEME.len()..)?;
    let parted = rest.chars().next().is_some_and(is_js_whitespace);
    if !scheme.eq_ignore_ascii_case(AUTHORIZATION_SCHEME) || !parted {
        return None;
    }
    Some(js_trim(rest).to_string()).filter(|token| !token.is_empty())
}

/// A header's value as Node reads it, or `None` for one without a value: a
/// list's items joined with `", "`, anything else as `String(value)`.
fn header_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::Array(items) => Some(joined(items, ", ")),
        other => Some(item_text(other)),
    }
}

/// A value as `Array.join` writes it in a list: `null` as nothing, a list
/// as its items joined with `","`, anything else as `String(value)`.
pub(crate) fn item_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Number(number) => number
            .as_f64()
            .map(crate::json::js_number_text)
            .unwrap_or_default(),
        Value::Bool(flag) => flag.to_string(),
        Value::Array(items) => joined(items, ","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// `items.join(separator)`.
fn joined(items: &[Value], separator: &str) -> String {
    items
        .iter()
        .map(item_text)
        .collect::<Vec<_>>()
        .join(separator)
}

/// A request's headers with the project secrets it presented taken out
/// (`takePresentedSecrets`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PresentedSecrets {
    /// The headers without the secret header; an `Authorization` header is
    /// kept, as the request sent it.
    pub request_headers: Map<String, Value>,
    /// The hashes of the secrets presented, each once.
    pub secret_hashes: Vec<String>,
}

/// The secrets a request's headers present: the secret header's value, and
/// each part of it when it is a list, and a bearer token.
pub fn take_presented_secrets(headers: &Value) -> PresentedSecrets {
    let mut taken = PresentedSecrets::default();
    let mut presented: Vec<String> = Vec::new();
    for (name, raw) in headers.as_object().into_iter().flatten() {
        let Some(value) = header_text(raw) else {
            continue;
        };
        let lower_case_name = name.to_lowercase();
        if lower_case_name == SECRET_HEADER.to_lowercase() {
            if value.contains(',') {
                presented.push(value.clone());
                presented.extend(value.split(',').map(str::to_string));
            } else {
                presented.push(value);
            }
            continue;
        }
        if lower_case_name == "authorization" {
            presented.extend(bearer_token(&value));
        }
        taken
            .request_headers
            .insert(name.clone(), Value::String(value));
    }
    for secret in presented {
        if taken.secret_hashes.len() >= MAX_PRESENTED_SECRETS {
            break;
        }
        if js_trim(&secret).is_empty() {
            continue;
        }
        let hash = hash_secret(&secret);
        if !taken.secret_hashes.contains(&hash) {
            taken.secret_hashes.push(hash);
        }
    }
    taken
}

/// A SHA-256 digest written in hex, either case, as one case
/// (`toDigestBuffer`).
fn digest_of(hash: &str) -> Option<String> {
    let is_digest = hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit());
    is_digest.then(|| hash.to_ascii_lowercase())
}

/// The first of the project's hashes a presented one is, compared as
/// digests in constant time (`findMatchingHash`).
pub fn find_matching_hash(presented: &[String], project: &[String]) -> Option<String> {
    let mut matched: Option<String> = None;
    for presented in presented.iter().filter_map(|hash| digest_of(hash)) {
        for (hash, digest) in project
            .iter()
            .filter_map(|hash| digest_of(hash).map(|digest| (hash, digest)))
        {
            let is_equal = timing_safe_equal(&presented, &digest);
            if is_equal && matched.is_none() {
                matched = Some(hash.clone());
            }
        }
    }
    matched
}

/// The headers with a bearer token that is one of the project's secrets
/// redacted (`withoutSecretInAuthorization`).
pub fn without_secret_in_authorization(
    headers: &Map<String, Value>,
    project_hashes: &[String],
) -> Map<String, Value> {
    let mut masked = headers.clone();
    for (name, value) in headers {
        if name.to_lowercase() != "authorization" {
            continue;
        }
        let is_secret = value.as_str().and_then(bearer_token).is_some_and(|token| {
            find_matching_hash(&[hash_secret(&token)], project_hashes).is_some()
        });
        if is_secret {
            masked.insert(
                name.clone(),
                Value::String(format!("{AUTHORIZATION_SCHEME} {REDACTED}")),
            );
        }
    }
    masked
}

/// What a project asks of its incoming requests (`IncomingRequestSecretPolicyValue`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretPolicy {
    /// Whether every request must present one of its secrets.
    pub is_required: bool,
    pub secrets: Vec<PolicySecret>,
}

/// One of a project's secrets, by its hash (`IncomingRequestSecretOfPolicy`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicySecret {
    pub secret_id: String,
    pub secret_hash: String,
    pub monitor_access: String,
    /// The monitors it is for, when it is for specific ones.
    pub monitor_ids: Vec<String>,
    /// The labels of the monitors it is for, when it is for labelled ones.
    pub label_ids: Vec<String>,
}

/// The monitor a request is for, as a secret covers it (`IncomingRequestSecretMonitor`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PolicyMonitor {
    pub monitor_id: Option<String>,
    pub label_ids: Vec<String>,
}

/// What became of a request's secret (`IncomingRequestSecretVerdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecretVerdict {
    NotRequired,
    Accepted,
    Missing,
    NotRecognized,
}

impl SecretVerdict {
    /// Whether the request is refused (`isRefused`).
    pub fn is_refused(self) -> bool {
        matches!(self, Self::Missing | Self::NotRecognized)
    }
}

/// What was wrong with a request's secret (`IncomingRequestSecretProblem`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecretProblem {
    #[serde(rename = "No Secret")]
    NoSecret,
    #[serde(rename = "Wrong Secret")]
    WrongSecret,
    #[serde(rename = "Secret Not For Monitor")]
    SecretNotForMonitor,
    #[serde(rename = "Expired Signature")]
    ExpiredSignature,
}

impl SecretProblem {
    /// The problem as Node writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoSecret => "No Secret",
            Self::WrongSecret => "Wrong Secret",
            Self::SecretNotForMonitor => "Secret Not For Monitor",
            Self::ExpiredSignature => "Expired Signature",
        }
    }

    /// The signature problem the endpoint queued, of those the worker takes
    /// from it (`readSignatureProblem`).
    pub fn of_signature(value: Option<&str>) -> Option<Self> {
        match value? {
            "Wrong Secret" => Some(Self::WrongSecret),
            "Expired Signature" => Some(Self::ExpiredSignature),
            _ => None,
        }
    }
}

/// The policy's decision on a request (`IncomingRequestSecretDecision`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretDecision {
    pub verdict: SecretVerdict,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched_secret_id: Option<String>,
    pub wrong_secret_hashes: Vec<String>,
    /// Whether the request sent a secret its monitor accepts, when the
    /// project has secrets to send.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sent_valid_secret: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<SecretProblem>,
}

/// `normalizeId`: trimmed and lower-cased; `None` when empty.
fn normalize_id(id: &str) -> Option<String> {
    Some(js_trim(id).to_lowercase()).filter(|id| !id.is_empty())
}

/// Whether `secret` is for `monitor` (`coversMonitor`, `canMonitorUseSecret`).
pub fn covers_monitor(secret: &PolicySecret, monitor: &PolicyMonitor) -> bool {
    match secret.monitor_access.as_str() {
        monitor_access::ALL_MONITORS => true,
        monitor_access::SPECIFIC_MONITORS => {
            let Some(monitor_id) = monitor.monitor_id.as_deref().and_then(normalize_id) else {
                return false;
            };
            secret
                .monitor_ids
                .iter()
                .any(|id| normalize_id(id).as_deref() == Some(monitor_id.as_str()))
        }
        monitor_access::MONITORS_WITH_LABELS => {
            let labels: HashSet<String> = monitor
                .label_ids
                .iter()
                .filter_map(|id| normalize_id(id))
                .collect();
            secret
                .label_ids
                .iter()
                .any(|id| normalize_id(id).is_some_and(|id| labels.contains(&id)))
        }
        _ => false,
    }
}

/// The policy's decision on a request presenting `presented` for `monitor`
/// (`IncomingRequestSecretPolicy.decide`).
pub fn decide(
    policy: &SecretPolicy,
    presented: &[String],
    monitor: &PolicyMonitor,
    signature_problem: Option<SecretProblem>,
) -> SecretDecision {
    let covering: Vec<&PolicySecret> = policy
        .secrets
        .iter()
        .filter(|secret| covers_monitor(secret, monitor))
        .collect();
    let hashes = |secrets: &[&PolicySecret]| -> Vec<String> {
        secrets
            .iter()
            .map(|secret| secret.secret_hash.clone())
            .collect()
    };
    let matched = (!presented.is_empty())
        .then(|| find_matching_hash(presented, &hashes(&covering)))
        .flatten()
        .and_then(|hash| covering.iter().find(|secret| secret.secret_hash == hash));
    let all: Vec<&PolicySecret> = policy.secrets.iter().collect();
    let is_for_other_monitors = matched.is_none()
        && !presented.is_empty()
        && find_matching_hash(presented, &hashes(&all)).is_some();
    let problem = match matched {
        Some(_) => None,
        None if is_for_other_monitors => Some(SecretProblem::SecretNotForMonitor),
        None if !presented.is_empty() => Some(SecretProblem::WrongSecret),
        None => Some(signature_problem.unwrap_or(SecretProblem::NoSecret)),
    };
    let has_secrets = !policy.secrets.is_empty();
    let mut decision = SecretDecision {
        verdict: SecretVerdict::Accepted,
        matched_secret_id: matched.map(|secret| secret.secret_id.clone()),
        wrong_secret_hashes: Vec::new(),
        sent_valid_secret: has_secrets.then_some(problem.is_none()),
        problem: problem.filter(|_| has_secrets),
    };
    if !policy.is_required {
        decision.verdict = SecretVerdict::NotRequired;
    } else if problem == Some(SecretProblem::NoSecret) {
        decision.verdict = SecretVerdict::Missing;
    } else if problem.is_some() {
        decision.verdict = SecretVerdict::NotRecognized;
        decision.wrong_secret_hashes = presented.to_vec();
    }
    decision
}

/// What the worker makes of a request's secret (`IncomingRequestSecretWorkerDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerDecision {
    pub verdict: SecretVerdict,
    pub is_refused: bool,
    /// The request's headers as they are kept: without the secret header,
    /// and with a bearer token that is a project secret redacted.
    pub request_headers: Map<String, Value>,
}

/// Decrypted signing secret values cached per process for one project
/// (`IncomingRequestSecretValues`). Never printed.
struct KeptSecretValues {
    read_at: Instant,
    values: HashMap<String, (String, String)>,
}

/// Holds requests to their project's secrets, reading the project's policy
/// from Valkey/cache (60 s TTL, shared with [`crate::edge::EdgeKeys`]) or
/// PostgreSQL and writing down what requests did with their secrets.
#[derive(Clone)]
pub struct SecretGate {
    pool: PgPool,
    secrets: KeySecrets,
    /// Where it is noted that a request was written down in the last five
    /// minutes (`setStringIfNotExists`); without it nothing is written
    /// down, as Node writes nothing when Valkey cannot be reached.
    fence: Option<Arc<dyn DistributedLock>>,
    /// Shared Valkey/cache for project secret policies (`incoming-request-secret-policy-v3-<project>`)
    /// and monitor labels (`incoming-request-monitor-labels-<monitor>`), 60 s TTL (#14209).
    cache: Option<Arc<dyn CacheBackend>>,
    /// Per-process decrypted signing secret values (60 s TTL, max 1000 projects).
    signing_values: Arc<Mutex<HashMap<Uuid, KeptSecretValues>>>,
    signing_values_keep_for: Duration,
    signing_values_max_projects: usize,
}

impl fmt::Debug for SecretGate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretGate")
            .field("has_fence", &self.fence.is_some())
            .field("has_cache", &self.cache.is_some())
            .finish_non_exhaustive()
    }
}

/// The key a write down is fenced by (`GlobalCache`'s `<namespace>-<key>`).
fn fence_key(namespace: &str, key: &str) -> String {
    format!("{namespace}-{key}")
}

impl SecretGate {
    /// Reads secrets kept encrypted under `secrets`, and fences what it
    /// writes down on `fence`.
    pub fn new(pool: PgPool, secrets: KeySecrets, fence: Option<Arc<dyn DistributedLock>>) -> Self {
        Self {
            pool,
            secrets,
            fence,
            cache: None,
            signing_values: Arc::new(Mutex::new(HashMap::new())),
            signing_values_keep_for: SIGNING_VALUES_KEEP_FOR,
            signing_values_max_projects: SIGNING_VALUES_MAX_PROJECTS,
        }
    }

    /// Attaches a shared [`CacheBackend`] (Valkey in production) so worker
    /// evaluations reuse the 60 s `incoming-request-secret-policy-v3-<project>`
    /// and `incoming-request-monitor-labels-<monitor>` keys shared with
    /// [`crate::edge::EdgeKeys`] and Node (#14209).
    pub fn with_cache(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.cache = Some(cache);
        self
    }

    /// Overrides the per-process signing-secret values cache capacity and TTL
    /// (defaults: 1000 projects, 60 s).
    pub fn with_signing_values_kept(mut self, max_projects: usize, keep_for: Duration) -> Self {
        self.signing_values_max_projects = max_projects;
        self.signing_values_keep_for = keep_for;
        self
    }

    /// Reads the project's policy from Valkey/cache (`incoming-request-secret-policy-v3-<project>`,
    /// 60 s TTL) or loads from PostgreSQL on miss (`IncomingRequestSecretPolicy.getPolicy`).
    pub async fn get_policy(&self, project_id: Uuid) -> Result<SecretPolicy, sqlx::Error> {
        let key = kept_policy_key(project_id);
        if let Some(cache) = &self.cache {
            match cache.get(&key).await {
                Ok(Some(kept)) => {
                    if let Ok(policy) = serde_json::from_str::<SecretPolicy>(&kept) {
                        return Ok(policy);
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::debug!(%error, "Could not read cached incoming request secret policy.");
                }
            }
        }
        let policy = self.load_policy(project_id).await?;
        if let Some(cache) = &self.cache {
            if let Ok(json) = serde_json::to_string(&policy) {
                if let Err(error) = cache.set(&key, json, POLICY_TTL).await {
                    tracing::debug!(%error, "Could not cache incoming request secret policy.");
                }
            }
        }
        Ok(policy)
    }

    /// Reads the monitor's label IDs from Valkey/cache (`incoming-request-monitor-labels-<monitor>`,
    /// 60 s TTL) or loads from PostgreSQL on miss (`IncomingRequestMonitorLabels.getLabelIds`).
    pub async fn get_monitor_label_ids(
        &self,
        monitor_id: Uuid,
    ) -> Result<Vec<String>, sqlx::Error> {
        let key = kept_labels_key(monitor_id);
        if let Some(cache) = &self.cache {
            match cache.get(&key).await {
                Ok(Some(kept)) => {
                    if let Ok(labels) = serde_json::from_str::<Vec<String>>(&kept) {
                        return Ok(labels);
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::debug!(%error, "Could not read cached incoming request monitor labels.");
                }
            }
        }
        let label_ids = self.monitor_label_ids(monitor_id).await?;
        if let Some(cache) = &self.cache {
            if let Ok(json) = serde_json::to_string(&label_ids) {
                if let Err(error) = cache.set(&key, json, LABELS_TTL).await {
                    tracing::debug!(%error, "Could not cache incoming request monitor labels.");
                }
            }
        }
        Ok(label_ids)
    }

    /// Invalidates cached policy and per-process signing values for `project_id`.
    pub async fn invalidate_policy(&self, project_id: Uuid) {
        self.signing_values.lock().remove(&project_id);
        if let Some(cache) = &self.cache {
            if let Err(error) = cache.delete(&kept_policy_key(project_id)).await {
                tracing::debug!(%error, "Could not delete cached incoming request secret policy.");
            }
        }
    }

    /// Invalidates cached label IDs for `monitor_id`.
    pub async fn invalidate_monitor_labels(&self, monitor_id: Uuid) {
        if let Some(cache) = &self.cache {
            if let Err(error) = cache.delete(&kept_labels_key(monitor_id)).await {
                tracing::debug!(%error, "Could not delete cached incoming request monitor labels.");
            }
        }
    }

    /// Decrypted values of the policy's secrets, cached per process for 60 s
    /// across at most 1000 projects (`IncomingRequestSecretValues`).
    pub async fn signing_secrets(
        &self,
        project_id: Uuid,
        policy: &SecretPolicy,
    ) -> Result<Vec<SigningSecret>, sqlx::Error> {
        if policy.secrets.is_empty() {
            return Ok(Vec::new());
        }
        let has_every = |kept: &KeptSecretValues| {
            policy.secrets.iter().all(|secret| {
                kept.values
                    .get(&secret.secret_id)
                    .is_some_and(|(_, hash)| *hash == secret.secret_hash)
            })
        };
        let now = Instant::now();
        let fresh = self
            .signing_values
            .lock()
            .get(&project_id)
            .filter(|kept| {
                now.saturating_duration_since(kept.read_at) <= self.signing_values_keep_for
                    && has_every(kept)
            })
            .map(|kept| kept.values.clone());
        let values = match fresh {
            Some(values) => values,
            None => {
                let values = self.read_signing_values(project_id).await?;
                self.keep_signing_values(project_id, values.clone());
                values
            }
        };
        Ok(policy
            .secrets
            .iter()
            .filter_map(|secret| {
                values
                    .get(&secret.secret_id)
                    .filter(|(_, hash)| *hash == secret.secret_hash)
                    .map(|(value, _)| SigningSecret {
                        secret_id: secret.secret_id.clone(),
                        value: value.clone(),
                    })
            })
            .collect())
    }

    async fn read_signing_values(
        &self,
        project_id: Uuid,
    ) -> Result<HashMap<String, (String, String)>, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "_id", "secretValue" FROM "IncomingRequestSecret"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        let mut values = HashMap::with_capacity(rows.len());
        for row in rows {
            let stored: Option<String> = row.try_get("secretValue")?;
            let value = stored
                .and_then(|stored| self.secrets.reveal(&stored))
                .map(|value| js_trim(&value).to_string())
                .unwrap_or_default();
            if value.is_empty() {
                continue;
            }
            let hash = hash_secret(&value);
            values.insert(row.try_get::<Uuid, _>("_id")?.to_string(), (value, hash));
        }
        Ok(values)
    }

    fn keep_signing_values(&self, project_id: Uuid, values: HashMap<String, (String, String)>) {
        let mut kept = self.signing_values.lock();
        if self.signing_values_max_projects == 0 {
            kept.clear();
            return;
        }
        kept.insert(
            project_id,
            KeptSecretValues {
                read_at: Instant::now(),
                values,
            },
        );
        let excess = kept.len().saturating_sub(self.signing_values_max_projects);
        if excess > 0 {
            let mut by_age: Vec<(Instant, Uuid)> = kept
                .iter()
                .map(|(pid, entry)| (entry.read_at, *pid))
                .collect();
            by_age.sort_unstable();
            for (_, oldest) in by_age.into_iter().take(excess) {
                kept.remove(&oldest);
            }
        }
    }

    /// The project's policy (`loadPolicy`): its requirement, and its secrets
    /// that have a value, by their hashes.
    pub async fn load_policy(&self, project_id: Uuid) -> Result<SecretPolicy, sqlx::Error> {
        let required: Option<Option<bool>> = sqlx::query_scalar(
            r#"SELECT "requireIncomingRequestSecret" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(required) = required else {
            return Ok(SecretPolicy::default());
        };
        let is_required = required.unwrap_or(false);
        let rows = sqlx::query(
            r#"SELECT s."_id", s."secretValue", s."monitorAccess",
                      ARRAY(SELECT sm."monitorId"::text FROM "IncomingRequestSecretMonitor" sm
                            JOIN "Monitor" m ON m."_id" = sm."monitorId" AND m."deletedAt" IS NULL
                            WHERE sm."incomingRequestSecretId" = s."_id") AS "monitorIds",
                      ARRAY(SELECT sl."labelId"::text FROM "IncomingRequestSecretLabel" sl
                            JOIN "Label" l ON l."_id" = sl."labelId" AND l."deletedAt" IS NULL
                            WHERE sl."incomingRequestSecretId" = s."_id") AS "labelIds"
               FROM "IncomingRequestSecret" s
               WHERE s."projectId" = $1 AND s."deletedAt" IS NULL
               ORDER BY s."createdAt" DESC"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        let mut secrets = Vec::with_capacity(rows.len());
        for row in rows {
            let stored: String = row.try_get("secretValue")?;
            let Some(value) = self
                .secrets
                .reveal(&stored)
                .filter(|value| !js_trim(value).is_empty())
            else {
                continue;
            };
            // `secret.monitorAccess || INCOMING_REQUEST_SECRET_DEFAULT_ACCESS`.
            let monitor_access: Option<String> = row.try_get("monitorAccess")?;
            let monitor_access = monitor_access
                .filter(|access| !access.is_empty())
                .unwrap_or_else(|| monitor_access::ALL_MONITORS.to_string());
            let ids = |column: &str, access: &str| -> Result<Vec<String>, sqlx::Error> {
                if monitor_access != access {
                    return Ok(Vec::new());
                }
                let ids: Vec<String> = row.try_get(column)?;
                Ok(ids.into_iter().map(|id| id.to_lowercase()).collect())
            };
            secrets.push(PolicySecret {
                secret_id: row.try_get::<Uuid, _>("_id")?.to_string(),
                secret_hash: hash_secret(&value),
                monitor_ids: ids("monitorIds", monitor_access::SPECIFIC_MONITORS)?,
                label_ids: ids("labelIds", monitor_access::MONITORS_WITH_LABELS)?,
                monitor_access,
            });
        }
        Ok(SecretPolicy {
            is_required,
            secrets,
        })
    }

    /// The monitor's label ids, lower-cased (`IncomingRequestMonitorLabels`).
    pub(crate) async fn monitor_label_ids(
        &self,
        monitor_id: Uuid,
    ) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT ml."labelId"::text FROM "MonitorLabel" ml
               JOIN "Label" l ON l."_id" = ml."labelId" AND l."deletedAt" IS NULL
               WHERE ml."monitorId" = $1"#,
        )
        .bind(monitor_id)
        .fetch_all(&self.pool)
        .await
    }

    /// The worker's decision on a request for `monitor_id` of `project_id`
    /// (`decideInWorker`): the secrets its headers present, with those the
    /// endpoint took out of them, held to the project's policy; what it did
    /// with its secret written down.
    pub async fn decide_in_worker(
        &self,
        project_id: Uuid,
        monitor_id: Uuid,
        presented_secret_hashes: &[String],
        request_headers: &Value,
        signature_problem: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<WorkerDecision, sqlx::Error> {
        // A job queued before the endpoint hashed what a request presented
        // still carries the secret header. Node also drops repeats, which
        // changes no decision.
        let presented = take_presented_secrets(request_headers);
        let hashes: Vec<String> = presented_secret_hashes
            .iter()
            .chain(&presented.secret_hashes)
            .cloned()
            .collect();
        let policy = self.get_policy(project_id).await?;
        let has_label_scoped_secret = policy
            .secrets
            .iter()
            .any(|secret| secret.monitor_access == monitor_access::MONITORS_WITH_LABELS);
        let monitor = PolicyMonitor {
            monitor_id: Some(monitor_id.to_string()),
            label_ids: if has_label_scoped_secret {
                self.get_monitor_label_ids(monitor_id).await?
            } else {
                Vec::new()
            },
        };
        let decision = decide(
            &policy,
            &hashes,
            &monitor,
            SecretProblem::of_signature(signature_problem),
        );
        if let Some(sent_valid_secret) = decision.sent_valid_secret {
            self.record_activity(monitor_id, sent_valid_secret, decision.problem, now)
                .await;
        }
        let headers = match &decision.matched_secret_id {
            Some(secret_id) if !decision.verdict.is_refused() => {
                self.record_use(secret_id, now).await;
                let project_hashes: Vec<String> = policy
                    .secrets
                    .iter()
                    .map(|secret| secret.secret_hash.clone())
                    .collect();
                without_secret_in_authorization(&presented.request_headers, &project_hashes)
            }
            _ => presented.request_headers,
        };
        Ok(WorkerDecision {
            verdict: decision.verdict,
            is_refused: decision.verdict.is_refused(),
            request_headers: headers,
        })
    }

    /// Whether this is the first time in five minutes `key` of `namespace`
    /// is written down; `false` when there is no fence, or it cannot be
    /// reached.
    async fn is_first_in_window(&self, namespace: &str, key: &str) -> bool {
        let Some(fence) = &self.fence else {
            return false;
        };
        match fence
            .acquire(&fence_key(namespace, key), RECORD_EVERY)
            .await
        {
            Ok(lease) => lease.is_some(),
            Err(error) => {
                tracing::debug!(%error, "Could not record whether an incoming request sent its project's secret.");
                false
            }
        }
    }

    /// `IncomingRequestSecretActivity.record`: when a request for the monitor
    /// last sent a valid secret, or last did not and why, at most every five
    /// minutes.
    pub(crate) async fn record_activity(
        &self,
        monitor_id: Uuid,
        sent_valid_secret: bool,
        problem: Option<SecretProblem>,
        now: DateTime<Utc>,
    ) {
        let which = if sent_valid_secret { "with" } else { "without" };
        let key = format!("{which}-{monitor_id}");
        if !self
            .is_first_in_window("incoming-request-secret-activity", &key)
            .await
        {
            return;
        }
        let written = if sent_valid_secret {
            sqlx::query(
                r#"UPDATE "Monitor" SET "incomingRequestWithSecretAt" = $2 WHERE "_id" = $1"#,
            )
            .bind(monitor_id)
            .bind(now)
            .execute(&self.pool)
            .await
        } else {
            let reason = problem.unwrap_or(SecretProblem::NoSecret).as_str();
            sqlx::query(
                r#"UPDATE "Monitor" SET "incomingRequestWithoutSecretAt" = $2, "incomingRequestWithoutSecretReason" = $3 WHERE "_id" = $1"#,
            )
            .bind(monitor_id)
            .bind(now)
            .bind(reason)
            .execute(&self.pool)
            .await
        };
        if let Err(error) = written {
            tracing::debug!(%error, "Could not record whether an incoming request sent its project's secret.");
        }
    }

    /// `IncomingRequestSecretPolicy.recordUse`: when the secret was last
    /// used, at most every five minutes.
    async fn record_use(&self, secret_id: &str, now: DateTime<Utc>) {
        if !self
            .is_first_in_window("incoming-request-secret-used", secret_id)
            .await
        {
            return;
        }
        let written = sqlx::query(
            r#"UPDATE "IncomingRequestSecret" SET "lastUsedAt" = $2 WHERE "_id" = $1::uuid"#,
        )
        .bind(secret_id)
        .bind(now)
        .execute(&self.pool)
        .await;
        if let Err(error) = written {
            tracing::debug!(%error, "Could not record when an incoming request secret was used.");
        }
    }
}

#[cfg(test)]
mod signing_values_cache_tests {
    use super::*;

    #[tokio::test]
    async fn keep_signing_values_evicts_oldest_projects_and_clears_when_cap_zero() {
        let Ok(pool) = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/nonexistent")
        else {
            return;
        };
        pool.close().await;

        let secrets = KeySecrets::new("test-secret", None);
        let mut gate_zero = SecretGate::new(pool.clone(), secrets.clone(), None);
        gate_zero.signing_values_max_projects = 0;
        gate_zero.keep_signing_values(Uuid::new_v4(), HashMap::new());
        assert!(gate_zero.signing_values.lock().is_empty());

        let mut gate = SecretGate::new(pool, secrets, None);
        gate.signing_values_max_projects = 1;
        let p1 = Uuid::new_v4();
        let p2 = Uuid::new_v4();
        gate.keep_signing_values(p1, HashMap::new());
        tokio::time::sleep(Duration::from_millis(5)).await;
        gate.keep_signing_values(p2, HashMap::new());
        let kept = gate.signing_values.lock();
        assert_eq!(kept.len(), 1);
        assert!(kept.contains_key(&p2));
    }
}
