//! An Anthropic (Claude API) organization, read with an admin key (Node's
//! `AnthropicAdminClient` and `AnthropicConnector`): the messages usage report by day, model,
//! workspace, key and account, and the cost report by workspace and line, shared among the
//! usage of each model. The usage report counts no requests. Names replace Anthropic's ids
//! where the Admin API gives them: account emails, key names, workspace names.
//!
//! Contracts relied on, from Anthropic's Usage and Cost API: an admin key (`sk-ant-admin01-`) in
//! `x-api-key` with `anthropic-version: 2023-06-01`; `starting_at` / `ending_at` as RFC 3339;
//! `1d` buckets, at most 31 a page; pages followed with `page=next_page`; a cost `amount` is a
//! decimal string in CENTS of US dollars; lists are `{ data, has_more, last_id }` followed with
//! `after_id`, at most 1000 a page.

use std::collections::HashMap;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use ou_security_connectors::ConnectorTransport;
use serde_json::{Map, Value};

use super::error::LlmProviderError;
use super::http::{build_query_string, read_array, ProviderClient};
use super::usage::{
    allocate, day_from_iso_time, read_count, read_text, CostLine, TokenType, UsageFetch,
    UsageRecord, UsageWindow,
};

/// Anthropic's API (`ANTHROPIC_API_BASE_URL`).
pub const ANTHROPIC_API_BASE_URL: &str = "https://api.anthropic.com/v1";
/// The API's version (`ANTHROPIC_API_VERSION`).
pub const ANTHROPIC_API_VERSION: &str = "2023-06-01";
/// The default workspace has no id in the reports (`ANTHROPIC_DEFAULT_WORKSPACE_NAME`).
pub const ANTHROPIC_DEFAULT_WORKSPACE_NAME: &str = "Default workspace";
/// The most buckets a report page holds.
const PAGE_LIMIT: &str = "31";
/// The most pages one read follows.
const MAX_PAGES: usize = 50;
/// The most items a list page holds.
const LIST_PAGE_LIMIT: &str = "1000";
/// The most list pages one read follows.
const MAX_LIST_PAGES: usize = 20;

/// Why an admin key is refused before Anthropic is asked (`validateAdminKey`).
pub fn validate_admin_key(admin_key: &str) -> Result<(), String> {
    let key = admin_key.trim();
    if key.is_empty() {
        return Err("Admin key is required.".to_string());
    }
    if key.starts_with("sk-ant-api") {
        return Err("This is a Claude API key. Reading usage and costs needs an Anthropic admin key, which starts with sk-ant-admin01-.".to_string());
    }
    if !key.starts_with("sk-ant-admin") {
        return Err("An Anthropic admin key starts with sk-ant-admin01-. Create one in the Claude Console under Settings, Admin keys.".to_string());
    }
    Ok(())
}

/// The admin API, for one key.
pub fn client<'a>(
    transport: &'a dyn ConnectorTransport,
    admin_key: &str,
    timeout: Option<Duration>,
    base_url: Option<&str>,
) -> ProviderClient<'a> {
    ProviderClient {
        transport,
        base_url: base_url.unwrap_or(ANTHROPIC_API_BASE_URL).to_string(),
        headers: vec![
            ("x-api-key", admin_key.trim().to_string()),
            ("anthropic-version", ANTHROPIC_API_VERSION.to_string()),
            ("Accept", "application/json".to_string()),
        ],
        timeout,
        provider_title: "Anthropic",
        secret_values: vec![admin_key.to_string()],
        requests: 0,
    }
}

/// `at` as JavaScript's `toISOString` writes it.
fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Day buckets of message usage for `[start, end)` (`listUsageBuckets`).
///
/// # Errors
///
/// Anthropic's refusal.
pub async fn list_usage_buckets(
    client: &mut ProviderClient<'_>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<Vec<Map<String, Value>>, LlmProviderError> {
    let params = [
        ("starting_at", iso(start)),
        ("ending_at", iso(end)),
        ("bucket_width", "1d".to_string()),
        ("group_by[]", "model".to_string()),
        ("group_by[]", "workspace_id".to_string()),
        ("group_by[]", "api_key_id".to_string()),
        ("group_by[]", "account_id".to_string()),
        ("limit", PAGE_LIMIT.to_string()),
    ];
    client
        .list_report_buckets(
            "/organizations/usage_report/messages",
            &params,
            MAX_PAGES,
            "usage report request",
        )
        .await
}

/// Day buckets of cost for `[start, end)`, by workspace and description (`listCostBuckets`).
///
/// # Errors
///
/// Anthropic's refusal.
pub async fn list_cost_buckets(
    client: &mut ProviderClient<'_>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<Vec<Map<String, Value>>, LlmProviderError> {
    let params = [
        ("starting_at", iso(start)),
        ("ending_at", iso(end)),
        ("bucket_width", "1d".to_string()),
        ("group_by[]", "workspace_id".to_string()),
        ("group_by[]", "description".to_string()),
        ("limit", PAGE_LIMIT.to_string()),
    ];
    client
        .list_report_buckets(
            "/organizations/cost_report",
            &params,
            MAX_PAGES,
            "cost report request",
        )
        .await
}

/// One row of the usage report: a day bucket and group, with Anthropic's ids
/// (`AnthropicUsageRow`).
#[derive(Debug, Clone, PartialEq)]
pub struct UsageRow {
    /// Its UTC day.
    pub day: DateTime<Utc>,
    /// The model.
    pub model: String,
    /// The workspace's id; `""` for the default workspace.
    pub workspace_id: String,
    /// The key's id.
    pub api_key_id: String,
    /// The account's id.
    pub account_id: String,
    /// Input tokens not read from or written to the cache.
    pub uncached_input_tokens: f64,
    /// Input tokens read from the cache.
    pub cache_read_tokens: f64,
    /// Input tokens written to the cache, for five minutes or an hour.
    pub cache_write_tokens: f64,
    /// Output tokens.
    pub output_tokens: f64,
}

/// The usage report's rows (`readUsageRows`).
pub fn read_usage_rows(buckets: &[Map<String, Value>]) -> Vec<UsageRow> {
    let mut rows = Vec::new();
    for bucket in buckets {
        let Some(day) = day_from_iso_time(bucket.get("starting_at")) else {
            continue;
        };
        for raw in read_array(bucket.get("results")) {
            let Some(result) = raw.as_object() else {
                continue;
            };
            let cache_creation = result.get("cache_creation").and_then(Value::as_object);
            let creation =
                |key: &str| read_count(cache_creation.and_then(|creation| creation.get(key)));
            rows.push(UsageRow {
                day,
                model: read_text(result.get("model")),
                workspace_id: read_text(result.get("workspace_id")),
                api_key_id: read_text(result.get("api_key_id")),
                account_id: read_text(result.get("account_id")),
                uncached_input_tokens: read_count(result.get("uncached_input_tokens")),
                cache_read_tokens: read_count(result.get("cache_read_input_tokens")),
                cache_write_tokens: creation("ephemeral_5m_input_tokens")
                    + creation("ephemeral_1h_input_tokens"),
                output_tokens: read_count(result.get("output_tokens")),
            });
        }
    }
    rows
}

/// A key's name, and the user it acts as when it is bound to one (`AnthropicApiKeyInfo`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApiKeyInfo {
    /// Its name.
    pub name: String,
    /// The user it acts as; `""` for none.
    pub principal_user_id: String,
}

/// The names that replace Anthropic's ids, as far as they were read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Names {
    /// Account id to email.
    pub user_emails: HashMap<String, String>,
    /// Key id to name and the user it acts as.
    pub api_keys: HashMap<String, ApiKeyInfo>,
    /// Workspace id to name.
    pub workspaces: HashMap<String, String>,
}

/// The workspace `id` names: its name, else the id; the default workspace has none
/// (`workspaceName`).
fn workspace_name(names: &Names, id: &str) -> String {
    if id.is_empty() {
        return ANTHROPIC_DEFAULT_WORKSPACE_NAME.to_string();
    }
    names
        .workspaces
        .get(id)
        .cloned()
        .unwrap_or_else(|| id.to_string())
}

/// Usage rows with Anthropic's ids turned into names, and the cost shared among them
/// (`toRecords`): every input token, uncached, read from and written to the cache; no
/// requests, which the usage report does not count.
pub fn to_records(usage: &[UsageRow], cost_lines: &[CostLine], names: &Names) -> Vec<UsageRecord> {
    let records: Vec<UsageRecord> = usage
        .iter()
        .map(|row| {
            let key = names.api_keys.get(&row.api_key_id);
            let person_id = if row.account_id.is_empty() {
                key.map(|key| key.principal_user_id.clone())
                    .unwrap_or_default()
            } else {
                row.account_id.clone()
            };
            let person = if person_id.is_empty() {
                String::new()
            } else {
                names
                    .user_emails
                    .get(&person_id)
                    .cloned()
                    .unwrap_or(person_id)
            };
            let api_key = if row.api_key_id.is_empty() {
                String::new()
            } else {
                key.map(|key| key.name.clone())
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| row.api_key_id.clone())
            };
            UsageRecord {
                day: row.day,
                model: row.model.clone(),
                person,
                project: workspace_name(names, &row.workspace_id),
                api_key,
                input_tokens: row.uncached_input_tokens
                    + row.cache_read_tokens
                    + row.cache_write_tokens,
                output_tokens: row.output_tokens,
                cache_read_tokens: row.cache_read_tokens,
                cache_write_tokens: row.cache_write_tokens,
                requests: None,
                cost_usd: None,
            }
        })
        .collect();
    let cost_lines: Vec<CostLine> = cost_lines
        .iter()
        .map(|line| CostLine {
            project: workspace_name(names, &line.project),
            ..line.clone()
        })
        .collect();
    allocate(&records, &cost_lines)
}

/// The cost report's token types (`COST_TOKEN_TYPES`).
fn cost_token_type(token_type: &str) -> Option<TokenType> {
    match token_type {
        "uncached_input_tokens" => Some(TokenType::Input),
        "output_tokens" => Some(TokenType::Output),
        "cache_read_input_tokens" => Some(TokenType::CacheRead),
        "cache_creation.ephemeral_5m_input_tokens" | "cache_creation.ephemeral_1h_input_tokens" => {
            Some(TokenType::CacheWrite)
        }
        _ => None,
    }
}

/// The cost report's lines (`readCostLines`): `amount` is in cents, "123.45" is $1.23; a line
/// that is not a model's tokens is kept whole under its description.
pub fn read_cost_lines(buckets: &[Map<String, Value>]) -> Vec<CostLine> {
    let mut lines = Vec::new();
    for bucket in buckets {
        let Some(day) = day_from_iso_time(bucket.get("starting_at")) else {
            continue;
        };
        for raw in read_array(bucket.get("results")) {
            let Some(result) = raw.as_object() else {
                continue;
            };
            let currency = read_text(result.get("currency")).to_uppercase();
            let cents = read_text(result.get("amount"))
                .parse::<f64>()
                .unwrap_or(f64::NAN);
            if !cents.is_finite() || cents == 0.0 {
                continue;
            }
            if !currency.is_empty() && currency != "USD" {
                continue;
            }
            let token_type = (read_text(result.get("cost_type")) == "tokens")
                .then(|| cost_token_type(&read_text(result.get("token_type"))))
                .flatten();
            let description = [
                read_text(result.get("description")),
                read_text(result.get("cost_type")),
            ]
            .into_iter()
            .find(|text| !text.is_empty())
            .unwrap_or_else(|| "Anthropic".to_string());
            lines.push(CostLine {
                day,
                project: read_text(result.get("workspace_id")),
                model: if token_type.is_some() {
                    read_text(result.get("model"))
                } else {
                    String::new()
                },
                token_type,
                cost_usd: cents / 100.0,
                description,
            });
        }
    }
    lines
}

/// What a test of an Anthropic admin key reads (`AnthropicConnector.testConnection`): the
/// window's usage, then its cost - one after the other, as Anthropic asks about a request a
/// second.
///
/// # Errors
///
/// Anthropic's refusal.
pub async fn read_test_window(
    client: &mut ProviderClient<'_>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<Vec<UsageRecord>, LlmProviderError> {
    let usage = list_usage_buckets(client, start, end).await?;
    let costs = list_cost_buckets(client, start, end).await?;
    Ok(to_records(
        &read_usage_rows(&usage),
        &read_cost_lines(&costs),
        &Names::default(),
    ))
}

/// Every item of a list endpoint, followed with `after_id=last_id` (`listAll`).
async fn list_all(
    client: &mut ProviderClient<'_>,
    path: &str,
    step: &str,
    extra: &[(&str, String)],
) -> Result<Vec<Map<String, Value>>, LlmProviderError> {
    let mut items = Vec::new();
    let mut after_id = String::new();
    for _ in 0..MAX_LIST_PAGES {
        let mut query: Vec<(&str, String)> = vec![("limit", LIST_PAGE_LIMIT.to_string())];
        query.extend_from_slice(extra);
        query.push(("after_id", after_id.clone()));
        let response = client.get(path, &build_query_string(&query), step).await?;
        for item in read_array(response.get("data")) {
            items.push(item.as_object().cloned().unwrap_or_default());
        }
        let last_id = read_text(response.get("last_id"));
        if response.get("has_more") != Some(&Value::Bool(true))
            || last_id.is_empty()
            || last_id == after_id
        {
            return Ok(items);
        }
        after_id = last_id;
    }
    Ok(items)
}

/// Account id to email (`listUserEmails`).
async fn list_user_emails(
    client: &mut ProviderClient<'_>,
) -> Result<HashMap<String, String>, LlmProviderError> {
    let users = list_all(client, "/organizations/users", "users request", &[]).await?;
    Ok(users
        .iter()
        .filter_map(|user| {
            let id = read_text(user.get("id"));
            let email = Some(read_text(user.get("email")))
                .filter(|email| !email.is_empty())
                .unwrap_or_else(|| read_text(user.get("name")));
            (!id.is_empty() && !email.is_empty()).then_some((id, email))
        })
        .collect())
}

/// Key id to name, and the user it acts as (`listApiKeys`).
async fn list_api_keys(
    client: &mut ProviderClient<'_>,
) -> Result<HashMap<String, ApiKeyInfo>, LlmProviderError> {
    let keys = list_all(client, "/organizations/api_keys", "API keys request", &[]).await?;
    Ok(keys
        .iter()
        .filter_map(|key| {
            let id = read_text(key.get("id"));
            if id.is_empty() {
                return None;
            }
            let principal = key.get("principal").and_then(Value::as_object);
            let principal_text = |name: &str| read_text(principal.and_then(|p| p.get(name)));
            let name = read_text(key.get("name"));
            let info = ApiKeyInfo {
                name: if name.is_empty() { id.clone() } else { name },
                principal_user_id: if principal_text("type") == "user_actor" {
                    principal_text("user_id")
                } else {
                    String::new()
                },
            };
            Some((id, info))
        })
        .collect())
}

/// Workspace id to name (`listWorkspaceNames`).
async fn list_workspace_names(
    client: &mut ProviderClient<'_>,
) -> Result<HashMap<String, String>, LlmProviderError> {
    let workspaces = list_all(
        client,
        "/organizations/workspaces",
        "workspaces request",
        &[("include_archived", "true".to_string())],
    )
    .await?;
    Ok(workspaces
        .iter()
        .filter_map(|workspace| {
            let id = read_text(workspace.get("id"));
            let name = read_text(workspace.get("name"));
            (!id.is_empty()).then(|| {
                let name = if name.is_empty() { id.clone() } else { name };
                (id, name)
            })
        })
        .collect())
}

/// The names Anthropic gives its ids, one list after the other.
async fn read_names(client: &mut ProviderClient<'_>) -> Result<Names, LlmProviderError> {
    let user_emails = list_user_emails(client).await?;
    let api_keys = list_api_keys(client).await?;
    let workspaces = list_workspace_names(client).await?;
    Ok(Names {
        user_emails,
        api_keys,
        workspaces,
    })
}

/// The usage of every day in `window` (`AnthropicConnector.fetchUsage`): the usage, then the
/// cost - one after the other, as Anthropic asks about a request a second - and the names it
/// gives its ids.
///
/// # Errors
///
/// Anthropic's refusal of a report. A failure to read the names leaves Anthropic's ids, and a
/// warning.
pub async fn fetch_usage(
    client: &mut ProviderClient<'_>,
    window: UsageWindow,
) -> Result<UsageFetch, LlmProviderError> {
    let usage = list_usage_buckets(client, window.start_day, window.end_day).await?;
    let costs = list_cost_buckets(client, window.start_day, window.end_day).await?;
    let mut warnings = Vec::new();
    let names = match read_names(client).await {
        Ok(names) => names,
        Err(_) => {
            warnings.push(
                "Some workspace, key or people names could not be read, so Anthropic's ids are shown instead."
                    .to_string(),
            );
            Names::default()
        }
    };
    Ok(UsageFetch {
        records: to_records(&read_usage_rows(&usage), &read_cost_lines(&costs), &names),
        request_count: client.requests,
        warnings,
        resources: None,
    })
}

#[cfg(test)]
#[path = "anthropic_coverage_tests.rs"]
mod coverage_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn buckets(value: Value) -> Vec<Map<String, Value>> {
        value
            .as_array()
            .map(|buckets| {
                buckets
                    .iter()
                    .filter_map(|bucket| bucket.as_object().cloned())
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn only_an_admin_key_is_taken() {
        assert!(validate_admin_key("sk-ant-admin01-abc").is_ok());
        assert_eq!(
            validate_admin_key("sk-ant-api03-abc").err().as_deref(),
            Some("This is a Claude API key. Reading usage and costs needs an Anthropic admin key, which starts with sk-ant-admin01-.")
        );
        assert!(validate_admin_key("").is_err());
        assert!(validate_admin_key("sk-abc").is_err());
    }

    #[test]
    fn usage_is_every_input_token_and_cost_is_in_cents() {
        let rows = read_usage_rows(&buckets(json!([{
            "starting_at": "2026-12-10T00:00:00Z",
            "results": [{
                "model": "claude-opus-5-5", "workspace_id": null, "api_key_id": "apikey_1",
                "account_id": "user_1", "uncached_input_tokens": 100, "cache_read_input_tokens": 50,
                "cache_creation": { "ephemeral_5m_input_tokens": 10, "ephemeral_1h_input_tokens": 5 },
                "output_tokens": 40
            }]
        }])));
        let usage = to_records(&rows, &[], &Names::default());
        assert_eq!(usage.len(), 1);
        assert_eq!(usage[0].input_tokens, 165.0);
        assert_eq!(usage[0].cache_write_tokens, 15.0);
        assert_eq!(usage[0].project, ANTHROPIC_DEFAULT_WORKSPACE_NAME);
        assert_eq!(usage[0].requests, None);
        let lines = read_cost_lines(&buckets(json!([{
            "starting_at": "2026-12-10T00:00:00Z",
            "results": [
                { "workspace_id": null, "cost_type": "tokens", "token_type": "output_tokens",
                  "model": "claude-opus-5-5", "amount": "123.45", "currency": "USD",
                  "description": "Claude Opus 5.5 Usage - Output Tokens" },
                { "workspace_id": null, "cost_type": "web_search", "amount": "10", "currency": "USD" }
            ]
        }])));
        assert_eq!(lines.len(), 2);
        assert!((lines[0].cost_usd - 1.2345).abs() < 1e-9);
        assert_eq!(lines[0].token_type, Some(TokenType::Output));
        assert_eq!(lines[1].model, "");
        assert_eq!(lines[1].description, "web_search");
        let records = to_records(&rows, &lines, &Names::default());
        assert_eq!(records.len(), 2);
        assert!((records[0].cost_usd.unwrap_or(0.0) - 1.2345).abs() < 1e-9);
        // The line kept whole is in the default workspace too.
        assert_eq!(records[1].project, ANTHROPIC_DEFAULT_WORKSPACE_NAME);
    }

    #[test]
    fn names_replace_anthropics_ids_and_a_key_acts_as_its_user() {
        let rows = read_usage_rows(&buckets(json!([{
            "starting_at": "2026-12-10T00:00:00Z",
            "results": [
                { "model": "claude-opus-5-5", "workspace_id": "wrkspc_1", "api_key_id": "apikey_1",
                  "account_id": "user_1", "uncached_input_tokens": 10 },
                { "model": "claude-opus-5-5", "workspace_id": "wrkspc_1", "api_key_id": "apikey_2",
                  "uncached_input_tokens": 10 },
                { "model": "claude-opus-5-5", "workspace_id": "wrkspc_9", "api_key_id": "apikey_9",
                  "uncached_input_tokens": 10 }
            ]
        }])));
        let names = Names {
            user_emails: [
                ("user_1".to_string(), "ada@example.com".to_string()),
                ("user_2".to_string(), "grace@example.com".to_string()),
            ]
            .into_iter()
            .collect(),
            api_keys: [(
                "apikey_2".to_string(),
                ApiKeyInfo {
                    name: "ci".to_string(),
                    principal_user_id: "user_2".to_string(),
                },
            )]
            .into_iter()
            .collect(),
            workspaces: [("wrkspc_1".to_string(), "Shop".to_string())]
                .into_iter()
                .collect(),
        };
        let records = to_records(&rows, &[], &names);
        let read: Vec<(&str, &str, &str)> = records
            .iter()
            .map(|record| {
                (
                    record.person.as_str(),
                    record.project.as_str(),
                    record.api_key.as_str(),
                )
            })
            .collect();
        assert_eq!(
            read,
            vec![
                ("ada@example.com", "Shop", "apikey_1"),
                ("grace@example.com", "Shop", "ci"),
                ("", "wrkspc_9", "apikey_9"),
            ]
        );
    }
}
