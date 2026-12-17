//! Wave 6: `DetectionRuleAPI`, `SecurityCaseAPI`, `SecurityCaseContextAPI`,
//! `SecurityCaseEvidenceAPI`, `SecurityPlaybookRunAPI` (two-person rule, target
//! narrowing, atomic CAS, per-target undo), `SecurityWatchlistAPI`,
//! `SecurityAttackCampaignAPI`, `SecurityBlock*API`, `SecurityBlocklistFeedAPI`
//! (unauthenticated firewall feeds + constant fallback + 24h rotation grace),
//! `DataObservabilityAPI`, `DataSecurityAPI`, and `DataSourceAPI` (100,000-char
//! query cap + <=100 serviceIds / <=100 seriesLabels narrowing).

use crate::dashboards_integrations::dashboard_pg_service;
use crate::security_connections;
use crate::security_data_hooks::network_address_block::{
    self, contains_block, parse as parse_address_block, AddressFamily,
};
use crate::security_data_hooks::security_blocklist_jobs::SECURITY_BLOCKLIST_RECONCILE_JOB;
use crate::security_data_hooks::security_case::RUN_PLAYBOOK_JOB_NAME;
use crate::security_data_hooks::security_record_hooks::{
    blocklist_feed_secret_hint, generate_blocklist_feed_secret,
};
use crate::state::{
    BlocklistFeedEntry, CallerPrincipal, DataSourceQueryRequest, DataSourceRecord,
    PlatformDomainState, PlaybookRunStatus, PlaybookStepTarget, SecurityBlocklistFeedRecord,
    SecurityPlaybookRunRecord,
};
use crate::telemetry_reads::service_filter_of;
use crate::unserved::{
    refusing, refusing_actions, refusing_each, Check, Envelope, Holding, Model, Permissions,
    Unserved,
};
use crate::{
    assert_authenticated_project_member, assert_authenticated_project_principal, assert_can_write,
    assert_table_permission, caller_reads_in_project, PlatformError, RequestHeaders,
};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post, MethodFilter};
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use md5::{Digest as _, Md5};
use ou_analytics_api::scope::TelemetryServiceFilter;
use ou_analytics_api::AnalyticsApiError;
use ou_crypto::{legacy_hash_bare, timing_safe_equal};
use ou_db_ch::{ChParamType, ClickHouseClient, QuerySettings, Statement};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, DatabaseRequestType};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_wire::ExceptionCode;
use ou_workers::queues::QueueName;
use serde_json::{json, Map, Value};
use sha2::Sha256;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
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

/// Computes the `ENCRYPTION_SECRET`-keyed lookup hash of a blocklist feed
/// secret (`PresentedKey.hash(secret, HashedString)` /
/// `HashedString.computeHash(secret, ENCRYPTION_SECRET)`).
pub fn hash_blocklist_secret(secret: &str, encryption_secret: &str) -> String {
    let trimmed = secret.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    legacy_hash_bare(trimmed, encryption_secret)
}

/// Documentation address placed in an empty IPv4/Both plain blocklist so Palo Alto
/// and Cisco refresh cleanly instead of keeping stale lists (RFC 5737).
pub const BLOCKLIST_EMPTY_IPV4_PLACEHOLDER: &str = "192.0.2.1";
/// Documentation address placed in an empty IPv6-only plain blocklist (RFC 3849).
pub const BLOCKLIST_EMPTY_IPV6_PLACEHOLDER: &str = "2001:db8::1";
/// Maximum number of security events attached to a case in a single `add-events` request.
pub const SECURITY_CASE_EVENT_EVIDENCE_MAX_PER_ADD: usize = 100;

/// Generates a cryptographically random 64-character lowercase hex blocklist feed secret
/// (`PresentedKey.generate()`).
pub fn mint_blocklist_secret() -> String {
    generate_blocklist_feed_secret()
}

/// Computes lowercase 32-char MD5 hex digest of `body`.
pub fn md5_hex(body: &str) -> String {
    hex::encode(Md5::digest(body.as_bytes()))
}

/// Checks whether `client_ip` is allowed by a blocklist feed's `allowedSourceAddresses`
/// entries: supports single addresses and CIDR ranges in BOTH IPv4 and IPv6, and splits
/// entries separated by newlines, commas, or spaces (`SecurityBlocklistFeed.ts`, `#14476`).
pub fn blocklist_source_ip_allows(entries: &[String], client_ip: Option<&str>) -> bool {
    let mut parsed_entries = Vec::new();
    for raw in entries {
        for token in raw.split(|c: char| c == ',' || c.is_whitespace()) {
            let trimmed = token.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(block) = parse_address_block(trimmed) {
                parsed_entries.push(block);
            }
        }
    }
    if parsed_entries.is_empty() {
        return true;
    }
    let Some(client_ip) = client_ip else {
        return false;
    };
    let Some(client_block) = parse_address_block(client_ip) else {
        return false;
    };
    parsed_entries
        .iter()
        .any(|allowed| contains_block(allowed, &client_block))
}

fn entry_is_protected(entry: &BlocklistFeedEntry, protected: &HashSet<String>) -> bool {
    if protected.contains(&entry.address) {
        return true;
    }
    let Some(entry_block) = parse_address_block(&entry.address) else {
        return false;
    };
    protected.iter().any(|prot| {
        parse_address_block(prot).is_some_and(|pblock| {
            contains_block(&pblock, &entry_block) || contains_block(&entry_block, &pblock)
        })
    })
}

fn entry_matches_family(entry: &BlocklistFeedEntry, family: Option<&str>) -> bool {
    let Some(fam) = family.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    if fam.eq_ignore_ascii_case("IPv4") {
        !entry.is_ipv6
    } else if fam.eq_ignore_ascii_case("IPv6") {
        entry.is_ipv6
    } else {
        true
    }
}

/// Drops entries already covered by an earlier broader CIDR range of the same family
/// so `nftables` interval sets never fail on overlapping elements
/// (`withoutCoveredSecurityBlocklistFeedEntries`).
fn without_covered_entries<'a>(entries: &[&'a BlocklistFeedEntry]) -> Vec<&'a BlocklistFeedEntry> {
    let mut parsed: Vec<(
        &'a BlocklistFeedEntry,
        Option<network_address_block::NetworkAddressBlock>,
    )> = entries
        .iter()
        .copied()
        .map(|e| (e, parse_address_block(&e.address)))
        .collect();
    // Sort broader prefixes before narrower ones within each family so covering check is O(n).
    parsed.sort_by(|a, b| match (&a.1, &b.1) {
        (Some(ba), Some(bb)) => {
            let fa = matches!(ba.family, AddressFamily::V6);
            let fb = matches!(bb.family, AddressFamily::V6);
            fa.cmp(&fb)
                .then_with(|| ba.groups.cmp(&bb.groups))
                .then_with(|| ba.prefix_length.cmp(&bb.prefix_length))
        }
        _ => a.0.address.cmp(&b.0.address),
    });

    let mut kept: Vec<(
        &'a BlocklistFeedEntry,
        Option<network_address_block::NetworkAddressBlock>,
    )> = Vec::with_capacity(parsed.len());
    for (entry, maybe_block) in parsed {
        let covered = match &maybe_block {
            Some(block) => kept
                .iter()
                .any(|(_, prev)| prev.as_ref().is_some_and(|pb| contains_block(pb, block))),
            None => false,
        };
        if !covered {
            kept.push((entry, maybe_block));
        }
    }
    kept.into_iter().map(|(e, _)| e).collect()
}

/// Renders active, non-protected blocklist entries deterministically in the requested
/// format (`SecurityBlocklistFeedFormat.ts`, `#14476`), honoring `family` (`Both`,
/// `IPv4`, `IPv6`), RFC documentation placeholder on empty plain lists, and `flush set`
/// + `add element` transactions on `nftables.nft`.
pub fn render_blocklist_feed_for_family(
    entries: &[BlocklistFeedEntry],
    protected: &HashSet<String>,
    format: BlocklistFeedFormat,
    with_comments: bool,
    family: Option<&str>,
) -> String {
    let active: Vec<&BlocklistFeedEntry> = entries
        .iter()
        .filter(|e| {
            e.active && !entry_is_protected(e, protected) && entry_matches_family(e, family)
        })
        .collect();

    match format {
        BlocklistFeedFormat::Plain => {
            let mut out = String::new();
            if active.is_empty() {
                let placeholder = if family.is_some_and(|f| f.trim().eq_ignore_ascii_case("IPv6")) {
                    BLOCKLIST_EMPTY_IPV6_PLACEHOLDER
                } else {
                    BLOCKLIST_EMPTY_IPV4_PLACEHOLDER
                };
                if with_comments {
                    out.push_str(&format!(
                        "# Nothing is blocked. {placeholder} is a documentation address that no internet traffic comes from, listed because some firewalls keep their last list when a list is empty.\n"
                    ));
                }
                out.push_str(placeholder);
                out.push('\n');
                return out;
            }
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
            let deduped = without_covered_entries(&active);
            let v4: Vec<&str> = deduped
                .iter()
                .filter(|e| !e.is_ipv6)
                .map(|e| e.address.as_str())
                .collect();
            let v6: Vec<&str> = deduped
                .iter()
                .filter(|e| e.is_ipv6)
                .map(|e| e.address.as_str())
                .collect();
            let mut out = format!(
                "#!/usr/sbin/nft -f\n\
                 # OneUptime blocklist: {} IPv4 and {} IPv6 entries.\n\
                 table inet oneuptime {{\n\
                 \x20\x20set blocklist_v4 {{\n\
                 \x20\x20\x20\x20type ipv4_addr\n\
                 \x20\x20\x20\x20flags interval\n\
                 \x20\x20}}\n\
                 \x20\x20set blocklist_v6 {{\n\
                 \x20\x20\x20\x20type ipv6_addr\n\
                 \x20\x20\x20\x20flags interval\n\
                 \x20\x20}}\n\
                 }}\n\
                 flush set inet oneuptime blocklist_v4\n\
                 flush set inet oneuptime blocklist_v6\n",
                v4.len(),
                v6.len()
            );
            if !v4.is_empty() {
                out.push_str(&format!(
                    "add element inet oneuptime blocklist_v4 {{ {} }}\n",
                    v4.join(", ")
                ));
            }
            if !v6.is_empty() {
                out.push_str(&format!(
                    "add element inet oneuptime blocklist_v6 {{ {} }}\n",
                    v6.join(", ")
                ));
            }
            out
        }
        BlocklistFeedFormat::Nginx => {
            let mut out = format!(
                "# OneUptime blocklist: {} entries. Include it in an http, server or location block.\n",
                active.len()
            );
            for entry in active {
                out.push_str(&format!("deny {};\n", entry.address));
            }
            out
        }
    }
}

/// Renders active, non-protected blocklist entries deterministically in the requested format.
pub fn render_blocklist_feed(
    entries: &[BlocklistFeedEntry],
    protected: &HashSet<String>,
    format: BlocklistFeedFormat,
    with_comments: bool,
) -> String {
    render_blocklist_feed_for_family(entries, protected, format, with_comments, None)
}

/// Whether `presented_secret` matched the feed's current or grace-period previous secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretMatchKind {
    /// Matched `feed.secret_hash`.
    Current,
    /// Matched `feed.previous_secret_hash` within the 24-hour rotation grace period.
    Previous,
}

/// Matches `presented_secret` against a feed's current/previous hashes under:
/// 1. `ENCRYPTION_SECRET`-keyed hash (`PresentedKey.hash` — Node & current Rust),
/// 2. `ENCRYPTION_SECRET_PREVIOUS`-keyed hash (secret rotation), and
/// 3. unkeyed SHA-256 fallback (for feeds rotated during the earlier Rust build, `#14476`).
pub fn match_blocklist_secret(
    feed: &SecurityBlocklistFeedRecord,
    presented_secret: &str,
    now: DateTime<Utc>,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
) -> Option<SecretMatchKind> {
    let trimmed = presented_secret.trim();
    if trimmed.is_empty() {
        return None;
    }

    let current_stored = feed.secret_hash.as_deref().unwrap_or("");
    let previous_stored = match (&feed.previous_secret_hash, feed.previous_secret_expires_at) {
        (Some(prev), Some(expires_at)) if now < expires_at => prev.as_str(),
        _ => "",
    };

    let check_candidate = |candidate: &str| -> Option<SecretMatchKind> {
        let cur_eq = timing_safe_equal(candidate, current_stored);
        let prev_eq = timing_safe_equal(candidate, previous_stored);
        if !current_stored.is_empty() && cur_eq {
            Some(SecretMatchKind::Current)
        } else if !previous_stored.is_empty() && prev_eq {
            Some(SecretMatchKind::Previous)
        } else {
            None
        }
    };

    let keyed = hash_blocklist_secret(trimmed, encryption_secret);
    if let Some(m) = check_candidate(&keyed) {
        return Some(m);
    }

    if let Some(prev_key) = previous_encryption_secret.filter(|k| !k.is_empty()) {
        let prev_keyed = hash_blocklist_secret(trimmed, prev_key);
        if let Some(m) = check_candidate(&prev_keyed) {
            return Some(m);
        }
    }

    let plain_sha256 = hex::encode(Sha256::digest(trimmed.as_bytes()));
    check_candidate(&plain_sha256)
}

/// Checks whether a presented secret matches the feed's current secret OR its
/// previous secret within the 24-hour rotation grace period under either
/// `encryption_secret`, `previous_encryption_secret`, or unkeyed SHA-256 fallback.
pub fn verify_blocklist_secret(
    feed: &SecurityBlocklistFeedRecord,
    presented_secret: &str,
    now: DateTime<Utc>,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
) -> bool {
    match_blocklist_secret(
        feed,
        presented_secret,
        now,
        encryption_secret,
        previous_encryption_secret,
    )
    .is_some()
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
        .merge(refusing_each(
            "/detection-rule",
            MethodFilter::POST,
            &DETECTION_RULE_ACTIONS,
        ))
        // -- SecurityCaseAPI --
        .route("/security-case/overview", post(security_case_overview))
        .route(
            "/security-case/entity-activity",
            refusing(MethodFilter::POST, &READING_SECURITY_EVENTS),
        )
        .route(
            "/security-case/connections",
            refusing(MethodFilter::POST, &READING_SECURITY_EVENTS),
        )
        .route(
            "/security-case/connections/telemetry",
            refusing(MethodFilter::POST, &READING_SECURITY_EVENTS),
        )
        .route(
            "/security-case/resource-security",
            refusing(MethodFilter::POST, &READING_SECURITY_EVENTS),
        )
        .route(
            "/security-case/resource-security-scope",
            refusing(MethodFilter::POST, &READING_SECURITY_EVENTS),
        )
        .route(
            "/security-case/incident-security",
            refusing(MethodFilter::POST, &INCIDENT_SECURITY),
        )
        .route(
            "/security-case/setup/{action}",
            refusing_actions(MethodFilter::POST, &SECURITY_SETUP_ACTIONS),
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
            refusing(MethodFilter::POST, &EXPOSURE_ASSESSMENT),
        )
        .route(
            "/security-case/{caseId}/exposure-assessment/{action}",
            refusing_actions(MethodFilter::POST, &EXPOSURE_ASSESSMENT_ACTIONS),
        )
        // -- SecurityCaseContextAPI --
        .route(
            "/security-case-context/{action}",
            refusing_actions(MethodFilter::POST, &SECURITY_CASE_CONTEXT_ACTIONS),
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
        .merge(refusing_each(
            "/security-watchlist",
            MethodFilter::POST,
            &SECURITY_WATCHLIST_ACTIONS,
        ))
        // -- SecurityAttackCampaignAPI --
        .route(
            "/security-event/attack-campaigns",
            refusing(MethodFilter::POST, &ATTACK_CAMPAIGNS),
        )
        .route(
            "/security-event/attack-campaigns/{action}",
            refusing_actions(MethodFilter::POST, &ATTACK_CAMPAIGN_ACTIONS),
        )
        // -- Security Block / Policy / Connections --
        .route(
            "/security-automatic-response-policy/overview",
            refusing(MethodFilter::POST, &AUTOMATIC_RESPONSE_OVERVIEW),
        )
        .merge(refusing_each(
            "/security-block",
            MethodFilter::POST,
            &SECURITY_BLOCK_ACTIONS,
        ))
        .route(
            "/security-block-cloud-waf/candidates",
            refusing(MethodFilter::POST, &CLOUD_WAF),
        )
        .route(
            "/security-block-cloud-waf/check-access",
            refusing(MethodFilter::POST, &CLOUD_WAF),
        )
        .route(
            "/security-block-cloud-waf/{cloudWafId}/{action}",
            refusing_actions(MethodFilter::POST, &CLOUD_WAF_ACTIONS),
        )
        .route(
            "/security-event-connection/test",
            post(security_connections::post_test),
        )
        .route(
            "/security-event-connection/field-choices",
            post(security_connections::post_field_choices),
        )
        .route(
            "/security-event-connection/{connectionId}/run",
            post(security_connections::post_run),
        )
        .route(
            "/security-event-connection/{connectionId}/crowdsec/lift-ban",
            refusing(MethodFilter::POST, &CROWDSEC_LIFT_BAN),
        )
        .route(
            "/security-event-connection/{connectionId}/blocking/{action}",
            refusing(MethodFilter::POST, &CONNECTION_BLOCKING),
        )
        .route(
            "/security-event-destination/test",
            refusing(MethodFilter::POST, &DESTINATION_TEST),
        )
        .route(
            "/security-protected-entity/automatic",
            refusing(MethodFilter::POST, &AUTOMATIC_PROTECTIONS),
        )
        .route(
            "/security-trusted-proxies/automatic",
            refusing(MethodFilter::POST, &AUTOMATIC_TRUSTED_PROXIES),
        )
        .route(
            "/security-log-lines/check",
            refusing(MethodFilter::POST, &LOG_LINE_CHECK),
        )
        .route(
            "/security-user-erasure-request/progress",
            refusing(MethodFilter::POST, &ERASURE_PROGRESS),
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
            refusing(MethodFilter::GET, &DATA_PRODUCT_BADGE),
        )
        .route(
            "/data-observability/data-products/{id}/badge/reset",
            refusing(MethodFilter::POST, &DO_OPERATE),
        )
        .route(
            "/data-observability/data-products/{id}/sync",
            refusing(MethodFilter::POST, &DO_OPERATE),
        )
        .route(
            "/data-observability/attention/count",
            refusing(MethodFilter::POST, &DO_READ),
        )
        .route(
            "/data-observability/stores/connect",
            refusing(MethodFilter::POST, &DO_CONNECT),
        )
        .route(
            "/data-observability/stores/suggestions",
            refusing(MethodFilter::POST, &DO_READ),
        )
        .route(
            "/data-observability/stores/of-database-server",
            refusing(MethodFilter::POST, &DO_READ),
        )
        .route(
            "/data-observability/stores/{id}/{action}",
            refusing_actions(MethodFilter::POST, &DO_STORE_ACTIONS),
        )
        .route(
            "/data-observability/alerts/{id}/{action}",
            refusing_actions(MethodFilter::POST, &DO_ALERT_ACTIONS),
        )
        .route(
            "/data-observability/checks/health",
            refusing(MethodFilter::POST, &DO_READ),
        )
        .route(
            "/data-observability/checks/suggest",
            refusing(MethodFilter::POST, &DO_OPERATE),
        )
        .route(
            "/data-observability/checks/apply",
            post(crate::data_observability::check_apply::post_check_apply),
        )
        .route(
            "/data-observability/checks/{id}/{action}",
            refusing_actions(MethodFilter::POST, &DO_CHECK_ACTIONS),
        )
        .route(
            "/data-observability/reconciliations/{id}/{action}",
            refusing_actions(MethodFilter::POST, &DO_RECONCILIATION_ACTIONS),
        )
        .route(
            "/data-observability/bi-connections",
            refusing(MethodFilter::POST, &DO_READ),
        )
        .route(
            "/data-observability/bi-connections/{id}/{action}",
            refusing_actions(MethodFilter::POST, &DO_BI_CONNECTION_ACTIONS),
        )
        .route(
            "/data-observability/tables/lineage/answer",
            refusing(MethodFilter::POST, &DO_READ_BY_KEY),
        )
        .route(
            "/data-observability/tables/{action}",
            refusing_actions(MethodFilter::POST, &DO_TABLE_ACTIONS),
        )
        .route(
            "/data-observability/pipelines/lineage",
            refusing(MethodFilter::POST, &DO_READ_BY_KEY),
        )
        .route(
            "/data-observability/pipelines/{id}/circuit-breaker",
            refusing(MethodFilter::POST, &DO_READ_BY_KEY),
        )
        .route(
            "/data-observability/lineage/{action}",
            refusing_actions(MethodFilter::POST, &DO_LINEAGE_ACTIONS),
        )
        .route(
            "/data-observability/storage-paths",
            refusing(MethodFilter::POST, &DO_READ),
        )
        .route(
            "/data-observability/storage-paths/{id}",
            refusing(MethodFilter::POST, &DO_CONNECT),
        )
        .route(
            "/data-observability/spend/summary",
            refusing(MethodFilter::POST, &DO_READ),
        )
        .route(
            "/data-observability/{action}",
            refusing_actions(MethodFilter::POST, &DO_ACTIONS),
        )
        // -- DataSecurityAPI --
        .route(
            "/data-security/audit-evidence/{action}",
            refusing_actions(MethodFilter::POST, &AUDIT_EVIDENCE_ACTIONS),
        )
        .route(
            "/data-security/{action}",
            refusing_actions(MethodFilter::POST, &DATA_SECURITY_ACTIONS),
        )
        .route(
            "/data-store/{id}/impact-assessment/{action}",
            refusing_actions(MethodFilter::POST, &IMPACT_ASSESSMENT_ACTIONS),
        )
        .route(
            "/data-store/{id}/{action}",
            refusing_actions(MethodFilter::POST, &DATA_STORE_ACTIONS),
        )
        .route(
            "/data-store-finding/{id}/{action}",
            refusing_actions(MethodFilter::POST, &DATA_STORE_FINDING_ACTIONS),
        )
        .route(
            "/data-security-issue/{id}/{action}",
            refusing_actions(MethodFilter::POST, &DATA_SECURITY_ISSUE_ACTIONS),
        )
        .route(
            "/data-security-issue-group/{id}/{action}",
            refusing_actions(MethodFilter::POST, &ISSUE_GROUP_ACTIONS),
        )
        .route(
            "/data-security-ai-proposal/{id}/{action}",
            refusing_actions(MethodFilter::POST, &AI_PROPOSAL_ACTIONS),
        )
        .route(
            "/data-security-actions/run",
            refusing(MethodFilter::POST, &DATA_SECURITY_ACTION_RUN),
        )
        .route(
            "/data-security-custom-data-type/draft-with-ai",
            refusing(MethodFilter::POST, &DESCRIBE_DATA_TYPE),
        )
        // -- DataSourceAPI --
        .route("/data-source/test", post(data_source_test))
        .route("/data-source/query", post(data_source_query))
}

// ============================================================================
// SecurityCase, DetectionRule, Watchlist, Campaign & Context Handlers
// ============================================================================

async fn enqueue_platform_worker_job(
    pool: &PgPool,
    job_name: &str,
    data: Value,
    dedup_key: Option<String>,
) {
    let mut job = EnqueueJob::new(
        QueueName::Worker.as_str(),
        json!({
            "jobName": job_name,
            "isScheduledRun": false,
            "dueAt": Utc::now().to_rfc3339(),
            "data": data,
        }),
    );
    job.max_attempts = QueueName::Worker.policy().retry.max_attempts;
    job.idempotency_key = dedup_key;
    if let Err(err) = PgJobQueue::new(pool.clone()).enqueue(&job).await {
        tracing::warn!(%err, job_name, "Failed to enqueue worker job from security_data handler");
    }
}

async fn write_case_feed_pg(
    pool: &PgPool,
    project_id: Uuid,
    case_id: Uuid,
    event_type: &str,
    markdown: &str,
    user_id: Option<Uuid>,
) {
    let _ = sqlx::query(
        r#"INSERT INTO "SecurityCaseFeed" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "securityCaseId",
               "feedInfoInMarkdown", "securityCaseFeedEventType", "displayColor", "postedAt",
               "userId", "createdByActorType"
           )
           VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, '#3b82f6', NOW(), $6, 'System')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(case_id)
    .bind(markdown)
    .bind(event_type)
    .bind(user_id)
    .execute(pool)
    .await;
}

/// Computes Security > Overview metrics matching Node's `SecurityCaseAPI.ts:1586` &
/// `SecurityOverviewMetrics.ts` (`#14475` Finding 8).
async fn security_case_overview(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Read,
        "Reading security cases takes a Security role, or Project Owner or Project Admin.",
    )?;

    let now = state.config.now();
    const CASE_WINDOW_DAYS: i64 = 30;
    const DETECTION_WINDOW_DAYS: i64 = 14;
    let case_window_start = now - Duration::days(CASE_WINDOW_DAYS - 1);
    let detection_window_start = now - Duration::days(DETECTION_WINDOW_DAYS - 1);

    let build_days = |days: i64| -> Vec<String> {
        (0..days)
            .map(|offset| {
                (now - Duration::days(days - 1 - offset))
                    .format("%Y-%m-%d")
                    .to_string()
            })
            .collect()
    };
    let case_day_keys = build_days(CASE_WINDOW_DAYS);
    let detection_day_keys = build_days(DETECTION_WINDOW_DAYS);

    if let (Some(pool), Ok(project_uuid)) =
        (state.store.pg_pool(), Uuid::parse_str(project_id.trim()))
    {
        let status_rows = sqlx::query(
            r#"SELECT "_id", "name", "slug", "color", "order",
                      "isNewStatus", "isAcknowledgedStatus", "isContainedStatus", "isClosedStatus"
               FROM "SecurityCaseStatus"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isArchived" = FALSE
               ORDER BY "order" ASC, "_id" ASC"#,
        )
        .bind(project_uuid)
        .fetch_all(pool)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?;

        let priority_rows = sqlx::query(
            r#"SELECT "_id", "name", "slug", "color", "order",
                      "isCriticalPriority", "isHighPriority", "isMediumPriority",
                      "isLowPriority", "isInformationalPriority"
               FROM "SecurityCasePriority"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isArchived" = FALSE
               ORDER BY "order" ASC, "_id" ASC"#,
        )
        .bind(project_uuid)
        .fetch_all(pool)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?;

        let mut open_status_ids = HashSet::new();
        let mut critical_priority_ids = HashSet::new();
        let mut high_priority_ids = HashSet::new();
        let mut open_by_status: BTreeMap<String, u64> = BTreeMap::new();
        let mut open_by_priority: BTreeMap<String, u64> = BTreeMap::new();
        let mut statuses_json = Vec::with_capacity(status_rows.len());
        let mut priorities_json = Vec::with_capacity(priority_rows.len());

        for r in &status_rows {
            let sid: Uuid = r
                .try_get("_id")
                .map_err(|e| PlatformError::Internal(e.to_string()))?;
            let sid_str = sid.to_string();
            let is_closed: bool = r.try_get("isClosedStatus").unwrap_or(false);
            if !is_closed {
                open_status_ids.insert(sid_str.clone());
                open_by_status.insert(sid_str.clone(), 0);
            }
            statuses_json.push(json!({
                "_id": sid_str,
                "name": r.try_get::<String, _>("name").unwrap_or_default(),
                "slug": r.try_get::<String, _>("slug").unwrap_or_default(),
                "color": r.try_get::<String, _>("color").unwrap_or_else(|_| "#3b82f6".to_string()),
                "order": r.try_get::<i16, _>("order").unwrap_or(0),
                "isNewStatus": r.try_get::<bool, _>("isNewStatus").unwrap_or(false),
                "isAcknowledgedStatus": r.try_get::<bool, _>("isAcknowledgedStatus").unwrap_or(false),
                "isContainedStatus": r.try_get::<bool, _>("isContainedStatus").unwrap_or(false),
                "isClosedStatus": is_closed,
            }));
        }

        for r in &priority_rows {
            let pid: Uuid = r
                .try_get("_id")
                .map_err(|e| PlatformError::Internal(e.to_string()))?;
            let pid_str = pid.to_string();
            let is_crit: bool = r.try_get("isCriticalPriority").unwrap_or(false);
            let is_high: bool = r.try_get("isHighPriority").unwrap_or(false);
            if is_crit {
                critical_priority_ids.insert(pid_str.clone());
            }
            if is_high {
                high_priority_ids.insert(pid_str.clone());
            }
            open_by_priority.insert(pid_str.clone(), 0);
            priorities_json.push(json!({
                "_id": pid_str,
                "name": r.try_get::<String, _>("name").unwrap_or_default(),
                "slug": r.try_get::<String, _>("slug").unwrap_or_default(),
                "color": r.try_get::<String, _>("color").unwrap_or_else(|_| "#f59e0b".to_string()),
                "order": r.try_get::<i16, _>("order").unwrap_or(0),
                "isCriticalPriority": is_crit,
                "isHighPriority": is_high,
                "isMediumPriority": r.try_get::<bool, _>("isMediumPriority").unwrap_or(false),
                "isLowPriority": r.try_get::<bool, _>("isLowPriority").unwrap_or(false),
                "isInformationalPriority": r.try_get::<bool, _>("isInformationalPriority").unwrap_or(false),
            }));
        }

        let case_rows = sqlx::query(
            r#"SELECT "_id", "createdAt", "securityCaseStatusId", "securityCasePriorityId",
                      "verdict", "assignedToUserId", "assignedToTeamId",
                      "acknowledgedAt", "containedAt", "closedAt", "mitreTactics",
                      "aiTookCaseAt", "aiClosedAt"
               FROM "SecurityCase"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 5000"#,
        )
        .bind(project_uuid)
        .fetch_all(pool)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?;

        let mut open_cases_count = 0u64;
        let mut unassigned_open = 0u64;
        let mut my_open = 0u64;
        let mut critical_open = 0u64;
        let mut high_open = 0u64;
        let mut cases_opened_in_window = 0u64;
        let mut cases_closed_in_window = 0u64;
        let mut verdicts_in_window: BTreeMap<String, u64> = BTreeMap::new();
        let mut ack_mins: Vec<f64> = Vec::new();
        let mut contain_mins: Vec<f64> = Vec::new();
        let mut close_mins: Vec<f64> = Vec::new();
        let mut tactic_counts: BTreeMap<String, u64> = BTreeMap::new();
        let mut cases_per_day: BTreeMap<String, (u64, BTreeMap<String, u64>)> = case_day_keys
            .iter()
            .map(|d| (d.clone(), (0u64, BTreeMap::new())))
            .collect();
        let mut ai_took_count = 0u64;
        let mut ai_closed_count = 0u64;

        for r in &case_rows {
            let created_at: DateTime<Utc> = r.try_get("createdAt").unwrap_or(now);
            let st_id: String = r
                .try_get::<Uuid, _>("securityCaseStatusId")
                .map(|u| u.to_string())
                .unwrap_or_default();
            let pr_id: String = r
                .try_get::<Uuid, _>("securityCasePriorityId")
                .map(|u| u.to_string())
                .unwrap_or_default();
            let assigned_user: Option<String> = r
                .try_get::<Option<Uuid>, _>("assignedToUserId")
                .ok()
                .flatten()
                .map(|u| u.to_string());
            let assigned_team: Option<Uuid> = r
                .try_get::<Option<Uuid>, _>("assignedToTeamId")
                .ok()
                .flatten();
            let ack_at: Option<DateTime<Utc>> = r.try_get("acknowledgedAt").ok().flatten();
            let contain_at: Option<DateTime<Utc>> = r.try_get("containedAt").ok().flatten();
            let closed_at: Option<DateTime<Utc>> = r.try_get("closedAt").ok().flatten();
            let verdict: Option<String> = r.try_get("verdict").ok().flatten();
            let ai_took: Option<DateTime<Utc>> = r.try_get("aiTookCaseAt").ok().flatten();
            let ai_closed: Option<DateTime<Utc>> = r.try_get("aiClosedAt").ok().flatten();

            let is_open = closed_at.is_none()
                && (open_status_ids.is_empty() || open_status_ids.contains(&st_id));
            if is_open {
                open_cases_count += 1;
                if assigned_user.is_none() && assigned_team.is_none() {
                    unassigned_open += 1;
                }
                if principal.user_id.as_deref().is_some()
                    && assigned_user.as_deref() == principal.user_id.as_deref()
                {
                    my_open += 1;
                }
                *open_by_status.entry(st_id.clone()).or_insert(0) += 1;
                *open_by_priority.entry(pr_id.clone()).or_insert(0) += 1;
                if critical_priority_ids.contains(&pr_id) {
                    critical_open += 1;
                } else if high_priority_ids.contains(&pr_id) {
                    high_open += 1;
                }
            }

            if created_at >= case_window_start {
                cases_opened_in_window += 1;
                if closed_at.is_some() {
                    cases_closed_in_window += 1;
                }
                if let Some(v) = verdict.filter(|s| !s.trim().is_empty()) {
                    *verdicts_in_window.entry(v).or_insert(0) += 1;
                }
                if let Some(a) = ack_at {
                    ack_mins.push(((a - created_at).num_milliseconds().max(0) as f64) / 60_000.0);
                }
                if let Some(c) = contain_at {
                    contain_mins
                        .push(((c - created_at).num_milliseconds().max(0) as f64) / 60_000.0);
                }
                if let Some(cl) = closed_at {
                    close_mins
                        .push(((cl - created_at).num_milliseconds().max(0) as f64) / 60_000.0);
                }
                if ai_took.is_some() {
                    ai_took_count += 1;
                }
                if ai_closed.is_some() {
                    ai_closed_count += 1;
                }
                let day = created_at.format("%Y-%m-%d").to_string();
                if let Some(entry) = cases_per_day.get_mut(&day) {
                    entry.0 += 1;
                    *entry.1.entry(pr_id.clone()).or_insert(0) += 1;
                }
                if let Ok(Some(Value::Array(tactics))) =
                    r.try_get::<Option<Value>, _>("mitreTactics")
                {
                    for t in tactics
                        .into_iter()
                        .filter_map(|v| v.as_str().map(String::from))
                    {
                        *tactic_counts.entry(t).or_insert(0) += 1;
                    }
                }
            }
        }

        let det_rows = sqlx::query(
            r#"SELECT "firstSeenAt", "createdAt", "source", "ruleName", "detectionRuleId"
               FROM "SecurityDetection"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND COALESCE("firstSeenAt", "createdAt") >= $2
               ORDER BY COALESCE("firstSeenAt", "createdAt") DESC
               LIMIT 5000"#,
        )
        .bind(project_uuid)
        .bind(detection_window_start)
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        let mut det_per_day: BTreeMap<String, (u64, BTreeMap<String, u64>)> = detection_day_keys
            .iter()
            .map(|d| (d.clone(), (0u64, BTreeMap::new())))
            .collect();
        let mut rule_counts: BTreeMap<String, (String, Option<String>, u64)> = BTreeMap::new();
        for d in &det_rows {
            let ts: DateTime<Utc> = d
                .try_get::<Option<DateTime<Utc>>, _>("firstSeenAt")
                .ok()
                .flatten()
                .or_else(|| d.try_get::<DateTime<Utc>, _>("createdAt").ok())
                .unwrap_or(now);
            let src = d
                .try_get::<Option<String>, _>("source")
                .ok()
                .flatten()
                .unwrap_or_else(|| "DetectionRule".to_string());
            let day = ts.format("%Y-%m-%d").to_string();
            if let Some(bucket) = det_per_day.get_mut(&day) {
                bucket.0 += 1;
                *bucket.1.entry(src).or_insert(0) += 1;
            }
            if let Ok(Some(rname)) = d.try_get::<Option<String>, _>("ruleName") {
                let trimmed = rname.trim();
                if !trimmed.is_empty() {
                    let rid = d
                        .try_get::<Option<Uuid>, _>("detectionRuleId")
                        .ok()
                        .flatten()
                        .map(|u| u.to_string());
                    let key = rid.clone().unwrap_or_else(|| format!("name:{trimmed}"));
                    let entry = rule_counts
                        .entry(key)
                        .or_insert_with(|| (trimmed.to_string(), rid, 0));
                    entry.2 += 1;
                }
            }
        }

        let waiting_runs: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "SecurityPlaybookRun"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND "status" = 'Waiting for Approval'"#,
        )
        .bind(project_uuid)
        .fetch_one(pool)
        .await
        .unwrap_or(0);

        let risk_rows = sqlx::query(
            r#"SELECT "entityType", "entityValue", "riskScore", "contributorCount"
               FROM "SecurityEntityRisk"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "riskScore" > 0
               ORDER BY "riskScore" DESC, "updatedAt" DESC
               LIMIT 10"#,
        )
        .bind(project_uuid)
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        let riskiest: Vec<Value> = risk_rows
            .iter()
            .map(|r| {
                json!({
                    "entityType": r.try_get::<String, _>("entityType").unwrap_or_default(),
                    "entityValue": r.try_get::<String, _>("entityValue").unwrap_or_default(),
                    "riskScore": r.try_get::<i32, _>("riskScore").unwrap_or(0),
                    "contributorCount": r.try_get::<i32, _>("contributorCount").unwrap_or(0),
                })
            })
            .collect();

        let mean = |vals: &[f64]| -> Option<f64> {
            if vals.is_empty() {
                None
            } else {
                Some(vals.iter().sum::<f64>() / vals.len() as f64)
            }
        };

        let mut top_rules: Vec<Value> = rule_counts
            .into_values()
            .map(|(rule_name, rid, count)| {
                json!({ "ruleName": rule_name, "detectionRuleId": rid, "count": count })
            })
            .collect();
        top_rules.sort_by(|a, b| {
            let cb = b.get("count").and_then(Value::as_u64).unwrap_or(0);
            let ca = a.get("count").and_then(Value::as_u64).unwrap_or(0);
            cb.cmp(&ca)
        });
        top_rules.truncate(10);

        let mut top_tactics: Vec<Value> = tactic_counts
            .into_iter()
            .map(|(tactic_id, count)| json!({ "tacticId": tactic_id, "count": count }))
            .collect();
        top_tactics.sort_by(|a, b| {
            let cb = b.get("count").and_then(Value::as_u64).unwrap_or(0);
            let ca = a.get("count").and_then(Value::as_u64).unwrap_or(0);
            cb.cmp(&ca)
        });
        top_tactics.truncate(10);

        let cases_opened_per_day: Vec<Value> = case_day_keys
            .iter()
            .map(|d| {
                let (total, by_key) = cases_per_day.get(d).cloned().unwrap_or_default();
                json!({ "day": d, "total": total, "byKey": by_key })
            })
            .collect();
        let detections_per_day: Vec<Value> = detection_day_keys
            .iter()
            .map(|d| {
                let (total, by_key) = det_per_day.get(d).cloned().unwrap_or_default();
                json!({ "day": d, "total": total, "byKey": by_key })
            })
            .collect();

        return Ok(Json(json!({
            "projectId": project_id,
            "generatedAt": now.to_rfc3339(),
            "caseWindowInDays": CASE_WINDOW_DAYS,
            "detectionWindowInDays": DETECTION_WINDOW_DAYS,
            "myOpenCases": my_open,
            "runsWaitingForApproval": waiting_runs,
            "isTruncated": case_rows.len() >= 5000 || det_rows.len() >= 5000,
            "totalCases": case_rows.len(),
            "metrics": {
                "openCases": open_cases_count,
                "unassignedOpenCases": unassigned_open,
                "openByPriority": open_by_priority,
                "openByStatus": open_by_status,
                "criticalOpenCases": critical_open,
                "highOpenCases": high_open,
                "casesOpenedInWindow": cases_opened_in_window,
                "casesClosedInWindow": cases_closed_in_window,
                "verdictsInWindow": verdicts_in_window,
                "meanTimeToAcknowledgeInMinutes": mean(&ack_mins),
                "meanTimeToContainInMinutes": mean(&contain_mins),
                "meanTimeToCloseInMinutes": mean(&close_mins),
                "casesOpenedPerDay": cases_opened_per_day,
                "detectionsPerDay": detections_per_day,
                "detectionsInWindow": det_rows.len(),
                "topRules": top_rules,
                "topTactics": top_tactics,
            },
            "aiMeasures": {
                "casesTaken": ai_took_count,
                "casesClosed": ai_closed_count,
                "actionsAsked": 0,
                "actionsDecided": 0,
                "actionsUndone": 0,
            },
            "riskiestEntities": {
                "entities": riskiest,
            },
            "priorities": priorities_json,
            "statuses": statuses_json,
        })));
    }

    // In-memory store fallback (unit tests): still return the full Node overview shape.
    let cases = state.store.list_security_cases(&project_id).await?;
    let open_cases = cases
        .iter()
        .filter(|c| !c.status.eq_ignore_ascii_case("closed"))
        .count();
    let cases_opened_per_day: Vec<Value> = case_day_keys
        .iter()
        .map(|d| json!({ "day": d, "total": 0, "byKey": {} }))
        .collect();
    let detections_per_day: Vec<Value> = detection_day_keys
        .iter()
        .map(|d| json!({ "day": d, "total": 0, "byKey": {} }))
        .collect();

    Ok(Json(json!({
        "projectId": project_id,
        "generatedAt": now.to_rfc3339(),
        "caseWindowInDays": CASE_WINDOW_DAYS,
        "detectionWindowInDays": DETECTION_WINDOW_DAYS,
        "myOpenCases": 0,
        "runsWaitingForApproval": 0,
        "isTruncated": false,
        "totalCases": cases.len(),
        "cases": cases,
        "metrics": {
            "openCases": open_cases,
            "unassignedOpenCases": open_cases,
            "openByPriority": {},
            "openByStatus": {},
            "criticalOpenCases": cases.iter().filter(|c| c.severity.eq_ignore_ascii_case("critical")).count(),
            "highOpenCases": cases.iter().filter(|c| c.severity.eq_ignore_ascii_case("high")).count(),
            "casesOpenedInWindow": cases.len(),
            "casesClosedInWindow": cases.len().saturating_sub(open_cases),
            "verdictsInWindow": {},
            "meanTimeToAcknowledgeInMinutes": null,
            "meanTimeToContainInMinutes": null,
            "meanTimeToCloseInMinutes": null,
            "casesOpenedPerDay": cases_opened_per_day,
            "detectionsPerDay": detections_per_day,
            "detectionsInWindow": 0,
            "topRules": [],
            "topTactics": [],
        },
        "aiMeasures": {
            "casesTaken": 0,
            "casesClosed": 0,
            "actionsAsked": 0,
            "actionsDecided": 0,
            "actionsUndone": 0,
        },
        "riskiestEntities": { "entities": [] },
        "priorities": [],
        "statuses": [],
    })))
}

/// Declares a real `Incident` from a `SecurityCase` (`SecurityCaseAPI.ts:704`, `#14475` Finding 2).
/// Never invents a nonexistent incident ID, refuses duplicate declarations, and updates
/// ONLY `SecurityCase.incidentId` so existing evidence and AI action logs are never touched.
async fn security_case_declare_incident(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Update,
        "Declaring an incident for a case takes a role that can work security cases.",
    )?;
    assert_table_permission(
        &principal,
        "Incident",
        DatabaseRequestType::Create,
        "Declaring an incident takes a role that can create incidents in this project.",
    )?;

    let body = body.map(|b| b.0).unwrap_or_else(|| json!({}));
    let parse_severity_uuid = || -> Result<Uuid, PlatformError> {
        body.get("incidentSeverityId")
            .and_then(Value::as_str)
            .map(str::trim)
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| PlatformError::BadData("Choose the incident's severity.".to_string()))
    };

    if let (Some(pool), Ok(project_uuid), Ok(case_uuid)) = (
        state.store.pg_pool(),
        Uuid::parse_str(project_id.trim()),
        Uuid::parse_str(case_id.trim()),
    ) {
        let case_row = sqlx::query(
            r#"SELECT "_id", "title", "description", "incidentId", "caseNumberWithPrefix"
               FROM "SecurityCase"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(case_uuid)
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;

        if case_row
            .try_get::<Option<Uuid>, _>("incidentId")
            .ok()
            .flatten()
            .is_some()
        {
            return Err(PlatformError::BadData(
                "An incident is already declared for this case.".to_string(),
            ));
        }

        let severity_uuid = parse_severity_uuid()?;

        let sev_row = sqlx::query(
            r#"SELECT "_id", "name", COALESCE("isArchived", FALSE) AS "isArchived"
               FROM "IncidentSeverity"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(severity_uuid)
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?
        .ok_or_else(|| {
            PlatformError::BadData("That incident severity does not exist.".to_string())
        })?;

        if sev_row.try_get::<bool, _>("isArchived").unwrap_or(false) {
            return Err(PlatformError::BadData(
                "That incident severity is archived. Choose an active severity.".to_string(),
            ));
        }

        let created_state_id: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "IncidentState"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "isCreatedState" DESC, "order" ASC, "_id" ASC
               LIMIT 1"#,
        )
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?
        .ok_or_else(|| {
            PlatformError::BadData(
                "This project has no incident state configured, so an incident cannot be declared."
                    .to_string(),
            )
        })?;

        let mut tx = pool
            .begin()
            .await
            .map_err(|e| PlatformError::Internal(e.to_string()))?;

        let (inc_counter, inc_prefix): (i32, Option<String>) = sqlx::query_as(
            r#"UPDATE "Project"
               SET "incidentCounter" = COALESCE("incidentCounter", 0) + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               RETURNING "incidentCounter", "incidentNumberPrefix""#,
        )
        .bind(project_uuid)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?
        .unwrap_or((1, None));

        let incident_number_with_prefix = match inc_prefix
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(p) => format!("{p}{inc_counter}"),
            None => format!("#{inc_counter}"),
        };

        let case_title: String = case_row
            .try_get("title")
            .unwrap_or_else(|_| "Security Incident".to_string());
        let case_desc: Option<String> = case_row.try_get("description").ok().flatten();
        let case_num: Option<String> = case_row.try_get("caseNumberWithPrefix").ok().flatten();
        let slug = format!("security-case-incident-{}", Uuid::new_v4().simple());
        let incident_id = Uuid::new_v4();
        let actor_user_id = principal
            .user_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        let desc = case_desc.unwrap_or_else(|| match case_num {
            Some(ref num) => format!("Declared from Security Case {num}: {case_title}"),
            None => format!("Declared from Security Case: {case_title}"),
        });

        sqlx::query(
            r#"INSERT INTO "Incident" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "title", "description", "slug",
                   "currentIncidentStateId", "incidentSeverityId",
                   "incidentNumber", "incidentNumberWithPrefix",
                   "declaredAt", "createdByUserId", "createdByActorType"
               )
               VALUES (
                   $1, NOW(), NOW(), 1, $2,
                   $3, $4, $5,
                   $6, $7,
                   $8, $9,
                   NOW(), $10, 'User'
               )"#,
        )
        .bind(incident_id)
        .bind(project_uuid)
        .bind(&case_title)
        .bind(&desc)
        .bind(&slug)
        .bind(created_state_id)
        .bind(severity_uuid)
        .bind(inc_counter)
        .bind(&incident_number_with_prefix)
        .bind(actor_user_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?;

        // Initial IncidentStateTimeline entry.
        let _ = sqlx::query(
            r#"INSERT INTO "IncidentStateTimeline" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "incidentId", "incidentStateId", "startsAt",
                   "isOwnerNotified", "shouldStatusPageSubscribersBeNotified",
                   "subscriberNotificationStatus", "createdByUserId", "createdByActorType"
               )
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, NOW(), FALSE, TRUE, 'Pending', $5, 'User')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_uuid)
        .bind(incident_id)
        .bind(created_state_id)
        .bind(actor_user_id)
        .execute(&mut *tx)
        .await;

        // Attach any on-call duty policies passed in the body.
        if let Some(policies) = body.get("onCallDutyPolicies").and_then(Value::as_array) {
            for policy in policies {
                if let Some(pol_uuid) = policy.as_str().and_then(|s| Uuid::parse_str(s.trim()).ok())
                {
                    let _ = sqlx::query(
                        r#"INSERT INTO "IncidentOnCallDutyPolicy" ("incidentId", "onCallDutyPolicyId")
                           VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
                    )
                    .bind(incident_id)
                    .bind(pol_uuid)
                    .execute(&mut *tx)
                    .await;
                }
            }
        }

        // Targeted single-column UPDATE on SecurityCase (never overwrites evidence or AI actions!).
        let linked = sqlx::query(
            r#"UPDATE "SecurityCase"
               SET "incidentId" = $1,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $2
                 AND "projectId" = $3
                 AND "incidentId" IS NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(incident_id)
        .bind(case_uuid)
        .bind(project_uuid)
        .execute(&mut *tx)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?;

        if linked.rows_affected() == 0 {
            return Err(PlatformError::BadData(
                "An incident is already declared for this case.".to_string(),
            ));
        }

        tx.commit()
            .await
            .map_err(|e| PlatformError::Internal(e.to_string()))?;

        write_case_feed_pg(
            pool,
            project_uuid,
            case_uuid,
            "IncidentDeclared",
            &format!("Incident **{incident_number_with_prefix}** declared from this case."),
            actor_user_id,
        )
        .await;

        return Ok(Json(json!({
            "caseId": case_id,
            "incidentId": incident_id.to_string(),
            "incidentNumber": incident_number_with_prefix,
        })));
    }

    // In-memory store path (unit tests): enforce duplicate refusal & severity requirement.
    let mut case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    if case.declared_incident_id.is_some() {
        return Err(PlatformError::BadData(
            "An incident is already declared for this case.".to_string(),
        ));
    }
    let _severity_uuid = parse_severity_uuid()?;
    let incident_id = Uuid::new_v4().to_string();
    case.declared_incident_id = Some(incident_id.clone());
    state.store.upsert_security_case(case).await?;
    Ok(Json(json!({
        "caseId": case_id,
        "incidentId": incident_id,
        "incidentNumber": "#1",
    })))
}

/// Node's refusal of a case's AI triage, its evidence and its run to somebody who may not read
/// security cases.
const READING_CASE_TRIAGE_REFUSED: &str =
    "Reading a case's AI triage takes a Security role, or Project Owner or Project Admin.";

/// Node's refusal of a case's AI work to somebody who may not change security cases
/// (`SecurityCaseAPI.readCaseToWorkWithAi`).
const WORKING_CASE_WITH_AI_REFUSED: &str =
    "Asking OneUptime AI to work a case takes a role that can work security cases.";

async fn security_case_ai_triage(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Read,
        READING_CASE_TRIAGE_REFUSED,
    )?;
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

/// Refuses honestly rather than overwriting an existing `aiVerdict` with `"Running"` or
/// rewriting the whole case (`#14475` Findings 2 & 4).
async fn security_case_ai_triage_start(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Update,
        "Asking OneUptime AI to triage a case takes a role that can work security cases.",
    )?;
    let _case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    Err(PlatformError::BadData(
        "Triaging a security case with OneUptime AI is not served by this OneUptime server yet."
            .to_string(),
    ))
}

async fn security_case_ai_triage_evidence(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Read,
        READING_CASE_TRIAGE_REFUSED,
    )?;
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
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Read,
        "Reading what OneUptime AI did on a case takes a Security role, or Project Owner or Project Admin.",
    )?;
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

/// Refuses honestly without overwriting `aiResponseState` or rewriting the case (`#14475` Finding 4).
async fn security_case_ai_response_start(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Update,
        WORKING_CASE_WITH_AI_REFUSED,
    )?;
    let _case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    Err(PlatformError::BadData(
        "Responding to a security case with OneUptime AI is not served by this OneUptime server yet."
            .to_string(),
    ))
}

/// Hands a case from AI back to people using a single targeted `UPDATE` (`HandedToPeople`)
/// and releases any active AI hold — NEVER rewrites evidence or AI action logs (`#14475`).
async fn security_case_ai_response_take_over(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Update,
        WORKING_CASE_WITH_AI_REFUSED,
    )?;

    if let (Some(pool), Ok(project_uuid), Ok(case_uuid)) = (
        state.store.pg_pool(),
        Uuid::parse_str(project_id.trim()),
        Uuid::parse_str(case_id.trim()),
    ) {
        let actor_user_id = principal
            .user_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        let res = sqlx::query(
            r#"UPDATE "SecurityCase"
               SET "aiResponseState" = 'HandedToPeople',
                   "aiHandOffReason" = COALESCE("aiHandOffReason", 'TakenOverByPerson'),
                   "aiHoldEndedAt" = CASE WHEN "aiHoldOutcome" = 'Holding' THEN NOW() ELSE "aiHoldEndedAt" END,
                   "aiHoldOutcome" = CASE WHEN "aiHoldOutcome" = 'Holding' THEN 'TakenOver' ELSE "aiHoldOutcome" END,
                   "aiHoldEndedByUserId" = CASE WHEN "aiHoldOutcome" = 'Holding' THEN COALESCE("aiHoldEndedByUserId", $3) ELSE "aiHoldEndedByUserId" END,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(case_uuid)
        .bind(project_uuid)
        .bind(actor_user_id)
        .execute(pool)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?;

        if res.rows_affected() == 0 {
            return Err(PlatformError::NotFound(
                "Security case not found.".to_string(),
            ));
        }

        write_case_feed_pg(
            pool,
            project_uuid,
            case_uuid,
            "AiHandedToPeople",
            "A team member took over this case from OneUptime AI.",
            actor_user_id,
        )
        .await;

        return Ok(Json(json!({
            "caseId": case_id,
            "status": "HandedToPeople",
        })));
    }

    let mut case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    case.ai_response_status = "HandedToPeople".to_string();
    state.store.upsert_security_case(case).await?;
    Ok(Json(
        json!({ "caseId": case_id, "status": "HandedToPeople" }),
    ))
}

/// Ends any AI hold on the case, hands it to people (`HandedToPeople`), resumes waiting
/// playbook runs, and queues a security case notification (`SecurityCases:SendNotification`)
/// — using targeted SQL only so evidence and AI logs are never touched (`#14475` Findings 2 & 5).
async fn security_case_ai_response_page_now(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Update,
        "Alerting people about a case OneUptime AI is on takes a role that can work security cases.",
    )?;

    if let (Some(pool), Ok(project_uuid), Ok(case_uuid)) = (
        state.store.pg_pool(),
        Uuid::parse_str(project_id.trim()),
        Uuid::parse_str(case_id.trim()),
    ) {
        let actor_user_id = principal
            .user_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        let updated = sqlx::query(
            r#"UPDATE "SecurityCase"
               SET "aiResponseState" = 'HandedToPeople',
                   "aiHandOffReason" = 'PagedByPerson',
                   "aiHoldEndedAt" = COALESCE("aiHoldEndedAt", NOW()),
                   "aiHoldOutcome" = CASE WHEN "aiHoldOutcome" = 'Holding' THEN 'PagedByPerson' ELSE COALESCE("aiHoldOutcome", 'PagedByPerson') END,
                   "aiHoldEndedByUserId" = COALESCE("aiHoldEndedByUserId", $3),
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(case_uuid)
        .bind(project_uuid)
        .bind(actor_user_id)
        .execute(pool)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?;

        if updated.rows_affected() == 0 {
            return Err(PlatformError::NotFound(
                "Security case not found.".to_string(),
            ));
        }

        // Release any playbook runs waiting on OneUptime AI and enqueue them to run now.
        let resumed_runs: Vec<Uuid> = sqlx::query_scalar(
            r#"UPDATE "SecurityPlaybookRun"
               SET "status" = 'Queued', "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "projectId" = $1
                 AND "securityCaseId" = $2
                 AND "status" = 'Waiting for OneUptime AI'
                 AND "deletedAt" IS NULL
               RETURNING "_id""#,
        )
        .bind(project_uuid)
        .bind(case_uuid)
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        for run_id in &resumed_runs {
            enqueue_platform_worker_job(
                pool,
                RUN_PLAYBOOK_JOB_NAME,
                json!({ "projectId": project_id, "runId": run_id.to_string() }),
                Some(format!("security-playbook-run-{run_id}")),
            )
            .await;
        }

        // Enqueue security case notification so responsible team members are actually alerted.
        enqueue_platform_worker_job(
            pool,
            "SecurityCases:SendNotification",
            json!({
                "projectId": project_id,
                "securityCaseId": case_id,
                "kind": "PagedNow",
            }),
            Some(format!("security-case-page-now-{case_id}")),
        )
        .await;

        write_case_feed_pg(
            pool,
            project_uuid,
            case_uuid,
            "AiHoldEnded",
            "AI hold ended and security team paged immediately.",
            actor_user_id,
        )
        .await;

        return Ok(Json(json!({
            "caseId": case_id,
            "status": "HandedToPeople",
            "resumedPlaybookRuns": resumed_runs.len(),
            "notificationQueued": true,
        })));
    }

    let _case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    Err(PlatformError::BadData(
        "Paging the security team requires a live database and notification queue.".to_string(),
    ))
}

/// Refuses honestly without mutating `SecurityCaseAiAction` rows (`#14475` Finding 4).
async fn security_case_ai_response_approve(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((case_id, _action_id)): Path<(String, String)>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Update,
        WORKING_CASE_WITH_AI_REFUSED,
    )?;
    let _case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    Err(PlatformError::BadData(
        "Approving OneUptime AI case actions is not served by this OneUptime server yet."
            .to_string(),
    ))
}

/// Refuses honestly without mutating `SecurityCaseAiAction` rows (`#14475` Finding 4).
async fn security_case_ai_response_decline(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((case_id, _action_id)): Path<(String, String)>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        "SecurityCase",
        DatabaseRequestType::Update,
        WORKING_CASE_WITH_AI_REFUSED,
    )?;
    let _case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Security case not found.".to_string()))?;
    Err(PlatformError::BadData(
        "Declining OneUptime AI case actions is not served by this OneUptime server yet."
            .to_string(),
    ))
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

/// Attaches copies of real ClickHouse `SecurityEventItemV1` rows to a `SecurityCase`
/// WITHOUT ever deleting or modifying existing event or file evidence (`#14475` Finding 3).
/// Returns Node's exact `{ added, alreadyOnCase, notFound }` response.
async fn security_case_evidence_add_events(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        "SecurityCaseEvidence",
        DatabaseRequestType::Create,
        "Adding evidence to a security case takes a role that can work security cases.",
    )?;

    let case_id = body
        .get("securityCaseId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PlatformError::BadData("securityCaseId is required.".to_string()))?;

    // Always verify the target security case exists before inspecting events so a
    // missing case returns 404 even when the payload has no events.
    if state.store.pg_pool().is_none()
        && state
            .store
            .get_security_case(&project_id, case_id)
            .await?
            .is_none()
    {
        return Err(PlatformError::NotFound(
            "Security case not found.".to_string(),
        ));
    }

    let raw_events = body
        .get("events")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    if let Some(pool) = state.store.pg_pool() {
        let (Ok(project_uuid), Ok(case_uuid)) = (
            Uuid::parse_str(project_id.trim()),
            Uuid::parse_str(case_id.trim()),
        ) else {
            return Err(PlatformError::NotFound(
                "Security case not found.".to_string(),
            ));
        };
        let exists: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "SecurityCase"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               )"#,
        )
        .bind(case_uuid)
        .bind(project_uuid)
        .fetch_one(pool)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?;
        if !exists {
            return Err(PlatformError::NotFound(
                "Security case not found.".to_string(),
            ));
        }
    }

    if raw_events.is_empty() {
        return Ok(Json(json!({
            "caseId": case_id,
            "added": [],
            "alreadyOnCase": [],
            "notFound": [],
            "addedCount": 0,
        })));
    }
    if raw_events.len() > SECURITY_CASE_EVENT_EVIDENCE_MAX_PER_ADD {
        return Err(PlatformError::BadData(format!(
            "Keep at most {SECURITY_CASE_EVENT_EVIDENCE_MAX_PER_ADD} events on a case at a time."
        )));
    }

    let requested_uids: Vec<String> = raw_events
        .iter()
        .filter_map(|ev| {
            ev.get("eventUid")
                .or_else(|| ev.get("uid"))
                .or_else(|| ev.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        })
        .collect();

    if requested_uids.is_empty() {
        return Err(PlatformError::BadData(
            "Each event must include an eventUid.".to_string(),
        ));
    }

    let Some(pool) = state.store.pg_pool() else {
        return Err(PlatformError::ServiceUnavailable {
            message:
                "Adding security event evidence requires live PostgreSQL and ClickHouse storage."
                    .to_string(),
            retry_after_secs: None,
        });
    };

    let (Ok(project_uuid), Ok(case_uuid)) = (
        Uuid::parse_str(project_id.trim()),
        Uuid::parse_str(case_id.trim()),
    ) else {
        return Err(PlatformError::NotFound(
            "Security case not found.".to_string(),
        ));
    };

    let case_exists: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "SecurityCase"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(case_uuid)
    .bind(project_uuid)
    .fetch_one(pool)
    .await
    .map_err(|e| PlatformError::Internal(e.to_string()))?;

    if !case_exists {
        return Err(PlatformError::NotFound(
            "Security case not found.".to_string(),
        ));
    }

    let ch = state
        .config
        .clickhouse
        .as_ref()
        .and_then(|cfg| ClickHouseClient::new(cfg.clone()).ok())
        .ok_or_else(|| PlatformError::ServiceUnavailable {
            message: "Security event storage is not reachable from this server, so events cannot be copied to the case yet."
                .to_string(),
            retry_after_secs: None,
        })?;

    // Check which eventUids are already preserved on this case (append-only!).
    let existing_uids: Vec<String> = sqlx::query_scalar(
        r#"SELECT "eventUid" FROM "SecurityCaseEvidence"
           WHERE "projectId" = $1
             AND "securityCaseId" = $2
             AND "kind" = 'Event'
             AND "eventUid" = ANY($3)
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_uuid)
    .bind(case_uuid)
    .bind(&requested_uids)
    .fetch_all(pool)
    .await
    .map_err(|e| PlatformError::Internal(e.to_string()))?;
    let mut kept_uids: HashSet<String> = existing_uids.into_iter().collect();

    // Fetch real events from ClickHouse SecurityEventItemV1 (scoped to projectId).
    let mut stmt = Statement::from_sql(
        "SELECT eventUid, time, categoryUid, categoryName, classUid, className, activityName, \
         severityId, severityName, statusName, message, vendorName, productName, \
         ruleId, ruleName, mitreTactics, mitreTechniques, \
         principalUser, principalHost, principalIp, principalProcess, \
         processName, processPath, processCommandLine, \
         targetUser, targetHost, targetIp, targetPort, targetResource, \
         observables, traceId, spanId, sessionId, requestOutcome, attributes \
         FROM ",
    );
    stmt.push_identifier(ch.database());
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.clone());
    stmt.push_sql(" AND eventUid IN (");
    for (idx, uid) in requested_uids.iter().enumerate() {
        if idx > 0 {
            stmt.push_sql(", ");
        }
        stmt.push_param(ChParamType::String, uid.clone());
    }
    stmt.push_sql(") LIMIT ");
    stmt.push_param(
        ChParamType::UInt64,
        (SECURITY_CASE_EVENT_EVIDENCE_MAX_PER_ADD as u64).to_string(),
    );

    let ch_rows = ch
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await
        .map_err(|err| {
            tracing::warn!(%err, project_id, case_id, "Failed to read SecurityEventItemV1 from ClickHouse");
            PlatformError::ServiceUnavailable {
                message: "OneUptime could not read security events from ClickHouse right now."
                    .to_string(),
                retry_after_secs: None,
            }
        })?;

    let mut ch_by_uid: HashMap<String, Value> = HashMap::new();
    for row in ch_rows {
        if let Some(uid) = row.get("eventUid").and_then(Value::as_str) {
            ch_by_uid.entry(uid.to_string()).or_insert(row);
        }
    }

    let actor_user_id = principal
        .user_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s).ok());
    let mut added: Vec<String> = Vec::new();
    let mut already_on_case: Vec<String> = Vec::new();
    let mut not_found: Vec<String> = Vec::new();

    for uid in &requested_uids {
        if kept_uids.contains(uid) {
            already_on_case.push(uid.clone());
            continue;
        }
        let Some(snapshot) = ch_by_uid.get(uid) else {
            not_found.push(uid.clone());
            continue;
        };

        let ev_name = snapshot
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                snapshot
                    .get("className")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or("Security Event");
        let ev_name_trunc: String = ev_name.chars().take(500).collect();
        let ev_desc = snapshot
            .get("message")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        let ev_time: Option<DateTime<Utc>> = snapshot
            .get("time")
            .and_then(|v| ou_db_ch::parse_datetime_value(v).ok());

        sqlx::query(
            r#"INSERT INTO "SecurityCaseEvidence" (
                   "_id", "projectId", "securityCaseId", "kind", "name", "description",
                   "eventUid", "eventTime", "eventSnapshot", "createdByUserId",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES ($1, $2, $3, 'Event', $4, $5, $6, $7, $8, $9, 1, 'User', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_uuid)
        .bind(case_uuid)
        .bind(&ev_name_trunc)
        .bind(ev_desc)
        .bind(uid)
        .bind(ev_time)
        .bind(snapshot)
        .bind(actor_user_id)
        .execute(pool)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?;

        kept_uids.insert(uid.clone());
        added.push(uid.clone());
    }

    if !added.is_empty() {
        write_case_feed_pg(
            pool,
            project_uuid,
            case_uuid,
            "EvidenceAdded",
            &format!(
                "Attached {} security event(s) as preserved evidence.",
                added.len()
            ),
            actor_user_id,
        )
        .await;
    }

    Ok(Json(json!({
        "caseId": case_id,
        "added": added,
        "alreadyOnCase": already_on_case,
        "notFound": not_found,
        "addedCount": added.len(),
    })))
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

/// Patches ONLY the approval decision fields in raw PostgreSQL `stepResults` JSONB
/// (`SecurityPlaybookRunDecision.ts`, `#14476` Finding 1), preserving `action`, `status`,
/// `startedAt`, `completedAt`, `message`, `error`, target `type`, and target `reason`!
#[allow(clippy::too_many_arguments)]
async fn pg_cas_playbook_decision_preserving_jsonb(
    pool: &PgPool,
    project_uuid: Uuid,
    run_uuid: Uuid,
    expected_version: u64,
    step_idx: usize,
    approved: bool,
    user_id: &str,
    comment: &str,
    kept_set: &HashSet<String>,
) -> Result<bool, PlatformError> {
    let raw_row = sqlx::query(
        r#"SELECT "stepResults", "version", "status"
           FROM "SecurityPlaybookRun"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(run_uuid)
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    .map_err(|e| PlatformError::Internal(e.to_string()))?;
    let Some(raw_row) = raw_row else {
        return Ok(false);
    };

    let mut raw_val: Value = raw_row
        .try_get::<Option<Value>, _>("stepResults")
        .ok()
        .flatten()
        .unwrap_or_else(|| json!([]));

    let steps_array_opt: Option<&mut Vec<Value>> = match &mut raw_val {
        Value::Array(arr) => Some(arr),
        Value::Object(obj) => obj.get_mut("stepResults").and_then(Value::as_array_mut),
        _ => None,
    };

    if let Some(steps_arr) = steps_array_opt {
        if let Some(step_obj) = steps_arr.get_mut(step_idx).and_then(Value::as_object_mut) {
            let now_iso = Utc::now().to_rfc3339();
            let mut kept_ordered: Vec<String> = Vec::new();
            if let Some(targets_arr) = step_obj.get_mut("targets").and_then(Value::as_array_mut) {
                for target in targets_arr.iter_mut() {
                    if let Some(tobj) = target.as_object_mut() {
                        let val = tobj
                            .get("value")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if approved && kept_set.contains(&val) {
                            // Never falsely mark "Contained" before the playbook engine executes!
                            tobj.insert("status".to_string(), json!("Pending"));
                            tobj.insert("state".to_string(), json!("Pending"));
                            kept_ordered.push(val);
                        } else {
                            tobj.insert("status".to_string(), json!("Skipped"));
                            tobj.insert("state".to_string(), json!("Skipped"));
                        }
                    }
                }
            }
            let decision = if approved { "Approved" } else { "Rejected" };
            step_obj.insert("decision".to_string(), json!(decision));
            step_obj.insert("decidedByUserId".to_string(), json!(user_id));
            if !comment.is_empty() {
                step_obj.insert("decisionComment".to_string(), json!(comment));
            }
            step_obj.insert("keptTargets".to_string(), json!(kept_ordered));
            step_obj.insert(
                "approval".to_string(),
                json!({
                    "decision": decision,
                    "decidedByUserId": user_id,
                    "decidedAt": now_iso,
                    "comment": (!comment.is_empty()).then_some(comment),
                    "keptTargets": kept_ordered,
                }),
            );
            if !approved {
                step_obj.insert("status".to_string(), json!("Cancelled"));
            }
        }
    }

    let expected_ver_i32 = i32::try_from(expected_version).unwrap_or(1);
    let next_ver_i32 = expected_ver_i32.saturating_add(1);
    let new_status = if approved { "Queued" } else { "Cancelled" };
    let is_terminal = !approved;
    let res = sqlx::query(
        r#"UPDATE "SecurityPlaybookRun"
           SET "status" = $1,
               "version" = $2,
               "stepResults" = $3,
               "completedAt" = CASE WHEN $4 THEN COALESCE("completedAt", NOW()) ELSE "completedAt" END,
               "updatedAt" = NOW()
           WHERE "_id" = $5
             AND "projectId" = $6
             AND "version" = $7
             AND "status" IN ('Waiting for Approval', 'Pending Approval')
             AND "deletedAt" IS NULL"#,
    )
    .bind(new_status)
    .bind(next_ver_i32)
    .bind(&raw_val)
    .bind(is_terminal)
    .bind(run_uuid)
    .bind(project_uuid)
    .bind(expected_ver_i32)
    .execute(pool)
    .await
    .map_err(|e| PlatformError::Internal(e.to_string()))?;

    Ok(res.rows_affected() == 1)
}

async fn decide_playbook_run(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    run_id: &str,
    approved: bool,
    body: Value,
) -> Result<Json<Value>, PlatformError> {
    let (principal, user_id, project_id) = assert_authenticated_project_member(headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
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

    let mut kept_set: HashSet<String> = HashSet::new();
    let mut kept_ordered: Vec<String> = Vec::new();

    if approved {
        // Target narrowing ONLY: approver may leave targets out, NEVER add new ones!
        let proposed: HashSet<String> = step.targets.iter().map(|t| t.value.clone()).collect();
        kept_set = match body.get("targets") {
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

        for target in &mut step.targets {
            if kept_set.contains(&target.value) {
                // Approved targets stay Pending until the playbook engine actually runs them!
                target.state = "Pending".to_string();
                kept_ordered.push(target.value.clone());
            } else {
                target.state = "Skipped".to_string();
            }
        }
        step.kept_targets = kept_ordered.clone();
        step.decision = Some("Approved".to_string());
        step.decided_by_user_id = Some(user_id.clone());
        step.decision_comment = (!comment.is_empty()).then_some(comment.clone());
        run.status = PlaybookRunStatus::Queued;
    } else {
        for target in &mut step.targets {
            target.state = "Skipped".to_string();
        }
        step.kept_targets.clear();
        step.decision = Some("Rejected".to_string());
        step.decided_by_user_id = Some(user_id.clone());
        step.decision_comment = (!comment.is_empty()).then_some(comment.clone());
        run.status = PlaybookRunStatus::Rejected;
    }

    // On PostgreSQL, patch raw JSONB in place so action/status/startedAt/completedAt/
    // message/error/approval and target type/reason are NEVER stripped (`#14476` Finding 1),
    // then enqueue SecurityPlaybooks:RunPlaybook on approval!
    let swapped = if let (Some(pool), Ok(project_uuid), Ok(run_uuid)) = (
        state.store.pg_pool(),
        Uuid::parse_str(project_id.trim()),
        Uuid::parse_str(run_id.trim()),
    ) {
        let ok = pg_cas_playbook_decision_preserving_jsonb(
            pool,
            project_uuid,
            run_uuid,
            expected_version,
            step_idx,
            approved,
            &user_id,
            &comment,
            &kept_set,
        )
        .await?;
        if ok && approved {
            enqueue_platform_worker_job(
                pool,
                RUN_PLAYBOOK_JOB_NAME,
                json!({ "projectId": project_id, "runId": run_id }),
                Some(format!("security-playbook-run-{run_id}")),
            )
            .await;
        }
        if ok {
            if let Some(case_uuid) = run
                .security_case_id
                .as_deref()
                .and_then(|s| Uuid::parse_str(s).ok())
            {
                let msg = if approved {
                    format!(
                        "Playbook **{}** step approved ({} target(s)) and queued to run.",
                        run.playbook_name,
                        kept_ordered.len()
                    )
                } else {
                    format!(
                        "Playbook **{}** step rejected and run cancelled.",
                        run.playbook_name
                    )
                };
                write_case_feed_pg(
                    pool,
                    project_uuid,
                    case_uuid,
                    "ResponseAction",
                    &msg,
                    Uuid::parse_str(&user_id).ok(),
                )
                .await;
            }
        }
        ok
    } else {
        state
            .store
            .cas_playbook_run(
                expected_version,
                PlaybookRunStatus::WaitingForApproval,
                run.clone(),
            )
            .await?
    };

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
        "keptTargets": kept_ordered,
    })))
}

async fn playbook_run_approval_readout(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(run_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(&headers)?;
    assert_table_permission(
        &principal,
        "SecurityPlaybookRun",
        DatabaseRequestType::Read,
        "Reading a playbook step's approval takes a role that can read security cases.",
    )?;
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

/// Whether a target's stored state represents a completed containment (`"Done"` in Node's
/// `SecurityPlaybookStepResult.ts` or legacy `"Contained"`).
fn is_contained_target_state(state: &str) -> bool {
    matches!(state, "Done" | "Contained")
}

/// Releases one contained target of a finished playbook run (`SecurityPlaybookRunDecision.ts`,
/// `#14476` Finding 1):
/// - Accepts BOTH `"Done"` (Node's stored state) and `"Contained"`.
/// - On PostgreSQL, performs the real containment release (lifting the active `SecurityBlock`
///   and queueing `SecurityBlocklist:ReconcileProject` for IP/address block steps; refusing
///   honestly when an external provider release cannot be executed) and patches ONLY the
///   target's fields in raw `stepResults` JSONB so all step/target metadata is preserved.
async fn playbook_run_undo(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(run_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (principal, user_id, project_id) = assert_authenticated_project_member(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        "SecurityPlaybookRun",
        DatabaseRequestType::Update,
        "Undoing a containment step takes a role that can run playbooks.",
    )?;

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
    if !is_contained_target_state(&target.state) {
        return Err(PlatformError::BadData(format!(
            "The step did not contain {}, so there is nothing of its to undo.",
            target.value
        )));
    }

    let released = target.value.clone();

    if let (Some(pool), Ok(project_uuid), Ok(run_uuid)) = (
        state.store.pg_pool(),
        Uuid::parse_str(project_id.trim()),
        Uuid::parse_str(run_id.trim()),
    ) {
        // Inspect raw JSONB step to determine the action and perform real release.
        let raw_step_results: Option<Value> = sqlx::query_scalar(
            r#"SELECT "stepResults" FROM "SecurityPlaybookRun"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(run_uuid)
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(|e| PlatformError::Internal(e.to_string()))?
        .flatten();

        let step_action = raw_step_results
            .as_ref()
            .and_then(|v| match v {
                Value::Array(arr) => arr.get(step_index),
                Value::Object(obj) => obj
                    .get("stepResults")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.get(step_index)),
                _ => None,
            })
            .and_then(|s| s.get("action"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();

        let is_block_action = step_action.is_empty()
            || step_action.contains("block")
            || target.kind.eq_ignore_ascii_case("ip")
            || target.kind.eq_ignore_ascii_case("ip address")
            || parse_address_block(&released).is_some();

        let actor_uuid = Uuid::parse_str(&user_id).ok();

        if is_block_action {
            // Lift any active SecurityBlock matching this address/value and queue reconciler.
            let lifted = sqlx::query(
                r#"UPDATE "SecurityBlock"
                   SET "state" = 'Lifted',
                       "liftedAt" = NOW(),
                       "liftedByUserId" = COALESCE("liftedByUserId", $3),
                       "liftReason" = 'Released by playbook undo',
                       "updatedAt" = NOW(),
                       "version" = "version" + 1
                   WHERE "projectId" = $1
                     AND lower("value") = lower($2)
                     AND "state" = 'Active'
                     AND "deletedAt" IS NULL"#,
            )
            .bind(project_uuid)
            .bind(&released)
            .bind(actor_uuid)
            .execute(pool)
            .await
            .map_err(|e| PlatformError::Internal(e.to_string()))?;

            if lifted.rows_affected() > 0 {
                enqueue_platform_worker_job(
                    pool,
                    SECURITY_BLOCKLIST_RECONCILE_JOB,
                    json!({ "projectId": project_id }),
                    Some(format!("security-blocklist-reconcile-{project_id}")),
                )
                .await;
            }
        } else {
            return Err(PlatformError::BadData(format!(
                "Releasing {released} for step action \"{step_action}\" requires the external product connector, which cannot be undone automatically from this server yet. Release it in the source product."
            )));
        }

        // Preserve every step & target field in raw JSONB via atomic CAS.
        for _ in 0..UNDO_WRITE_ATTEMPTS {
            let row = sqlx::query(
                r#"SELECT "version", "status", "stepResults"
                   FROM "SecurityPlaybookRun"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(run_uuid)
            .bind(project_uuid)
            .fetch_optional(pool)
            .await
            .map_err(|e| PlatformError::Internal(e.to_string()))?;
            let Some(row) = row else {
                break;
            };
            let db_status: String = row.try_get("status").unwrap_or_default();
            if matches!(db_status.as_str(), "Queued" | "Running") {
                break;
            }
            let ver: i32 = row.try_get("version").unwrap_or(1);
            let mut raw_val: Value = row
                .try_get::<Option<Value>, _>("stepResults")
                .ok()
                .flatten()
                .unwrap_or_else(|| json!([]));
            let now_iso = Utc::now().to_rfc3339();
            let steps_arr_opt = match &mut raw_val {
                Value::Array(arr) => Some(arr),
                Value::Object(obj) => obj.get_mut("stepResults").and_then(Value::as_array_mut),
                _ => None,
            };
            if let Some(steps_arr) = steps_arr_opt {
                if let Some(targets_arr) = steps_arr
                    .get_mut(step_index)
                    .and_then(|s| s.get_mut("targets"))
                    .and_then(Value::as_array_mut)
                {
                    for t in targets_arr.iter_mut() {
                        if let Some(tobj) = t.as_object_mut() {
                            let tv = tobj
                                .get("value")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .trim()
                                .to_lowercase();
                            if tv == wanted {
                                tobj.insert("status".to_string(), json!("Undone"));
                                tobj.insert("state".to_string(), json!("Undone"));
                                tobj.insert("undoneAt".to_string(), json!(now_iso));
                                tobj.insert("undoneByUserId".to_string(), json!(user_id));
                            }
                        }
                    }
                }
            }
            let res = sqlx::query(
                r#"UPDATE "SecurityPlaybookRun"
                   SET "stepResults" = $1,
                       "version" = $2,
                       "updatedAt" = NOW()
                   WHERE "_id" = $3
                     AND "projectId" = $4
                     AND "version" = $5
                     AND "status" = $6
                     AND "deletedAt" IS NULL"#,
            )
            .bind(&raw_val)
            .bind(ver.saturating_add(1))
            .bind(run_uuid)
            .bind(project_uuid)
            .bind(ver)
            .bind(&db_status)
            .execute(pool)
            .await
            .map_err(|e| PlatformError::Internal(e.to_string()))?;

            if res.rows_affected() == 1 {
                if let Some(case_uuid) = run
                    .security_case_id
                    .as_deref()
                    .and_then(|s| Uuid::parse_str(s).ok())
                {
                    write_case_feed_pg(
                        pool,
                        project_uuid,
                        case_uuid,
                        "ResponseAction",
                        &format!("Released `{released}` (playbook step `{step_id}` undone)."),
                        actor_uuid,
                    )
                    .await;
                }
                return Ok(Json(json!({
                    "runId": run_id,
                    "stepId": step_id,
                    "value": released,
                    "state": "Undone",
                })));
            }
        }
        return Err(PlatformError::BadData(format!(
            "{released} was released in the product, but the run changed while it was: refresh to see the run, and check the product."
        )));
    }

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
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    // Node's `SecurityPlaybookRunAPI`: a one-step run is a playbook run that writes a block.
    const ONE_STEP_BLOCK_REFUSED: &str =
        "Blocking an address from a case takes a role that can run playbooks and block addresses.";
    assert_table_permission(
        &principal,
        "SecurityPlaybookRun",
        DatabaseRequestType::Create,
        ONE_STEP_BLOCK_REFUSED,
    )?;
    assert_table_permission(
        &principal,
        "SecurityBlock",
        DatabaseRequestType::Create,
        ONE_STEP_BLOCK_REFUSED,
    )?;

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

    let (secret, auth_method) = match path_secret {
        Some(s) => (s.trim().to_string(), "Path"),
        None => match extract_blocklist_auth_secret(headers) {
            Some(s) => {
                let is_basic = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|raw| raw.trim().to_ascii_lowercase().starts_with("basic "));
                (s, if is_basic { "Basic" } else { "Bearer" })
            }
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
    let Some(secret_match) = match_blocklist_secret(
        &feed,
        &secret,
        now,
        &state.config.encryption_secret,
        state.config.previous_encryption_secret.as_deref(),
    ) else {
        return if path_secret.is_some() {
            PlatformError::NotFound(BLOCKLIST_FEED_NOT_FOUND_MESSAGE.to_string()).into_response()
        } else {
            blocklist_401_response()
        };
    };

    // Source IP allowlist (supports IPv4 & IPv6 addresses and CIDR ranges, comma/space/newline separated).
    if !blocklist_source_ip_allows(&feed.source_ip_allowlist, headers.client_ip()) {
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

    // Read feed family from PostgreSQL (or ?family= query override), honoring CheckPoint -> IPv4.
    let feed_family: Option<String> =
        if let Some(q_fam) = query.get("family").filter(|s| !s.trim().is_empty()) {
            Some(q_fam.trim().to_string())
        } else if let (Some(pool), Ok(feed_uuid)) =
            (state.store.pg_pool(), Uuid::parse_str(feed_id.trim()))
        {
            sqlx::query_as::<_, (Option<String>, Option<String>)>(
                r#"SELECT "family", "firewall" FROM "SecurityBlocklistFeed"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(feed_uuid)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()
            .and_then(|(family, firewall)| {
                if firewall.as_deref() == Some("CheckPoint")
                    && family.as_deref().unwrap_or("Both") == "Both"
                {
                    Some("IPv4".to_string())
                } else {
                    family
                }
            })
        } else {
            None
        };

    let with_comments = query
        .get("comments")
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
    let list_body = render_blocklist_feed_for_family(
        &feed.entries,
        &feed.protected_addresses,
        parsed_file.format,
        with_comments,
        feed_family.as_deref(),
    );
    let list_md5 = md5_hex(&list_body);
    // Cisco Security Intelligence requires the 32 lowercase hex digits and NOTHING else (no trailing newline!).
    let (body, etag) = if parsed_file.is_md5 {
        let md5_etag = format!("\"{}\"", md5_hex(&list_md5));
        (list_md5.clone(), md5_etag)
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
    let is_not_modified = if_none_match_matches(headers, &etag);
    let served_status_code: i32 = if is_not_modified { 304 } else { 200 };

    // Record detailed fetch metadata in PostgreSQL (or store fallback) so firewall reads
    // provide proof of enforcement and feed health checks know usualFetchIntervalInSeconds.
    if !is_head {
        if let (Some(pool), Ok(feed_uuid), Ok(project_uuid)) = (
            state.store.pg_pool(),
            Uuid::parse_str(feed.id.trim()),
            Uuid::parse_str(feed.project_id.trim()),
        ) {
            let source_ip = headers
                .client_ip()
                .map(|s| s.chars().take(100).collect::<String>());
            let user_agent = headers
                .get(header::USER_AGENT)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.chars().take(500).collect::<String>());
            let served_entries: Vec<&str> = feed
                .entries
                .iter()
                .filter(|e| {
                    e.active
                        && !entry_is_protected(e, &feed.protected_addresses)
                        && entry_matches_family(e, feed_family.as_deref())
                })
                .map(|e| e.address.as_str())
                .collect();
            let entry_count = i32::try_from(served_entries.len()).unwrap_or(i32::MAX);
            let used_prev = secret_match == SecretMatchKind::Previous;

            let prev_meta: Option<(Option<DateTime<Utc>>, Option<String>)> = sqlx::query_as(
                r#"SELECT "lastFetchedAt", "servedBodyMd5"
                   FROM "SecurityBlocklistFeed"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(feed_uuid)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();

            let (interval_secs, is_changed) = match prev_meta {
                Some((prev_ts, prev_md5)) => {
                    let delta = prev_ts.and_then(|p| {
                        let d = (now - p).num_seconds();
                        (d > 0).then(|| i32::try_from(d).unwrap_or(i32::MAX))
                    });
                    let changed = prev_md5.as_deref() != Some(list_md5.as_str());
                    (delta, changed)
                }
                None => (None, true),
            };

            let _ = sqlx::query(
                r#"UPDATE "SecurityBlocklistFeed"
                   SET "lastFetchedAt" = $2,
                       "lastFetchSourceIp" = COALESCE($3, "lastFetchSourceIp"),
                       "lastFetchUserAgent" = COALESCE($4, "lastFetchUserAgent"),
                       "usualFetchIntervalInSeconds" = CASE
                           WHEN $5 IS NULL THEN "usualFetchIntervalInSeconds"
                           WHEN "usualFetchIntervalInSeconds" IS NULL THEN $5
                           ELSE (("usualFetchIntervalInSeconds" * 3 + $5) / 4)::integer
                       END,
                       "servedValues" = $6,
                       "servedCount" = $7,
                       "servedConfirmedAt" = $2,
                       "servedBodyMd5" = $8,
                       "stoppedReadingToldAt" = NULL,
                       "version" = "version" + 1,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(feed_uuid)
            .bind(now)
            .bind(&source_ip)
            .bind(&user_agent)
            .bind(interval_secs)
            .bind(json!(served_entries))
            .bind(entry_count)
            .bind(&list_md5)
            .execute(pool)
            .await;

            let _ = sqlx::query(
                r#"INSERT INTO "SecurityBlocklistFeedFetch" (
                       "_id", "projectId", "securityBlocklistFeedId", "fetchedAt",
                       "sourceIp", "userAgent", "file", "authMethod",
                       "usedPreviousSecret", "statusCode", "isChanged", "entryCount",
                       "version", "createdByActorType", "createdAt", "updatedAt"
                   )
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, 1, 'System', NOW(), NOW())"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_uuid)
            .bind(feed_uuid)
            .bind(now)
            .bind(&source_ip)
            .bind(&user_agent)
            .bind(file_name)
            .bind(auth_method)
            .bind(used_prev)
            .bind(served_status_code)
            .bind(is_changed)
            .bind(entry_count)
            .execute(pool)
            .await;
        } else if let Err(err) = state.store.record_blocklist_feed_fetch(&feed.id, now).await {
            tracing::warn!(%err, feed_id = %feed.id, "could not record a blocklist feed's fetch");
        }
    }

    // A quoted MD5: always a header value.
    let etag_header = [(header::ETAG, etag.clone())];
    if is_not_modified {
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

/// A feed's secret is changed as the feed is (Node's `SecurityBlocklistFeedService.rotateSecret`
/// and `revokeSecret` write with the caller's props): by a person whose role may edit blocklist
/// feeds - Project Owner, Project Admin, Security Admin or Edit Security Blocklist Feed.
fn assert_may_change_blocklist_feed_secret(
    principal: &CallerPrincipal,
) -> Result<(), PlatformError> {
    assert_table_permission(
        principal,
        "SecurityBlocklistFeed",
        DatabaseRequestType::Update,
        "Changing a blocklist feed's secret takes a role that can edit blocklist feeds.",
    )
}

async fn blocklist_feed_rotate_secret(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(feed_id): Path<String>,
) -> Result<Response, PlatformError> {
    let (principal, _user_id, project_id) = assert_authenticated_project_member(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    assert_may_change_blocklist_feed_secret(&principal)?;

    let mut feed = state
        .store
        .get_blocklist_feed(&feed_id)
        .await?
        .filter(|f| f.project_id == project_id)
        .ok_or_else(|| PlatformError::NotFound("Blocklist feed not found.".to_string()))?;

    let now = state.config.now();
    let new_secret = mint_blocklist_secret();
    let new_hash = hash_blocklist_secret(&new_secret, &state.config.encryption_secret);
    let new_hint = blocklist_feed_secret_hint(&new_secret);

    let expires_at = if let Some(old_hash) = feed.secret_hash.take() {
        let exp = now + Duration::hours(BLOCKLIST_FEED_ROTATION_GRACE_HOURS);
        feed.previous_secret_hash = Some(old_hash);
        feed.previous_secret_expires_at = Some(exp);
        Some(exp)
    } else {
        None
    };
    feed.secret_hash = Some(new_hash.clone());
    state.store.upsert_blocklist_feed(feed).await?;

    // Persist secretHint in PostgreSQL so BlocklistFeedView shows the active secret ending
    // rather than "Revoked" (`#14476` Finding 3).
    if let (Some(pool), Ok(feed_uuid)) = (state.store.pg_pool(), Uuid::parse_str(feed_id.trim())) {
        let _ = sqlx::query(
            r#"UPDATE "SecurityBlocklistFeed"
               SET "secretHint" = $2,
                   "secretMadeAt" = $3,
                   "revokedAt" = NULL,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(feed_uuid)
        .bind(&new_hint)
        .bind(now)
        .execute(pool)
        .await;
    }

    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(json!({
            "feedId": feed_id,
            "secret": new_secret,
            "secretHint": new_hint,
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
    let (principal, _user_id, project_id) = assert_authenticated_project_member(&headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    assert_can_write(&principal)?;
    assert_may_change_blocklist_feed_secret(&principal)?;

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

    if let (Some(pool), Ok(feed_uuid)) = (state.store.pg_pool(), Uuid::parse_str(feed_id.trim())) {
        let _ = sqlx::query(
            r#"UPDATE "SecurityBlocklistFeed"
               SET "secretHint" = NULL,
                   "revokedAt" = COALESCE("revokedAt", NOW()),
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(feed_uuid)
        .execute(pool)
        .await;
    }

    Ok(Json(json!({
        "feedId": feed_id,
        "revoked": true,
    })))
}

// ============================================================================
// DataObservabilityAPI & DataSecurityAPI Handlers
// ============================================================================

// ============================================================================
// DataSourceAPI (100,000-char query cap & <=100 serviceIds / seriesLabels)
// ============================================================================

/// The built-in data source: the project's own metrics (`PROJECT_METRICS_DATA_SOURCE_ID`).
const PROJECT_METRICS_DATA_SOURCE_IDS: [&str; 2] = ["oneuptime-metrics", "project-metrics"];

/// What a caller is told of a data source they may not read, and of one there is none of.
const DATA_SOURCE_NOT_FOUND: &str = "Data source not found, or you do not have access to it.";

/// What a caller who may not read metrics is told (`PROJECT_METRICS_NOT_ALLOWED_MESSAGE`).
const PROJECT_METRICS_NOT_ALLOWED: &str = "You do not have permission to read this project's metrics. Ask a Project Owner or Project Admin for a role that reads telemetry.";

/// The data source a request names, with its credentials, once the caller's own
/// permissions, its labels included, have read it (`DataSourceAPI.getAccessibleDataSource`).
async fn accessible_data_source(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    project_id: &str,
    data_source_id: Option<&Value>,
) -> Result<DataSourceRecord, PlatformError> {
    let bad_data = |message: &str| PlatformError::Thrown {
        code: ExceptionCode::BadDataException,
        message: message.to_string(),
    };
    let id = data_source_id
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| bad_data("dataSourceId is required"))?;
    let id = Uuid::parse_str(id).map_err(|_| bad_data(DATA_SOURCE_NOT_FOUND))?;
    let is_readable = match (state.store.pg_pool(), find_table("DataSource")) {
        (Some(pool), Some(table)) => {
            let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
            dashboard_pg_service(pool, state)
                .find_one_by_id(table, id, Some(&select), headers.props()?)
                .await
                .map_err(|refused| PlatformError::Thrown {
                    code: refused.exception_code(),
                    message: refused.to_string(),
                })?
                .is_some()
        }
        _ => headers
            .principal()
            .is_some_and(|caller| caller.may("DataSource", DatabaseRequestType::Read)),
    };
    if !is_readable {
        return Err(bad_data(DATA_SOURCE_NOT_FOUND));
    }
    state
        .store
        .get_data_source(project_id, &id.to_string())
        .await?
        .ok_or_else(|| bad_data(DATA_SOURCE_NOT_FOUND))
}

/// The services of the project's metrics the caller may read, of those the request names.
async fn readable_metric_services(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    requested: Option<&[String]>,
) -> Result<TelemetryServiceFilter, PlatformError> {
    service_filter_of(
        state.store.pg_pool(),
        headers.props()?,
        "MetricItemV3",
        requested,
    )
    .await
    .map_err(|refused| PlatformError::Thrown {
        code: refused.exception_code(),
        message: match refused {
            AnalyticsApiError::NotAuthorized(_) => PROJECT_METRICS_NOT_ALLOWED.to_string(),
            other => other.to_string(),
        },
    })
}

async fn data_source_test(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let (_principal, _user_id, project_id) = assert_authenticated_project_member(&headers)?;
    state.assert_product_is_on(ProductKey::Dashboards).await?;
    let source =
        accessible_data_source(&state, &headers, &project_id, body.get("dataSourceId")).await?;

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

    let data_source_id = body.get("dataSourceId");
    let is_project_metrics = data_source_id
        .and_then(Value::as_str)
        .is_some_and(|id| PROJECT_METRICS_DATA_SOURCE_IDS.contains(&id));
    let (source, services) = if is_project_metrics {
        let services = readable_metric_services(&state, &headers, service_ids.as_deref()).await?;
        (None, services)
    } else {
        let source = accessible_data_source(&state, &headers, &project_id, data_source_id).await?;
        (Some(source), TelemetryServiceFilter::default())
    };

    let result = state
        .data_source_executor
        .execute_query(DataSourceQueryRequest {
            project_id: &project_id,
            source: source.as_ref(),
            query,
            result_kind,
            start_date,
            end_date,
            step_in_seconds,
            service_ids: services.service_ids.as_deref(),
            excluded_service_ids: services.excluded_service_ids.as_deref(),
            series_labels: series_labels.as_ref(),
        })
        .await
        .map_err(PlatformError::BadData)?;

    Ok(Json(json!({
        "resultKind": result.result_kind,
        "result": result.result,
    })))
}

// ============================================================================
// Routes Not Served Yet: Node's Refusals of the Caller, Then This Server's
// ============================================================================

/// A security event read: `new SecurityEvent().getReadPermissions()`.
const SECURITY_EVENT_READ: Permissions = Permissions::Of(
    Model::Analytics("SecurityEventItemV1"),
    DatabaseRequestType::Read,
);

/// What the security event reads refuse a caller who may not read them with.
const READ_EVENTS_REFUSED: &str =
    "Reading security events takes a Security role, or Project Owner or Project Admin.";

/// What the security event reads are refused with here.
const READING_EVENTS_NOT_SERVED: &str =
    "Reading security events is not served by this OneUptime server yet.";

/// A signed-in member of the project who may read security events.
const SECURITY_EVENT_READER: &[Check] = &[
    Check::SignedIn,
    Check::Member,
    Check::Permitted(SECURITY_EVENT_READ, READ_EVENTS_REFUSED),
];

/// `DetectionRuleAPI`'s routes: a signed-in member who may use the rules,
/// and, to run them over events, read those events.
static DETECTION_RULE_ACTIONS: [(&str, Unserved); 5] = [
    (
        "draft-with-ai",
        Unserved::thrown(
            &[
                Check::SignedIn,
                Check::Member,
                Check::CanCreate(
                    "DetectionRule",
                    "Drafting a detection rule takes a role that can create detection rules.",
                ),
            ],
            "Drafting a detection rule with OneUptime AI is not served by this OneUptime server yet.",
        ),
    ),
    (
        "retrohunt",
        Unserved::thrown(
            &[
                Check::SignedIn,
                Check::Member,
                Check::CanRead(
                    "DetectionRule",
                    "Running a rule on past events takes a role that can read detection rules.",
                ),
                Check::Permitted(
                    SECURITY_EVENT_READ,
                    "Running a rule on past events takes a role that can read security events.",
                ),
            ],
            "Running a rule on past events is not served by this OneUptime server yet.",
        ),
    ),
    (
        "late-arrivals",
        Unserved::thrown(
            &[
                Check::SignedIn,
                Check::Member,
                Check::CanRead(
                    "DetectionRule",
                    "Seeing the events your rules did not check takes a role that can read detection rules.",
                ),
                Check::Permitted(
                    SECURITY_EVENT_READ,
                    "Seeing the events your rules did not check takes a role that can read security events.",
                ),
            ],
            "Reading the events your rules did not check is not served by this OneUptime server yet.",
        ),
    ),
    (
        "uncounted",
        Unserved::thrown(
            &[
                Check::SignedIn,
                Check::Member,
                Check::CanRead(
                    "DetectionRule",
                    "Seeing what your rules could not count takes a role that can read detection rules.",
                ),
                Check::Permitted(
                    SECURITY_EVENT_READ,
                    "Seeing what your rules could not count takes a role that can read security events.",
                ),
            ],
            "Reading what your rules could not count is not served by this OneUptime server yet.",
        ),
    ),
    (
        "retention",
        Unserved::thrown(
            &[Check::SignedIn, Check::Member],
            "Reading how long security events are kept is not served by this OneUptime server yet.",
        ),
    ),
];

/// `SecurityCaseAPI`'s reads of the events around a case or a resource:
/// `/entity-activity`, `/connections`, `/connections/telemetry`,
/// `/resource-security` and `/resource-security-scope`.
static READING_SECURITY_EVENTS: Unserved =
    Unserved::thrown(SECURITY_EVENT_READER, READING_EVENTS_NOT_SERVED);

/// `SecurityCaseAPI`'s `/incident-security`.
static INCIDENT_SECURITY: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::Member,
        Check::CanRead(
            "SecurityCase",
            "Reading security cases takes a Security role, or Project Owner or Project Admin.",
        ),
    ],
    "Reading an incident's security cases is not served by this OneUptime server yet.",
);

/// `SecurityCaseAPI`'s `/setup/*` routes.
static SECURITY_SETUP_ACTIONS: [(&str, Unserved); 3] = [
    (
        "status",
        Unserved::thrown(
            &[
                Check::SignedIn,
                Check::Member,
                Check::CanRead(
                    "SecurityCase",
                    "Reading how security is set up takes a Security role, or Project Owner or Project Admin.",
                ),
            ],
            "Reading how security is set up is not served by this OneUptime server yet.",
        ),
    ),
    (
        // What it turns on is what it asks for: each part unless the body
        // turns it off.
        "turn-on-recommended",
        Unserved::thrown(
            &[
                Check::SignedIn,
                Check::ProductOn(ProductKey::SecurityEvents),
                Check::Member,
                Check::CanCreateUnlessOff(
                    "logs",
                    "SecurityLogSource",
                    "Turning on your logs as a security source takes Security Admin, or Project Owner or Project Admin.",
                ),
                Check::CanCreateUnlessOff(
                    "detections",
                    "DetectionRule",
                    "Turning on detection rules takes a role that can create them.",
                ),
                Check::CanCreateUnlessOff(
                    "playbook",
                    "SecurityPlaybook",
                    "Turning on a playbook takes a role that can create playbooks.",
                ),
            ],
            "Turning on the recommended security setup is not served by this OneUptime server yet.",
        ),
    ),
    (
        "test",
        Unserved::thrown(
            &[
                Check::SignedIn,
                Check::ProductOn(ProductKey::SecurityEvents),
                Check::Member,
                Check::Permitted(
                    Permissions::Of(
                        Model::Analytics("SecurityEventItemV1"),
                        DatabaseRequestType::Create,
                    ),
                    "Running a test takes a role that can create security events.",
                ),
                Check::CanCreate(
                    "DetectionRule",
                    "Running a test takes a role that can create detection rules.",
                ),
                Check::CanRead("SecurityCase", "Running a test takes a role that can read cases."),
            ],
            "Running a security test is not served by this OneUptime server yet.",
        ),
    ),
];

/// `SecurityCaseContextAPI`'s `/story`, `/impact` and `/matches`.
static SECURITY_CASE_CONTEXT_ACTIONS: [(&str, Unserved); 3] = [
    (
        "story",
        Unserved::thrown(SECURITY_EVENT_READER, READING_EVENTS_NOT_SERVED),
    ),
    (
        "impact",
        Unserved::thrown(SECURITY_EVENT_READER, READING_EVENTS_NOT_SERVED),
    ),
    (
        "matches",
        Unserved::thrown(SECURITY_EVENT_READER, READING_EVENTS_NOT_SERVED),
    ),
];

/// `SecurityWatchlistAPI`'s routes. Who reads a list's readers need not be
/// signed in to a session: that route has no sign-in middleware.
static SECURITY_WATCHLIST_ACTIONS: [(&str, Unserved); 3] = [
    (
        "import",
        Unserved::thrown(
            &[
                Check::SignedIn,
                Check::ProductOn(ProductKey::SecurityEvents),
                Check::Member,
                Check::CanCreate(
                    "SecurityWatchlistItem",
                    "Importing values takes a role that can add values to watchlists.",
                ),
            ],
            "Importing values into a watchlist is not served by this OneUptime server yet.",
        ),
    ),
    (
        "readers",
        Unserved::thrown(
            &[Check::ProductOn(ProductKey::SecurityEvents), Check::Member],
            "Reading which rules read a watchlist is not served by this OneUptime server yet.",
        ),
    ),
    (
        "read-now",
        Unserved::thrown(
            &[
                Check::SignedIn,
                Check::ProductOn(ProductKey::SecurityEvents),
                Check::Member,
                Check::Permitted(
                    Permissions::Of(
                        Model::Table("SecurityWatchlist"),
                        DatabaseRequestType::Update,
                    ),
                    "Reading a list from its address takes a role that can edit watchlists.",
                ),
            ],
            "Reading a list from its address is not served by this OneUptime server yet.",
        ),
    ),
];

/// What attack campaigns are refused with here.
const ATTACK_CAMPAIGNS_NOT_SERVED: &str =
    "Attack campaigns are not served by this OneUptime server yet.";

/// `SecurityAttackCampaignAPI`'s list: a reader of security events.
static ATTACK_CAMPAIGNS: Unserved =
    Unserved::thrown(SECURITY_EVENT_READER, ATTACK_CAMPAIGNS_NOT_SERVED);

/// A reader of security events who may block: what a campaign's actions
/// take (`readBlocker`).
const CAMPAIGN_BLOCKER: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::SecurityEvents),
        Check::Member,
        Check::Permitted(SECURITY_EVENT_READ, READ_EVENTS_REFUSED),
        Check::CanCreate(
            "SecurityBlock",
            "Blocking or challenging a campaign takes a role that can block addresses: Security Member, Security Admin, Project Admin or Project Owner.",
        ),
    ],
    ATTACK_CAMPAIGNS_NOT_SERVED,
);

/// A campaign's actions.
static ATTACK_CAMPAIGN_ACTIONS: [(&str, Unserved); 5] = [
    ("block-check", CAMPAIGN_BLOCKER),
    ("block", CAMPAIGN_BLOCKER),
    ("network-check", CAMPAIGN_BLOCKER),
    ("network-challenge", CAMPAIGN_BLOCKER),
    ("of-case-address", CAMPAIGN_BLOCKER),
];

/// `SecurityAutomaticResponsePolicyAPI`'s `/overview`.
static AUTOMATIC_RESPONSE_OVERVIEW: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::SecurityEvents),
        Check::Principal,
        Check::CanRead(
            "SecurityAutomaticResponsePolicy",
            "Reading automatic response policies takes a role that can read playbooks.",
        ),
    ],
    "Reading automatic response policies is not served by this OneUptime server yet.",
);

/// `SecurityBlockAPI`'s reads of where the blocklist is enforced.
const BLOCKLIST_READ: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::SecurityEvents),
        Check::Principal,
        Check::CanRead(
            "SecurityBlock",
            "Reading where the blocklist is enforced takes a role that can read the blocklist.",
        ),
    ],
    "Reading where the blocklist is enforced is not served by this OneUptime server yet.",
);

/// `SecurityBlockAPI`'s routes.
static SECURITY_BLOCK_ACTIONS: [(&str, Unserved); 4] = [
    (
        "check",
        Unserved::thrown(
            &[
                Check::SignedIn,
                Check::ProductOn(ProductKey::SecurityEvents),
                Check::Principal,
                Check::CanCreate(
                    "SecurityBlock",
                    "Checking an address takes a role that can block addresses.",
                ),
            ],
            "Checking an address is not served by this OneUptime server yet.",
        ),
    ),
    ("destinations", BLOCKLIST_READ),
    ("for-values", BLOCKLIST_READ),
    ("repeat-offenders", BLOCKLIST_READ),
];

/// `SecurityBlockCloudWafAPI`'s routes, each of which may change where the
/// blocklist is enforced.
static CLOUD_WAF: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::SecurityEvents),
        Check::Principal,
        Check::CanCreate(
            "SecurityBlockCloudWaf",
            "Adding, checking and removing a WAF takes a role that can change where the blocklist is enforced: Project Owner, Project Admin or Security Admin.",
        ),
    ],
    "Cloud WAFs are not served by this OneUptime server yet.",
);

/// A WAF's own actions.
static CLOUD_WAF_ACTIONS: [(&str, Unserved); 3] = [
    ("check", CLOUD_WAF),
    ("put-back", CLOUD_WAF),
    ("remove", CLOUD_WAF),
];

/// Who may update a security event connection.
const CONNECTION_UPDATE: Permissions = Permissions::Of(
    Model::Table("SecurityEventConnection"),
    DatabaseRequestType::Update,
);

/// `/:connectionId/crowdsec/lift-ban`.
static CROWDSEC_LIFT_BAN: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::SecurityEvents),
        Check::Member,
        Check::Permitted(
            CONNECTION_UPDATE,
            "Project Owners, Project Admins and Security Admins can lift CrowdSec's bans through a connection. Ask one of them, or lift it on the CrowdSec host.",
        ),
    ],
    "Lifting CrowdSec's bans is not served by this OneUptime server yet.",
);

/// `/:connectionId/blocking/:action`, which reads the action after it has
/// asked for the role.
static CONNECTION_BLOCKING: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::SecurityEvents),
        Check::Member,
        Check::Permitted(
            CONNECTION_UPDATE,
            "Project Owners, Project Admins and Security Admins can turn blocking on and off.",
        ),
    ],
    "Turning blocking on and off is not served by this OneUptime server yet.",
);

/// `SecurityEventDestinationAPI`'s `/test`.
static DESTINATION_TEST: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::SecurityEvents),
        Check::Member,
        Check::Permitted(
            Permissions::Of(
                Model::Table("SecurityEventDestination"),
                DatabaseRequestType::Update,
            ),
            "Testing a destination takes Security Admin, or Project Owner or Project Admin.",
        ),
    ],
    "Testing a destination is not served by this OneUptime server yet.",
);

/// `SecurityProtectedEntityAPI`'s `/automatic`.
static AUTOMATIC_PROTECTIONS: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::SecurityEvents),
        Check::Principal,
        Check::CanRead(
            "SecurityProtectedEntity",
            "Reading what OneUptime protects takes a role that can read Protected Entities.",
        ),
    ],
    "Reading what OneUptime protects is not served by this OneUptime server yet.",
);

/// `SecurityTrustedProxiesAPI`'s `/security-trusted-proxies/automatic`.
static AUTOMATIC_TRUSTED_PROXIES: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::SecurityEvents),
        Check::Member,
    ],
    "Finding your trusted proxies is not served by this OneUptime server yet.",
);

/// `SecurityTrustedProxiesAPI`'s `/security-log-lines/check`.
static LOG_LINE_CHECK: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::SecurityEvents),
        Check::Member,
        Check::Permitted(
            SECURITY_EVENT_READ,
            "Checking a log line takes a role that can read security events.",
        ),
    ],
    "Checking a log line is not served by this OneUptime server yet.",
);

/// `SecurityUserErasureRequestAPI`'s `/progress`.
static ERASURE_PROGRESS: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::SecurityEvents),
        Check::Principal,
        Check::CanRead(
            "SecurityUserErasureRequest",
            "Reading how far an erasure has got takes a role that can read Erasure Requests.",
        ),
    ],
    "Reading how far an erasure has got is not served by this OneUptime server yet.",
);

// ---- Data Observability ----------------------------------------------------

/// What Data Observability's routes are refused with here.
pub const DATA_OBSERVABILITY_NOT_SERVED: &str =
    "Data Observability is not served by this OneUptime server yet.";

/// What the data product badge is refused with here.
pub const DATA_PRODUCT_BADGE_NOT_SERVED: &str =
    "Data product badges are not served by this OneUptime server yet.";

/// `DATA_OBSERVABILITY_READ_PERMISSIONS`.
const DATA_OBSERVABILITY_READ: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "TelemetryAdmin",
    "TelemetryMember",
    "TelemetryViewer",
    "ReadDataAsset",
    "DataObservabilityAdmin",
    "DataObservabilityMember",
    "DataObservabilityViewer",
];

/// `DATA_OBSERVABILITY_OPERATE_PERMISSIONS`.
const DATA_OBSERVABILITY_OPERATE: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "TelemetryAdmin",
    "TelemetryMember",
    "EditDataAsset",
    "DataObservabilityAdmin",
    "DataObservabilityMember",
];

/// `DATA_OBSERVABILITY_CONNECT_PERMISSIONS`.
const DATA_OBSERVABILITY_CONNECT: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "TelemetryAdmin",
    "CreateDataAsset",
    "DataObservabilityAdmin",
];

/// What Data Observability refuses a caller without the role with.
const DATA_OBSERVABILITY_REFUSED: &str =
    "You do not have permission to do this in Data Observability.";

/// A Data Observability read: a signed-in member who may read it.
const DO_READ: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::Member,
        Check::Permitted(
            Permissions::Listed(DATA_OBSERVABILITY_READ),
            DATA_OBSERVABILITY_REFUSED,
        ),
    ],
    DATA_OBSERVABILITY_NOT_SERVED,
);

/// A Data Observability read the project's API keys may make too
/// (`allowsApiKey`): what a build in CI signs in with.
const DO_READ_BY_KEY: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::Principal,
        Check::Permitted(
            Permissions::Listed(DATA_OBSERVABILITY_READ),
            DATA_OBSERVABILITY_REFUSED,
        ),
    ],
    DATA_OBSERVABILITY_NOT_SERVED,
);

/// A Data Observability action.
const DO_OPERATE: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::DataObservability),
        Check::Member,
        Check::Permitted(
            Permissions::Listed(DATA_OBSERVABILITY_OPERATE),
            DATA_OBSERVABILITY_REFUSED,
        ),
    ],
    DATA_OBSERVABILITY_NOT_SERVED,
);

/// A Data Observability action the project's API keys may take too.
pub(crate) const DO_OPERATE_BY_KEY: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::DataObservability),
        Check::Principal,
        Check::Permitted(
            Permissions::Listed(DATA_OBSERVABILITY_OPERATE),
            DATA_OBSERVABILITY_REFUSED,
        ),
    ],
    DATA_OBSERVABILITY_NOT_SERVED,
);

/// A change of what Data Observability connects to.
const DO_CONNECT: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::DataObservability),
        Check::Member,
        Check::Permitted(
            Permissions::Listed(DATA_OBSERVABILITY_CONNECT),
            DATA_OBSERVABILITY_REFUSED,
        ),
    ],
    DATA_OBSERVABILITY_NOT_SERVED,
);

/// The data product badge, which asks nothing of its caller: its token is
/// its secret. Node answers what goes wrong in it as a 500 in plain text.
static DATA_PRODUCT_BADGE: Unserved = Unserved {
    checks: &[],
    refusal: DATA_PRODUCT_BADGE_NOT_SERVED,
    envelope: Envelope::PlainText,
};

/// `/data-observability/:action`.
static DO_ACTIONS: [(&str, Unserved); 7] = [
    ("overview", DO_READ),
    ("issues", DO_READ),
    ("quality", DO_READ),
    ("watched-tables", DO_READ),
    ("stores", DO_READ),
    ("database-agents", DO_READ),
    ("circuit-breaker", DO_READ_BY_KEY),
];

/// `/data-observability/stores/:id/:action`.
static DO_STORE_ACTIONS: [(&str, Unserved); 6] = [
    ("watch", DO_OPERATE),
    ("collect-now", DO_OPERATE),
    ("settings", DO_READ),
    ("update", DO_CONNECT),
    ("remove", DO_CONNECT),
    ("delete", DO_CONNECT),
];

/// `/data-observability/alerts/:id/:action`.
static DO_ALERT_ACTIONS: [(&str, Unserved); 3] = [
    ("explanation", DO_READ),
    ("feedback", DO_OPERATE),
    ("lineage", DO_READ_BY_KEY),
];

/// `/data-observability/checks/:id/:action`.
static DO_CHECK_ACTIONS: [(&str, Unserved); 2] = [("alert", DO_OPERATE), ("run-now", DO_OPERATE)];

/// `/data-observability/reconciliations/:id/:action`.
static DO_RECONCILIATION_ACTIONS: [(&str, Unserved); 2] =
    [("sync", DO_OPERATE), ("run-now", DO_OPERATE)];

/// `/data-observability/bi-connections/:id/:action`.
static DO_BI_CONNECTION_ACTIONS: [(&str, Unserved); 2] =
    [("sync", DO_CONNECT), ("refresh-alert", DO_OPERATE)];

/// `/data-observability/tables/:action`.
static DO_TABLE_ACTIONS: [(&str, Unserved); 6] = [
    ("freshness", DO_READ_BY_KEY),
    ("dashboards", DO_READ),
    ("lineage", DO_READ_BY_KEY),
    ("sensitivity", DO_READ),
    ("errors", DO_READ),
    ("ai-apps", DO_READ),
];

/// `/data-observability/lineage/:action`.
static DO_LINEAGE_ACTIONS: [(&str, Unserved); 2] =
    [("map", DO_READ_BY_KEY), ("expand", DO_READ_BY_KEY)];

// ---- Data Security ----------------------------------------------------------

/// What Data Security's routes are refused with here.
pub const DATA_SECURITY_NOT_SERVED: &str =
    "Data Security is not served by this OneUptime server yet.";

/// What Data Security refuses a caller without the role with.
const DATA_SECURITY_REFUSED: &str = "You do not have permission to do this in Data Security.";

/// A Data Security read route: left on while Data Security is off (as Node's
/// `permissions === READ_PERMISSIONS` does).
macro_rules! data_security_read_route {
    ($($permission:literal),+ $(,)?) => {
        Unserved::thrown(
            &[
                Check::SignedIn,
                Check::Member,
                Check::Permitted(
                    Permissions::Listed(&[$($permission),+]),
                    DATA_SECURITY_REFUSED,
                ),
            ],
            DATA_SECURITY_NOT_SERVED,
        )
    };
}

/// A Data Security route: a signed-in member who holds one of `$list`,
/// refused while Data Security is switched off on the server.
macro_rules! data_security_route {
    ($($permission:literal),+ $(,)?) => {
        Unserved::thrown(
            &[
                Check::SignedIn,
                Check::ProductOn(ProductKey::DataSecurity),
                Check::Member,
                Check::Permitted(
                    Permissions::Listed(&[$($permission),+]),
                    DATA_SECURITY_REFUSED,
                ),
            ],
            DATA_SECURITY_NOT_SERVED,
        )
    };
}

/// `DATA_SECURITY_READ_PERMISSIONS`: who reads the stores.
const DS_READ: Unserved = data_security_read_route!(
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "SecurityViewer",
    "ReadDataStore",
);

/// `DATA_SECURITY_OPERATE_PERMISSIONS`: who changes the stores.
const DS_OPERATE: Unserved = data_security_route!(
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "EditDataStore",
);

/// `EXPLAIN_ISSUE_PERMISSIONS`: who reads the issues.
const DS_READ_ISSUES: Unserved = data_security_route!(
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "SecurityViewer",
    "ReadDataSecurityIssue",
);

/// `DATA_SECURITY_ISSUE_PERMISSIONS`: who works the issues.
const DS_WORK_ISSUES: Unserved = data_security_route!(
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "EditDataSecurityIssue",
);

/// `DATA_SECURITY_SCRUB_PERMISSIONS`: who may scrub a finding's data.
const DS_SCRUB: Unserved = data_security_route!(
    "ProjectOwner",
    "ProjectAdmin",
    "CreateProjectLogScrubRule",
    "CreateProjectTraceScrubRule",
    "CreateProjectMetricPipelineRule",
);

/// `DROP_METRIC_PERMISSIONS`.
const DS_DROP_METRIC: Unserved = data_security_route!(
    "ProjectOwner",
    "ProjectAdmin",
    "CreateProjectMetricPipelineRule",
);

/// `OCCURRENCE_PERMISSIONS`.
const DS_OCCURRENCES: Unserved = data_security_route!(
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "ReadDataStoreFinding",
);

/// `APPLY_TO_SIMILAR_PERMISSIONS`.
const DS_SIMILAR: Unserved = data_security_route!(
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "EditDataStoreFinding",
);

/// `AI_PROPOSAL_PERMISSIONS`.
const DS_AI_PROPOSAL: Unserved = data_security_route!(
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "SecurityViewer",
    "ReadDataSecurityAiProposal",
);

/// `/data-security/:action`.
static DATA_SECURITY_ACTIONS: [(&str, Unserved); 8] = [
    ("overview", DS_READ),
    ("compliance", DS_READ),
    ("resource-scope", DS_READ),
    ("resource-compliance", DS_READ),
    ("record-of-processing", DS_READ),
    ("ai-input", DS_READ),
    ("audit-evidence", DS_READ_ISSUES),
    ("issue-groups", DS_READ_ISSUES),
];

/// `/data-security/audit-evidence/:action`.
static AUDIT_EVIDENCE_ACTIONS: [(&str, Unserved); 2] =
    [("draft", DS_WORK_ISSUES), ("edit", DS_WORK_ISSUES)];

/// `/data-store/:id/impact-assessment/:action`.
static IMPACT_ASSESSMENT_ACTIONS: [(&str, Unserved); 2] =
    [("draft", DS_OPERATE), ("edit", DS_OPERATE)];

/// `/data-store/:id/:action`.
static DATA_STORE_ACTIONS: [(&str, Unserved); 8] = [
    ("record-field", DS_OPERATE),
    ("draft-record", DS_OPERATE),
    ("scan-now", DS_OPERATE),
    ("check-now", DS_OPERATE),
    ("respond", DS_OPERATE),
    ("declared", DS_READ),
    ("response-actions", DS_READ),
    ("impact-assessment", DS_READ_ISSUES),
];

/// `/data-store-finding/:id/:action`.
static DATA_STORE_FINDING_ACTIONS: [(&str, Unserved); 7] = [
    ("scrub", DS_SCRUB),
    ("scrub-impact", DS_SCRUB),
    ("drop-metric-impact", DS_DROP_METRIC),
    ("drop-metric", DS_DROP_METRIC),
    ("occurrences", DS_OCCURRENCES),
    ("similar", DS_SIMILAR),
    ("apply-to-similar", DS_SIMILAR),
];

/// `fix-with-ai` on a Data Security issue: starts a task in Code too.
const DS_FIX_WITH_AI: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::DataSecurity),
        Check::ProductOn(ProductKey::Code),
        Check::Member,
        Check::Permitted(
            Permissions::Listed(&[
                "ProjectOwner",
                "ProjectAdmin",
                "SecurityAdmin",
                "SecurityMember",
                "EditDataSecurityIssue",
            ]),
            DATA_SECURITY_REFUSED,
        ),
    ],
    DATA_SECURITY_NOT_SERVED,
);

/// `/data-security-issue/:id/:action`.
static DATA_SECURITY_ISSUE_ACTIONS: [(&str, Unserved); 6] = [
    ("explain", DS_READ_ISSUES),
    ("analysis", DS_READ_ISSUES),
    ("containment", DS_READ_ISSUES),
    ("code-fix", DS_READ_ISSUES),
    ("fix-with-ai", DS_FIX_WITH_AI),
    ("fix-plan", DS_WORK_ISSUES),
];

/// Who reads a Data Security issue (`ISSUE_GROUP_READ_PERMISSIONS`).
const ISSUE_READERS: Permissions =
    Permissions::Of(Model::Table("DataSecurityIssue"), DatabaseRequestType::Read);

/// `/data-security-issue-group/:id/:action`: a group's fix plan is for
/// anyone who reads issues; its fix, for one who reads them across the
/// whole project (`DataSecurityIssueGroups.canReadAny` and `canRead`).
static ISSUE_GROUP_ACTIONS: [(&str, Unserved); 2] = [
    (
        "fix-plan",
        Unserved::thrown(
            &[
                Check::SignedIn,
                Check::ProductOn(ProductKey::DataSecurity),
                Check::Member,
                Check::Permitted(
                    Permissions::Listed(&[
                        "ProjectOwner",
                        "ProjectAdmin",
                        "SecurityAdmin",
                        "SecurityMember",
                        "SecurityViewer",
                        "ReadDataSecurityIssue",
                    ]),
                    DATA_SECURITY_REFUSED,
                ),
                Check::Holds(
                    Holding::AnyOf(ISSUE_READERS),
                    "Groups of issues are for those who read Data Security issues.",
                ),
            ],
            DATA_SECURITY_NOT_SERVED,
        ),
    ),
    (
        "fix",
        Unserved::thrown(
            &[
                Check::SignedIn,
                Check::ProductOn(ProductKey::DataSecurity),
                Check::Member,
                Check::Permitted(
                    Permissions::Listed(&[
                        "ProjectOwner",
                        "ProjectAdmin",
                        "SecurityAdmin",
                        "SecurityMember",
                        "EditDataSecurityIssue",
                        "EditDataStore",
                    ]),
                    DATA_SECURITY_REFUSED,
                ),
                Check::Holds(
                    Holding::AcrossProject(ISSUE_READERS),
                    "Asking for a group's fix takes permission to read Data Security issues across the whole project.",
                ),
            ],
            DATA_SECURITY_NOT_SERVED,
        ),
    ),
];

/// `/data-security-ai-proposal/:id/:action`.
static AI_PROPOSAL_ACTIONS: [(&str, Unserved); 3] = [
    ("approve", DS_AI_PROPOSAL),
    ("dismiss", DS_AI_PROPOSAL),
    ("undo", DS_AI_PROPOSAL),
];

/// `EXPOSURE_ASSESSMENT_READ_PERMISSIONS`: `/security-case/:id/exposure-assessment`.
static EXPOSURE_ASSESSMENT: Unserved = data_security_route!(
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "SecurityViewer",
    "ReadDataStoreFinding",
);

/// `EXPOSURE_ASSESSMENT_CHANGE_PERMISSIONS`.
const DS_ASSESS_EXPOSURE: Unserved = data_security_route!(
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "EditSecurityCase",
);

/// `/security-case/:id/exposure-assessment/:action`.
static EXPOSURE_ASSESSMENT_ACTIONS: [(&str, Unserved); 6] = [
    ("assess", DS_ASSESS_EXPOSURE),
    ("draft", DS_ASSESS_EXPOSURE),
    ("edit", DS_ASSESS_EXPOSURE),
    ("people", DS_ASSESS_EXPOSURE),
    ("held-for", DS_ASSESS_EXPOSURE),
    ("read-logs", DS_ASSESS_EXPOSURE),
];

/// `DataSecurityActionAPI`'s run: a person of the project or its API key,
/// with no sign-in middleware ahead of it.
static DATA_SECURITY_ACTION_RUN: Unserved = Unserved::thrown(
    &[Check::DataSecurityActionProducts, Check::Principal],
    DATA_SECURITY_NOT_SERVED,
);

/// `DataSecurityCustomDataTypeAPI`'s draft.
static DESCRIBE_DATA_TYPE: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::DataSecurity),
        Check::Member,
        Check::CanCreate(
            "DataSecurityCustomDataType",
            "Describing a data type takes a role that can create data types.",
        ),
    ],
    DATA_SECURITY_NOT_SERVED,
);
