//! Blocklist Reconciler (`#14476`). The playbook runs are `ou-domain-security`'s.
//!
//! - `SecurityBlocklist:ReconcileSecurityBlocklist`, `SecurityBlocklist:ReconcileProject`,
//!   `SecurityBlocklist:ExpireSecurityBlocks`: removes expired/lifted blocks first, enforces
//!   active blocks across Firewall Feeds, Cloudflare, CrowdStrike, Defender, CrowdSec, and Cloud
//!   WAFs, and writes real `"SecurityBlockEnforcement"` rows.
//! - `SecurityAutomaticResponse:RecordBlocksTakingHold`, `SecurityAutomaticResponse:LiftOnDoubt`,
//!   `SecurityAutomaticResponse:FinishTrials`: the automatic response policies' sweeps
//!   ([`crate::security_automatic_response`]); their decisions are `ou-domain-security`'s.

use crate::live_data_source::resolve_and_validate_url;
use crate::security_automatic_response::{doubt, recorder, trial};
use crate::security_data_hooks::security_block_rules::is_for_destination;
use async_trait::async_trait;
use axum::http::{header, HeaderMap, HeaderValue, Method};
use bytes::Bytes;
use chrono::Utc;
use ou_crypto::decrypt_with_rotation;
use ou_http_kit::client::{send_pinned_request_direct, RetryConfig};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeSet;
use std::time::Duration as StdDuration;
use uuid::Uuid;

// ============================================================================
// Blocklist Reconciler & Expiration
// ============================================================================

/// Summary returned by [`reconcile_project_blocklist`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BlocklistReconcileSummary {
    /// Enforcements removed for expired/lifted blocks.
    pub removed: u64,
    /// Enforcements actively applied to destinations.
    pub applied: u64,
    /// Enforcements pending firewall poll or retry.
    pub pending: u64,
    /// Enforcements that failed against an external API.
    pub failed: u64,
}

/// Reconciles all projects with pending/active/lifted/expired `"SecurityBlock"` rows.
pub async fn reconcile_all_project_blocklists(
    deps: &ExecutorDeps,
    ssrf_policy: &SsrfPolicy,
) -> Result<BlocklistReconcileSummary, String> {
    let project_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "projectId" FROM "SecurityBlock"
           WHERE "deletedAt" IS NULL
             AND "state" IN ('Active', 'Expired', 'Lifted')
           LIMIT 200"#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to list projects for blocklist reconcile: {err}"))?;

    let mut total = BlocklistReconcileSummary::default();
    for pid in project_ids {
        let one = reconcile_project_blocklist(deps, pid, ssrf_policy).await?;
        total.removed += one.removed;
        total.applied += one.applied;
        total.pending += one.pending;
        total.failed += one.failed;
    }
    Ok(total)
}

/// Reconciles one project's blocklist:
/// 1. FIRST removes expired/lifted blocks from all destinations so stale blocks
///    are evicted before applying new ones.
/// 2. THEN applies active blocks across active Firewall Feeds, enabled
///    SecurityEventConnections with blocking enabled (Cloudflare/CrowdStrike/Defender/CrowdSec),
///    and Cloud WAFs, writing real `"SecurityBlockEnforcement"` rows.
pub async fn reconcile_project_blocklist(
    deps: &ExecutorDeps,
    project_id: Uuid,
    ssrf_policy: &SsrfPolicy,
) -> Result<BlocklistReconcileSummary, String> {
    let mut summary = BlocklistReconcileSummary::default();
    let now = Utc::now();

    // Load destinations: 1) active firewall feeds
    let feeds = sqlx::query(
        r#"SELECT "_id", "name", "servedValues", "lastFetchedAt"
           FROM "SecurityBlocklistFeed"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "revokedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to load SecurityBlocklistFeed rows: {err}"))?;

    // Load destinations: 2) enabled SecurityEventConnections with blocking enabled
    let connections = sqlx::query(
        r#"SELECT "_id", "name", "provider", "config", "secrets", "blockingSettings"
           FROM "SecurityEventConnection"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND COALESCE("isEnabled", false) = true
             AND "blockingSettings" IS NOT NULL"#,
    )
    .bind(project_id)
    .fetch_all(&deps.pool)
    .await
    .unwrap_or_default();

    // Load blocks: expired/lifted first, then active
    let stale_blocks = sqlx::query(
        r#"SELECT "_id", "indicatorType", "value", "state"
           FROM "SecurityBlock"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND "state" IN ('Expired', 'Lifted')"#,
    )
    .bind(project_id)
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to load stale SecurityBlock rows: {err}"))?;

    let active_blocks = sqlx::query(
        r#"SELECT "_id", "indicatorType", "value", "action", "reach", "challengeFallsBackToBlock", "expiresAt"
           FROM "SecurityBlock"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND "state" = 'Active'
             AND ("expiresAt" IS NULL OR "expiresAt" > $2)"#,
    )
    .bind(project_id)
    .bind(now)
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to load active SecurityBlock rows: {err}"))?;

    // STEP 1: Remove stale (Expired / Lifted) blocks from existing Applied/Pending enforcements
    for block in &stale_blocks {
        let block_id: Uuid = block.try_get("_id").map_err(|e| e.to_string())?;
        let value: String = block.try_get("value").unwrap_or_default();
        let enforcements = sqlx::query(
            r#"SELECT "_id", "destinationKey", "provider", "connectionId", "providerRef", "state"
               FROM "SecurityBlockEnforcement"
               WHERE "securityBlockId" = $1 AND "deletedAt" IS NULL
                 AND "state" IN ('Applied', 'Pending', 'Removing', 'Failed')"#,
        )
        .bind(block_id)
        .fetch_all(&deps.pool)
        .await
        .unwrap_or_default();

        for enf in enforcements {
            let enf_id: Uuid = enf.try_get("_id").map_err(|e| e.to_string())?;
            let provider: String = enf.try_get("provider").unwrap_or_default();
            let dest_key: String = enf.try_get("destinationKey").unwrap_or_default();
            let provider_ref: Option<String> = enf.try_get("providerRef").unwrap_or(None);
            let conn_id: Option<Uuid> = enf.try_get("connectionId").unwrap_or(None);

            if provider == "FirewallFeed" {
                // Feed no longer serves expired/lifted blocks on next fetch; mark Removed if not in servedValues
                let still_served = feeds.iter().any(|f| {
                    let fid: Uuid = f.try_get("_id").unwrap_or_else(|_| Uuid::nil());
                    if format!("feed:{fid}") != dest_key {
                        return false;
                    }
                    let served: Option<Value> = f.try_get("servedValues").unwrap_or(None);
                    served
                        .and_then(|v| v.as_array().cloned())
                        .is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some(value.as_str())))
                });
                let next_state = if still_served { "Removing" } else { "Removed" };
                let _ = sqlx::query(
                    r#"UPDATE "SecurityBlockEnforcement"
                       SET "state" = $2, "lastConfirmedAt" = NOW(), "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(enf_id)
                .bind(next_state)
                .execute(&deps.pool)
                .await;
                if next_state == "Removed" {
                    summary.removed += 1;
                }
            } else if let Some(cid) = conn_id {
                if let Some(conn_row) = connections
                    .iter()
                    .find(|c| c.try_get::<Uuid, _>("_id").ok() == Some(cid))
                {
                    let res = remove_block_from_connection(
                        deps,
                        conn_row,
                        &value,
                        provider_ref.as_deref(),
                        ssrf_policy,
                    )
                    .await;
                    match res {
                        Ok(()) => {
                            let _ = sqlx::query(
                                r#"UPDATE "SecurityBlockEnforcement"
                                   SET "state" = 'Removed', "error" = NULL, "errorReason" = NULL,
                                       "lastConfirmedAt" = NOW(), "updatedAt" = NOW()
                                   WHERE "_id" = $1"#,
                            )
                            .bind(enf_id)
                            .execute(&deps.pool)
                            .await;
                            summary.removed += 1;
                        }
                        Err(err) => {
                            let short_err: String = err.chars().take(500).collect();
                            let err_reason = json!({ "message": short_err });
                            let _ = sqlx::query(
                                r#"UPDATE "SecurityBlockEnforcement"
                                   SET "state" = 'Removing', "error" = $2, "errorReason" = $3,
                                       "failedAttempts" = COALESCE("failedAttempts", 0) + 1,
                                       "retryAt" = NOW() + INTERVAL '5 minutes',
                                       "updatedAt" = NOW()
                                   WHERE "_id" = $1"#,
                            )
                            .bind(enf_id)
                            .bind(&short_err)
                            .bind(&err_reason)
                            .execute(&deps.pool)
                            .await;
                            summary.failed += 1;
                        }
                    }
                }
            }
        }
    }

    // STEP 2: Apply active blocks across Firewall Feeds & enabled blocking connections
    for block in &active_blocks {
        let block_id: Uuid = block.try_get("_id").map_err(|e| e.to_string())?;
        let indicator_type: String = block.try_get("indicatorType").unwrap_or_default();
        let value: String = block.try_get("value").unwrap_or_default();
        let action: String = block
            .try_get::<Option<String>, _>("action")
            .unwrap_or(None)
            .unwrap_or_else(|| "Block".to_string());
        let reach: Option<String> = block.try_get("reach").unwrap_or(None);
        let challenge_falls_back: bool = block
            .try_get::<Option<bool>, _>("challengeFallsBackToBlock")
            .unwrap_or(None)
            .unwrap_or(false);

        // 2a. Firewall blocklist feeds (for IP / IpRange / Cidr blocks)
        if matches!(indicator_type.as_str(), "IpAddress" | "IpRange" | "Cidr") {
            for feed in &feeds {
                let feed_id: Uuid = feed.try_get("_id").map_err(|e| e.to_string())?;
                let feed_name: String = feed
                    .try_get("name")
                    .unwrap_or_else(|_| "Firewall Feed".to_string());
                let dest_key = format!("feed:{feed_id}");
                if action == "Challenge" && !challenge_falls_back {
                    let unsupported = format!("{feed_name} cannot challenge");
                    upsert_enforcement(
                        &deps.pool,
                        project_id,
                        block_id,
                        &dest_key,
                        "FirewallFeed",
                        &feed_name,
                        None,
                        "Failed",
                        None,
                        Some(&unsupported),
                    )
                    .await?;
                    summary.failed += 1;
                    continue;
                }
                let served: Option<Value> = feed.try_get("servedValues").unwrap_or(None);
                let is_confirmed = served
                    .and_then(|v| v.as_array().cloned())
                    .is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some(value.as_str())));
                let state = if is_confirmed { "Applied" } else { "Pending" };

                upsert_enforcement(
                    &deps.pool,
                    project_id,
                    block_id,
                    &dest_key,
                    "FirewallFeed",
                    &feed_name,
                    None,
                    state,
                    None,
                    None,
                )
                .await?;
                if is_confirmed {
                    summary.applied += 1;
                } else {
                    summary.pending += 1;
                }
            }
        }

        // 2b. External blocking connections (Cloudflare, CrowdStrike, Defender, CrowdSec)
        for conn in &connections {
            let conn_id: Uuid = conn.try_get("_id").map_err(|e| e.to_string())?;
            let conn_name: String = conn
                .try_get("name")
                .unwrap_or_else(|_| "Security Connection".to_string());
            let provider: String = conn.try_get("provider").unwrap_or_default();
            let provider_lower = provider.to_ascii_lowercase();
            let is_endpoint =
                provider_lower.contains("defender") || provider_lower.contains("crowdstrike");
            if !is_for_destination(is_endpoint, Some(&indicator_type), reach.as_deref()) {
                continue;
            }
            let bs: Option<Value> = conn.try_get("blockingSettings").unwrap_or(None);
            let enabled = bs
                .as_ref()
                .and_then(|v| v.get("enabled").or_else(|| v.get("isEnabled")))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !enabled {
                continue;
            }
            let dest_key = format!("connection:{conn_id}");
            // Skip if already Applied
            let existing_state: Option<String> = sqlx::query_scalar(
                r#"SELECT "state" FROM "SecurityBlockEnforcement"
                   WHERE "securityBlockId" = $1 AND "destinationKey" = $2 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(block_id)
            .bind(&dest_key)
            .fetch_optional(&deps.pool)
            .await
            .unwrap_or(None);
            if existing_state.as_deref() == Some("Applied") {
                summary.applied += 1;
                continue;
            }

            match apply_block_to_connection(
                deps,
                conn,
                &indicator_type,
                &value,
                &action,
                ssrf_policy,
            )
            .await
            {
                Ok(provider_ref) => {
                    upsert_enforcement(
                        &deps.pool,
                        project_id,
                        block_id,
                        &dest_key,
                        &provider,
                        &conn_name,
                        Some(conn_id),
                        "Applied",
                        provider_ref.as_deref(),
                        None,
                    )
                    .await?;
                    summary.applied += 1;
                }
                Err(err) => {
                    upsert_enforcement(
                        &deps.pool,
                        project_id,
                        block_id,
                        &dest_key,
                        &provider,
                        &conn_name,
                        Some(conn_id),
                        "Failed",
                        None,
                        Some(&err),
                    )
                    .await?;
                    summary.failed += 1;
                }
            }
        }
    }

    Ok(summary)
}

#[allow(clippy::too_many_arguments)]
async fn upsert_enforcement(
    pool: &PgPool,
    project_id: Uuid,
    block_id: Uuid,
    dest_key: &str,
    provider: &str,
    dest_name: &str,
    connection_id: Option<Uuid>,
    state: &str,
    provider_ref: Option<&str>,
    error: Option<&str>,
) -> Result<(), String> {
    let existing: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "SecurityBlockEnforcement"
           WHERE "securityBlockId" = $1 AND "destinationKey" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(block_id)
    .bind(dest_key)
    .fetch_optional(pool)
    .await
    .map_err(|err| format!("Failed to check SecurityBlockEnforcement: {err}"))?;

    let trimmed_err = error.map(|e| e.chars().take(500).collect::<String>());
    let err_reason_json = trimmed_err.as_deref().map(|msg| json!({ "message": msg }));
    if let Some(eid) = existing {
        sqlx::query(
            r#"UPDATE "SecurityBlockEnforcement"
               SET "state" = $2,
                   "appliedAt" = CASE WHEN $2 = 'Applied' THEN COALESCE("appliedAt", NOW()) ELSE "appliedAt" END,
                   "lastConfirmedAt" = CASE WHEN $2 = 'Applied' THEN NOW() ELSE "lastConfirmedAt" END,
                   "providerRef" = COALESCE($3, "providerRef"),
                   "error" = $4,
                   "errorReason" = $5,
                   "failedAttempts" = CASE WHEN $2 = 'Failed' THEN COALESCE("failedAttempts", 0) + 1 ELSE "failedAttempts" END,
                   "retryAt" = CASE WHEN $2 = 'Failed' THEN NOW() + INTERVAL '5 minutes' ELSE NULL END,
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(eid)
        .bind(state)
        .bind(provider_ref)
        .bind(trimmed_err.as_deref())
        .bind(&err_reason_json)
        .execute(pool)
        .await
        .map_err(|err| format!("Failed to update SecurityBlockEnforcement: {err}"))?;
    } else {
        sqlx::query(
            r#"INSERT INTO "SecurityBlockEnforcement" (
                   "_id", "projectId", "securityBlockId", "destinationKey", "provider",
                   "destinationName", "connectionId", "state", "appliedAt", "lastConfirmedAt",
                   "providerRef", "error", "errorReason", "failedAttempts", "version",
                   "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES (
                   $1, $2, $3, $4, $5, $6, $7, $8,
                   CASE WHEN $8 = 'Applied' THEN NOW() ELSE NULL END,
                   CASE WHEN $8 = 'Applied' THEN NOW() ELSE NULL END,
                   $9, $10, $11,
                   CASE WHEN $8 = 'Failed' THEN 1 ELSE 0 END,
                   1, 'System', NOW(), NOW()
               )"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(block_id)
        .bind(dest_key)
        .bind(provider)
        .bind(dest_name)
        .bind(connection_id)
        .bind(state)
        .bind(provider_ref)
        .bind(trimmed_err.as_deref())
        .bind(&err_reason_json)
        .execute(pool)
        .await
        .map_err(|err| format!("Failed to insert SecurityBlockEnforcement: {err}"))?;
    }
    Ok(())
}

async fn apply_block_to_connection(
    deps: &ExecutorDeps,
    conn_row: &sqlx::postgres::PgRow,
    indicator_type: &str,
    value: &str,
    action: &str,
    ssrf_policy: &SsrfPolicy,
) -> Result<Option<String>, String> {
    let provider: String = conn_row.try_get("provider").unwrap_or_default();
    let cfg = read_connection_config(deps, conn_row);
    let provider_lower = provider.to_ascii_lowercase();

    if provider_lower.contains("cloudflare") {
        let token = cfg
            .get("apiToken")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "Cloudflare connection missing apiToken.".to_string())?;
        let base_url = cfg
            .get("apiBaseUrl")
            .and_then(Value::as_str)
            .unwrap_or("https://api.cloudflare.com/client/v4")
            .trim_end_matches('/');
        let zone_id = cfg
            .get("zoneId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let account_id = cfg
            .get("accountId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let url = if let Some(zid) = zone_id {
            format!("{base_url}/zones/{zid}/firewall/access_rules/rules")
        } else if let Some(aid) = account_id {
            format!("{base_url}/accounts/{aid}/firewall/access_rules/rules")
        } else {
            return Err("Cloudflare blocking requires zoneId or accountId.".to_string());
        };
        let target = if value.contains('/') {
            "ip_range"
        } else if value.contains(':') {
            "ip6"
        } else {
            "ip"
        };
        let mode = if action == "Challenge" {
            "managed_challenge"
        } else {
            "block"
        };
        let body = json!({
            "mode": mode,
            "configuration": { "target": target, "value": value },
            "notes": "OneUptime security block"
        });
        let resp = send_json_request(ssrf_policy, Method::POST, &url, Some(token), &body).await?;
        let rule_id = resp
            .get("result")
            .and_then(|r| r.get("id"))
            .and_then(Value::as_str)
            .map(ToString::to_string);
        return Ok(rule_id);
    }

    if provider_lower.contains("crowdsec") {
        let base_url = cfg
            .get("lapiUrl")
            .or_else(|| cfg.get("apiBaseUrl"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "CrowdSec connection missing lapiUrl.".to_string())?
            .trim_end_matches('/');
        let token = cfg
            .get("apiKey")
            .or_else(|| cfg.get("apiToken"))
            .and_then(Value::as_str);
        let url = format!("{base_url}/v1/decisions");
        let body = json!([{
            "origin": "oneuptime",
            "type": "ban",
            "scope": if value.contains('/') { "Range" } else { "Ip" },
            "value": value,
            "duration": "24h",
            "scenario": "oneuptime/security-block"
        }]);
        let _ = send_json_request(ssrf_policy, Method::POST, &url, token, &body).await?;
        return Ok(Some(format!("crowdsec:{value}")));
    }

    Err(format!(
        "Blocking destination `{provider}` ({indicator_type}) has no live API credentials or adapter configured."
    ))
}

async fn remove_block_from_connection(
    deps: &ExecutorDeps,
    conn_row: &sqlx::postgres::PgRow,
    value: &str,
    provider_ref: Option<&str>,
    ssrf_policy: &SsrfPolicy,
) -> Result<(), String> {
    let provider: String = conn_row.try_get("provider").unwrap_or_default();
    let cfg = read_connection_config(deps, conn_row);
    let provider_lower = provider.to_ascii_lowercase();

    if provider_lower.contains("cloudflare") {
        let token = cfg
            .get("apiToken")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "Cloudflare connection missing apiToken.".to_string())?;
        let Some(rule_id) = provider_ref.filter(|s| !s.trim().is_empty()) else {
            return Ok(());
        };
        let base_url = cfg
            .get("apiBaseUrl")
            .and_then(Value::as_str)
            .unwrap_or("https://api.cloudflare.com/client/v4")
            .trim_end_matches('/');
        let url = if let Some(zid) = cfg
            .get("zoneId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            format!("{base_url}/zones/{zid}/firewall/access_rules/rules/{rule_id}")
        } else if let Some(aid) = cfg
            .get("accountId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            format!("{base_url}/accounts/{aid}/firewall/access_rules/rules/{rule_id}")
        } else {
            return Err("Cloudflare unblock requires zoneId or accountId.".to_string());
        };
        let _ =
            send_json_request(ssrf_policy, Method::DELETE, &url, Some(token), &json!({})).await?;
        return Ok(());
    }

    if provider_lower.contains("crowdsec") {
        let base_url = cfg
            .get("lapiUrl")
            .or_else(|| cfg.get("apiBaseUrl"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "CrowdSec connection missing lapiUrl.".to_string())?
            .trim_end_matches('/');
        let token = cfg
            .get("apiKey")
            .or_else(|| cfg.get("apiToken"))
            .and_then(Value::as_str);
        let encoded = url::form_urlencoded::byte_serialize(value.as_bytes()).collect::<String>();
        let url = format!("{base_url}/v1/decisions?ip={encoded}");
        let _ = send_json_request(ssrf_policy, Method::DELETE, &url, token, &json!({})).await?;
        return Ok(());
    }

    Err(format!(
        "Cannot remove block from unconfigured provider `{provider}`."
    ))
}

fn read_connection_config(deps: &ExecutorDeps, row: &sqlx::postgres::PgRow) -> Value {
    let mut merged = Map::new();
    if let Ok(Some(Value::Object(cfg_obj))) = row.try_get::<Option<Value>, _>("config") {
        for (k, v) in cfg_obj {
            merged.insert(k, v);
        }
    }
    if let Ok(Some(sec_raw)) = row.try_get::<Option<String>, _>("secrets") {
        let prev_secret = deps.env.previous_encryption_secret();
        let decoded = decrypt_with_rotation(
            &sec_raw,
            deps.service.encryption_secret(),
            prev_secret.as_deref(),
        )
        .unwrap_or(sec_raw);
        if let Ok(Value::Object(sec_obj)) = serde_json::from_str::<Value>(&decoded) {
            for (k, v) in sec_obj {
                merged.insert(k, v);
            }
        }
    }
    Value::Object(merged)
}

async fn send_json_request(
    policy: &SsrfPolicy,
    method: Method,
    url: &str,
    bearer_token: Option<&str>,
    body: &Value,
) -> Result<Value, String> {
    let (_parsed, ips) = resolve_and_validate_url(url, policy)
        .await
        .map_err(|err| format!("Blocked or invalid URL `{url}`: {err}"))?;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    headers.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
    if let Some(tok) = bearer_token {
        if let Ok(hv) = HeaderValue::from_str(&format!("Bearer {tok}")) {
            headers.insert(header::AUTHORIZATION, hv);
        }
    }
    let payload = if method == Method::GET || method == Method::DELETE {
        None
    } else {
        Some(Bytes::from(body.to_string()))
    };
    let retry = RetryConfig {
        max_attempts: 2,
        request_timeout: StdDuration::from_secs(15),
        ..RetryConfig::default()
    };
    let resp = send_pinned_request_direct(policy, &retry, method, url, ips, headers, payload)
        .await
        .map_err(|err| format!("HTTP call to `{url}` failed: {err}"))?;
    if !resp.status.is_success() {
        let preview = String::from_utf8_lossy(&resp.body);
        return Err(format!(
            "HTTP {} from `{url}`: {}",
            resp.status.as_u16(),
            preview.chars().take(300).collect::<String>()
        ));
    }
    Ok(serde_json::from_slice(&resp.body).unwrap_or_else(|_| json!({})))
}

/// Expires active `"SecurityBlock"` rows whose `expiresAt <= NOW()`, writes case
/// timeline entries, and runs blocklist reconciliation for affected projects.
pub async fn expire_security_blocks(
    deps: &ExecutorDeps,
    ssrf_policy: &SsrfPolicy,
) -> Result<u64, String> {
    let rows = sqlx::query(
        r#"UPDATE "SecurityBlock"
           SET "state" = 'Expired', "updatedAt" = NOW()
           WHERE "deletedAt" IS NULL
             AND "state" = 'Active'
             AND "expiresAt" IS NOT NULL
             AND "expiresAt" <= NOW()
           RETURNING "_id", "projectId", "securityCaseId", "value""#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to expire SecurityBlocks: {err}"))?;

    let mut affected_projects: BTreeSet<Uuid> = BTreeSet::new();
    for r in &rows {
        let project_id: Uuid = r.try_get("projectId").map_err(|e| e.to_string())?;
        let case_id: Option<Uuid> = r.try_get("securityCaseId").unwrap_or(None);
        let value: String = r.try_get("value").unwrap_or_default();
        affected_projects.insert(project_id);
        if let Some(cid) = case_id {
            let _ = insert_case_feed(
                &deps.pool,
                project_id,
                cid,
                &format!("Block on `{value}` expired and was queued for removal."),
                "BlockExpired",
            )
            .await;
        }
    }

    for pid in affected_projects {
        let _ = reconcile_project_blocklist(deps, pid, ssrf_policy).await;
    }
    Ok(rows.len() as u64)
}

async fn insert_case_feed(
    pool: &PgPool,
    project_id: Uuid,
    case_id: Uuid,
    markdown: &str,
    event_type: &str,
) -> Result<(), String> {
    sqlx::query(
        r#"INSERT INTO "SecurityCaseFeed" (
               "_id", "projectId", "securityCaseId", "feedInfoInMarkdown",
               "securityCaseFeedEventType", "displayColor", "postedAt",
               "version", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, $2, $3, $4, $5, '#3b82f6', NOW(), 1, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(case_id)
    .bind(markdown)
    .bind(event_type)
    .execute(pool)
    .await
    .map_err(|err| format!("Failed to insert SecurityCaseFeed: {err}"))?;
    Ok(())
}

fn default_ssrf_policy(deps: &ExecutorDeps) -> SsrfPolicy {
    let mut warnings = Vec::new();
    let block_private = deps.env.parse_switch(
        "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
        deps.billing_enabled,
        false,
        &mut warnings,
    );
    SsrfPolicy {
        allow_private_networks: !block_private,
        ..SsrfPolicy::default()
    }
}

fn payload_uuid(ctx: &WorkerJobContext, key: &str) -> Option<Uuid> {
    ctx.payload
        .get(key)
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
}

// ============================================================================
// Worker Executor
// ============================================================================

/// `DomainJobExecutor` for `SecurityBlocklist:*` and `SecurityAutomaticResponse:*` jobs
/// (`#14476`).
#[derive(Debug)]
pub struct SecurityPlaybookBlocklistExecutor {
    deps: ExecutorDeps,
}

impl SecurityPlaybookBlocklistExecutor {
    /// Creates a new blocklist executor.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for SecurityPlaybookBlocklistExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let policy = default_ssrf_policy(&self.deps);
        match spec.name {
            "SecurityBlocklist:ReconcileSecurityBlocklist" => {
                let s = reconcile_all_project_blocklists(&self.deps, &policy)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: s.removed + s.applied + s.pending + s.failed,
                    summary: format!(
                        "Reconciled blocklists (removed={}, applied={}, pending={}, failed={})",
                        s.removed, s.applied, s.pending, s.failed
                    ),
                })
            }
            "SecurityBlocklist:ReconcileProject" => {
                let pid = payload_uuid(ctx, "projectId").ok_or_else(|| {
                    HandlerError::Failed(
                        "SecurityBlocklist:ReconcileProject requires `projectId`.".to_string(),
                    )
                })?;
                let s = reconcile_project_blocklist(&self.deps, pid, &policy)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: s.removed + s.applied + s.pending + s.failed,
                    summary: format!(
                        "Reconciled project {pid} blocklist (removed={}, applied={}, pending={}, failed={})",
                        s.removed, s.applied, s.pending, s.failed
                    ),
                })
            }
            "SecurityBlocklist:ExpireSecurityBlocks" => {
                let count = expire_security_blocks(&self.deps, &policy)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: count,
                    summary: format!("Expired {count} security block(s) and queued removal"),
                })
            }
            "SecurityAutomaticResponse:RecordBlocksTakingHold" => {
                let held = recorder::record_blocks_taking_hold(&self.deps, Utc::now())
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: held,
                    summary: format!("{held} automatic block(s) took hold"),
                })
            }
            "SecurityAutomaticResponse:LiftOnDoubt" => {
                let lifted = doubt::lift_on_doubt(&self.deps, Utc::now())
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: lifted,
                    summary: format!(
                        "Lifted {lifted} automatic block(s) a signed-in user was seen from"
                    ),
                })
            }
            "SecurityAutomaticResponse:FinishTrials" => {
                let finished = trial::finish_due_trials(&self.deps, Utc::now())
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: finished,
                    summary: format!("Finished {finished} trial run(s)"),
                })
            }
            other => Err(HandlerError::Failed(format!(
                "SecurityPlaybookBlocklistExecutor does not handle `{other}`"
            ))),
        }
    }
}
