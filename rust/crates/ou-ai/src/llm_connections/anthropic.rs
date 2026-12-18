//! An Anthropic (Claude API) organization, read with an admin key (Node's
//! `AnthropicAdminClient` and `AnthropicConnector`): the messages usage report by day, model,
//! workspace, key and account, and the cost report by workspace and line, shared among the
//! usage of each model. The usage report counts no requests.
//!
//! Contracts relied on, from Anthropic's Usage and Cost API: an admin key (`sk-ant-admin01-`) in
//! `x-api-key` with `anthropic-version: 2023-06-01`; `starting_at` / `ending_at` as RFC 3339;
//! `1d` buckets, at most 31 a page; pages followed with `page=next_page`; a cost `amount` is a
//! decimal string in CENTS of US dollars.

use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use ou_security_connectors::ConnectorTransport;
use serde_json::{Map, Value};

use super::error::LlmProviderError;
use super::http::{read_array, ProviderClient};
use super::usage::{
    allocate, day_from_iso_time, read_count, read_text, CostLine, TokenType, UsageRecord,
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

/// The workspace a record is in: its id, or the default workspace (`workspaceName` with no names
/// read).
fn workspace(id: String) -> String {
    if id.is_empty() {
        ANTHROPIC_DEFAULT_WORKSPACE_NAME.to_string()
    } else {
        id
    }
}

/// The usage report's rows as records (`readUsageRows` and `toRecords` with no names read):
/// every input token, uncached, read from and written to the cache; no requests.
pub fn read_usage(buckets: &[Map<String, Value>]) -> Vec<UsageRecord> {
    let mut records = Vec::new();
    for bucket in buckets {
        let Some(day) = day_from_iso_time(bucket.get("starting_at")) else {
            continue;
        };
        for raw in read_array(bucket.get("results")) {
            let Some(result) = raw.as_object() else {
                continue;
            };
            let cache_creation = result.get("cache_creation").and_then(Value::as_object);
            let uncached = read_count(result.get("uncached_input_tokens"));
            let cache_read = read_count(result.get("cache_read_input_tokens"));
            let cache_write = read_count(
                cache_creation.and_then(|creation| creation.get("ephemeral_5m_input_tokens")),
            ) + read_count(
                cache_creation.and_then(|creation| creation.get("ephemeral_1h_input_tokens")),
            );
            records.push(UsageRecord {
                day,
                model: read_text(result.get("model")),
                person: read_text(result.get("account_id")),
                project: workspace(read_text(result.get("workspace_id"))),
                api_key: read_text(result.get("api_key_id")),
                input_tokens: uncached + cache_read + cache_write,
                output_tokens: read_count(result.get("output_tokens")),
                cache_read_tokens: cache_read,
                cache_write_tokens: cache_write,
                requests: None,
                cost_usd: None,
            });
        }
    }
    records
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
                project: workspace(read_text(result.get("workspace_id"))),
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
    Ok(allocate(&read_usage(&usage), &read_cost_lines(&costs)))
}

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
        let usage = read_usage(&buckets(json!([{
            "starting_at": "2026-12-10T00:00:00Z",
            "results": [{
                "model": "claude-opus-5-5", "workspace_id": null, "api_key_id": "apikey_1",
                "account_id": "user_1", "uncached_input_tokens": 100, "cache_read_input_tokens": 50,
                "cache_creation": { "ephemeral_5m_input_tokens": 10, "ephemeral_1h_input_tokens": 5 },
                "output_tokens": 40
            }]
        }])));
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
        let records = allocate(&usage, &lines);
        assert_eq!(records.len(), 2);
        assert!((records[0].cost_usd.unwrap_or(0.0) - 1.2345).abs() < 1e-9);
    }
}
