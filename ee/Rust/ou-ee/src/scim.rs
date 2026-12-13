//! SCIM 2.0 (RFC 7643 / RFC 7644) provisioning for Projects & Status Pages,
//! linear-time non-backtracking filter scanner, OAuth 2.0 Client Credentials
//! dual-secret rotation (RFC 6749 §4.4), Below-Plan 402 degradation, diff-only
//! team membership sync, and cross-tenant isolation (`#13755`).

use crate::caller::{
    thrown, thrown_error, with_callers, Caller, EeAuth, Session, NOT_YOUR_PROJECTS_DATA,
};
use crate::license::{EnterpriseFeature, LicenseProvider};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64_URL;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{DatabaseRequestType, DbError, RbacEngine};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::sync::Arc;
use subtle::ConstantTimeEq;
use thiserror::Error;
use uuid::Uuid;

/// Hard length limit for SCIM `filter` query parameters (bytes).
pub const MAX_SCIM_FILTER_LENGTH: usize = 4096;

/// OAuth 2.0 SCIM access token TTL (`3600` seconds = 1 hour).
pub const SCIM_OAUTH_TOKEN_TTL_SECS: i64 = 3600;

/// RFC 7644 SCIM error schema URN.
pub const SCIM_ERROR_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:Error";

/// RFC 7644 SCIM list response schema URN.
pub const SCIM_LIST_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:ListResponse";

/// RFC 7643 SCIM User schema URN.
pub const SCIM_USER_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:User";

/// RFC 7643 SCIM Group schema URN.
pub const SCIM_GROUP_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:Group";

/// SCIM JSON MIME content type (`application/scim+json`).
pub const SCIM_CONTENT_TYPE: &str = "application/scim+json";

/// Zero-permission default team automatically managed for users pushed without groups.
pub const UNASSIGNED_TEAM_NAME: &str = "Unassigned";

/// Why every SCIM route refuses while the Enterprise license is not active
/// (`LicensedFeatureGate.SCIM_UNAVAILABLE_MESSAGE`).
pub const SCIM_UNAVAILABLE_MESSAGE: &str = "SCIM provisioning is unavailable because this OneUptime installation's Enterprise license has lapsed or does not include it. Nothing was changed. Provisioning resumes as soon as a OneUptime administrator renews the license.";

/// Errors from SCIM filter parsing.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ScimFilterError {
    /// Filter exceeds `MAX_SCIM_FILTER_LENGTH`, has invalid syntax, or uses unsupported operators.
    /// NEVER echoes raw filter text (prevents leaking emails/PII into logs or error responses).
    #[error("Invalid SCIM filter expression")]
    InvalidFilter,
}

/// One parsed `eq` predicate inside a SCIM filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScimFilterTerm {
    /// Canonical lowercase attribute path (stripped of core User/Group URN prefixes).
    pub attribute: String,
    /// Optional value-path sub-attribute (e.g. `emails[value eq "a@b.com"]` -> `Some("value")`).
    pub sub_attribute: Option<String>,
    /// Parsed JSON literal value (string, bool, or number).
    pub value: serde_json::Value,
}

/// Hand-written linear-time scanner for SCIM `filter` expressions (zero regex backtracking).
/// Supports `attrPath eq <json_val>` and `attrPath[subAttr eq <json_val>]` joined by `and`;
/// strips `urn:ietf:params:scim:schemas:core:2.0:{user,group}:` prefixes; case-insensitive
/// attributes; rejects `or`/`not`/other ops/parentheses without echoing filter text.
pub fn parse_scim_filter(raw: &str) -> Result<Vec<ScimFilterTerm>, ScimFilterError> {
    if raw.len() > MAX_SCIM_FILTER_LENGTH {
        return Err(ScimFilterError::InvalidFilter);
    }
    let bytes = raw.as_bytes();
    let mut pos = 0usize;
    let mut terms = Vec::new();

    skip_ws(bytes, &mut pos);
    if pos == bytes.len() {
        return Ok(terms);
    }

    loop {
        if bytes.get(pos) == Some(&b'(') || bytes.get(pos) == Some(&b')') {
            return Err(ScimFilterError::InvalidFilter);
        }
        let attr_raw = scan_identifier(bytes, &mut pos)?;
        let attr_lower = strip_core_urn_prefix(&attr_raw.to_ascii_lowercase());
        if attr_lower.is_empty() || attr_lower == "not" || attr_lower == "or" || attr_lower == "and"
        {
            return Err(ScimFilterError::InvalidFilter);
        }

        skip_ws(bytes, &mut pos);
        let term = if bytes.get(pos) == Some(&b'[') {
            // Value-path: attr[subAttr eq <json>]
            pos += 1;
            skip_ws(bytes, &mut pos);
            // Never empty: scan_identifier refuses an empty name.
            let sub_lower = scan_identifier(bytes, &mut pos)?.to_ascii_lowercase();
            skip_ws(bytes, &mut pos);
            expect_eq_op(bytes, &mut pos)?;
            skip_ws(bytes, &mut pos);
            let val = scan_json_scalar(raw, &mut pos)?;
            skip_ws(bytes, &mut pos);
            if bytes.get(pos) != Some(&b']') {
                return Err(ScimFilterError::InvalidFilter);
            }
            pos += 1;
            ScimFilterTerm {
                attribute: attr_lower,
                sub_attribute: Some(sub_lower),
                value: val,
            }
        } else {
            expect_eq_op(bytes, &mut pos)?;
            skip_ws(bytes, &mut pos);
            let val = scan_json_scalar(raw, &mut pos)?;
            ScimFilterTerm {
                attribute: attr_lower,
                sub_attribute: None,
                value: val,
            }
        };
        terms.push(term);

        skip_ws(bytes, &mut pos);
        if pos == bytes.len() {
            break;
        }
        let conj = scan_word(bytes, &mut pos)?;
        if !conj.eq_ignore_ascii_case("and") {
            return Err(ScimFilterError::InvalidFilter);
        }
        skip_ws(bytes, &mut pos);
        if pos == bytes.len() {
            return Err(ScimFilterError::InvalidFilter);
        }
    }

    Ok(terms)
}

fn strip_core_urn_prefix(attr_lower: &str) -> String {
    for prefix in [
        "urn:ietf:params:scim:schemas:core:2.0:user:",
        "urn:ietf:params:scim:schemas:core:2.0:group:",
    ] {
        if let Some(rest) = attr_lower.strip_prefix(prefix) {
            return rest.to_string();
        }
    }
    attr_lower.to_string()
}

fn skip_ws(bytes: &[u8], pos: &mut usize) {
    while *pos < bytes.len() && bytes[*pos].is_ascii_whitespace() {
        *pos += 1;
    }
}

fn scan_identifier(bytes: &[u8], pos: &mut usize) -> Result<String, ScimFilterError> {
    let start = *pos;
    while *pos < bytes.len() {
        let b = bytes[*pos];
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':') {
            *pos += 1;
        } else {
            break;
        }
    }
    if *pos == start {
        return Err(ScimFilterError::InvalidFilter);
    }
    std::str::from_utf8(&bytes[start..*pos])
        .map(ToString::to_string)
        .map_err(|_| ScimFilterError::InvalidFilter)
}

fn scan_word(bytes: &[u8], pos: &mut usize) -> Result<String, ScimFilterError> {
    let start = *pos;
    while *pos < bytes.len() && bytes[*pos].is_ascii_alphabetic() {
        *pos += 1;
    }
    if *pos == start {
        return Err(ScimFilterError::InvalidFilter);
    }
    std::str::from_utf8(&bytes[start..*pos])
        .map(ToString::to_string)
        .map_err(|_| ScimFilterError::InvalidFilter)
}

fn expect_eq_op(bytes: &[u8], pos: &mut usize) -> Result<(), ScimFilterError> {
    let op = scan_word(bytes, pos)?;
    if !op.eq_ignore_ascii_case("eq") {
        return Err(ScimFilterError::InvalidFilter);
    }
    Ok(())
}

fn scan_json_scalar(raw: &str, pos: &mut usize) -> Result<serde_json::Value, ScimFilterError> {
    let bytes = raw.as_bytes();
    if *pos >= bytes.len() {
        return Err(ScimFilterError::InvalidFilter);
    }
    if bytes[*pos] == b'"' {
        let start = *pos;
        *pos += 1;
        let mut escaped = false;
        while *pos < bytes.len() {
            let b = bytes[*pos];
            *pos += 1;
            if escaped {
                escaped = false;
                continue;
            }
            if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                // Both ends are ASCII quotes, so the slice is whole characters.
                return serde_json::from_str(&raw[start..*pos])
                    .map_err(|_| ScimFilterError::InvalidFilter);
            }
        }
        return Err(ScimFilterError::InvalidFilter);
    }
    let start = *pos;
    while *pos < bytes.len()
        && !bytes[*pos].is_ascii_whitespace()
        && bytes[*pos] != b']'
        && bytes[*pos] != b')'
    {
        *pos += 1;
    }
    // It starts after ASCII and ends at ASCII or the end: whole characters.
    match &raw[start..*pos] {
        "true" => Ok(serde_json::Value::Bool(true)),
        "false" => Ok(serde_json::Value::Bool(false)),
        token => token
            .parse::<i64>()
            .map(|n| serde_json::Value::Number(n.into()))
            .map_err(|_| ScimFilterError::InvalidFilter),
    }
}

// ============================================================================
// Below-Plan Degradation (Cloud Scale Plan — 402 while allowing deprovisioning!)
// ============================================================================

/// Outcome of evaluating a SCIM request against Cloud `below_plan` degradation rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BelowPlanDecision {
    /// Request permitted as-is.
    Allow,
    /// Request permitted with profile/name edits stripped to deprovisioning-only ops.
    AllowDeprovisionOnly(serde_json::Value),
    /// Provisioning/write refused with `402 Payment Required` SCIM error.
    Reject402,
}

/// Evaluates `SCIMBelowPlan.ts` rules:
/// When `below_plan == true`, refuses provisioning/writes with `402` while allowing:
/// - ALL `GET` lookups,
/// - ALL `DELETE` user/group requests,
/// - Deactivating `PUT`/`PATCH` on Users (`active == false`), stripping profile edits,
/// - Member-removing `PATCH` on Groups (`op == "remove"` on `members`),
/// - DELETE-only `Bulk` operations.
pub fn evaluate_below_plan_scim(
    below_plan: bool,
    method: &Method,
    resource_kind: &str,
    body: Option<&serde_json::Value>,
) -> BelowPlanDecision {
    if !below_plan || *method == Method::GET || *method == Method::DELETE {
        return BelowPlanDecision::Allow;
    }
    let Some(payload) = body else {
        return BelowPlanDecision::Reject402;
    };

    match resource_kind {
        "Users" if *method == Method::PUT => {
            if requested_user_active(payload, true) == Some(false) {
                BelowPlanDecision::AllowDeprovisionOnly(serde_json::json!({ "active": false }))
            } else {
                BelowPlanDecision::Reject402
            }
        }
        "Users" if *method == Method::PATCH => {
            if requested_user_active(payload, false) == Some(false) {
                BelowPlanDecision::AllowDeprovisionOnly(serde_json::json!({
                    "Operations": [{ "op": "replace", "path": "active", "value": false }]
                }))
            } else {
                BelowPlanDecision::Reject402
            }
        }
        "Groups" if *method == Method::PATCH => {
            let ops = payload
                .get("Operations")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let removal_ops: Vec<serde_json::Value> = ops
                .into_iter()
                .filter(|op| {
                    let is_remove = op
                        .get("op")
                        .and_then(|v| v.as_str())
                        .is_some_and(|s| s.eq_ignore_ascii_case("remove"));
                    let on_members = op
                        .get("path")
                        .and_then(|v| v.as_str())
                        .is_some_and(|p| p.to_ascii_lowercase().starts_with("members"));
                    is_remove && on_members
                })
                .collect();
            if removal_ops.is_empty() {
                BelowPlanDecision::Reject402
            } else {
                BelowPlanDecision::AllowDeprovisionOnly(serde_json::json!({
                    "Operations": removal_ops
                }))
            }
        }
        "Bulk" if *method == Method::POST => {
            let ops = payload
                .get("Operations")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            if !ops.is_empty()
                && ops.iter().all(|op| {
                    op.get("method")
                        .and_then(|v| v.as_str())
                        .is_some_and(|m| m.eq_ignore_ascii_case("DELETE"))
                })
            {
                BelowPlanDecision::Allow
            } else {
                BelowPlanDecision::Reject402
            }
        }
        _ => BelowPlanDecision::Reject402,
    }
}

/// What a user's `PUT` (`is_put`) or `PATCH` body says of `active`, read as
/// Node reads it (`readScimUserResource`, `applyScimUserPatch`,
/// `readScimActive`), or `None` when it says nothing of it:
/// - `true` and `false`, or those words in any case and spacing; nothing else;
/// - attribute names and paths in any case, with or without the User schema's URN;
/// - a PATCH's operations in order, the last that says anything winning: an
///   `add` or `replace` of the `active` path, or a path-less one of attributes
///   (`{"op": "Replace", "value": {"active": false}}`, how Microsoft Entra ID
///   deprovisions); a `remove` never says anything, nor does a value sent for
///   another attribute;
/// - a PATCH with no `Operations`, like a PUT, replaces its attributes.
fn requested_user_active(body: &serde_json::Value, is_put: bool) -> Option<bool> {
    match body.get("Operations").and_then(|v| v.as_array()) {
        Some(operations) if !is_put => operations.iter().filter_map(operation_active).next_back(),
        _ => attributes_active(body),
    }
}

/// What one PATCH operation says of `active`.
fn operation_active(operation: &serde_json::Value) -> Option<bool> {
    let op = operation.get("op")?.as_str()?.to_ascii_lowercase();
    if op != "add" && op != "replace" {
        return None;
    }
    let value = operation.get("value").unwrap_or(&serde_json::Value::Null);
    match operation.get("path") {
        None | Some(serde_json::Value::Null) => attributes_active(value),
        Some(serde_json::Value::String(path)) if path.is_empty() => attributes_active(value),
        Some(serde_json::Value::String(path)) if is_active_path(path) => read_scim_active(value),
        Some(_) => None,
    }
}

/// What an object of attributes says of `active`, the last such key winning.
fn attributes_active(attributes: &serde_json::Value) -> Option<bool> {
    attributes
        .as_object()?
        .iter()
        .filter(|(key, _)| is_active_path(key))
        .filter_map(|(_, value)| read_scim_active(value))
        .next_back()
}

/// Whether a PATCH path or an attribute name is `active` (Node's `applyPath`
/// reads no path over 256 characters).
fn is_active_path(path: &str) -> bool {
    if path.len() > 256 {
        return false;
    }
    let lower = path.trim().to_ascii_lowercase();
    lower
        .strip_prefix("urn:ietf:params:scim:schemas:core:2.0:user:")
        .unwrap_or(&lower)
        == "active"
}

/// `readScimActive`: `true` and `false`, or those words in any case and spacing.
fn read_scim_active(value: &serde_json::Value) -> Option<bool> {
    match value {
        serde_json::Value::Bool(active) => Some(*active),
        serde_json::Value::String(text) => match text.trim().to_ascii_lowercase().as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

// ============================================================================
// Diff-Only Group Membership Sync & Auto-Managed "Unassigned" Team
// ============================================================================

/// Exact minimal membership delta produced by `compute_group_member_diff`.
/// NEVER wipes and re-adds unchanged members (preserving on-call & incident bindings).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupMemberDiff {
    /// Member IDs to remove.
    pub to_remove: Vec<String>,
    /// Member IDs unchanged (untouched in DB).
    pub to_keep: Vec<String>,
    /// New member IDs to add (filtered strictly to `allowed_tenant_users`).
    pub to_add: Vec<String>,
}

/// Computes an exact membership diff with cross-tenant isolation:
/// any desired member UUID not present in `allowed_tenant_users` is silently skipped
/// (identical to nonexistent UUIDs — zero cross-tenant leakage).
pub fn compute_group_member_diff(
    current_members: &BTreeSet<String>,
    desired_members: &[String],
    allowed_tenant_users: &BTreeSet<String>,
) -> GroupMemberDiff {
    let desired_valid: BTreeSet<String> = desired_members
        .iter()
        .filter(|id| allowed_tenant_users.contains(*id))
        .cloned()
        .collect();
    let to_remove = current_members
        .difference(&desired_valid)
        .cloned()
        .collect();
    let to_keep = current_members
        .intersection(&desired_valid)
        .cloned()
        .collect();
    let to_add = desired_valid.difference(current_members).cloned().collect();
    GroupMemberDiff {
        to_remove,
        to_keep,
        to_add,
    }
}

/// Computes whether a user belongs in the auto-managed `"Unassigned"` zero-permission team:
/// `true` iff the user belongs to zero real (non-`"Unassigned"`) groups.
pub fn should_be_in_unassigned_team(real_group_ids: &BTreeSet<String>) -> bool {
    real_group_ids.is_empty()
}

// ============================================================================
// OAuth 2.0 Client Credentials Dual-Secret Rotation & Signed Access Tokens
// ============================================================================

/// Stored SCIM connection credentials with dual-secret rotation support (Entra ID zero-downtime).
#[derive(Debug, Clone)]
pub struct ScimConnectionConfig {
    /// SCIM connection UUID.
    pub id: Uuid,
    /// Owning project ID. A status page's connection names its status page's
    /// project, as Node's `StatusPageSCIM.projectId` does: only that project's
    /// callers may change the connection's client secrets.
    pub scope_id: String,
    /// Whether this connection is currently below SaaS `Scale` plan.
    pub below_plan: bool,
    /// Hashed legacy bearer token (`SHA-256 hex`).
    pub bearer_token_hash: Option<String>,
    /// OAuth 2.0 client ID.
    pub oauth_client_id: Option<String>,
    /// Current hashed OAuth client secret (`SHA-256 hex`).
    pub oauth_client_secret_hash: Option<String>,
    /// Previous hashed OAuth client secret kept during rotation window (`DELETE .../previous` revokes immediately).
    pub oauth_previous_client_secret_hash: Option<String>,
}

impl ScimConnectionConfig {
    /// Computes the canonical SHA-256 hex hash of a presented secret.
    pub fn hash_secret(raw: &str) -> String {
        hex::encode(Sha256::digest(raw.as_bytes()))
    }

    /// Rejects raw presented stored hashes and verifies `presented` against stored bearer hash.
    pub fn verify_bearer_token(&self, presented: &str) -> bool {
        let Some(ref stored_hash) = self.bearer_token_hash else {
            return false;
        };
        // Reject if caller presents the raw stored hex hash itself!
        if presented.len() == stored_hash.len()
            && bool::from(presented.as_bytes().ct_eq(stored_hash.as_bytes()))
        {
            return false;
        }
        let candidate = Self::hash_secret(presented);
        bool::from(candidate.as_bytes().ct_eq(stored_hash.as_bytes()))
    }

    /// Verifies an OAuth client secret against current OR previous secret hash, returning the
    /// matched secret fingerprint (bound into issued 1h access tokens for instant revocation).
    pub fn verify_oauth_client_secret(&self, presented: &str) -> Option<String> {
        let candidate = Self::hash_secret(presented);
        if let Some(ref curr) = self.oauth_client_secret_hash {
            if bool::from(candidate.as_bytes().ct_eq(curr.as_bytes())) {
                return Some(curr[..16].to_string());
            }
        }
        if let Some(ref prev) = self.oauth_previous_client_secret_hash {
            if bool::from(candidate.as_bytes().ct_eq(prev.as_bytes())) {
                return Some(prev[..16].to_string());
            }
        }
        None
    }

    /// Rotates current OAuth secret -> previous and stores new secret hash.
    pub fn rotate_oauth_secret(&mut self, new_plain_secret: &str) {
        self.oauth_previous_client_secret_hash = self.oauth_client_secret_hash.take();
        self.oauth_client_secret_hash = Some(Self::hash_secret(new_plain_secret));
    }

    /// Immediately revokes the previous OAuth secret (invalidating tokens bound to its fingerprint).
    pub fn clear_previous_oauth_secret(&mut self) {
        self.oauth_previous_client_secret_hash = None;
    }

    /// Returns `true` iff `fingerprint` still matches either live current or previous secret hash.
    pub fn is_fingerprint_live(&self, fingerprint: &str) -> bool {
        let matches_curr = self.oauth_client_secret_hash.as_deref().is_some_and(|h| {
            h.len() >= 16 && bool::from(h.as_bytes()[..16].ct_eq(fingerprint.as_bytes()))
        });
        let matches_prev = self
            .oauth_previous_client_secret_hash
            .as_deref()
            .is_some_and(|h| {
                h.len() >= 16 && bool::from(h.as_bytes()[..16].ct_eq(fingerprint.as_bytes()))
            });
        matches_curr || matches_prev
    }
}

/// The key SCIM access tokens are signed and checked with: HMAC-SHA256, which
/// takes a key of any length.
fn access_token_key(signing_key: &[u8]) -> aws_lc_rs::hmac::Key {
    aws_lc_rs::hmac::Key::new(aws_lc_rs::hmac::HMAC_SHA256, signing_key)
}

/// Issues a 1-hour HMAC-SHA256 signed OAuth access token bound to `scim_id` and live secret `fingerprint`.
pub fn issue_scim_oauth_access_token(
    signing_key: &[u8],
    scim_id: Uuid,
    fingerprint: &str,
    now_unix: i64,
) -> String {
    let payload = serde_json::json!({
        "sub": scim_id.to_string(),
        "fp": fingerprint,
        "exp": now_unix + SCIM_OAUTH_TOKEN_TTL_SECS
    });
    let payload_b64 = BASE64_URL.encode(payload.to_string());
    let signature = aws_lc_rs::hmac::sign(&access_token_key(signing_key), payload_b64.as_bytes());
    format!(
        "ou_scim.{payload_b64}.{}",
        BASE64_URL.encode(signature.as_ref())
    )
}

/// The secret fingerprint of an access token `signing_key` signed for
/// connection `scim_id` that has not expired, or `None` when `token` is no such
/// token (Node's `readScimAccessToken`).
fn read_scim_access_token(
    signing_key: &[u8],
    token: &str,
    scim_id: Uuid,
    now_unix: i64,
) -> Option<String> {
    let (payload_b64, sig_b64) = token.strip_prefix("ou_scim.")?.split_once('.')?;
    let signature = BASE64_URL.decode(sig_b64).ok()?;
    // Compares the signatures in constant time.
    aws_lc_rs::hmac::verify(
        &access_token_key(signing_key),
        payload_b64.as_bytes(),
        &signature,
    )
    .ok()?;
    let claims: serde_json::Value =
        serde_json::from_slice(&BASE64_URL.decode(payload_b64).ok()?).ok()?;
    let for_connection = claims["sub"].as_str() == Some(scim_id.to_string().as_str());
    let unexpired = claims["exp"].as_i64().is_some_and(|exp| now_unix < exp);
    let fingerprint = claims["fp"]
        .as_str()
        .filter(|_| for_connection && unexpired)?;
    Some(fingerprint.to_string())
}

/// Verifies a signed SCIM OAuth access token against `signing_key`, `conn` live secret hashes, and expiry.
pub fn verify_scim_oauth_access_token(
    signing_key: &[u8],
    token: &str,
    conn: &ScimConnectionConfig,
    now_unix: i64,
) -> bool {
    read_scim_access_token(signing_key, token, conn.id, now_unix)
        .is_some_and(|fingerprint| conn.is_fingerprint_live(&fingerprint))
}

// ============================================================================
// SCIM 2.0 In-Memory Runtime State & Per-Route Axum Routers
// ============================================================================

/// Stored SCIM user record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScimUserRecord {
    /// User UUID.
    pub id: String,
    /// Primary username / email.
    pub user_name: String,
    /// Display name.
    pub display_name: String,
    /// Active flag.
    pub active: bool,
    /// Assigned real group IDs (empty -> member of auto-managed `"Unassigned"` team).
    pub groups: BTreeSet<String>,
}

/// Stored SCIM group record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScimGroupRecord {
    /// Group UUID.
    pub id: String,
    /// Team display name.
    pub display_name: String,
    /// Member user IDs.
    pub members: BTreeSet<String>,
}

/// Shared SCIM 2.0 state supporting Project SCIM, StatusPage SCIM, OAuth tokens, and secret rotation.
pub struct ScimApiState {
    /// Enterprise license provider checked FIRST on every SCIM route (`LicensedFeatureGate.forScim`).
    pub license: Arc<LicenseProvider>,
    /// HMAC signing key for 1h SCIM OAuth access tokens.
    pub oauth_signing_key: Vec<u8>,
    /// Project SCIM connections (`uuid -> config`).
    pub project_connections: RwLock<HashMap<Uuid, ScimConnectionConfig>>,
    /// StatusPage SCIM connections (`uuid -> config`).
    pub status_page_connections: RwLock<HashMap<Uuid, ScimConnectionConfig>>,
    /// Users per SCIM connection (`scim_id -> (user_id -> user)`).
    pub users: RwLock<HashMap<Uuid, BTreeMap<String, ScimUserRecord>>>,
    /// Groups per SCIM connection (`scim_id -> (group_id -> group)`).
    pub groups: RwLock<HashMap<Uuid, BTreeMap<String, ScimGroupRecord>>>,
}

impl fmt::Debug for ScimApiState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScimApiState")
            .field(
                "project_connections",
                &self.project_connections.read().len(),
            )
            .field(
                "status_page_connections",
                &self.status_page_connections.read().len(),
            )
            .finish()
    }
}

/// Formats an RFC 7644 SCIM error response with `application/scim+json`.
pub fn scim_error_response(status: StatusCode, scim_type: Option<&str>, detail: &str) -> Response {
    let mut body = serde_json::json!({
        "schemas": [SCIM_ERROR_SCHEMA],
        "status": status.as_u16().to_string(),
        "detail": detail,
    });
    if let Some(st) = scim_type {
        body["scimType"] = serde_json::Value::String(st.to_string());
    }
    (
        status,
        [(header::CONTENT_TYPE, SCIM_CONTENT_TYPE)],
        Json(body),
    )
        .into_response()
}

fn scim_json_response(status: StatusCode, body: serde_json::Value) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, SCIM_CONTENT_TYPE)],
        Json(body),
    )
        .into_response()
}

/// Builds the SCIM `/identity` router (Project SCIM, StatusPage SCIM, OAuth token endpoint).
/// Every route enforces `LicensedFeatureGate` FIRST -> `SCIMAuth` -> `SCIMBelowPlan` inline (zero blanket `.layer`).
pub fn build_scim_identity_router(state: Arc<ScimApiState>) -> Router {
    Router::new()
        .route("/scim/oauth/token", post(scim_oauth_token_handler))
        // Project SCIM
        .route(
            "/scim/v2/{scim_id}/ServiceProviderConfig",
            get(project_scim_spc),
        )
        .route("/scim/v2/{scim_id}/Schemas", get(project_scim_schemas))
        .route(
            "/scim/v2/{scim_id}/ResourceTypes",
            get(project_scim_resource_types),
        )
        .route("/scim/v2/{scim_id}/Bulk", post(project_scim_bulk))
        .route(
            "/scim/v2/{scim_id}/Users",
            get(project_scim_list_users).post(project_scim_create_user),
        )
        .route(
            "/scim/v2/{scim_id}/Users/{user_id}",
            get(project_scim_get_user)
                .put(project_scim_put_user)
                .patch(project_scim_patch_user)
                .delete(project_scim_delete_user),
        )
        .route(
            "/scim/v2/{scim_id}/Groups",
            get(project_scim_list_groups).post(project_scim_create_group),
        )
        .route(
            "/scim/v2/{scim_id}/Groups/{group_id}",
            get(project_scim_get_group)
                .patch(project_scim_patch_group)
                .delete(project_scim_delete_group),
        )
        // StatusPage SCIM
        .route(
            "/status-page-scim/v2/{scim_id}/ServiceProviderConfig",
            get(status_page_scim_spc),
        )
        .route(
            "/status-page-scim/v2/{scim_id}/Users",
            get(status_page_scim_list_users).post(status_page_scim_create_user),
        )
        .route(
            "/status-page-scim/v2/{scim_id}/Users/{user_id}",
            delete(status_page_scim_delete_user),
        )
        .with_state(state)
}

/// Builds the SCIM secret-rotation `/api` router (project-scoped RBAC per route).
pub fn build_scim_api_router(state: Arc<ScimApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route(
            "/project-scim/{id}/oauth-client-secret",
            post(rotate_project_scim_secret),
        )
        .route(
            "/project-scim/{id}/oauth-client-secret/previous",
            delete(revoke_previous_project_scim_secret),
        )
        .route(
            "/status-page-scim/{id}/oauth-client-secret",
            post(rotate_status_page_scim_secret),
        )
        .route(
            "/status-page-scim/{id}/oauth-client-secret/previous",
            delete(revoke_previous_status_page_scim_secret),
        )
        .with_state(state);
    with_callers(router, auth)
}

/// `LicensedFeatureGate.forScim`: every SCIM route, the token route included,
/// refuses while the Enterprise license is not active, before anything else of
/// the request is read.
async fn scim_license_gate(state: &ScimApiState, now: DateTime<Utc>) -> Result<(), Response> {
    if state
        .license
        .is_feature_active(EnterpriseFeature::Scim, now)
        .await
    {
        return Ok(());
    }
    // Node sends this body as `application/json`; it goes out as
    // `application/scim+json` here, as every other SCIM answer does
    // (RFC 7644 §8.1).
    Err(scim_error_response(
        StatusCode::FORBIDDEN,
        None,
        SCIM_UNAVAILABLE_MESSAGE,
    ))
}

async fn gate_and_auth_scim(
    state: &ScimApiState,
    scim_id_raw: &str,
    headers: &HeaderMap,
    is_status_page: bool,
) -> Result<ScimConnectionConfig, Response> {
    // 1. LicensedFeatureGate.forScim FIRST (before UUID parse or auth!)
    let now = Utc::now();
    scim_license_gate(state, now).await?;

    // 2. `SCIMAuthorization.ts`: `Bearer ` credentials, then the connection
    //    at that id that takes them, as an access token or its bearer token.
    let Some(bearer) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|bearer| !bearer.is_empty())
    else {
        return Err(scim_unauthorized(BEARER_REQUIRED));
    };
    let connections = if is_status_page {
        &state.status_page_connections
    } else {
        &state.project_connections
    };
    let conn = Uuid::parse_str(scim_id_raw)
        .ok()
        .and_then(|scim_id| connections.read().get(&scim_id).cloned())
        .ok_or_else(|| scim_unauthorized(NO_CONNECTION_TAKES_THEM))?;
    match read_scim_access_token(&state.oauth_signing_key, bearer, conn.id, now.timestamp()) {
        Some(fingerprint) if conn.is_fingerprint_live(&fingerprint) => Ok(conn),
        Some(_) => Err(scim_unauthorized(ACCESS_TOKEN_SECRET_ENDED)),
        None if conn.verify_bearer_token(bearer) => Ok(conn),
        None => Err(scim_unauthorized(NO_CONNECTION_TAKES_THEM)),
    }
}

/// Why a SCIM request without `Bearer ` credentials is refused.
const BEARER_REQUIRED: &str = "Bearer token is required for SCIM authentication";

/// Why a SCIM request is refused whose credentials no connection at that id
/// takes: a malformed id, a missing connection and wrong credentials alike.
const NO_CONNECTION_TAKES_THEM: &str = "Invalid bearer token or SCIM configuration not found";

/// Why an access token is refused once its client secret is gone.
const ACCESS_TOKEN_SECRET_ENDED: &str = "The client secret this access token was issued with has expired, or is no longer one of the connection's secrets. Request a new access token with a current client secret.";

/// A SCIM `401` (`sendScimError`), naming the scheme to authenticate with.
fn scim_unauthorized(detail: &str) -> Response {
    let mut response = scim_error_response(StatusCode::UNAUTHORIZED, None, detail);
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Bearer realm=\"OneUptime SCIM\""),
    );
    response
}

async fn scim_oauth_token_handler(
    State(state): State<Arc<ScimApiState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if let Err(refusal) = scim_license_gate(&state, Utc::now()).await {
        return refusal;
    }
    let params: HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect();
    token_response(grant_scim_access_token(&state, &headers, &params))
}

/// Why a token request is refused (RFC 6749 §5.2), as Node's `TokenRequestError`.
#[derive(Debug)]
struct TokenRefusal {
    error: &'static str,
    description: &'static str,
}

/// One description for every client that is not one: it tells a guesser nothing.
const INVALID_CLIENT: TokenRefusal = TokenRefusal {
    error: "invalid_client",
    description: "The client ID is not a SCIM connection's, or the client secret is not one of its secrets, or that secret has expired.",
};

/// Issues an access token to the client a token request authenticates, or says
/// why not and whether the client used HTTP Basic (`SCIMOAuthToken.ts`).
fn grant_scim_access_token(
    state: &ScimApiState,
    headers: &HeaderMap,
    params: &HashMap<String, String>,
) -> Result<String, (TokenRefusal, bool)> {
    let refused = |error, description| Err((TokenRefusal { error, description }, false));
    match params.get("grant_type").map(String::as_str) {
        None | Some("") => {
            return refused(
                "invalid_request",
                "grant_type is required: client_credentials.",
            )
        }
        Some("client_credentials") => {}
        Some(_) => {
            return refused(
                "unsupported_grant_type",
                "SCIM connections take the client_credentials grant only.",
            )
        }
    }
    let (client_id, client_secret, via_basic) =
        token_client_credentials(headers, params).map_err(|refusal| (refusal, false))?;
    let projects = state.project_connections.read();
    let status_pages = state.status_page_connections.read();
    let connection = projects
        .values()
        .chain(status_pages.values())
        .find(|c| c.oauth_client_id.as_deref() == Some(client_id.as_str()));
    let Some((scim_id, fingerprint)) =
        connection.and_then(|c| Some((c.id, c.verify_oauth_client_secret(&client_secret)?)))
    else {
        return Err((INVALID_CLIENT, via_basic));
    };
    Ok(issue_scim_oauth_access_token(
        &state.oauth_signing_key,
        scim_id,
        &fingerprint,
        Utc::now().timestamp(),
    ))
}

/// The client's credentials, and whether they came by HTTP Basic, read as
/// Node's `getClientCredentials` reads them. An `Authorization` header whose
/// scheme is `basic`, in any case, carries them, base64 read as Node reads it,
/// each half form-decoded (RFC 6749 §2.3.1); the body may name the same
/// `client_id` again but send no `client_secret`. Without one, the body carries
/// both.
fn token_client_credentials(
    headers: &HeaderMap,
    params: &HashMap<String, String>,
) -> Result<(String, String, bool), TokenRefusal> {
    let body_client_id = params.get("client_id");
    let body_client_secret = params.get("client_secret");
    let basic = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_at_checked(6))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("basic "));
    let Some((_, encoded)) = basic else {
        return match (body_client_id, body_client_secret) {
            (Some(client_id), Some(client_secret)) => {
                Ok((client_id.clone(), client_secret.clone(), false))
            }
            _ => Err(TokenRefusal {
                error: "invalid_client",
                description: "Authenticate the client: HTTP Basic with the client ID and secret, or client_id and client_secret in the body.",
            }),
        };
    };
    if body_client_secret.is_some() {
        return Err(TokenRefusal {
            error: "invalid_request",
            description: "Authenticate the client with HTTP Basic or with client_id and client_secret in the body, not both.",
        });
    }
    let decoded = String::from_utf8_lossy(&node_base64_decode(encoded)).into_owned();
    let (client_id, client_secret) = decoded
        .split_once(':')
        .and_then(|(id, secret)| Some((form_decode(id)?, form_decode(secret)?)))
        .ok_or(INVALID_CLIENT)?;
    if body_client_id.is_some_and(|id| *id != client_id) {
        return Err(TokenRefusal {
            error: "invalid_request",
            description: "The client_id in the body is not the one HTTP Basic names.",
        });
    }
    Ok((client_id, client_secret, true))
}

/// `Buffer.from(text, "base64")`: Node reads both base64 alphabets, skips every
/// other character, stops at the first `=` and drops the bits left over.
fn node_base64_decode(text: &str) -> Vec<u8> {
    let mut decoded = Vec::with_capacity(text.len() * 3 / 4);
    let (mut bits, mut held) = (0u32, 0u32);
    for c in text.bytes().take_while(|&c| c != b'=') {
        let sextet = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => continue,
        };
        bits = (bits << 6 | u32::from(sextet)) & 0xFFFF;
        held += 6;
        if held >= 8 {
            held -= 8;
            decoded.push((bits >> held).to_le_bytes()[0]);
        }
    }
    decoded
}

/// `decodeURIComponent(value.replace(/\+/g, " "))`, or `None` where it throws:
/// a `%` not followed by two hex digits, or bytes that are not UTF-8.
fn form_decode(value: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(value.len());
    let mut rest = value.as_bytes();
    while let Some((&c, tail)) = rest.split_first() {
        rest = tail;
        match c {
            b'+' => bytes.push(b' '),
            b'%' => {
                let (hex, tail) = rest.split_at_checked(2)?;
                let hex = std::str::from_utf8(hex)
                    .ok()
                    .filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))?;
                bytes.push(u8::from_str_radix(hex, 16).ok()?);
                rest = tail;
            }
            _ => bytes.push(c),
        }
    }
    String::from_utf8(bytes).ok()
}

/// A token response (RFC 6749 §5.1, §5.2), never cached: the token, or the
/// refusal's error and why, `invalid_client` as a `401` that names the Basic
/// scheme to a client that authenticated with it.
fn token_response(result: Result<String, (TokenRefusal, bool)>) -> Response {
    let (status, body, basic_challenge) = match result {
        Ok(token) => (
            StatusCode::OK,
            serde_json::json!({
                "access_token": token,
                "token_type": "Bearer",
                "expires_in": SCIM_OAUTH_TOKEN_TTL_SECS
            }),
            false,
        ),
        Err((refusal, via_basic)) => {
            let status = if refusal.error == INVALID_CLIENT.error {
                StatusCode::UNAUTHORIZED
            } else {
                StatusCode::BAD_REQUEST
            };
            (
                status,
                serde_json::json!({
                    "error": refusal.error,
                    "error_description": refusal.description
                }),
                via_basic && status == StatusCode::UNAUTHORIZED,
            )
        }
    };
    let mut response = (status, Json(body)).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    if basic_challenge {
        headers.insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Basic realm=\"OneUptime SCIM\""),
        );
    }
    response
}

async fn project_scim_spc(
    State(state): State<Arc<ScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = gate_and_auth_scim(&state, &scim_id, &headers, false).await {
        return resp;
    }
    scim_json_response(
        StatusCode::OK,
        serde_json::json!({
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ServiceProviderConfig"],
            "patch": { "supported": true },
            "bulk": { "supported": true, "maxOperations": 100, "maxPayloadSize": 1048576 },
            "filter": { "supported": true, "maxResults": 200 }
        }),
    )
}

async fn status_page_scim_spc(
    State(state): State<Arc<ScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = gate_and_auth_scim(&state, &scim_id, &headers, true).await {
        return resp;
    }
    scim_json_response(
        StatusCode::OK,
        serde_json::json!({
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ServiceProviderConfig"],
            "patch": { "supported": true }
        }),
    )
}

async fn project_scim_schemas(
    State(state): State<Arc<ScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = gate_and_auth_scim(&state, &scim_id, &headers, false).await {
        return resp;
    }
    scim_json_response(
        StatusCode::OK,
        serde_json::json!({
            "schemas": [SCIM_LIST_SCHEMA],
            "totalResults": 2,
            "Resources": [{ "id": SCIM_USER_SCHEMA }, { "id": SCIM_GROUP_SCHEMA }]
        }),
    )
}

async fn project_scim_resource_types(
    State(state): State<Arc<ScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = gate_and_auth_scim(&state, &scim_id, &headers, false).await {
        return resp;
    }
    scim_json_response(
        StatusCode::OK,
        serde_json::json!({
            "schemas": [SCIM_LIST_SCHEMA],
            "totalResults": 2,
            "Resources": [{ "id": "User" }, { "id": "Group" }]
        }),
    )
}

#[derive(Debug, Deserialize)]
struct ScimListQuery {
    filter: Option<String>,
}

async fn project_scim_list_users(
    State(state): State<Arc<ScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    Query(q): Query<ScimListQuery>,
    headers: HeaderMap,
) -> Response {
    list_users_inner(&state, &scim_id, q.filter.as_deref(), &headers, false).await
}

async fn status_page_scim_list_users(
    State(state): State<Arc<ScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    Query(q): Query<ScimListQuery>,
    headers: HeaderMap,
) -> Response {
    list_users_inner(&state, &scim_id, q.filter.as_deref(), &headers, true).await
}

async fn list_users_inner(
    state: &ScimApiState,
    scim_id: &str,
    filter: Option<&str>,
    headers: &HeaderMap,
    is_status_page: bool,
) -> Response {
    let conn = match gate_and_auth_scim(state, scim_id, headers, is_status_page).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    // An empty `filter=` is no filter, as in Node; one of nothing but spaces
    // parses to no equality at all, which Node refuses as an empty filter.
    let terms = match filter.filter(|f| !f.is_empty()).map(parse_scim_filter) {
        Some(Ok(t)) if !t.is_empty() => t,
        Some(_) => {
            return scim_error_response(
                StatusCode::BAD_REQUEST,
                Some("invalidFilter"),
                "Invalid SCIM filter expression",
            );
        }
        None => Vec::new(),
    };
    if let Some(detail) = unanswered_user_filter(&terms, is_status_page) {
        return scim_error_response(StatusCode::BAD_REQUEST, Some("invalidFilter"), detail);
    }
    let users_guard = state.users.read();
    let list: Vec<serde_json::Value> = users_guard
        .get(&conn.id)
        .into_iter()
        .flat_map(|m| m.values())
        .filter(|u| terms.iter().all(|t| user_meets(u, t)))
        .map(user_to_scim_json)
        .collect();
    scim_json_response(
        StatusCode::OK,
        serde_json::json!({
            "schemas": [SCIM_LIST_SCHEMA],
            "totalResults": list.len(),
            "Resources": list
        }),
    )
}

/// Why a user list refuses `terms`, or `None` when it answers them. Node
/// filters a project's users by `userName`, `externalId` and `id`
/// (`USER_FILTER_ATTRIBUTES`) and a status page's by one `userName` equality
/// (`getStatusPageUserNameFilter`). Any other filter is invalid, never "every
/// user": an identity provider looking up a user it has not created yet must
/// get none, or it goes on to update somebody else.
fn unanswered_user_filter(terms: &[ScimFilterTerm], is_status_page: bool) -> Option<&'static str> {
    let plain = |term: &ScimFilterTerm, attribute: &str| {
        term.sub_attribute.is_none() && term.attribute == attribute
    };
    if is_status_page {
        let answered = match terms {
            [] => true,
            [only] => plain(only, "username"),
            _ => false,
        };
        return (!answered).then_some(
            r#"A status page's private users are filtered by userName only, as in userName eq "someone@example.com"."#,
        );
    }
    let answered = terms
        .iter()
        .all(|t| ["username", "externalid", "id"].iter().any(|a| plain(t, a)));
    (!answered).then_some("OneUptime filters users by userName, externalId and id.")
}

/// Whether `user` meets one answered equality (`matchesUserFilter`): the text
/// compared is a string as written, or a number or boolean as JSON writes it.
/// The users kept here have no external id, so an `externalId` equality, the
/// one attribute left, matches none of them.
fn user_meets(user: &ScimUserRecord, term: &ScimFilterTerm) -> bool {
    let text = term
        .value
        .as_str()
        .map_or_else(|| term.value.to_string(), ToString::to_string)
        .to_lowercase();
    match term.attribute.as_str() {
        "username" => user.user_name.to_lowercase() == text,
        "id" => user.id.to_lowercase() == text,
        _ => false,
    }
}

async fn project_scim_create_user(
    State(state): State<Arc<ScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    create_user_inner(&state, &scim_id, &headers, body, false).await
}

async fn status_page_scim_create_user(
    State(state): State<Arc<ScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    create_user_inner(&state, &scim_id, &headers, body, true).await
}

async fn create_user_inner(
    state: &ScimApiState,
    scim_id: &str,
    headers: &HeaderMap,
    body: serde_json::Value,
    is_status_page: bool,
) -> Response {
    let conn = match gate_and_auth_scim(state, scim_id, headers, is_status_page).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    if evaluate_below_plan_scim(conn.below_plan, &Method::POST, "Users", Some(&body))
        == BelowPlanDecision::Reject402
    {
        return scim_error_response(
            StatusCode::PAYMENT_REQUIRED,
            None,
            "Upgrade your plan to provision new SCIM users",
        );
    }
    let Some(user_name) = body
        .get("userName")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return scim_error_response(
            StatusCode::BAD_REQUEST,
            Some("invalidValue"),
            "userName is required",
        );
    };
    let user = ScimUserRecord {
        id: Uuid::new_v4().to_string(),
        user_name: user_name.to_string(),
        display_name: body
            .get("displayName")
            .and_then(|v| v.as_str())
            .unwrap_or(user_name)
            .to_string(),
        active: requested_user_active(&body, true).unwrap_or(true),
        groups: BTreeSet::new(),
    };
    let out = user_to_scim_json(&user);
    state
        .users
        .write()
        .entry(conn.id)
        .or_default()
        .insert(user.id.clone(), user);
    scim_json_response(StatusCode::CREATED, out)
}

/// Node's 404 for a user the project's connection does not hold.
const PROJECT_USER_NOT_FOUND: &str = "User not found or not part of this project";

/// Node's 404 for a group the project's connection does not hold.
const PROJECT_GROUP_NOT_FOUND: &str = "Group not found or not part of this project";

async fn project_scim_get_user(
    State(state): State<Arc<ScimApiState>>,
    AxumPath((scim_id, user_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let conn = match gate_and_auth_scim(&state, &scim_id, &headers, false).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let guard = state.users.read();
    let Some(u) = guard.get(&conn.id).and_then(|m| m.get(&user_id)) else {
        return scim_error_response(StatusCode::NOT_FOUND, None, PROJECT_USER_NOT_FOUND);
    };
    scim_json_response(StatusCode::OK, user_to_scim_json(u))
}

async fn project_scim_put_user(
    State(state): State<Arc<ScimApiState>>,
    AxumPath((scim_id, user_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let conn = match gate_and_auth_scim(&state, &scim_id, &headers, false).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let effective =
        match evaluate_below_plan_scim(conn.below_plan, &Method::PUT, "Users", Some(&body)) {
            BelowPlanDecision::Allow => body,
            BelowPlanDecision::AllowDeprovisionOnly(stripped) => stripped,
            BelowPlanDecision::Reject402 => {
                return scim_error_response(
                    StatusCode::PAYMENT_REQUIRED,
                    None,
                    "Upgrade your plan to update SCIM users",
                );
            }
        };
    let mut guard = state.users.write();
    let Some(u) = guard.get_mut(&conn.id).and_then(|m| m.get_mut(&user_id)) else {
        return scim_error_response(StatusCode::NOT_FOUND, None, PROJECT_USER_NOT_FOUND);
    };
    if let Some(active) = requested_user_active(&effective, true) {
        u.active = active;
    }
    if let Some(dn) = effective.get("displayName").and_then(|v| v.as_str()) {
        u.display_name = dn.to_string();
    }
    scim_json_response(StatusCode::OK, user_to_scim_json(u))
}

async fn project_scim_patch_user(
    State(state): State<Arc<ScimApiState>>,
    AxumPath((scim_id, user_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let conn = match gate_and_auth_scim(&state, &scim_id, &headers, false).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let effective =
        match evaluate_below_plan_scim(conn.below_plan, &Method::PATCH, "Users", Some(&body)) {
            BelowPlanDecision::Allow => body,
            BelowPlanDecision::AllowDeprovisionOnly(stripped) => stripped,
            BelowPlanDecision::Reject402 => {
                return scim_error_response(
                    StatusCode::PAYMENT_REQUIRED,
                    None,
                    "Upgrade your plan to update SCIM users",
                );
            }
        };
    let mut guard = state.users.write();
    let Some(u) = guard.get_mut(&conn.id).and_then(|m| m.get_mut(&user_id)) else {
        return scim_error_response(StatusCode::NOT_FOUND, None, PROJECT_USER_NOT_FOUND);
    };
    if let Some(active) = requested_user_active(&effective, false) {
        u.active = active;
    }
    scim_json_response(StatusCode::OK, user_to_scim_json(u))
}

async fn project_scim_delete_user(
    State(state): State<Arc<ScimApiState>>,
    AxumPath((scim_id, user_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let conn = match gate_and_auth_scim(&state, &scim_id, &headers, false).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let removed = state
        .users
        .write()
        .get_mut(&conn.id)
        .and_then(|m| m.remove(&user_id));
    if removed.is_none() {
        return scim_error_response(StatusCode::NOT_FOUND, None, PROJECT_USER_NOT_FOUND);
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn status_page_scim_delete_user(
    State(state): State<Arc<ScimApiState>>,
    AxumPath((scim_id, user_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let conn = match gate_and_auth_scim(&state, &scim_id, &headers, true).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let removed = state
        .users
        .write()
        .get_mut(&conn.id)
        .and_then(|m| m.remove(&user_id));
    if removed.is_none() {
        return scim_error_response(StatusCode::NOT_FOUND, None, "User not found");
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn project_scim_list_groups(
    State(state): State<Arc<ScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let conn = match gate_and_auth_scim(&state, &scim_id, &headers, false).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let list: Vec<serde_json::Value> = state
        .groups
        .read()
        .get(&conn.id)
        .into_iter()
        .flat_map(|m| m.values())
        .map(group_to_scim_json)
        .collect();
    scim_json_response(
        StatusCode::OK,
        serde_json::json!({
            "schemas": [SCIM_LIST_SCHEMA],
            "totalResults": list.len(),
            "Resources": list
        }),
    )
}

async fn project_scim_create_group(
    State(state): State<Arc<ScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let conn = match gate_and_auth_scim(&state, &scim_id, &headers, false).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    if evaluate_below_plan_scim(conn.below_plan, &Method::POST, "Groups", Some(&body))
        == BelowPlanDecision::Reject402
    {
        return scim_error_response(
            StatusCode::PAYMENT_REQUIRED,
            None,
            "Upgrade your plan to create SCIM groups",
        );
    }
    let display_name = body
        .get("displayName")
        .and_then(|v| v.as_str())
        .unwrap_or("Group")
        .to_string();
    let allowed: BTreeSet<String> = state
        .users
        .read()
        .get(&conn.id)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    let requested: Vec<String> = body
        .get("members")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|m| {
                    m.get("value")
                        .and_then(|v| v.as_str())
                        .map(ToString::to_string)
                })
                .collect()
        })
        .unwrap_or_default();
    let diff = compute_group_member_diff(&BTreeSet::new(), &requested, &allowed);
    let group = ScimGroupRecord {
        id: Uuid::new_v4().to_string(),
        display_name,
        members: diff.to_add.into_iter().collect(),
    };
    let out = group_to_scim_json(&group);
    state
        .groups
        .write()
        .entry(conn.id)
        .or_default()
        .insert(group.id.clone(), group);
    scim_json_response(StatusCode::CREATED, out)
}

async fn project_scim_get_group(
    State(state): State<Arc<ScimApiState>>,
    AxumPath((scim_id, group_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let conn = match gate_and_auth_scim(&state, &scim_id, &headers, false).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let guard = state.groups.read();
    let Some(g) = guard.get(&conn.id).and_then(|m| m.get(&group_id)) else {
        return scim_error_response(StatusCode::NOT_FOUND, None, PROJECT_GROUP_NOT_FOUND);
    };
    scim_json_response(StatusCode::OK, group_to_scim_json(g))
}

async fn project_scim_patch_group(
    State(state): State<Arc<ScimApiState>>,
    AxumPath((scim_id, group_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let conn = match gate_and_auth_scim(&state, &scim_id, &headers, false).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let effective =
        match evaluate_below_plan_scim(conn.below_plan, &Method::PATCH, "Groups", Some(&body)) {
            BelowPlanDecision::Allow => body,
            BelowPlanDecision::AllowDeprovisionOnly(stripped) => stripped,
            BelowPlanDecision::Reject402 => {
                return scim_error_response(
                    StatusCode::PAYMENT_REQUIRED,
                    None,
                    "Upgrade your plan to modify SCIM groups",
                );
            }
        };
    let mut guard = state.groups.write();
    let Some(g) = guard.get_mut(&conn.id).and_then(|m| m.get_mut(&group_id)) else {
        return scim_error_response(StatusCode::NOT_FOUND, None, PROJECT_GROUP_NOT_FOUND);
    };
    let removed = removed_member_ids(&effective);
    g.members
        .retain(|member| !removed.contains(&member.trim().to_lowercase()));
    scim_json_response(StatusCode::OK, group_to_scim_json(g))
}

/// The members a group PATCH removes, as Node plans them
/// (`planScimGroupPatch`): a `remove` of `members` names them as values (a list
/// of members or one), and a `remove` of `members[value eq "..."]` names them
/// in its filter (`getMemberIdsFromMemberFilter`, how Okta removes a member).
/// Ids are trimmed and lower-cased, as `toComparableUserId` compares them.
fn removed_member_ids(body: &serde_json::Value) -> BTreeSet<String> {
    let mut removed = BTreeSet::new();
    let operations = body.get("Operations").and_then(|v| v.as_array());
    for operation in operations.into_iter().flatten() {
        let is_remove = operation
            .get("op")
            .and_then(|v| v.as_str())
            .is_some_and(|op| op.eq_ignore_ascii_case("remove"));
        if !is_remove {
            continue;
        }
        let path = operation
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if path.eq_ignore_ascii_case("members") {
            let value = operation.get("value").unwrap_or(&serde_json::Value::Null);
            let members = match value {
                serde_json::Value::Array(members) => members.iter().collect(),
                serde_json::Value::Object(_) => vec![value],
                _ => Vec::new(),
            };
            removed.extend(
                members
                    .into_iter()
                    .filter_map(|m| m.get("value")?.as_str())
                    .map(|id| id.trim().to_lowercase())
                    .filter(|id| !id.is_empty()),
            );
        } else if let Some(ids) = member_filter_ids(path) {
            removed.extend(ids);
        }
    }
    removed
}

/// The member ids a `members[value eq "..." or value eq "..."]` path names, or
/// `None` when it is not such a path (`getMemberIdsFromMemberFilter`).
fn member_filter_ids(path: &str) -> Option<Vec<String>> {
    let (name, rest) = path.split_at_checked("members".len())?;
    if !name.eq_ignore_ascii_case("members") {
        return None;
    }
    let mut rest = rest
        .trim_start()
        .strip_prefix('[')?
        .strip_suffix(']')?
        .trim();
    let mut ids = Vec::new();
    loop {
        let quoted = after_keyword(after_keyword(rest, "value")?, "eq")?.strip_prefix('"')?;
        let (id, tail) = quoted.split_once('"')?;
        if id.is_empty() {
            return None;
        }
        ids.push(id.trim().to_lowercase());
        let next = tail.trim_start();
        if next.is_empty() {
            return Some(ids);
        }
        if next.len() == tail.len() {
            return None;
        }
        rest = after_keyword(next, "or")?;
    }
}

/// `text` after its leading `word` (in any case) and the whitespace that must
/// follow it, or `None` when it does not start so.
fn after_keyword<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    let (head, tail) = text.split_at_checked(word.len())?;
    let rest = tail.trim_start();
    (head.eq_ignore_ascii_case(word) && rest.len() < tail.len()).then_some(rest)
}

async fn project_scim_delete_group(
    State(state): State<Arc<ScimApiState>>,
    AxumPath((scim_id, group_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let conn = match gate_and_auth_scim(&state, &scim_id, &headers, false).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let removed = state
        .groups
        .write()
        .get_mut(&conn.id)
        .and_then(|m| m.remove(&group_id));
    if removed.is_none() {
        return scim_error_response(StatusCode::NOT_FOUND, None, PROJECT_GROUP_NOT_FOUND);
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn project_scim_bulk(
    State(state): State<Arc<ScimApiState>>,
    AxumPath(scim_id): AxumPath<String>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let conn = match gate_and_auth_scim(&state, &scim_id, &headers, false).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    if evaluate_below_plan_scim(conn.below_plan, &Method::POST, "Bulk", Some(&body))
        == BelowPlanDecision::Reject402
    {
        return scim_error_response(
            StatusCode::PAYMENT_REQUIRED,
            None,
            "Upgrade your plan for non-DELETE SCIM bulk operations",
        );
    }
    scim_json_response(
        StatusCode::OK,
        serde_json::json!({
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:BulkResponse"],
            "Operations": []
        }),
    )
}

async fn rotate_project_scim_secret(
    State(state): State<Arc<ScimApiState>>,
    AxumPath(id): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Response {
    rotate_secret_inner(&state, &id, &caller, false).await
}

async fn rotate_status_page_scim_secret(
    State(state): State<Arc<ScimApiState>>,
    AxumPath(id): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Response {
    rotate_secret_inner(&state, &id, &caller, true).await
}

/// The caller's project, as `getAuthorizedConnection` asks for it before it reads
/// anything of the connection: `getUserMiddleware`, then
/// `CommonAPI.assertAuthenticatedProjectPrincipal` (a member of the project the
/// request names, or its API key).
async fn callers_project(caller: &Caller) -> Result<(Session, String), Response> {
    let session = caller.session().await?;
    let project = session
        .assert_authenticated_project_principal()?
        .to_string();
    Ok((session, project))
}

/// The connection the path names, as `getAuthorizedConnection` finds it once the
/// caller's project is known: only that project's
/// (`CommonAPI.assertResourceBelongsToProject`). A connection of another project, a
/// missing one and a malformed id are refused alike (`422`), so these routes tell
/// nobody which ids exist; being a master admin changes neither.
fn callers_connection<'a>(
    connections: &'a mut HashMap<Uuid, ScimConnectionConfig>,
    id: &str,
    project: &str,
) -> Result<&'a mut ScimConnectionConfig, Response> {
    Uuid::try_parse(id)
        .ok()
        .filter(|_| id.len() == HYPHENATED_UUID_LENGTH)
        .and_then(|uuid| connections.get_mut(&uuid))
        .filter(|conn| conn.scope_id.eq_ignore_ascii_case(project))
        .ok_or_else(|| thrown(StatusCode::UNPROCESSABLE_ENTITY, NOT_YOUR_PROJECTS_DATA))
}

/// `ObjectID.isValidUUID` takes a UUID only in its hyphenated form.
const HYPHENATED_UUID_LENGTH: usize = 36;

/// What writing `columns` to connection `id` takes of the caller: Node's route
/// writes through the connection's service with the caller's props
/// (`ProjectSCIMService.updateOneById`), which asks what any save of a connection
/// asks (`ModelPermission`): the Enterprise Edition, the plan, and the table's and
/// the columns' update permissions (a project owner for a project's connection,
/// whoever may edit the status page's single sign-on for a status page's), which a
/// master admin is spared. The connection is already known to be the caller's
/// project's, and neither table scopes its rows by labels or owners, so a write the
/// check allows is a write of that connection.
fn may_update(
    session: &Session,
    is_status_page: bool,
    id: Uuid,
    columns: serde_json::Map<String, serde_json::Value>,
) -> Result<(), Response> {
    let table_name = if is_status_page {
        "StatusPageSCIM"
    } else {
        "ProjectSCIM"
    };
    let query = serde_json::Map::from_iter([(
        "_id".to_string(),
        serde_json::Value::String(id.to_string()),
    )]);
    find_table(table_name)
        .ok_or(DbError::Database(format!("{table_name} is not a table")))
        .and_then(|table| {
            RbacEngine::new().check_query_permissions(
                table,
                &query,
                None,
                None,
                session.props(),
                DatabaseRequestType::Update,
                Some(&columns),
            )
        })
        .map(drop)
        .map_err(|err| thrown_error(&err))
}

/// The columns a rotation writes as the person (`SCIMOAuthClientSecret.ts`): the new
/// secret's hash, and the current one's as the previous. When each stops working is
/// OneUptime's to write (`ServerSetColumns`), so not asked of the person.
fn rotated_secret_columns(
    new_hash: &str,
    current_hash: Option<&String>,
) -> serde_json::Map<String, serde_json::Value> {
    serde_json::Map::from_iter([
        (
            "oauthClientSecretHash".to_string(),
            serde_json::Value::String(new_hash.to_string()),
        ),
        (
            "oauthPreviousClientSecretHash".to_string(),
            current_hash.map_or(serde_json::Value::Null, |hash| {
                serde_json::Value::String(hash.clone())
            }),
        ),
    ])
}

async fn rotate_secret_inner(
    state: &ScimApiState,
    id: &str,
    caller: &Caller,
    is_status_page: bool,
) -> Response {
    let (session, project) = match callers_project(caller).await {
        Ok(callers) => callers,
        Err(refusal) => return refusal,
    };
    let new_secret = format!("scim_sec_{}", Uuid::new_v4());
    let mut map = if is_status_page {
        state.status_page_connections.write()
    } else {
        state.project_connections.write()
    };
    let conn = match callers_connection(&mut map, id, &project) {
        Ok(conn) => conn,
        Err(resp) => return resp,
    };
    let columns = rotated_secret_columns(
        &ScimConnectionConfig::hash_secret(&new_secret),
        conn.oauth_client_secret_hash.as_ref(),
    );
    if let Err(refusal) = may_update(&session, is_status_page, conn.id, columns) {
        return refusal;
    }
    conn.rotate_oauth_secret(&new_secret);
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({
            "clientSecret": new_secret,
            "hasPreviousSecret": conn.oauth_previous_client_secret_hash.is_some()
        })),
    )
        .into_response()
}

async fn revoke_previous_project_scim_secret(
    State(state): State<Arc<ScimApiState>>,
    AxumPath(id): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Response {
    revoke_previous_inner(&state, &id, &caller, false).await
}

async fn revoke_previous_status_page_scim_secret(
    State(state): State<Arc<ScimApiState>>,
    AxumPath(id): AxumPath<String>,
    Extension(caller): Extension<Caller>,
) -> Response {
    revoke_previous_inner(&state, &id, &caller, true).await
}

async fn revoke_previous_inner(
    state: &ScimApiState,
    id: &str,
    caller: &Caller,
    is_status_page: bool,
) -> Response {
    let (session, project) = match callers_project(caller).await {
        Ok(callers) => callers,
        Err(refusal) => return refusal,
    };
    let mut map = if is_status_page {
        state.status_page_connections.write()
    } else {
        state.project_connections.write()
    };
    let conn = match callers_connection(&mut map, id, &project) {
        Ok(conn) => conn,
        Err(resp) => return resp,
    };
    let columns = serde_json::Map::from_iter([(
        "oauthPreviousClientSecretHash".to_string(),
        serde_json::Value::Null,
    )]);
    if let Err(refusal) = may_update(&session, is_status_page, conn.id, columns) {
        return refusal;
    }
    conn.clear_previous_oauth_secret();
    StatusCode::NO_CONTENT.into_response()
}

fn user_to_scim_json(u: &ScimUserRecord) -> serde_json::Value {
    serde_json::json!({
        "schemas": [SCIM_USER_SCHEMA],
        "id": u.id,
        "userName": u.user_name,
        "displayName": u.display_name,
        "active": u.active,
        "unassignedTeam": should_be_in_unassigned_team(&u.groups),
    })
}

fn group_to_scim_json(g: &ScimGroupRecord) -> serde_json::Value {
    let members: Vec<serde_json::Value> = g
        .members
        .iter()
        .map(|id| serde_json::json!({ "value": id }))
        .collect();
    serde_json::json!({
        "schemas": [SCIM_GROUP_SCHEMA],
        "id": g.id,
        "displayName": g.display_name,
        "members": members,
    })
}
