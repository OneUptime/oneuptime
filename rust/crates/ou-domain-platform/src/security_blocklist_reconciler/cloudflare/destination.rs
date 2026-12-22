//! `CloudflareDestination` adapter, project discovery, and settling.

use super::blocking::*;
use super::client::*;
use super::*;
use crate::security_blocklist_reconciler::defender::decrypt_secrets_json;
use crate::security_blocklist_reconciler::types::{
    format_en_us_number, provider_name, BlockEntry, DestinationAdapter, DestinationCapacity,
    DestinationError, HeldItem, SupportVerdict, WriteResult, SECURITY_BLOCKLIST_LOCK_TIMEOUT,
};
use crate::security_cloud_waf::service::blocklist_mutex_key;
use crate::security_data_hooks::network_address_block::{
    parse as parse_block, NetworkAddressBlock,
};
use crate::security_data_hooks::security_block_rules::{Action, IndicatorType};
use crate::security_protected_addresses::overlaps;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_cache::AtomicCacheBackend;
use ou_security_connectors::transport::ConnectorTransport;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use tokio::sync::Mutex;
use uuid::Uuid;

// ============================================================================
// Cloudflare Destination Adapter
// ============================================================================

/// Reconciler destination for one Cloudflare connection with blocking enabled
/// (`CloudflareBlockDestination`).
pub struct CloudflareDestination {
    pool: PgPool,
    project_id: Uuid,
    connection_id: Uuid,
    key: String,
    lock_key: String,
    name: String,
    settings: BlockingSettings,
    status: parking_lot::Mutex<Option<BlockingStatus>>,
    written: Mutex<String>,
    blocking: Option<CloudflareBlocking>,
    broken: Option<String>,
    failed_at: Option<String>,
    now: DateTime<Utc>,
}

impl std::fmt::Debug for CloudflareDestination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloudflareDestination")
            .field("key", &self.key)
            .field("lock_key", &self.lock_key)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

pub(super) struct CloudflareDestinationSpec<'a> {
    pub(super) pool: PgPool,
    pub(super) project_id: Uuid,
    pub(super) connection_id: Uuid,
    pub(super) name: String,
    pub(super) settings: BlockingSettings,
    pub(super) status: Option<BlockingStatus>,
    pub(super) failed_at: Option<String>,
    pub(super) config: &'a Value,
    pub(super) secrets: &'a Value,
    pub(super) transport: Arc<dyn ConnectorTransport>,
    pub(super) now: DateTime<Utc>,
    pub(super) fast_polling: bool,
}

impl CloudflareDestination {
    pub(super) fn build(spec: CloudflareDestinationSpec<'_>) -> Self {
        let CloudflareDestinationSpec {
            pool,
            project_id,
            connection_id,
            name,
            settings,
            status,
            failed_at,
            config,
            secrets,
            transport,
            now,
            fast_polling,
        } = spec;
        let written = serde_json::to_string(&status).unwrap_or_else(|_| "null".to_string());
        let read_str = |obj: &Value, key: &str| {
            obj.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        // API tokens MUST come strictly from decrypted `secrets`, never plaintext `config`,
        // and the endpoint is ALWAYS the official Cloudflare API base (`DEFAULT_API_BASE`).
        let api_token = read_str(secrets, "apiToken");
        let account_id = read_str(config, "accountId");
        let mut read_zone_ids = Vec::new();
        if let Some(arr) = config.get("zoneIds").and_then(Value::as_array) {
            for z in arr {
                if let Some(s) = z.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    read_zone_ids.push(s.to_lowercase());
                }
            }
        } else if let Some(raw) = config.get("zoneIds").and_then(Value::as_str) {
            for part in raw
                .split([',', '\n', ' '])
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                read_zone_ids.push(part.to_lowercase());
            }
        } else if let Some(single) = read_str(config, "zoneId") {
            read_zone_ids.push(single.to_lowercase());
        }

        let (blocking, broken, lock_key) = match (api_token, account_id) {
            (Some(tok), Some(acc)) => {
                let lock = cloudflare_lock_key(&acc);
                let client = CloudflareBlockingClient::new(tok, transport);
                let blk = CloudflareBlocking {
                    client,
                    project_id,
                    account_id: acc,
                    read_zone_ids,
                    block_zone_ids: settings.zone_ids.clone(),
                    now,
                    fast_polling,
                };
                (Some(blk), None, lock)
            }
            (None, _) => (
                None,
                Some(
                    "The connection's settings cannot be used: Cloudflare API token is required."
                        .to_string(),
                ),
                format!("Cloudflare:{connection_id}"),
            ),
            (_, None) => (
                None,
                Some(
                    "The connection's settings cannot be used: Cloudflare Account ID is required."
                        .to_string(),
                ),
                format!("Cloudflare:{connection_id}"),
            ),
        };

        Self {
            pool,
            project_id,
            connection_id,
            key: format!("Cloudflare:{connection_id}"),
            lock_key,
            name,
            settings,
            status: parking_lot::Mutex::new(status),
            written: Mutex::new(written),
            blocking,
            broken,
            failed_at,
            now,
        }
    }

    pub(super) async fn persist_status(&self) -> Result<(), DestinationError> {
        let current = self.status.lock().clone();
        let text = serde_json::to_string(&current).unwrap_or_else(|_| "null".to_string());
        let mut prev = self.written.lock().await;
        if *prev == text {
            return Ok(());
        }
        let json_val = match &current {
            Some(s) => serde_json::to_value(s).ok(),
            None => None,
        };
        write_blocking_status(&self.pool, self.connection_id, json_val.as_ref())
            .await
            .map_err(DestinationError::plain)?;
        *prev = text;
        Ok(())
    }

    pub(super) async fn filter_protected_skip_addresses(&self) {
        let has_skips = self.status.lock().as_ref().is_some_and(|s| {
            s.zones
                .iter()
                .any(|z| z.skip_addresses.as_ref().is_some_and(|a| !a.is_empty()))
        });
        if !has_skips {
            return;
        }
        let rows = match sqlx::query(
            r#"SELECT "value" FROM "SecurityProtectedEntity"
               WHERE "projectId" = $1 AND "entityType" = 'IP Address' AND "deletedAt" IS NULL
               LIMIT 10000"#,
        )
        .bind(self.project_id)
        .fetch_all(&self.pool)
        .await
        {
            Ok(r) => r,
            Err(_) => return,
        };
        let protections: Vec<NetworkAddressBlock> = rows
            .into_iter()
            .filter_map(|r| {
                let val: String = r.try_get::<Option<String>, _>("value").ok().flatten()?;
                parse_block(&val)
            })
            .collect();

        let mut guard = self.status.lock();
        if let Some(status) = guard.as_mut() {
            for z in &mut status.zones {
                if let Some(skips) = z.skip_addresses.take() {
                    let kept: Vec<String> = skips
                        .into_iter()
                        .filter(|v| {
                            let Some(b) = parse_block(v) else {
                                return true;
                            };
                            protections.iter().all(|p| !overlaps(&b, p))
                        })
                        .collect();
                    if !kept.is_empty() {
                        z.skip_addresses = Some(kept);
                    }
                }
            }
        }
    }
}

#[async_trait]
impl DestinationAdapter for CloudflareDestination {
    fn key(&self) -> &str {
        &self.key
    }

    fn lock_key(&self) -> &str {
        &self.lock_key
    }

    fn provider(&self) -> &'static str {
        provider_name::CLOUDFLARE
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn connection_id(&self) -> Option<Uuid> {
        Some(self.connection_id)
    }

    fn can_challenge(&self) -> bool {
        true
    }

    fn has_work_of_its_own(&self, now: DateTime<Utc>) -> bool {
        let guard = self.status.lock();
        let status = guard.as_ref();
        if is_setup_pending(&self.settings, status) {
            let failed_at = parse_iso_ms(
                status
                    .and_then(|s| s.error_at.as_deref())
                    .or(self.failed_at.as_deref()),
            );
            return failed_at == 0
                || parse_iso_ms(self.settings.setup_requested_at.as_deref()) > failed_at
                || now.timestamp_millis() - failed_at >= CLOUDFLARE_BLOCKING_RETRY_IN_MS;
        }
        let Some(status) = status else {
            return true;
        };
        now.timestamp_millis() - parse_iso_ms(Some(&status.checked_at))
            >= CLOUDFLARE_BLOCKING_CHECK_INTERVAL_IN_MS
    }

    async fn prepare(&self) -> Result<(), DestinationError> {
        let Some(blocking) = self.blocking.as_ref() else {
            return Err(DestinationError::plain(self.broken.clone().unwrap_or_else(
                || "The connection's settings cannot be used.".to_string(),
            )));
        };
        let prev = self.status.lock().clone();
        let set_up = prev.is_none() || is_setup_pending(&self.settings, prev.as_ref());
        let is_due = set_up
            || prev.as_ref().is_none_or(|s| {
                self.now.timestamp_millis() - parse_iso_ms(Some(&s.checked_at))
                    >= CLOUDFLARE_BLOCKING_CHECK_INTERVAL_IN_MS
            });
        if !is_due {
            return Ok(());
        }

        let res = if set_up {
            blocking
                .set_up(
                    prev.as_ref(),
                    self.settings.setup_zone_ids.as_deref(),
                    self.settings.setup_requested_at.as_deref(),
                )
                .await
        } else {
            blocking.check(prev.as_ref()).await
        };

        match res {
            Ok(next) => {
                *self.status.lock() = Some(next);
                self.filter_protected_skip_addresses().await;
                self.persist_status().await?;
                Ok(())
            }
            Err(err) => {
                let err_at = self
                    .now
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                let had_prev = {
                    let mut guard = self.status.lock();
                    if let Some(st) = guard.as_mut() {
                        st.error = Some(err.message.clone());
                        st.error_at = Some(err_at.clone());
                        true
                    } else {
                        false
                    }
                };
                if had_prev {
                    if let Err(persist_err) = self.persist_status().await {
                        tracing::warn!(
                            connection_id = %self.connection_id,
                            error = %persist_err.message,
                            "CloudflareBlockDestination: could not persist error status"
                        );
                    }
                } else {
                    let fail_json = json!({ "error": err.message, "errorAt": err_at });
                    if let Err(write_err) =
                        write_blocking_status(&self.pool, self.connection_id, Some(&fail_json))
                            .await
                    {
                        tracing::warn!(
                            connection_id = %self.connection_id,
                            error = %write_err,
                            "CloudflareBlockDestination: could not write initial error status"
                        );
                    }
                }
                Err(err)
            }
        }
    }

    fn supports(
        &self,
        indicator_type: IndicatorType,
        action: Action,
        value: &str,
    ) -> SupportVerdict {
        if !matches!(
            indicator_type,
            IndicatorType::IpAddress | IndicatorType::IpRange | IndicatorType::Asn
        ) {
            return SupportVerdict::Unsupported {
                reason: "Cloudflare blocks IP addresses, ranges and networks by their ASN only"
                    .to_string(),
                reason_sentence: None,
            };
        }
        let guard = self.status.lock();
        let Some(act) = action_status(guard.as_ref(), action) else {
            return SupportVerdict::Unsupported {
                reason: "blocking at Cloudflare is not set up yet".to_string(),
                reason_sentence: None,
            };
        };
        if indicator_type == IndicatorType::Asn {
            return SupportVerdict::Supported;
        }
        if !act.is_in_place {
            return SupportVerdict::Unsupported {
                reason: format!(
                    "{} was deleted in Cloudflare: select Put It Back on the Cloudflare connection",
                    block_list_name(action)
                ),
                reason_sentence: None,
            };
        }
        let problem = if act.choice.mechanism == CloudflareMechanism::AccessRules {
            access_rule_value_problem(value)
        } else {
            list_value_problem(value)
        };
        match problem {
            Some(reason) => SupportVerdict::Unsupported {
                reason: reason.to_string(),
                reason_sentence: None,
            },
            None => SupportVerdict::Supported,
        }
    }

    async fn capacity(&self) -> Result<DestinationCapacity, DestinationError> {
        let guard = self.status.lock();
        let Some(status) = guard.as_ref() else {
            return Ok(DestinationCapacity::default());
        };
        let Some(limit) = status.usage.limit else {
            return Ok(DestinationCapacity::default());
        };
        let uses_access = status
            .actions
            .iter()
            .any(|a| a.choice.mechanism == CloudflareMechanism::AccessRules);
        let plan_items = status.plan.list_items_limit();
        let full_reason = if uses_access {
            format!(
                "Cloudflare's IP Access Rules are full ({})",
                format_en_us_number(limit)
            )
        } else {
            format!(
                "Cloudflare's lists are full: your plan holds {} list items, and your own lists use {}",
                format_en_us_number(plan_items),
                format_en_us_number(plan_items.saturating_sub(limit))
            )
        };
        Ok(DestinationCapacity {
            limit: Some(limit),
            full_reason: Some(full_reason),
            full_sentence: None,
        })
    }

    async fn read_back(&self) -> Result<Vec<HeldItem>, DestinationError> {
        let (blocking, status) = match (self.blocking.as_ref(), self.status.lock().clone()) {
            (Some(b), Some(s)) => (b, s),
            _ => {
                return Err(DestinationError::plain(self.broken.clone().unwrap_or_else(
                    || "Blocking at Cloudflare is not set up yet.".to_string(),
                )));
            }
        };
        let held = blocking.read_held(&status).await?;
        let count_changed = {
            let mut guard = self.status.lock();
            if let Some(st) = guard.as_mut() {
                if st.usage.items != held.len() {
                    st.usage.items = held.len();
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if count_changed {
            if let Err(persist_err) = self.persist_status().await {
                tracing::warn!(
                    connection_id = %self.connection_id,
                    error = %persist_err.message,
                    "CloudflareBlockDestination: could not persist updated item count"
                );
            }
        }
        Ok(held)
    }

    async fn apply(&self, entries: &[BlockEntry]) -> Result<Vec<WriteResult>, DestinationError> {
        let (blocking, status) = match (self.blocking.as_ref(), self.status.lock().clone()) {
            (Some(b), Some(s)) => (b, s),
            _ => {
                return Err(DestinationError::plain(self.broken.clone().unwrap_or_else(
                    || "Blocking at Cloudflare is not set up yet.".to_string(),
                )));
            }
        };
        blocking.add(entries, &status).await
    }

    async fn remove(&self, items: &[HeldItem]) -> Result<Vec<WriteResult>, DestinationError> {
        let (blocking, status) = match (self.blocking.as_ref(), self.status.lock().clone()) {
            (Some(b), Some(s)) => (b, s),
            _ => {
                return Err(DestinationError::plain(self.broken.clone().unwrap_or_else(
                    || "Blocking at Cloudflare is not set up yet.".to_string(),
                )));
            }
        };
        blocking.remove(items, &status).await
    }
}

pub(super) async fn write_blocking_status(
    pool: &PgPool,
    connection_id: Uuid,
    status: Option<&Value>,
) -> Result<(), String> {
    sqlx::query(
        r#"UPDATE "SecurityEventConnection"
           SET "blockingStatus" = $1, "updatedAt" = NOW()
           WHERE "_id" = $2"#,
    )
    .bind(status)
    .bind(connection_id)
    .execute(pool)
    .await
    .map_err(|e| format!("Failed to update Cloudflare blockingStatus: {e}"))?;
    Ok(())
}

/// Lists all Cloudflare connections with `blockingSettings.isEnabled == true` for `project_id`.
pub async fn find_cloudflare_destinations(
    pool: &PgPool,
    project_id: Uuid,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
    transport: &Arc<dyn ConnectorTransport>,
    now: DateTime<Utc>,
    fast_polling: bool,
) -> Result<Vec<Box<dyn DestinationAdapter>>, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "config", "secrets", "blockingSettings", "blockingStatus"
           FROM "SecurityEventConnection"
           WHERE "projectId" = $1 AND LOWER("provider") = 'cloudflare'
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT 10000"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Failed to load Cloudflare connections: {e}"))?;

    let enabled: Vec<_> = rows
        .into_iter()
        .filter(|r| {
            let bs: Option<Value> = r.try_get("blockingSettings").ok().flatten();
            read_blocking_settings(bs.as_ref()).is_enabled
        })
        .collect();

    let count = enabled.len();
    let mut out: Vec<Box<dyn DestinationAdapter>> = Vec::with_capacity(count);
    for row in enabled {
        let conn_id: Uuid = row.try_get("_id").map_err(|e| e.to_string())?;
        let conn_name: String = row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_default();
        let config: Value = row
            .try_get::<Option<Value>, _>("config")
            .ok()
            .flatten()
            .unwrap_or_else(|| json!({}));
        let secrets = decrypt_secrets_json(
            row.try_get::<Option<String>, _>("secrets")
                .ok()
                .flatten()
                .as_deref(),
            encryption_secret,
            previous_encryption_secret,
        );
        let bs_val: Option<Value> = row.try_get("blockingSettings").ok().flatten();
        let status_val: Option<Value> = row.try_get("blockingStatus").ok().flatten();
        let settings = read_blocking_settings(bs_val.as_ref());
        let status = read_blocking_status(status_val.as_ref());
        let failed_at = read_failure_at(status_val.as_ref());
        let display = if count == 1 {
            "Cloudflare".to_string()
        } else {
            format!(
                "Cloudflare ({})",
                conn_name.chars().take(60).collect::<String>()
            )
        };
        out.push(Box::new(CloudflareDestination::build(
            CloudflareDestinationSpec {
                pool: pool.clone(),
                project_id,
                connection_id: conn_id,
                name: display,
                settings,
                status,
                failed_at,
                config: &config,
                secrets: &secrets,
                transport: Arc::clone(transport),
                now,
                fast_polling,
            },
        )));
    }
    Ok(out)
}

/// Lists project IDs whose Cloudflare connections have blocking work due (setup, drift check, or
/// pending removal) — exact SQL from `CloudflareBlockDestinations.findProjectIdsWithWork`.
pub async fn find_cloudflare_project_ids_with_work(
    pool: &PgPool,
    after: Option<Uuid>,
    limit: i64,
    now: DateTime<Utc>,
) -> Result<Vec<Uuid>, String> {
    let check_before = (now
        - chrono::Duration::milliseconds(CLOUDFLARE_BLOCKING_CHECK_INTERVAL_IN_MS))
    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let rows: Vec<Uuid> = match after {
        Some(after_id) => sqlx::query_scalar(
            r#"SELECT DISTINCT "projectId" FROM "SecurityEventConnection"
               WHERE LOWER("provider") = 'cloudflare' AND "deletedAt" IS NULL
                 AND "projectId" > $3
                 AND (
                   (
                     "blockingSettings"->>'isEnabled' = 'true'
                     AND (
                       "blockingStatus"->>'checkedAt' IS NULL
                       OR "blockingStatus"->>'checkedAt' <= $1
                       OR (
                         "blockingSettings"->>'setupRequestedAt' IS NOT NULL
                         AND (
                           "blockingStatus"->>'setupDoneFor' IS NULL
                           OR "blockingStatus"->>'setupDoneFor' < "blockingSettings"->>'setupRequestedAt'
                         )
                       )
                     )
                   )
                   OR (
                     "blockingSettings"->>'removalRequestedAt' IS NOT NULL
                     AND (
                       "blockingStatus"->>'removalDoneFor' IS NULL
                       OR "blockingStatus"->>'removalDoneFor' < "blockingSettings"->>'removalRequestedAt'
                     )
                   )
                 )
               ORDER BY "projectId"
               LIMIT $2"#,
        )
        .bind(&check_before)
        .bind(limit)
        .bind(after_id)
        .fetch_all(pool)
        .await,
        None => sqlx::query_scalar(
            r#"SELECT DISTINCT "projectId" FROM "SecurityEventConnection"
               WHERE LOWER("provider") = 'cloudflare' AND "deletedAt" IS NULL
                 AND (
                   (
                     "blockingSettings"->>'isEnabled' = 'true'
                     AND (
                       "blockingStatus"->>'checkedAt' IS NULL
                       OR "blockingStatus"->>'checkedAt' <= $1
                       OR (
                         "blockingSettings"->>'setupRequestedAt' IS NOT NULL
                         AND (
                           "blockingStatus"->>'setupDoneFor' IS NULL
                           OR "blockingStatus"->>'setupDoneFor' < "blockingSettings"->>'setupRequestedAt'
                         )
                       )
                     )
                   )
                   OR (
                     "blockingSettings"->>'removalRequestedAt' IS NOT NULL
                     AND (
                       "blockingStatus"->>'removalDoneFor' IS NULL
                       OR "blockingStatus"->>'removalDoneFor' < "blockingSettings"->>'removalRequestedAt'
                     )
                   )
                 )
               ORDER BY "projectId"
               LIMIT $2"#,
        )
        .bind(&check_before)
        .bind(limit)
        .fetch_all(pool)
        .await,
    }
    .map_err(|e| format!("Failed to query Cloudflare projects with work: {e}"))?;
    Ok(rows)
}

/// Tears down OneUptime's rules/lists/access rules for any Cloudflare connection of `project_id`
/// with a pending `removalRequestedAt` (`CloudflareBlockDestinations.settle`).
#[allow(clippy::too_many_arguments)]
pub async fn settle_cloudflare(
    pool: &PgPool,
    project_id: Uuid,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
    transport: &Arc<dyn ConnectorTransport>,
    lock_cache: Option<&dyn AtomicCacheBackend>,
    now: DateTime<Utc>,
    fast_polling: bool,
) -> Result<(), String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "config", "secrets", "blockingSettings", "blockingStatus"
           FROM "SecurityEventConnection"
           WHERE "projectId" = $1 AND LOWER("provider") = 'cloudflare'
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Failed to load Cloudflare connections for settle: {e}"))?;

    for row in rows {
        let conn_id: Uuid = row.try_get("_id").map_err(|e| e.to_string())?;
        let bs_val: Option<Value> = row.try_get("blockingSettings").ok().flatten();
        let status_val: Option<Value> = row.try_get("blockingStatus").ok().flatten();
        let settings = read_blocking_settings(bs_val.as_ref());
        let status = read_blocking_status(status_val.as_ref());

        if !is_removal_pending(&settings, status.as_ref()) {
            continue;
        }
        let failed_at = parse_iso_ms(status.as_ref().and_then(|s| s.error_at.as_deref()));
        let req_at = parse_iso_ms(settings.removal_requested_at.as_deref());
        if failed_at > req_at
            && now.timestamp_millis() - failed_at < CLOUDFLARE_BLOCKING_RETRY_IN_MS
        {
            continue;
        }

        let config: Value = row
            .try_get::<Option<Value>, _>("config")
            .ok()
            .flatten()
            .unwrap_or_else(|| json!({}));
        let secrets = decrypt_secrets_json(
            row.try_get::<Option<String>, _>("secrets")
                .ok()
                .flatten()
                .as_deref(),
            encryption_secret,
            previous_encryption_secret,
        );
        let dest = CloudflareDestination::build(CloudflareDestinationSpec {
            pool: pool.clone(),
            project_id,
            connection_id: conn_id,
            name: "Cloudflare".to_string(),
            settings: settings.clone(),
            status: status.clone(),
            failed_at: read_failure_at(status_val.as_ref()),
            config: &config,
            secrets: &secrets,
            transport: Arc::clone(transport),
            now,
            fast_polling,
        });

        let full_key = blocklist_mutex_key(dest.lock_key());
        let token = Uuid::new_v4().to_string();
        if let Some(cache) = lock_cache {
            match cache
                .set_if_absent(&full_key, token.clone(), SECURITY_BLOCKLIST_LOCK_TIMEOUT)
                .await
            {
                Ok(true) => {}
                Ok(false) | Err(_) => continue,
            }
        }

        let outcome = match dest.blocking.as_ref() {
            Some(blk) => {
                blk.tear_down(status.as_ref(), CLOUDFLARE_REMOVAL_BUDGET_IN_MS)
                    .await
            }
            None => Err(DestinationError::plain(dest.broken.clone().unwrap_or_else(
                || "The connection's settings cannot be used.".to_string(),
            ))),
        };

        let now_iso = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut next = status_val
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        match outcome {
            Ok((is_done, left, kept_lists)) => {
                if is_done {
                    next.insert(
                        "removalDoneFor".to_string(),
                        settings
                            .removal_requested_at
                            .as_deref()
                            .map(|s| json!(s))
                            .unwrap_or(Value::Null),
                    );
                    next.insert("actions".to_string(), json!([]));
                    next.insert("zones".to_string(), json!([]));
                    next.insert("usage".to_string(), json!({ "items": 0, "limit": null }));
                    next.insert("checkedAt".to_string(), json!(now_iso));
                }
                next.insert("removalLeft".to_string(), json!(left));
                if !kept_lists.is_empty() {
                    next.insert(
                        "error".to_string(),
                        json!(format!(
                            "OneUptime left {} in Cloudflare: someone added addresses to it there, which OneUptime did not add. Delete it in Cloudflare when you no longer need them.",
                            kept_lists.join(" and ")
                        )),
                    );
                    next.insert("errorAt".to_string(), json!(now_iso));
                } else {
                    next.insert("error".to_string(), Value::Null);
                    next.insert("errorAt".to_string(), Value::Null);
                }
            }
            Err(err) => {
                tracing::warn!(
                    connection_id = %conn_id,
                    error = %err.message,
                    "CloudflareBlockDestinations: teardown failed"
                );
                next.insert("error".to_string(), json!(err.message));
                next.insert("errorAt".to_string(), json!(now_iso));
            }
        }
        if let Err(write_err) =
            write_blocking_status(pool, conn_id, Some(&Value::Object(next))).await
        {
            tracing::warn!(
                connection_id = %conn_id,
                error = %write_err,
                "CloudflareBlockDestinations: could not persist teardown status"
            );
        }

        if let Some(cache) = lock_cache {
            if let Err(lock_err) = cache.delete_if_value(&full_key, &token).await {
                tracing::warn!(
                    connection_id = %conn_id,
                    error = %lock_err,
                    "CloudflareBlockDestinations: could not release teardown lock"
                );
            }
        }
    }
    Ok(())
}
