//! `ExternalMcpServer` (`ExternalMcpServerService.onBeforeCreate` and `onBeforeUpdate`): a
//! project's MCP server is saved only with settings OneUptime can use - a URL it may reach,
//! an authentication it knows with what it needs, a Runner proxy it can read and a tool call
//! timeout in range - its values trimmed, the sign-ins of other authentications cleared, and
//! no more than [`MAX_EXTERNAL_MCP_SERVERS_PER_PROJECT`] in a project.

use async_trait::async_trait;
use ou_crypto::{decrypt_with_rotation, ENCRYPTED_VALUE_PREFIX};
use ou_db_pg::{
    CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate, PgRow,
    UpdateBy,
};
use serde_json::{json, Map, Value};

use super::id_in;
use crate::external_mcp::limits::MAX_EXTERNAL_MCP_SERVERS_PER_PROJECT;
use crate::external_mcp::runner_proxy::{
    extract_runner_proxy_config, ExtractedProxyConfig, RUNNER_PROXY_METADATA_KEY,
};
use crate::external_mcp::settings::{
    read_headers, server_url_problem, sign_in_problem, tool_call_timeout_problem,
    ExternalMcpServerAuthType,
};
use crate::llm::is_js_white_space;

/// A project with as many MCP servers as it may have (`EXTERNAL_MCP_SERVER_LIMIT_MESSAGE`).
pub fn external_mcp_server_limit_message() -> String {
    format!("A project can have at most {MAX_EXTERNAL_MCP_SERVERS_PER_PROJECT} MCP servers. Remove one you no longer use first.")
}

/// Headers given as text that is not JSON.
pub const EXTERNAL_MCP_SERVER_HEADERS_NOT_JSON_MESSAGE: &str =
    "Headers must be a JSON object of header names and values.";

/// An authentication OneUptime does not know.
pub const EXTERNAL_MCP_SERVER_AUTH_TYPE_MESSAGE: &str =
    "Authentication must be None, BearerToken, Headers or OAuthClientCredentials.";

/// The columns that hold a secret (`SECRET_COLUMNS`).
const SECRET_COLUMNS: [&str; 3] = ["bearerToken", "headers", "oauthClientSecret"];

/// OAuth's settings other than its secret (`OAUTH_SETTING_COLUMNS`).
const OAUTH_SETTING_COLUMNS: [&str; 4] = [
    "oauthTokenUrl",
    "oauthClientId",
    "oauthScope",
    "oauthAudience",
];

/// The columns a connection is made with (`CONNECTION_COLUMNS`).
const CONNECTION_COLUMNS: [&str; 9] = [
    "url",
    "authType",
    "bearerToken",
    "headers",
    "oauthClientSecret",
    "oauthTokenUrl",
    "oauthClientId",
    "oauthScope",
    "oauthAudience",
];

/// Every column of a sign-in (`ALL_AUTH_COLUMNS`).
const ALL_AUTH_COLUMNS: [&str; 7] = [
    "bearerToken",
    "headers",
    "oauthClientSecret",
    "oauthTokenUrl",
    "oauthClientId",
    "oauthScope",
    "oauthAudience",
];

/// The columns an authentication keeps (`COLUMNS_OF_AUTH_TYPE`).
fn columns_of_auth_type(auth_type: ExternalMcpServerAuthType) -> &'static [&'static str] {
    match auth_type {
        ExternalMcpServerAuthType::None => &[],
        ExternalMcpServerAuthType::BearerToken => &["bearerToken"],
        ExternalMcpServerAuthType::Headers => &["headers"],
        ExternalMcpServerAuthType::OAuthClientCredentials => &[
            "oauthClientSecret",
            "oauthTokenUrl",
            "oauthClientId",
            "oauthScope",
            "oauthAudience",
        ],
    }
}

/// Whether `data` gives `column` a value (`data[column] !== undefined && data[column] !== null`).
fn is_given(data: &Map<String, Value>, column: &str) -> bool {
    data.get(column).is_some_and(|value| !value.is_null())
}

/// `readWrite`: the values of a write as they are kept - text trimmed, headers given as text
/// read as JSON, an empty scope or audience none, and a tool call timeout given as digits a
/// number.
pub fn read_write(data: &mut Map<String, Value>) -> Result<(), DbError> {
    for column in [
        "name",
        "url",
        "bearerToken",
        "oauthClientSecret",
        "oauthTokenUrl",
        "oauthClientId",
        "oauthScope",
        "oauthAudience",
    ] {
        if let Some(Value::String(text)) = data.get_mut(column) {
            let trimmed = text.trim_matches(is_js_white_space);
            if trimmed.len() != text.len() {
                *text = trimmed.to_string();
            }
        }
    }
    if let Some(Value::String(text)) = data.get("headers") {
        let parsed = serde_json::from_str::<Value>(text).map_err(|_| {
            DbError::BadData(EXTERNAL_MCP_SERVER_HEADERS_NOT_JSON_MESSAGE.to_string())
        })?;
        data.insert("headers".to_string(), parsed);
    }
    for column in ["oauthScope", "oauthAudience"] {
        if data.get(column) == Some(&json!("")) {
            data.insert(column.to_string(), Value::Null);
        }
    }
    read_tool_call_timeout_write(data);
    Ok(())
}

/// `readToolCallTimeoutWrite`: a timeout given as text - empty is none, digits a number.
pub fn read_tool_call_timeout_write(data: &mut Map<String, Value>) {
    let Some(Value::String(raw)) = data.get("toolCallTimeoutInSeconds") else {
        return;
    };
    let trimmed = raw.trim_matches(is_js_white_space);
    if trimmed.is_empty() {
        data.insert("toolCallTimeoutInSeconds".to_string(), Value::Null);
        return;
    }
    if !trimmed.bytes().all(|byte| byte.is_ascii_digit()) {
        return;
    }
    // `Number.isSafeInteger`.
    if let Some(parsed) = trimmed
        .parse::<u64>()
        .ok()
        .filter(|parsed| *parsed <= (1_u64 << 53) - 1)
    {
        data.insert("toolCallTimeoutInSeconds".to_string(), json!(parsed));
    }
}

/// `storeHeadersTrimmed`: the headers kept as they are sent - each name and value trimmed,
/// those with both - and the Runner proxy settings beside them, as read.
pub fn store_headers_trimmed(data: &mut Map<String, Value>) {
    if !is_given(data, "headers") {
        return;
    }
    let headers = data.get("headers");
    let proxy = extract_runner_proxy_config(headers);
    let mut trimmed: Map<String, Value> = read_headers(headers)
        .into_iter()
        .map(|(name, value)| (name, Value::String(value)))
        .collect();
    if let ExtractedProxyConfig::Valid(config) = proxy {
        trimmed.insert(RUNNER_PROXY_METADATA_KEY.to_string(), config.to_value());
    }
    data.insert("headers".to_string(), Value::Object(trimmed));
}

/// `getSettingsProblem`: what is wrong with the settings, in Node's order - the URL, the
/// authentication, the Runner proxy, the timeout, then the sign-in.
pub fn settings_problem(settings: &Map<String, Value>) -> Option<String> {
    if let Some(problem) = server_url_problem(settings.get("url")) {
        return Some(problem);
    }
    if is_given(settings, "authType")
        && ExternalMcpServerAuthType::of(settings.get("authType")).is_none()
    {
        return Some(EXTERNAL_MCP_SERVER_AUTH_TYPE_MESSAGE.to_string());
    }
    if let ExtractedProxyConfig::Invalid(error) =
        extract_runner_proxy_config(settings.get("headers"))
    {
        return Some(error);
    }
    if let Some(problem) = tool_call_timeout_problem(settings.get("toolCallTimeoutInSeconds")) {
        return Some(problem);
    }
    sign_in_problem(settings, false)
}

/// `clearOtherSignIns`: the sign-in columns of other authentications cleared - the headers
/// column keeping only the Runner proxy settings, when it holds some.
pub fn clear_other_sign_ins(data: &mut Map<String, Value>) {
    let Some(auth_type) = ExternalMcpServerAuthType::of(data.get("authType")) else {
        return;
    };
    let kept = columns_of_auth_type(auth_type);
    let preserved_proxy = extract_runner_proxy_config(data.get("headers"));
    for column in ALL_AUTH_COLUMNS {
        if kept.contains(&column) {
            continue;
        }
        if let ("headers", ExtractedProxyConfig::Valid(config)) = (column, &preserved_proxy) {
            let mut headers = Map::new();
            headers.insert(RUNNER_PROXY_METADATA_KEY.to_string(), config.to_value());
            data.insert("headers".to_string(), Value::Object(headers));
            continue;
        }
        data.insert(column.to_string(), Value::Null);
    }
}

/// A stored server's headers as Node reads them: each value decrypted.
fn decrypted_headers(ctx: &HookContext<'_>, row: &mut PgRow) {
    let Some(Value::Object(headers)) = row.get_mut("headers") else {
        return;
    };
    for value in headers.values_mut() {
        if let Value::String(text) = value {
            if text.trim().starts_with(ENCRYPTED_VALUE_PREFIX) {
                if let Ok(plain) =
                    decrypt_with_rotation(text.trim(), ctx.service.encryption_secret(), None)
                {
                    *text = plain;
                }
            }
        }
    }
}

/// The hooks of `ExternalMcpServer` (`ExternalMcpServerService`).
#[derive(Debug, Clone, Copy, Default)]
pub struct ExternalMcpServerHooks;

#[async_trait]
impl ModelHooks for ExternalMcpServerHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        if !is_given(data, "authType") {
            data.insert("authType".to_string(), json!("None"));
        }
        read_write(data)?;
        if let Some(problem) = settings_problem(data) {
            return Err(DbError::BadData(problem));
        }
        store_headers_trimmed(data);
        clear_other_sign_ins(data);
        if let Some(project_id) = id_in(data, "projectId") {
            let mut query = Map::new();
            query.insert("projectId".to_string(), json!(project_id));
            let count = ctx
                .service
                .count_by(ctx.table, query, None, &InteractionProps::root(), false)
                .await?;
            if count.count >= MAX_EXTERNAL_MCP_SERVERS_PER_PROJECT.unsigned_abs() {
                return Err(DbError::BadData(external_mcp_server_limit_message()));
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // A secret left empty keeps the stored one: the form never shows it.
        for column in SECRET_COLUMNS {
            let is_empty = match update_by.data.get(column) {
                Some(Value::String(text)) => text.is_empty(),
                Some(Value::Null) => true,
                Some(Value::Object(entries)) => column == "headers" && entries.is_empty(),
                _ => false,
            };
            if is_empty {
                update_by.data.remove(column);
            }
        }
        if update_by.data.contains_key("toolCallTimeoutInSeconds") {
            read_tool_call_timeout_write(&mut update_by.data);
            if let Some(problem) =
                tool_call_timeout_problem(update_by.data.get("toolCallTimeoutInSeconds"))
            {
                return Err(DbError::BadData(problem));
            }
        }
        let touches_connection = CONNECTION_COLUMNS
            .iter()
            .any(|column| update_by.data.contains_key(*column));
        if !touches_connection {
            return Ok(OnUpdate::new(update_by));
        }
        read_write(&mut update_by.data)?;
        let select: Map<String, Value> = std::iter::once("_id")
            .chain(CONNECTION_COLUMNS)
            .map(|column| (column.to_string(), Value::Bool(true)))
            .collect();
        let servers = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        for mut server in servers {
            decrypted_headers(&ctx, &mut server);
            let merged: Map<String, Value> = CONNECTION_COLUMNS
                .iter()
                .map(|column| {
                    let value = match update_by.data.get(*column) {
                        Some(value) => value.clone(),
                        None => server.get(*column).cloned().unwrap_or(Value::Null),
                    };
                    (column.to_string(), value)
                })
                .filter(|(_, value)| !value.is_null())
                .collect();
            if let Some(problem) = settings_problem(&merged) {
                return Err(DbError::BadData(problem));
            }
        }
        store_headers_trimmed(&mut update_by.data);
        clear_other_sign_ins(&mut update_by.data);
        Ok(OnUpdate::new(update_by))
    }
}
