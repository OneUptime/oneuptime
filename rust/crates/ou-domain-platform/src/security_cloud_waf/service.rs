//! Cloud WAF setup, check, put-back, removal, and access-check service (`SecurityBlockCloudWafs.ts`).

use super::aws::{rule_details_json, AwsWafBlocklistGroup, AwsWafRuleState};
use super::azure::{AzureWafPolicyBlocklist, AzureWafState, PermissionCheck};
use super::gcp::{CloudArmorPolicyBlocklist, CloudArmorState};
use super::types::{
    aws_waf_blocklist_sets, azure_waf_policy_access_command, cloud_armor_policy_access_command,
    parse_aws_waf_arn, parse_azure_waf_policy_id, parse_cloud_armor_policy_id, project_suffix,
    AwsWafArn, AwsWafRuleNames, AzureWafPolicyRef, AzureWafRuleDetails, ClientAddress,
    CloudArmorGroupNames, CloudArmorMode, CloudArmorPolicyRef, CloudArmorRuleDetails,
    CloudWafLeftItem, CloudWafLeftKind, CloudWafStatus, SecurityBlockReason,
    CLOUD_WAF_MESSAGE_MAX_LENGTH,
};
use crate::security_data_hooks::security_blocklist_jobs::queue_reconcile;
use chrono::{DateTime, Utc};
use ou_cache::{AtomicCacheBackend, CacheBackend};
use ou_domain_core::cloud_savings::cloud::ConnectionSettings;
use ou_domain_core::cloud_savings::clouds::Clouds;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Lock namespace shared with the blocklist reconciler (`SECURITY_BLOCKLIST_LOCK_NAMESPACE`).
pub const SECURITY_BLOCKLIST_LOCK_NAMESPACE: &str = "SecurityBlocklistReconciler";
/// Lock TTL (`SECURITY_BLOCKLIST_LOCK_TIMEOUT_IN_MS`).
pub const SECURITY_BLOCKLIST_LOCK_TIMEOUT: Duration = Duration::from_secs(180);
/// Wait timeout for Cloud WAF routes (`CLOUD_WAF_LOCK_WAIT_IN_MS`).
pub const CLOUD_WAF_LOCK_WAIT: Duration = Duration::from_secs(30);
/// Status refresh staleness window (`AWS_WAF_STATUS_REFRESH_IN_MS`).
pub const CLOUD_WAF_STATUS_REFRESH: Duration = Duration::from_secs(5 * 60);
/// Connection config field key (`WAF_BLOCKLIST_FIELD_KEY`).
pub const WAF_BLOCKLIST_FIELD_KEY: &str = "wafBlocklist";

/// Error returned by `SecurityBlockCloudWafs` operations (mapped to HTTP 400 `BadDataException`).
#[derive(Debug, Clone)]
pub enum CloudWafServiceError {
    /// User-facing `BadDataException` message.
    BadData(String),
    /// Unexpected database failure.
    Database(String),
}

impl CloudWafServiceError {
    /// Human-readable error message.
    pub fn message(&self) -> &str {
        match self {
            Self::BadData(m) | Self::Database(m) => m,
        }
    }
}

/// Dependencies needed to execute Cloud WAF operations against Postgres, cache, and clouds.
#[derive(Clone)]
pub struct CloudWafContext<'a> {
    /// PostgreSQL pool.
    pub pool: &'a PgPool,
    /// Shared cache backend (for `queue_reconcile`).
    pub cache: Option<&'a dyn CacheBackend>,
    /// Atomic lock backend (for `with_lock` mutexes).
    pub lock_cache: Option<&'a dyn AtomicCacheBackend>,
    /// Cloud API client (`AWS`, `Azure`, `GCP`).
    pub clouds: Arc<Clouds>,
    /// Primary `ENCRYPTION_SECRET`.
    pub encryption_secret: &'a str,
    /// Optional previous `ENCRYPTION_SECRET_PREVIOUS`.
    pub previous_encryption_secret: Option<&'a str>,
}

impl std::fmt::Debug for CloudWafContext<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloudWafContext")
            .field("has_cache", &self.cache.is_some())
            .field("has_lock_cache", &self.lock_cache.is_some())
            .field("is_local", &self.clouds.is_local())
            .finish_non_exhaustive()
    }
}

/// Stored row from `"SecurityBlockCloudWaf"`.
#[derive(Debug, Clone)]
pub struct CloudWafRow {
    /// Row UUID.
    pub id: Uuid,
    /// Project UUID.
    pub project_id: Uuid,
    /// Cloud connection UUID.
    pub cloud_connection_id: Option<Uuid>,
    /// `"aws"`, `"azure"`, or `"gcp"`.
    pub cloud_provider: String,
    /// ARN / ARM ID / Cloud Armor relative ID.
    pub waf_id: String,
    /// Display name.
    pub name: String,
    /// Region.
    pub region: String,
    /// Stored `clientAddress`.
    pub client_address: ClientAddress,
    /// Stored `status`.
    pub status: String,
    /// Stored `statusMessage`.
    pub status_message: Option<String>,
    /// Stored `statusReason`.
    pub status_reason: Option<Value>,
    /// Stored `ruleDetails`.
    pub rule_details: Option<Value>,
    /// Stored `checkedAt`.
    pub checked_at: Option<DateTime<Utc>>,
}

impl CloudWafRow {
    /// Serializes the response shape returned by `POST /check` and `POST /put-back`.
    pub fn to_api_json(&self) -> Value {
        json!({
            "_id": self.id.to_string(),
            "status": if self.status.is_empty() { Value::Null } else { json!(self.status) },
            "statusMessage": self.status_message.as_deref().filter(|s| !s.is_empty()).map(|s| json!(s)).unwrap_or(Value::Null),
            "statusReason": self.status_reason.clone().unwrap_or(Value::Null),
            "ruleDetails": self.rule_details.clone().unwrap_or(Value::Null),
            "checkedAt": self.checked_at.map(|d| json!(d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))).unwrap_or(Value::Null),
        })
    }
}

/// Result of `check_access` (`SecurityBlockCloudWafAccess`).
#[derive(Debug, Clone)]
pub struct CloudWafAccessResult {
    /// Permission checks.
    pub checks: Vec<PermissionCheck>,
    /// True when every required permission is granted.
    pub is_granted: bool,
    /// Shell snippet granting the required permissions.
    pub command: String,
    /// `"azure"` or `"gcp"`.
    pub shell: &'static str,
}

/// Whether `config["wafBlocklist"]` enables WAF blocking (`isCloudConnectionWafBlocklistOn`).
pub fn is_waf_blocklist_on(config: Option<&Value>) -> bool {
    matches!(
        config
            .and_then(|c| c.get(WAF_BLOCKLIST_FIELD_KEY))
            .and_then(Value::as_str),
        Some("rule" | "code")
    )
}

/// Whether `config["wafBlocklist"]` tells OneUptime to add its own rule
/// (`doesCloudConnectionWafBlocklistAddRule`).
pub fn does_waf_blocklist_add_rule(config: Option<&Value>) -> bool {
    config
        .and_then(|c| c.get(WAF_BLOCKLIST_FIELD_KEY))
        .and_then(Value::as_str)
        == Some("rule")
}

/// Shared lock key for an Azure WAF policy (`AzureWafBlockDestination.getLockKey`).
pub fn azure_waf_lock_key(project_id: Uuid, policy: &AzureWafPolicyRef) -> String {
    format!("AzureWaf:{project_id}:{}", policy.id.to_lowercase())
}

/// Shared lock key for Cloud Armor policies in one GCP project (`CloudArmorBlockDestination.getLockKey`).
pub fn cloud_armor_lock_key(project_id: Uuid, policy: &CloudArmorPolicyRef) -> String {
    format!("CloudArmor:{project_id}:{}", policy.project)
}

/// Valkey / atomic cache mutex key compatible with Node's `redis-semaphore`.
pub fn blocklist_mutex_key(key: &str) -> String {
    format!("mutex:{SECURITY_BLOCKLIST_LOCK_NAMESPACE}-{key}")
}

async fn with_lock<T, F, Fut>(
    lock_cache: Option<&dyn AtomicCacheBackend>,
    is_local: bool,
    key: &str,
    run: F,
) -> Result<T, CloudWafServiceError>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<T, CloudWafServiceError>>,
{
    let Some(backend) = lock_cache else {
        return run().await;
    };
    let full_key = blocklist_mutex_key(key);
    let token = Uuid::new_v4().to_string();
    let max_wait = if is_local {
        Duration::from_millis(200)
    } else {
        CLOUD_WAF_LOCK_WAIT
    };
    let retry_step = if is_local {
        Duration::from_millis(25)
    } else {
        Duration::from_secs(1)
    };
    let deadline = Instant::now() + max_wait;
    let mut acquired = false;
    loop {
        match backend
            .set_if_absent(&full_key, token.clone(), SECURITY_BLOCKLIST_LOCK_TIMEOUT)
            .await
        {
            Ok(true) => {
                acquired = true;
                break;
            }
            Ok(false) => {
                if Instant::now() >= deadline {
                    break;
                }
                tokio::time::sleep(retry_step).await;
            }
            Err(err) => {
                tracing::warn!("SecurityBlockCloudWafs: could not take the lock of {key}. {err}");
                break;
            }
        }
    }
    if !acquired {
        return Err(CloudWafServiceError::BadData(
            "OneUptime is writing this WAF right now. Try again in a minute.".to_string(),
        ));
    }
    let outcome = run().await;
    if let Err(err) = backend.delete_if_value(&full_key, &token).await {
        tracing::warn!(
            "SecurityBlockCloudWafs: could not give back the lock of {key}; it runs out by itself. {err}"
        );
    }
    outcome
}

/// Loads all non-deleted `SecurityBlockCloudWaf` rows for a project.
pub async fn load_project_cloud_wafs(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<CloudWafRow>, CloudWafServiceError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "cloudConnectionId", "cloudProvider", "wafId",
                  "name", "region", "clientAddress", "status", "statusMessage",
                  "statusReason", "ruleDetails", "checkedAt"
           FROM "SecurityBlockCloudWaf"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT 500"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| CloudWafServiceError::Database(e.to_string()))?;

    Ok(rows.into_iter().map(row_from_pg).collect())
}

fn row_from_pg(r: sqlx::postgres::PgRow) -> CloudWafRow {
    let client_addr: Option<String> = r.try_get("clientAddress").ok().flatten();
    CloudWafRow {
        id: r.try_get("_id").unwrap_or_default(),
        project_id: r.try_get("projectId").unwrap_or_default(),
        cloud_connection_id: r.try_get("cloudConnectionId").ok().flatten(),
        cloud_provider: r
            .try_get::<Option<String>, _>("cloudProvider")
            .ok()
            .flatten()
            .unwrap_or_default(),
        waf_id: r
            .try_get::<Option<String>, _>("wafId")
            .ok()
            .flatten()
            .unwrap_or_default(),
        name: r
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_default(),
        region: r
            .try_get::<Option<String>, _>("region")
            .ok()
            .flatten()
            .unwrap_or_default(),
        client_address: ClientAddress::parse_or_default(client_addr.as_deref()),
        status: r
            .try_get::<Option<String>, _>("status")
            .ok()
            .flatten()
            .unwrap_or_default(),
        status_message: r.try_get("statusMessage").ok().flatten(),
        status_reason: r.try_get("statusReason").ok().flatten(),
        rule_details: r.try_get("ruleDetails").ok().flatten(),
        checked_at: r.try_get("checkedAt").ok().flatten(),
    }
}

async fn load_row(
    pool: &PgPool,
    project_id: Uuid,
    cloud_waf_id: Uuid,
) -> Result<CloudWafRow, CloudWafServiceError> {
    let row = sqlx::query(
        r#"SELECT "_id", "projectId", "cloudConnectionId", "cloudProvider", "wafId",
                  "name", "region", "clientAddress", "status", "statusMessage",
                  "statusReason", "ruleDetails", "checkedAt"
           FROM "SecurityBlockCloudWaf"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(cloud_waf_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| CloudWafServiceError::Database(e.to_string()))?;

    row.map(row_from_pg).ok_or_else(|| {
        CloudWafServiceError::BadData("This WAF no longer enforces your blocklist.".to_string())
    })
}

/// Loaded `CloudConnection` row with decrypted `ConnectionSettings`.
#[derive(Debug, Clone)]
pub struct LoadedConnection {
    /// Connection UUID.
    pub id: Uuid,
    /// Provider (`"aws"`, `"azure"`, `"gcp"`).
    pub provider: String,
    /// Raw `config` JSON.
    pub config: Option<Value>,
    /// Decrypted `ConnectionSettings`.
    pub settings: ConnectionSettings,
}

/// Loads and decrypts one `CloudConnection` row for `project_id`.
pub async fn load_connection(
    ctx: &CloudWafContext<'_>,
    project_id: Uuid,
    connection_id: Option<Uuid>,
    missing_message: &str,
) -> Result<LoadedConnection, CloudWafServiceError> {
    let Some(conn_id) = connection_id else {
        return Err(CloudWafServiceError::BadData(missing_message.to_string()));
    };
    let row = sqlx::query(
        r#"SELECT "_id", "provider", "config", "secrets"
           FROM "CloudConnection"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(conn_id)
    .bind(project_id)
    .fetch_optional(ctx.pool)
    .await
    .map_err(|e| CloudWafServiceError::Database(e.to_string()))?;

    let Some(row) = row else {
        return Err(CloudWafServiceError::BadData(missing_message.to_string()));
    };
    let provider: String = row
        .try_get::<Option<String>, _>("provider")
        .ok()
        .flatten()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    let config: Option<Value> = row.try_get("config").ok().flatten();
    let secrets_text: String = row
        .try_get::<Option<String>, _>("secrets")
        .ok()
        .flatten()
        .unwrap_or_default();
    let settings = ConnectionSettings::from_row(
        project_id,
        conn_id,
        &provider,
        config.as_ref(),
        &secrets_text,
        ctx.encryption_secret,
        ctx.previous_encryption_secret,
    )
    .map_err(|e| CloudWafServiceError::BadData(e.message))?;

    Ok(LoadedConnection {
        id: conn_id,
        provider,
        config,
        settings,
    })
}

/// Persists updated Cloud WAF status, message, reason, and `ruleDetails` (`recordCloudWafState`).
#[allow(clippy::too_many_arguments)]
pub async fn record_cloud_waf_state(
    pool: &PgPool,
    row: &mut CloudWafRow,
    status: CloudWafStatus,
    message: &str,
    reason: Option<Option<&SecurityBlockReason>>,
    details: &Value,
    now: DateTime<Utc>,
    is_forced: bool,
) -> Result<(), CloudWafServiceError> {
    let trimmed_msg: String = message.chars().take(CLOUD_WAF_MESSAGE_MAX_LENGTH).collect();
    let reason_json = reason.map(|opt| opt.map(SecurityBlockReason::to_json));
    let is_changed = row.status != status.as_str()
        || row.status_message.as_deref().unwrap_or("") != trimmed_msg
        || row.rule_details.as_ref() != Some(details)
        || reason_json
            .as_ref()
            .is_some_and(|next| row.status_reason.as_ref() != next.as_ref());
    let is_stale = row.checked_at.is_none_or(|prev| {
        now.signed_duration_since(prev)
            .to_std()
            .is_ok_and(|d| d >= CLOUD_WAF_STATUS_REFRESH)
    });
    if !is_changed && !is_stale && !is_forced {
        return Ok(());
    }

    let msg_col: Option<&str> = (!trimmed_msg.is_empty()).then_some(trimmed_msg.as_str());
    match &reason_json {
        Some(next_reason) => {
            sqlx::query(
                r#"UPDATE "SecurityBlockCloudWaf"
                   SET "status" = $1,
                       "statusMessage" = $2,
                       "ruleDetails" = $3,
                       "checkedAt" = $4,
                       "statusReason" = $5,
                       "updatedAt" = $4
                   WHERE "_id" = $6"#,
            )
            .bind(status.as_str())
            .bind(msg_col)
            .bind(details)
            .bind(now)
            .bind(next_reason)
            .bind(row.id)
            .execute(pool)
            .await
            .map_err(|e| CloudWafServiceError::Database(e.to_string()))?;
            row.status_reason = next_reason.clone();
        }
        None => {
            sqlx::query(
                r#"UPDATE "SecurityBlockCloudWaf"
                   SET "status" = $1,
                       "statusMessage" = $2,
                       "ruleDetails" = $3,
                       "checkedAt" = $4,
                       "updatedAt" = $4
                   WHERE "_id" = $5"#,
            )
            .bind(status.as_str())
            .bind(msg_col)
            .bind(details)
            .bind(now)
            .bind(row.id)
            .execute(pool)
            .await
            .map_err(|e| CloudWafServiceError::Database(e.to_string()))?;
        }
    }

    row.status = status.as_str().to_string();
    row.status_message = msg_col.map(str::to_string);
    row.rule_details = Some(details.clone());
    row.checked_at = Some(now);
    Ok(())
}

/// Persists an `AzureWafState` onto its `SecurityBlockCloudWaf` row (`recordAzureWafState`).
pub async fn record_azure_waf_state(
    pool: &PgPool,
    row: &mut CloudWafRow,
    state: &AzureWafState,
    now: DateTime<Utc>,
    is_forced: bool,
) -> Result<(), CloudWafServiceError> {
    let message = state
        .reason
        .as_ref()
        .map(SecurityBlockReason::fill_english)
        .unwrap_or_default();
    record_cloud_waf_state(
        pool,
        row,
        state.status,
        &message,
        Some(state.reason.as_ref()),
        &state.details.to_json(),
        now,
        is_forced,
    )
    .await
}

/// Persists a `CloudArmorState` onto its `SecurityBlockCloudWaf` row (`recordCloudArmorState`).
pub async fn record_cloud_armor_state(
    pool: &PgPool,
    row: &mut CloudWafRow,
    state: &CloudArmorState,
    now: DateTime<Utc>,
    is_forced: bool,
) -> Result<(), CloudWafServiceError> {
    let message = state
        .reason
        .as_ref()
        .map(SecurityBlockReason::fill_english)
        .unwrap_or_default();
    record_cloud_waf_state(
        pool,
        row,
        state.status,
        &message,
        Some(state.reason.as_ref()),
        &state.details.to_json(),
        now,
        is_forced,
    )
    .await
}

async fn record_failure(
    pool: &PgPool,
    row: &mut CloudWafRow,
    message: &str,
    reason: Option<&SecurityBlockReason>,
) -> Result<(), CloudWafServiceError> {
    let details = row.rule_details.clone().unwrap_or_else(|| json!({}));
    record_cloud_waf_state(
        pool,
        row,
        CloudWafStatus::Failed,
        message,
        Some(reason),
        &details,
        Utc::now(),
        true,
    )
    .await
}

fn build_azure_keeper(
    clouds: Arc<Clouds>,
    row: &CloudWafRow,
    policy: AzureWafPolicyRef,
    settings: ConnectionSettings,
) -> AzureWafPolicyBlocklist {
    let display = if row.name.is_empty() {
        policy.name.clone()
    } else {
        row.name.clone()
    };
    let details = row
        .rule_details
        .as_ref()
        .and_then(AzureWafRuleDetails::from_json);
    AzureWafPolicyBlocklist::new(
        clouds,
        settings,
        policy,
        display,
        project_suffix(&row.project_id.to_string()),
        row.client_address,
        details,
    )
}

fn build_cloud_armor_keeper(
    clouds: Arc<Clouds>,
    row: &CloudWafRow,
    policy: CloudArmorPolicyRef,
    settings: ConnectionSettings,
) -> CloudArmorPolicyBlocklist {
    let display = if row.name.is_empty() {
        policy.name.clone()
    } else {
        row.name.clone()
    };
    let details = row
        .rule_details
        .as_ref()
        .and_then(CloudArmorRuleDetails::from_json);
    CloudArmorPolicyBlocklist::new(
        clouds,
        settings,
        policy,
        display,
        project_suffix(&row.project_id.to_string()),
        row.client_address,
        details,
    )
}

/// Sets up and checks one Cloud WAF row (`SecurityBlockCloudWafs.check`).
pub async fn check(
    ctx: &CloudWafContext<'_>,
    project_id: Uuid,
    cloud_waf_id: Uuid,
) -> Result<CloudWafRow, CloudWafServiceError> {
    let mut row = load_row(ctx.pool, project_id, cloud_waf_id).await?;
    let label = if row.name.is_empty() {
        "this WAF"
    } else {
        row.name.as_str()
    };
    let missing_conn = format!("The cloud connection of {label} is gone.");
    let unreadable = format!("OneUptime cannot read {label}: pick it again from the list.");

    match row.cloud_provider.as_str() {
        "aws" => {
            let web_acl =
                parse_aws_waf_arn(&row.waf_id).ok_or(CloudWafServiceError::BadData(unreadable))?;
            let conn =
                load_connection(ctx, project_id, row.cloud_connection_id, &missing_conn).await?;
            let adds_rule = does_waf_blocklist_add_rule(conn.config.as_ref());
            let lock_key = AwsWafBlocklistGroup::lock_key(
                &project_id.to_string(),
                &web_acl.account_id,
                &web_acl.region,
                web_acl.scope,
            );
            let mut group = AwsWafBlocklistGroup::new(
                Arc::clone(&ctx.clouds),
                conn.settings,
                &project_id.to_string(),
                web_acl.account_id.clone(),
                web_acl.region.clone(),
                web_acl.scope,
            );
            let client_address = row.client_address;
            let state: AwsWafRuleState =
                with_lock(ctx.lock_cache, ctx.clouds.is_local(), &lock_key, || async {
                    let res = if adds_rule {
                        group.ensure_rules(&web_acl, client_address).await
                    } else {
                        match group.ensure_sets().await {
                            Ok(_) => {
                                group
                                    .read_rule_state(&web_acl, client_address, false, None)
                                    .await
                            }
                            Err(e) => Err(e),
                        }
                    };
                    Ok(match res {
                        Ok(s) => s,
                        Err(e) => AwsWafRuleState {
                            status: CloudWafStatus::Failed,
                            message: format!(
                                "OneUptime could not set up {}: {}",
                                web_acl.name, e.message
                            ),
                            enforced_set_keys: Vec::new(),
                            block_priority: None,
                            challenge_priority: None,
                            set_arns: HashMap::new(),
                            sampled_metric_names: HashMap::new(),
                        },
                    })
                })
                .await?;
            let details = rule_details_json(&state, &group.rule_names, adds_rule);
            record_cloud_waf_state(
                ctx.pool,
                &mut row,
                state.status,
                &state.message,
                None,
                &details,
                Utc::now(),
                true,
            )
            .await?;
        }
        "azure" => {
            let policy = parse_azure_waf_policy_id(&row.waf_id)
                .ok_or(CloudWafServiceError::BadData(unreadable))?;
            let conn =
                load_connection(ctx, project_id, row.cloud_connection_id, &missing_conn).await?;
            let lock_key = azure_waf_lock_key(project_id, &policy);
            let mut keeper =
                build_azure_keeper(Arc::clone(&ctx.clouds), &row, policy, conn.settings);
            let pool = ctx.pool;
            with_lock(ctx.lock_cache, ctx.clouds.is_local(), &lock_key, || async {
                let res: Result<AzureWafState, _> = async {
                    keeper.rewrite_if_needed().await?;
                    keeper.read_state(true).await
                }
                .await;
                match res {
                    Ok(state) => {
                        record_azure_waf_state(pool, &mut row, &state, Utc::now(), true).await
                    }
                    Err(err) => {
                        let msg = err.reason.fill_english();
                        record_failure(pool, &mut row, &msg, Some(&err.reason)).await
                    }
                }
            })
            .await?;
        }
        "gcp" => {
            let policy = parse_cloud_armor_policy_id(&row.waf_id)
                .ok_or(CloudWafServiceError::BadData(unreadable))?;
            let conn =
                load_connection(ctx, project_id, row.cloud_connection_id, &missing_conn).await?;
            let lock_key = cloud_armor_lock_key(project_id, &policy);
            let mut keeper =
                build_cloud_armor_keeper(Arc::clone(&ctx.clouds), &row, policy, conn.settings);
            let pool = ctx.pool;
            with_lock(ctx.lock_cache, ctx.clouds.is_local(), &lock_key, || async {
                match keeper.set_up().await {
                    Ok(state) => {
                        record_cloud_armor_state(pool, &mut row, &state, Utc::now(), true).await
                    }
                    Err(err) => {
                        let msg = err.reason.fill_english();
                        record_failure(pool, &mut row, &msg, Some(&err.reason)).await
                    }
                }
            })
            .await?;
        }
        _ => return Err(CloudWafServiceError::BadData(unreadable)),
    }

    queue_reconcile(Some(ctx.pool), ctx.cache, &project_id.to_string()).await;
    Ok(row)
}

/// Restores drifted or deleted OneUptime rules in an Azure WAF or Cloud Armor policy (`putBack`).
pub async fn put_back(
    ctx: &CloudWafContext<'_>,
    project_id: Uuid,
    cloud_waf_id: Uuid,
) -> Result<CloudWafRow, CloudWafServiceError> {
    let mut row = load_row(ctx.pool, project_id, cloud_waf_id).await?;
    let label = if row.name.is_empty() {
        "the policy"
    } else {
        row.name.as_str()
    };
    let missing_conn = format!(
        "The cloud connection of {} is gone.",
        if row.name.is_empty() {
            "this WAF"
        } else {
            row.name.as_str()
        }
    );
    let unreadable = format!(
        "OneUptime cannot read {}: pick it again from the list.",
        if row.name.is_empty() {
            "this WAF"
        } else {
            row.name.as_str()
        }
    );

    let destination_key = match row.cloud_provider.as_str() {
        "azure" => {
            let policy = parse_azure_waf_policy_id(&row.waf_id)
                .ok_or(CloudWafServiceError::BadData(unreadable))?;
            let conn =
                load_connection(ctx, project_id, row.cloud_connection_id, &missing_conn).await?;
            let lock_key = azure_waf_lock_key(project_id, &policy);
            let mut keeper =
                build_azure_keeper(Arc::clone(&ctx.clouds), &row, policy, conn.settings);
            let pool = ctx.pool;
            let label_owned = label.to_string();
            with_lock(ctx.lock_cache, ctx.clouds.is_local(), &lock_key, || async {
                match keeper.put_back().await {
                    Ok(state) => {
                        record_azure_waf_state(pool, &mut row, &state, Utc::now(), true).await
                    }
                    Err(err) => Err(CloudWafServiceError::BadData(format!(
                        "OneUptime could not put its rules back in {label_owned}, and changed nothing: {err} Select Put It Back again once that is fixed."
                    ))),
                }
            })
            .await?;
            format!("AzureWaf:{}", row.id)
        }
        "gcp" => {
            let policy = parse_cloud_armor_policy_id(&row.waf_id)
                .ok_or(CloudWafServiceError::BadData(unreadable))?;
            let conn =
                load_connection(ctx, project_id, row.cloud_connection_id, &missing_conn).await?;
            let lock_key = cloud_armor_lock_key(project_id, &policy);
            let mut keeper =
                build_cloud_armor_keeper(Arc::clone(&ctx.clouds), &row, policy, conn.settings);
            let pool = ctx.pool;
            let label_owned = label.to_string();
            with_lock(ctx.lock_cache, ctx.clouds.is_local(), &lock_key, || async {
                match keeper.put_back().await {
                    Ok(state) => {
                        record_cloud_armor_state(pool, &mut row, &state, Utc::now(), true).await
                    }
                    Err(err) => Err(CloudWafServiceError::BadData(format!(
                        "OneUptime could not put its rules back in {label_owned}, and changed nothing: {err} Select Put It Back again once that is fixed."
                    ))),
                }
            })
            .await?;
            format!("CloudArmor:{}", row.id)
        }
        _ => {
            return Err(CloudWafServiceError::BadData(
                "Put It Back is for an Azure WAF or Cloud Armor policy: an AWS WAF web ACL puts OneUptime's rule back itself.".to_string(),
            ));
        }
    };

    sqlx::query(
        r#"UPDATE "SecurityBlockEnforcement"
           SET "retryAt" = NULL, "failedAttempts" = 0, "updatedAt" = NOW()
           WHERE "projectId" = $1
             AND "destinationKey" = $2
             AND "state" = 'Failed'
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&destination_key)
    .execute(ctx.pool)
    .await
    .map_err(|e| CloudWafServiceError::Database(e.to_string()))?;

    queue_reconcile(Some(ctx.pool), ctx.cache, &project_id.to_string()).await;
    Ok(row)
}

async fn is_aws_sets_in_use_elsewhere(
    pool: &PgPool,
    row: &CloudWafRow,
    web_acl: &AwsWafArn,
) -> Result<bool, CloudWafServiceError> {
    let rows = load_project_cloud_wafs(pool, row.project_id).await?;
    Ok(rows.iter().any(|other| {
        other.id != row.id
            && parse_aws_waf_arn(&other.waf_id).is_some_and(|a| {
                a.account_id == web_acl.account_id
                    && a.region == web_acl.region
                    && a.scope == web_acl.scope
            })
    }))
}

async fn is_gcp_groups_in_use_elsewhere(
    pool: &PgPool,
    row: &CloudWafRow,
    policy: &CloudArmorPolicyRef,
) -> Result<bool, CloudWafServiceError> {
    let rows = load_project_cloud_wafs(pool, row.project_id).await?;
    Ok(rows.iter().any(|other| {
        other.id != row.id
            && other.cloud_provider == "gcp"
            && parse_cloud_armor_policy_id(&other.waf_id)
                .is_some_and(|p| p.project == policy.project)
            && other
                .rule_details
                .as_ref()
                .and_then(CloudArmorRuleDetails::from_json)
                .is_some_and(|d| d.mode == CloudArmorMode::AddressGroups)
    }))
}

/// Removes OneUptime from a Cloud WAF (unless `keep_in_cloud`), deletes its row, and returns any
/// items left behind in the cloud (`SecurityBlockCloudWafs.remove`).
pub async fn remove(
    ctx: &CloudWafContext<'_>,
    project_id: Uuid,
    cloud_waf_id: Uuid,
    keep_in_cloud: bool,
) -> Result<Vec<CloudWafLeftItem>, CloudWafServiceError> {
    let row = load_row(ctx.pool, project_id, cloud_waf_id).await?;
    let label = if row.name.is_empty() {
        "this WAF"
    } else {
        row.name.as_str()
    };
    let missing_conn = format!("The cloud connection of {label} is gone.");
    let unreadable = format!("OneUptime cannot read {label}: pick it again from the list.");

    let left_in_cloud = match row.cloud_provider.as_str() {
        "azure" => {
            if keep_in_cloud {
                row.rule_details
                    .as_ref()
                    .and_then(AzureWafRuleDetails::from_json)
                    .map(|d| {
                        d.rules
                            .into_iter()
                            .map(|r| CloudWafLeftItem {
                                kind: CloudWafLeftKind::Rule,
                                name: r.name,
                                web_acl: Some(row.name.clone()),
                                priority: None,
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                let policy = parse_azure_waf_policy_id(&row.waf_id)
                    .ok_or(CloudWafServiceError::BadData(unreadable))?;
                let conn = load_connection(ctx, project_id, row.cloud_connection_id, &missing_conn)
                    .await?;
                let lock_key = azure_waf_lock_key(project_id, &policy);
                let mut keeper =
                    build_azure_keeper(Arc::clone(&ctx.clouds), &row, policy, conn.settings);
                let name = row.name.clone();
                with_lock(ctx.lock_cache, ctx.clouds.is_local(), &lock_key, || async {
                    keeper.remove_all().await.map_err(|err| {
                        CloudWafServiceError::BadData(format!(
                            "OneUptime could not take its rules out of {name}: {err} Try again, or remove it from OneUptime only and delete them in Azure yourself."
                        ))
                    })?;
                    Ok(Vec::new())
                })
                .await?
            }
        }
        "gcp" => {
            let details = row
                .rule_details
                .as_ref()
                .and_then(CloudArmorRuleDetails::from_json);
            let policy_opt = parse_cloud_armor_policy_id(&row.waf_id);
            let is_groups = details
                .as_ref()
                .is_some_and(|d| d.mode == CloudArmorMode::AddressGroups);
            let is_groups_in_use = match (is_groups, &policy_opt) {
                (true, Some(policy)) => {
                    is_gcp_groups_in_use_elsewhere(ctx.pool, &row, policy).await?
                }
                _ => false,
            };
            if keep_in_cloud {
                let mut left = Vec::new();
                if let Some(d) = &details {
                    for rule in &d.rules {
                        left.push(CloudWafLeftItem {
                            kind: CloudWafLeftKind::PriorityRule,
                            name: format!("priority {}", rule.priority),
                            web_acl: Some(row.name.clone()),
                            priority: Some(rule.priority),
                        });
                    }
                    if let Some(prio) = d.group_rule_priority {
                        left.push(CloudWafLeftItem {
                            kind: CloudWafLeftKind::PriorityRule,
                            name: format!("priority {prio}"),
                            web_acl: Some(row.name.clone()),
                            priority: Some(prio),
                        });
                    }
                }
                if is_groups && !is_groups_in_use {
                    let names =
                        CloudArmorGroupNames::for_suffix(&project_suffix(&project_id.to_string()));
                    for name in [names.ipv4, names.ipv6] {
                        left.push(CloudWafLeftItem {
                            kind: CloudWafLeftKind::AddressGroup,
                            name,
                            web_acl: None,
                            priority: None,
                        });
                    }
                }
                left
            } else {
                let policy = policy_opt.ok_or(CloudWafServiceError::BadData(unreadable))?;
                let conn = load_connection(ctx, project_id, row.cloud_connection_id, &missing_conn)
                    .await?;
                let lock_key = cloud_armor_lock_key(project_id, &policy);
                let mut keeper =
                    build_cloud_armor_keeper(Arc::clone(&ctx.clouds), &row, policy, conn.settings);
                let name = row.name.clone();
                with_lock(ctx.lock_cache, ctx.clouds.is_local(), &lock_key, || async {
                    keeper.remove_all().await.map_err(|err| {
                        CloudWafServiceError::BadData(format!(
                            "OneUptime could not take its rules out of {name}: {err} Try again, or remove it from OneUptime only and delete them in Cloud Armor yourself."
                        ))
                    })?;
                    if !is_groups || is_groups_in_use {
                        return Ok(Vec::new());
                    }
                    Ok(keeper
                        .remove_groups()
                        .await
                        .into_iter()
                        .map(|group| CloudWafLeftItem {
                            kind: CloudWafLeftKind::AddressGroup,
                            name: group,
                            web_acl: None,
                            priority: None,
                        })
                        .collect())
                })
                .await?
            }
        }
        _ => {
            let web_acl =
                parse_aws_waf_arn(&row.waf_id).ok_or(CloudWafServiceError::BadData(unreadable))?;
            let conn =
                load_connection(ctx, project_id, row.cloud_connection_id, &missing_conn).await?;
            let adds_rule = does_waf_blocklist_add_rule(conn.config.as_ref());
            let in_use = is_aws_sets_in_use_elsewhere(ctx.pool, &row, &web_acl).await?;
            if keep_in_cloud {
                let mut left = Vec::new();
                if adds_rule {
                    let names = AwsWafRuleNames::for_project(&project_id.to_string());
                    for rule_name in [names.block, names.challenge] {
                        left.push(CloudWafLeftItem {
                            kind: CloudWafLeftKind::Rule,
                            name: rule_name,
                            web_acl: Some(web_acl.name.clone()),
                            priority: None,
                        });
                    }
                }
                if !in_use {
                    for spec in aws_waf_blocklist_sets(&project_id.to_string()) {
                        left.push(CloudWafLeftItem {
                            kind: CloudWafLeftKind::IpSet,
                            name: spec.name,
                            web_acl: None,
                            priority: None,
                        });
                    }
                }
                left
            } else {
                let lock_key = AwsWafBlocklistGroup::lock_key(
                    &project_id.to_string(),
                    &web_acl.account_id,
                    &web_acl.region,
                    web_acl.scope,
                );
                let mut group = AwsWafBlocklistGroup::new(
                    Arc::clone(&ctx.clouds),
                    conn.settings,
                    &project_id.to_string(),
                    web_acl.account_id.clone(),
                    web_acl.region.clone(),
                    web_acl.scope,
                );
                let pool = ctx.pool;
                let row_ref = &row;
                let web_acl_ref = &web_acl;
                with_lock(ctx.lock_cache, ctx.clouds.is_local(), &lock_key, || async {
                    if adds_rule {
                        group.remove_rules(web_acl_ref).await.map_err(|err| {
                            CloudWafServiceError::BadData(format!(
                                "OneUptime could not take its rule and IP sets out of {}: {} Try again, or remove it from OneUptime only and delete them in AWS WAF yourself.",
                                web_acl_ref.name, err.message
                            ))
                        })?;
                    }
                    if is_aws_sets_in_use_elsewhere(pool, row_ref, web_acl_ref).await? {
                        return Ok(Vec::new());
                    }
                    let remaining = group.empty_and_delete_sets().await.map_err(|err| {
                        CloudWafServiceError::BadData(format!(
                            "OneUptime could not take its rule and IP sets out of {}: {} Try again, or remove it from OneUptime only and delete them in AWS WAF yourself.",
                            web_acl_ref.name, err.message
                        ))
                    })?;
                    Ok(remaining
                        .into_iter()
                        .map(|name| CloudWafLeftItem {
                            kind: CloudWafLeftKind::IpSet,
                            name,
                            web_acl: None,
                            priority: None,
                        })
                        .collect())
                })
                .await?
            }
        }
    };

    sqlx::query(
        r#"UPDATE "SecurityBlockCloudWaf"
           SET "deletedAt" = NOW(), "updatedAt" = NOW()
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(row.id)
    .bind(project_id)
    .execute(ctx.pool)
    .await
    .map_err(|e| CloudWafServiceError::Database(e.to_string()))?;

    queue_reconcile(Some(ctx.pool), ctx.cache, &project_id.to_string()).await;
    Ok(left_in_cloud)
}

/// Checks whether the connection has read & write permissions on an Azure WAF or Cloud Armor
/// policy without writing anything (`SecurityBlockCloudWafs.checkAccess`).
pub async fn check_access(
    ctx: &CloudWafContext<'_>,
    project_id: Uuid,
    cloud_resource_id: Uuid,
) -> Result<CloudWafAccessResult, CloudWafServiceError> {
    let resource = sqlx::query(
        r#"SELECT "_id", "name", "cloudProvider", "providerResourceId", "cloudConnectionId"
           FROM "CloudResource"
           WHERE "_id" = $1
             AND "projectId" = $2
             AND COALESCE("isArchived", false) = false
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(cloud_resource_id)
    .bind(project_id)
    .fetch_optional(ctx.pool)
    .await
    .map_err(|e| CloudWafServiceError::Database(e.to_string()))?;

    let Some(resource) = resource else {
        return Err(CloudWafServiceError::BadData(
            "That policy is not in your cloud inventory any more. Pick another.".to_string(),
        ));
    };
    let conn_id: Option<Uuid> = resource.try_get("cloudConnectionId").ok().flatten();
    if conn_id.is_none() {
        return Err(CloudWafServiceError::BadData(
            "That policy is not in your cloud inventory any more. Pick another.".to_string(),
        ));
    }

    let conn = load_connection(
        ctx,
        project_id,
        conn_id,
        "That policy's cloud connection is gone. Pick a policy of a connected account.",
    )
    .await?;

    let provider_resource_id: String = resource
        .try_get::<Option<String>, _>("providerResourceId")
        .ok()
        .flatten()
        .unwrap_or_default();
    let res_name: String = resource
        .try_get::<Option<String>, _>("name")
        .ok()
        .flatten()
        .unwrap_or_default();
    let suffix = project_suffix(&project_id.to_string());

    let (checks, command, shell) = match conn.provider.as_str() {
        "azure" => {
            let policy = parse_azure_waf_policy_id(&provider_resource_id).ok_or_else(|| {
                CloudWafServiceError::BadData(
                    "That resource is not an Azure WAF policy. Pick a policy from the list."
                        .to_string(),
                )
            })?;
            let client_id = conn.settings.config_text("clientId");
            let command = azure_waf_policy_access_command(&client_id, &policy);
            let display = if res_name.is_empty() {
                policy.name.clone()
            } else {
                res_name
            };
            let keeper = AzureWafPolicyBlocklist::new(
                Arc::clone(&ctx.clouds),
                conn.settings,
                policy,
                display,
                suffix,
                ClientAddress::SourceIp,
                None,
            );
            let checks = keeper.check_access().await.map_err(|err| {
                CloudWafServiceError::BadData(format!(
                    "OneUptime could not ask your cloud what the connection may do, so it turned nothing on: {} Try again in a minute.",
                    err.message
                ))
            })?;
            (checks, command, "azure")
        }
        "gcp" => {
            let policy = parse_cloud_armor_policy_id(&provider_resource_id).ok_or_else(|| {
                CloudWafServiceError::BadData(
                    "That resource is not a Cloud Armor security policy. Pick a policy from the list."
                        .to_string(),
                )
            })?;
            let email = Clouds::gcp_service_account_email(&conn.settings).map_err(|err| {
                CloudWafServiceError::BadData(format!(
                    "OneUptime could not ask your cloud what the connection may do, so it turned nothing on: {} Try again in a minute.",
                    err.message
                ))
            })?;
            let command = cloud_armor_policy_access_command(&email, &policy);
            let display = if res_name.is_empty() {
                policy.name.clone()
            } else {
                res_name
            };
            let mut keeper = CloudArmorPolicyBlocklist::new(
                Arc::clone(&ctx.clouds),
                conn.settings,
                policy,
                display,
                suffix,
                ClientAddress::SourceIp,
                None,
            );
            let checks = keeper.check_access().await.map_err(|err| {
                CloudWafServiceError::BadData(format!(
                    "OneUptime could not ask your cloud what the connection may do, so it turned nothing on: {} Try again in a minute.",
                    err.message
                ))
            })?;
            (checks, command, "gcp")
        }
        _ => {
            return Err(CloudWafServiceError::BadData(
                "Only Azure WAF and Cloud Armor policies are checked here: an AWS WAF web ACL takes its connection's setup command.".to_string(),
            ));
        }
    };

    let is_granted = checks.iter().all(|c| c.is_granted);
    Ok(CloudWafAccessResult {
        checks,
        is_granted,
        command,
        shell,
    })
}
