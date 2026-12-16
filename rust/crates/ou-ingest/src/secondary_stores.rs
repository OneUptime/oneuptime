//! Production PostgreSQL and Valkey stores backing `ou-ingest`'s secondary
//! telemetry routes (`secondary.rs`):
//!
//! - [`ValkeyDedupStore`]: atomic `SET NX EX` / `DEL` deduplication in Valkey
//!   for AWS Firehose, GCP Pub/Sub, and Product Analytics batches (using Node's
//!   exact `product-analytics:batch:<projectId>:<batchId>` key format).
//! - [`PgAnalyticsAppStore`]: PostgreSQL + Valkey application gate for Product
//!   Analytics (`/session-replay/v1/events`) built on [`SessionReplayGate`] and
//!   [`PgSessionReplayPolicySource`] (`Project` + `RumApplication` + kill key).
//! - [`PgSecondaryFeedStore`]: PostgreSQL persistence for OpenLineage
//!   (`DataPipeline`, `DataPipelineRun`, `DataAssetLineage`), dbt artifacts
//!   (`DataPipeline`, `DataPipelineRun`, `DataAsset.dbtNode`, `DataAssetLineage`),
//!   Fivetran & Airbyte sync webhooks (`DataPipeline`, `DataPipelineRun`),
//!   OpAMP host collector management (`Host`, `HostCollectorConfig`), and
//!   Android agent log sessions (`Host`, `HostLogSession`).

use crate::auth::ProductAnalyticsAppPolicy;
use crate::replay_policy::{
    PgSessionReplayPolicySource, SessionReplayGate, SessionReplayPolicyRefusal,
    SessionReplayPolicySource,
};
use crate::replay_valkey::{ReplayValkey, ValkeyReplay};
use crate::wire::{sha256_hex, ProtoReader};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use fred::prelude::{Client, ClientLike, Expiration, KeysInterface, SetOptions};
use ou_db_pg::Slug;
use ou_telemetry::ttl_cache::{CacheClock, SystemClock};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use uuid::Uuid;

// ============================================================================
// 1. Distributed Deduplication Ledger (Valkey `SET NX EX` + `DEL`)
// ============================================================================

/// Default TTL for AWS Firehose request deduplication (1 hour).
pub const DEFAULT_FIREHOSE_DEDUP_TTL: Duration = Duration::from_secs(3600);
/// Default TTL for GCP Pub/Sub message deduplication (1 hour).
pub const DEFAULT_PUBSUB_DEDUP_TTL: Duration = Duration::from_secs(3600);
/// Default TTL for Product Analytics batch deduplication (10 minutes,
/// matching Node's `DEFAULT_PRODUCT_ANALYTICS_BATCH_CLAIM_TTL_SECONDS`).
pub const DEFAULT_PRODUCT_ANALYTICS_DEDUP_TTL: Duration = Duration::from_secs(600);

/// Key prefix for Firehose deduplication keys in Valkey.
pub const FIREHOSE_DEDUP_KEY_PREFIX: &str = "firehose:dedup:";
/// Key prefix for GCP Pub/Sub deduplication keys in Valkey.
pub const PUBSUB_DEDUP_KEY_PREFIX: &str = "pubsub:dedup:";
/// Key prefix for Product Analytics batch claims in Valkey (matches Node's
/// `BATCH_CLAIM_KEY_PREFIX` in `ProductAnalyticsEventIngestService.ts`).
pub const PRODUCT_ANALYTICS_BATCH_KEY_PREFIX: &str = "product-analytics:batch:";

/// Deduplication feed namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DedupNamespace {
    /// AWS Firehose `X-Amz-Firehose-Request-Id`.
    Firehose,
    /// GCP Pub/Sub `messageId`.
    PubSub,
    /// Product Analytics `batchId`.
    ProductAnalytics,
}

impl DedupNamespace {
    /// Valkey key prefix for this namespace.
    pub fn key_prefix(self) -> &'static str {
        match self {
            Self::Firehose => FIREHOSE_DEDUP_KEY_PREFIX,
            Self::PubSub => PUBSUB_DEDUP_KEY_PREFIX,
            Self::ProductAnalytics => PRODUCT_ANALYTICS_BATCH_KEY_PREFIX,
        }
    }

    /// Default deduplication window TTL for this namespace.
    pub fn default_ttl(self) -> Duration {
        match self {
            Self::Firehose => DEFAULT_FIREHOSE_DEDUP_TTL,
            Self::PubSub => DEFAULT_PUBSUB_DEDUP_TTL,
            Self::ProductAnalytics => DEFAULT_PRODUCT_ANALYTICS_DEDUP_TTL,
        }
    }
}

/// Outcome of attempting to claim a deduplication key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DedupClaimOutcome {
    /// Key was absent and is now claimed for the deduplication window.
    Claimed,
    /// Key was already claimed within the deduplication window.
    Duplicate,
    /// Backing store was unavailable (caller chooses fail-open or 503).
    Unavailable,
}

/// Async distributed deduplication store used by secondary ingest routes.
#[async_trait]
pub trait DedupStore: Send + Sync + fmt::Debug {
    /// Atomically claims `key` within `namespace` for `ttl`.
    async fn claim(&self, namespace: DedupNamespace, key: &str, ttl: Duration)
        -> DedupClaimOutcome;

    /// Releases a previously claimed key (for example, when downstream write fails).
    async fn release(&self, namespace: DedupNamespace, key: &str);
}

/// Valkey-backed [`DedupStore`] using atomic `SET key "1" EX <ttl> NX` and `DEL key`.
#[derive(Clone)]
pub struct ValkeyDedupStore {
    client: Client,
    key_prefix_override: Option<String>,
}

impl fmt::Debug for ValkeyDedupStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ValkeyDedupStore")
            .field("connected", &self.client.is_connected())
            .field("key_prefix_override", &self.key_prefix_override)
            .finish()
    }
}

impl ValkeyDedupStore {
    /// Creates a Valkey deduplication store using `client`.
    pub fn new(client: Client) -> Self {
        Self {
            client,
            key_prefix_override: None,
        }
    }

    /// Creates a Valkey deduplication store that prepends `prefix` to every key
    /// (useful for isolating test keys on a shared Valkey DB).
    pub fn with_key_prefix(client: Client, prefix: impl Into<String>) -> Self {
        Self {
            client,
            key_prefix_override: Some(prefix.into()),
        }
    }

    /// Computes the exact Valkey key written for `(namespace, key)`.
    pub fn full_key(&self, namespace: DedupNamespace, key: &str) -> String {
        match &self.key_prefix_override {
            Some(prefix) => format!("{prefix}{}{key}", namespace.key_prefix()),
            None => format!("{}{key}", namespace.key_prefix()),
        }
    }
}

#[async_trait]
impl DedupStore for ValkeyDedupStore {
    async fn claim(
        &self,
        namespace: DedupNamespace,
        key: &str,
        ttl: Duration,
    ) -> DedupClaimOutcome {
        if !self.client.is_connected() {
            return DedupClaimOutcome::Unavailable;
        }
        let full_key = self.full_key(namespace, key);
        let ttl_secs = i64::try_from(ttl.as_secs().max(1)).unwrap_or(i64::MAX);
        match self
            .client
            .set::<Option<String>, _, _>(
                &full_key,
                "1",
                Some(Expiration::EX(ttl_secs)),
                Some(SetOptions::NX),
                false,
            )
            .await
        {
            Ok(Some(_)) => DedupClaimOutcome::Claimed,
            Ok(None) => DedupClaimOutcome::Duplicate,
            Err(err) => {
                tracing::warn!(
                    key = %full_key,
                    error = %err,
                    "ValkeyDedupStore claim failed"
                );
                DedupClaimOutcome::Unavailable
            }
        }
    }

    async fn release(&self, namespace: DedupNamespace, key: &str) {
        if !self.client.is_connected() {
            return;
        }
        let full_key = self.full_key(namespace, key);
        if let Err(err) = self.client.del::<i64, _>(&full_key).await {
            tracing::warn!(
                key = %full_key,
                error = %err,
                "ValkeyDedupStore release failed"
            );
        }
    }
}

// ============================================================================
// 2. Product Analytics Application Store (PG `Project` + `RumApplication`)
// ============================================================================

/// Outcome of resolving a Product Analytics application's gate policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnalyticsAppResolution {
    /// Application exists, project allows replay, replay & product analytics are enabled.
    Allowed(ProductAnalyticsAppPolicy),
    /// Stopped / disabled for this project or application (`204 No Content` with reason header).
    Disabled(&'static str),
    /// Policy store unavailable (`503 Service Unavailable`).
    Unavailable(String),
}

/// Async store resolving Product Analytics gate policies for `/session-replay/v1/events`.
#[async_trait]
pub trait AnalyticsAppStore: Send + Sync + fmt::Debug {
    /// Resolves the Product Analytics policy for `(project_id, app_identifier)`.
    async fn resolve(&self, project_id: &str, app_identifier: &str) -> AnalyticsAppResolution;
}

/// Production PostgreSQL + Valkey [`AnalyticsAppStore`] backed by [`SessionReplayGate`]
/// and [`PgSessionReplayPolicySource`] (reading `"Project"."isSessionReplayAllowed"`,
/// `"RumApplication"`, and the Valkey kill key `replay:gate:off:<projectId>`).
#[derive(Debug)]
pub struct PgAnalyticsAppStore {
    gate: SessionReplayGate,
}

impl PgAnalyticsAppStore {
    /// Creates a new PostgreSQL + optional Valkey Product Analytics application store.
    pub fn new(pool: PgPool, valkey: Option<Client>, clock: Arc<dyn CacheClock>) -> Self {
        let source: Arc<dyn SessionReplayPolicySource> =
            Arc::new(PgSessionReplayPolicySource::new(pool));
        let replay_valkey: Option<Arc<dyn ReplayValkey>> =
            valkey.map(|c| Arc::new(ValkeyReplay::new(c)) as Arc<dyn ReplayValkey>);
        Self {
            gate: SessionReplayGate::new(source, replay_valkey, clock),
        }
    }

    /// Creates a PostgreSQL Product Analytics store using [`SystemClock`].
    pub fn from_pool(pool: PgPool, valkey: Option<Client>) -> Self {
        Self::new(pool, valkey, Arc::new(SystemClock))
    }

    /// Creates a store wrapping an explicit [`SessionReplayGate`] (for custom sources/clocks).
    pub fn from_gate(gate: SessionReplayGate) -> Self {
        Self { gate }
    }
}

#[async_trait]
impl AnalyticsAppStore for PgAnalyticsAppStore {
    async fn resolve(&self, project_id: &str, app_identifier: &str) -> AnalyticsAppResolution {
        match self.gate.resolve_policy(project_id, app_identifier).await {
            Ok(resolution) => match resolution.policy {
                Some(policy) => {
                    if !policy.is_product_analytics_enabled {
                        return AnalyticsAppResolution::Disabled("product-analytics-not-enabled");
                    }
                    AnalyticsAppResolution::Allowed(ProductAnalyticsAppPolicy {
                        project_id: policy.project_id.clone(),
                        app_identifier: app_identifier.trim().to_string(),
                        enabled: true,
                        require_consent: policy.consent_mode == "RequireExplicit",
                        allowed_origins: policy.allowed_origins.clone(),
                    })
                }
                None => {
                    let reason = resolution
                        .refusal
                        .map(SessionReplayPolicyRefusal::as_str)
                        .unwrap_or("disabled");
                    AnalyticsAppResolution::Disabled(reason)
                }
            },
            Err(err) => {
                tracing::warn!(
                    project_id,
                    app_identifier,
                    error = %err,
                    "PgAnalyticsAppStore policy lookup failed"
                );
                AnalyticsAppResolution::Unavailable(err.to_string())
            }
        }
    }
}

// ============================================================================
// 3. Secondary Specialized Feeds Store (PG Persistence for All 6 Feeds)
// ============================================================================

/// Error returned by [`SecondaryFeedStore`] operations.
#[derive(Debug, Error)]
pub enum FeedStoreError {
    /// Underlying PostgreSQL failure.
    #[error("secondary feed database error: {0}")]
    Database(String),
    /// Invalid request data.
    #[error("invalid feed payload: {0}")]
    BadData(String),
}

impl From<sqlx::Error> for FeedStoreError {
    fn from(err: sqlx::Error) -> Self {
        Self::Database(err.to_string())
    }
}

/// Server response data produced by [`SecondaryFeedStore::record_opamp`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpAmpResponseData {
    /// Server capabilities bitmask (default `0x03` = `AcceptsStatus | OffersRemoteConfig`).
    pub capabilities: u64,
    /// Optional resolved collector configuration YAML for the host.
    pub remote_config_yaml: Option<String>,
    /// Optional resolved collector configuration hash for the host.
    pub remote_config_hash: Option<String>,
    /// Resolved or newly created `"Host"._id`.
    pub host_id: Option<String>,
}

/// Async persistence backend for specialized telemetry feeds in `secondary.rs`.
#[async_trait]
pub trait SecondaryFeedStore: Send + Sync + fmt::Debug {
    /// Persists validated OpenLineage run events (`DataPipeline`, `DataPipelineRun`, `DataAssetLineage`).
    async fn record_openlineage(
        &self,
        project_id: &str,
        events: &[Value],
    ) -> Result<usize, FeedStoreError>;

    /// Persists dbt `manifest.json` and/or `run_results.json` artifacts and returns the response summary.
    async fn record_dbt_artifacts(
        &self,
        project_id: &str,
        project_name: Option<&str>,
        manifest: Option<&Map<String, Value>>,
        run_results: Option<&Map<String, Value>>,
    ) -> Result<Value, FeedStoreError>;

    /// Persists a Fivetran sync webhook delivery (`DataPipeline` + `DataPipelineRun`).
    async fn record_fivetran_webhook(
        &self,
        project_id: &str,
        payload: &Value,
    ) -> Result<(), FeedStoreError>;

    /// Persists an Airbyte sync webhook delivery (`DataPipeline` + `DataPipelineRun`).
    async fn record_airbyte_webhook(
        &self,
        project_id: &str,
        payload: &Value,
    ) -> Result<(), FeedStoreError>;

    /// Handles an OpAMP `AgentToServer` exchange, updating `"Host"` collector state and
    /// resolving any applicable `"HostCollectorConfig"`.
    async fn record_opamp(
        &self,
        project_id: &str,
        raw_message: &[u8],
        instance_uid: &[u8],
        sequence_num: u64,
    ) -> Result<OpAmpResponseData, FeedStoreError>;

    /// Exchanges Android agent log session status reports and returns open / recently-cancelled
    /// sessions for `host_name` from `"Host"` and `"HostLogSession"`.
    async fn exchange_android_log_sessions(
        &self,
        project_id: &str,
        host_name: &str,
        body: &Value,
    ) -> Result<Value, FeedStoreError>;
}

/// Maximum dataset labels retained on a `DataPipeline` or `DataPipelineRun` (`MAX_DATASETS_KEPT`).
const MAX_DATASETS_KEPT: usize = 50;
/// Maximum error message length stored on pipeline runs (`MAX_ERROR_LENGTH`).
const MAX_ERROR_LENGTH: usize = 2000;
/// Maximum sessions returned to an Android device in one exchange (`MAX_SESSIONS_FOR_DEVICE`).
const MAX_SESSIONS_FOR_DEVICE: i64 = 10;
/// Minutes a cancelled session is still announced to the Android device (`HOST_LOG_SESSION_CANCEL_NOTICE_MINUTES`).
const CANCEL_NOTICE_MINUTES: i64 = 60;
/// Default log session duration in minutes.
const DEFAULT_LOG_SESSION_DURATION_MINUTES: i32 = 30;
/// Stale grace window after a requested session expires or an active session ends (15 minutes).
const STALE_SESSION_GRACE_MINUTES: i64 = 15;

/// Production PostgreSQL implementation of [`SecondaryFeedStore`].
#[derive(Debug, Clone)]
pub struct PgSecondaryFeedStore {
    pool: PgPool,
}

impl PgSecondaryFeedStore {
    /// Creates a new PostgreSQL secondary feed store.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Returns a reference to the PostgreSQL pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    async fn upsert_pipeline(
        &self,
        project_id: &str,
        job_namespace: &str,
        job_name: &str,
        inputs: &[String],
        outputs: &[String],
        at: DateTime<Utc>,
    ) -> Result<Uuid, sqlx::Error> {
        let pipeline_key = truncate_chars(&format!("{job_namespace}/{job_name}"), 500);
        let ns_trimmed = truncate_chars(job_namespace, 500);
        let name_trimmed = truncate_chars(job_name, 500);

        let existing = sqlx::query(
            r#"SELECT "_id" AS id, "inputs" AS inputs, "outputs" AS outputs
               FROM "DataPipeline"
               WHERE "projectId" = $1::uuid
                 AND "pipelineKey" = $2
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(&pipeline_key)
        .fetch_optional(&self.pool)
        .await?;

        if let Some(row) = existing {
            let id: Uuid = row.try_get("id")?;
            let existing_inputs: Option<Value> = row.try_get("inputs")?;
            let existing_outputs: Option<Value> = row.try_get("outputs")?;
            let merged_inputs = merge_dataset_labels(existing_inputs.as_ref(), inputs);
            let merged_outputs = merge_dataset_labels(existing_outputs.as_ref(), outputs);
            sqlx::query(
                r#"UPDATE "DataPipeline"
                   SET "inputs" = $2,
                       "outputs" = $3,
                       "updatedAt" = now(),
                       "version" = "version" + 1
                   WHERE "_id" = $1"#,
            )
            .bind(id)
            .bind(Value::Array(
                merged_inputs.into_iter().map(Value::String).collect(),
            ))
            .bind(Value::Array(
                merged_outputs.into_iter().map(Value::String).collect(),
            ))
            .execute(&self.pool)
            .await?;
            return Ok(id);
        }

        let new_id = Uuid::new_v4();
        let merged_inputs = merge_dataset_labels(None, inputs);
        let merged_outputs = merge_dataset_labels(None, outputs);
        sqlx::query(
            r#"INSERT INTO "DataPipeline"
                 ("_id", "projectId", "jobNamespace", "jobName", "pipelineKey", "inputs", "outputs", "runCount", "firstSeenAt", "version", "createdByActorType")
               VALUES ($1, $2::uuid, $3, $4, $5, $6, $7, 0, $8, 1, 'System')"#,
        )
        .bind(new_id)
        .bind(project_id)
        .bind(&ns_trimmed)
        .bind(&name_trimmed)
        .bind(&pipeline_key)
        .bind(Value::Array(
            merged_inputs.into_iter().map(Value::String).collect(),
        ))
        .bind(Value::Array(
            merged_outputs.into_iter().map(Value::String).collect(),
        ))
        .bind(at)
        .execute(&self.pool)
        .await?;
        Ok(new_id)
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_pipeline_run(
        &self,
        project_id: &str,
        pipeline_id: Uuid,
        run_id: &str,
        event_state: &str,
        event_time: DateTime<Utc>,
        error_message: Option<&str>,
        inputs: &[String],
        outputs: &[String],
        output_asset_ids: &[Uuid],
    ) -> Result<(), sqlx::Error> {
        let run_id_trimmed = truncate_chars(run_id, 100);
        let state_upper = truncate_chars(&event_state.trim().to_ascii_uppercase(), 100);
        let is_final = is_final_run_state(&state_upper);
        let is_failed = is_failed_run_state(&state_upper);

        let existing = sqlx::query(
            r#"SELECT "_id" AS id,
                      "state" AS state,
                      "startedAt" AS started_at,
                      "endedAt" AS ended_at,
                      "inputs" AS inputs,
                      "outputs" AS outputs,
                      "outputDataAssetIds" AS output_asset_ids
               FROM "DataPipelineRun"
               WHERE "dataPipelineId" = $1
                 AND "runId" = $2
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(pipeline_id)
        .bind(&run_id_trimmed)
        .fetch_optional(&self.pool)
        .await?;

        let prev_state = existing
            .as_ref()
            .and_then(|r| r.try_get::<String, _>("state").ok());
        let was_final = prev_state.as_deref().is_some_and(is_final_run_state);
        // A late RUNNING/START event never reopens a run that already ended.
        let final_state = if was_final && !is_final {
            prev_state.unwrap_or_else(|| state_upper.clone())
        } else {
            state_upper.clone()
        };

        let existing_started: Option<DateTime<Utc>> = existing
            .as_ref()
            .and_then(|r| r.try_get("started_at").ok().flatten());
        let started_at = match existing_started {
            Some(prev) if prev < event_time => prev,
            _ => event_time,
        };
        let existing_ended: Option<DateTime<Utc>> = existing
            .as_ref()
            .and_then(|r| r.try_get("ended_at").ok().flatten());
        let ended_at = if is_final {
            Some(event_time)
        } else {
            existing_ended
        };
        let duration_secs: Option<i32> = ended_at.map(|end| {
            let secs = (end - started_at).num_seconds().max(0);
            i32::try_from(secs).unwrap_or(i32::MAX)
        });
        let stored_error: Option<String> = if is_failed || state_upper == "RESCHEDULED" {
            error_message
                .map(|e| truncate_chars(e.trim(), MAX_ERROR_LENGTH))
                .filter(|e| !e.is_empty())
        } else {
            None
        };

        let existing_inputs: Option<Value> = existing
            .as_ref()
            .and_then(|r| r.try_get("inputs").ok().flatten());
        let existing_outputs: Option<Value> = existing
            .as_ref()
            .and_then(|r| r.try_get("outputs").ok().flatten());
        let existing_output_ids: Option<Value> = existing
            .as_ref()
            .and_then(|r| r.try_get("output_asset_ids").ok().flatten());

        let merged_inputs = merge_dataset_labels(existing_inputs.as_ref(), inputs);
        let merged_outputs = merge_dataset_labels(existing_outputs.as_ref(), outputs);
        let output_id_strings: Vec<String> = output_asset_ids.iter().map(Uuid::to_string).collect();
        let merged_output_ids =
            merge_dataset_labels(existing_output_ids.as_ref(), &output_id_strings);

        let is_new_run = existing.is_none();

        if let Some(row) = existing {
            let existing_id: Uuid = row.try_get("id")?;
            sqlx::query(
                r#"UPDATE "DataPipelineRun"
                   SET "state" = $2,
                       "startedAt" = $3,
                       "endedAt" = $4,
                       "durationInSeconds" = $5,
                       "errorMessage" = COALESCE($6, "errorMessage"),
                       "inputs" = $7,
                       "outputs" = $8,
                       "outputDataAssetIds" = $9,
                       "updatedAt" = now(),
                       "version" = "version" + 1
                   WHERE "_id" = $1"#,
            )
            .bind(existing_id)
            .bind(&final_state)
            .bind(started_at)
            .bind(ended_at)
            .bind(duration_secs)
            .bind(&stored_error)
            .bind(Value::Array(
                merged_inputs.into_iter().map(Value::String).collect(),
            ))
            .bind(Value::Array(
                merged_outputs.into_iter().map(Value::String).collect(),
            ))
            .bind(Value::Array(
                merged_output_ids.into_iter().map(Value::String).collect(),
            ))
            .execute(&self.pool)
            .await?;
        } else {
            let new_run_id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "DataPipelineRun"
                     ("_id", "projectId", "dataPipelineId", "runId", "state", "startedAt", "endedAt", "durationInSeconds", "errorMessage", "inputs", "outputs", "outputDataAssetIds", "version", "createdByActorType")
                   VALUES ($1, $2::uuid, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, 1, 'System')"#,
            )
            .bind(new_run_id)
            .bind(project_id)
            .bind(pipeline_id)
            .bind(&run_id_trimmed)
            .bind(&final_state)
            .bind(started_at)
            .bind(ended_at)
            .bind(duration_secs)
            .bind(&stored_error)
            .bind(Value::Array(
                merged_inputs.into_iter().map(Value::String).collect(),
            ))
            .bind(Value::Array(
                merged_outputs.into_iter().map(Value::String).collect(),
            ))
            .bind(Value::Array(
                merged_output_ids.into_iter().map(Value::String).collect(),
            ))
            .execute(&self.pool)
            .await?;
        }

        // Update pipeline's latest run summary and runCount.
        let run_count_delta: i32 = if is_new_run { 1 } else { 0 };
        let last_success_at: Option<DateTime<Utc>> =
            if is_final && !was_final && state_upper == "COMPLETE" {
                Some(event_time)
            } else {
                None
            };
        let last_failure_at: Option<DateTime<Utc>> = if is_final && !was_final && is_failed {
            Some(event_time)
        } else {
            None
        };
        let last_err = if last_failure_at.is_some() {
            stored_error.clone()
        } else {
            None
        };

        sqlx::query(
            r#"UPDATE "DataPipeline"
               SET "runCount" = COALESCE("runCount", 0) + $2,
                   "lastRunId" = CASE
                       WHEN "lastRunStartedAt" IS NULL OR "lastRunId" = $3 OR $5 >= "lastRunStartedAt"
                       THEN $3 ELSE "lastRunId" END,
                   "lastRunState" = CASE
                       WHEN "lastRunStartedAt" IS NULL OR "lastRunId" = $3 OR $5 >= "lastRunStartedAt"
                       THEN $4 ELSE "lastRunState" END,
                   "lastRunStartedAt" = CASE
                       WHEN "lastRunStartedAt" IS NULL OR "lastRunId" = $3 OR $5 >= "lastRunStartedAt"
                       THEN $5 ELSE "lastRunStartedAt" END,
                   "lastRunEndedAt" = CASE
                       WHEN "lastRunStartedAt" IS NULL OR "lastRunId" = $3 OR $5 >= "lastRunStartedAt"
                       THEN $6 ELSE "lastRunEndedAt" END,
                   "lastRunDurationInSeconds" = CASE
                       WHEN "lastRunStartedAt" IS NULL OR "lastRunId" = $3 OR $5 >= "lastRunStartedAt"
                       THEN $7 ELSE "lastRunDurationInSeconds" END,
                   "lastSuccessAt" = COALESCE($8, "lastSuccessAt"),
                   "lastFailureAt" = COALESCE($9, "lastFailureAt"),
                   "lastErrorMessage" = COALESCE($10, "lastErrorMessage"),
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "_id" = $1"#,
        )
        .bind(pipeline_id)
        .bind(run_count_delta)
        .bind(&run_id_trimmed)
        .bind(&final_state)
        .bind(started_at)
        .bind(ended_at)
        .bind(duration_secs)
        .bind(last_success_at)
        .bind(last_failure_at)
        .bind(&last_err)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    /// Loads `(lower_name_key -> asset_id)` for watched `"DataAsset"` rows in a project so
    /// OpenLineage datasets and dbt models/sources can link lineage edges.
    async fn load_project_data_assets(
        &self,
        project_id: &str,
    ) -> Result<HashMap<String, Uuid>, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "_id" AS id, "name" AS name, "schemaName" AS schema_name, "assetKey" AS asset_key
               FROM "DataAsset"
               WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL
               LIMIT 50000"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;

        let mut index = HashMap::new();
        for row in rows {
            let id: Uuid = row.try_get("id")?;
            let name: String = row.try_get("name")?;
            let schema_name: Option<String> = row.try_get("schema_name")?;
            let asset_key: Option<String> = row.try_get("asset_key")?;
            if let Some(key) = asset_key
                .as_deref()
                .map(str::trim)
                .filter(|k| !k.is_empty())
            {
                index.insert(key.to_ascii_lowercase(), id);
            }
            let name_l = name.trim().to_ascii_lowercase();
            if !name_l.is_empty() {
                index.entry(name_l.clone()).or_insert(id);
                if let Some(s) = schema_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let s_l = s.to_ascii_lowercase();
                    index.insert(format!("{s_l}.{name_l}"), id);
                }
            }
        }
        Ok(index)
    }

    async fn upsert_lineage_edge(
        &self,
        project_id: &str,
        pipeline_id: Uuid,
        upstream_asset_id: Option<Uuid>,
        downstream_asset_id: Uuid,
        at: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let upstream_part = upstream_asset_id
            .map(|u| u.to_string())
            .unwrap_or_else(|| "writes".to_string());
        let edge_key = truncate_chars(
            &format!("{upstream_part}:{downstream_asset_id}:{pipeline_id}"),
            500,
        );

        let updated = sqlx::query(
            r#"UPDATE "DataAssetLineage"
               SET "lastSeenAt" = GREATEST("lastSeenAt", $3),
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "projectId" = $1::uuid
                 AND "edgeKey" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&edge_key)
        .bind(at)
        .execute(&self.pool)
        .await?;

        if updated.rows_affected() > 0 {
            return Ok(());
        }

        let new_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DataAssetLineage"
                 ("_id", "projectId", "upstreamDataAssetId", "downstreamDataAssetId", "dataPipelineId", "source", "edgeKey", "firstSeenAt", "lastSeenAt", "version", "createdByActorType")
               VALUES ($1, $2::uuid, $3, $4, $5, 'Pipeline', $6, $7, $7, 1, 'System')"#,
        )
        .bind(new_id)
        .bind(project_id)
        .bind(upstream_asset_id)
        .bind(downstream_asset_id)
        .bind(pipeline_id)
        .bind(&edge_key)
        .bind(at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn find_or_create_host_for_opamp(
        &self,
        project_id: &str,
        instance_uid_text: &str,
        details: &ParsedOpAmpDetails,
        now: DateTime<Utc>,
    ) -> Result<(Uuid, Option<Uuid>, Option<String>), sqlx::Error> {
        // 1. Try existing host by collectorInstanceUid.
        if let Some(row) = sqlx::query(
            r#"SELECT "_id" AS id, "collectorConfigId" AS config_id, "osType" AS os_type
               FROM "Host"
               WHERE "projectId" = $1::uuid
                 AND "collectorInstanceUid" = $2
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(instance_uid_text)
        .fetch_optional(&self.pool)
        .await?
        {
            return Ok((
                row.try_get("id")?,
                row.try_get("config_id")?,
                row.try_get("os_type")?,
            ));
        }

        // 2. Try existing host by hostIdentifier (case-insensitive).
        let identifier = details
            .host_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(instance_uid_text);
        let identifier_short = truncate_chars(identifier, 100);

        if let Some(row) = sqlx::query(
            r#"SELECT "_id" AS id, "collectorConfigId" AS config_id, "osType" AS os_type
               FROM "Host"
               WHERE "projectId" = $1::uuid
                 AND LOWER("hostIdentifier") = LOWER($2)
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(&identifier_short)
        .fetch_optional(&self.pool)
        .await?
        {
            return Ok((
                row.try_get("id")?,
                row.try_get("config_id")?,
                row.try_get("os_type")?,
            ));
        }

        // 3. Create new Host row (matching HostCollectorAgent auto-registration on first poll).
        let new_id = Uuid::new_v4();
        let slug = Slug::get_slug(&identifier_short, Some(100));
        let os_clean = details.os_type.as_deref().map(|s| truncate_chars(s, 100));
        let arch_clean = details.host_arch.as_deref().map(|s| truncate_chars(s, 100));
        let ver_clean = details
            .agent_version
            .as_deref()
            .map(|s| truncate_chars(s, 100));

        sqlx::query(
            r#"INSERT INTO "Host"
                 ("_id", "projectId", "name", "slug", "hostIdentifier", "otelCollectorStatus", "lastSeenAt", "osType", "hostArch", "agentVersion", "collectorInstanceUid", "collectorRegisteredAt", "collectorLastContactAt", "version", "createdByActorType")
               VALUES ($1, $2::uuid, $3, $4, $3, 'connected', $5, $6, $7, $8, $9, $5, $5, 1, 'System')"#,
        )
        .bind(new_id)
        .bind(project_id)
        .bind(&identifier_short)
        .bind(&slug)
        .bind(now)
        .bind(&os_clean)
        .bind(&arch_clean)
        .bind(&ver_clean)
        .bind(truncate_chars(instance_uid_text, 100))
        .execute(&self.pool)
        .await?;

        Ok((new_id, None, os_clean))
    }
}

#[async_trait]
impl SecondaryFeedStore for PgSecondaryFeedStore {
    async fn record_openlineage(
        &self,
        project_id: &str,
        events: &[Value],
    ) -> Result<usize, FeedStoreError> {
        let now = Utc::now();
        let assets = self.load_project_data_assets(project_id).await?;
        let mut accepted = 0usize;

        for ev in events {
            let Some(job) = ev.get("job").and_then(Value::as_object) else {
                continue;
            };
            let Some(job_namespace) = job
                .get("namespace")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(job_name) = job
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };

            let event_time = ev
                .get("eventTime")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc))
                .unwrap_or(now);

            let input_datasets = extract_openlineage_datasets(ev.get("inputs"));
            let output_datasets = extract_openlineage_datasets(ev.get("outputs"));
            let input_labels: Vec<String> = input_datasets
                .iter()
                .map(|(ns, name)| format!("{ns}/{name}"))
                .collect();
            let output_labels: Vec<String> = output_datasets
                .iter()
                .map(|(ns, name)| format!("{ns}/{name}"))
                .collect();

            let pipeline_id = self
                .upsert_pipeline(
                    project_id,
                    job_namespace,
                    job_name,
                    &input_labels,
                    &output_labels,
                    event_time,
                )
                .await?;

            let input_asset_ids: Vec<Uuid> = input_datasets
                .iter()
                .filter_map(|(_, name)| match_asset_name(name, &assets))
                .collect();
            let output_asset_ids: Vec<Uuid> = output_datasets
                .iter()
                .filter_map(|(_, name)| match_asset_name(name, &assets))
                .collect();

            if let Some(run_id) = ev
                .get("run")
                .and_then(|r| r.get("runId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let event_type = ev
                    .get("eventType")
                    .and_then(Value::as_str)
                    .unwrap_or("OTHER");
                let error_message = ev
                    .get("run")
                    .and_then(|r| r.get("facets"))
                    .and_then(|f| f.get("errorMessage"))
                    .and_then(|em| em.get("message"))
                    .and_then(Value::as_str);

                self.record_pipeline_run(
                    project_id,
                    pipeline_id,
                    run_id,
                    event_type,
                    event_time,
                    error_message,
                    &input_labels,
                    &output_labels,
                    &output_asset_ids,
                )
                .await?;
            }

            // Upsert DataAssetLineage edges for matched watched tables.
            for &out_id in &output_asset_ids {
                self.upsert_lineage_edge(project_id, pipeline_id, None, out_id, event_time)
                    .await?;
                for &in_id in &input_asset_ids {
                    if in_id != out_id {
                        self.upsert_lineage_edge(
                            project_id,
                            pipeline_id,
                            Some(in_id),
                            out_id,
                            event_time,
                        )
                        .await?;
                    }
                }
            }

            accepted += 1;
        }

        Ok(accepted)
    }

    async fn record_dbt_artifacts(
        &self,
        project_id: &str,
        project_name: Option<&str>,
        manifest: Option<&Map<String, Value>>,
        run_results: Option<&Map<String, Value>>,
    ) -> Result<Value, FeedStoreError> {
        let now = Utc::now();
        let resolved_project_name = manifest
            .and_then(|m| m.get("metadata"))
            .and_then(|md| md.get("project_name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| project_name.map(str::trim).filter(|s| !s.is_empty()));

        // `DbtIngest.ingest`: an upload names its project, by its manifest or by itself.
        let Some(pipeline_name) = resolved_project_name else {
            return Err(FeedStoreError::BadData(
                "Name the dbt project: send its manifest, or the project's name.".to_string(),
            ));
        };
        // `readDbtManifest`'s tables (models, seeds, snapshots and sources) and tests, by
        // their unique ids, of the first `MAX_DBT_NODES` nodes.
        let (dbt_tables, dbt_tests) = manifest.map(read_dbt_tables_and_tests).unwrap_or_default();
        let results_arr = run_results
            .and_then(|r| r.get("results"))
            .and_then(Value::as_array);
        let mut run_state: Option<&str> = None;
        let pipeline_id = self
            .upsert_pipeline(project_id, "dbt", pipeline_name, &[], &[], now)
            .await?;

        // Persist invocation run if run_results carries metadata.invocation_id.
        if let Some(rr) = run_results {
            if let Some(invocation_id) = rr
                .get("metadata")
                .and_then(|m| m.get("invocation_id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let has_failure = results_arr.is_some_and(|list| {
                    list.iter().any(|item| {
                        item.get("status").and_then(Value::as_str).is_some_and(|s| {
                            s.eq_ignore_ascii_case("fail") || s.eq_ignore_ascii_case("error")
                        })
                    })
                });
                let state = if has_failure { "FAIL" } else { "COMPLETE" };
                run_state = Some(state);
                let generated_at = rr
                    .get("metadata")
                    .and_then(|m| m.get("generated_at"))
                    .and_then(Value::as_str)
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .map(|dt| dt.with_timezone(&Utc))
                    .unwrap_or(now);
                let elapsed_secs = rr
                    .get("elapsed_time")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v >= 0.0)
                    .map(|v| v.round() as i64)
                    .unwrap_or(0);
                let started_at = generated_at - ChronoDuration::seconds(elapsed_secs);

                // Record START then terminal state so durationInSeconds is computed cleanly.
                self.record_pipeline_run(
                    project_id,
                    pipeline_id,
                    invocation_id,
                    "START",
                    started_at,
                    None,
                    &[],
                    &[],
                    &[],
                )
                .await?;
                self.record_pipeline_run(
                    project_id,
                    pipeline_id,
                    invocation_id,
                    state,
                    generated_at,
                    None,
                    &[],
                    &[],
                    &[],
                )
                .await?;
            }
        }

        // Match manifest nodes/sources to watched DataAsset rows and write dbtNode + lineage.
        let mut matched_by_uid: HashMap<String, Uuid> = HashMap::new();
        if let Some(manifest_obj) = manifest {
            let assets = self.load_project_data_assets(project_id).await?;
            if !assets.is_empty() {
                let mut deps_by_uid: Vec<(String, Vec<String>)> = Vec::new();

                for section in ["nodes", "sources"] {
                    let Some(entries) = manifest_obj.get(section).and_then(Value::as_object) else {
                        continue;
                    };
                    for (uid, node) in entries {
                        if !dbt_tables.contains(uid.as_str()) {
                            continue;
                        }
                        let table_name = node
                            .get("alias")
                            .or_else(|| node.get("identifier"))
                            .or_else(|| node.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let schema = node.get("schema").and_then(Value::as_str).unwrap_or("");
                        let database = node.get("database").and_then(Value::as_str).unwrap_or("");
                        let qualified = match (database.is_empty(), schema.is_empty()) {
                            (false, false) => format!("{database}.{schema}.{table_name}"),
                            (true, false) => format!("{schema}.{table_name}"),
                            _ => table_name.to_string(),
                        };
                        if let Some(asset_id) = match_asset_name(&qualified, &assets) {
                            matched_by_uid.insert(uid.clone(), asset_id);
                            let dbt_node_json = json!({
                                "uniqueId": uid,
                                "resourceType": node.get("resource_type").and_then(Value::as_str).unwrap_or(section),
                                "projectName": pipeline_name,
                                "packageName": node.get("package_name").and_then(Value::as_str),
                                "path": node.get("original_file_path").and_then(Value::as_str),
                                "readAt": now.to_rfc3339_opts(SecondsFormat::Millis, true),
                            });
                            let _ = sqlx::query(
                                r#"UPDATE "DataAsset"
                                   SET "dbtNode" = $2, "updatedAt" = now(), "version" = "version" + 1
                                   WHERE "_id" = $1 AND "projectId" = $3::uuid"#,
                            )
                            .bind(asset_id)
                            .bind(dbt_node_json)
                            .bind(project_id)
                            .execute(&self.pool)
                            .await;

                            if section == "nodes" {
                                let deps: Vec<String> = node
                                    .get("depends_on")
                                    .and_then(|d| d.get("nodes"))
                                    .and_then(Value::as_array)
                                    .map(|arr| {
                                        arr.iter()
                                            .filter_map(Value::as_str)
                                            .map(ToString::to_string)
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                deps_by_uid.push((uid.clone(), deps));
                            }
                        }
                    }
                }

                for (uid, deps) in deps_by_uid {
                    let Some(&downstream_id) = matched_by_uid.get(&uid) else {
                        continue;
                    };
                    self.upsert_lineage_edge(project_id, pipeline_id, None, downstream_id, now)
                        .await?;
                    for dep_uid in deps {
                        if let Some(&upstream_id) = matched_by_uid.get(&dep_uid) {
                            if upstream_id != downstream_id {
                                self.upsert_lineage_edge(
                                    project_id,
                                    pipeline_id,
                                    Some(upstream_id),
                                    downstream_id,
                                    now,
                                )
                                .await?;
                            }
                        }
                    }
                }
            }
        }

        // `DbtIngestSummary`. A dbt test is not made a check here yet, so no test result is
        // recorded: `matchedTests` counts the tests on watched tables, `testResults` none.
        let matched_tests = dbt_tests
            .iter()
            .filter(|attached| {
                attached
                    .as_deref()
                    .is_some_and(|node| matched_by_uid.contains_key(node))
            })
            .count();
        Ok(json!({
            "projectName": pipeline_name,
            "tables": dbt_tables.len(),
            "matchedTables": matched_by_uid.len(),
            "tests": dbt_tests.len(),
            "matchedTests": matched_tests,
            "testResults": 0,
            "run": run_state,
        }))
    }

    async fn record_fivetran_webhook(
        &self,
        project_id: &str,
        payload: &Value,
    ) -> Result<(), FeedStoreError> {
        let now = Utc::now();
        let event = payload
            .get("event")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default();
        if event != "sync_start" && event != "sync_end" {
            // Non-sync events (e.g. webhook test ping, connector_created) are accepted no-ops.
            return Ok(());
        }

        let connector_id = read_json_text(
            payload
                .get("connector_id")
                .or_else(|| payload.get("connection_id")),
            200,
        );
        let connector_name = read_json_text(
            payload
                .get("connector_name")
                .or_else(|| payload.get("connection_name")),
            500,
        )
        .or_else(|| connector_id.clone());
        let destination_group_id = read_json_text(
            payload
                .get("destination_group_id")
                .or_else(|| payload.get("group_id")),
            200,
        );

        let (Some(connector_id), Some(connector_name), Some(group_id)) =
            (connector_id, connector_name, destination_group_id)
        else {
            return Ok(());
        };

        let at = payload
            .get("created")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or(now);

        let job_namespace = format!("fivetran://{group_id}");
        let pipeline_id = self
            .upsert_pipeline(project_id, &job_namespace, &connector_name, &[], &[], at)
            .await?;

        let raw_sync_id = read_json_text(payload.get("sync_id"), 200)
            .unwrap_or_else(|| format!("fivetran:{group_id}:{connector_id}:{}", at.timestamp()));
        let run_id = deterministic_run_id(&raw_sync_id);

        let data = payload.get("data");
        let (state, error_message) = if event == "sync_start" {
            ("START", None)
        } else {
            let status = data
                .and_then(|d| d.get("status"))
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_uppercase())
                .unwrap_or_default();
            let reason = data
                .and_then(|d| d.get("reason").or_else(|| d.get("message")))
                .and_then(Value::as_str);
            match status.as_str() {
                "SUCCESSFUL" => ("COMPLETE", None),
                "RESCHEDULED" => ("RESCHEDULED", reason),
                _ => ("FAIL", reason.or(Some("Fivetran sync failed"))),
            }
        };

        self.record_pipeline_run(
            project_id,
            pipeline_id,
            &run_id,
            state,
            at,
            error_message,
            &[],
            &[],
            &[],
        )
        .await?;
        Ok(())
    }

    async fn record_airbyte_webhook(
        &self,
        project_id: &str,
        payload: &Value,
    ) -> Result<(), FeedStoreError> {
        let now = Utc::now();
        let data = payload.get("data").unwrap_or(payload);
        let workspace_id = read_json_text(
            data.get("workspace")
                .and_then(|w| w.get("id"))
                .or_else(|| data.get("workspaceId"))
                .or_else(|| data.get("workspace_id")),
            200,
        )
        .unwrap_or_else(|| "default".to_string());
        let connection_name = read_json_text(
            data.get("connection")
                .and_then(|c| c.get("name"))
                .or_else(|| data.get("connectionName"))
                .or_else(|| data.get("connection_name"))
                .or_else(|| data.get("connection").and_then(|c| c.get("id"))),
            500,
        );
        let Some(connection_name) = connection_name else {
            return Ok(());
        };

        let started_at = data
            .get("startedAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or(now);
        let finished_at = data
            .get("finishedAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or(now);

        let job_namespace = format!("airbyte://{workspace_id}");
        let pipeline_id = self
            .upsert_pipeline(
                project_id,
                &job_namespace,
                &connection_name,
                &[],
                &[],
                started_at,
            )
            .await?;

        let raw_job_id = read_json_text(data.get("jobId").or_else(|| data.get("job_id")), 200)
            .unwrap_or_else(|| {
                format!(
                    "airbyte:{workspace_id}:{connection_name}:{}",
                    finished_at.timestamp()
                )
            });
        let run_id = deterministic_run_id(&raw_job_id);
        let success = data
            .get("success")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| {
                !data.get("status").and_then(Value::as_str).is_some_and(|s| {
                    s.eq_ignore_ascii_case("failed") || s.eq_ignore_ascii_case("error")
                })
            });
        let error_message = data
            .get("errorMessage")
            .or_else(|| data.get("error_message"))
            .and_then(Value::as_str);

        self.record_pipeline_run(
            project_id,
            pipeline_id,
            &run_id,
            "START",
            started_at,
            None,
            &[],
            &[],
            &[],
        )
        .await?;
        self.record_pipeline_run(
            project_id,
            pipeline_id,
            &run_id,
            if success { "COMPLETE" } else { "FAIL" },
            finished_at,
            if success { None } else { error_message },
            &[],
            &[],
            &[],
        )
        .await?;
        Ok(())
    }

    async fn record_opamp(
        &self,
        project_id: &str,
        raw_message: &[u8],
        instance_uid: &[u8],
        _sequence_num: u64,
    ) -> Result<OpAmpResponseData, FeedStoreError> {
        let now = Utc::now();
        let instance_uid_text = format_opamp_instance_uid(instance_uid);
        let parsed = parse_opamp_agent_details(raw_message);

        let (host_id, pinned_config_id, host_os_type) = self
            .find_or_create_host_for_opamp(project_id, &instance_uid_text, &parsed, now)
            .await?;

        sqlx::query(
            r#"UPDATE "Host"
               SET "collectorInstanceUid" = $2,
                   "collectorLastContactAt" = $3,
                   "collectorRegisteredAt" = COALESCE("collectorRegisteredAt", $3),
                   "lastSeenAt" = $3,
                   "otelCollectorStatus" = 'connected',
                   "osType" = COALESCE($4, "osType"),
                   "hostArch" = COALESCE($5, "hostArch"),
                   "agentVersion" = COALESCE($6, "agentVersion"),
                   "isCollectorHealthy" = COALESCE($7, "isCollectorHealthy"),
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "_id" = $1"#,
        )
        .bind(host_id)
        .bind(truncate_chars(&instance_uid_text, 100))
        .bind(now)
        .bind(parsed.os_type.as_deref().map(|s| truncate_chars(s, 100)))
        .bind(parsed.host_arch.as_deref().map(|s| truncate_chars(s, 100)))
        .bind(
            parsed
                .agent_version
                .as_deref()
                .map(|s| truncate_chars(s, 100)),
        )
        .bind(parsed.healthy)
        .execute(&self.pool)
        .await?;

        // Resolve applicable HostCollectorConfig (pinned config first, else first matching OS config).
        let effective_os = parsed
            .os_type
            .as_deref()
            .or(host_os_type.as_deref())
            .unwrap_or("linux")
            .to_ascii_lowercase();

        let config_row = if let Some(cfg_id) = pinned_config_id {
            sqlx::query(
                r#"SELECT "configYaml" AS config_yaml, "configHash" AS config_hash
                   FROM "HostCollectorConfig"
                   WHERE "_id" = $1 AND "projectId" = $2::uuid AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(cfg_id)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await?
        } else {
            sqlx::query(
                r#"SELECT "configYaml" AS config_yaml, "configHash" AS config_hash
                   FROM "HostCollectorConfig"
                   WHERE "projectId" = $1::uuid
                     AND LOWER("osType") = $2
                     AND "deletedAt" IS NULL
                   ORDER BY "order" ASC NULLS LAST, "createdAt" ASC
                   LIMIT 1"#,
            )
            .bind(project_id)
            .bind(&effective_os)
            .fetch_optional(&self.pool)
            .await?
        };

        let (remote_config_yaml, remote_config_hash) = match config_row {
            Some(row) => {
                let yaml = row
                    .try_get::<Option<String>, _>("config_yaml")?
                    .filter(|s| !s.trim().is_empty());
                let hash = row
                    .try_get::<Option<String>, _>("config_hash")?
                    .filter(|s| !s.trim().is_empty());
                match yaml {
                    Some(y) => {
                        let resolved_hash = hash.unwrap_or_else(|| sha256_hex(y.as_bytes()));
                        (Some(y), Some(resolved_hash))
                    }
                    None => {
                        let (def_yaml, def_hash) = default_host_collector_config(
                            &effective_os,
                            parsed.has_journald.unwrap_or(false),
                            parsed.has_systemd.unwrap_or(false),
                        );
                        (Some(def_yaml), Some(def_hash))
                    }
                }
            }
            None => {
                // Wire `HostCollectorAgent.getDesiredConfig` defaults so fresh installs receive a
                // complete collector config even before any project `HostCollectorConfig` exists (#14469 #3).
                let (def_yaml, def_hash) = default_host_collector_config(
                    &effective_os,
                    parsed.has_journald.unwrap_or(false),
                    parsed.has_systemd.unwrap_or(false),
                );
                (Some(def_yaml), Some(def_hash))
            }
        };

        Ok(OpAmpResponseData {
            // AcceptsStatus (0x01) | OffersRemoteConfig (0x02) | OffersConnectionSettings (0x20)
            capabilities: 0x23,
            remote_config_yaml,
            remote_config_hash,
            host_id: Some(host_id.to_string()),
        })
    }

    async fn exchange_android_log_sessions(
        &self,
        project_id: &str,
        host_name: &str,
        body: &Value,
    ) -> Result<Value, FeedStoreError> {
        let now = Utc::now();
        let canonical_host = host_name.trim().to_ascii_lowercase();

        let host_id: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Host"
               WHERE "projectId" = $1::uuid
                 AND LOWER("hostIdentifier") = $2
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(&canonical_host)
        .fetch_optional(&self.pool)
        .await?;

        let Some(host_id) = host_id else {
            return Ok(json!({ "hostName": host_name, "sessions": [] }));
        };

        // 1. Apply incoming device reports (only for sessions belonging to this project + host).
        if let Some(reports) = body.get("reports").and_then(Value::as_array) {
            for report in reports {
                let Some(session_id_str) = report
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let Ok(session_uuid) = Uuid::parse_str(session_id_str) else {
                    continue;
                };
                let Some(reported_status) = report
                    .get("status")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let status_message = report
                    .get("statusMessage")
                    .or_else(|| report.get("message"))
                    .and_then(Value::as_str)
                    .map(|s| truncate_chars(s.trim(), 500));
                let reported_started_at = report
                    .get("startedAt")
                    .and_then(Value::as_str)
                    .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
                    .map(|dt| dt.with_timezone(&Utc));
                let reported_ends_at = report
                    .get("endsAt")
                    .and_then(Value::as_str)
                    .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
                    .map(|dt| dt.with_timezone(&Utc));

                let current = sqlx::query(
                    r#"SELECT "status" AS status, "durationMinutes" AS duration_minutes, "startedAt" AS started_at
                       FROM "HostLogSession"
                       WHERE "_id" = $1
                         AND "projectId" = $2::uuid
                         AND "hostId" = $3
                         AND "deletedAt" IS NULL
                       LIMIT 1"#,
                )
                .bind(session_uuid)
                .bind(project_id)
                .bind(host_id)
                .fetch_optional(&self.pool)
                .await?;

                let Some(row) = current else {
                    continue;
                };
                let cur_status: String = row.try_get("status")?;
                let duration_minutes: i32 = row.try_get("duration_minutes")?;
                let existing_started: Option<DateTime<Utc>> = row.try_get("started_at")?;

                if let Some(transition) = android_session_transition(
                    &cur_status,
                    reported_status,
                    duration_minutes,
                    existing_started,
                    reported_started_at,
                    reported_ends_at,
                    now,
                ) {
                    sqlx::query(
                        r#"UPDATE "HostLogSession"
                           SET "status" = $2,
                               "statusMessage" = COALESCE($3, "statusMessage"),
                               "startedAt" = COALESCE($4, "startedAt"),
                               "endsAt" = COALESCE($5, "endsAt"),
                               "endedAt" = COALESCE($6, "endedAt"),
                               "updatedAt" = now(),
                               "version" = "version" + 1
                           WHERE "_id" = $1"#,
                    )
                    .bind(session_uuid)
                    .bind(transition.next_status)
                    .bind(&status_message)
                    .bind(transition.started_at)
                    .bind(transition.ends_at)
                    .bind(transition.ended_at)
                    .execute(&self.pool)
                    .await?;
                }
            }
        }

        // 2. Settle stale active sessions using exact Node HostLogSessionStatus states:
        //    - Requested / AwaitingApproval past expiresAt + grace -> Expired
        //    - Starting / Collecting past endsAt (or expiresAt + durationMinutes) + grace -> Ended
        let stale_cutoff = now - ChronoDuration::minutes(STALE_SESSION_GRACE_MINUTES);
        sqlx::query(
            r#"UPDATE "HostLogSession"
               SET "status" = 'Expired',
                   "endedAt" = COALESCE("expiresAt", $2),
                   "statusMessage" = COALESCE("statusMessage", 'The request expired before the device allowed it.'),
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "hostId" = $1
                 AND "status" IN ('Requested', 'AwaitingApproval')
                 AND "expiresAt" IS NOT NULL
                 AND "expiresAt" < $3
                 AND "deletedAt" IS NULL"#,
        )
        .bind(host_id)
        .bind(now)
        .bind(stale_cutoff)
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r#"UPDATE "HostLogSession"
               SET "status" = 'Ended',
                   "endedAt" = COALESCE("endsAt", $2),
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "hostId" = $1
                 AND "status" IN ('Starting', 'Collecting')
                 AND COALESCE(
                     "endsAt",
                     "expiresAt" + make_interval(mins => GREATEST(COALESCE("durationMinutes", 15), 1))
                 ) < $3
                 AND "deletedAt" IS NULL"#,
        )
        .bind(host_id)
        .bind(now)
        .bind(stale_cutoff)
        .execute(&self.pool)
        .await?;

        // 3. Return active (Requested / AwaitingApproval / Starting / Collecting) and recently-cancelled sessions (<= 60 min).
        let cancel_since = now - ChronoDuration::minutes(CANCEL_NOTICE_MINUTES);
        let rows = sqlx::query(
            r#"SELECT s."_id"::text AS id,
                      s."status" AS status,
                      s."durationMinutes" AS duration_minutes,
                      s."minimumLevel" AS minimum_level,
                      s."createdAt" AS created_at,
                      s."expiresAt" AS expires_at,
                      s."startedAt" AS started_at,
                      s."endsAt" AS ends_at,
                      s."endedAt" AS ended_at,
                      s."note" AS note,
                      u."name" AS created_by_name
               FROM "HostLogSession" s
               LEFT JOIN "User" u ON u."_id" = s."createdByUserId" AND u."deletedAt" IS NULL
               WHERE s."projectId" = $1::uuid
                 AND s."hostId" = $2
                 AND s."deletedAt" IS NULL
                 AND (
                     s."status" IN ('Requested', 'AwaitingApproval', 'Starting', 'Collecting')
                     OR (s."status" = 'Cancelled' AND s."endedAt" IS NOT NULL AND s."endedAt" >= $3)
                 )
               ORDER BY s."createdAt" ASC
               LIMIT $4"#,
        )
        .bind(project_id)
        .bind(host_id)
        .bind(cancel_since)
        .bind(MAX_SESSIONS_FOR_DEVICE)
        .fetch_all(&self.pool)
        .await?;

        let mut sessions = Vec::with_capacity(rows.len());
        for row in rows {
            let id: String = row.try_get("id")?;
            let status: String = row.try_get("status")?;
            let duration: i32 = row
                .try_get::<Option<i32>, _>("duration_minutes")?
                .unwrap_or(DEFAULT_LOG_SESSION_DURATION_MINUTES);
            let min_level: String = row
                .try_get::<Option<String>, _>("minimum_level")?
                .unwrap_or_else(|| "info".to_string());
            let created_at: DateTime<Utc> = row.try_get("created_at")?;
            let expires_at: Option<DateTime<Utc>> = row.try_get("expires_at")?;
            let started_at: Option<DateTime<Utc>> = row.try_get("started_at")?;
            let ends_at: Option<DateTime<Utc>> = row.try_get("ends_at")?;
            let note: Option<String> = row.try_get("note")?;
            let created_by_name: Option<String> = row.try_get("created_by_name")?;

            let mut item = Map::new();
            item.insert("id".to_string(), Value::String(id));
            item.insert("status".to_string(), Value::String(status));
            item.insert("durationMinutes".to_string(), json!(duration));
            item.insert("minimumLevel".to_string(), Value::String(min_level));
            item.insert(
                "requestedAt".to_string(),
                Value::String(created_at.to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
            if let Some(name) = created_by_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                item.insert(
                    "requestedByName".to_string(),
                    Value::String(name.to_string()),
                );
            }
            if let Some(note_text) = note.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                item.insert("note".to_string(), Value::String(note_text.to_string()));
            }
            if let Some(exp) = expires_at {
                item.insert(
                    "expiresAt".to_string(),
                    Value::String(exp.to_rfc3339_opts(SecondsFormat::Millis, true)),
                );
            }
            if let Some(start) = started_at {
                item.insert(
                    "startedAt".to_string(),
                    Value::String(start.to_rfc3339_opts(SecondsFormat::Millis, true)),
                );
            }
            if let Some(end) = ends_at {
                item.insert(
                    "endsAt".to_string(),
                    Value::String(end.to_rfc3339_opts(SecondsFormat::Millis, true)),
                );
            }
            sessions.push(Value::Object(item));
        }

        Ok(json!({
            "hostName": host_name,
            "sessions": sessions,
        }))
    }
}

// ============================================================================
// Internal helpers
// ============================================================================

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

fn read_json_text(val: Option<&Value>, max_chars: usize) -> Option<String> {
    match val {
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(truncate_chars(trimmed, max_chars))
            }
        }
        Some(Value::Number(n)) => Some(truncate_chars(&n.to_string(), max_chars)),
        _ => None,
    }
}

fn is_final_run_state(state: &str) -> bool {
    matches!(state, "COMPLETE" | "FAIL" | "ABORT" | "RESCHEDULED")
}

fn is_failed_run_state(state: &str) -> bool {
    matches!(state, "FAIL" | "ABORT")
}

fn merge_dataset_labels(existing: Option<&Value>, incoming: &[String]) -> Vec<String> {
    let mut out: Vec<String> = existing
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    let mut seen: HashSet<String> = out.iter().cloned().collect();
    for label in incoming {
        if out.len() >= MAX_DATASETS_KEPT {
            break;
        }
        if seen.insert(label.clone()) {
            out.push(label.clone());
        }
    }
    out
}

fn extract_openlineage_datasets(value: Option<&Value>) -> Vec<(String, String)> {
    let Some(arr) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr.iter().take(MAX_DATASETS_KEPT) {
        let Some(ns) = item
            .get("namespace")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(name) = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        out.push((ns.to_string(), name.to_string()));
    }
    out
}

fn match_asset_name(dataset_name: &str, index: &HashMap<String, Uuid>) -> Option<Uuid> {
    let lowered = dataset_name.trim().to_ascii_lowercase();
    if let Some(&id) = index.get(&lowered) {
        return Some(id);
    }
    // Try stripping leading database qualifier (`db.schema.table` -> `schema.table` -> `table`).
    let parts: Vec<&str> = lowered.split('.').collect();
    if parts.len() >= 2 {
        let schema_table = format!("{}.{}", parts[parts.len() - 2], parts[parts.len() - 1]);
        if let Some(&id) = index.get(&schema_table) {
            return Some(id);
        }
    }
    parts.last().and_then(|table| index.get(*table).copied())
}

fn deterministic_run_id(raw: &str) -> String {
    if Uuid::parse_str(raw).is_ok() {
        return raw.to_ascii_lowercase();
    }
    let hex = sha256_hex(raw.as_bytes());
    let variant_nibble = u8::from_str_radix(&hex[16..17], 16).unwrap_or(0);
    let variant = format!("{:x}", (variant_nibble & 0x3) | 0x8);
    format!(
        "{}-{}-5{}-{}{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[13..16],
        variant,
        &hex[17..20],
        &hex[20..32]
    )
}

fn format_opamp_instance_uid(uid: &[u8]) -> String {
    if uid.len() == 16 {
        if let Ok(uuid) = Uuid::from_slice(uid) {
            return uuid.to_string();
        }
    }
    hex::encode(uid)
}

#[derive(Debug, Default)]
struct ParsedOpAmpDetails {
    host_name: Option<String>,
    os_type: Option<String>,
    host_arch: Option<String>,
    agent_version: Option<String>,
    healthy: Option<bool>,
    has_journald: Option<bool>,
    has_systemd: Option<bool>,
}

/// Builds OneUptime's default OTel Collector YAML and its SHA-256 hex digest for
/// hosts whose project has no matching `HostCollectorConfig` (`HostCollectorDefaultConfig.ts`
/// + `HostCollectorAgent.getDesiredConfig`, `#14469` #3).
pub fn default_host_collector_config(
    os_type: &str,
    journald: bool,
    systemd: bool,
) -> (String, String) {
    const HOST_METRICS_RECEIVER: &str = "\
  host_metrics:
    collection_interval: 30s
    scrapers:
      cpu:
        metrics:
          system.cpu.utilization:
            enabled: true
          system.cpu.logical.count:
            enabled: true
      memory:
        metrics:
          system.memory.utilization:
            enabled: true
      disk:
        exclude:
          devices: [\"^(loop|ram|zram)[0-9]+$\"]
          match_type: regexp
      filesystem:
        exclude_fs_types:
          fs_types: [autofs, cd9660, CDFS, devfs, erofs, iso9660, squashfs, udf, UDF]
          match_type: strict
        metrics:
          system.filesystem.utilization:
            enabled: true
      load:
      network:
        exclude:
          interfaces:
            - \"^(lo[0-9]*|cbr0|[0-9a-f]{15})$\"
            - \"^(veth|docker|br-|podman|cni|cali|tunl|vxlan|flannel|eni|azv|gke|lxc|cilium_|genev_sys|ovs-|ovn-|kube-ipvs|kube-bridge|weave|virbr|vnet|tap)\"
          match_type: regexp
      paging:
      system:
      processes:
      process:
        mute_process_name_error: true
        mute_process_exe_error: true
        mute_process_io_error: true
        mute_process_user_error: true
        metrics:
          process.cpu.utilization:
            enabled: true
          process.cpu.time:
            enabled: false
        resource_attributes:
          process.command_line:
            enabled: false
          process.executable.path:
            enabled: false";

    const PROCESSORS_AND_EXPORTERS: &str = "\
processors:
  memory_limiter:
    check_interval: 1s
    limit_mib: 512
    spike_limit_mib: 128
  resource_detection:
    detectors: [system, env]
    system:
      hostname_sources: [os]
      resource_attributes:
        host.name:
          enabled: true
        host.id:
          enabled: true
        host.arch:
          enabled: true
        host.ip:
          enabled: true
        host.mac:
          enabled: true
        os.type:
          enabled: true
        os.description:
          enabled: true
        os.version:
          enabled: true
  batch:
    timeout: 5s
    send_batch_size: 1024

exporters:
  otlp_http/oneuptime:
    endpoint: ${env:ONEUPTIME_OTLP_ENDPOINT}
    headers:
      x-oneuptime-token: ${env:ONEUPTIME_INGESTION_KEY}
    retry_on_failure:
      enabled: true
      initial_interval: 5s
      max_interval: 30s
      max_elapsed_time: 120s";

    let yaml = match os_type.trim().to_ascii_lowercase().as_str() {
        "linux" => {
            let mut receivers = vec![HOST_METRICS_RECEIVER.to_string()];
            let mut metrics_receivers = vec!["host_metrics"];
            if journald {
                receivers.push("  journald:\n    priority: info".to_string());
            }
            if systemd {
                receivers.push("  systemd:\n    collection_interval: 30s".to_string());
                metrics_receivers.push("systemd");
            }
            let logs_pipeline = if journald {
                "\n    logs:\n      receivers: [journald]\n      processors: [memory_limiter, resource_detection, batch]\n      exporters: [otlp_http/oneuptime]"
            } else {
                ""
            };
            format!(
                "# OneUptime's default config for Linux hosts.\nreceivers:\n{}\n\n{}\n\nservice:\n  pipelines:\n    metrics:\n      receivers: [{}]\n      processors: [memory_limiter, resource_detection, batch]\n      exporters: [otlp_http/oneuptime]{}\n",
                receivers.join("\n\n"),
                PROCESSORS_AND_EXPORTERS,
                metrics_receivers.join(", "),
                logs_pipeline,
            )
        }
        "darwin" | "macos" => format!(
            "# OneUptime's default config for macOS hosts.\nreceivers:\n{HOST_METRICS_RECEIVER}\n\n  file_log/system:\n    include:\n      - /var/log/install.log\n      - /var/log/wifi.log\n    start_at: end\n\n{PROCESSORS_AND_EXPORTERS}\n\nservice:\n  pipelines:\n    metrics:\n      receivers: [host_metrics]\n      processors: [memory_limiter, resource_detection, batch]\n      exporters: [otlp_http/oneuptime]\n    logs:\n      receivers: [file_log/system]\n      processors: [memory_limiter, resource_detection, batch]\n      exporters: [otlp_http/oneuptime]\n"
        ),
        "windows" => format!(
            "# OneUptime's default config for Windows hosts.\nreceivers:\n{HOST_METRICS_RECEIVER}\n\n  windows_event_log/system:\n    channel: System\n    start_at: end\n\n  windows_event_log/application:\n    channel: Application\n    start_at: end\n\n  windows_service:\n    collection_interval: 30s\n\n{PROCESSORS_AND_EXPORTERS}\n\nservice:\n  pipelines:\n    metrics:\n      receivers: [host_metrics, windows_service]\n      processors: [memory_limiter, resource_detection, batch]\n      exporters: [otlp_http/oneuptime]\n    logs:\n      receivers: [windows_event_log/system, windows_event_log/application]\n      processors: [memory_limiter, resource_detection, batch]\n      exporters: [otlp_http/oneuptime]\n"
        ),
        _ => format!(
            "# A config for hosts on any system: host metrics only.\nreceivers:\n{HOST_METRICS_RECEIVER}\n\n{PROCESSORS_AND_EXPORTERS}\n\nservice:\n  pipelines:\n    metrics:\n      receivers: [host_metrics]\n      processors: [memory_limiter, resource_detection, batch]\n      exporters: [otlp_http/oneuptime]\n"
        ),
    };
    let hash = sha256_hex(yaml.as_bytes());
    (yaml, hash)
}

/// Extracts `agent_description` identifying/non-identifying attributes (field 3)
/// and `health` (field 6) from an OpAMP `AgentToServer` protobuf message.
fn parse_opamp_agent_details(raw: &[u8]) -> ParsedOpAmpDetails {
    let mut details = ParsedOpAmpDetails::default();
    let mut reader = ProtoReader::new(raw);
    while reader.has_remaining() {
        let Ok((field, wt)) = reader.read_tag() else {
            break;
        };
        match (field, wt) {
            // AgentToServer.agent_description (field 3, length-delimited)
            (3, 2) => {
                if let Ok(desc_bytes) = reader.read_bytes() {
                    parse_opamp_agent_description(desc_bytes, &mut details);
                }
            }
            // AgentToServer.health (field 6, length-delimited)
            (6, 2) => {
                if let Ok(health_bytes) = reader.read_bytes() {
                    details.healthy = parse_opamp_health(health_bytes);
                }
            }
            _ => {
                if reader.skip_field(wt).is_err() {
                    break;
                }
            }
        }
    }
    details
}

fn parse_opamp_agent_description(bytes: &[u8], out: &mut ParsedOpAmpDetails) {
    let mut reader = ProtoReader::new(bytes);
    while reader.has_remaining() {
        let Ok((field, wt)) = reader.read_tag() else {
            break;
        };
        // identifying_attributes = field 1, non_identifying_attributes = field 2
        if matches!(field, 1 | 2) && wt == 2 {
            if let Ok(kv_bytes) = reader.read_bytes() {
                if let Some((key, val)) = parse_opamp_kv(kv_bytes) {
                    match key.as_str() {
                        "host.name" if out.host_name.is_none() => out.host_name = Some(val),
                        "os.type" if out.os_type.is_none() => out.os_type = Some(val),
                        "host.arch" if out.host_arch.is_none() => out.host_arch = Some(val),
                        "service.version" if out.agent_version.is_none() => {
                            out.agent_version = Some(val);
                        }
                        "oneuptime.host.journald" if out.has_journald.is_none() => {
                            out.has_journald = Some(val.eq_ignore_ascii_case("true"));
                        }
                        "oneuptime.host.systemd" if out.has_systemd.is_none() => {
                            out.has_systemd = Some(val.eq_ignore_ascii_case("true"));
                        }
                        _ => {}
                    }
                }
            }
        } else if reader.skip_field(wt).is_err() {
            break;
        }
    }
}

fn parse_opamp_kv(bytes: &[u8]) -> Option<(String, String)> {
    let mut reader = ProtoReader::new(bytes);
    let mut key: Option<String> = None;
    let mut val: Option<String> = None;
    while reader.has_remaining() {
        let (field, wt) = reader.read_tag().ok()?;
        match (field, wt) {
            (1, 2) => {
                let b = reader.read_bytes().ok()?;
                key = std::str::from_utf8(b).ok().map(ToString::to_string);
            }
            (2, 2) => {
                let any_bytes = reader.read_bytes().ok()?;
                let mut any_reader = ProtoReader::new(any_bytes);
                while any_reader.has_remaining() {
                    let (af, awt) = any_reader.read_tag().ok()?;
                    if af == 1 && awt == 2 {
                        let sb = any_reader.read_bytes().ok()?;
                        val = std::str::from_utf8(sb).ok().map(ToString::to_string);
                    } else if any_reader.skip_field(awt).is_err() {
                        break;
                    }
                }
            }
            _ => {
                reader.skip_field(wt).ok()?;
            }
        }
    }
    match (key, val) {
        (Some(k), Some(v)) if !k.is_empty() && !v.is_empty() => Some((k, v)),
        _ => None,
    }
}

fn parse_opamp_health(bytes: &[u8]) -> Option<bool> {
    let mut reader = ProtoReader::new(bytes);
    let mut healthy = None;
    while reader.has_remaining() {
        let Ok((field, wt)) = reader.read_tag() else {
            break;
        };
        if field == 1 && wt == 0 {
            if let Ok(v) = reader.read_varint() {
                healthy = Some(v != 0);
            }
        } else if reader.skip_field(wt).is_err() {
            break;
        }
    }
    healthy
}

/// Maximum log session duration in minutes (`HOST_LOG_SESSION_MAX_DURATION_MINUTES`).
const HOST_LOG_SESSION_MAX_DURATION_MINUTES: i64 = 240;

#[derive(Debug, Clone, PartialEq, Eq)]
struct AndroidSessionTransition {
    next_status: &'static str,
    started_at: Option<DateTime<Utc>>,
    ends_at: Option<DateTime<Utc>>,
    ended_at: Option<DateTime<Utc>>,
}

/// Active `HostLogSessionStatus` rank matching Node's `HostLogSession.ts` progression order:
/// `Requested -> AwaitingApproval -> Starting -> Collecting`.
fn active_host_log_session_rank(status: &str) -> Option<u8> {
    match status {
        "Requested" => Some(0),
        "AwaitingApproval" => Some(1),
        "Starting" => Some(2),
        "Collecting" => Some(3),
        _ => None,
    }
}

/// Canonical terminal statuses that an Android device may report (`HostLogSession.ts`).
/// (`Cancelled` is server/operator-only and never accepted from a device report.)
fn device_terminal_host_log_session_status(status: &str) -> Option<&'static str> {
    match status {
        "Declined" => Some("Declined"),
        "Ended" => Some("Ended"),
        "Expired" => Some("Expired"),
        "Unavailable" => Some("Unavailable"),
        _ => None,
    }
}

/// Validates and computes a legal state transition from a device report on `HostLogSession`,
/// matching Node's `HostLogSessionUtil.canDeviceMove` and `AndroidAgentLogSessions.ts`.
fn android_session_transition(
    current: &str,
    reported: &str,
    duration_minutes: i32,
    existing_started: Option<DateTime<Utc>>,
    reported_started_at: Option<DateTime<Utc>>,
    reported_ends_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<AndroidSessionTransition> {
    let cur_rank = active_host_log_session_rank(current)?;
    if current == reported {
        return None;
    }

    let dur = i64::from(duration_minutes).clamp(1, HOST_LOG_SESSION_MAX_DURATION_MINUTES);
    let max_window = ChronoDuration::minutes(HOST_LOG_SESSION_MAX_DURATION_MINUTES);

    if let Some(terminal) = device_terminal_host_log_session_status(reported) {
        return Some(AndroidSessionTransition {
            next_status: terminal,
            started_at: None,
            ends_at: None,
            ended_at: Some(now),
        });
    }

    let next_rank = active_host_log_session_rank(reported)?;
    // Device may only advance strictly forward among active states (never back to Requested).
    if next_rank <= cur_rank {
        return None;
    }

    let next_status = match reported {
        "AwaitingApproval" => "AwaitingApproval",
        "Starting" => "Starting",
        "Collecting" => "Collecting",
        _ => return None,
    };

    let (started_at, ends_at) = match next_status {
        "Collecting" => {
            let start = existing_started.or(reported_started_at).unwrap_or(now);
            let default_end = start + ChronoDuration::minutes(dur);
            let end = reported_ends_at
                .map(|e| e.clamp(start, start + max_window))
                .unwrap_or(default_end);
            (Some(start), Some(end))
        }
        "Starting" => {
            let start = existing_started.or(reported_started_at);
            let end = start.and_then(|s| reported_ends_at.map(|e| e.clamp(s, s + max_window)));
            (start, end)
        }
        _ => (None, None),
    };

    Some(AndroidSessionTransition {
        next_status,
        started_at,
        ends_at,
        ended_at: None,
    })
}

/// The most nodes of a manifest Data Observability reads (`MAX_DBT_NODES`).
const MAX_DBT_NODES: usize = 20_000;

/// `readDbtManifest`: the unique ids of a manifest's tables (models, seeds, snapshots and
/// sources), and the node each test is on (`attached_node`, else the first it depends on),
/// of the first [`MAX_DBT_NODES`] nodes.
pub(crate) fn read_dbt_tables_and_tests(
    manifest: &Map<String, Value>,
) -> (HashSet<String>, Vec<Option<String>>) {
    let text = |node: &Map<String, Value>, key: &str| {
        node.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    };
    let mut tables = HashSet::new();
    let mut tests = Vec::new();
    let mut read = 0;
    for group in ["nodes", "sources"] {
        let Some(nodes) = manifest.get(group).and_then(Value::as_object) else {
            continue;
        };
        for node in nodes.values().filter_map(Value::as_object) {
            if read >= MAX_DBT_NODES {
                break;
            }
            read += 1;
            let (Some(unique_id), Some(_name)) = (text(node, "unique_id"), text(node, "name"))
            else {
                continue;
            };
            match node.get("resource_type").and_then(Value::as_str) {
                Some("model" | "seed" | "snapshot" | "source") => {
                    tables.insert(unique_id);
                }
                Some("test") => {
                    let first_dependency = node
                        .get("depends_on")
                        .and_then(|depends| depends.get("nodes"))
                        .and_then(Value::as_array)
                        .and_then(|nodes| nodes.first())
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    tests.push(text(node, "attached_node").or(first_dependency));
                }
                _ => {}
            }
        }
    }
    (tables, tests)
}

#[cfg(test)]
mod host_log_session_tests {
    use super::*;

    #[test]
    fn android_session_follows_node_host_log_session_lifecycle() {
        let now = Utc::now();
        // Forward active transitions work: Requested -> AwaitingApproval -> Starting -> Collecting -> Ended
        let t1 =
            android_session_transition("Requested", "AwaitingApproval", 15, None, None, None, now);
        assert_eq!(t1.as_ref().map(|t| t.next_status), Some("AwaitingApproval"));
        assert!(t1.as_ref().is_some_and(|t| t.ended_at.is_none()));

        let t2 =
            android_session_transition("AwaitingApproval", "Starting", 15, None, None, None, now);
        assert_eq!(t2.as_ref().map(|t| t.next_status), Some("Starting"));

        let t3 = android_session_transition("Starting", "Collecting", 15, None, None, None, now);
        assert_eq!(t3.as_ref().map(|t| t.next_status), Some("Collecting"));
        assert!(t3.as_ref().is_some_and(|t| t.started_at == Some(now)));
        assert!(t3
            .as_ref()
            .is_some_and(|t| t.ends_at == Some(now + ChronoDuration::minutes(15))));

        let t4 = android_session_transition("Collecting", "Ended", 15, Some(now), None, None, now);
        assert_eq!(t4.as_ref().map(|t| t.next_status), Some("Ended"));
        assert_eq!(t4.as_ref().and_then(|t| t.ended_at), Some(now));

        // Direct forward jumps and all device-terminal states from any active state work
        assert_eq!(
            android_session_transition("Requested", "Collecting", 15, None, None, None, now)
                .map(|t| t.next_status),
            Some("Collecting")
        );
        for terminal in ["Declined", "Ended", "Expired", "Unavailable"] {
            for active in ["Requested", "AwaitingApproval", "Starting", "Collecting"] {
                assert_eq!(
                    android_session_transition(active, terminal, 15, None, None, None, now)
                        .map(|t| t.next_status),
                    Some(terminal),
                    "{active} -> {terminal} must be allowed"
                );
            }
        }

        // Legacy invalid values Active/Failed, Cancelled (operator-only), backwards, and post-terminal are refused
        assert!(
            android_session_transition("Requested", "Active", 15, None, None, None, now).is_none()
        );
        assert!(
            android_session_transition("Requested", "Failed", 15, None, None, None, now).is_none()
        );
        assert!(
            android_session_transition("Collecting", "Cancelled", 15, None, None, None, now)
                .is_none()
        );
        assert!(
            android_session_transition("Collecting", "Starting", 15, None, None, None, now)
                .is_none()
        );
        assert!(android_session_transition(
            "AwaitingApproval",
            "Requested",
            15,
            None,
            None,
            None,
            now
        )
        .is_none());
        assert!(
            android_session_transition("Ended", "Collecting", 15, None, None, None, now).is_none()
        );
        assert!(
            android_session_transition("Declined", "Ended", 15, None, None, None, now).is_none()
        );
    }
}
