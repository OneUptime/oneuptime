//! Firewall blocklist feed formatting, secret hashing/rotation, and unauthenticated fetch routes.

use super::*;
use crate::dashboards_integrations::dashboard_pg_service;
use crate::security_blocklist_reconciler::types::entry_comment;
use crate::security_cloud_waf::types::SecurityBlockReason;
use crate::security_data_hooks::common::date_text;
use crate::security_data_hooks::network_address_block::{
    contains_block, parse as parse_address_block, AddressFamily, NetworkAddressBlock,
};
use crate::security_data_hooks::security_blocklist_jobs::{queue_reconciles, ReconcileOptions};
use crate::security_data_hooks::security_record_hooks::{
    blocklist_feed_secret_hint, generate_blocklist_feed_secret, revoke_blocklist_feed_secret,
    rotate_blocklist_feed_secret, MadeBlocklistFeedSecret,
};
use crate::served_route::failed;
use crate::service_map_details::request_id_of;
use crate::state::{BlocklistFeedEntry, PlatformDomainState, SecurityBlocklistFeedRecord};
use crate::{
    assert_authenticated_project_principal, assert_can_write, assert_credentials_present,
    assert_table_permission, PlatformError, RequestHeaders,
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
use ou_db_pg::{DatabaseRequestType, PgService};
use ou_security::{
    RateLimitDecision, SecurityBlocklistFeedRateLimit, SECURITY_BLOCKLIST_FEED_RATE_LIMITED_MESSAGE,
};
use serde_json::json;
use sha2::Sha256;
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap, HashSet};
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

/// How many addresses and ranges a feed serves at most.
const BLOCKLIST_FEED_MAX_ENTRIES: i64 = 20_000;

/// What a block says that a full feed has no place for: a sentence of the Dashboard's
/// (`SECURITY_BLOCKLIST_FEED_FULL_REASON`).
const FEED_FULL: &str = "{{feed}} is full: a feed serves at most {{entries}} addresses, first those a person blocked, then the newest.";

/// What is `blocked` at feed `$1`, of the family it serves, and the `places` of `$2` addresses
/// and ranges after the first `$3`. Those that a person blocked come first, then the newest, so
/// a feed that is full does not go by age alone.
const BLOCKED_AT_FEED: &str = r#"WITH blocked AS (
        SELECT b."_id", b."value", b."source", b."createdAt", b."expiresAt", b."securityCaseId"
        FROM "SecurityBlocklistFeed" AS f
        JOIN "SecurityBlock" AS b ON b."projectId" = f."projectId"
        WHERE f."_id" = $1
          AND b."deletedAt" IS NULL
          AND b."state" = 'Active'
          AND b."indicatorType" IN ('IpAddress', 'IpRange', 'Cidr')
          AND (b."expiresAt" IS NULL OR b."expiresAt" > now())
          AND (
              b."action" = 'Block'
              OR (b."action" = 'Challenge' AND b."challengeFallsBackToBlock" = true)
          )
          AND (
              f."family" = 'Both'
              OR (strpos(b."value", ':') > 0) = (f."family" = 'IPv6')
          )
    ), places AS (
        SELECT "value" FROM blocked
        GROUP BY "value"
        ORDER BY bool_or("source" = 'Person') DESC, max("createdAt") DESC, "value"
        LIMIT $2 OFFSET $3
    )"#;

/// What feed `feed_id` serves of the blocks in force: each address or range once, with what is
/// said of its oldest block, in the order of the addresses, so that the same blocks always make
/// the same file (`selectSecurityBlocklistFeedEntries`).
pub(crate) async fn blocklist_feed_entries(
    pool: &PgPool,
    feed_id: Uuid,
) -> Result<Vec<BlocklistFeedEntry>, sqlx::Error> {
    let sql = format!(
        r#"{BLOCKED_AT_FEED}
           SELECT blocked."value", c."caseNumberWithPrefix", blocked."expiresAt"
           FROM places
           JOIN blocked ON blocked."value" = places."value"
           LEFT JOIN "SecurityCase" AS c
               ON c."_id" = blocked."securityCaseId" AND c."deletedAt" IS NULL
           ORDER BY blocked."createdAt", blocked."_id""#
    );
    let blocks: Vec<(String, Option<String>, Option<DateTime<Utc>>)> =
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(feed_id)
            .bind(BLOCKLIST_FEED_MAX_ENTRIES)
            .bind(0_i64)
            .fetch_all(pool)
            .await?;
    let mut entries = BTreeMap::new();
    for (value, case_number, expires_at) in blocks {
        if let Some(block) = parse_address_block(&value) {
            entries
                .entry(block)
                .or_insert_with(|| entry_comment(case_number.as_deref(), expires_at));
        }
    }
    Ok(entries
        .into_iter()
        .map(|(block, comment)| BlocklistFeedEntry {
            is_ipv6: block.family == AddressFamily::V6,
            address: block.text,
            comment: Some(comment),
            active: true,
        })
        .collect())
}

/// The addresses and ranges that are blocked at feed `feed_id` and have no place in it, as it is
/// full: what [`blocklist_feed_entries`] leaves out.
pub(crate) async fn blocked_without_a_place(
    pool: &PgPool,
    feed_id: Uuid,
) -> Result<HashSet<String>, sqlx::Error> {
    let sql = format!(r#"{BLOCKED_AT_FEED} SELECT "value" FROM places"#);
    let values: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(feed_id)
        .bind(None::<i64>)
        .bind(BLOCKLIST_FEED_MAX_ENTRIES)
        .fetch_all(pool)
        .await?;
    Ok(values.into_iter().collect())
}

/// Why a block has no place in the feed called `feed`.
pub(crate) fn feed_full_reason(feed: &str) -> SecurityBlockReason {
    SecurityBlockReason::with_values(FEED_FULL, [("feed", feed)])
        .with_numbers([("entries", BLOCKLIST_FEED_MAX_ENTRIES as f64)])
}

/// `comment` on one line of printable text, as a firewall reads a line break in it as a line of
/// the list (`toSecurityBlocklistFeedComment`).
fn on_one_line(comment: &str) -> String {
    let words = comment
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty());
    let line = words.collect::<Vec<_>>().join(" ");
    line.chars().take(200).collect()
}

/// Leaves out what a range of the list already holds: an nftables set refuses overlapping
/// entries (`withoutCoveredSecurityBlocklistFeedEntries`).
fn without_covered_entries<'a>(entries: &[&'a BlocklistFeedEntry]) -> Vec<&'a BlocklistFeedEntry> {
    let mut blocks: Vec<(NetworkAddressBlock, &'a BlocklistFeedEntry)> = entries
        .iter()
        .filter_map(|entry| Some((parse_address_block(&entry.address)?, *entry)))
        .collect();
    blocks.sort_by(|(first, _), (second, _)| first.cmp(second));
    let mut kept: Vec<(NetworkAddressBlock, &'a BlocklistFeedEntry)> = Vec::new();
    for (block, entry) in blocks {
        // Two ranges are apart, or one holds the other: in order, only the last one kept can
        // hold this one.
        let is_covered = kept
            .last()
            .is_some_and(|(last, _)| contains_block(last, &block));
        if !is_covered {
            kept.push((block, entry));
        }
    }
    kept.into_iter().map(|(_, entry)| entry).collect()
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
                    if let Some(comment) = &entry.comment {
                        out.push_str(&format!("# {}\n", on_one_line(comment)));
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
#[cfg(any(test, feature = "testkit"))]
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
#[cfg(any(test, feature = "testkit"))]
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
    is_md5: bool,
    file_name: &'a str,
    auth_method: &'a str,
    secret_match: SecretMatchKind,
    served_status_code: i32,
    now: DateTime<Utc>,
}

/// Writes what the firewall holds using a compare-and-set on `servedConfirmedAt` (Node's
/// `SecurityBlocklistFeedServe.writeHeld`), so a slower concurrent fetch never overwrites a
/// newer list with an older one. `list_md5` is `None` for `.md5` companion requests, which
/// confirm the last-fetched list without changing `servedBodyMd5`. Returns `true` when the row
/// was updated.
#[allow(clippy::too_many_arguments)]
async fn write_held_feed_state(
    pool: &PgPool,
    feed_uuid: Uuid,
    project_uuid: Uuid,
    initial_confirmed_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    served_entries: &[&str],
    is_held_set_changed: bool,
    list_md5: Option<&str>,
) -> bool {
    let entry_count = i32::try_from(served_entries.len()).unwrap_or(i32::MAX);
    let mut expected = initial_confirmed_at;

    for attempt in 0..2 {
        if expected.is_some_and(|prev| prev >= now) {
            return false;
        }
        let write_set = is_held_set_changed || attempt > 0;
        let updated = sqlx::query(
            r#"UPDATE "SecurityBlocklistFeed"
               SET "servedConfirmedAt" = $2,
                   "servedValues" = CASE WHEN $3 THEN $4 ELSE "servedValues" END,
                   "servedCount" = CASE WHEN $3 THEN $5 ELSE "servedCount" END,
                   "servedBodyMd5" = COALESCE($6, "servedBodyMd5"),
                   "version" = "version" + 1,
                   "updatedAt" = NOW()
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL
                 AND "servedConfirmedAt" IS NOT DISTINCT FROM $7
                 AND ("servedConfirmedAt" IS NULL OR "servedConfirmedAt" < $2)"#,
        )
        .bind(feed_uuid)
        .bind(now)
        .bind(write_set)
        .bind(json!(served_entries))
        .bind(entry_count)
        .bind(list_md5)
        .bind(expected)
        .execute(pool)
        .await;

        match updated {
            Ok(res) if res.rows_affected() > 0 => return true,
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(
                    feed_id = %feed_uuid,
                    project_id = %project_uuid,
                    %error,
                    "SecurityBlocklistFeed: could not update held list state"
                );
                return false;
            }
        }

        let current: Option<Option<DateTime<Utc>>> = match sqlx::query_scalar(
            r#"SELECT "servedConfirmedAt"
               FROM "SecurityBlocklistFeed"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(feed_uuid)
        .fetch_optional(pool)
        .await
        {
            Ok(row) => row,
            Err(_) => return false,
        };
        let Some(Some(current_confirmed)) = current else {
            return false;
        };
        if current_confirmed >= now {
            return false;
        }
        expected = Some(current_confirmed);
    }
    false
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
            .map(|s| s.trim().chars().take(500).collect::<String>())
            .filter(|s| !s.is_empty());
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

        type PrevFeedMeta = (
            Option<DateTime<Utc>>,
            Option<String>,
            Option<serde_json::Value>,
        );
        let prev_meta: Option<PrevFeedMeta> = match sqlx::query_as(
            r#"SELECT "servedConfirmedAt", "servedBodyMd5", "servedValues"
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

        let (prev_confirmed_at, prev_md5, prev_values) = match prev_meta {
            Some((confirmed_at, md5, vals)) => {
                let held: Vec<String> = vals
                    .and_then(|v| v.as_array().cloned())
                    .unwrap_or_default()
                    .into_iter()
                    .map(|v| match v {
                        serde_json::Value::String(s) => s,
                        other => other.to_string(),
                    })
                    .collect();
                (confirmed_at, md5, held)
            }
            None => (None, None, Vec::new()),
        };

        // An `.md5` request proves the firewall holds the list only when the checksum equals the
        // checksum of the list it last fetched in full (Node's `holdsList`).
        let holds_list = !audit.is_md5 || prev_md5.as_deref() == Some(audit.list_md5);
        let same_held_values = prev_values.len() == served_entries.len()
            && prev_values
                .iter()
                .zip(served_entries.iter())
                .all(|(a, b)| a.as_str() == *b);
        let is_held_set_changed = holds_list && (prev_confirmed_at.is_none() || !same_held_values);
        let is_changed = prev_md5.as_deref() != Some(audit.list_md5);

        let wrote_held = if holds_list {
            write_held_feed_state(
                pool,
                feed_uuid,
                project_uuid,
                prev_confirmed_at,
                audit.now,
                &served_entries,
                is_held_set_changed,
                (!audit.is_md5).then_some(audit.list_md5),
            )
            .await
        } else {
            false
        };

        // Leave `usualFetchIntervalInSeconds` exclusively to the feed health job so `.md5` +
        // list pairs do not distort the median poll interval.
        if let Err(error) = sqlx::query(
            r#"UPDATE "SecurityBlocklistFeed"
               SET "lastFetchedAt" = $2,
                   "lastFetchSourceIp" = COALESCE($3, "lastFetchSourceIp"),
                   "lastFetchUserAgent" = COALESCE($4, "lastFetchUserAgent"),
                   "stoppedReadingToldAt" = NULL,
                   "version" = "version" + 1,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(feed_uuid)
        .bind(audit.now)
        .bind(&source_ip)
        .bind(&user_agent)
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

        if wrote_held && is_held_set_changed {
            let pid = project_uuid.to_string();
            let _ = queue_reconciles(
                Some(pool),
                None,
                &[pid.as_str()],
                ReconcileOptions {
                    only_due: true,
                    delay: None,
                },
            )
            .await;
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

    // The family the feed is set to serve, whatever firewall reads it, or the one the URL asks for.
    let feed_family: Option<String> =
        if let Some(q_fam) = query.get("family").filter(|s| !s.trim().is_empty()) {
            Some(q_fam.trim().to_string())
        } else if let (Some(pool), Ok(feed_uuid)) =
            (state.store.pg_pool(), Uuid::parse_str(feed_id.trim()))
        {
            sqlx::query_scalar(
                r#"SELECT "family" FROM "SecurityBlocklistFeed"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(feed_uuid)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()
        } else {
            None
        };

    // What the project blocks now, of the family the feed serves, held to everything the project
    // protects as it is served - read only now that the fetch is let in. When what would protect
    // an entry cannot be read: 503 with Retry-After, and the firewall keeps the list it has.
    let mut feed = match state.store.hold_blocklist_feed_to_protections(feed).await {
        Ok(feed) => feed,
        Err(err) => return err.into_response(),
    };
    feed.entries
        .retain(|entry| entry_matches_family(entry, feed_family.as_deref()));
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
    // confirm enforcement only when the firewall actually holds the list.
    if !is_head {
        record_blocklist_feed_fetch_audit(
            state,
            &BlocklistFetchAudit {
                feed: &feed,
                headers,
                feed_family: feed_family.as_deref(),
                list_md5: &list_md5,
                is_md5: parsed_file.is_md5,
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

/// The feed's record in a store without PostgreSQL, as tests run on, for a caller of its project
/// who may change it. Over PostgreSQL the database's service asks all of it of the caller.
async fn changeable_feed_in_store(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    feed_id: Uuid,
) -> Result<SecurityBlocklistFeedRecord, PlatformError> {
    let (principal, project_id) = assert_authenticated_project_principal(headers)?;
    assert_can_write(&principal)?;
    assert_table_permission(
        &principal,
        "SecurityBlocklistFeed",
        DatabaseRequestType::Update,
        "Changing a blocklist feed's secret takes a role that can edit blocklist feeds.",
    )?;
    state
        .store
        .get_blocklist_feed(&feed_id.to_string())
        .await?
        .filter(|feed| feed.project_id == project_id)
        .ok_or_else(|| PlatformError::NotFound("Blocklist Feed not found.".to_string()))
}

/// The database's service, hooks and all; `None` in a store without PostgreSQL.
fn feed_service(state: &PlatformDomainState) -> Option<Arc<PgService>> {
    let pool = state.store.pg_pool()?;
    Some(
        state
            .hooked_service
            .clone()
            .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state))),
    )
}

/// What Node's two routes ask before the feed's service is: somebody signed in or a key, the
/// product on, and a feed named by its id.
async fn feed_to_change(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    feed_id: &str,
) -> Result<Uuid, PlatformError> {
    assert_credentials_present(headers)?;
    state
        .assert_product_is_on(ProductKey::SecurityEvents)
        .await?;
    Uuid::parse_str(feed_id.trim())
        .map_err(|_| PlatformError::BadData("Name the feed by its ID.".to_string()))
}

/// `POST /security-blocklist-feed/:id/rotate-secret`: a new secret, answered once, for whoever
/// may change the feed - a session, a project's API key or the master API key.
pub(super) async fn blocklist_feed_rotate_secret(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(feed_id): Path<String>,
) -> Result<Response, PlatformError> {
    let feed_id = feed_to_change(&state, &headers, &feed_id).await?;
    let now = state.config.now();
    let made = if let Some(service) = feed_service(&state) {
        match rotate_blocklist_feed_secret(&service, feed_id, headers.props()?, now).await {
            Ok(made) => made,
            Err(error) => return Ok(failed(error, request_id_of(&headers))),
        }
    } else {
        let mut feed = changeable_feed_in_store(&state, &headers, feed_id).await?;
        let secret = mint_blocklist_secret();
        let expires_at = now + Duration::hours(BLOCKLIST_FEED_ROTATION_GRACE_HOURS);
        feed.previous_secret_hash = feed.secret_hash.take();
        feed.previous_secret_expires_at = feed.previous_secret_hash.as_ref().map(|_| expires_at);
        feed.secret_hash = Some(hash_blocklist_secret(
            &secret,
            &state.config.encryption_secret,
        ));
        let previous_secret_expires_at = feed.previous_secret_expires_at;
        state.store.upsert_blocklist_feed(feed).await?;
        MadeBlocklistFeedSecret {
            secret_hint: blocklist_feed_secret_hint(&secret),
            secret,
            previous_secret_expires_at,
        }
    };

    // The one answer that holds the new secret: nothing may keep it.
    Ok((
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(json!({
            "secret": made.secret,
            "secretHint": made.secret_hint,
            "previousSecretExpiresAt": made.previous_secret_expires_at.map(date_text),
        })),
    )
        .into_response())
}

/// `POST /security-blocklist-feed/:id/revoke-secret`: every secret of the feed ends now, for the
/// callers of [`blocklist_feed_rotate_secret`].
pub(super) async fn blocklist_feed_revoke_secret(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(feed_id): Path<String>,
) -> Result<Response, PlatformError> {
    let feed_id = feed_to_change(&state, &headers, &feed_id).await?;
    if let Some(service) = feed_service(&state) {
        let now = state.config.now();
        if let Err(error) =
            revoke_blocklist_feed_secret(&service, feed_id, headers.props()?, now).await
        {
            return Ok(failed(error, request_id_of(&headers)));
        }
    } else {
        let mut feed = changeable_feed_in_store(&state, &headers, feed_id).await?;
        feed.secret_hash = None;
        feed.previous_secret_hash = None;
        feed.previous_secret_expires_at = None;
        state.store.upsert_blocklist_feed(feed).await?;
    }

    Ok((
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(json!({})),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_feed_is_told_in_a_sentence_the_dashboard_translates() {
        let words =
            include_str!("../../../../../packages/App/FeatureSet/Dashboard/src/Locales/en.json");
        assert!(words.contains(&json!(FEED_FULL).to_string()));
    }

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
