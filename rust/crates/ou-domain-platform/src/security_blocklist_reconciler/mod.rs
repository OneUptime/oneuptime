//! Full Security Blocklist reconciler across all 8 destination kinds (`#10338`, `#14476`,
//! `#14511`):
//!
//! - Cloudflare (IP Lists + Custom Rules + IP Access Rules + ASN + teardown settle)
//! - AWS WAF (shared IP sets + Web ACL rules)
//! - Azure WAF (Application Gateway & Front Door WAF policies)
//! - Google Cloud Armor (Rules & Enterprise Address Groups)
//! - Firewall Blocklist Feeds (pull-based confirmation via `servedValues` / `servedConfirmedAt`)
//! - Microsoft Defender for Endpoint (indicators + `BlockAndRemediate` + `moveEnds`)
//! - CrowdStrike Falcon (custom file IOCs + `moveEnds`)
//! - CrowdSec Local API (bans, captchas, ASNs, allowlist checks, rolling 7d renewal via `moveEnds`)
//!
//! Also provides `queue_due_projects` (`SecurityBlocklist:ReconcileSecurityBlocklist`), queueing
//! one deduplicated `SecurityBlocklist:ReconcileProject` job per due project across the 10-minute
//! UUID sweep, due enforcement rows (respecting `retryAt`, 5-minute read-back interval, pending
//! watch, and feed lag), and Cloudflare connections with pending setup/check/removal work.

pub mod cloud_wafs;
pub mod cloudflare;
pub mod crowdsec;
pub mod crowdstrike;
pub mod defender;
pub mod feed;
pub mod types;

use crate::live_data_source::resolve_and_validate_url;
use crate::security_cloud_waf::service::blocklist_mutex_key;
use crate::security_cloud_waf::types::{reason_frames, SecurityBlockReason};
use crate::security_data_hooks::security_block_rules::{Action, IndicatorType, Reach};
use crate::security_data_hooks::security_block_timeline::{
    block_enforced_markdown, block_not_applied_markdown, write as write_timeline, TimelineLine,
    COLOR_ENFORCED, COLOR_NOT_APPLIED,
};
use crate::security_data_hooks::security_blocklist_jobs::{queue_reconciles, ReconcileOptions};
use crate::security_protected_addresses::ProtectedAddresses;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use http::{HeaderMap, HeaderName, HeaderValue};
use ou_cache::{AtomicCacheBackend, CacheBackend};
use ou_config::EnvSource;
use ou_db_pg::PgService;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_http_kit::{CertificateCheck, PinnedRequest, RetryConfig, SsrfPolicy};
use ou_security_connectors::transport::{
    ConnectorTransport, HttpBody, HttpRequest, HttpResponse, TransportError, MAX_RESPONSE_BYTES,
};
use ou_workers::ExecutorDeps;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use types::{
    action_at, enforcement_confirmed_at, enforcement_state, find_blocks_held_back, held_item_key,
    is_block_for_destination, is_block_in_force, is_confirmed_before_block, plan_destination,
    provider_name, retry_delay_ms, sweep_range, BlockRecord, DestinationAdapter,
    DestinationCapacity, DestinationError, DestinationPlan, EnforcementRow, HeldBackReason,
    HeldItem, PassResult, WriteResult, SECURITY_BLOCKLIST_CONFIRMATION_REFRESH_IN_MS,
    SECURITY_BLOCKLIST_FEED_CONFIRMATION_LAG_IN_MS, SECURITY_BLOCKLIST_LOCKED_RETRY,
    SECURITY_BLOCKLIST_LOCK_TIMEOUT, SECURITY_BLOCKLIST_MAX_ACTIVE_BLOCKS,
    SECURITY_BLOCKLIST_PENDING_WATCH_IN_MS, SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE,
    SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS, SECURITY_BLOCK_HELD_BACK_PREFIX,
};
use uuid::Uuid;

// ============================================================================
// SSRF-Policy-backed ConnectorTransport
// ============================================================================

/// [`ConnectorTransport`] backed by `ou_http_kit::PinnedRequest` and an [`SsrfPolicy`],
/// supporting custom CA and mTLS client certificates (`HttpRequest.tls`).
#[derive(Debug, Clone)]
pub struct PolicyTransport {
    policy: SsrfPolicy,
    user_agent: String,
}

impl PolicyTransport {
    /// Creates a new transport enforcing `policy`.
    pub fn new(policy: SsrfPolicy) -> Self {
        Self {
            policy,
            user_agent: format!("OneUptime/{}", env!("CARGO_PKG_VERSION")),
        }
    }
}

#[async_trait]
impl ConnectorTransport for PolicyTransport {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let (parsed, ips) = resolve_and_validate_url(&request.url, &self.policy)
            .await
            .map_err(TransportError::new)?;

        let mut headers = HeaderMap::new();
        for (name, value) in &request.headers {
            let (Ok(header), Ok(mut hv)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(value),
            ) else {
                return Err(TransportError::new(format!(
                    "Could not reach data source: the {name} header holds characters a header cannot."
                )));
            };
            hv.set_sensitive(true);
            headers.insert(header, hv);
        }
        if let Ok(ua) = HeaderValue::from_str(&self.user_agent) {
            headers.entry(http::header::USER_AGENT).or_insert(ua);
        }
        let body = match request.body {
            Some(HttpBody::Form(fields)) => {
                headers.insert(
                    http::header::CONTENT_TYPE,
                    HeaderValue::from_static("application/x-www-form-urlencoded"),
                );
                Some(
                    url::form_urlencoded::Serializer::new(String::new())
                        .extend_pairs(fields)
                        .finish(),
                )
            }
            Some(HttpBody::Text(text)) => {
                headers
                    .entry(http::header::CONTENT_TYPE)
                    .or_insert(HeaderValue::from_static("application/json"));
                Some(text)
            }
            None => None,
        };

        let retry = RetryConfig {
            max_attempts: 1,
            request_timeout: request.timeout,
            max_response_bytes: request.max_response_bytes.unwrap_or(MAX_RESPONSE_BYTES),
            ..RetryConfig::default()
        };
        let pinned = PinnedRequest {
            method: request.method,
            url: parsed.as_str(),
            resolved_ips: ips,
            headers,
            body: body.map(Into::into),
            certificate_check: CertificateCheck::Required,
            tls_options: request.tls,
        };
        let answer = tokio::time::timeout(request.timeout, pinned.send(&self.policy, &retry))
            .await
            .map_err(|_| TransportError::new("Could not reach data source: Timeout Error."))?
            .map_err(|err| TransportError::new(format!("Could not reach data source: {err}")))?;

        let mut resp_headers = BTreeMap::new();
        for name in answer.headers.keys() {
            let joined = answer
                .headers
                .get_all(name)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .collect::<Vec<_>>()
                .join(", ");
            resp_headers.insert(name.as_str().to_lowercase(), joined);
        }
        Ok(HttpResponse::new(
            answer.status.as_u16(),
            String::from_utf8_lossy(&answer.body),
            resp_headers,
        ))
    }
}

// ============================================================================
// Reconciler Dependencies
// ============================================================================

/// Dependencies for running blocklist reconciliation and due-project queueing.
#[derive(Clone)]
pub struct ReconcileDeps {
    /// PostgreSQL pool.
    pub pool: PgPool,
    /// `PgService` (used for case timeline writes).
    pub service: Arc<PgService>,
    /// Environment source.
    pub env: Arc<EnvSource>,
    /// Primary `ENCRYPTION_SECRET`.
    pub encryption_secret: String,
    /// Optional rotated `ENCRYPTION_SECRET_PREVIOUS`.
    pub previous_encryption_secret: Option<String>,
    /// Cache backend (for queueing whole-pass flags).
    pub cache: Arc<dyn CacheBackend>,
    /// Atomic lock backend (for per-destination mutexes and `take_whole_pass_request`).
    pub lock_cache: Option<Arc<dyn AtomicCacheBackend>>,
    /// Cloud API client (`AWS`, `Azure`, `GCP`) for Cloud WAF destinations.
    pub clouds: Option<Arc<Clouds>>,
    /// HTTP transport for Cloudflare, Defender, CrowdStrike, and CrowdSec.
    pub transport: Arc<dyn ConnectorTransport>,
    /// Protected addresses checker for held-back protection (`#10640`).
    pub protected_addresses: Arc<ProtectedAddresses>,
    /// Shortens bulk-operation polling waits in local tests.
    pub fast_polling: bool,
}

impl std::fmt::Debug for ReconcileDeps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReconcileDeps")
            .field("has_lock_cache", &self.lock_cache.is_some())
            .field("fast_polling", &self.fast_polling)
            .finish_non_exhaustive()
    }
}

impl ReconcileDeps {
    /// Builds [`ReconcileDeps`] from [`ExecutorDeps`] and an [`SsrfPolicy`].
    pub fn from_executor_deps(deps: &ExecutorDeps, ssrf_policy: SsrfPolicy) -> Self {
        let ip_whitelist = deps.env.get("IP_WHITELIST").unwrap_or_default();
        let protected = Arc::new(ProtectedAddresses::new(
            deps.pool.clone(),
            ip_whitelist,
            ssrf_policy.clone(),
        ));
        let lock_cache: Option<Arc<dyn AtomicCacheBackend>> = deps
            .valkey
            .as_ref()
            .map(|v| Arc::clone(v) as Arc<dyn AtomicCacheBackend>);
        let clouds = Clouds::new(Arc::clone(&deps.env)).ok().map(Arc::new);
        let transport: Arc<dyn ConnectorTransport> = Arc::new(PolicyTransport::new(ssrf_policy));
        Self {
            pool: deps.pool.clone(),
            service: Arc::clone(&deps.service),
            env: Arc::clone(&deps.env),
            encryption_secret: deps.service.encryption_secret().to_string(),
            previous_encryption_secret: deps.env.previous_encryption_secret(),
            cache: Arc::clone(&deps.cache),
            lock_cache,
            clouds,
            transport,
            protected_addresses: protected,
            fast_polling: false,
        }
    }

    /// Overrides the `Clouds` instance (e.g., `Clouds::local(...)` in tests).
    #[must_use]
    pub fn with_clouds(mut self, clouds: Arc<Clouds>) -> Self {
        self.clouds = Some(clouds);
        self
    }

    /// Overrides the HTTP transport (e.g., mock server transport in tests).
    #[must_use]
    pub fn with_transport(mut self, transport: Arc<dyn ConnectorTransport>) -> Self {
        self.transport = transport;
        self
    }

    /// Overrides the atomic lock cache backend (e.g., `LocalCacheBackend` in tests).
    #[must_use]
    pub fn with_lock_cache(mut self, lock_cache: Option<Arc<dyn AtomicCacheBackend>>) -> Self {
        self.lock_cache = lock_cache;
        self
    }

    /// Enables fast bulk-operation polling for tests.
    #[must_use]
    pub fn with_fast_polling(mut self, fast: bool) -> Self {
        self.fast_polling = fast;
        self
    }
}

// ============================================================================
// Finding All Destinations For A Project
// ============================================================================

struct DestinationsFound {
    destinations: Vec<Box<dyn DestinationAdapter>>,
    failed_providers: Vec<&'static str>,
}

async fn find_all_destinations(
    deps: &ReconcileDeps,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> DestinationsFound {
    let mut destinations: Vec<Box<dyn DestinationAdapter>> = Vec::new();
    let mut failed_providers: Vec<&'static str> = Vec::new();
    let mut seen_keys: HashSet<String> = HashSet::new();

    let mut add =
        |provider: &'static str, res: Result<Vec<Box<dyn DestinationAdapter>>, String>| match res {
            Ok(list) => {
                for dest in list {
                    if seen_keys.insert(dest.key().to_string()) {
                        destinations.push(dest);
                    }
                }
            }
            Err(err) => {
                tracing::warn!(
                    %project_id,
                    provider,
                    error = %err,
                    "SecurityBlocklistReconciler: could not list destinations for provider"
                );
                failed_providers.push(provider);
            }
        };

    let cf = cloudflare::find_cloudflare_destinations(
        &deps.pool,
        project_id,
        &deps.encryption_secret,
        deps.previous_encryption_secret.as_deref(),
        &deps.transport,
        now,
        deps.fast_polling,
    )
    .await;
    add(provider_name::CLOUDFLARE, cf);

    if let Some(clouds) = deps.clouds.as_ref() {
        let aws = cloud_wafs::find_aws_waf_destinations(
            &deps.pool,
            clouds,
            project_id,
            &deps.encryption_secret,
            deps.previous_encryption_secret.as_deref(),
            now,
        )
        .await;
        add(provider_name::AWS_WAF, aws);

        let azure = cloud_wafs::find_azure_waf_destinations(
            &deps.pool,
            clouds,
            project_id,
            &deps.encryption_secret,
            deps.previous_encryption_secret.as_deref(),
            now,
        )
        .await;
        add(provider_name::AZURE_WAF, azure);

        let gcp = cloud_wafs::find_cloud_armor_destinations(
            &deps.pool,
            clouds,
            project_id,
            &deps.encryption_secret,
            deps.previous_encryption_secret.as_deref(),
            now,
        )
        .await;
        add(provider_name::CLOUD_ARMOR, gcp);
    } else {
        add(
            provider_name::AWS_WAF,
            Err("Cloud client is not configured.".to_string()),
        );
        add(
            provider_name::AZURE_WAF,
            Err("Cloud client is not configured.".to_string()),
        );
        add(
            provider_name::CLOUD_ARMOR,
            Err("Cloud client is not configured.".to_string()),
        );
    }

    let feeds = feed::find_feed_destinations(&deps.pool, project_id).await;
    add(provider_name::FEED, feeds);

    let def = defender::find_defender_destinations(
        &deps.pool,
        project_id,
        &deps.encryption_secret,
        deps.previous_encryption_secret.as_deref(),
        &deps.transport,
    )
    .await;
    add(provider_name::MICROSOFT_DEFENDER, def);

    let cs = crowdstrike::find_crowdstrike_destinations(
        &deps.pool,
        project_id,
        &deps.encryption_secret,
        deps.previous_encryption_secret.as_deref(),
        &deps.transport,
    )
    .await;
    add(provider_name::CROWDSTRIKE, cs);

    let csec = crowdsec::find_crowdsec_destinations(
        &deps.pool,
        project_id,
        &deps.encryption_secret,
        deps.previous_encryption_secret.as_deref(),
        &deps.transport,
        now,
    )
    .await;
    add(provider_name::CROWDSEC, csec);

    DestinationsFound {
        destinations,
        failed_providers,
    }
}

// ============================================================================
// Database Queries (Blocks, Enforcements, Confirmations, Due Projects)
// ============================================================================

fn parse_block_row(r: &sqlx::postgres::PgRow) -> Option<BlockRecord> {
    let id: Uuid = r.try_get("_id").ok()?;
    let project_id: Uuid = r.try_get("projectId").ok()?;
    let value: String = r.try_get::<Option<String>, _>("value").ok().flatten()?;
    if value.trim().is_empty() {
        return None;
    }
    let ind_str: String = r
        .try_get::<Option<String>, _>("indicatorType")
        .ok()
        .flatten()
        .unwrap_or_else(|| "IpAddress".to_string());
    let indicator_type = IndicatorType::from_name(&ind_str).unwrap_or(IndicatorType::IpAddress);
    let act_str: String = r
        .try_get::<Option<String>, _>("action")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Block".to_string());
    let action = Action::from_name(&act_str).unwrap_or(Action::Block);
    let reach_str: String = r
        .try_get::<Option<String>, _>("reach")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Edge".to_string());
    let reach = if reach_str == Reach::Everywhere.as_str() {
        Reach::Everywhere
    } else {
        Reach::Edge
    };
    Some(BlockRecord {
        id,
        project_id,
        value,
        indicator_type,
        action,
        challenge_falls_back_to_block: r
            .try_get::<Option<bool>, _>("challengeFallsBackToBlock")
            .ok()
            .flatten()
            .unwrap_or(false),
        reach,
        state: r
            .try_get::<Option<String>, _>("state")
            .ok()
            .flatten()
            .unwrap_or_default(),
        expires_at: r.try_get("expiresAt").ok().flatten(),
        created_at: r.try_get("createdAt").ok().flatten(),
        security_case_id: r.try_get("securityCaseId").ok().flatten(),
        case_number_with_prefix: r.try_get("caseNumberWithPrefix").ok().flatten(),
    })
}

async fn load_active_blocks(
    pool: &PgPool,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Vec<BlockRecord>, String> {
    let rows = sqlx::query(
        r#"SELECT b."_id", b."projectId", b."value", b."indicatorType", b."action",
                  b."challengeFallsBackToBlock", b."reach", b."state", b."expiresAt",
                  b."createdAt", b."securityCaseId", c."caseNumberWithPrefix"
           FROM "SecurityBlock" AS b
           LEFT JOIN "SecurityCase" AS c ON c."_id" = b."securityCaseId" AND c."deletedAt" IS NULL
           WHERE b."projectId" = $1 AND b."state" = 'Active' AND b."deletedAt" IS NULL
           ORDER BY b."createdAt" ASC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(SECURITY_BLOCKLIST_MAX_ACTIVE_BLOCKS)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Failed to load active SecurityBlocks: {e}"))?;

    Ok(rows
        .iter()
        .filter_map(parse_block_row)
        .filter(|b| is_block_in_force(b, now))
        .collect())
}

async fn load_blocks_by_ids(
    pool: &PgPool,
    project_id: Uuid,
    ids: &[Uuid],
) -> Result<Vec<BlockRecord>, String> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        r#"SELECT b."_id", b."projectId", b."value", b."indicatorType", b."action",
                  b."challengeFallsBackToBlock", b."reach", b."state", b."expiresAt",
                  b."createdAt", b."securityCaseId", c."caseNumberWithPrefix"
           FROM "SecurityBlock" AS b
           LEFT JOIN "SecurityCase" AS c ON c."_id" = b."securityCaseId" AND c."deletedAt" IS NULL
           WHERE b."projectId" = $1 AND b."_id" = ANY($2::uuid[]) AND b."deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(ids)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Failed to load ended SecurityBlocks: {e}"))?;

    Ok(rows.iter().filter_map(parse_block_row).collect())
}

fn parse_enforcement_row(r: &sqlx::postgres::PgRow) -> Option<EnforcementRow> {
    Some(EnforcementRow {
        id: r.try_get("_id").ok()?,
        project_id: r.try_get("projectId").ok()?,
        security_block_id: r.try_get("securityBlockId").ok()?,
        destination_key: r
            .try_get::<Option<String>, _>("destinationKey")
            .ok()
            .flatten()
            .unwrap_or_default(),
        destination_name: r
            .try_get::<Option<String>, _>("destinationName")
            .ok()
            .flatten()
            .unwrap_or_default(),
        provider: r
            .try_get::<Option<String>, _>("provider")
            .ok()
            .flatten()
            .unwrap_or_default(),
        connection_id: r.try_get("connectionId").ok().flatten(),
        state: r
            .try_get::<Option<String>, _>("state")
            .ok()
            .flatten()
            .unwrap_or_default(),
        applied_at: r.try_get("appliedAt").ok().flatten(),
        last_confirmed_at: r.try_get("lastConfirmedAt").ok().flatten(),
        provider_ref: r.try_get("providerRef").ok().flatten(),
        error: r.try_get("error").ok().flatten(),
        error_reason: r.try_get("errorReason").ok().flatten(),
        failed_attempts: r
            .try_get::<Option<i32>, _>("failedAttempts")
            .ok()
            .flatten()
            .unwrap_or(0),
        retry_at: r.try_get("retryAt").ok().flatten(),
    })
}

async fn find_enforcements_for_reconcile(
    pool: &PgPool,
    project_id: Uuid,
    active_block_ids: &[Uuid],
) -> Result<Vec<EnforcementRow>, String> {
    let unsettled = sqlx::query(
        r#"SELECT "_id", "projectId", "securityBlockId", "destinationKey", "destinationName",
                  "provider", "connectionId", "state", "appliedAt", "lastConfirmedAt",
                  "providerRef", "error", "errorReason", "failedAttempts", "retryAt"
           FROM "SecurityBlockEnforcement"
           WHERE "projectId" = $1 AND "state" <> 'Removed' AND "deletedAt" IS NULL
           LIMIT 20000"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Failed to load unsettled SecurityBlockEnforcement rows: {e}"))?;

    let mut out: Vec<EnforcementRow> = unsettled.iter().filter_map(parse_enforcement_row).collect();

    if !active_block_ids.is_empty() {
        let of_active = sqlx::query(
            r#"SELECT "_id", "projectId", "securityBlockId", "destinationKey", "destinationName",
                      "provider", "connectionId", "state", "appliedAt", "lastConfirmedAt",
                      "providerRef", "error", "errorReason", "failedAttempts", "retryAt"
               FROM "SecurityBlockEnforcement"
               WHERE "projectId" = $1
                 AND "securityBlockId" = ANY($2::uuid[])
                 AND "state" = 'Removed'
                 AND "deletedAt" IS NULL
               LIMIT 20000"#,
        )
        .bind(project_id)
        .bind(active_block_ids)
        .fetch_all(pool)
        .await
        .map_err(|e| format!("Failed to load removed active SecurityBlockEnforcement rows: {e}"))?;

        out.extend(of_active.iter().filter_map(parse_enforcement_row));
    }

    Ok(out)
}

async fn find_destination_confirmations(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<HashMap<String, DateTime<Utc>>, String> {
    let rows = sqlx::query(
        r#"SELECT "destinationKey", "confirmedAt"
           FROM "SecurityBlockDestinationConfirmation"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Failed to load SecurityBlockDestinationConfirmation: {e}"))?;

    let mut map = HashMap::new();
    for r in rows {
        if let (Ok(key), Ok(at)) = (
            r.try_get::<String, _>("destinationKey"),
            r.try_get::<DateTime<Utc>, _>("confirmedAt"),
        ) {
            map.insert(key, at);
        }
    }
    Ok(map)
}

async fn confirm_by_ids(
    pool: &PgPool,
    ids: &[Uuid],
    confirmed_at: DateTime<Utc>,
) -> Result<(), String> {
    if ids.is_empty() {
        return Ok(());
    }
    for chunk in ids.chunks(500) {
        sqlx::query(
            r#"UPDATE "SecurityBlockEnforcement"
               SET "lastConfirmedAt" = $1
               WHERE "_id" = ANY($2::uuid[])
                 AND "state" = 'Applied'
                 AND "deletedAt" IS NULL
                 AND ("lastConfirmedAt" IS NULL OR "lastConfirmedAt" < $1)"#,
        )
        .bind(confirmed_at)
        .bind(chunk)
        .execute(pool)
        .await
        .map_err(|e| format!("Failed to confirm SecurityBlockEnforcement rows: {e}"))?;
    }
    Ok(())
}

async fn confirm_destination(
    pool: &PgPool,
    project_id: Uuid,
    destination_key: &str,
    confirmed_ids: &[Uuid],
    confirmed_at: DateTime<Utc>,
    refresh_ms: i64,
) -> Result<(), String> {
    sqlx::query(
        r#"UPDATE "SecurityBlockEnforcement"
           SET "lastConfirmedAt" = NULL
           WHERE "projectId" = $1
             AND "destinationKey" = $2
             AND "state" = 'Applied'
             AND "deletedAt" IS NULL
             AND "lastConfirmedAt" IS NOT NULL
             AND NOT ("_id" = ANY($3::uuid[]))"#,
    )
    .bind(project_id)
    .bind(destination_key)
    .bind(confirmed_ids)
    .execute(pool)
    .await
    .map_err(|e| format!("Failed to clear unconfirmed SecurityBlockEnforcement rows: {e}"))?;

    sqlx::query(
        r#"INSERT INTO "SecurityBlockDestinationConfirmation" ("projectId", "destinationKey", "confirmedAt", "version")
           VALUES ($1, $2, $3, 1)
           ON CONFLICT ("projectId", "destinationKey") DO UPDATE
             SET "confirmedAt" = EXCLUDED."confirmedAt",
                 "updatedAt" = now(),
                 "version" = "SecurityBlockDestinationConfirmation"."version" + 1
             WHERE "SecurityBlockDestinationConfirmation"."confirmedAt"
                   <= EXCLUDED."confirmedAt" - ($4::double precision * INTERVAL '1 millisecond')"#,
    )
    .bind(project_id)
    .bind(destination_key)
    .bind(confirmed_at)
    .bind(refresh_ms.max(0) as f64)
    .execute(pool)
    .await
    .map_err(|e| format!("Failed to upsert SecurityBlockDestinationConfirmation: {e}"))?;
    Ok(())
}

/// Projects in `[from, to)` after `after` with an active block or unsettled enforcement row
/// (`SecurityBlockService.findProjectIdsWithWork`).
pub async fn find_project_ids_with_work(
    pool: &PgPool,
    from: Option<&str>,
    to: Option<&str>,
    after: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Uuid>, String> {
    let from_uuid = from.and_then(|s| Uuid::parse_str(s).ok());
    let to_uuid = to.and_then(|s| Uuid::parse_str(s).ok());
    let rows: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "projectId" FROM (
               SELECT DISTINCT "projectId" FROM "SecurityBlock"
               WHERE "state" = 'Active' AND "deletedAt" IS NULL
                 AND ($1::uuid IS NULL OR "projectId" > $1)
                 AND ($2::uuid IS NULL OR "projectId" >= $2)
                 AND ($3::uuid IS NULL OR "projectId" < $3)
               UNION
               SELECT DISTINCT "projectId" FROM "SecurityBlockEnforcement"
               WHERE "state" <> 'Removed' AND "deletedAt" IS NULL
                 AND ($1::uuid IS NULL OR "projectId" > $1)
                 AND ($2::uuid IS NULL OR "projectId" >= $2)
                 AND ($3::uuid IS NULL OR "projectId" < $3)
           ) AS "projects"
           ORDER BY "projectId"
           LIMIT $4"#,
    )
    .bind(after)
    .bind(from_uuid)
    .bind(to_uuid)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Failed to query project IDs with blocklist work: {e}"))?;
    Ok(rows)
}

/// Projects with a due enforcement row: retry due, stale read-back confirmation, Pending/Removing
/// watch, or feed fetched ahead of confirmation (`SecurityBlockEnforcementService.findProjectIdsDue`).
pub async fn find_project_ids_due(
    pool: &PgPool,
    now: DateTime<Utc>,
    read_back_before: DateTime<Utc>,
    pending_since: DateTime<Utc>,
    feed_confirmation_lag_ms: i64,
    after: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Uuid>, String> {
    let rows: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "enforcement"."projectId"
           FROM "SecurityBlockEnforcement" AS "enforcement"
           LEFT JOIN "SecurityBlocklistFeed" AS "feed"
             ON "enforcement"."provider" = 'Feed'
             AND "feed"."_id" = "enforcement"."connectionId"
             AND "feed"."deletedAt" IS NULL
           LEFT JOIN "SecurityBlockDestinationConfirmation" AS "confirmation"
             ON "confirmation"."projectId" = "enforcement"."projectId"
             AND "confirmation"."destinationKey" = "enforcement"."destinationKey"
           WHERE "enforcement"."deletedAt" IS NULL
             AND "enforcement"."state" <> 'Removed'
             AND ($5::uuid IS NULL OR "enforcement"."projectId" > $5)
             AND (
               "enforcement"."retryAt" <= $1
               OR (
                 "enforcement"."retryAt" IS NULL
                 AND (
                   (
                     "enforcement"."provider" <> 'Feed'
                     AND (
                       (
                         "enforcement"."state" = 'Applied'
                         AND (
                           "enforcement"."lastConfirmedAt" IS NULL
                           OR GREATEST("enforcement"."lastConfirmedAt", "confirmation"."confirmedAt") <= $2
                         )
                       )
                       OR (
                         "enforcement"."state" IN ('Pending', 'Removing')
                         AND "enforcement"."updatedAt" > $3
                       )
                     )
                   )
                   OR (
                     "feed"."servedConfirmedAt" IS NOT NULL
                     AND (
                       (
                         "enforcement"."state" = 'Applied'
                         AND (
                           "enforcement"."lastConfirmedAt" IS NULL
                           OR GREATEST("enforcement"."lastConfirmedAt", "confirmation"."confirmedAt")
                              <= "feed"."servedConfirmedAt" - ($4::double precision * INTERVAL '1 millisecond')
                         )
                       )
                       OR (
                         "enforcement"."state" IN ('Pending', 'Removing')
                         AND "enforcement"."updatedAt" > $3
                         AND "enforcement"."updatedAt" < "feed"."servedConfirmedAt"
                       )
                     )
                   )
                 )
               )
             )
           ORDER BY "enforcement"."projectId"
           LIMIT $6"#,
    )
    .bind(now)
    .bind(read_back_before)
    .bind(pending_since)
    .bind(feed_confirmation_lag_ms.max(0) as f64)
    .bind(after)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Failed to query due blocklist projects: {e}"))?;
    Ok(rows)
}

// ============================================================================
// Queueing Due Projects (SecurityBlocklist:ReconcileSecurityBlocklist)
// ============================================================================

/// Every-minute blocklist scheduler (`SecurityBlocklistReconciler.queueDueProjects`):
/// enqueues one deduplicated `SecurityBlocklist:ReconcileProject` job per due project across:
/// 1. the 10-minute UUID sweep (`only_due = false`),
/// 2. due enforcement rows (`only_due = true`),
/// 3. Cloudflare connections with pending setup / drift check / removal (`only_due = true`).
pub async fn queue_due_projects(deps: &ReconcileDeps, now: DateTime<Utc>) -> Result<usize, String> {
    let mut queued: HashSet<Uuid> = HashSet::new();
    let (from, to) = sweep_range(now);
    let mut count = 0usize;

    // 1. Sweep
    count += queue_every_page(deps, "the sweep", &mut queued, false, |after| {
        let pool = deps.pool.clone();
        let from_owned = from.clone();
        let to_owned = to.clone();
        async move {
            find_project_ids_with_work(
                &pool,
                from_owned.as_deref(),
                to_owned.as_deref(),
                after,
                SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE,
            )
            .await
        }
    })
    .await;

    // 2. Rows due
    let read_back_before =
        now - ChronoDuration::milliseconds(SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS);
    let pending_since = now - ChronoDuration::milliseconds(SECURITY_BLOCKLIST_PENDING_WATCH_IN_MS);
    count += queue_every_page(deps, "the rows due", &mut queued, true, |after| {
        let pool = deps.pool.clone();
        async move {
            find_project_ids_due(
                &pool,
                now,
                read_back_before,
                pending_since,
                SECURITY_BLOCKLIST_FEED_CONFIRMATION_LAG_IN_MS,
                after,
                SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE,
            )
            .await
        }
    })
    .await;

    // 3. Destinations' own work (Cloudflare setup/check/removal)
    count += queue_every_page(
        deps,
        "the destinations' own work",
        &mut queued,
        true,
        |after| {
            let pool = deps.pool.clone();
            async move {
                cloudflare::find_cloudflare_project_ids_with_work(
                    &pool,
                    after,
                    SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE,
                    now,
                )
                .await
            }
        },
    )
    .await;

    Ok(count)
}

async fn queue_every_page<F, Fut>(
    deps: &ReconcileDeps,
    source: &str,
    queued: &mut HashSet<Uuid>,
    only_due: bool,
    read_page: F,
) -> usize
where
    F: Fn(Option<Uuid>) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<Uuid>, String>>,
{
    let mut after: Option<Uuid> = None;
    let mut count = 0usize;
    loop {
        let page = match read_page(after).await {
            Ok(p) => p,
            Err(err) => {
                tracing::error!(
                    source,
                    error = %err,
                    "SecurityBlocklistReconciler: could not read source to queue its projects; next minute reads again"
                );
                return count;
            }
        };
        let fresh: Vec<String> = page
            .iter()
            .filter(|id| queued.insert(**id))
            .map(Uuid::to_string)
            .collect();
        if !fresh.is_empty() {
            let refs: Vec<&str> = fresh.iter().map(String::as_str).collect();
            count += queue_reconciles(
                Some(&deps.pool),
                Some(deps.cache.as_ref()),
                &refs,
                ReconcileOptions {
                    only_due,
                    delay: None,
                },
            )
            .await;
        }
        if (page.len() as i64) < SECURITY_BLOCKLIST_PROJECTS_PAGE_SIZE {
            return count;
        }
        after = page.last().copied();
    }
}

// ============================================================================
// Reconciling One Project (SecurityBlocklist:ReconcileProject)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DestinationOutcome {
    Done,
    Skipped,
    Failed,
    Locked,
}

#[derive(Debug, Clone)]
struct RowTarget {
    state: &'static str,
    error: Option<String>,
    error_reason: Option<SecurityBlockReason>,
    provider_ref: Option<Option<String>>,
    applied_at: Option<DateTime<Utc>>,
    last_confirmed_at: Option<DateTime<Utc>>,
    failed_attempts: i32,
    retry_at: Option<DateTime<Utc>>,
}

/// Runs one full or due-only reconcile pass for `project_id`
/// (`SecurityBlocklistReconciler.reconcileProject`).
pub async fn reconcile_project(
    deps: &ReconcileDeps,
    project_id: Uuid,
    now: DateTime<Utc>,
    only_due: bool,
) -> Result<PassResult, String> {
    let found = find_all_destinations(deps, project_id, now).await;
    let blocks = load_active_blocks(&deps.pool, project_id, now).await?;
    let active_ids: HashSet<Uuid> = blocks.iter().map(|b| b.id).collect();
    let active_vec: Vec<Uuid> = active_ids.iter().copied().collect();

    let rows = find_enforcements_for_reconcile(&deps.pool, project_id, &active_vec).await?;
    let dest_confirmations = find_destination_confirmations(&deps.pool, project_id).await?;

    let ended_ids: Vec<Uuid> = rows
        .iter()
        .map(|r| r.security_block_id)
        .filter(|id| !active_ids.contains(id))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let ended = load_blocks_by_ids(&deps.pool, project_id, &ended_ids).await?;

    let held_back: Option<HashMap<Uuid, HeldBackReason>> = if !found.destinations.is_empty()
        && !blocks.is_empty()
    {
        let check = deps.protected_addresses.feed_protection(project_id).await;
        if !check.is_readable {
            tracing::warn!(
                %project_id,
                "SecurityBlocklistReconciler: what project protects could not be read; held-back blocks stay so"
            );
        }
        find_blocks_held_back(&blocks, &check)
    } else {
        Some(HashMap::new())
    };

    let mut result = PassResult {
        destinations: found.destinations.len(),
        ..PassResult::default()
    };
    let mut is_any_locked = false;

    for destination in &found.destinations {
        let dest_blocks: Vec<BlockRecord> = blocks
            .iter()
            .filter(|b| is_block_for_destination(destination.enforces_on_every_machine(), b))
            .cloned()
            .collect();
        let dest_rows: Vec<EnforcementRow> = rows
            .iter()
            .filter(|r| r.destination_key == destination.key())
            .cloned()
            .collect();
        let dest_confirmed_at = dest_confirmations.get(destination.key()).copied();

        let outcome = reconcile_destination(
            deps,
            project_id,
            destination.as_ref(),
            &dest_blocks,
            &ended,
            &dest_rows,
            dest_confirmed_at,
            now,
            held_back.as_ref(),
            only_due,
            &mut result,
        )
        .await?;

        match outcome {
            DestinationOutcome::Done => {}
            DestinationOutcome::Skipped => result.skipped += 1,
            DestinationOutcome::Locked => {
                result.skipped += 1;
                is_any_locked = true;
            }
            DestinationOutcome::Failed => result.failed_destinations += 1,
        }
    }

    let gone_removed = settle_gone_destinations(&deps.pool, &found, &rows).await?;
    result.removed += gone_removed;

    // Provider-side teardown (e.g., Cloudflare blocking turned off with removal requested).
    if let Err(err) = cloudflare::settle_cloudflare(
        &deps.pool,
        project_id,
        &deps.encryption_secret,
        deps.previous_encryption_secret.as_deref(),
        &deps.transport,
        deps.lock_cache.as_deref(),
        now,
        deps.fast_polling,
    )
    .await
    {
        tracing::warn!(
            %project_id,
            error = %err,
            "SecurityBlocklistReconciler: Cloudflare settle failed"
        );
    }

    if is_any_locked {
        let pid_str = project_id.to_string();
        let _ = queue_reconciles(
            Some(&deps.pool),
            Some(deps.cache.as_ref()),
            &[pid_str.as_str()],
            ReconcileOptions {
                only_due,
                delay: Some(SECURITY_BLOCKLIST_LOCKED_RETRY),
            },
        )
        .await;
    }

    Ok(result)
}

#[allow(clippy::too_many_arguments)]
async fn reconcile_destination(
    deps: &ReconcileDeps,
    project_id: Uuid,
    destination: &dyn DestinationAdapter,
    blocks: &[BlockRecord],
    ended: &[BlockRecord],
    rows: &[EnforcementRow],
    destination_confirmed_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    held_back: Option<&HashMap<Uuid, HeldBackReason>>,
    only_due: bool,
    pass_result: &mut PassResult,
) -> Result<DestinationOutcome, String> {
    let mut rows_by_block: HashMap<Uuid, EnforcementRow> = HashMap::new();
    for row in rows {
        rows_by_block.insert(row.security_block_id, row.clone());
    }
    let ended_with_rows: Vec<BlockRecord> = ended
        .iter()
        .filter(|b| {
            rows_by_block
                .get(&b.id)
                .is_some_and(|r| r.state != enforcement_state::REMOVED)
        })
        .cloned()
        .collect();

    if !is_destination_due(
        destination,
        blocks,
        &ended_with_rows,
        &rows_by_block,
        destination_confirmed_at,
        now,
        held_back,
        only_due,
    ) {
        return Ok(DestinationOutcome::Skipped);
    }

    let lock_full_key = blocklist_mutex_key(destination.lock_key());
    let lock_token = Uuid::new_v4().to_string();
    if let Some(cache) = deps.lock_cache.as_deref() {
        match cache
            .set_if_absent(
                &lock_full_key,
                lock_token.clone(),
                SECURITY_BLOCKLIST_LOCK_TIMEOUT,
            )
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                tracing::debug!(
                    destination = destination.key(),
                    "SecurityBlocklistReconciler: destination locked by another pass; will retry in 1 minute"
                );
                return Ok(DestinationOutcome::Locked);
            }
            Err(err) => {
                tracing::warn!(
                    destination = destination.key(),
                    error = %err,
                    "SecurityBlocklistReconciler: could not acquire lock; will retry in 1 minute"
                );
                return Ok(DestinationOutcome::Locked);
            }
        }
    }

    let outcome = reconcile_locked(
        deps,
        project_id,
        destination,
        blocks,
        &ended_with_rows,
        &rows_by_block,
        now,
        held_back,
        pass_result,
    )
    .await;

    if let Some(cache) = deps.lock_cache.as_deref() {
        if let Err(err) = cache.delete_if_value(&lock_full_key, &lock_token).await {
            tracing::warn!(
                destination = destination.key(),
                error = %err,
                "SecurityBlocklistReconciler: could not release lock; it will expire automatically"
            );
        }
    }

    outcome
}

#[allow(clippy::too_many_arguments)]
fn is_destination_due(
    destination: &dyn DestinationAdapter,
    blocks: &[BlockRecord],
    ended: &[BlockRecord],
    rows_by_block: &HashMap<Uuid, EnforcementRow>,
    destination_confirmed_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    held_back: Option<&HashMap<Uuid, HeldBackReason>>,
    only_due: bool,
) -> bool {
    if destination.has_work_of_its_own(now) {
        return true;
    }

    let is_waiting = |row: &EnforcementRow| row.retry_at.is_some_and(|retry| retry > now);

    for block in blocks {
        let Some(row) = rows_by_block.get(&block.id) else {
            return true;
        };
        if row.state == enforcement_state::REMOVED {
            return true;
        }
        if is_waiting(row) {
            continue;
        }
        if !only_due
            || is_row_due(
                destination,
                row,
                destination_confirmed_at,
                held_back,
                block.id,
                now,
            )
        {
            return true;
        }
    }

    for block in ended {
        if let Some(row) = rows_by_block.get(&block.id) {
            if !is_waiting(row) {
                return true;
            }
        }
    }

    false
}

fn is_row_due(
    destination: &dyn DestinationAdapter,
    row: &EnforcementRow,
    destination_confirmed_at: Option<DateTime<Utc>>,
    held_back: Option<&HashMap<Uuid, HeldBackReason>>,
    block_id: Uuid,
    now: DateTime<Utc>,
) -> bool {
    if row.retry_at.is_some() || destination.reads_back_from_oneuptime() {
        return true;
    }
    if matches!(
        row.state.as_str(),
        enforcement_state::PENDING | enforcement_state::REMOVING
    ) {
        return true;
    }
    if let Some(hb_map) = held_back {
        let is_hb = hb_map.contains_key(&block_id);
        let says_hb = row.state == enforcement_state::FAILED
            && row
                .error
                .as_deref()
                .unwrap_or("")
                .starts_with(SECURITY_BLOCK_HELD_BACK_PREFIX);
        if is_hb != says_hb {
            return true;
        }
    }
    if row.state != enforcement_state::APPLIED {
        return false;
    }
    let confirmed_at =
        enforcement_confirmed_at(&row.state, row.last_confirmed_at, destination_confirmed_at);
    confirmed_at.is_none_or(|at| {
        now.timestamp_millis() - at.timestamp_millis()
            >= SECURITY_BLOCKLIST_READ_BACK_INTERVAL_IN_MS
    })
}

#[allow(clippy::too_many_arguments)]
async fn reconcile_locked(
    deps: &ReconcileDeps,
    project_id: Uuid,
    destination: &dyn DestinationAdapter,
    blocks: &[BlockRecord],
    ended: &[BlockRecord],
    rows_by_block: &HashMap<Uuid, EnforcementRow>,
    now: DateTime<Utc>,
    held_back: Option<&HashMap<Uuid, HeldBackReason>>,
    pass_result: &mut PassResult,
) -> Result<DestinationOutcome, String> {
    if let Err(err) = destination.prepare().await {
        let msg = format!(
            "{} is not ready to hold blocks: {}",
            destination.name(),
            err.message
        );
        let reason = SecurityBlockReason::frame_failure(
            reason_frames::NOT_READY,
            destination.name(),
            err.reason,
        );
        record_destination_failure(
            deps,
            project_id,
            destination,
            blocks,
            ended,
            rows_by_block,
            now,
            &msg,
            reason.as_ref(),
            pass_result,
        )
        .await?;
        return Ok(DestinationOutcome::Failed);
    }

    let (capacity, held) = match async {
        let cap = destination.capacity().await?;
        let held = destination.read_back().await?;
        Ok::<(DestinationCapacity, Vec<HeldItem>), DestinationError>((cap, held))
    }
    .await
    {
        Ok(pair) => pair,
        Err(err) => {
            let msg = format!("Could not read {}: {}", destination.name(), err.message);
            let reason = SecurityBlockReason::frame_failure(
                reason_frames::COULD_NOT_READ,
                destination.name(),
                err.reason,
            );
            record_destination_failure(
                deps,
                project_id,
                destination,
                blocks,
                ended,
                rows_by_block,
                now,
                &msg,
                reason.as_ref(),
                pass_result,
            )
            .await?;
            return Ok(DestinationOutcome::Failed);
        }
    };

    let plan = plan_destination(
        destination,
        blocks,
        rows_by_block,
        &held,
        &capacity,
        now,
        held_back,
    );

    let mut applied = Vec::new();
    let mut removed = Vec::new();
    let mut ends_moved = Vec::new();

    let write_res: Result<(), DestinationError> = async {
        if destination.has_update() && (!plan.to_add.is_empty() || !plan.to_remove.is_empty()) {
            let (a, r) = destination.update(&plan.to_add, &plan.to_remove).await?;
            applied = a;
            removed = r;
        } else {
            if !plan.to_remove.is_empty() {
                removed = destination.remove(&plan.to_remove).await?;
            }
            if !plan.to_add.is_empty() {
                applied = destination.apply(&plan.to_add).await?;
            }
        }
        if !plan.to_move_end.is_empty() && destination.supports_move_ends() {
            ends_moved = destination.move_ends(&plan.to_move_end).await?;
        }
        Ok(())
    }
    .await;

    if let Err(err) = write_res {
        let msg = format!("Could not write to {}: {}", destination.name(), err.message);
        let reason = SecurityBlockReason::frame_failure(
            reason_frames::COULD_NOT_WRITE,
            destination.name(),
            err.reason,
        );
        record_destination_failure(
            deps,
            project_id,
            destination,
            blocks,
            ended,
            rows_by_block,
            now,
            &msg,
            reason.as_ref(),
            pass_result,
        )
        .await?;
        return Ok(DestinationOutcome::Failed);
    }

    let (confirmed, read_back_error, read_back_reason) =
        if !plan.to_add.is_empty() || !plan.to_remove.is_empty() || !plan.to_move_end.is_empty() {
            match destination.read_back().await {
                Ok(items) => (Some(items), None, None),
                Err(err) => {
                    let msg = format!(
                        "Could not read {} back: {}",
                        destination.name(),
                        err.message
                    );
                    let reason = SecurityBlockReason::frame_failure(
                        reason_frames::COULD_NOT_READ_BACK,
                        destination.name(),
                        err.reason,
                    );
                    (None, Some(msg), reason)
                }
            }
        } else {
            (Some(held), None, None)
        };

    record_pass(
        deps,
        project_id,
        destination,
        blocks,
        ended,
        rows_by_block,
        now,
        &plan,
        &capacity,
        confirmed.as_deref(),
        read_back_error.as_deref(),
        read_back_reason.as_ref(),
        &applied,
        &removed,
        &ends_moved,
        pass_result,
    )
    .await?;

    Ok(DestinationOutcome::Done)
}

#[allow(clippy::too_many_arguments)]
async fn record_pass(
    deps: &ReconcileDeps,
    project_id: Uuid,
    destination: &dyn DestinationAdapter,
    blocks: &[BlockRecord],
    ended: &[BlockRecord],
    rows_by_block: &HashMap<Uuid, EnforcementRow>,
    now: DateTime<Utc>,
    plan: &DestinationPlan,
    capacity: &DestinationCapacity,
    confirmed: Option<&[HeldItem]>,
    read_back_error: Option<&str>,
    read_back_reason: Option<&SecurityBlockReason>,
    applied: &[WriteResult],
    removed: &[WriteResult],
    ends_moved: &[WriteResult],
    pass_result: &mut PassResult,
) -> Result<(), String> {
    let can_challenge = destination.can_challenge();
    let block_key = |block: &BlockRecord| -> String {
        let act = action_at(
            block.action,
            block.challenge_falls_back_to_block,
            can_challenge,
        );
        held_item_key(&block.value, act.as_str())
    };

    let confirmed_by_key: HashMap<String, &HeldItem> = confirmed
        .unwrap_or(&[])
        .iter()
        .map(|item| (held_item_key(&item.value, &item.action), item))
        .collect();
    let applied_by_key: HashMap<String, &WriteResult> = applied
        .iter()
        .map(|r| (held_item_key(&r.value, &r.action), r))
        .collect();
    let removed_by_key: HashMap<String, &WriteResult> = removed
        .iter()
        .map(|r| (held_item_key(&r.value, &r.action), r))
        .collect();
    let ends_moved_by_key: HashMap<String, &WriteResult> = ends_moved
        .iter()
        .map(|r| (held_item_key(&r.value, &r.action), r))
        .collect();

    let full_reason = capacity.full_reason.clone().unwrap_or_else(|| {
        format!(
            "{} is full ({})",
            destination.name(),
            capacity.limit.unwrap_or(0)
        )
    });

    let active_keys: HashSet<String> = blocks
        .iter()
        .filter(|b| !plan.held_back.contains_key(&b.id))
        .map(&block_key)
        .collect();

    let mut confirmations_by_time: HashMap<i64, Vec<Uuid>> = HashMap::new();
    let mut confirmed_ids: Vec<Uuid> = Vec::new();
    let mut min_confirmed_at: Option<DateTime<Utc>> = None;

    for block in blocks {
        if plan.waiting.contains(&block.id) {
            continue;
        }
        let key = block_key(block);
        let row = rows_by_block.get(&block.id);

        let target = if let Some(hb) = plan.held_back.get(&block.id) {
            RowTarget {
                state: enforcement_state::FAILED,
                error: Some(hb.error.clone()),
                error_reason: hb.reason.clone(),
                provider_ref: None,
                applied_at: None,
                last_confirmed_at: None,
                failed_attempts: 0,
                retry_at: None,
            }
        } else if let Some(reason) = plan.unsupported.get(&block.id) {
            RowTarget {
                state: enforcement_state::FAILED,
                error: Some(format!("Not applied: {reason}")),
                error_reason: SecurityBlockReason::frame(
                    reason_frames::NOT_APPLIED,
                    plan.unsupported_sentences.get(&block.id).cloned(),
                ),
                provider_ref: None,
                applied_at: None,
                last_confirmed_at: None,
                failed_attempts: 0,
                retry_at: None,
            }
        } else if plan.overflow.contains(&block.id) {
            RowTarget {
                state: enforcement_state::FAILED,
                error: Some(format!("Not applied: {full_reason}")),
                error_reason: SecurityBlockReason::frame(
                    reason_frames::NOT_APPLIED,
                    capacity.full_sentence.clone(),
                ),
                provider_ref: None,
                applied_at: None,
                last_confirmed_at: None,
                failed_attempts: 0,
                retry_at: None,
            }
        } else if let Some(item) = confirmed_by_key
            .get(&key)
            .copied()
            .filter(|it| !is_confirmed_before_block(it.confirmed_at, block.created_at))
        {
            let prov_ref = item
                .provider_ref
                .clone()
                .or_else(|| {
                    applied_by_key
                        .get(&key)
                        .and_then(|r| r.provider_ref.clone())
                })
                .or_else(|| row.and_then(|r| r.provider_ref.clone()));
            let update_err = ends_moved_by_key.get(&key).filter(|u| !u.is_done).map(|u| {
                format!(
                    "Its end at {} was not moved: {}",
                    destination.name(),
                    u.error
                        .as_deref()
                        .unwrap_or(&format!("{} refused it", destination.name()))
                )
            });
            if let Some(not_in_force) = &item.not_in_force_reason {
                RowTarget {
                    state: enforcement_state::FAILED,
                    error: Some(not_in_force.clone()),
                    error_reason: item.not_in_force_sentence.clone(),
                    provider_ref: Some(prov_ref),
                    applied_at: None,
                    last_confirmed_at: None,
                    failed_attempts: 0,
                    retry_at: None,
                }
            } else if item.is_propagating {
                RowTarget {
                    state: enforcement_state::PENDING,
                    error: update_err,
                    error_reason: None,
                    provider_ref: Some(prov_ref),
                    applied_at: None,
                    last_confirmed_at: None,
                    failed_attempts: 0,
                    retry_at: None,
                }
            } else {
                let conf_at = item.confirmed_at.unwrap_or(now);
                let app_at = row.and_then(|r| r.applied_at).unwrap_or(conf_at);
                RowTarget {
                    state: enforcement_state::APPLIED,
                    error: update_err,
                    error_reason: None,
                    provider_ref: Some(prov_ref),
                    applied_at: Some(app_at),
                    last_confirmed_at: Some(conf_at),
                    failed_attempts: 0,
                    retry_at: None,
                }
            }
        } else if let Some(app_res) = applied_by_key.get(&key).filter(|r| !r.is_done) {
            let attempts = row.map_or(0, |r| r.failed_attempts) + 1;
            RowTarget {
                state: enforcement_state::FAILED,
                error: Some(format!(
                    "Not applied: {}",
                    app_res
                        .error
                        .as_deref()
                        .unwrap_or(&format!("{} refused it", destination.name()))
                )),
                error_reason: SecurityBlockReason::frame(
                    reason_frames::NOT_APPLIED,
                    app_res.error_sentence.clone(),
                ),
                provider_ref: None,
                applied_at: None,
                last_confirmed_at: None,
                failed_attempts: attempts,
                retry_at: Some(now + ChronoDuration::milliseconds(retry_delay_ms(attempts))),
            }
        } else if confirmed.is_none() {
            let attempts = row.map_or(0, |r| r.failed_attempts) + 1;
            let state = if row.is_some_and(|r| r.state == enforcement_state::APPLIED) {
                enforcement_state::APPLIED
            } else {
                enforcement_state::PENDING
            };
            RowTarget {
                state,
                error: read_back_error.map(str::to_string),
                error_reason: read_back_reason.cloned(),
                provider_ref: None,
                applied_at: None,
                last_confirmed_at: None,
                failed_attempts: attempts,
                retry_at: Some(now + ChronoDuration::milliseconds(retry_delay_ms(attempts))),
            }
        } else {
            RowTarget {
                state: enforcement_state::PENDING,
                error: None,
                error_reason: None,
                provider_ref: None,
                applied_at: None,
                last_confirmed_at: None,
                failed_attempts: 0,
                retry_at: None,
            }
        };

        match target.state {
            enforcement_state::APPLIED => pass_result.applied += 1,
            enforcement_state::PENDING => pass_result.pending += 1,
            enforcement_state::FAILED => pass_result.failed += 1,
            _ => {}
        }

        let row_id = write_row(
            deps,
            project_id,
            destination,
            block,
            row,
            &target,
            now,
            Some(&mut confirmations_by_time),
        )
        .await?;

        if let (Some(rid), Some(conf_at)) = (row_id, target.last_confirmed_at) {
            if target.state == enforcement_state::APPLIED {
                confirmed_ids.push(rid);
                if min_confirmed_at.is_none_or(|prev| conf_at < prev) {
                    min_confirmed_at = Some(conf_at);
                }
            }
        }
    }

    for block in ended {
        let Some(row) = rows_by_block.get(&block.id) else {
            continue;
        };
        let key = block_key(block);
        let target = if active_keys.contains(&key)
            || (confirmed.is_some() && !confirmed_by_key.contains_key(&key))
        {
            pass_result.removed += 1;
            RowTarget {
                state: enforcement_state::REMOVED,
                error: None,
                error_reason: None,
                provider_ref: None,
                applied_at: None,
                last_confirmed_at: None,
                failed_attempts: 0,
                retry_at: None,
            }
        } else {
            let removal = removed_by_key.get(&key).copied();
            let failed = confirmed.is_none() || removal.is_some_and(|r| !r.is_done);
            let attempts = if failed { row.failed_attempts + 1 } else { 0 };
            if failed {
                pass_result.failed += 1;
            } else {
                pass_result.pending += 1;
            }
            let (error, error_reason) = if confirmed.is_none() {
                (
                    read_back_error.map(str::to_string),
                    read_back_reason.cloned(),
                )
            } else if let Some(rem) = removal.filter(|r| !r.is_done) {
                (
                    Some(format!(
                        "Not removed: {}",
                        rem.error
                            .as_deref()
                            .unwrap_or(&format!("{} refused it", destination.name()))
                    )),
                    SecurityBlockReason::frame(
                        reason_frames::NOT_REMOVED,
                        rem.error_sentence.clone(),
                    ),
                )
            } else {
                (None, None)
            };
            RowTarget {
                state: enforcement_state::REMOVING,
                error,
                error_reason,
                provider_ref: None,
                applied_at: None,
                last_confirmed_at: None,
                failed_attempts: attempts,
                retry_at: failed
                    .then(|| now + ChronoDuration::milliseconds(retry_delay_ms(attempts))),
            }
        };

        let _ = write_row(
            deps,
            project_id,
            destination,
            block,
            Some(row),
            &target,
            now,
            Some(&mut confirmations_by_time),
        )
        .await?;
    }

    for (ms, ids) in confirmations_by_time {
        if let Some(dt) = DateTime::<Utc>::from_timestamp_millis(ms) {
            confirm_by_ids(&deps.pool, &ids, dt).await?;
        }
    }

    if let (Some(_), Some(conf_at)) = (confirmed, min_confirmed_at) {
        if !confirmed_ids.is_empty() {
            confirm_destination(
                &deps.pool,
                project_id,
                destination.key(),
                &confirmed_ids,
                conf_at,
                SECURITY_BLOCKLIST_CONFIRMATION_REFRESH_IN_MS,
            )
            .await?;
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn record_destination_failure(
    deps: &ReconcileDeps,
    project_id: Uuid,
    destination: &dyn DestinationAdapter,
    blocks: &[BlockRecord],
    ended: &[BlockRecord],
    rows_by_block: &HashMap<Uuid, EnforcementRow>,
    now: DateTime<Utc>,
    error: &str,
    error_reason: Option<&SecurityBlockReason>,
    pass_result: &mut PassResult,
) -> Result<(), String> {
    tracing::warn!("SecurityBlocklistReconciler: {error}");

    for (is_ended, block) in blocks
        .iter()
        .map(|b| (false, b))
        .chain(ended.iter().map(|b| (true, b)))
    {
        let row = rows_by_block.get(&block.id);
        if is_ended && row.is_none() {
            continue;
        }
        let attempts = row.map_or(0, |r| r.failed_attempts) + 1;
        let state = if is_ended {
            enforcement_state::REMOVING
        } else {
            match row.map(|r| r.state.as_str()) {
                Some(enforcement_state::APPLIED) => enforcement_state::APPLIED,
                Some(enforcement_state::FAILED) => enforcement_state::FAILED,
                Some(enforcement_state::REMOVING) => enforcement_state::REMOVING,
                _ => enforcement_state::PENDING,
            }
        };
        pass_result.failed += 1;
        let target = RowTarget {
            state,
            error: Some(error.to_string()),
            error_reason: error_reason.cloned(),
            provider_ref: None,
            applied_at: None,
            last_confirmed_at: None,
            failed_attempts: attempts,
            retry_at: Some(now + ChronoDuration::milliseconds(retry_delay_ms(attempts))),
        };
        let _ = write_row(
            deps,
            project_id,
            destination,
            block,
            row,
            &target,
            now,
            None,
        )
        .await?;
    }
    Ok(())
}

async fn settle_gone_destinations(
    pool: &PgPool,
    found: &DestinationsFound,
    rows: &[EnforcementRow],
) -> Result<u64, String> {
    let active_keys: HashSet<&str> = found.destinations.iter().map(|d| d.key()).collect();
    let unlisted: HashSet<&str> = found.failed_providers.iter().copied().collect();
    let mut removed_count = 0_u64;

    for row in rows {
        if row.destination_key.is_empty()
            || active_keys.contains(row.destination_key.as_str())
            || unlisted.contains(row.provider.as_str())
            || row.state == enforcement_state::REMOVED
        {
            continue;
        }
        let label = if row.destination_name.is_empty() {
            "The destination"
        } else {
            row.destination_name.as_str()
        };
        let error = format!("{label} no longer enforces the blocklist.");
        let reason_json = (!row.destination_name.is_empty()).then(|| {
            SecurityBlockReason::with_values(
                reason_frames::NO_LONGER_ENFORCES,
                [("destination", row.destination_name.as_str())],
            )
            .to_json()
        });
        sqlx::query(
            r#"UPDATE "SecurityBlockEnforcement"
               SET "state" = 'Removed',
                   "error" = $1,
                   "errorReason" = $2,
                   "retryAt" = NULL,
                   "updatedAt" = NOW()
               WHERE "_id" = $3"#,
        )
        .bind(&error)
        .bind(reason_json)
        .bind(row.id)
        .execute(pool)
        .await
        .map_err(|e| format!("Failed to settle gone destination enforcement: {e}"))?;
        removed_count += 1;
    }
    Ok(removed_count)
}

#[allow(clippy::too_many_arguments)]
async fn write_row(
    deps: &ReconcileDeps,
    project_id: Uuid,
    destination: &dyn DestinationAdapter,
    block: &BlockRecord,
    row: Option<&EnforcementRow>,
    target: &RowTarget,
    now: DateTime<Utc>,
    confirmations: Option<&mut HashMap<i64, Vec<Uuid>>>,
) -> Result<Option<Uuid>, String> {
    let trimmed_error: Option<String> = target
        .error
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(500).collect());
    let reason_json: Option<Value> = target
        .error_reason
        .as_ref()
        .map(SecurityBlockReason::to_json);
    let dest_name: String = destination.name().chars().take(100).collect();

    let row_id = if let Some(existing) = row {
        let mut state_changed = existing.state != target.state;
        let err_changed = existing.error.as_deref() != trimmed_error.as_deref();
        let reason_changed = existing.error_reason != reason_json;
        let next_pref: Option<String> = match &target.provider_ref {
            Some(opt) => opt
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(|s| s.chars().take(100).collect()),
            None => existing.provider_ref.clone(),
        };
        let pref_changed = target.provider_ref.is_some() && existing.provider_ref != next_pref;
        let next_applied_at = match target.applied_at {
            Some(dt) => Some(dt),
            None => existing.applied_at,
        };
        let applied_changed = target.applied_at.is_some() && existing.applied_at != next_applied_at;
        let attempts_changed = existing.failed_attempts != target.failed_attempts;
        let retry_changed = existing.retry_at != target.retry_at;

        let non_confirm_changed = state_changed
            || err_changed
            || reason_changed
            || pref_changed
            || applied_changed
            || attempts_changed
            || retry_changed;

        let confirm_changed = if let Some(conf_at) = target.last_confirmed_at {
            state_changed
                || existing.last_confirmed_at.is_none()
                || (non_confirm_changed
                    && existing.last_confirmed_at.is_some_and(|prev| {
                        conf_at.timestamp_millis() - prev.timestamp_millis()
                            >= SECURITY_BLOCKLIST_CONFIRMATION_REFRESH_IN_MS
                    }))
        } else {
            false
        };

        if !non_confirm_changed && confirm_changed {
            if let (Some(conf_map), Some(conf_at)) = (confirmations, target.last_confirmed_at) {
                conf_map
                    .entry(conf_at.timestamp_millis())
                    .or_default()
                    .push(existing.id);
            } else if let Some(conf_at) = target.last_confirmed_at {
                confirm_by_ids(&deps.pool, &[existing.id], conf_at).await?;
            }
        } else if non_confirm_changed {
            let next_last_confirmed = if confirm_changed {
                target.last_confirmed_at
            } else {
                existing.last_confirmed_at
            };
            sqlx::query(
                r#"UPDATE "SecurityBlockEnforcement"
                   SET "state" = $1,
                       "error" = $2,
                       "errorReason" = $3,
                       "providerRef" = $4,
                       "appliedAt" = $5,
                       "lastConfirmedAt" = $6,
                       "failedAttempts" = $7,
                       "retryAt" = $8,
                       "updatedAt" = NOW()
                   WHERE "_id" = $9"#,
            )
            .bind(target.state)
            .bind(trimmed_error.as_deref())
            .bind(&reason_json)
            .bind(next_pref.as_deref())
            .bind(next_applied_at)
            .bind(next_last_confirmed)
            .bind(target.failed_attempts)
            .bind(target.retry_at)
            .bind(existing.id)
            .execute(&deps.pool)
            .await
            .map_err(|e| format!("Failed to update SecurityBlockEnforcement: {e}"))?;
        }
        let _ = &mut state_changed;
        Some(existing.id)
    } else {
        let new_id = Uuid::new_v4();
        let pref: Option<String> = target
            .provider_ref
            .as_ref()
            .and_then(|opt| opt.as_deref())
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(100).collect());
        sqlx::query(
            r#"INSERT INTO "SecurityBlockEnforcement" (
                   "_id", "projectId", "securityBlockId", "destinationKey", "destinationName",
                   "provider", "connectionId", "state", "appliedAt", "lastConfirmedAt",
                   "providerRef", "error", "errorReason", "failedAttempts", "retryAt",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES (
                   $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15,
                   1, 'System', NOW(), NOW()
               )"#,
        )
        .bind(new_id)
        .bind(project_id)
        .bind(block.id)
        .bind(destination.key())
        .bind(&dest_name)
        .bind(destination.provider())
        .bind(destination.connection_id())
        .bind(target.state)
        .bind(target.applied_at)
        .bind(target.last_confirmed_at)
        .bind(pref.as_deref())
        .bind(trimmed_error.as_deref())
        .bind(&reason_json)
        .bind(target.failed_attempts)
        .bind(target.retry_at)
        .execute(&deps.pool)
        .await
        .map_err(|e| format!("Failed to insert SecurityBlockEnforcement: {e}"))?;
        Some(new_id)
    };

    // Write once to the case timeline when a destination first holds or first fails a block.
    let was_applied = row.is_some_and(|r| r.state == enforcement_state::APPLIED);
    let was_failed = row.is_some_and(|r| r.state == enforcement_state::FAILED);
    let had_applied_at = row.is_some_and(|r| r.applied_at.is_some());

    if let Some(case_id) = block.security_case_id {
        let pid_str = project_id.to_string();
        let cid_str = case_id.to_string();
        if target.state == enforcement_state::APPLIED && !was_applied && !had_applied_at {
            let markdown = block_enforced_markdown(&block.value, destination.name());
            write_timeline(
                deps.service.as_ref(),
                Some(&deps.pool),
                &TimelineLine {
                    project_id: &pid_str,
                    security_case_id: Some(&cid_str),
                    markdown: &markdown,
                    color: COLOR_ENFORCED,
                    user_id: None,
                    posted_at: Some(now),
                },
            )
            .await;
        } else if target.state == enforcement_state::FAILED
            && !was_failed
            && block.state == "Active"
        {
            let markdown = block_not_applied_markdown(
                &block.value,
                destination.name(),
                target.error.as_deref().unwrap_or(""),
            );
            write_timeline(
                deps.service.as_ref(),
                Some(&deps.pool),
                &TimelineLine {
                    project_id: &pid_str,
                    security_case_id: Some(&cid_str),
                    markdown: &markdown,
                    color: COLOR_NOT_APPLIED,
                    user_id: None,
                    posted_at: Some(now),
                },
            )
            .await;
        }
    }

    Ok(row_id)
}
