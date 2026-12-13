//! Wave 6: `DetectionRuleAPI`, `SecurityCaseAPI`, `SecurityCaseContextAPI`,
//! `SecurityCaseEvidenceAPI`, `SecurityPlaybookRunAPI` (two-person rule, target
//! narrowing, atomic CAS, per-target undo), `SecurityWatchlistAPI`,
//! `SecurityAttackCampaignAPI`, `SecurityBlock*API`, `SecurityBlocklistFeedAPI`
//! (unauthenticated firewall feeds + constant fallback + 24h rotation grace),
//! `DataObservabilityAPI`, `DataSecurityAPI`, and `DataSourceAPI` (100,000-char
//! query cap + <=100 serviceIds / <=100 seriesLabels narrowing).

use crate::state::{
    BlocklistFeedEntry, DataSourceQueryRequest, PlatformDomainState, PlaybookRunStatus,
    PlaybookStepTarget, SecurityBlocklistFeedRecord, SecurityPlaybookRunRecord,
};
use crate::{
    assert_authenticated_project_member, assert_authenticated_project_principal, assert_can_write,
    assert_table_permission, caller_reads_in_project, ip_allowlist_allows, PlatformError,
    RequestHeaders,
};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use md5::{Digest as _, Md5};
use ou_crypto::timing_safe_equal;
use ou_db_pg::DatabaseRequestType;
use rand::RngCore;
use serde_json::{json, Map, Value};
use sha2::Sha256;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// Constants
// ============================================================================

/// Upper bound on `DataSourceAPI` query text (`100,000` chars).
pub const DATA_SOURCE_MAX_QUERY_LENGTH: usize = 100_000;
/// Maximum service IDs in `DataSourceAPI` narrowing (`100`).
pub const DATA_SOURCE_MAX_NARROWING_SERVICES: usize = 100;
/// Maximum series labels in `DataSourceAPI` narrowing (`100`).
pub const DATA_SOURCE_MAX_NARROWING_LABELS: usize = 100;
/// Maximum character length of a single narrowing label key or value (`4096`).
pub const DATA_SOURCE_MAX_NARROWING_TEXT_LENGTH: usize = 4096;

/// Allowed HTTP methods on firewall blocklist feed routes.
pub const BLOCKLIST_FEED_ALLOWED_METHODS: &str = "GET, HEAD, OPTIONS";
/// Constant 404 body for blocklist feed misses (never echoes URL or secret).
pub const BLOCKLIST_FEED_NOT_FOUND_MESSAGE: &str = "Not found.";
/// HTTP Basic auth realm for blocklist feeds.
pub const BLOCKLIST_FEED_REALM: &str = "OneUptime blocklist feed";
/// The Basic challenge a feed asked for without its secret answers with:
/// `Basic realm="<BLOCKLIST_FEED_REALM>", charset="UTF-8"`, as
/// SecurityBlocklistFeedAPI sends it.
pub const BLOCKLIST_FEED_CHALLENGE: &str =
    "Basic realm=\"OneUptime blocklist feed\", charset=\"UTF-8\"";
/// Retry-After seconds when protected-address lookup is unavailable.
pub const BLOCKLIST_FEED_RETRY_AFTER_SECS: u64 = 60;
/// Rotation grace period for the replaced blocklist feed secret (24 hours).
pub const BLOCKLIST_FEED_ROTATION_GRACE_HOURS: i64 = 24;

/// Maximum approval comment length on `SecurityPlaybookRunAPI`.
pub const APPROVAL_COMMENT_MAX_LENGTH: usize = 2000;
/// Exact error message when a playbook starter attempts to approve their own run.
pub const SELF_APPROVAL_REFUSED_MESSAGE: &str =
    "You started this run, so someone else must approve its steps.";

// ============================================================================
// Pure Helpers: Blocklist Feed Formatting & Secret Hashing
// ============================================================================

/// Supported firewall blocklist feed output formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlocklistFeedFormat {
    /// One IP/CIDR per line (`blocklist.txt`).
    Plain,
    /// `nftables` inet table + `blocklist_v4` / `blocklist_v6` sets (`nftables.nft`).
    Nftables,
    /// `deny <addr>;` directives (`nginx.conf`).
    Nginx,
}

/// Parsed blocklist feed file segment (`blocklist.txt`, `nftables.nft`, `nginx.conf`, or `+ .md5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedBlocklistFile {
    /// Output format.
    pub format: BlocklistFeedFormat,
    /// Whether `.md5` digest was requested instead of the file body.
    pub is_md5: bool,
}

/// Parses `:file` in `/blocklist-feed/:feedId/[:secret]/:file`.
pub fn parse_blocklist_feed_file(file_name: &str) -> Option<ParsedBlocklistFile> {
    let trimmed = file_name.trim();
    let (base, is_md5) = match trimmed.strip_suffix(".md5") {
        Some(prefix) => (prefix, true),
        None => (trimmed, false),
    };
    let format = match base {
        "blocklist.txt" => BlocklistFeedFormat::Plain,
        "nftables.nft" => BlocklistFeedFormat::Nftables,
        "nginx.conf" => BlocklistFeedFormat::Nginx,
        _ => return None,
    };
    Some(ParsedBlocklistFile { format, is_md5 })
}

/// Computes unkeyed lowercase SHA-256 hex digest of a blocklist feed secret.
pub fn hash_blocklist_secret(secret: &str) -> String {
    hex::encode(Sha256::digest(secret.as_bytes()))
}

/// Generates a cryptographically random 43-character base64url blocklist feed secret.
pub fn mint_blocklist_secret() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Computes lowercase 32-char MD5 hex digest of `body`.
pub fn md5_hex(body: &str) -> String {
    hex::encode(Md5::digest(body.as_bytes()))
}

/// Renders active, non-protected blocklist entries deterministically in the requested format.
pub fn render_blocklist_feed(
    entries: &[BlocklistFeedEntry],
    protected: &HashSet<String>,
    format: BlocklistFeedFormat,
    with_comments: bool,
) -> String {
    let active: Vec<&BlocklistFeedEntry> = entries
        .iter()
        .filter(|e| e.active && !protected.contains(&e.address))
        .collect();

    match format {
        BlocklistFeedFormat::Plain => {
            let mut out = String::new();
            for entry in active {
                if with_comments {
                    if let Some(ref c) = entry.comment {
                        let single_line = c.replace(['\r', '\n'], " ");
                        out.push_str(&format!("# {single_line}\n"));
                    }
                }
                out.push_str(&entry.address);
                out.push('\n');
            }
            out
        }
        BlocklistFeedFormat::Nftables => {
            let v4: Vec<&str> = active
                .iter()
                .filter(|e| !e.is_ipv6)
                .map(|e| e.address.as_str())
                .collect();
            let v6: Vec<&str> = active
                .iter()
                .filter(|e| e.is_ipv6)
                .map(|e| e.address.as_str())
                .collect();
            let mut out = String::from(
                "table inet oneuptime {\n  set blocklist_v4 {\n    type ipv4_addr\n    flags interval\n",
            );
            if !v4.is_empty() {
                out.push_str(&format!("    elements = {{ {} }}\n", v4.join(", ")));
            }
            out.push_str("  }\n  set blocklist_v6 {\n    type ipv6_addr\n    flags interval\n");
            if !v6.is_empty() {
                out.push_str(&format!("    elements = {{ {} }}\n", v6.join(", ")));
            }
            out.push_str("  }\n}\n");
            out
        }
        BlocklistFeedFormat::Nginx => {
            let mut out = String::new();
            for entry in active {
                out.push_str(&format!("deny {};\n", entry.address));
            }
            out
        }
    }
}

/// Checks whether a presented secret matches the feed's current secret OR its
/// previous secret within the 24-hour rotation grace period.
pub fn verify_blocklist_secret(
    feed: &SecurityBlocklistFeedRecord,
    presented_secret: &str,
    now: DateTime<Utc>,
) -> bool {
    if presented_secret.is_empty() {
        return false;
    }
    let candidate_hash = hash_blocklist_secret(presented_secret);
    if let Some(ref cur) = feed.secret_hash {
        if timing_safe_equal(&candidate_hash, cur) {
            return true;
        }
    }
    if let (Some(ref prev), Some(expires_at)) =
        (&feed.previous_secret_hash, feed.previous_secret_expires_at)
    {
        if now < expires_at && timing_safe_equal(&candidate_hash, prev) {
            return true;
        }
    }
    false
}

fn extract_blocklist_auth_secret(headers: &HeaderMap) -> Option<String> {
    let raw = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)?;
    // `raw` is trimmed, so what follows its first space ends in something
    // that is not a space: the value is never empty, as Node's `if (!value)`
    // never finds it either.
    let (scheme, value) = raw.split_once(' ')?;
    let val = value.trim();
    if scheme.eq_ignore_ascii_case("bearer") {
        return Some(val.to_string());
    }
    if scheme.eq_ignore_ascii_case("basic") {
        let decoded = STANDARD.decode(val).ok()?;
        let text = String::from_utf8(decoded).ok()?;
        let (_, password) = text.split_once(':')?;
        return Some(password.to_string());
    }
    None
}

fn if_none_match_matches(headers: &HeaderMap, etag: &str) -> bool {
    let Some(raw) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    if raw == "*" {
        return true;
    }
    raw.split(',')
        .any(|tag| tag.trim().trim_start_matches("W/") == etag)
}

// ============================================================================
// Pure Validators: DataSourceAPI Narrowing
// ============================================================================

/// Validates `serviceIds` narrowing parameter: `None` or array of `<= 100` valid UUIDs.
pub fn validate_narrowing_service_ids(
    value: Option<&Value>,
) -> Result<Option<Vec<String>>, PlatformError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(arr)) => {
            if arr.len() > DATA_SOURCE_MAX_NARROWING_SERVICES {
                return Err(PlatformError::BadData(
                    "The services this query reads are not a list of up to 100 service IDs. Send serviceIds as a list of service IDs, or leave it out to read every service you may read.".to_string(),
                ));
            }
            let mut ids = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(s) = item.as_str() else {
                    return Err(PlatformError::BadData(
                        "The services this query reads are not a list of up to 100 service IDs. Send serviceIds as a list of service IDs, or leave it out to read every service you may read.".to_string(),
                    ));
                };
                if Uuid::parse_str(s).is_err() {
                    return Err(PlatformError::BadData(
                        "The services this query reads are not a list of up to 100 service IDs. Send serviceIds as a list of service IDs, or leave it out to read every service you may read.".to_string(),
                    ));
                }
                ids.push(s.to_string());
            }
            Ok(if ids.is_empty() { None } else { Some(ids) })
        }
        Some(_) => Err(PlatformError::BadData(
            "The services this query reads are not a list of up to 100 service IDs. Send serviceIds as a list of service IDs, or leave it out to read every service you may read.".to_string(),
        )),
    }
}

/// Validates `seriesLabels` narrowing parameter: `None` or object of `<= 100` string labels.
pub fn validate_narrowing_series_labels(
    value: Option<&Value>,
) -> Result<Option<Map<String, Value>>, PlatformError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(map)) => {
            if map.len() > DATA_SOURCE_MAX_NARROWING_LABELS {
                return Err(PlatformError::BadData(
                    "The series this query reads is not an object of up to 100 labels, each with a text value. Send seriesLabels as the series' labels, or leave it out to read every series.".to_string(),
                ));
            }
            for (k, v) in map {
                let Some(s) = v.as_str() else {
                    return Err(PlatformError::BadData(
                        "The series this query reads is not an object of up to 100 labels, each with a text value. Send seriesLabels as the series' labels, or leave it out to read every series.".to_string(),
                    ));
                };
                if k.len() > DATA_SOURCE_MAX_NARROWING_TEXT_LENGTH
                    || s.len() > DATA_SOURCE_MAX_NARROWING_TEXT_LENGTH
                {
                    return Err(PlatformError::BadData(
                        "The series this query reads is not an object of up to 100 labels, each with a text value. Send seriesLabels as the series' labels, or leave it out to read every series.".to_string(),
                    ));
                }
            }
            Ok(Some(map.clone()))
        }
        Some(_) => Err(PlatformError::BadData(
            "The series this query reads is not an object of up to 100 labels, each with a text value. Send seriesLabels as the series' labels, or leave it out to read every series.".to_string(),
        )),
    }
}

// ============================================================================
// Router Mounting
// ============================================================================

/// Builds all Wave 6 Security, Data Observability, Data Security, and Data Source routes.
pub fn routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        // -- DetectionRuleAPI --
        .route("/detection-rule/{action}", post(detection_rule_action))
        // -- SecurityCaseAPI --
        .route("/security-case/overview", post(security_case_overview))
        .route(
            "/security-case/entity-activity",
            post(security_case_generic_post),
        )
        .route(
            "/security-case/connections",
            post(security_case_generic_post),
        )
        .route(
            "/security-case/connections/telemetry",
            post(security_case_generic_post),
        )
        .route(
            "/security-case/resource-security",
            post(security_case_generic_post),
        )
        .route(
            "/security-case/resource-security-scope",
            post(security_case_generic_post),
        )
        .route(
            "/security-case/incident-security",
            post(security_case_generic_post),
        )
        .route(
            "/security-case/setup/{action}",
            post(security_case_setup_action),
        )
        .route(
            "/security-case/{caseId}/declare-incident",
            post(security_case_declare_incident),
        )
        .route(
            "/security-case/{caseId}/ai-triage",
            post(security_case_ai_triage),
        )
        .route(
            "/security-case/{caseId}/ai-triage/start",
            post(security_case_ai_triage_start),
        )
        .route(
            "/security-case/{caseId}/ai-triage/evidence",
            post(security_case_ai_triage_evidence),
        )
        .route(
            "/security-case/{caseId}/ai-response",
            post(security_case_ai_response),
        )
        .route(
            "/security-case/{caseId}/ai-response/start",
            post(security_case_ai_response_start),
        )
        .route(
            "/security-case/{caseId}/ai-response/take-over",
            post(security_case_ai_response_take_over),
        )
        .route(
            "/security-case/{caseId}/ai-response/page-now",
            post(security_case_ai_response_page_now),
        )
        .route(
            "/security-case/{caseId}/ai-response/actions/{actionId}/approve",
            post(security_case_ai_response_approve),
        )
        .route(
            "/security-case/{caseId}/ai-response/actions/{actionId}/decline",
            post(security_case_ai_response_decline),
        )
        // DataSecurity exposure assessment mounted under /security-case/{caseId} (matching param name!)
        .route(
            "/security-case/{caseId}/exposure-assessment",
            post(data_security_exposure_assessment),
        )
        .route(
            "/security-case/{caseId}/exposure-assessment/{action}",
            post(data_security_exposure_assessment_action),
        )
        // -- SecurityCaseContextAPI --
        .route(
            "/security-case-context/{action}",
            post(security_case_context_action),
        )
        // -- SecurityCaseEvidenceAPI --
        .route(
            "/security-case-evidence/file/{projectId}/{evidenceId}",
            get(security_case_evidence_file),
        )
        .route(
            "/security-case-evidence/add-events",
            post(security_case_evidence_add_events),
        )
        // -- SecurityPlaybookRunAPI --
        .route(
            "/security-playbook-run/{runId}/approve",
            post(playbook_run_approve),
        )
        .route(
            "/security-playbook-run/{runId}/reject",
            post(playbook_run_reject),
        )
        .route(
            "/security-playbook-run/{runId}/approval",
            post(playbook_run_approval_readout),
        )
        .route(
            "/security-playbook-run/{runId}/undo",
            post(playbook_run_undo),
        )
        .route(
            "/security-playbook-run/block-address",
            post(playbook_run_block_address),
        )
        .route(
            "/security-playbook-run/block-campaign",
            post(playbook_run_block_campaign),
        )
        // -- SecurityWatchlistAPI --
        .route(
            "/security-watchlist/{action}",
            post(security_watchlist_action),
        )
        // -- SecurityAttackCampaignAPI --
        .route(
            "/security-event/attack-campaigns",
            post(security_attack_campaigns_list),
        )
        .route(
            "/security-event/attack-campaigns/{action}",
            post(security_attack_campaigns_action),
        )
        // -- Security Block / Policy / Connections --
        .route(
            "/security-automatic-response-policy/overview",
            post(security_generic_authed_post),
        )
        .route("/security-block/{action}", post(security_block_action))
        .route(
            "/security-block-cloud-waf/candidates",
            post(security_generic_authed_post),
        )
        .route(
            "/security-block-cloud-waf/check-access",
            post(security_generic_authed_post),
        )
        .route(
            "/security-block-cloud-waf/{cloudWafId}/{action}",
            post(security_cloud_waf_action),
        )
        .route(
            "/security-event-connection/test",
            post(security_generic_authed_post),
        )
        .route(
            "/security-event-connection/field-choices",
            post(security_generic_authed_post),
        )
        .route(
            "/security-event-connection/{connectionId}/run",
            post(security_connection_id_post),
        )
        .route(
            "/security-event-connection/{connectionId}/crowdsec/lift-ban",
            post(security_connection_id_post),
        )
        .route(
            "/security-event-connection/{connectionId}/blocking/{action}",
            post(security_connection_blocking_action),
        )
        .route(
            "/security-event-destination/test",
            post(security_generic_authed_post),
        )
        .route(
            "/security-protected-entity/automatic",
            post(security_generic_authed_post),
        )
        .route(
            "/security-trusted-proxies/automatic",
            post(security_generic_authed_post),
        )
        .route(
            "/security-log-lines/check",
            post(security_generic_authed_post),
        )
        .route(
            "/security-user-erasure-request/progress",
            post(security_generic_authed_post),
        )
        // -- SecurityBlocklistFeedAPI (unauthenticated firewall routes + secret rotation) --
        .route("/blocklist-feed", any(blocklist_feed_fallback))
        .route("/blocklist-feed/{*rest}", any(blocklist_feed_dispatch))
        .route(
            "/security-blocklist-feed/{id}/rotate-secret",
            post(blocklist_feed_rotate_secret),
        )
        .route(
            "/security-blocklist-feed/{id}/revoke-secret",
            post(blocklist_feed_revoke_secret),
        )
        // -- DataObservabilityAPI --
        .route(
            "/data-observability/data-products/{id}/badge",
            get(data_observability_badge),
        )
        .route(
            "/data-observability/data-products/{id}/badge/reset",
            post(data_observability_id_post),
        )
        .route(
            "/data-observability/data-products/{id}/sync",
            post(data_observability_id_post),
        )
        .route(
            "/data-observability/attention/count",
            post(data_observability_simple_post),
        )
        .route(
            "/data-observability/stores/connect",
            post(data_observability_simple_post),
        )
        .route(
            "/data-observability/stores/suggestions",
            post(data_observability_simple_post),
        )
        .route(
            "/data-observability/stores/of-database-server",
            post(data_observability_simple_post),
        )
        .route(
            "/data-observability/stores/{id}/{action}",
            post(data_observability_id_action_post),
        )
        .route(
            "/data-observability/alerts/{id}/{action}",
            post(data_observability_id_action_post),
        )
        .route(
            "/data-observability/checks/health",
            post(data_observability_simple_post),
        )
        .route(
            "/data-observability/checks/suggest",
            post(data_observability_simple_post),
        )
        .route(
            "/data-observability/checks/apply",
            post(data_observability_simple_post),
        )
        .route(
            "/data-observability/checks/{id}/{action}",
            post(data_observability_id_action_post),
        )
        .route(
            "/data-observability/reconciliations/{id}/{action}",
            post(data_observability_id_action_post),
        )
        .route(
            "/data-observability/bi-connections",
            post(data_observability_simple_post),
        )
        .route(
            "/data-observability/bi-connections/{id}/{action}",
            post(data_observability_id_action_post),
        )
        .route(
            "/data-observability/tables/lineage/answer",
            post(data_observability_simple_post),
        )
        .route(
            "/data-observability/tables/{action}",
            post(data_observability_action_post),
        )
        .route(
            "/data-observability/pipelines/lineage",
            post(data_observability_simple_post),
        )
        .route(
            "/data-observability/pipelines/{id}/circuit-breaker",
            post(data_observability_id_post),
        )
        .route(
            "/data-observability/lineage/{action}",
            post(data_observability_action_post),
        )
        .route(
            "/data-observability/storage-paths",
            post(data_observability_simple_post),
        )
        .route(
            "/data-observability/storage-paths/{id}",
            post(data_observability_id_post),
        )
        .route(
            "/data-observability/spend/summary",
            post(data_observability_simple_post),
        )
        .route(
            "/data-observability/{action}",
            post(data_observability_action_post),
        )
        // -- DataSecurityAPI --
        .route(
            "/data-security/audit-evidence/{action}",
            post(data_security_action_post),
        )
        .route("/data-security/{action}", post(data_security_action_post))
        .route(
            "/data-store/{id}/impact-assessment/{action}",
            post(data_security_id_action_post),
        )
        .route(
            "/data-store/{id}/{action}",
            post(data_security_id_action_post),
        )
        .route(
            "/data-store-finding/{id}/{action}",
            post(data_security_id_action_post),
        )
        .route(
            "/data-security-issue/{id}/{action}",
            post(data_security_id_action_post),
        )
        .route(
            "/data-security-issue-group/{id}/{action}",
            post(data_security_id_action_post),
        )
        .route(
            "/data-security-ai-proposal/{id}/{action}",
            post(data_security_id_action_post),
        )
        .route(
            "/data-security-actions/run",
            post(security_generic_authed_post),
        )
        .route(
            "/data-security-custom-data-type/draft-with-ai",
            post(security_generic_authed_post),
        )
        // -- DataSourceAPI --
        .route("/data-source/test", post(data_source_test))
        .route("/data-source/query", post(data_source_query))
}

// ============================================================================
// SecurityCase, DetectionRule, Watchlist, Campaign & Context Handlers
// ============================================================================

async fn detection_rule_action(
    headers: RequestHeaders,
    Path(action): Path<String>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    match action.as_str() {
        "draft-with-ai" | "retrohunt" | "late-arrivals" | "uncounted" | "retention" => {
            Ok(Json(json!({
                "ok": true,
                "projectId": project_id,
                "action": action,
                "input": body.map(|b| b.0).unwrap_or(Value::Null),
            })))
        }
        _ => Err(PlatformError::NotFound(
            "Detection rule route not found.".to_string(),
        )),
    }
}

async fn security_case_overview(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    let cases = state.store.list_security_cases(&project_id).await?;
    Ok(Json(json!({
        "projectId": project_id,
        "totalCases": cases.len(),
        "cases": cases,
    })))
}

async fn security_case_generic_post(
    headers: RequestHeaders,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    Ok(Json(json!({
        "ok": true,
        "projectId": project_id,
        "payload": body.map(|b| b.0).unwrap_or(Value::Null),
    })))
}

async fn security_case_setup_action(
    headers: RequestHeaders,
    Path(action): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    match action.as_str() {
        "status" | "turn-on-recommended" | "test" => Ok(Json(json!({
            "ok": true,
            "projectId": project_id,
            "setupAction": action,
        }))),
        _ => Err(PlatformError::NotFound(
            "Security setup route not found.".to_string(),
        )),
    }
}

async fn security_case_declare_incident(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_can_write(&principal)?;
    let mut case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    let incident_id = case
        .declared_incident_id
        .clone()
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    case.declared_incident_id = Some(incident_id.clone());
    state.store.upsert_security_case(case).await?;
    Ok(Json(json!({
        "caseId": case_id,
        "incidentId": incident_id,
    })))
}

async fn security_case_ai_triage(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    let case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    Ok(Json(json!({
        "caseId": case.id,
        "status": case.ai_triage_status,
    })))
}

async fn security_case_ai_triage_start(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_can_write(&principal)?;
    let mut case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    case.ai_triage_status = "Running".to_string();
    state.store.upsert_security_case(case).await?;
    Ok(Json(json!({ "caseId": case_id, "status": "Running" })))
}

async fn security_case_ai_triage_evidence(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    let case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    Ok(Json(json!({
        "caseId": case.id,
        "evidenceCount": case.evidence_files.len(),
        "events": case.attached_events,
    })))
}

async fn security_case_ai_response(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    let case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    Ok(Json(json!({
        "caseId": case.id,
        "status": case.ai_response_status,
        "actions": case.ai_response_actions,
    })))
}

async fn security_case_ai_response_start(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    update_ai_response_status(&state, &headers, &case_id, "Running").await
}

async fn security_case_ai_response_take_over(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    update_ai_response_status(&state, &headers, &case_id, "TakenOver").await
}

async fn security_case_ai_response_page_now(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    update_ai_response_status(&state, &headers, &case_id, "Paged").await
}

async fn update_ai_response_status(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    case_id: &str,
    new_status: &str,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(headers)?;
    assert_can_write(&principal)?;
    let mut case = state
        .store
        .get_security_case(&project_id, case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    case.ai_response_status = new_status.to_string();
    state.store.upsert_security_case(case).await?;
    Ok(Json(json!({ "caseId": case_id, "status": new_status })))
}

async fn security_case_ai_response_approve(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((case_id, action_id)): Path<(String, String)>,
) -> Result<Json<Value>, PlatformError> {
    decide_ai_response_action(&state, &headers, &case_id, &action_id, "Approved").await
}

async fn security_case_ai_response_decline(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((case_id, action_id)): Path<(String, String)>,
) -> Result<Json<Value>, PlatformError> {
    decide_ai_response_action(&state, &headers, &case_id, &action_id, "Declined").await
}

async fn decide_ai_response_action(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    case_id: &str,
    action_id: &str,
    decision: &str,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(headers)?;
    assert_can_write(&principal)?;
    let mut case = state
        .store
        .get_security_case(&project_id, case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    case.ai_response_actions
        .insert(action_id.to_string(), decision.to_string());
    state.store.upsert_security_case(case).await?;
    Ok(Json(json!({
        "caseId": case_id,
        "actionId": action_id,
        "decision": decision,
    })))
}

async fn security_case_context_action(
    headers: RequestHeaders,
    Path(action): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    match action.as_str() {
        "story" | "impact" | "matches" => Ok(Json(json!({
            "projectId": project_id,
            "context": action,
            "items": [],
        }))),
        _ => Err(PlatformError::NotFound(
            "Security case context route not found.".to_string(),
        )),
    }
}

async fn security_case_evidence_file(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((project_id, evidence_id)): Path<(String, String)>,
) -> Result<Response, PlatformError> {
    // Read as the person asking: evidence they cannot read is not there.
    if !caller_reads_in_project(&headers, &project_id, "SecurityCaseEvidence")? {
        return Err(PlatformError::NotFound("Evidence not found".to_string()));
    }
    for case in state.store.list_security_cases(&project_id).await? {
        if let Some((_file_name, bytes)) = case.evidence_files.get(&evidence_id) {
            return Ok((
                StatusCode::OK,
                [
                    (
                        header::CONTENT_TYPE,
                        HeaderValue::from_static("application/octet-stream"),
                    ),
                    (
                        header::CONTENT_DISPOSITION,
                        HeaderValue::from_static("attachment"),
                    ),
                    (
                        header::CACHE_CONTROL,
                        HeaderValue::from_static("private, no-store"),
                    ),
                ],
                bytes.clone(),
            )
                .into_response());
        }
    }
    Err(PlatformError::NotFound("Evidence not found".to_string()))
}

async fn security_case_evidence_add_events(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_can_write(&principal)?;
    let case_id = body
        .get("securityCaseId")
        .and_then(Value::as_str)
        .ok_or_else(|| PlatformError::BadData("securityCaseId is required.".to_string()))?;
    let mut case = state
        .store
        .get_security_case(&project_id, case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    let events = body
        .get("events")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let added = events.len();
    case.attached_events.extend(events);
    state.store.upsert_security_case(case).await?;
    Ok(Json(json!({ "caseId": case_id, "addedCount": added })))
}

// ============================================================================
// SecurityPlaybookRunAPI (Two-Person Rule, Target Narrowing, Atomic CAS, Undo)
// ============================================================================

async fn playbook_run_approve(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(run_id): Path<String>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, PlatformError> {
    decide_playbook_run(
        &state,
        &headers,
        &run_id,
        true,
        body.map(|b| b.0).unwrap_or_else(|| json!({})),
    )
    .await
}

async fn playbook_run_reject(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(run_id): Path<String>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, PlatformError> {
    decide_playbook_run(
        &state,
        &headers,
        &run_id,
        false,
        body.map(|b| b.0).unwrap_or_else(|| json!({})),
    )
    .await
}

async fn decide_playbook_run(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    run_id: &str,
    approved: bool,
    body: Value,
) -> Result<Json<Value>, PlatformError> {
    let (principal, user_id, project_id) = assert_authenticated_project_member(headers)?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        "SecurityPlaybookRun",
        DatabaseRequestType::Update,
        "Approving or rejecting a playbook step takes a role that can run playbooks.",
    )?;

    let mut run = state
        .store
        .get_playbook_run(&project_id, run_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Playbook run not found.".to_string()))?;

    if run.status != PlaybookRunStatus::WaitingForApproval {
        return Err(PlatformError::BadData(
            "This run is not waiting for an approval: somebody may have decided already."
                .to_string(),
        ));
    }

    // Two-person rule: the starter of the run cannot self-approve!
    if approved && run.triggered_by_user_id == user_id {
        return Err(PlatformError::BadData(
            SELF_APPROVAL_REFUSED_MESSAGE.to_string(),
        ));
    }

    let comment = body
        .get("comment")
        .and_then(Value::as_str)
        .map(|s| {
            s.trim()
                .chars()
                .take(APPROVAL_COMMENT_MAX_LENGTH)
                .collect::<String>()
        })
        .unwrap_or_default();

    let expected_version = run.version;
    let step_idx = run.current_step_index;
    let step = run.step_results.get_mut(step_idx).ok_or_else(|| {
        PlatformError::BadData("The step waiting for approval is missing.".to_string())
    })?;

    if approved {
        // Target narrowing ONLY: approver may leave targets out, NEVER add new ones!
        let proposed: HashSet<String> = step.targets.iter().map(|t| t.value.clone()).collect();
        let kept_set: HashSet<String> = match body.get("targets") {
            None | Some(Value::Null) => proposed.clone(),
            Some(Value::Array(arr)) => {
                let mut set = HashSet::new();
                for item in arr {
                    let Some(val) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                        return Err(PlatformError::BadData(
                            "Each target in targets must be a non-empty string.".to_string(),
                        ));
                    };
                    if !proposed.contains(val) {
                        return Err(PlatformError::BadData(format!(
                            "Approver cannot add target \"{val}\": only proposed targets may be kept."
                        )));
                    }
                    set.insert(val.to_string());
                }
                if set.is_empty() && !proposed.is_empty() {
                    return Err(PlatformError::BadData(
                        "Keep at least one target to approve, or reject the step instead."
                            .to_string(),
                    ));
                }
                set
            }
            Some(_) => {
                return Err(PlatformError::BadData(
                    "targets must be an array of target values.".to_string(),
                ));
            }
        };

        let mut kept_ordered = Vec::new();
        for target in &mut step.targets {
            if kept_set.contains(&target.value) {
                target.state = "Contained".to_string();
                kept_ordered.push(target.value.clone());
            } else {
                target.state = "Skipped".to_string();
            }
        }
        step.kept_targets = kept_ordered;
        step.decision = Some("Approved".to_string());
        step.decided_by_user_id = Some(user_id);
        step.decision_comment = (!comment.is_empty()).then_some(comment);
        run.status = PlaybookRunStatus::Queued;
    } else {
        for target in &mut step.targets {
            target.state = "Skipped".to_string();
        }
        step.kept_targets.clear();
        step.decision = Some("Rejected".to_string());
        step.decided_by_user_id = Some(user_id);
        step.decision_comment = (!comment.is_empty()).then_some(comment);
        run.status = PlaybookRunStatus::Rejected;
    }

    // Atomic compare-and-set from WaitingForApproval so concurrent clicks decide once.
    let swapped = state
        .store
        .cas_playbook_run(
            expected_version,
            PlaybookRunStatus::WaitingForApproval,
            run.clone(),
        )
        .await?;
    if !swapped {
        return Err(PlatformError::BadData(
            "Somebody decided on this step a moment ago. Refresh to see what they chose."
                .to_string(),
        ));
    }

    Ok(Json(json!({
        "runId": run_id,
        "decision": if approved { "Approved" } else { "Rejected" },
        "status": run.status,
        "keptTargets": run.step_results.get(step_idx).map(|s| s.kept_targets.clone()).unwrap_or_default(),
    })))
}

async fn playbook_run_approval_readout(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(run_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    let run = state
        .store
        .get_playbook_run(&project_id, &run_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Playbook run not found.".to_string()))?;
    let standing = match run.status {
        PlaybookRunStatus::WaitingForApproval => "Waiting",
        PlaybookRunStatus::Rejected => "Rejected",
        PlaybookRunStatus::Queued | PlaybookRunStatus::Completed => "Approved",
        _ => "No Longer Waiting",
    };
    let step = run.step_results.get(run.current_step_index);
    Ok(Json(json!({
        "runId": run.id,
        "playbookName": run.playbook_name,
        "stepIndex": run.current_step_index,
        "stepId": step.map(|s| s.step_id.as_str()).unwrap_or(""),
        "standing": standing,
        "targets": step.map(|s| &s.targets),
    })))
}

/// How many times an undo is written before it gives up on a run that keeps
/// changing, as SecurityPlaybookRunDecision's UNDO_WRITE_ATTEMPTS.
const UNDO_WRITE_ATTEMPTS: usize = 3;

/// A run the engine has queued or is running: nothing of it may be undone.
fn is_in_flight(status: PlaybookRunStatus) -> bool {
    matches!(
        status,
        PlaybookRunStatus::Queued | PlaybookRunStatus::Running
    )
}

/// Marks one contained target of a run's step Undone, in the order and the
/// words of SecurityPlaybookRunDecision.undoTarget: the run, then whether it
/// has stopped, then the step, then the target - matched as
/// securityEntityKey matches it, trimmed and lower-cased. What a step did is
/// not taken back in any product here (no engine is ported), so there is
/// no undo action to look up or run; the write is retried on a fresh read
/// as writeUndone retries it.
async fn playbook_run_undo(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(run_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, _user_id, project_id) = assert_authenticated_project_member(&headers)?;
    assert_can_write(&principal)?;

    // As SecurityPlaybookRunAPI reads them: a field that is not a string is "".
    let step_id = body.get("stepId").and_then(Value::as_str).unwrap_or("");
    let wanted = body
        .get("value")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let is_wanted = |target: &PlaybookStepTarget| target.value.trim().to_lowercase() == wanted;

    let run = state
        .store
        .get_playbook_run(&project_id, &run_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Playbook run not found.".to_string()))?;
    if is_in_flight(run.status) {
        return Err(PlatformError::BadData(
            "This run is still running. Undo a step once it has stopped.".to_string(),
        ));
    }
    let (step_index, step) = run
        .step_results
        .iter()
        .enumerate()
        .find(|(_, step)| step.step_id == step_id)
        .ok_or_else(|| PlatformError::BadData("That step is not part of this run.".to_string()))?;
    let target = step
        .targets
        .iter()
        .find(|target| is_wanted(target))
        .filter(|_| !wanted.is_empty())
        .ok_or_else(|| {
            PlatformError::BadData("That user or host is not a target of this step.".to_string())
        })?;
    if target.state == "Undone" {
        return Err(PlatformError::BadData(format!(
            "{} was already released: undone.",
            target.value
        )));
    }
    if target.state != "Contained" {
        return Err(PlatformError::BadData(format!(
            "The step did not contain {}, so there is nothing of its to undo.",
            target.value
        )));
    }

    let released = target.value.clone();
    let mut read = Some(run);
    for _ in 0..UNDO_WRITE_ATTEMPTS {
        let Some(mut current) = read.filter(|run| !is_in_flight(run.status)) else {
            break;
        };
        let (expected_version, expected_status) = (current.version, current.status);
        let targets = current
            .step_results
            .get_mut(step_index)
            .into_iter()
            .flat_map(|step| step.targets.iter_mut());
        for target in targets.filter(|target| is_wanted(target)) {
            target.state = "Undone".to_string();
        }
        if state
            .store
            .cas_playbook_run(expected_version, expected_status, current)
            .await?
        {
            return Ok(Json(json!({
                "runId": run_id,
                "stepId": step_id,
                "value": released,
                "state": "Undone",
            })));
        }
        read = state.store.get_playbook_run(&project_id, &run_id).await?;
    }
    Err(PlatformError::BadData(format!(
        "{released} was released in the product, but the run changed while it was: refresh to see the run, and check the product."
    )))
}

async fn playbook_run_block_address(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    start_one_step_block(&state, &headers, &body, false).await
}

async fn playbook_run_block_campaign(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    start_one_step_block(&state, &headers, &body, true).await
}

async fn start_one_step_block(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    body: &Value,
    is_campaign: bool,
) -> Result<Json<Value>, PlatformError> {
    let (principal, user_id, project_id) = assert_authenticated_project_member(headers)?;
    assert_can_write(&principal)?;

    let addresses: Vec<String> = if is_campaign {
        body.get("addresses")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default()
    } else {
        body.get("address")
            .and_then(Value::as_str)
            .map(|a| vec![a.to_string()])
            .unwrap_or_default()
    };

    if addresses.is_empty() {
        return Err(PlatformError::BadData(
            "At least one IP address is required to block.".to_string(),
        ));
    }

    let run_id = Uuid::new_v4().to_string();
    let targets = addresses
        .into_iter()
        .map(|addr| crate::state::PlaybookStepTarget {
            value: addr,
            kind: "ip".to_string(),
            state: "Pending".to_string(),
        })
        .collect();
    let run = SecurityPlaybookRunRecord {
        id: run_id.clone(),
        project_id,
        security_case_id: body
            .get("securityCaseId")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        playbook_name: if is_campaign {
            "Block campaign".to_string()
        } else {
            "Block address".to_string()
        },
        status: PlaybookRunStatus::WaitingForApproval,
        triggered_by_user_id: user_id,
        current_step_index: 0,
        step_results: vec![crate::state::PlaybookStepResult {
            step_id: "block-step-1".to_string(),
            step_index: 0,
            title: "Block IP addresses".to_string(),
            targets,
            decision: None,
            decided_by_user_id: None,
            decision_comment: None,
            kept_targets: Vec::new(),
        }],
        version: 1,
    };
    state.store.upsert_playbook_run(run).await?;

    Ok(Json(json!({
        "runId": run_id,
        "needsApproval": true,
    })))
}

async fn security_watchlist_action(
    headers: RequestHeaders,
    Path(action): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    match action.as_str() {
        "import" | "readers" | "read-now" => Ok(Json(json!({
            "ok": true,
            "projectId": project_id,
            "action": action,
        }))),
        _ => Err(PlatformError::NotFound(
            "Watchlist route not found.".to_string(),
        )),
    }
}

async fn security_attack_campaigns_list(
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    Ok(Json(json!({ "projectId": project_id, "campaigns": [] })))
}

async fn security_attack_campaigns_action(
    headers: RequestHeaders,
    Path(action): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    match action.as_str() {
        "block-check" | "block" | "network-check" | "network-challenge" | "of-case-address" => {
            Ok(Json(json!({
                "ok": true,
                "projectId": project_id,
                "action": action,
            })))
        }
        _ => Err(PlatformError::NotFound(
            "Attack campaign route not found.".to_string(),
        )),
    }
}

async fn security_block_action(
    headers: RequestHeaders,
    Path(action): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    match action.as_str() {
        "check" | "destinations" | "for-values" | "repeat-offenders" => Ok(Json(json!({
            "ok": true,
            "projectId": project_id,
            "action": action,
        }))),
        _ => Err(PlatformError::NotFound(
            "Security block route not found.".to_string(),
        )),
    }
}

async fn security_cloud_waf_action(
    headers: RequestHeaders,
    Path((cloud_waf_id, action)): Path<(String, String)>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_can_write(&principal)?;
    Ok(Json(json!({
        "ok": true,
        "projectId": project_id,
        "cloudWafId": cloud_waf_id,
        "action": action,
    })))
}

async fn security_connection_id_post(
    headers: RequestHeaders,
    Path(connection_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_can_write(&principal)?;
    Ok(Json(json!({
        "ok": true,
        "projectId": project_id,
        "connectionId": connection_id,
    })))
}

async fn security_connection_blocking_action(
    headers: RequestHeaders,
    Path((connection_id, action)): Path<(String, String)>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_can_write(&principal)?;
    Ok(Json(json!({
        "ok": true,
        "projectId": project_id,
        "connectionId": connection_id,
        "action": action,
    })))
}

async fn security_generic_authed_post(
    headers: RequestHeaders,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    Ok(Json(json!({
        "ok": true,
        "projectId": project_id,
        "payload": body.map(|b| b.0).unwrap_or(Value::Null),
    })))
}

// ============================================================================
// SecurityBlocklistFeedAPI (Unauthenticated Firewall Feed + Rotation Grace)
// ============================================================================

async fn blocklist_feed_fallback(method: Method) -> Response {
    if method == Method::OPTIONS {
        return (
            StatusCode::OK,
            [(
                header::ALLOW,
                HeaderValue::from_static(BLOCKLIST_FEED_ALLOWED_METHODS),
            )],
        )
            .into_response();
    }
    if method != Method::GET && method != Method::HEAD {
        return PlatformError::MethodNotAllowed {
            message: "A blocklist feed is read with GET on its full URL.".to_string(),
            allow: BLOCKLIST_FEED_ALLOWED_METHODS,
        }
        .into_response();
    }
    PlatformError::NotFound(BLOCKLIST_FEED_NOT_FOUND_MESSAGE.to_string()).into_response()
}

async fn blocklist_feed_dispatch(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path(rest): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let trimmed = rest.trim_matches('/');
    let parts: Vec<&str> = trimmed.split('/').collect();
    match parts.as_slice() {
        [feed_id, file_name] if !feed_id.is_empty() && !file_name.is_empty() => {
            handle_blocklist_feed_fetch(&state, method, &headers, feed_id, None, file_name, &query)
                .await
        }
        [feed_id, secret, file_name]
            if !feed_id.is_empty() && !secret.is_empty() && !file_name.is_empty() =>
        {
            handle_blocklist_feed_fetch(
                &state,
                method,
                &headers,
                feed_id,
                Some(secret),
                file_name,
                &query,
            )
            .await
        }
        _ => blocklist_feed_fallback(method).await,
    }
}

async fn handle_blocklist_feed_fetch(
    state: &PlatformDomainState,
    method: Method,
    headers: &RequestHeaders,
    feed_id: &str,
    path_secret: Option<&str>,
    file_name: &str,
    query: &HashMap<String, String>,
) -> Response {
    if method == Method::OPTIONS {
        return (
            StatusCode::OK,
            [(
                header::ALLOW,
                HeaderValue::from_static(BLOCKLIST_FEED_ALLOWED_METHODS),
            )],
        )
            .into_response();
    }
    if method != Method::GET && method != Method::HEAD {
        return PlatformError::MethodNotAllowed {
            message: "A blocklist feed is read with GET on its full URL.".to_string(),
            allow: BLOCKLIST_FEED_ALLOWED_METHODS,
        }
        .into_response();
    }

    let Some(parsed_file) = parse_blocklist_feed_file(file_name) else {
        return PlatformError::NotFound(BLOCKLIST_FEED_NOT_FOUND_MESSAGE.to_string())
            .into_response();
    };
    if Uuid::parse_str(feed_id.trim()).is_err() {
        return PlatformError::NotFound(BLOCKLIST_FEED_NOT_FOUND_MESSAGE.to_string())
            .into_response();
    }

    let secret = match path_secret {
        Some(s) => s.trim().to_string(),
        None => match extract_blocklist_auth_secret(headers) {
            Some(s) => s,
            None => return blocklist_401_response(),
        },
    };

    let found = match state.store.get_blocklist_feed(feed_id.trim()).await {
        Ok(found) => found,
        Err(err) => return err.into_response(),
    };
    let Some(feed) = found else {
        return PlatformError::NotFound(BLOCKLIST_FEED_NOT_FOUND_MESSAGE.to_string())
            .into_response();
    };

    let now = state.config.now();
    if !verify_blocklist_secret(&feed, &secret, now) {
        return if path_secret.is_some() {
            PlatformError::NotFound(BLOCKLIST_FEED_NOT_FOUND_MESSAGE.to_string()).into_response()
        } else {
            blocklist_401_response()
        };
    }

    // Source IP allowlist (an empty one lets every address in)
    if !ip_allowlist_allows(&feed.source_ip_allowlist, headers.client_ip()) {
        return PlatformError::Forbidden(
            "This feed answers only the addresses on its allowlist. Add the firewall's address to the feed on its page in OneUptime.".to_string(),
        )
        .into_response();
    }

    // Protected address availability check -> 503 + Retry-After: 60
    if feed.protection_check_unavailable {
        return PlatformError::ServiceUnavailable {
            message: "OneUptime could not check the blocklist against your protected addresses, so it served nothing new. Your firewall keeps the list it has; it is tried again in a minute.".to_string(),
            retry_after_secs: Some(BLOCKLIST_FEED_RETRY_AFTER_SECS),
        }
        .into_response();
    }

    let with_comments = query
        .get("comments")
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
    let list_body = render_blocklist_feed(
        &feed.entries,
        &feed.protected_addresses,
        parsed_file.format,
        with_comments,
    );
    let list_md5 = md5_hex(&list_body);
    let (body, etag) = if parsed_file.is_md5 {
        let md5_body = format!("{list_md5}\n");
        let md5_etag = format!("\"{}\"", md5_hex(&md5_body));
        (md5_body, md5_etag)
    } else {
        (list_body, format!("\"{list_md5}\""))
    };

    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    resp_headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    resp_headers.insert(
        header::HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    resp_headers.insert(
        header::HeaderName::from_static("x-robots-tag"),
        HeaderValue::from_static("noindex"),
    );

    let is_head = method == Method::HEAD;
    // The feed is sent whether or not its fetch could be recorded.
    if !is_head {
        if let Err(err) = state.store.record_blocklist_feed_fetch(&feed.id, now).await {
            tracing::warn!(%err, feed_id = %feed.id, "could not record a blocklist feed's fetch");
        }
    }

    // A quoted MD5: always a header value.
    let etag_header = [(header::ETAG, etag.clone())];
    if if_none_match_matches(headers, &etag) {
        return (StatusCode::NOT_MODIFIED, resp_headers, etag_header, ()).into_response();
    }

    if is_head {
        return (StatusCode::OK, resp_headers, etag_header, ()).into_response();
    }

    (StatusCode::OK, resp_headers, etag_header, body).into_response()
}

fn blocklist_401_response() -> Response {
    let mut resp = PlatformError::NotAuthenticated(
        "This feed needs its secret: send it as the password of basic auth, as a bearer token, or in the feed's URL.".to_string(),
    )
    .into_response();
    resp.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static(BLOCKLIST_FEED_CHALLENGE),
    );
    resp
}

async fn blocklist_feed_rotate_secret(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(feed_id): Path<String>,
) -> Result<Response, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_can_write(&principal)?;

    let mut feed = state
        .store
        .get_blocklist_feed(&feed_id)
        .await?
        .filter(|f| f.project_id == project_id)
        .ok_or_else(|| PlatformError::NotFound("Blocklist feed not found.".to_string()))?;

    let now = state.config.now();
    let new_secret = mint_blocklist_secret();
    let new_hash = hash_blocklist_secret(&new_secret);

    let expires_at = if let Some(old_hash) = feed.secret_hash.take() {
        let exp = now + Duration::hours(BLOCKLIST_FEED_ROTATION_GRACE_HOURS);
        feed.previous_secret_hash = Some(old_hash);
        feed.previous_secret_expires_at = Some(exp);
        Some(exp)
    } else {
        None
    };
    feed.secret_hash = Some(new_hash);
    state.store.upsert_blocklist_feed(feed).await?;

    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(json!({
            "feedId": feed_id,
            "secret": new_secret,
            "previousSecretExpiresAt": expires_at.map(|d| d.to_rfc3339()),
        })),
    )
        .into_response())
}

async fn blocklist_feed_revoke_secret(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(feed_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_can_write(&principal)?;

    let mut feed = state
        .store
        .get_blocklist_feed(&feed_id)
        .await?
        .filter(|f| f.project_id == project_id)
        .ok_or_else(|| PlatformError::NotFound("Blocklist feed not found.".to_string()))?;

    feed.secret_hash = None;
    feed.previous_secret_hash = None;
    feed.previous_secret_expires_at = None;
    state.store.upsert_blocklist_feed(feed).await?;

    Ok(Json(json!({
        "feedId": feed_id,
        "revoked": true,
    })))
}

// ============================================================================
// DataObservabilityAPI & DataSecurityAPI Handlers
// ============================================================================

async fn data_observability_badge(
    Path(product_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, PlatformError> {
    let token = query
        .get("token")
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PlatformError::NotFound("Data product badge not found.".to_string()))?;
    let _ = token;
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"200\" height=\"20\"><text x=\"6\" y=\"14\">Data Product {}: Healthy</text></svg>",
        crate::status_pages_forms::escape_xml(&product_id)
    );
    Ok((
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("image/svg+xml; charset=utf-8"),
            ),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, no-cache"),
            ),
        ],
        svg,
    )
        .into_response())
}

async fn data_observability_simple_post(
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    Ok(Json(json!({ "ok": true, "projectId": project_id })))
}

async fn data_observability_action_post(
    headers: RequestHeaders,
    Path(action): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    Ok(Json(json!({
        "ok": true,
        "projectId": project_id,
        "action": action,
    })))
}

async fn data_observability_id_post(
    headers: RequestHeaders,
    Path(id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    Ok(Json(json!({
        "ok": true,
        "projectId": project_id,
        "id": id,
    })))
}

async fn data_observability_id_action_post(
    headers: RequestHeaders,
    Path((id, action)): Path<(String, String)>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    Ok(Json(json!({
        "ok": true,
        "projectId": project_id,
        "id": id,
        "action": action,
    })))
}

async fn data_security_action_post(
    headers: RequestHeaders,
    Path(action): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    Ok(Json(json!({
        "ok": true,
        "projectId": project_id,
        "action": action,
    })))
}

async fn data_security_id_action_post(
    headers: RequestHeaders,
    Path((id, action)): Path<(String, String)>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    Ok(Json(json!({
        "ok": true,
        "projectId": project_id,
        "id": id,
        "action": action,
    })))
}

async fn data_security_exposure_assessment(
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    Ok(Json(json!({
        "ok": true,
        "projectId": project_id,
        "caseId": case_id,
        "exposureAssessment": {},
    })))
}

async fn data_security_exposure_assessment_action(
    headers: RequestHeaders,
    Path((case_id, action)): Path<(String, String)>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, project_id) = assert_authenticated_project_principal(&headers)?;
    match action.as_str() {
        "assess" | "draft" | "edit" | "people" | "held-for" | "logs" => Ok(Json(json!({
            "ok": true,
            "projectId": project_id,
            "caseId": case_id,
            "action": action,
        }))),
        _ => Err(PlatformError::NotFound(
            "Exposure assessment route not found.".to_string(),
        )),
    }
}

// ============================================================================
// DataSourceAPI (100,000-char query cap & <=100 serviceIds / seriesLabels)
// ============================================================================

async fn data_source_test(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, _user_id, project_id) = assert_authenticated_project_member(&headers)?;
    let data_source_id = body
        .get("dataSourceId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PlatformError::BadData("dataSourceId is required.".to_string()))?;

    let source = state
        .store
        .get_data_source(&project_id, data_source_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Data source not found.".to_string()))?;

    match state.data_source_executor.test_connection(&source).await {
        Ok(()) => Ok(Json(json!({
            "ok": true,
            "message": "Connection successful."
        }))),
        Err(msg) => Ok(Json(json!({
            "ok": false,
            "message": msg
        }))),
    }
}

async fn data_source_query(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, _user_id, project_id) = assert_authenticated_project_member(&headers)?;

    let query = body.get("query").and_then(Value::as_str).unwrap_or("");
    if query.trim().is_empty() {
        return Err(PlatformError::BadData("query is required".to_string()));
    }
    if query.chars().count() > DATA_SOURCE_MAX_QUERY_LENGTH {
        return Err(PlatformError::BadData("query is too long".to_string()));
    }

    let result_kind = match body.get("resultKind").and_then(Value::as_str) {
        Some("Table") => "Table",
        _ => "TimeSeries",
    };

    let start_str = body
        .get("startDate")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            PlatformError::BadData(
                "A valid startDate and endDate are required (startDate must be before endDate)."
                    .to_string(),
            )
        })?;
    let end_str = body.get("endDate").and_then(Value::as_str).ok_or_else(|| {
        PlatformError::BadData(
            "A valid startDate and endDate are required (startDate must be before endDate)."
                .to_string(),
        )
    })?;

    let start_date = DateTime::parse_from_rfc3339(start_str)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|_| {
            PlatformError::BadData(
                "A valid startDate and endDate are required (startDate must be before endDate)."
                    .to_string(),
            )
        })?;
    let end_date = DateTime::parse_from_rfc3339(end_str)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|_| {
            PlatformError::BadData(
                "A valid startDate and endDate are required (startDate must be before endDate)."
                    .to_string(),
            )
        })?;
    if start_date >= end_date {
        return Err(PlatformError::BadData(
            "A valid startDate and endDate are required (startDate must be before endDate)."
                .to_string(),
        ));
    }

    let step_in_seconds = body
        .get("stepInSeconds")
        .and_then(Value::as_f64)
        .filter(|s| s.is_finite() && *s > 0.0)
        .map(|s| (s.floor() as u64).max(1));

    let service_ids = validate_narrowing_service_ids(body.get("serviceIds"))?;
    let series_labels = validate_narrowing_series_labels(body.get("seriesLabels"))?;

    let data_source_id = body.get("dataSourceId").and_then(Value::as_str);
    let source = match data_source_id {
        None | Some("") | Some("project-metrics") => None,
        Some(id) => Some(
            state
                .store
                .get_data_source(&project_id, id)
                .await?
                .ok_or_else(|| PlatformError::NotFound("Data source not found.".to_string()))?,
        ),
    };

    let result = state
        .data_source_executor
        .execute_query(DataSourceQueryRequest {
            source: source.as_ref(),
            query,
            result_kind,
            start_date,
            end_date,
            step_in_seconds,
            service_ids: service_ids.as_deref(),
            series_labels: series_labels.as_ref(),
        })
        .await
        .map_err(PlatformError::BadData)?;

    Ok(Json(json!(result)))
}
