//! What the ingest endpoint learns of a monitor's key before it answers, as
//! Node's endpoints learn it, over Node's tables and under Node's Valkey
//! keys, so either reads what the other kept:
//!
//! - an Incoming Request monitor's (`IncomingRequestSecretGate`): the
//!   monitor and project of its key (`findMonitorAtEdge`), kept in
//!   `MonitorSecretKeyCache` and looked up only for a key
//!   `IncomingRequestKnownKeyStore` knows, unless the request asks for its
//!   key to be placed; its project's policy
//!   (`IncomingRequestSecretPolicy.getPolicy`), its labels
//!   (`IncomingRequestMonitorLabels`), and, for a signed request, the values
//!   of its project's secrets (`IncomingRequestSecretValues`);
//! - a Server monitor's, for its agent's key check
//!   (`/server-monitor/secret-key/verify`).
//!
//! Without Valkey nothing is kept and no key is known, as in Node.
//! `IncomingRequestReceivedAtStore` (#14207) is not ported, so a key is
//! never placed because its heartbeat is tracked there.

use crate::heartbeat_state::MonitorHeartbeatState;
use crate::incoming_request::INCOMING_REQUEST;
use crate::incoming_secrets::{
    hash_secret, monitor_access, PolicyMonitor, SecretDecision, SecretGate, SecretPolicy,
};
use crate::incoming_signature::{seen_for, seen_key, MatchedSignature, SigningSecret};
use crate::json::is_uuid;
use crate::monitor_keys::{KeySecrets, MonitorKeyColumn, MonitorKeys};
use crate::probe_store::ACTIVE_SUBSCRIPTION_STATUSES;
use crate::server_process_watch::{from_monitor_steps, WatchedProcesses};
use chrono::{DateTime, Utc};
use ou_cache::{CacheBackend, DistributedLock, LockLease};
use ou_config::js::trim as js_trim;
use parking_lot::Mutex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Where a key's monitor is kept (`MonitorSecretKeyCache.NAMESPACE`).
pub const MONITOR_SECRET_KEY_NAMESPACE: &str = "monitor-secret-key";
/// For how long (`MonitorSecretKeyCache.EXPIRES_IN_SECONDS`).
pub const MONITOR_SECRET_KEY_TTL: Duration = Duration::from_secs(60);
/// Where a real monitor's key is marked
/// (`IncomingRequestKnownKeyStore.NAMESPACE`).
pub const KNOWN_KEY_NAMESPACE: &str = "incoming-request-known-key";
/// For how long: a day (`IncomingRequestKnownKeyStore.EXPIRES_IN_SECONDS`).
pub const KNOWN_KEY_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// Where a project's policy is kept (`IncomingRequestSecretPolicy.NAMESPACE`).
pub const POLICY_NAMESPACE: &str = "incoming-request-secret-policy-v3";
/// For how long (`IncomingRequestSecretPolicy.EXPIRES_IN_SECONDS`).
pub const POLICY_TTL: Duration = Duration::from_secs(60);
/// Where a monitor's labels are kept (`IncomingRequestMonitorLabels.NAMESPACE`).
pub const LABELS_NAMESPACE: &str = "incoming-request-monitor-labels";
/// For how long (`IncomingRequestMonitorLabels.EXPIRES_IN_SECONDS`).
pub const LABELS_TTL: Duration = Duration::from_secs(60);
/// How long a process keeps a project's secrets' values
/// (`IncomingRequestSecretValues.KEEP_FOR_MS`).
pub const SIGNING_VALUES_KEEP_FOR: Duration = Duration::from_secs(60);
/// How many projects' values it keeps at once, the oldest going first
/// (`IncomingRequestSecretValues.MAX_PROJECTS`).
pub const SIGNING_VALUES_MAX_PROJECTS: usize = 1000;
/// The monitor type whose agents check their keys (`MonitorType.Server`).
pub const SERVER: &str = "Server";

/// A key as Node names it in Valkey (`getKey`): the hex SHA-256 of it
/// trimmed and in lower case, so the key itself is never written there;
/// `None` for an empty key.
pub fn key_digest(key: &str) -> Option<String> {
    let normalized = js_trim(key).to_lowercase();
    (!normalized.is_empty()).then(|| format!("{:x}", Sha256::digest(normalized.as_bytes())))
}

/// The Valkey key an Incoming Request monitor's key keeps its monitor under
/// (`MonitorSecretKeyCache`, kind `incoming-request`).
pub fn kept_monitor_key(digest: &str) -> String {
    format!("{MONITOR_SECRET_KEY_NAMESPACE}-incoming-request-{digest}")
}

/// The Valkey key that marks a real Incoming Request monitor's key
/// (`IncomingRequestKnownKeyStore`).
pub fn known_key(digest: &str) -> String {
    format!("{KNOWN_KEY_NAMESPACE}-{digest}")
}

/// The Valkey key a project's policy is kept under.
pub fn kept_policy_key(project_id: Uuid) -> String {
    format!("{POLICY_NAMESPACE}-{project_id}")
}

/// The Valkey key a monitor's labels are kept under.
pub fn kept_labels_key(monitor_id: Uuid) -> String {
    format!("{LABELS_NAMESPACE}-{monitor_id}")
}

/// Which keys are real Incoming Request monitors' keys, as the worker and
/// the heartbeat sweep tell the endpoint (`IncomingRequestKnownKeyStore`):
/// a key the endpoint knows is looked up there, so a request with a wrong
/// secret is refused, and counted, before it is queued.
#[derive(Clone)]
pub struct KnownKeys {
    cache: Arc<dyn CacheBackend>,
}

/// Nothing it holds is printed.
impl fmt::Debug for KnownKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KnownKeys").finish_non_exhaustive()
    }
}

impl KnownKeys {
    /// Marks keys in `cache`, where the endpoint reads them.
    pub fn new(cache: Arc<dyn CacheBackend>) -> Self {
        Self { cache }
    }

    /// Marks each of `secret_keys` as a real monitor's for a day
    /// (`remember`, `rememberBatch`): each once, an empty one not at all.
    pub async fn remember(&self, secret_keys: &[&str]) {
        let mut marked = std::collections::HashSet::new();
        for digest in secret_keys.iter().copied().filter_map(key_digest) {
            if !marked.insert(digest.clone()) {
                continue;
            }
            let set = self
                .cache
                .set(&known_key(&digest), "1".to_string(), KNOWN_KEY_TTL)
                .await;
            if let Err(error) = set {
                tracing::debug!(%error, "Could not remember an incoming request monitor's key in the cache.");
            }
        }
    }

    /// Forgets a key that finds no monitor any more - rotated, or its
    /// monitor deleted - and the monitor kept for it
    /// (`IncomingRequestKnownKeyStore.forget`, `MonitorSecretKeyCache.forget`),
    /// so the endpoint looks it up again.
    pub async fn forget(&self, secret_key: &str) {
        let Some(digest) = key_digest(secret_key) else {
            return;
        };
        for key in [known_key(&digest), kept_monitor_key(&digest)] {
            if let Err(error) = self.cache.delete(&key).await {
                tracing::debug!(%error, "Could not forget an incoming request monitor's key in the cache.");
            }
        }
    }
}

/// The monitor a key belongs to, and the monitor's project
/// (`MonitorOfSecretKey`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorAtEdge {
    pub monitor_id: Uuid,
    pub project_id: Uuid,
}

/// `<monitorId>:<projectId>`, as `MonitorSecretKeyCache` keeps it; `None`
/// for anything else.
fn parse_kept_monitor(kept: &str) -> Option<MonitorAtEdge> {
    let mut parts = kept.split(':');
    let (monitor_id, project_id) = (parts.next()?, parts.next()?);
    if !is_uuid(monitor_id) || !is_uuid(project_id) {
        return None;
    }
    Some(MonitorAtEdge {
        monitor_id: Uuid::parse_str(monitor_id).ok()?,
        project_id: Uuid::parse_str(project_id).ok()?,
    })
}

/// What came of remembering the signature of a request that is accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignatureMemory {
    /// It was accepted before, so the request is a repeat.
    SeenBefore,
    /// It is remembered, until [`EdgeKeys::forget_accepted`] gives this back.
    Kept(LockLease),
    /// It could not be remembered. The request is accepted.
    NotKept,
}

/// A Server monitor its agent's key names, and what its process filters
/// name for the agent to look for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerMonitorAtEdge {
    pub monitor_id: Uuid,
    /// Whether its project is active. The reports to one that is blocked or
    /// has not paid are not judged.
    pub is_project_active: bool,
    pub watched_processes: WatchedProcesses,
}

/// A project's secrets' values as one process keeps them (`KeptValues`): by
/// secret id, the value and the SHA-256 the policy compares it as. Never
/// printed.
struct KeptValues {
    read_at: Instant,
    values: HashMap<String, (String, String)>,
}

/// A monitor's steps, and whether its project is active
/// (`ProjectService.getActiveProjectStatusQuery`); nothing for a deleted
/// project.
const SERVER_MONITOR_STEPS_SQL: &str = r#"
    SELECT m."monitorSteps",
           p."isBlocked" = false
             AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($2::text[]))
             AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($2::text[]))
             AS "isProjectActive"
    FROM "Monitor" m
    JOIN "Project" p ON p."_id" = m."projectId"
    WHERE m."_id" = $1
      AND p."deletedAt" IS NULL"#;

/// What the ingest endpoint reads of monitors' keys and their projects'
/// secrets.
pub struct EdgeKeys {
    pool: PgPool,
    keys: MonitorKeys,
    gate: SecretGate,
    cache: Option<Arc<dyn CacheBackend>>,
    fence: Option<Arc<dyn DistributedLock>>,
    signing_values: Arc<Mutex<HashMap<Uuid, KeptValues>>>,
    signing_values_keep_for: Duration,
    signing_values_max_projects: usize,
}

/// Nothing it holds is printed.
impl fmt::Debug for EdgeKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EdgeKeys")
            .field("has_cache", &self.cache.is_some())
            .finish_non_exhaustive()
    }
}

impl EdgeKeys {
    /// Reads keys and secrets kept encrypted under `secrets` from `pool`;
    /// keeps what Node keeps in `cache`; on `fence`, remembers accepted
    /// signatures and fences what it writes down of a refused request.
    pub fn new(
        pool: PgPool,
        secrets: KeySecrets,
        cache: Option<Arc<dyn CacheBackend>>,
        fence: Option<Arc<dyn DistributedLock>>,
    ) -> Self {
        Self {
            keys: MonitorKeys::new(pool.clone(), secrets.clone()),
            gate: SecretGate::new(pool.clone(), secrets, fence.clone()),
            pool,
            cache,
            fence,
            signing_values: Arc::new(Mutex::new(HashMap::new())),
            signing_values_keep_for: SIGNING_VALUES_KEEP_FOR,
            signing_values_max_projects: SIGNING_VALUES_MAX_PROJECTS,
        }
    }

    /// The same, keeping the values of at most `max_projects` projects'
    /// secrets, each for `keep_for`.
    pub fn with_signing_values_kept(self, max_projects: usize, keep_for: Duration) -> Self {
        Self {
            signing_values_keep_for: keep_for,
            signing_values_max_projects: max_projects,
            ..self
        }
    }

    async fn kept(&self, key: &str) -> Option<String> {
        match self.cache.as_ref()?.get(key).await {
            Ok(value) => value,
            Err(error) => {
                tracing::debug!(%error, "Could not read what the ingest endpoint keeps of a monitor's key.");
                None
            }
        }
    }

    async fn keep(&self, key: &str, value: String, ttl: Duration) {
        let Some(cache) = &self.cache else {
            return;
        };
        if let Err(error) = cache.set(key, value, ttl).await {
            tracing::debug!(%error, "Could not keep what the ingest endpoint learnt of a monitor's key.");
        }
    }

    /// Marks `secret_key` as a real Incoming Request monitor's for a day
    /// (`IncomingRequestKnownKeyStore.remember`).
    pub async fn remember_key(&self, secret_key: &str) {
        if let Some(digest) = key_digest(secret_key) {
            self.keep(&known_key(&digest), "1".to_string(), KNOWN_KEY_TTL)
                .await;
        }
    }

    /// The Incoming Request monitor of `secret_key`, as the endpoint may
    /// place it (`findMonitorAtEdge`): kept, or looked up for a key known
    /// to be a real monitor's, or for any key when `place_untracked`.
    /// `None` when it cannot place it. A paused monitor is placed but not
    /// kept.
    pub async fn find_incoming(
        &self,
        secret_key: &str,
        place_untracked: bool,
    ) -> Result<Option<MonitorAtEdge>, sqlx::Error> {
        let Some(digest) = key_digest(secret_key).filter(|_| is_uuid(secret_key)) else {
            return Ok(None);
        };
        let kept_key = kept_monitor_key(&digest);
        if let Some(monitor) = self
            .kept(&kept_key)
            .await
            .as_deref()
            .and_then(parse_kept_monitor)
        {
            return Ok(Some(monitor));
        }
        let known_key = known_key(&digest);
        let is_known = !place_untracked && self.kept(&known_key).await.is_some();
        if !place_untracked && !is_known {
            return Ok(None);
        }
        let found = self
            .keys
            .find_monitor(
                MonitorKeyColumn::IncomingRequest,
                secret_key,
                INCOMING_REQUEST,
            )
            .await?;
        let Some(found) = found else {
            // A key known to be a monitor's that finds none any more is
            // forgotten, so it is not looked up again.
            if let Some(cache) = self.cache.as_ref().filter(|_| is_known) {
                if let Err(error) = cache.delete(&known_key).await {
                    tracing::debug!(%error, "Could not forget what the ingest endpoint kept of a monitor's key.");
                }
            }
            return Ok(None);
        };
        self.keep(&known_key, "1".to_string(), KNOWN_KEY_TTL).await;
        let monitor = MonitorAtEdge {
            monitor_id: found.monitor_id,
            project_id: found.project_id,
        };
        if found.pause_reason.is_none() {
            let kept = format!("{}:{}", monitor.monitor_id, monitor.project_id);
            self.keep(&kept_key, kept, MONITOR_SECRET_KEY_TTL).await;
        }
        Ok(Some(monitor))
    }

    /// The project's policy (`getPolicy`): kept for a minute, else read.
    pub async fn policy(&self, project_id: Uuid) -> Result<SecretPolicy, sqlx::Error> {
        let key = kept_policy_key(project_id);
        if let Some(kept) = self.kept(&key).await {
            if let Ok(policy) = serde_json::from_str::<SecretPolicy>(&kept) {
                return Ok(policy);
            }
        }
        let policy = self.gate.load_policy(project_id).await?;
        // A policy always writes as JSON.
        let json = serde_json::to_string(&policy).unwrap_or_default();
        self.keep(&key, json, POLICY_TTL).await;
        Ok(policy)
    }

    /// The monitor as the policy needs it (`getMonitorForPolicy`): its id,
    /// and its labels only when one of the project's secrets is limited to
    /// monitors with labels.
    pub async fn policy_monitor(
        &self,
        policy: &SecretPolicy,
        monitor_id: Uuid,
    ) -> Result<PolicyMonitor, sqlx::Error> {
        let is_label_scoped = policy
            .secrets
            .iter()
            .any(|secret| secret.monitor_access == monitor_access::MONITORS_WITH_LABELS);
        Ok(PolicyMonitor {
            monitor_id: Some(monitor_id.to_string()),
            label_ids: if is_label_scoped {
                self.label_ids(monitor_id).await?
            } else {
                Vec::new()
            },
        })
    }

    /// The monitor's label ids (`IncomingRequestMonitorLabels.getLabelIds`):
    /// kept for a minute, else read.
    async fn label_ids(&self, monitor_id: Uuid) -> Result<Vec<String>, sqlx::Error> {
        let key = kept_labels_key(monitor_id);
        if let Some(kept) = self.kept(&key).await {
            if let Ok(label_ids) = serde_json::from_str::<Vec<String>>(&kept) {
                return Ok(label_ids);
            }
        }
        let label_ids = self.gate.monitor_label_ids(monitor_id).await?;
        // A list of ids always writes as JSON.
        let json = serde_json::to_string(&label_ids).unwrap_or_default();
        self.keep(&key, json, LABELS_TTL).await;
        Ok(label_ids)
    }

    /// The values of the policy's secrets, for checking a signature with
    /// (`getSigningSecrets`): kept in this process alone for a minute, and
    /// read again when the policy lists a secret, or a hash of one, they do
    /// not have.
    pub async fn signing_secrets(
        &self,
        project_id: Uuid,
        policy: &SecretPolicy,
    ) -> Result<Vec<SigningSecret>, sqlx::Error> {
        if policy.secrets.is_empty() {
            return Ok(Vec::new());
        }
        let has_every = |kept: &KeptValues| {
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

    /// Remembers a signature that was accepted, for as long as it could be
    /// accepted again (`rememberAccepted`). While Valkey does not answer
    /// nothing is remembered: a signature with a time still expires on its
    /// own.
    pub async fn remember_accepted(&self, signature: &MatchedSignature) -> SignatureMemory {
        let Some(fence) = &self.fence else {
            return SignatureMemory::NotKept;
        };
        match fence
            .acquire(&seen_key(signature), seen_for(signature))
            .await
        {
            Ok(Some(lease)) => SignatureMemory::Kept(lease),
            Ok(None) => SignatureMemory::SeenBefore,
            Err(error) => {
                tracing::debug!(%error, "Could not remember an incoming request's signature. The request is accepted.");
                SignatureMemory::NotKept
            }
        }
    }

    /// Forgets a signature whose request was not taken after all, so that
    /// its sender can send it again (#17511).
    pub async fn forget_accepted(&self, remembered: &LockLease) {
        let Some(fence) = &self.fence else {
            return;
        };
        if let Err(error) = fence.release(remembered).await {
            tracing::warn!(%error, "Could not forget the signature of an incoming request that was not taken. It is refused when it is sent again.");
        }
    }

    /// Every secret of the project with a value: the value, trimmed, and
    /// its SHA-256.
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
                .and_then(|stored| self.keys.secrets().reveal(&stored))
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

    /// Keeps `values` for the project, as the newest; past the most
    /// projects kept, those read longest ago go.
    fn keep_signing_values(&self, project_id: Uuid, values: HashMap<String, (String, String)>) {
        let mut kept = self.signing_values.lock();
        kept.insert(
            project_id,
            KeptValues {
                read_at: Instant::now(),
                values,
            },
        );
        let excess = kept.len().saturating_sub(self.signing_values_max_projects);
        if excess > 0 {
            let mut by_age: Vec<(Instant, Uuid)> = kept
                .iter()
                .map(|(project_id, values)| (values.read_at, *project_id))
                .collect();
            by_age.sort_unstable();
            for (_, oldest) in by_age.into_iter().take(excess) {
                kept.remove(&oldest);
            }
        }
    }

    /// What a refused request said of its monitor's secret, written on the
    /// monitor at most every five minutes (`recordRefusal`): only one that
    /// sent no valid secret.
    pub async fn record_refusal(
        &self,
        monitor_id: Uuid,
        decision: &SecretDecision,
        now: DateTime<Utc>,
    ) {
        if decision.sent_valid_secret == Some(false) {
            self.gate
                .record_activity(monitor_id, false, decision.problem, now)
                .await;
        }
    }

    /// The Server monitor that `secret_key` names, whether or not its
    /// project is active, and what its process filters name
    /// (`/server-monitor/secret-key/verify`); `None` when there is none.
    pub async fn find_server(
        &self,
        secret_key: &str,
    ) -> Result<Option<ServerMonitorAtEdge>, sqlx::Error> {
        let found = self
            .keys
            .find_monitor(MonitorKeyColumn::ServerMonitor, secret_key, SERVER)
            .await?;
        let Some(found) = found else {
            return Ok(None);
        };
        let statuses: Vec<String> = ACTIVE_SUBSCRIPTION_STATUSES
            .iter()
            .map(|status| (*status).to_string())
            .collect();
        let row = sqlx::query(SERVER_MONITOR_STEPS_SQL)
            .bind(found.monitor_id)
            .bind(&statuses)
            .fetch_optional(&self.pool)
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let steps: Option<Value> = row.try_get("monitorSteps")?;
        Ok(Some(ServerMonitorAtEdge {
            monitor_id: found.monitor_id,
            is_project_active: row.try_get("isProjectActive")?,
            watched_processes: from_monitor_steps(&steps.unwrap_or(Value::Null)),
        }))
    }

    /// Keeps that the server of `monitor_id` reported at `received_at`, for
    /// a report that is not judged: the search for silent servers goes by it
    /// as soon as the project is active again.
    pub async fn record_server_report(&self, monitor_id: Uuid, received_at: DateTime<Utc>) {
        if let Some(cache) = &self.cache {
            MonitorHeartbeatState::with_cache(Arc::clone(cache))
                .record_server_report(monitor_id, received_at)
                .await;
        }
    }
}
