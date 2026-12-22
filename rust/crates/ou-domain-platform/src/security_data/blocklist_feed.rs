//! Firewall blocklist feed formatting, secret hashing/rotation, and unauthenticated fetch routes.

use super::*;
use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::security_data_hooks::network_address_block::{
    self, contains_block, parse as parse_address_block, AddressFamily, NetworkAddressBlock,
};
use crate::security_data_hooks::security_blocklist_jobs::queue_reconcile;
use crate::security_data_hooks::security_record_hooks::{
    blocklist_feed_secret_hint, generate_blocklist_feed_secret,
};
use crate::state::{
    BlocklistFeedEntry, CallerPrincipal, PlatformDomainState, SecurityBlocklistFeedRecord,
};
use crate::{
    assert_authenticated_project_member, assert_can_write, assert_table_permission, PlatformError,
    RequestHeaders,
};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use md5::{Digest as _, Md5};
use ou_crypto::{legacy_hash_bare, timing_safe_equal};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, DatabaseRequestType};
use ou_security::{
    RateLimitDecision, SecurityBlocklistFeedRateLimit, SECURITY_BLOCKLIST_FEED_RATE_LIMITED_MESSAGE,
};
use serde_json::{json, Value};
use sha2::Sha256;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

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
    let mut has_any_token = false;
    let mut parsed_entries = Vec::new();
    for raw in entries {
        for token in raw.split(|c: char| c == ',' || c.is_whitespace()) {
            let trimmed = token.trim();
            if trimmed.is_empty() {
                continue;
            }
            has_any_token = true;
            if let Some(block) = parse_address_block(trimmed) {
                parsed_entries.push(block);
            }
        }
    }
    if !has_any_token {
        return true;
    }
    if parsed_entries.is_empty() {
        return false;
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

/// What a feed holds its entries to, read once for every entry it serves.
fn protected_blocks(protected: &HashSet<String>) -> Vec<NetworkAddressBlock> {
    protected
        .iter()
        .filter_map(|value| parse_address_block(value))
        .collect()
}

/// Whether an entry touches a protected address or range: a range that holds one, or an address
/// one holds (`filterProtectedSecurityBlocklistFeedEntries`).
fn entry_is_protected(entry: &BlocklistFeedEntry, protected: &[NetworkAddressBlock]) -> bool {
    let Some(entry_block) = parse_address_block(&entry.address) else {
        return false;
    };
    protected
        .iter()
        .any(|block| contains_block(block, &entry_block) || contains_block(&entry_block, block))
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
    let protected = protected_blocks(protected);
    let active: Vec<&BlocklistFeedEntry> = entries
        .iter()
        .filter(|e| {
            e.active && !entry_is_protected(e, &protected) && entry_matches_family(e, family)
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
// SecurityBlocklistFeedAPI (Unauthenticated Firewall Feed + Rotation Grace)
// ============================================================================

pub(super) async fn blocklist_feed_fallback(method: Method) -> Response {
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

pub(super) async fn blocklist_feed_dispatch(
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

struct BlocklistFetchAudit<'a> {
    feed: &'a SecurityBlocklistFeedRecord,
    headers: &'a RequestHeaders,
    feed_family: Option<&'a str>,
    list_md5: &'a str,
    file_name: &'a str,
    auth_method: &'a str,
    secret_match: SecretMatchKind,
    served_status_code: i32,
    now: DateTime<Utc>,
}

async fn record_blocklist_feed_fetch_audit(
    state: &PlatformDomainState,
    audit: &BlocklistFetchAudit<'_>,
) {
    if let (Some(pool), Ok(feed_uuid), Ok(project_uuid)) = (
        state.store.pg_pool(),
        Uuid::parse_str(audit.feed.id.trim()),
        Uuid::parse_str(audit.feed.project_id.trim()),
    ) {
        let source_ip = audit
            .headers
            .client_ip()
            .map(|s| s.chars().take(100).collect::<String>());
        let user_agent = audit
            .headers
            .get(header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.chars().take(500).collect::<String>());
        let protected = protected_blocks(&audit.feed.protected_addresses);
        let served_entries: Vec<&str> = audit
            .feed
            .entries
            .iter()
            .filter(|e| {
                e.active
                    && !entry_is_protected(e, &protected)
                    && entry_matches_family(e, audit.feed_family)
            })
            .map(|e| e.address.as_str())
            .collect();
        let entry_count = i32::try_from(served_entries.len()).unwrap_or(i32::MAX);
        let used_prev = audit.secret_match == SecretMatchKind::Previous;

        let prev_meta: Option<(Option<DateTime<Utc>>, Option<String>)> = match sqlx::query_as(
            r#"SELECT "lastFetchedAt", "servedBodyMd5"
               FROM "SecurityBlocklistFeed"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(feed_uuid)
        .fetch_optional(pool)
        .await
        {
            Ok(row) => row,
            Err(error) => {
                tracing::warn!(
                    feed_id = %feed_uuid,
                    project_id = %project_uuid,
                    %error,
                    "SecurityBlocklistFeed: could not read previous fetch metadata"
                );
                None
            }
        };

        let (interval_secs, is_changed) = match prev_meta {
            Some((prev_ts, prev_md5)) => {
                let delta = prev_ts.and_then(|p| {
                    let d = (audit.now - p).num_seconds();
                    (d > 0).then(|| i32::try_from(d).unwrap_or(i32::MAX))
                });
                let changed = prev_md5.as_deref() != Some(audit.list_md5);
                (delta, changed)
            }
            None => (None, true),
        };

        if let Err(error) = sqlx::query(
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
        .bind(audit.now)
        .bind(&source_ip)
        .bind(&user_agent)
        .bind(interval_secs)
        .bind(json!(served_entries))
        .bind(entry_count)
        .bind(audit.list_md5)
        .execute(pool)
        .await
        {
            tracing::warn!(
                feed_id = %feed_uuid,
                project_id = %project_uuid,
                %error,
                "SecurityBlocklistFeed: could not update feed fetch metadata"
            );
        }

        if let Err(error) = sqlx::query(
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
        .bind(audit.now)
        .bind(&source_ip)
        .bind(&user_agent)
        .bind(audit.file_name)
        .bind(audit.auth_method)
        .bind(used_prev)
        .bind(audit.served_status_code)
        .bind(is_changed)
        .bind(entry_count)
        .execute(pool)
        .await
        {
            tracing::warn!(
                feed_id = %feed_uuid,
                project_id = %project_uuid,
                %error,
                "SecurityBlocklistFeed: could not insert feed fetch audit row"
            );
        }
    } else if let Err(err) = state
        .store
        .record_blocklist_feed_fetch(&audit.feed.id, audit.now)
        .await
    {
        tracing::warn!(%err, feed_id = %audit.feed.id, "could not record a blocklist feed's fetch");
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

    // Counted before anything reads the feed (`SecurityBlocklistFeedRateLimit`), per feed and
    // address and per address; an address that cannot be told shares one bucket.
    let feed_key = SecurityBlocklistFeedRateLimit::resolve_feed_key(feed_id);
    let client_ip = headers.client_ip().unwrap_or("unknown");
    if let RateLimitDecision::RateLimited {
        retry_after_seconds,
        ..
    } = SecurityBlocklistFeedRateLimit::new(Arc::clone(&state.rate_limit_store))
        .consume(&feed_key, client_ip)
        .await
    {
        return PlatformError::TooManyRequests {
            message: SECURITY_BLOCKLIST_FEED_RATE_LIMITED_MESSAGE.to_string(),
            retry_after_secs: retry_after_seconds.max(1),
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

    // What the project blocks now, of the family the feed serves, held to everything the project
    // protects as it is served - read only now that the fetch is let in. When what would protect
    // an entry cannot be read: 503 with Retry-After, and the firewall keeps the list it has.
    let mut feed = feed;
    feed.entries
        .retain(|entry| entry_matches_family(entry, feed_family.as_deref()));
    let feed = match state.store.hold_blocklist_feed_to_protections(feed).await {
        Ok(feed) => feed,
        Err(err) => return err.into_response(),
    };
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
        record_blocklist_feed_fetch_audit(
            state,
            &BlocklistFetchAudit {
                feed: &feed,
                headers,
                feed_family: feed_family.as_deref(),
                list_md5: &list_md5,
                file_name,
                auth_method,
                secret_match,
                served_status_code,
                now,
            },
        )
        .await;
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

fn parse_blocklist_feed_id(feed_id: &str) -> Result<Uuid, PlatformError> {
    Uuid::parse_str(feed_id.trim())
        .map_err(|_| PlatformError::BadData("Name the feed by its ID.".to_string()))
}

pub(super) async fn blocklist_feed_rotate_secret(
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
    let feed_uuid = parse_blocklist_feed_id(&feed_id)?;

    let now = state.config.now();
    let new_secret = mint_blocklist_secret();
    let new_hash = hash_blocklist_secret(&new_secret, &state.config.encryption_secret);
    let new_hint = blocklist_feed_secret_hint(&new_secret);

    let expires_at = if let Some(pool) = state.store.pg_pool() {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| PlatformError::BadData("Invalid project ID.".to_string()))?;
        let table = find_table("SecurityBlocklistFeed").ok_or_else(|| {
            PlatformError::Internal("SecurityBlocklistFeed table descriptor unavailable.".into())
        })?;
        let service = state
            .hooked_service
            .clone()
            .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, &state)));
        let props = headers.props()?;
        let select = serde_json::Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        let visible = service
            .find_one_by_id(table, feed_uuid, Some(&select), props)
            .await
            .map_err(map_db_error)?;
        let matches_project = visible.as_ref().is_some_and(|row| {
            row.get("projectId")
                .and_then(Value::as_str)
                .is_some_and(|pid| pid.eq_ignore_ascii_case(&project_id))
        });
        if !matches_project {
            return Err(PlatformError::NotFound(
                "Blocklist feed not found.".to_string(),
            ));
        }

        let grace_expires_at = now + Duration::hours(BLOCKLIST_FEED_ROTATION_GRACE_HOURS);
        let updated: Option<(Option<DateTime<Utc>>,)> = sqlx::query_as(
            r#"UPDATE "SecurityBlocklistFeed"
               SET "previousSecret" = CASE WHEN "secret" IS NOT NULL THEN "secret" ELSE NULL END,
                   "previousSecretExpiresAt" = CASE WHEN "secret" IS NOT NULL THEN $3 ELSE NULL END,
                   "secret" = $2,
                   "secretHint" = $4,
                   "secretMadeAt" = $5,
                   "revokedAt" = NULL,
                   "version" = "version" + 1,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "projectId" = $6 AND "deletedAt" IS NULL
               RETURNING "previousSecretExpiresAt""#,
        )
        .bind(feed_uuid)
        .bind(&new_hash)
        .bind(grace_expires_at)
        .bind(&new_hint)
        .bind(now)
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(|error| {
            PlatformError::Internal(format!("Could not rotate blocklist feed secret: {error}"))
        })?;
        let Some((expires_at,)) = updated else {
            return Err(PlatformError::NotFound(
                "Blocklist feed not found.".to_string(),
            ));
        };
        service
            .record_update_in_audit_log(table, feed_uuid, project_uuid, props)
            .await;
        queue_reconcile(
            Some(pool),
            Some(state.workspace_cache.as_ref()),
            &project_id,
        )
        .await;
        expires_at
    } else {
        let mut feed = state
            .store
            .get_blocklist_feed(&feed_id)
            .await?
            .filter(|f| f.project_id == project_id)
            .ok_or_else(|| PlatformError::NotFound("Blocklist feed not found.".to_string()))?;

        let exp = if let Some(old_hash) = feed.secret_hash.take() {
            let exp = now + Duration::hours(BLOCKLIST_FEED_ROTATION_GRACE_HOURS);
            feed.previous_secret_hash = Some(old_hash);
            feed.previous_secret_expires_at = Some(exp);
            Some(exp)
        } else {
            None
        };
        feed.secret_hash = Some(new_hash);
        state.store.upsert_blocklist_feed(feed).await?;
        exp
    };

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

pub(super) async fn blocklist_feed_revoke_secret(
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
    let feed_uuid = parse_blocklist_feed_id(&feed_id)?;

    if let Some(pool) = state.store.pg_pool() {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| PlatformError::BadData("Invalid project ID.".to_string()))?;
        let table = find_table("SecurityBlocklistFeed").ok_or_else(|| {
            PlatformError::Internal("SecurityBlocklistFeed table descriptor unavailable.".into())
        })?;
        let service = state
            .hooked_service
            .clone()
            .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, &state)));
        let props = headers.props()?;
        let select = serde_json::Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        let visible = service
            .find_one_by_id(table, feed_uuid, Some(&select), props)
            .await
            .map_err(map_db_error)?;
        let matches_project = visible.as_ref().is_some_and(|row| {
            row.get("projectId")
                .and_then(Value::as_str)
                .is_some_and(|pid| pid.eq_ignore_ascii_case(&project_id))
        });
        if !matches_project {
            return Err(PlatformError::NotFound(
                "Blocklist feed not found.".to_string(),
            ));
        }

        let now = state.config.now();
        let updated: Option<(Uuid,)> = sqlx::query_as(
            r#"UPDATE "SecurityBlocklistFeed"
               SET "secret" = NULL,
                   "secretHint" = NULL,
                   "secretMadeAt" = NULL,
                   "previousSecret" = NULL,
                   "previousSecretExpiresAt" = NULL,
                   "revokedAt" = COALESCE("revokedAt", $2),
                   "version" = "version" + 1,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "projectId" = $3 AND "deletedAt" IS NULL
               RETURNING "_id""#,
        )
        .bind(feed_uuid)
        .bind(now)
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(|error| {
            PlatformError::Internal(format!("Could not revoke blocklist feed secret: {error}"))
        })?;
        if updated.is_none() {
            return Err(PlatformError::NotFound(
                "Blocklist feed not found.".to_string(),
            ));
        }
        service
            .record_update_in_audit_log(table, feed_uuid, project_uuid, props)
            .await;
        queue_reconcile(
            Some(pool),
            Some(state.workspace_cache.as_ref()),
            &project_id,
        )
        .await;
    } else {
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
    }

    Ok((
        StatusCode::OK,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(json!({
            "feedId": feed_id,
            "revoked": true,
        })),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocklist_source_ip_allows_fails_closed_on_malformed_non_empty_allowlist() {
        assert!(blocklist_source_ip_allows(&[], Some("198.51.100.1")));
        assert!(blocklist_source_ip_allows(
            &["  , \n ".to_string()],
            Some("198.51.100.1")
        ));
        assert!(blocklist_source_ip_allows(
            &["198.51.100.0/24".to_string()],
            Some("198.51.100.42")
        ));
        assert!(!blocklist_source_ip_allows(
            &["198.51.100.0/24".to_string()],
            Some("203.0.113.1")
        ));
        // Non-empty text where every token fails to parse must fail closed (403).
        assert!(!blocklist_source_ip_allows(
            &["not-an-ip".to_string()],
            Some("198.51.100.42")
        ));
        assert!(!blocklist_source_ip_allows(
            &["999.999.999.999, garbage/99".to_string()],
            Some("198.51.100.42")
        ));
        assert!(!blocklist_source_ip_allows(
            &["not-an-ip".to_string()],
            None
        ));
    }
}
