//! SCIM 2.0 (RFC 7643 / RFC 7644) provisioning for Projects & Status Pages,
//! linear-time non-backtracking filter scanner, OAuth 2.0 Client Credentials
//! dual-secret rotation (RFC 6749 §4.4), Below-Plan 402 degradation, diff-only
//! team membership sync, and cross-tenant isolation (`#13755`).

use aws_lc_rs::hmac;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_auth::crypto_tokens::{generate_opaque_token, JsonWebToken, TokenSigningKey};
use ou_auth::AuthError;
use ou_config::js;
use ou_crypto::legacy_hash_bare;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use subtle::ConstantTimeEq;
use thiserror::Error;
use uuid::Uuid;

pub use crate::pg_scim::*;

mod bulk;
mod describes;
mod person;
pub use bulk::*;
pub(crate) use describes::{
    scim_resource_types_json, scim_schemas_json, scim_service_provider_config_json,
};
pub(crate) use person::{
    extract_scim_account_email, extract_scim_account_name, extract_scim_phone_number,
    merge_scim_user_attributes, status_page_reader_address,
};

/// The longest `filter` that is read, in characters.
pub const MAX_SCIM_FILTER_LENGTH: usize = 4096;

/// Required SaaS billing plan for SCIM provisioning (`PlanCutoffCredentials.ts`).
pub const SCIM_REQUIRED_PLAN: &str = "Scale";

/// Maximum SCIM request body size (50 MiB, matching Node's `/scim/*` parser limit).
pub const SCIM_MAX_BODY_BYTES: usize = 50 * 1024 * 1024;

/// Maximum unauthenticated `/scim/oauth/token` request body size (16 KiB).
pub const SCIM_OAUTH_TOKEN_MAX_BODY_BYTES: usize = 16 * 1024;

/// Maximum number of JSON values allowed in a SCIM request body (1,000,000, matching Node).
pub const SCIM_MAX_JSON_VALUES: usize = 1_000_000;

/// Prefix of a SCIM bearer token kept only as its hash (`PresentedKey.STORED_HASH_PREFIX`).
pub const STORED_BEARER_HASH_PREFIX: &str = "sha256$";

/// How long a SCIM access token lasts (`SCIM_ACCESS_TOKEN_EXPIRES_IN_SECONDS`):
/// an hour, as Microsoft Entra ID requires one to live 60 minutes to 6 hours.
pub const SCIM_OAUTH_TOKEN_TTL_SECS: i64 = 3600;

/// What a SCIM access token says it is for (`SCIM_ACCESS_TOKEN_PURPOSE`), so it
/// is never any other kind of token, and nothing else is ever one.
pub const SCIM_ACCESS_TOKEN_PURPOSE: &str = "scim-access-token";

/// How long a client secret works (`SCIM_CLIENT_SECRET_LIFETIME_IN_DAYS`):
/// Microsoft Entra ID requires one to expire after one to three years.
pub const SCIM_CLIENT_SECRET_LIFETIME_DAYS: i64 = 365;

/// No token OneUptime signs is anywhere near this long (`MAX_TOKEN_LENGTH`).
const MAX_ACCESS_TOKEN_LENGTH: usize = 4096;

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

/// What a SCIM request that failed unexpectedly is answered with - alone or as an operation of a
/// Bulk request, for a project's connection and a status page's - while what went wrong stays in
/// the server's log (`SCIM_INTERNAL_ERROR_MESSAGE`).
pub const SCIM_INTERNAL_ERROR_MESSAGE: &str = "OneUptime could not complete this SCIM request. Try again; if it keeps failing, the connection's SCIM logs in OneUptime show the request.";

/// Node's `getScimStoppedMessage(planName)` (`PlanCutoffCredentials.ts`):
/// what an identity provider is told (HTTP 402) when it asks a SCIM connection
/// of a project below its required plan to give or change access.
pub fn get_scim_stopped_message(plan_name: &str) -> String {
    format!(
        "SCIM provisioning needs the {plan_name} plan. This project's plan does not include it, so its SCIM connections can only remove people: requests that add or change people or groups are refused. The connections are kept: upgrade the project to {plan_name} in Project Settings > Billing and Invoices > Billing and they work fully again."
    )
}

/// Generates 32 CSPRNG bytes encoded as 64 lowercase hexadecimal characters
/// (`generateScimClientSecret` / `PresentedKey.generate`).
pub fn generate_scim_client_secret() -> String {
    generate_opaque_token()
}

/// Computes Node's `PresentedKey.toStoredHash(value)` under `encryption_secret`:
/// `sha256$<SHA-256(encryption_secret + raw)>`.
pub fn hash_scim_bearer_token(raw: &str, encryption_secret: &str) -> String {
    format!(
        "{STORED_BEARER_HASH_PREFIX}{}",
        legacy_hash_bare(raw, encryption_secret)
    )
}

fn is_lower_hex_64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Whether `value` is formatted as a stored SCIM bearer hash (`^sha256\$[0-9a-f]{64}$`).
pub fn is_stored_bearer_hash(value: &str) -> bool {
    value
        .strip_prefix(STORED_BEARER_HASH_PREFIX)
        .is_some_and(is_lower_hex_64)
}

fn ct_eq_str(left: &str, right: &str) -> bool {
    left.len() == right.len() && bool::from(left.as_bytes().ct_eq(right.as_bytes()))
}

/// Normalizes a team/group name as Node's `UniqueName.normalizeName`:
/// every run of Unicode whitespace becomes one ASCII space, trimmed.
pub fn normalize_scim_name(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether two names read as one name (`UniqueName.isSameName`).
pub fn is_same_scim_name(left: &str, right: &str) -> bool {
    let key = normalize_scim_name(left).to_lowercase();
    !key.is_empty() && key == normalize_scim_name(right).to_lowercase()
}

/// Parses a SCIM JSON body with explicit byte and value-count limits,
/// returning RFC 7644 SCIM error responses. Call ONLY after authentication.
pub fn parse_scim_json_body_with_limits(
    bytes: &[u8],
    max_bytes: usize,
    max_values: usize,
) -> Result<serde_json::Value, Response> {
    if bytes.len() > max_bytes {
        return Err(scim_error_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            None,
            "Request body exceeds maximum size",
        ));
    }
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| {
        scim_error_response(
            StatusCode::BAD_REQUEST,
            Some("invalidSyntax"),
            "Invalid JSON body",
        )
    })?;
    let mut stack = vec![&value];
    let mut count = 0usize;
    while let Some(node) = stack.pop() {
        count += 1;
        if count > max_values {
            return Err(scim_error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                Some("tooMany"),
                "Request body exceeds maximum JSON value count",
            ));
        }
        match node {
            serde_json::Value::Array(items) => stack.extend(items.iter()),
            serde_json::Value::Object(map) => stack.extend(map.values()),
            _ => {}
        }
    }
    Ok(value)
}

/// Parses a SCIM JSON body under Node's `/scim/*` limits (50 MiB, 1,000,000 JSON values).
pub(crate) fn parse_scim_json_body(bytes: &[u8]) -> Result<serde_json::Value, Response> {
    parse_scim_json_body_with_limits(bytes, SCIM_MAX_BODY_BYTES, SCIM_MAX_JSON_VALUES)
}

pub(crate) fn format_iso_millis(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub(crate) fn scim_token_endpoint(public_url: &str) -> String {
    format!(
        "{}/identity/scim/oauth/token",
        public_url.trim_end_matches('/')
    )
}

pub(crate) fn rotate_secret_response(
    conn: &ScimConnectionConfig,
    new_secret: &str,
    public_url: &str,
) -> Response {
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({
            "clientId": conn.id.to_string(),
            "clientSecret": new_secret,
            "clientSecretExpiresAt": conn.oauth_client_secret_expires_at.map(format_iso_millis),
            "previousClientSecretExpiresAt": conn.oauth_previous_client_secret_expires_at.map(format_iso_millis),
            "tokenEndpoint": scim_token_endpoint(public_url),
        })),
    )
        .into_response()
}

pub(crate) fn revoke_previous_secret_response(client_id: Uuid) -> Response {
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({
            "clientId": client_id.to_string(),
            "previousClientSecretExpiresAt": serde_json::Value::Null,
        })),
    )
        .into_response()
}

/// Why a filter is refused. It never repeats the filter: the sentence stands in the connection's
/// log, and a filter names people's addresses.
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
#[error("{0}")]
pub struct ScimFilterError(&'static str);

const NO_ATTRIBUTE: &str =
    r#"A filter starts with an attribute, as in userName eq "someone@example.com"."#;

const ONLY_EQUALITIES: ScimFilterError = ScimFilterError(
    r#"OneUptime answers filters of equalities (eq) joined by "and"; other operators, "or", "not" and parentheses are not supported."#,
);

/// One parsed `eq` predicate inside a SCIM filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScimFilterTerm {
    /// Canonical lowercase attribute path (stripped of core User/Group URN prefixes).
    pub attribute: String,
    /// Optional value-path sub-attribute (e.g. `emails[value eq "a@b.com"]` -> `Some("value")`).
    pub sub_attribute: Option<String>,
    /// What it compares with: text, `true`, `false`, a number, or `null`.
    pub value: serde_json::Value,
}

impl ScimFilterTerm {
    /// The text it compares with, a number or a boolean as JSON writes it, and nothing for `null`,
    /// which no one meets (`getScimFilterText`).
    pub(crate) fn text(&self) -> Option<String> {
        match &self.value {
            serde_json::Value::Null => None,
            serde_json::Value::String(text) => Some(text.clone()),
            value => Some(value.to_string()),
        }
    }
}

/// Reads a `filter`: equalities joined by `and`, each on an attribute (`userName eq "..."`) or on
/// a part of one (`members[value eq "..."]`), in any case and with or without the schema's URN in
/// front. Anything else is refused with the reason, never taken as no filter: everybody would be
/// listed, and the identity provider would match the wrong one. It is read once from start to end.
pub fn parse_scim_filter(raw: &str) -> Result<Vec<ScimFilterTerm>, ScimFilterError> {
    if raw.chars().count() > MAX_SCIM_FILTER_LENGTH {
        return Err(ScimFilterError(
            "A filter may be at most 4096 characters long.",
        ));
    }
    let bytes = raw.as_bytes();
    let mut pos = 0usize;
    let mut terms = Vec::new();

    skip_ws(bytes, &mut pos);
    if pos == bytes.len() {
        return Err(ScimFilterError("The filter is empty."));
    }

    loop {
        if matches!(bytes.get(pos), Some(b'(' | b')')) {
            return Err(ONLY_EQUALITIES);
        }
        let attr_raw = scan_identifier(bytes, &mut pos, NO_ATTRIBUTE)?;
        let attr_lower = strip_core_urn_prefix(&attr_raw.to_ascii_lowercase());
        if attr_lower.is_empty() {
            return Err(ScimFilterError(NO_ATTRIBUTE));
        }
        if ["not", "or", "and"].contains(&attr_lower.as_str()) {
            return Err(ONLY_EQUALITIES);
        }

        skip_ws(bytes, &mut pos);
        let term = if bytes.get(pos) == Some(&b'[') {
            // Value-path: attr[subAttr eq <json>]
            pos += 1;
            skip_ws(bytes, &mut pos);
            let part =
                "A value path names a part of its attribute, as in members[value eq \"...\"].";
            let sub_lower = scan_identifier(bytes, &mut pos, part)?.to_ascii_lowercase();
            skip_ws(bytes, &mut pos);
            expect_eq_op(bytes, &mut pos)?;
            skip_ws(bytes, &mut pos);
            let val = scan_json_scalar(raw, &mut pos)?;
            skip_ws(bytes, &mut pos);
            if bytes.get(pos) != Some(&b']') {
                return Err(ScimFilterError(r#"Expected "]" in the filter."#));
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
        expect_word(bytes, &mut pos, "and", r#"Expected "and" in the filter."#)?;
        skip_ws(bytes, &mut pos);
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

/// The name of an attribute. `missing` is why there has to be one.
fn scan_identifier(
    bytes: &[u8],
    pos: &mut usize,
    missing: &'static str,
) -> Result<String, ScimFilterError> {
    let name = scan_while(bytes, pos, |b| {
        b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':' | b'$')
    });
    (!name.is_empty())
        .then_some(name)
        .ok_or(ScimFilterError(missing))
}

/// The ASCII characters from `pos` on that `is_part` takes.
fn scan_while(bytes: &[u8], pos: &mut usize, is_part: impl Fn(u8) -> bool) -> String {
    let taken = bytes[*pos..].iter().take_while(|b| is_part(**b));
    let taken: String = taken.map(|b| char::from(*b)).collect();
    *pos += taken.len();
    taken
}

/// Reads `word`, in any case. Another word in its place is an operator OneUptime does not answer.
fn expect_word(
    bytes: &[u8],
    pos: &mut usize,
    word: &str,
    missing: &'static str,
) -> Result<(), ScimFilterError> {
    let found = scan_while(bytes, pos, |b| b.is_ascii_alphabetic());
    if found.eq_ignore_ascii_case(word) {
        return Ok(());
    }
    let is_operator = !found.is_empty() || matches!(bytes.get(*pos), Some(b'(' | b')'));
    Err(if is_operator {
        ONLY_EQUALITIES
    } else {
        ScimFilterError(missing)
    })
}

fn expect_eq_op(bytes: &[u8], pos: &mut usize) -> Result<(), ScimFilterError> {
    expect_word(bytes, pos, "eq", r#"Expected "eq" in the filter."#)
}

/// What an equality compares with.
fn scan_json_scalar(raw: &str, pos: &mut usize) -> Result<serde_json::Value, ScimFilterError> {
    let bytes = raw.as_bytes();
    if bytes.get(*pos) == Some(&b'"') {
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
                return serde_json::from_str(&raw[start..*pos]).map_err(|_| {
                    ScimFilterError(
                        "A filter string has an escape or a character that JSON does not allow.",
                    )
                });
            }
        }
        return Err(ScimFilterError("A filter string is not closed."));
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
    let word = &raw[start..*pos];
    let constants = [
        ("true", serde_json::Value::Bool(true)),
        ("false", serde_json::Value::Bool(false)),
        ("null", serde_json::Value::Null),
    ];
    for (name, value) in constants {
        if word.eq_ignore_ascii_case(name) {
            return Ok(value);
        }
    }
    let number = js::number(word);
    if word.is_empty() || !number.is_finite() {
        return Err(ScimFilterError(
            "A filter compares with a quoted string, true, false, null or a number.",
        ));
    }
    Ok(js::json_number(number))
}

// ============================================================================
// Below-Plan Degradation (Cloud Scale Plan — 402 while allowing deprovisioning!)
// ============================================================================

/// Whether a Bulk request only takes people and groups away: the one kind that is run below the
/// plan SCIM needs (`isBulkOfDeletesOnly`).
pub(crate) fn is_bulk_of_deletes_only(body: &serde_json::Value) -> bool {
    let operations = body["Operations"].as_array();
    operations.is_some_and(|operations| {
        !operations.is_empty()
            && operations.iter().all(|operation| {
                let method = operation["method"].as_str();
                method.is_some_and(|method| js_trim(method).eq_ignore_ascii_case("DELETE"))
            })
    })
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
pub(crate) fn requested_user_active(body: &serde_json::Value, is_put: bool) -> Option<bool> {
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
// Group PATCH: What It Asks, and What Goes Through Below the Plan
// ============================================================================

/// What one operation of a group PATCH asks, as the group handlers apply it
/// (`ScimGroupPatchAction`, `planScimGroupPatch`). Members are the user ids
/// they name, trimmed, as `getScimMemberUserId` reads them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScimGroupPatchAction {
    /// `remove` on `members` with the members as its value (Microsoft Entra
    /// ID), or on `members[value eq "<id>"]` (Okta; RFC 7644 §3.5.2.2).
    RemoveMembers(Vec<String>),
    /// `add` on `members`.
    AddMembers(Vec<String>),
    /// `replace` on `members`: the members become exactly the ones named.
    ReplaceMembers(Vec<String>),
    /// `replace` on `displayName`.
    Rename(String),
    /// Anything else: another attribute, another op, a filter it cannot
    /// read. Left alone on every plan.
    Ignored,
}

/// What a group PATCH's `Operations` ask, in order (`planScimGroupPatch`).
/// Anything but a list asks nothing.
///
/// An `add` or `replace` with no path names its attributes in its value
/// (RFC 7644 §3.5.2.1 and §3.5.2.3), as Okta renames a pushed group:
/// `{"op":"replace","value":{"id":...,"displayName":...}}`. Its
/// `displayName` is a rename, and its `members` are added, or replace the
/// group's. Node reads those attributes in the order they were sent, and
/// serde_json in its own: the two differ only for a value that names one
/// attribute twice, in two cases.
pub fn plan_scim_group_patch(operations: Option<&serde_json::Value>) -> Vec<ScimGroupPatchAction> {
    let Some(serde_json::Value::Array(operations)) = operations else {
        return Vec::new();
    };
    operations
        .iter()
        .flat_map(plan_group_patch_operation)
        .collect()
}

/// What one group PATCH operation asks: its op in lower case, its path
/// trimmed, either of them not text read as empty.
fn plan_group_patch_operation(operation: &serde_json::Value) -> Vec<ScimGroupPatchAction> {
    let op = operation
        .get("op")
        .and_then(serde_json::Value::as_str)
        .map(str::to_lowercase)
        .unwrap_or_default();
    let path = operation
        .get("path")
        .and_then(serde_json::Value::as_str)
        .map_or("", js_trim);
    let value = operation.get("value");
    match value {
        Some(serde_json::Value::Object(attributes))
            if path.is_empty() && (op == "replace" || op == "add") =>
        {
            let mut actions = Vec::new();
            for (key, attribute) in attributes {
                let key = key.to_lowercase();
                match attribute {
                    serde_json::Value::String(name) if key == "displayname" && !name.is_empty() => {
                        actions.push(ScimGroupPatchAction::Rename(name.clone()));
                    }
                    serde_json::Value::Array(members) if key == "members" => {
                        let ids = member_ids_of(members);
                        actions.push(if op == "replace" {
                            ScimGroupPatchAction::ReplaceMembers(ids)
                        } else {
                            ScimGroupPatchAction::AddMembers(ids)
                        });
                    }
                    _ => {}
                }
            }
            if actions.is_empty() {
                actions.push(ScimGroupPatchAction::Ignored);
            }
            actions
        }
        _ => vec![plan_group_patch_path(&op, path, value)],
    }
}

/// One group PATCH operation with a path (`planGroupPatchOperation`).
fn plan_group_patch_path(
    op: &str,
    path: &str,
    value: Option<&serde_json::Value>,
) -> ScimGroupPatchAction {
    let lower_path = path.to_lowercase();
    if lower_path == "members" {
        match op {
            "remove" => return ScimGroupPatchAction::RemoveMembers(member_ids(value)),
            "add" => return ScimGroupPatchAction::AddMembers(member_ids(value)),
            "replace" => return ScimGroupPatchAction::ReplaceMembers(member_ids(value)),
            _ => {}
        }
    }
    if op == "remove" {
        if let Some(ids) = member_ids_from_member_filter(path) {
            return ScimGroupPatchAction::RemoveMembers(ids);
        }
    }
    match value {
        Some(serde_json::Value::String(name))
            if lower_path == "displayname" && op == "replace" && !name.is_empty() =>
        {
            ScimGroupPatchAction::Rename(name.clone())
        }
        _ => ScimGroupPatchAction::Ignored,
    }
}

/// The user ids a member list names (`toMemberList`): a list of members, or
/// one member on its own.
fn member_ids(value: Option<&serde_json::Value>) -> Vec<String> {
    match value {
        Some(serde_json::Value::Array(members)) => member_ids_of(members),
        Some(member @ serde_json::Value::Object(_)) => member_ids_of(std::slice::from_ref(member)),
        _ => Vec::new(),
    }
}

/// The user ids `members` name (`getScimMemberUserId`): each member's
/// `value`, trimmed, when it is text that is not blank.
fn member_ids_of(members: &[serde_json::Value]) -> Vec<String> {
    members
        .iter()
        .filter_map(|member| member.get("value")?.as_str())
        .map(js_trim)
        .filter(|id| !id.is_empty())
        .map(ToString::to_string)
        .collect()
}

/// The user ids a filtered members path names, `members[value eq "<id>"]` or
/// several such conditions joined with `or`, or `None` for any other path or
/// filter (`getMemberIdsFromMemberFilter`). Read as Node's regular
/// expressions read it: words in any case, JavaScript's white space, and no
/// line break inside the brackets.
pub fn member_ids_from_member_filter(path: &str) -> Option<Vec<String>> {
    let after_name = strip_prefix_ignoring_ascii_case(js_trim(path), "members")?;
    let filter = after_name
        .trim_start_matches(is_js_space)
        .strip_prefix('[')?
        .strip_suffix(']')?;
    if filter.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
        return None;
    }
    or_conditions(js_trim(filter))
        .into_iter()
        .map(member_value_condition)
        .collect()
}

/// `filter` split at each `or` with white space on both sides, that white
/// space taken whole (`/(?<!\s)\s+or\s+/i`).
fn or_conditions(filter: &str) -> Vec<&str> {
    let mut conditions = Vec::new();
    let mut start = 0;
    let mut from = 0;
    while let Some(found) = filter[from..].find(is_js_space) {
        let space = from + found;
        let after_space = filter[space..].trim_start_matches(is_js_space);
        match strip_prefix_ignoring_ascii_case(after_space, "or").and_then(strip_js_spaces) {
            Some(next) => {
                conditions.push(&filter[start..space]);
                start = filter.len() - next.len();
                from = start;
            }
            None => from = filter.len() - after_space.len(),
        }
    }
    conditions.push(&filter[start..]);
    conditions
}

/// The user id one condition names, `value eq "<id>"`, trimmed
/// (`/^value\s+eq\s+"([^"]+)"$/i`).
fn member_value_condition(condition: &str) -> Option<String> {
    let after_value = strip_js_spaces(strip_prefix_ignoring_ascii_case(
        js_trim(condition),
        "value",
    )?)?;
    let quoted = strip_js_spaces(strip_prefix_ignoring_ascii_case(after_value, "eq")?)?;
    let id = quoted.strip_prefix('"')?.strip_suffix('"')?;
    (!id.is_empty() && !id.contains('"')).then(|| js_trim(id).to_string())
}

/// Whether `c` is white space to JavaScript (`\s`, `String.prototype.trim`):
/// Unicode's white space and line terminators, U+FEFF among them and U+0085
/// not.
fn is_js_space(c: char) -> bool {
    c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}')
}

/// `text` without the white space JavaScript's `trim` takes off it.
fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_space)
}

/// `text` after the white space it starts with, or `None` when it starts
/// with none.
fn strip_js_spaces(text: &str) -> Option<&str> {
    let rest = text.trim_start_matches(is_js_space);
    (rest.len() < text.len()).then_some(rest)
}

/// `text` after `word`, in any ASCII case: how a case-insensitive regular
/// expression of ASCII letters matches.
fn strip_prefix_ignoring_ascii_case<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    let (head, tail) = text.split_at_checked(word.len())?;
    head.eq_ignore_ascii_case(word).then_some(tail)
}

/// A user id as the group handlers compare them (`toComparableUserId`): an
/// identity provider may echo one back in another case.
pub(crate) fn comparable_user_id(id: &str) -> String {
    js_trim(id).to_lowercase()
}

/// What an update below the plan SCIM needs comes to (`ScimUpdateBelowPlan`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScimUpdateBelowPlan {
    /// It gives access, or only renames: refused whole, with `402`.
    Refused,
    /// It takes access away: it goes through, without its renames.
    Removal,
    /// It changes nothing OneUptime keeps: answered as on every plan.
    NoChange,
}

/// A group PATCH below the plan SCIM needs (`getScimGroupPatchBelowPlan`),
/// its operations played through in order against the group's members and
/// name:
/// - adding someone the group does not have at that point, or replacing the
///   members with a list that names anyone it does not have, gives access:
///   the whole PATCH is refused, its removals included (RFC 7644: a PATCH is
///   all or nothing). Adding someone it has already adds no one;
/// - removing a member, or replacing the members with a list that leaves out
///   some it has, takes access away: the PATCH goes through, without its
///   renames;
/// - another name, with nothing taken away, is a profile change on its own:
///   refused;
/// - anything else changes nothing.
///
/// Answers the verdict and the operations to apply: all but the renames,
/// and none when it is refused.
pub fn scim_group_patch_below_plan(
    actions: &[ScimGroupPatchAction],
    current_name: &str,
    current_member_ids: &BTreeSet<String>,
) -> (ScimUpdateBelowPlan, Vec<ScimGroupPatchAction>) {
    let refused = (ScimUpdateBelowPlan::Refused, Vec::new());
    let before: BTreeSet<String> = current_member_ids
        .iter()
        .map(|id| comparable_user_id(id))
        .collect();
    // The members as the operations so far leave them: nothing that goes
    // through adds anyone.
    let mut members = before.clone();
    let mut removed = BTreeSet::new();
    let mut takes_access_away = false;
    let mut renames = false;
    for action in actions {
        match action {
            ScimGroupPatchAction::RemoveMembers(ids) => {
                for id in ids {
                    let id = comparable_user_id(id);
                    members.remove(&id);
                    removed.insert(id);
                }
            }
            ScimGroupPatchAction::AddMembers(ids) => {
                if ids
                    .iter()
                    .any(|id| !members.contains(&comparable_user_id(id)))
                {
                    return refused;
                }
            }
            ScimGroupPatchAction::ReplaceMembers(ids) => {
                let listed: BTreeSet<String> =
                    ids.iter().map(|id| comparable_user_id(id)).collect();
                if !listed.is_subset(&members) {
                    return refused;
                }
                takes_access_away |= !members.is_subset(&listed);
                members = listed;
            }
            ScimGroupPatchAction::Rename(name) => renames |= name != current_name,
            ScimGroupPatchAction::Ignored => {}
        }
    }
    // A removal takes access away when it names someone the group had: no
    // operation that goes through adds anyone.
    takes_access_away = takes_access_away || removed.iter().any(|id| before.contains(id));
    if !takes_access_away && renames {
        return refused;
    }
    let verdict = if takes_access_away {
        ScimUpdateBelowPlan::Removal
    } else {
        ScimUpdateBelowPlan::NoChange
    };
    let actions = actions
        .iter()
        .filter(|action| !matches!(action, ScimGroupPatchAction::Rename(_)))
        .cloned()
        .collect();
    (verdict, actions)
}

// ============================================================================
// OAuth 2.0 Client Credentials Dual-Secret Rotation & Signed Access Tokens
// ============================================================================

/// Stored SCIM connection credentials with dual-secret rotation support (Entra ID zero-downtime).
#[derive(Debug, Clone)]
pub struct ScimConnectionConfig {
    /// SCIM connection UUID, which is also its OAuth 2.0 client ID, as in Node
    /// (`SCIMOAuthToken.ts`, `findClient`).
    pub id: Uuid,
    /// Owning project ID. A status page's connection names its status page's
    /// project, as Node's `StatusPageSCIM.projectId` does: only that project's
    /// callers may change the connection's client secrets.
    pub scope_id: String,
    /// Whether this connection is currently below SaaS `Scale` plan.
    pub below_plan: bool,
    /// Owning project's billing plan name (`Project.planName`), if known.
    pub project_plan: Option<String>,
    /// Hashed legacy bearer token (`sha256$<hex>`, bare 64-hex SHA-256, or legacy plaintext).
    pub bearer_token_hash: Option<String>,
    /// Current hashed OAuth client secret (`SHA-256 hex`, `oauthClientSecretHash`).
    pub oauth_client_secret_hash: Option<String>,
    /// When the current client secret stops working (`oauthClientSecretExpiresAt`).
    /// A secret without one never works, as in Node.
    pub oauth_client_secret_expires_at: Option<DateTime<Utc>>,
    /// Previous hashed OAuth client secret kept during rotation window (`DELETE .../previous` revokes immediately).
    pub oauth_previous_client_secret_hash: Option<String>,
    /// When the previous client secret stops working
    /// (`oauthPreviousClientSecretExpiresAt`).
    pub oauth_previous_client_secret_expires_at: Option<DateTime<Utc>>,
}

/// Result of verifying a presented SCIM bearer token against stored hash(es).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScimBearerVerifyOutcome {
    /// Matched under the current `ENCRYPTION_SECRET` (no DB rewrite needed).
    MatchedCurrent,
    /// Matched under `ENCRYPTION_SECRET_PREVIOUS`, legacy bare hash, or plaintext — rehash on use (`#14489` #9).
    MatchedNeedsRehash,
    /// Token did not match.
    Rejected,
}

impl ScimConnectionConfig {
    /// Computes the canonical SHA-256 hex hash of a presented secret.
    pub fn hash_secret(raw: &str) -> String {
        hex::encode(Sha256::digest(raw.as_bytes()))
    }

    /// Node's plan-specific SCIM 402 refusal message (`getScimStoppedMessage(plan)`).
    pub fn stopped_message(&self) -> String {
        get_scim_stopped_message(SCIM_REQUIRED_PLAN)
    }

    /// Verifies `presented` and indicates whether the stored bearer hash should be rewritten
    /// under `current_secret` (`RehashOnUse`, `#14489` #9).
    pub fn verify_bearer_token_outcome(
        &self,
        presented: &str,
        current_secret: Option<&str>,
        previous_secret: Option<&str>,
    ) -> ScimBearerVerifyOutcome {
        if presented.is_empty() || is_stored_bearer_hash(presented) {
            return ScimBearerVerifyOutcome::Rejected;
        }
        let Some(ref stored) = self.bearer_token_hash else {
            return ScimBearerVerifyOutcome::Rejected;
        };
        if is_stored_bearer_hash(stored) {
            if current_secret
                .is_some_and(|s| ct_eq_str(&hash_scim_bearer_token(presented, s), stored))
            {
                return ScimBearerVerifyOutcome::MatchedCurrent;
            }
            let plain_prefixed = format!(
                "{STORED_BEARER_HASH_PREFIX}{}",
                Self::hash_secret(presented)
            );
            if ct_eq_str(&plain_prefixed, stored) {
                return if current_secret.is_some() {
                    ScimBearerVerifyOutcome::MatchedNeedsRehash
                } else {
                    ScimBearerVerifyOutcome::MatchedCurrent
                };
            }
            if previous_secret
                .is_some_and(|s| ct_eq_str(&hash_scim_bearer_token(presented, s), stored))
            {
                return ScimBearerVerifyOutcome::MatchedNeedsRehash;
            }
            return ScimBearerVerifyOutcome::Rejected;
        }
        if is_lower_hex_64(stored) {
            // Reject if caller presents the raw stored hex hash itself!
            if ct_eq_str(presented, stored) {
                return ScimBearerVerifyOutcome::Rejected;
            }
            let matched = ct_eq_str(&Self::hash_secret(presented), stored)
                || current_secret
                    .is_some_and(|s| ct_eq_str(&legacy_hash_bare(presented, s), stored))
                || previous_secret
                    .is_some_and(|s| ct_eq_str(&legacy_hash_bare(presented, s), stored));
            return if matched {
                ScimBearerVerifyOutcome::MatchedNeedsRehash
            } else {
                ScimBearerVerifyOutcome::Rejected
            };
        }
        // Legacy unhashed plaintext token stored before hashing at rest.
        if ct_eq_str(presented, stored) {
            if current_secret.is_some() {
                ScimBearerVerifyOutcome::MatchedNeedsRehash
            } else {
                ScimBearerVerifyOutcome::MatchedCurrent
            }
        } else {
            ScimBearerVerifyOutcome::Rejected
        }
    }

    /// Rejects raw presented stored hashes and verifies `presented` against the stored bearer value,
    /// supporting `sha256$<hex>` (Node `PresentedKey.toStoredHash` with current/previous encryption
    /// secret OR plain SHA-256), bare 64-hex SHA-256, and legacy unhashed plaintext tokens.
    #[cfg(any(test, feature = "testkit"))]
    pub fn verify_bearer_token_with_secrets(
        &self,
        presented: &str,
        current_secret: Option<&str>,
        previous_secret: Option<&str>,
    ) -> bool {
        self.verify_bearer_token_outcome(presented, current_secret, previous_secret)
            != ScimBearerVerifyOutcome::Rejected
    }

    /// Rejects raw presented stored hashes and verifies `presented` against stored bearer hash.
    #[cfg(any(test, feature = "testkit"))]
    pub fn verify_bearer_token(&self, presented: &str) -> bool {
        self.verify_bearer_token_with_secrets(presented, None, None)
    }

    /// The hashes of the connection's client secrets that have not expired at
    /// `now`, current first (`getLiveSecretHashes`).
    fn live_secret_hashes(&self, now: DateTime<Utc>) -> Vec<&str> {
        [
            (
                &self.oauth_client_secret_hash,
                self.oauth_client_secret_expires_at,
            ),
            (
                &self.oauth_previous_client_secret_hash,
                self.oauth_previous_client_secret_expires_at,
            ),
        ]
        .into_iter()
        .filter(|(_, expires_at)| expires_at.is_some_and(|at| at > now))
        .filter_map(|(hash, _)| hash.as_deref())
        .collect()
    }

    /// The current client secret's hash and expiry, while it has not expired.
    pub(crate) fn live_current_secret(
        &self,
        now: DateTime<Utc>,
    ) -> Option<(String, DateTime<Utc>)> {
        let hash = self.oauth_client_secret_hash.clone()?;
        let expires_at = self.oauth_client_secret_expires_at.filter(|at| *at > now)?;
        Some((hash, expires_at))
    }

    /// The hash of the connection's client secret `presented` is, when it is
    /// one of its secrets and has not expired at `now` - or `None`
    /// (`matchScimClientSecret`). An expired secret gets no access token, and
    /// neither does a deleted or an empty one.
    pub fn match_oauth_client_secret(&self, presented: &str, now: DateTime<Utc>) -> Option<String> {
        if presented.is_empty() {
            return None;
        }
        let candidate = Self::hash_secret(presented);
        self.live_secret_hashes(now)
            .into_iter()
            .find(|live| bool::from(candidate.as_bytes().ct_eq(live.as_bytes())))
            .map(str::to_string)
    }

    /// Whether an access token's secret `fingerprint` is still one of the
    /// connection's live secrets at `now`, current or previous
    /// (`isLiveScimClientSecretFingerprint`): deleted, expired, or pushed out
    /// by two newer secrets, a secret ends the tokens it gave.
    pub fn is_live_secret_fingerprint(&self, fingerprint: &str, now: DateTime<Utc>) -> bool {
        self.live_secret_hashes(now).into_iter().any(|hash| {
            bool::from(
                scim_client_secret_fingerprint(hash)
                    .as_bytes()
                    .ct_eq(fingerprint.as_bytes()),
            )
        })
    }

    /// Makes `new_plain_secret` the current client secret at `now`, for
    /// `SCIM_CLIENT_SECRET_LIFETIME_DAYS` (`SCIMOAuthClientSecret.ts`). The
    /// current secret, while it still works, stays on as the previous one until
    /// it expires or is deleted, so the identity provider can be moved to the
    /// new one without a gap; an expired one is dropped.
    pub fn rotate_oauth_secret(&mut self, new_plain_secret: &str, now: DateTime<Utc>) {
        let previous = self.live_current_secret(now);
        self.oauth_previous_client_secret_hash = previous.as_ref().map(|(hash, _)| hash.clone());
        self.oauth_previous_client_secret_expires_at = previous.map(|(_, at)| at);
        self.oauth_client_secret_hash = Some(Self::hash_secret(new_plain_secret));
        self.oauth_client_secret_expires_at =
            Some(now + Duration::days(SCIM_CLIENT_SECRET_LIFETIME_DAYS));
    }

    /// Immediately revokes the previous OAuth secret (invalidating tokens bound to its fingerprint).
    pub fn clear_previous_oauth_secret(&mut self) {
        self.oauth_previous_client_secret_hash = None;
        self.oauth_previous_client_secret_expires_at = None;
    }
}

/// Which kind of connection a SCIM access token was issued to
/// (`ScimConnectionType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScimConnectionType {
    /// A project's connection (`ProjectSCIM`), served under `/scim/v2`.
    Project,
    /// A status page's connection (`StatusPageSCIM`), served under
    /// `/status-page-scim/v2`.
    StatusPage,
}

impl ScimConnectionType {
    /// The token's `scimConnectionType` claim.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::StatusPage => "status-page",
        }
    }

    /// The type a `scimConnectionType` claim names, when it names one.
    fn of_claim(claim: &serde_json::Value) -> Option<Self> {
        [Self::Project, Self::StatusPage]
            .into_iter()
            .find(|connection_type| *claim == connection_type.as_str())
    }
}

/// What a SCIM access token says (`ScimAccessTokenClaims`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScimAccessTokenClaims {
    /// The kind of connection it was issued to.
    pub connection_type: ScimConnectionType,
    /// `scim_client_secret_fingerprint` of the secret it was issued with.
    pub secret_fingerprint: String,
}

/// What an access token says of the secret it was issued with
/// (`getScimClientSecretFingerprint`): a digest of the secret's hash, so a
/// token, which travels with every SCIM request, carries nothing the hash
/// could be read from.
pub fn scim_client_secret_fingerprint(secret_hash: &str) -> String {
    hex::encode(Sha256::digest(format!("scim-access-token:{secret_hash}")))
}

/// An access token for the connection `connection_id` of `connection_type`,
/// issued at `now` with the secret whose hash is `secret_hash`
/// (`signScimAccessToken`). It is signed as every other token OneUptime signs
/// is (`JsonWebToken::sign_json_payload`, with the installation's
/// `TokenSigningKey`), lasts an hour, and names its purpose, its connection,
/// lowercased, the connection's type and the secret's fingerprint, so a token
/// Node issued works here and one issued here works in Node.
pub fn sign_scim_access_token(
    key: &TokenSigningKey,
    connection_id: &str,
    connection_type: ScimConnectionType,
    secret_hash: &str,
    now: DateTime<Utc>,
) -> Result<String, AuthError> {
    let claims = serde_json::Map::from_iter([
        ("purpose".to_string(), SCIM_ACCESS_TOKEN_PURPOSE.into()),
        (
            "scimConnectionId".to_string(),
            connection_id.to_lowercase().into(),
        ),
        (
            "scimConnectionType".to_string(),
            connection_type.as_str().into(),
        ),
        (
            "secret".to_string(),
            scim_client_secret_fingerprint(secret_hash).into(),
        ),
    ]);
    JsonWebToken::sign_json_payload(key, claims, SCIM_OAUTH_TOKEN_TTL_SECS, Some(now))
}

/// Verifies an HS256, HS384, or HS512 JWT signed with `key` and checks its `nbf`/`exp` claims.
fn decode_scim_hmac_jwt(
    key: &TokenSigningKey,
    header_b64: &str,
    payload_b64: &str,
    sig_b64: &str,
    now: DateTime<Utc>,
) -> Option<serde_json::Value> {
    let header_bytes = URL_SAFE_NO_PAD.decode(header_b64).ok()?;
    let header_val: serde_json::Value = serde_json::from_slice(&header_bytes).ok()?;
    let alg = match header_val.get("alg").and_then(serde_json::Value::as_str)? {
        "HS256" => hmac::HMAC_SHA256,
        "HS384" => hmac::HMAC_SHA384,
        "HS512" => hmac::HMAC_SHA512,
        _ => return None,
    };
    let sig = URL_SAFE_NO_PAD.decode(sig_b64).ok()?;
    let signing_input = format!("{header_b64}.{payload_b64}");
    let hmac_key = hmac::Key::new(alg, key.active_key().as_bytes());
    hmac::verify(&hmac_key, signing_input.as_bytes(), &sig).ok()?;
    let payload_bytes = URL_SAFE_NO_PAD.decode(payload_b64).ok()?;
    let payload: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(&payload_bytes).ok()?;
    let now_ts = now.timestamp() as f64;
    if let Some(nbf) = payload.get("nbf") {
        if nbf.as_f64().is_none_or(|t| t > now_ts) {
            return None;
        }
    }
    if let Some(exp) = payload.get("exp") {
        if exp.as_f64().is_none_or(|t| now_ts >= t) {
            return None;
        }
    }
    Some(serde_json::Value::Object(payload))
}

/// What `token` says, when OneUptime signed it as a SCIM access token for the
/// connection `connection_id` and it has not expired at `now` - or `None`
/// (`readScimAccessToken`). Accepts HS256, HS384, and HS512 (matching Node's
/// `JSONWebToken.decodeJsonPayload`). A token longer than any OneUptime signs
/// or not in three parts, one that does not verify, one for another purpose,
/// for another connection or for a type of connection there is not, and one
/// whose secret is not text are none.
pub fn read_scim_access_token(
    key: &TokenSigningKey,
    token: &str,
    connection_id: &str,
    now: DateTime<Utc>,
) -> Option<ScimAccessTokenClaims> {
    // `isSignedTokenShaped`. Every token that verifies is ASCII, so its bytes
    // count as Node counts its length.
    if token.len() > MAX_ACCESS_TOKEN_LENGTH {
        return None;
    }
    let mut parts = token.split('.');
    let (Some(header_b64), Some(payload_b64), Some(sig_b64), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    let claims = decode_scim_hmac_jwt(key, header_b64, payload_b64, sig_b64, now)?;
    let connection_type = ScimConnectionType::of_claim(&claims["scimConnectionType"])?;
    let secret_fingerprint = claims["secret"].as_str()?.to_string();
    (claims["purpose"] == SCIM_ACCESS_TOKEN_PURPOSE
        && claims["scimConnectionId"] == connection_id.to_lowercase().as_str())
    .then_some(ScimAccessTokenClaims {
        connection_type,
        secret_fingerprint,
    })
}

/// `ObjectID.isValidUUID` takes a UUID only in its hyphenated form.
const HYPHENATED_UUID_LENGTH: usize = 36;

/// The UUID `raw` is, written as `ObjectID.isValidUUID` takes one: hyphenated,
/// in either case. The bare, braced and `urn:uuid:` forms `Uuid` also reads
/// name no connection in Node.
pub(crate) fn hyphenated_uuid(raw: &str) -> Option<Uuid> {
    Uuid::try_parse(raw)
        .ok()
        .filter(|_| raw.len() == HYPHENATED_UUID_LENGTH)
}

#[cfg(test)]
mod wave3f_scim_unit_tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderValue};
    use serde_json::Map;
    use std::collections::HashMap;

    #[test]
    fn scim_wave3f_helper_edge_branches_100_percent() {
        // verify_bearer_token_outcome: cover every branch in the unit-test instantiation
        let base_cfg = ScimConnectionConfig {
            id: Uuid::new_v4(),
            scope_id: Uuid::new_v4().to_string(),
            below_plan: false,
            project_plan: None,
            bearer_token_hash: None,
            oauth_client_secret_hash: None,
            oauth_client_secret_expires_at: None,
            oauth_previous_client_secret_hash: None,
            oauth_previous_client_secret_expires_at: None,
        };
        assert_eq!(
            base_cfg.verify_bearer_token_outcome("", Some("cur"), None),
            ScimBearerVerifyOutcome::Rejected
        );
        assert_eq!(
            base_cfg.verify_bearer_token_outcome("sha256$abc", Some("cur"), None),
            ScimBearerVerifyOutcome::Rejected
        );
        assert_eq!(
            base_cfg.verify_bearer_token_outcome("tok", Some("cur"), None),
            ScimBearerVerifyOutcome::Rejected
        );

        let cur_prefixed = hash_scim_bearer_token("tok-cur", "cur");
        let cfg_cur = ScimConnectionConfig {
            bearer_token_hash: Some(cur_prefixed),
            ..base_cfg.clone()
        };
        assert_eq!(
            cfg_cur.verify_bearer_token_outcome("tok-cur", Some("cur"), None),
            ScimBearerVerifyOutcome::MatchedCurrent
        );
        assert_eq!(
            cfg_cur.verify_bearer_token_outcome("wrong", Some("cur"), Some("prev-sec")),
            ScimBearerVerifyOutcome::Rejected
        );

        let prev_prefixed = hash_scim_bearer_token("tok-prev", "prev-sec");
        let cfg_prev = ScimConnectionConfig {
            bearer_token_hash: Some(prev_prefixed),
            ..base_cfg.clone()
        };
        assert_eq!(
            cfg_prev.verify_bearer_token_outcome("tok-prev", Some("cur"), Some("prev-sec")),
            ScimBearerVerifyOutcome::MatchedNeedsRehash
        );

        let plain_prefixed = format!(
            "{STORED_BEARER_HASH_PREFIX}{}",
            ScimConnectionConfig::hash_secret("tok-a")
        );
        let cfg_plain = ScimConnectionConfig {
            bearer_token_hash: Some(plain_prefixed),
            ..base_cfg.clone()
        };
        assert_eq!(
            cfg_plain.verify_bearer_token_outcome("tok-a", Some("cur"), None),
            ScimBearerVerifyOutcome::MatchedNeedsRehash
        );
        assert_eq!(
            cfg_plain.verify_bearer_token_outcome("tok-a", None, None),
            ScimBearerVerifyOutcome::MatchedCurrent
        );

        let bare_prev = legacy_hash_bare("tok-b", "prev-sec");
        let cfg_bare = ScimConnectionConfig {
            bearer_token_hash: Some(bare_prev.clone()),
            ..base_cfg.clone()
        };
        assert_eq!(
            cfg_bare.verify_bearer_token_outcome(&bare_prev, Some("cur"), Some("prev-sec")),
            ScimBearerVerifyOutcome::Rejected
        );
        assert_eq!(
            cfg_bare.verify_bearer_token_outcome("tok-b", Some("cur"), Some("prev-sec")),
            ScimBearerVerifyOutcome::MatchedNeedsRehash
        );
        assert_eq!(
            cfg_bare.verify_bearer_token_outcome("wrong", Some("cur"), Some("prev-sec")),
            ScimBearerVerifyOutcome::Rejected
        );
        let cfg_bare_plain = ScimConnectionConfig {
            bearer_token_hash: Some(ScimConnectionConfig::hash_secret("tok-plain-bare")),
            ..base_cfg.clone()
        };
        assert_eq!(
            cfg_bare_plain.verify_bearer_token_outcome("tok-plain-bare", Some("cur"), None),
            ScimBearerVerifyOutcome::MatchedNeedsRehash
        );
        let cfg_bare_cur = ScimConnectionConfig {
            bearer_token_hash: Some(legacy_hash_bare("tok-cur-bare", "cur")),
            ..base_cfg.clone()
        };
        assert_eq!(
            cfg_bare_cur.verify_bearer_token_outcome("tok-cur-bare", Some("cur"), None),
            ScimBearerVerifyOutcome::MatchedNeedsRehash
        );

        let cfg_raw = ScimConnectionConfig {
            bearer_token_hash: Some("raw-legacy-token".to_string()),
            ..base_cfg
        };
        assert_eq!(
            cfg_raw.verify_bearer_token_outcome("raw-legacy-token", Some("cur"), None),
            ScimBearerVerifyOutcome::MatchedNeedsRehash
        );
        assert_eq!(
            cfg_raw.verify_bearer_token_outcome("raw-legacy-token", None, None),
            ScimBearerVerifyOutcome::MatchedCurrent
        );
        assert_eq!(
            cfg_raw.verify_bearer_token_outcome("wrong", Some("cur"), None),
            ScimBearerVerifyOutcome::Rejected
        );

        // extract_scim_account_email: userName email, primary, work fallback, first valid fallback, None
        assert_eq!(
            extract_scim_account_email(&serde_json::json!({ "userName": "direct@example.com" }))
                .as_deref(),
            Some("direct@example.com")
        );
        assert_eq!(
            extract_scim_account_email(&serde_json::json!({
                "userName": "jdoe",
                "emails": [
                    { "value": "other@example.com", "type": "home" },
                    { "value": "primary@example.com", "primary": true }
                ]
            }))
            .as_deref(),
            Some("primary@example.com")
        );
        assert_eq!(
            extract_scim_account_email(&serde_json::json!({
                "userName": "jdoe",
                "emails": [
                    { "value": "other@example.com", "type": "home" },
                    { "value": "work@example.com", "type": "work" }
                ]
            }))
            .as_deref(),
            Some("work@example.com")
        );
        assert_eq!(
            extract_scim_account_email(&serde_json::json!({
                "userName": "jdoe",
                "emails": [{ "value": "fallback@example.com", "type": "home" }]
            }))
            .as_deref(),
            Some("fallback@example.com")
        );
        assert!(extract_scim_account_email(&serde_json::json!({ "userName": "jdoe" })).is_none());

        // extract_scim_account_name: formatted, given+family, empty name->displayName, and None
        assert_eq!(
            extract_scim_account_name(&serde_json::json!({
                "name": { "formatted": "Dr. Ada" }
            }))
            .as_deref(),
            Some("Dr. Ada")
        );
        assert_eq!(
            extract_scim_account_name(&serde_json::json!({
                "name": { "givenName": "Ada", "familyName": "Lovelace" }
            }))
            .as_deref(),
            Some("Ada Lovelace")
        );
        assert_eq!(
            extract_scim_account_name(&serde_json::json!({
                "name": {},
                "displayName": "Fallback Name"
            }))
            .as_deref(),
            Some("Fallback Name")
        );
        assert!(extract_scim_account_name(&serde_json::json!({})).is_none());

        // extract_scim_phone_number: primary, work fallback, first fallback, None
        assert_eq!(
            extract_scim_phone_number(&serde_json::json!({
                "phoneNumbers": [{ "value": "+14155550111", "primary": true }]
            }))
            .as_deref(),
            Some("+14155550111")
        );
        assert_eq!(
            extract_scim_phone_number(&serde_json::json!({
                "phoneNumbers": [
                    { "value": "+14155550100", "type": "home" },
                    { "value": "+14155550199", "type": "work" }
                ]
            }))
            .as_deref(),
            Some("+14155550199")
        );
        assert_eq!(
            extract_scim_phone_number(&serde_json::json!({
                "phoneNumbers": [{ "value": "+14155550155", "type": "mobile" }]
            }))
            .as_deref(),
            Some("+14155550155")
        );
        assert!(extract_scim_phone_number(&serde_json::json!({})).is_none());

        // merge_scim_user_attributes: PUT + PATCH covering every attribute path & branch
        let mut seed = Map::new();
        seed.insert("displayName".into(), serde_json::json!("Old"));
        let put_merged = merge_scim_user_attributes(
            &seed,
            &serde_json::json!({
                "userName": "put@example.com",
                "externalId": "ext-put",
                "displayName": "Put Name"
            }),
            true,
        );
        assert_eq!(put_merged["userName"], serde_json::json!("put@example.com"));
        let merged = merge_scim_user_attributes(
            &seed,
            &serde_json::json!({
                "Operations": [
                    { "op": "remove", "path": "displayName" },
                    { "op": "replace", "path": "urn:ietf:params:scim:schemas:core:2.0:User:userName", "value": "u@b.test" },
                    { "op": "replace", "path": "externalId", "value": "ext-1" },
                    { "op": "replace", "path": "name.givenName", "value": "Init" },
                    { "op": "replace", "path": "name", "value": { "givenName": "A" } },
                    { "op": "replace", "path": "name.formatted", "value": "Ada L." },
                    { "op": "replace", "path": "name.givenName", "value": "Ada" },
                    { "op": "replace", "path": "name.familyName", "value": "Lovelace" },
                    { "op": "replace", "path": "name.givenName" },
                    { "op": "replace", "path": "emails", "value": [{ "value": "a@b.test" }] },
                    { "op": "replace", "path": "phoneNumbers", "value": [{ "value": "+123" }] },
                    { "op": "replace", "path": "emails[type eq \"work\"].value", "value": 99 },
                    { "op": "replace", "path": "emails[type eq \"work\"].value", "value": "work2@b.test" },
                    { "op": "replace", "path": "phoneNumbers[type eq \"work\"].value", "value": 42 },
                    { "op": "replace", "path": "phoneNumbers[type eq \"work\"].value", "value": "+15551234" },
                    { "op": "replace", "value": { "externalId": "ext-empty-path" } },
                    { "op": "replace", "value": "not-an-object" },
                    { "op": "replace", "path": "unknownAttr", "value": "ignored" }
                ]
            }),
            false,
        );
        assert_eq!(merged["displayName"], serde_json::Value::Null);
        assert_eq!(merged["externalId"], serde_json::json!("ext-empty-path"));
        assert_eq!(
            merged["emails"],
            serde_json::json!([
                { "value": "a@b.test" },
                { "value": "work2@b.test", "type": "work" }
            ])
        );
        // name was non-object edge + missing Operations
        let mut non_obj = Map::new();
        non_obj.insert("name".into(), serde_json::json!("plain"));
        let merged2 = merge_scim_user_attributes(
            &non_obj,
            &serde_json::json!({ "Operations": [{ "op": "replace", "path": "name.familyName", "value": "X" }] }),
            false,
        );
        assert_eq!(merged2["name"], serde_json::json!({ "familyName": "X" }));
        let merged_no_ops = merge_scim_user_attributes(&seed, &serde_json::json!({}), false);
        assert_eq!(merged_no_ops["displayName"], serde_json::json!("Old"));

        // parse_oauth_token_params: JSON, form-urlencoded, malformed JSON fallback, and param cap
        let parsed_json =
            parse_oauth_token_params(r#"{"grant_type":"client_credentials","n":123}"#)
                .unwrap_or_default();
        assert_eq!(
            parsed_json.get("grant_type").map(String::as_str),
            Some("client_credentials")
        );
        assert!(!parsed_json.contains_key("n"));
        let parsed_form = parse_oauth_token_params("grant_type=client_credentials&client_id=abc")
            .unwrap_or_default();
        assert_eq!(
            parsed_form.get("client_id").map(String::as_str),
            Some("abc")
        );
        let parsed_bad = parse_oauth_token_params("{not-json").unwrap_or_default();
        assert!(parsed_bad.contains_key("{not-json"));

        let too_many_form = (0..=SCIM_OAUTH_TOKEN_MAX_PARAMS)
            .map(|i| format!("k{i}=v{i}"))
            .collect::<Vec<_>>()
            .join("&");
        assert!(parse_oauth_token_params(&too_many_form).is_err());
        let too_many_json: serde_json::Map<String, serde_json::Value> = (0
            ..=SCIM_OAUTH_TOKEN_MAX_PARAMS)
            .map(|i| (format!("k{i}"), serde_json::json!("v")))
            .collect();
        assert!(
            parse_oauth_token_params(&serde_json::Value::Object(too_many_json).to_string())
                .is_err()
        );
    }

    #[test]
    fn scim_internal_oauth_filter_and_bulk_edge_branches() -> Result<(), Box<dyn std::error::Error>>
    {
        // requested_user_active edge branches (remember `.next_back()` scans in reverse).
        assert_eq!(
            requested_user_active(
                &serde_json::json!({
                    "Operations": [
                        { "op": "replace", "path": "a".repeat(257), "value": false },
                        { "op": "replace", "path": "active", "value": "maybe" },
                        { "op": "replace", "path": "active", "value": 123 }
                    ]
                }),
                false
            ),
            None
        );
        assert_eq!(
            requested_user_active(&serde_json::json!({ "active": "true" }), true),
            Some(true)
        );
        assert_eq!(
            requested_user_active(&serde_json::json!({ "active": "false" }), true),
            Some(false)
        );
        assert_eq!(
            requested_user_active(&serde_json::json!({ "active": true }), true),
            Some(true)
        );

        // token_client_credentials: body-only, missing creds, Basic + body secret conflict,
        // mismatched body client_id, malformed Basic, form_decode.
        assert!(token_client_credentials(&HeaderMap::new(), &HashMap::new()).is_err());
        let body_params = HashMap::from([
            ("client_id".to_string(), "cid".to_string()),
            ("client_secret".to_string(), "csec".to_string()),
        ]);
        assert!(matches!(
            token_client_credentials(&HeaderMap::new(), &body_params),
            Ok((ref cid, ref csec, false)) if cid == "cid" && csec == "csec"
        ));
        let mut bad_basic = HeaderMap::new();
        bad_basic.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Basic bm9jb2xvbg=="),
        );
        assert!(token_client_credentials(&bad_basic, &HashMap::new()).is_err());
        let mut basic_headers = HeaderMap::new();
        basic_headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_str(&format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode("my+id%201:sec%2Fret")
            ))?,
        );
        let conflict_params = HashMap::from([("client_secret".to_string(), "x".to_string())]);
        assert!(token_client_credentials(&basic_headers, &conflict_params).is_err());
        let mismatch_params = HashMap::from([("client_id".to_string(), "other".to_string())]);
        assert!(token_client_credentials(&basic_headers, &mismatch_params).is_err());
        let basic_creds = token_client_credentials(&basic_headers, &HashMap::new());
        assert!(matches!(
            basic_creds,
            Ok((ref cid, ref csec, true)) if cid == "my id 1" && csec == "sec/ret"
        ));
        assert_eq!(form_decode("a+b%20c").as_deref(), Some("a b c"));
        assert_eq!(form_decode("%ZZ"), None);
        assert_eq!(form_decode("%FF"), None);

        // unanswered_user_filter, listed_member_ids, js_truthy.
        let term_user = ScimFilterTerm {
            attribute: "username".to_string(),
            sub_attribute: None,
            value: serde_json::json!("a"),
        };
        let term_id = ScimFilterTerm {
            attribute: "id".to_string(),
            sub_attribute: None,
            value: serde_json::json!("b"),
        };
        assert_eq!(unanswered_user_filter(&[], true), None);
        assert_eq!(
            unanswered_user_filter(std::slice::from_ref(&term_user), true),
            None
        );
        assert!(unanswered_user_filter(&[term_user.clone(), term_id.clone()], true).is_some());
        assert_eq!(unanswered_user_filter(&[term_user, term_id], false), None);
        assert!(listed_member_ids(Some(&serde_json::json!([{ "value": "u1" }]))).is_ok());
        assert!(listed_member_ids(Some(&serde_json::json!(true))).is_err());
        assert!(listed_member_ids(Some(&serde_json::json!(42))).is_err());
        assert!(listed_member_ids(Some(&serde_json::json!("x"))).is_err());
        assert!(listed_member_ids(Some(&serde_json::json!({}))).is_err());
        assert!(listed_member_ids(Some(&serde_json::Value::Null))
            .map(|v| v.is_empty())
            .unwrap_or(false));

        // read_bulk_request & read_bulk_operation: all valid verbs + every error branch.
        assert_eq!(
            read_bulk_request(&serde_json::json!({
                "schemas": [SCIM_BULK_REQUEST_SCHEMA],
                "Operations": [
                    { "method": "POST", "path": "/Users", "bulkId": "b1", "data": { "userName": "a" } },
                    { "method": "PUT", "path": "/Users/1", "data": { "userName": "a" } },
                    { "method": "PATCH", "path": "/Users/1", "data": { "Operations": [] } },
                    { "method": "DELETE", "path": "/Users/1" }
                ]
            }))
            .ok()
            .map(|ops| ops.len()),
            Some(4)
        );
        assert!(read_bulk_request(&serde_json::json!({})).is_err());
        assert!(read_bulk_request(&serde_json::json!({
            "schemas": SCIM_BULK_REQUEST_SCHEMA
        }))
        .is_err());
        assert!(read_bulk_request(&serde_json::json!({
            "schemas": [SCIM_BULK_REQUEST_SCHEMA],
            "Operations": []
        }))
        .is_err());
        assert!(read_bulk_request(&serde_json::json!({
            "schemas": [SCIM_BULK_REQUEST_SCHEMA],
            "Operations": vec![serde_json::json!({}); SCIM_BULK_MAX_OPERATIONS + 1]
        }))
        .is_err());
        assert!(read_bulk_request(&serde_json::json!({
            "schemas": [SCIM_BULK_REQUEST_SCHEMA],
            "Operations": [{ "path": "/Users" }]
        }))
        .is_err());
        assert!(read_bulk_request(&serde_json::json!({
            "schemas": [SCIM_BULK_REQUEST_SCHEMA],
            "Operations": [{ "method": 123, "path": "/Users" }]
        }))
        .is_err());
        assert!(read_bulk_request(&serde_json::json!({
            "schemas": [SCIM_BULK_REQUEST_SCHEMA],
            "Operations": [{ "method": "GET", "path": "/Users" }]
        }))
        .is_err());
        assert!(read_bulk_request(&serde_json::json!({
            "schemas": [SCIM_BULK_REQUEST_SCHEMA],
            "Operations": [{ "method": "POST" }]
        }))
        .is_err());
        assert!(read_bulk_request(&serde_json::json!({
            "schemas": [SCIM_BULK_REQUEST_SCHEMA],
            "Operations": [{ "method": "POST", "path": "/Users" }]
        }))
        .is_err());
        assert!(read_bulk_request(&serde_json::json!({
            "schemas": [SCIM_BULK_REQUEST_SCHEMA],
            "Operations": [{ "method": "DELETE", "path": "/Users" }]
        }))
        .is_err());
        Ok(())
    }
}
