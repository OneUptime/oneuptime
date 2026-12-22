//! SCIM 2.0 response builders, error formatting, and RFC 7644 §3.7 bulk operations.

use super::*;
use crate::caller::{thrown_error, Caller, Session};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_auth::oidc::is_valid_email;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{DatabaseRequestType, DbError, RbacEngine};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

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

/// Formats an RFC 7644 SCIM error response with `application/scim+json`.
pub fn scim_error_response(status: StatusCode, scim_type: Option<&str>, detail: &str) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, SCIM_CONTENT_TYPE)],
        Json(scim_error_body(status, scim_type, detail)),
    )
        .into_response()
}

/// An RFC 7644 SCIM error (`generateSCIMErrorResponse`): what a refused
/// request answers, and what a failed Bulk operation carries.
fn scim_error_body(status: StatusCode, scim_type: Option<&str>, detail: &str) -> serde_json::Value {
    let mut body = serde_json::json!({
        "schemas": [SCIM_ERROR_SCHEMA],
        "status": status.as_u16().to_string(),
        "detail": detail,
    });
    if let Some(st) = scim_type {
        body["scimType"] = serde_json::Value::String(st.to_string());
    }
    body
}

/// A SCIM operation that failed, as Node answers the error it failed with
/// (`getScimErrorStatus`): a route answers it, and a Bulk operation carries
/// it as its result.
#[derive(Debug)]
pub(crate) struct ScimFailure {
    pub(crate) status: StatusCode,
    pub(crate) scim_type: Option<&'static str>,
    pub(crate) detail: String,
}

impl ScimFailure {
    /// `BadRequestException`: `400`, `invalidValue`.
    pub(crate) fn bad_request(detail: &str) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            scim_type: Some("invalidValue"),
            detail: detail.to_string(),
        }
    }

    /// `Conflict` (`409`, `scimType: "uniqueness"`, `#14489` #6).
    pub(crate) fn conflict(detail: &str) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            scim_type: Some("uniqueness"),
            detail: detail.to_string(),
        }
    }

    /// `NotFoundException`: `404`.
    pub(crate) fn not_found(detail: &str) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            scim_type: None,
            detail: detail.to_string(),
        }
    }

    /// A refusal below the plan SCIM needs: `402`.
    pub(crate) fn below_plan(detail: &str) -> Self {
        Self {
            status: StatusCode::PAYMENT_REQUIRED,
            scim_type: None,
            detail: detail.to_string(),
        }
    }

    /// Server error: `500`, in Node's words for any unexpected error
    /// ([`SCIM_INTERNAL_ERROR_MESSAGE`]); `why` is logged, never answered.
    pub(crate) fn internal(why: &str) -> Self {
        tracing::error!(why, "A SCIM request failed.");
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            scim_type: None,
            detail: SCIM_INTERNAL_ERROR_MESSAGE.to_string(),
        }
    }

    pub(crate) fn body(&self) -> serde_json::Value {
        scim_error_body(self.status, self.scim_type, &self.detail)
    }

    pub(crate) fn into_response(self) -> Response {
        scim_error_response(self.status, self.scim_type, &self.detail)
    }
}

pub(crate) fn scim_json_response(status: StatusCode, body: serde_json::Value) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, SCIM_CONTENT_TYPE)],
        Json(body),
    )
        .into_response()
}

/// Why a SCIM request without `Bearer ` credentials is refused.
pub(crate) const BEARER_REQUIRED: &str = "Bearer token is required for SCIM authentication";

/// Why a SCIM request is refused whose credentials no connection at that id
/// takes: a malformed id, a missing connection and wrong credentials alike.
pub(crate) const NO_CONNECTION_TAKES_THEM: &str =
    "Invalid bearer token or SCIM configuration not found";

/// Why an access token is refused once its client secret is gone.
pub(crate) const ACCESS_TOKEN_SECRET_ENDED: &str = "The client secret this access token was issued with has expired, or is no longer one of the connection's secrets. Request a new access token with a current client secret.";

/// A SCIM `401` (`sendScimError`), naming the scheme to authenticate with.
pub(crate) fn scim_unauthorized(detail: &str) -> Response {
    let mut response = scim_error_response(StatusCode::UNAUTHORIZED, None, detail);
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Bearer realm=\"OneUptime SCIM\""),
    );
    response
}

#[derive(Debug)]
pub(crate) struct TokenRefusal {
    status: StatusCode,
    error: &'static str,
    description: &'static str,
}

/// A request that is not one (`400`).
pub(crate) const fn bad_token_request(
    error: &'static str,
    description: &'static str,
) -> TokenRefusal {
    TokenRefusal {
        status: StatusCode::BAD_REQUEST,
        error,
        description,
    }
}

/// One description for every client that is not one: it tells a guesser nothing.
pub(crate) const INVALID_CLIENT: TokenRefusal = TokenRefusal {
    status: StatusCode::UNAUTHORIZED,
    error: "invalid_client",
    description: "The client ID is not a SCIM connection's, or the client secret is not one of its secrets, or that secret has expired.",
};

/// What Node answers when issuing the token itself fails (`500`).
pub(crate) const SERVER_ERROR: TokenRefusal = TokenRefusal {
    status: StatusCode::INTERNAL_SERVER_ERROR,
    error: "server_error",
    description: "OneUptime could not issue an access token. Try again.",
};

/// Reads the OAuth `client_id` and `client_secret` from `Authorization: Basic` or the form body.
pub(crate) fn token_client_credentials(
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
                status: StatusCode::UNAUTHORIZED,
                error: "invalid_client",
                description: "Authenticate the client: HTTP Basic with the client ID and secret, or client_id and client_secret in the body.",
            }),
        };
    };
    if body_client_secret.is_some() {
        return Err(bad_token_request(
            "invalid_request",
            "Authenticate the client with HTTP Basic or with client_id and client_secret in the body, not both.",
        ));
    }
    let decoded = String::from_utf8_lossy(&node_base64_decode(encoded)).into_owned();
    let (client_id, client_secret) = decoded
        .split_once(':')
        .and_then(|(id, secret)| Some((form_decode(id)?, form_decode(secret)?)))
        .ok_or(INVALID_CLIENT)?;
    if body_client_id.is_some_and(|id| *id != client_id) {
        return Err(bad_token_request(
            "invalid_request",
            "The client_id in the body is not the one HTTP Basic names.",
        ));
    }
    Ok((client_id, client_secret, true))
}

/// `Buffer.from(text, "base64")`: Node reads both base64 alphabets, skips every
/// other character, stops at the first `=` and drops the bits left over.
pub(super) fn node_base64_decode(text: &str) -> Vec<u8> {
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
pub(super) fn form_decode(value: &str) -> Option<String> {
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
/// refusal's error and why, a `401` naming the Basic scheme to a client that
/// authenticated with it.
pub(crate) fn token_response(result: Result<String, (TokenRefusal, bool)>) -> Response {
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
        Err((refusal, via_basic)) => (
            refusal.status,
            serde_json::json!({
                "error": refusal.error,
                "error_description": refusal.description
            }),
            via_basic && refusal.status == StatusCode::UNAUTHORIZED,
        ),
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

/// user": an identity provider looking up a user it has not created yet must
/// get none, or it goes on to update somebody else.
pub(crate) fn unanswered_user_filter(
    terms: &[ScimFilterTerm],
    is_status_page: bool,
) -> Option<&'static str> {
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

/// Why a group filter is not answered, or `None` when it is: OneUptime filters
/// groups by `displayName`, `id`, and `members` - or `members.value`, or
/// `members[value eq "..."]` (`GROUP_FILTER_ATTRIBUTES`). Any other filter is
/// invalid, never "every group": an identity provider takes the single group
/// that matches as its own.
pub(crate) fn unanswered_group_filter(terms: &[ScimFilterTerm]) -> Option<&'static str> {
    let is_answered = |term: &ScimFilterTerm| match term.sub_attribute.as_deref() {
        None => {
            ["displayname", "id", "members", "members.value"].contains(&term.attribute.as_str())
        }
        Some(part) => term.attribute == "members" && part == "value",
    };
    let answered = terms.iter().all(is_answered);
    (!answered).then_some("OneUptime filters groups by displayName, id and members.")
}

pub(crate) const PROJECT_USER_NOT_FOUND: &str = "User not found or not part of this project";

/// Node's 404 for a group the project's connection does not hold.
pub(crate) const PROJECT_GROUP_NOT_FOUND: &str = "Group not found or not part of this project";

const MEMBERS_NOT_A_LIST: &str =
    "members must be a list of members, as in [{\"value\": \"<user id>\"}]";

/// The user ids a group's POST or PUT lists (`data["members"] || []`): a
/// list of members, or no members when it sends none.
pub(crate) fn listed_member_ids(
    members: Option<&serde_json::Value>,
) -> Result<Vec<String>, ScimFailure> {
    match members {
        Some(serde_json::Value::Array(members)) => Ok(member_ids_of(members)),
        Some(value) if js_truthy(value) => Err(ScimFailure::bad_request(MEMBERS_NOT_A_LIST)),
        _ => Ok(Vec::new()),
    }
}

/// Whether JavaScript reads `value` as true (`Boolean(value)`).
fn js_truthy(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => false,
        serde_json::Value::Bool(flag) => *flag,
        serde_json::Value::Number(number) => number.as_f64() != Some(0.0),
        serde_json::Value::String(text) => !text.is_empty(),
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => true,
    }
}

// ============================================================================
// SCIM Bulk (RFC 7644 §3.7)
// ============================================================================

/// The most operations one Bulk request may hold (`validateBulkRequest(body,
/// 1000)`), as the ServiceProviderConfig says.
pub const SCIM_BULK_MAX_OPERATIONS: usize = 1000;

/// The schema a Bulk request names.
pub(super) const SCIM_BULK_REQUEST_SCHEMA: &str =
    "urn:ietf:params:scim:api:messages:2.0:BulkRequest";

/// The schema a Bulk response names.
pub(crate) const SCIM_BULK_RESPONSE_SCHEMA: &str =
    "urn:ietf:params:scim:api:messages:2.0:BulkResponse";

/// The methods a Bulk operation may have, as Node lists them.
const SCIM_BULK_METHODS: [&str; 4] = ["POST", "PUT", "PATCH", "DELETE"];

/// What one Bulk operation does, and to which resource.
#[derive(Debug, Clone, Copy)]
pub(crate) enum BulkAction<'a> {
    Create,
    Replace(&'a str),
    Patch(&'a str),
    Delete(&'a str),
}

/// One operation of a Bulk request, as `validateBulkRequest` and
/// `parseBulkOperationPath` read it.
#[derive(Debug)]
pub(crate) struct BulkOperation<'a> {
    /// Its method, in upper case, as its result names it.
    pub(crate) method: &'static str,
    pub(crate) resource_type: &'a str,
    pub(crate) action: BulkAction<'a>,
    pub(crate) bulk_id: Option<&'a serde_json::Value>,
    pub(crate) data: &'a serde_json::Value,
}

/// What a Bulk operation that succeeded answers.
#[derive(Debug)]
pub(crate) struct BulkDone {
    pub(crate) status: &'static str,
    pub(crate) location: String,
    pub(crate) response: Option<serde_json::Value>,
}

/// object, or whose method or path is something other than text: those are
/// refused here as having no method or path, or an invalid one.
pub(crate) fn read_bulk_request(
    body: &serde_json::Value,
) -> Result<Vec<BulkOperation<'_>>, String> {
    let names_bulk_request = match body.get("schemas") {
        Some(serde_json::Value::Array(schemas)) => schemas
            .iter()
            .any(|schema| schema.as_str() == Some(SCIM_BULK_REQUEST_SCHEMA)),
        Some(serde_json::Value::String(schemas)) => schemas.contains(SCIM_BULK_REQUEST_SCHEMA),
        _ => false,
    };
    if !names_bulk_request {
        return Err(format!(
            "Invalid or missing schema. Expected {SCIM_BULK_REQUEST_SCHEMA}"
        ));
    }
    let Some(serde_json::Value::Array(operations)) = body.get("Operations") else {
        return Err("Operations array is required".to_string());
    };
    if operations.is_empty() {
        return Err("At least one operation is required".to_string());
    }
    if operations.len() > SCIM_BULK_MAX_OPERATIONS {
        return Err(format!(
            "Too many operations. Maximum allowed is {SCIM_BULK_MAX_OPERATIONS}"
        ));
    }
    operations
        .iter()
        .zip(1..)
        .map(|(operation, number)| read_bulk_operation(operation, number))
        .collect()
}

/// The `number`th operation of a Bulk request, or why it is refused.
fn read_bulk_operation(
    operation: &serde_json::Value,
    number: usize,
) -> Result<BulkOperation<'_>, String> {
    let Some(method) = operation.get("method").filter(|method| js_truthy(method)) else {
        return Err(format!("Operation {number}: method is required"));
    };
    let written = method
        .as_str()
        .map_or_else(|| method.to_string(), ToString::to_string);
    let upper = method.as_str().map(str::to_uppercase);
    let Some(name) = SCIM_BULK_METHODS
        .into_iter()
        .find(|name| upper.as_deref() == Some(*name))
    else {
        return Err(format!(
            "Operation {number}: invalid method '{written}'. Must be one of: {}",
            SCIM_BULK_METHODS.join(", ")
        ));
    };
    let Some(path) = operation
        .get("path")
        .and_then(serde_json::Value::as_str)
        .filter(|path| !path.is_empty())
    else {
        return Err(format!("Operation {number}: path is required"));
    };
    let data = operation.get("data").filter(|data| js_truthy(data));
    if name != "DELETE" && data.is_none() {
        return Err(format!(
            "Operation {number}: data is required for {name} operations"
        ));
    }
    let (resource_type, resource_id) = parse_bulk_operation_path(path);
    let action = match (name, resource_id) {
        ("POST", _) => BulkAction::Create,
        (_, None) => {
            return Err(format!(
                "Operation {number}: resource ID is required in path for {written} operations"
            ));
        }
        ("PUT", Some(id)) => BulkAction::Replace(id),
        ("PATCH", Some(id)) => BulkAction::Patch(id),
        (_, Some(id)) => BulkAction::Delete(id),
    };
    Ok(BulkOperation {
        method: name,
        resource_type,
        action,
        bulk_id: operation.get("bulkId"),
        data: data.unwrap_or(&serde_json::Value::Null),
    })
}

/// A Bulk operation's path, `/<resource type>/<id>`: its resource type and
/// id (`parseBulkOperationPath`), an empty id being none.
fn parse_bulk_operation_path(path: &str) -> (&str, Option<&str>) {
    let path = path.strip_prefix('/').unwrap_or(path);
    match path.split_once('/') {
        None => (path, None),
        Some((resource_type, rest)) => {
            let id = rest.split_once('/').map_or(rest, |(id, _)| id);
            (resource_type, Some(id).filter(|id| !id.is_empty()))
        }
    }
}

/// The caller's project, as `getAuthorizedConnection` asks for it before it reads
/// anything of the connection: `getUserMiddleware`, then
/// `CommonAPI.assertAuthenticatedProjectPrincipal` (a member of the project the
/// request names, or its API key).
pub(crate) async fn callers_project(caller: &Caller) -> Result<(Session, String), Response> {
    let session = caller.session().await?;
    let project = session
        .assert_authenticated_project_principal()?
        .to_string();
    Ok((session, project))
}

/// master admin is spared. The connection is already known to be the caller's
/// project's, and neither table scopes its rows by labels or owners, so a write the
/// check allows is a write of that connection.
pub(crate) fn may_update(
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
/// secret's hash, and the current one's as the previous while it still works. When
/// each stops working is OneUptime's to write (`ServerSetColumns`), so not asked of
/// the person.
pub(crate) fn rotated_secret_columns(
    new_hash: &str,
    live_current_hash: Option<String>,
) -> serde_json::Map<String, serde_json::Value> {
    serde_json::Map::from_iter([
        (
            "oauthClientSecretHash".to_string(),
            serde_json::Value::String(new_hash.to_string()),
        ),
        (
            "oauthPreviousClientSecretHash".to_string(),
            live_current_hash.map_or(serde_json::Value::Null, serde_json::Value::String),
        ),
    ])
}

/// Extracts the account email from a SCIM User resource (`ProjectSCIMUserResource.getAccountEmail`,
/// `#14489` #4): `userName` when it is a valid email address, else primary -> work -> first
/// valid entry in `emails`.
pub(crate) fn extract_scim_account_email(body: &Value) -> Option<String> {
    if let Some(u) = body.get("userName").and_then(Value::as_str).map(str::trim) {
        if u.len() <= 254 && is_valid_email(u) {
            return Some(u.to_ascii_lowercase());
        }
    }
    let emails = body.get("emails").and_then(Value::as_array)?;
    let valid_val = |entry: &Value| -> Option<String> {
        let v = entry.get("value").and_then(Value::as_str)?.trim();
        (v.len() <= 254 && is_valid_email(v)).then(|| v.to_ascii_lowercase())
    };
    emails
        .iter()
        .find(|e| e.get("primary").and_then(Value::as_bool) == Some(true))
        .and_then(valid_val)
        .or_else(|| {
            emails
                .iter()
                .find(|e| {
                    e.get("type")
                        .and_then(Value::as_str)
                        .is_some_and(|t| t.eq_ignore_ascii_case("work"))
                })
                .and_then(valid_val)
        })
        .or_else(|| emails.iter().find_map(valid_val))
}

/// Extracts the account display name from a SCIM User resource (`ProjectSCIMUserResource.getAccountName`,
/// `#14489` #3, #12): `name.formatted`, else `name.givenName` + `name.familyName`, else `displayName`.
pub(crate) fn extract_scim_account_name(body: &Value) -> Option<String> {
    if let Some(name_obj) = body.get("name").and_then(Value::as_object) {
        if let Some(formatted) = name_obj
            .get("formatted")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(formatted.to_string());
        }
        let parts: Vec<&str> = ["givenName", "familyName"]
            .into_iter()
            .filter_map(|k| {
                name_obj
                    .get(k)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .collect();
        if !parts.is_empty() {
            return Some(parts.join(" "));
        }
    }
    body.get("displayName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Extracts the primary / work / first phone number from SCIM `phoneNumbers` (`#14489` #3).
pub(crate) fn extract_scim_phone_number(body: &Value) -> Option<String> {
    let phones = body.get("phoneNumbers").and_then(Value::as_array)?;
    let read_val = |entry: &Value| -> Option<String> {
        entry
            .get("value")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(30).collect())
    };
    phones
        .iter()
        .find(|p| p.get("primary").and_then(Value::as_bool) == Some(true))
        .and_then(read_val)
        .or_else(|| {
            phones
                .iter()
                .find(|p| {
                    p.get("type")
                        .and_then(Value::as_str)
                        .is_some_and(|t| t.eq_ignore_ascii_case("work"))
                })
                .and_then(read_val)
        })
        .or_else(|| phones.iter().find_map(read_val))
}

fn apply_scim_user_attribute(
    attrs: &mut Map<String, Value>,
    path_raw: &str,
    value: Option<&Value>,
    is_remove: bool,
) {
    let path = strip_core_urn_prefix(&path_raw.trim().to_ascii_lowercase());
    let set_or_remove = |map: &mut Map<String, Value>, key: &str, val: Option<&Value>| {
        if is_remove {
            map.remove(key);
        } else if let Some(v) = val {
            map.insert(key.to_string(), v.clone());
        }
    };
    match path.as_str() {
        "username" => set_or_remove(attrs, "userName", value),
        "externalid" => set_or_remove(attrs, "externalId", value),
        "displayname" => set_or_remove(attrs, "displayName", value),
        "name" => set_or_remove(attrs, "name", value),
        "name.formatted" | "name.givenname" | "name.familyname" => {
            let sub = match path.as_str() {
                "name.formatted" => "formatted",
                "name.givenname" => "givenName",
                _ => "familyName",
            };
            let name_map = attrs
                .entry("name".to_string())
                .or_insert_with(|| Value::Object(Map::new()));
            if let Some(obj) = name_map.as_object_mut() {
                set_or_remove(obj, sub, value);
            }
        }
        "emails" => set_or_remove(attrs, "emails", value),
        "phonenumbers" => set_or_remove(attrs, "phoneNumbers", value),
        p if p.starts_with("emails[") => {
            if let Some(email_str) = value.and_then(Value::as_str) {
                attrs.insert(
                    "emails".to_string(),
                    serde_json::json!([{ "value": email_str, "type": "work", "primary": true }]),
                );
            }
        }
        p if p.starts_with("phonenumbers[") => {
            if let Some(phone_str) = value.and_then(Value::as_str) {
                attrs.insert(
                    "phoneNumbers".to_string(),
                    serde_json::json!([{ "value": phone_str, "type": "work", "primary": true }]),
                );
            }
        }
        _ => {}
    }
}

/// What a `PUT` - the whole person: what it leaves out is gone - or a `PATCH` makes of the
/// attributes the connection has of them (`readScimUserResource`, `applyScimUserPatch`). A
/// `PATCH` with no `Operations` sends attributes to replace.
pub(crate) fn merge_scim_user_attributes(
    existing: &Map<String, Value>,
    body: &Value,
    is_put: bool,
) -> Map<String, Value> {
    let mut attrs = match is_put {
        true => Map::new(),
        false => existing.clone(),
    };
    if is_put {
        for key in [
            "userName",
            "externalId",
            "displayName",
            "name",
            "emails",
            "phoneNumbers",
        ] {
            if let Some(v) = body.get(key) {
                attrs.insert(key.to_string(), v.clone());
            }
        }
        return attrs;
    }
    if let Some(ops) = body.get("Operations").and_then(Value::as_array) {
        for op in ops {
            let op_name = op
                .get("op")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let is_remove = op_name == "remove";
            let path = op.get("path").and_then(Value::as_str).unwrap_or("");
            let val = op.get("value");
            if path.is_empty() {
                if let Some(obj) = val.and_then(Value::as_object) {
                    for (k, v) in obj {
                        apply_scim_user_attribute(&mut attrs, k, Some(v), is_remove);
                    }
                }
            } else {
                apply_scim_user_attribute(&mut attrs, path, val, is_remove);
            }
        }
    } else {
        for (key, value) in body.as_object().into_iter().flatten() {
            apply_scim_user_attribute(&mut attrs, key, Some(value), false);
        }
    }
    attrs
}

/// Builds a paginated RFC 7644 `ListResponse` (`startIndex`, `count`, `itemsPerPage`, `#14489` #12).
pub(crate) fn paginate_scim_list(
    items: Vec<Value>,
    start_index: Option<i64>,
    count: Option<i64>,
) -> Value {
    let total = items.len();
    let start_1 = start_index.unwrap_or(1).max(1) as usize;
    let skip = start_1.saturating_sub(1);
    let page: Vec<Value> = match count {
        Some(c) if c <= 0 => Vec::new(),
        Some(c) => items.into_iter().skip(skip).take(c as usize).collect(),
        None => items.into_iter().skip(skip).collect(),
    };
    serde_json::json!({
        "schemas": [SCIM_LIST_SCHEMA],
        "totalResults": total,
        "startIndex": start_1,
        "itemsPerPage": page.len(),
        "Resources": page,
    })
}

/// Parses `/scim/oauth/token` body accepting either JSON or `application/x-www-form-urlencoded`
/// (`#14489` #12).
pub(crate) fn parse_oauth_token_params(body: &str) -> HashMap<String, String> {
    let trimmed = body.trim();
    if trimmed.starts_with('{') {
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed) {
            return map
                .into_iter()
                .filter_map(|(k, v)| match v {
                    Value::String(s) => Some((k, s)),
                    _ => None,
                })
                .collect();
        }
    }
    url::form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect()
}

/// Full RFC 7643 `ServiceProviderConfig` payload matching Node (`#14489` #12).
pub(crate) fn scim_service_provider_config_json(base_url: &str) -> Value {
    serde_json::json!({
        "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ServiceProviderConfig"],
        "patch": { "supported": true },
        "bulk": {
            "supported": true,
            "maxOperations": SCIM_BULK_MAX_OPERATIONS,
            "maxPayloadSize": 1048576
        },
        "filter": { "supported": true, "maxResults": 200 },
        "changePassword": { "supported": false },
        "sort": { "supported": false },
        "etag": { "supported": false },
        "authenticationSchemes": [
            {
                "type": "oauthbearertoken",
                "name": "OAuth Bearer Token",
                "description": "Authentication scheme using the OAuth Bearer Token Standard",
                "primary": true
            }
        ],
        "meta": {
            "resourceType": "ServiceProviderConfig",
            "location": format!("{base_url}/ServiceProviderConfig")
        }
    })
}

/// Full RFC 7643 `Schemas` list payload matching Node (`#14489` #12).
pub(crate) fn scim_schemas_json(base_url: &str, is_status_page: bool) -> Value {
    let mut resources = vec![serde_json::json!({
        "id": SCIM_USER_SCHEMA,
        "name": "User",
        "description": "User Account",
        "attributes": [
            { "name": "userName", "type": "string", "multiValued": false, "required": true, "caseExact": false, "mutability": "readWrite", "returned": "default", "uniqueness": "server" },
            { "name": "displayName", "type": "string", "multiValued": false, "required": false, "mutability": "readWrite", "returned": "default" },
            { "name": "active", "type": "boolean", "multiValued": false, "required": false, "mutability": "readWrite", "returned": "default" },
            { "name": "emails", "type": "complex", "multiValued": true, "required": false, "mutability": "readWrite", "returned": "default" },
            { "name": "name", "type": "complex", "multiValued": false, "required": false, "mutability": "readWrite", "returned": "default" },
            { "name": "phoneNumbers", "type": "complex", "multiValued": true, "required": false, "mutability": "readWrite", "returned": "default" }
        ],
        "meta": {
            "resourceType": "Schema",
            "location": format!("{base_url}/Schemas/{SCIM_USER_SCHEMA}")
        }
    })];
    if !is_status_page {
        resources.push(serde_json::json!({
            "id": SCIM_GROUP_SCHEMA,
            "name": "Group",
            "description": "Group",
            "attributes": [
                { "name": "displayName", "type": "string", "multiValued": false, "required": true, "mutability": "readWrite", "returned": "default" },
                { "name": "members", "type": "complex", "multiValued": true, "required": false, "mutability": "readWrite", "returned": "default" }
            ],
            "meta": {
                "resourceType": "Schema",
                "location": format!("{base_url}/Schemas/{SCIM_GROUP_SCHEMA}")
            }
        }));
    }
    paginate_scim_list(resources, None, None)
}

/// Full RFC 7643 `ResourceTypes` list payload matching Node (`#14489` #12).
pub(crate) fn scim_resource_types_json(base_url: &str, is_status_page: bool) -> Value {
    let mut resources = vec![serde_json::json!({
        "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ResourceType"],
        "id": "User",
        "name": "User",
        "endpoint": "/Users",
        "description": "User Account",
        "schema": SCIM_USER_SCHEMA,
        "meta": {
            "resourceType": "ResourceType",
            "location": format!("{base_url}/ResourceTypes/User")
        }
    })];
    if !is_status_page {
        resources.push(serde_json::json!({
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ResourceType"],
            "id": "Group",
            "name": "Group",
            "endpoint": "/Groups",
            "description": "Group",
            "schema": SCIM_GROUP_SCHEMA,
            "meta": {
                "resourceType": "ResourceType",
                "location": format!("{base_url}/ResourceTypes/Group")
            }
        }));
    }
    paginate_scim_list(resources, None, None)
}
