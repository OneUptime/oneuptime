//! An OpenAI organization, read with an admin key (Node's `OpenAIAdminClient` and
//! `OpenAIConnector`): the completions usage report by day, model, project, key and person, and
//! the costs report by project and line item, shared among the usage of each model.
//!
//! Contracts relied on, from OpenAI's API reference: an admin key in
//! `Authorization: Bearer sk-admin-...`; `start_time` inclusive and `end_time` exclusive, in Unix
//! seconds; `bucket_width=1d` with at most 31 buckets a page; lists as `name[]=value`; pages are
//! `{ data: [{ start_time, end_time, results }], has_more, next_page }` followed with
//! `page=next_page`.

use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_security_connectors::ConnectorTransport;
use serde_json::{Map, Value};

use super::error::LlmProviderError;
use super::http::{read_array, ProviderClient};
use super::usage::{
    allocate, day_from_unix_seconds, read_count, read_text, token_type_of_cost_line, CostLine,
    UsageRecord,
};

/// OpenAI's API (`OPENAI_API_BASE_URL`).
pub const OPENAI_API_BASE_URL: &str = "https://api.openai.com/v1";
/// The most buckets a usage or costs page holds.
const PAGE_LIMIT: &str = "31";
/// The most pages one read follows.
const MAX_PAGES: usize = 50;

/// Why an admin key is refused before OpenAI is asked (`validateAdminKey`): the usage and costs
/// API takes an admin key, and the keys people have to hand are project keys.
pub fn validate_admin_key(admin_key: &str) -> Result<(), String> {
    let key = admin_key.trim();
    if key.is_empty() {
        return Err("Admin key is required.".to_string());
    }
    if key.starts_with("sk-proj-") || key.starts_with("sk-svcacct-") {
        return Err("This is a project API key. Reading usage and costs needs an OpenAI admin key, which starts with sk-admin-.".to_string());
    }
    if !key.starts_with("sk-admin-") {
        return Err("An OpenAI admin key starts with sk-admin-. Create one under Settings, Organization, Admin keys.".to_string());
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
        base_url: base_url.unwrap_or(OPENAI_API_BASE_URL).to_string(),
        headers: vec![
            ("Authorization", format!("Bearer {}", admin_key.trim())),
            ("Accept", "application/json".to_string()),
        ],
        timeout,
        provider_title: "OpenAI",
        secret_values: vec![admin_key.to_string()],
        requests: 0,
    }
}

/// Every day bucket of completions usage for `[start, end)`, grouped by model, project, key and
/// user (`listUsageBuckets`).
///
/// # Errors
///
/// OpenAI's refusal.
pub async fn list_completions_buckets(
    client: &mut ProviderClient<'_>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<Vec<Map<String, Value>>, LlmProviderError> {
    let params = [
        ("start_time", start.timestamp().to_string()),
        ("end_time", end.timestamp().to_string()),
        ("bucket_width", "1d".to_string()),
        ("group_by[]", "model".to_string()),
        ("group_by[]", "project_id".to_string()),
        ("group_by[]", "api_key_id".to_string()),
        ("group_by[]", "user_id".to_string()),
        ("limit", PAGE_LIMIT.to_string()),
    ];
    client
        .list_report_buckets(
            "/organization/usage/completions",
            &params,
            MAX_PAGES,
            "completions usage request",
        )
        .await
}

/// Every day bucket of costs for `[start, end)`, by project and line item (`listCostBuckets`).
///
/// # Errors
///
/// OpenAI's refusal.
pub async fn list_cost_buckets(
    client: &mut ProviderClient<'_>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<Vec<Map<String, Value>>, LlmProviderError> {
    let params = [
        ("start_time", start.timestamp().to_string()),
        ("end_time", end.timestamp().to_string()),
        ("bucket_width", "1d".to_string()),
        ("group_by[]", "project_id".to_string()),
        ("group_by[]", "line_item".to_string()),
        ("limit", PAGE_LIMIT.to_string()),
    ];
    client
        .list_report_buckets("/organization/costs", &params, MAX_PAGES, "costs request")
        .await
}

/// The usage report's rows as records, one per day bucket and group (`readUsageRows` and
/// `toRecords` with no names read): OpenAI's `input_tokens` already counts cached and
/// cache-write tokens.
pub fn read_usage(buckets: &[Map<String, Value>]) -> Vec<UsageRecord> {
    let mut records = Vec::new();
    for bucket in buckets {
        let Some(day) = day_from_unix_seconds(bucket.get("start_time")) else {
            continue;
        };
        for raw in read_array(bucket.get("results")) {
            let Some(result) = raw.as_object() else {
                continue;
            };
            let cache_write = match read_count(result.get("input_cache_write_tokens")) {
                written if written > 0.0 => written,
                _ => {
                    read_count(result.get("input_cache_write_30m_tokens"))
                        + read_count(result.get("input_cache_write_12h_tokens"))
                }
            };
            records.push(UsageRecord {
                day,
                model: read_text(result.get("model")),
                person: read_text(result.get("user_id")),
                project: read_text(result.get("project_id")),
                api_key: read_text(result.get("api_key_id")),
                input_tokens: read_count(result.get("input_tokens")),
                output_tokens: read_count(result.get("output_tokens")),
                cache_read_tokens: read_count(result.get("input_cached_tokens")),
                cache_write_tokens: cache_write,
                requests: Some(read_count(result.get("num_model_requests"))),
                cost_usd: None,
            });
        }
    }
    records
}

/// The costs report's lines (`readCostLines`): a line item reads "<model>, <what>"; one without
/// a comma is not a model's tokens, and is kept whole under its own name. Every OpenAI cost is
/// in US dollars; anything else is not added in.
pub fn read_cost_lines(buckets: &[Map<String, Value>]) -> Vec<CostLine> {
    let mut lines = Vec::new();
    for bucket in buckets {
        let Some(day) = day_from_unix_seconds(bucket.get("start_time")) else {
            continue;
        };
        for raw in read_array(bucket.get("results")) {
            let Some(result) = raw.as_object() else {
                continue;
            };
            let amount = result.get("amount").and_then(Value::as_object);
            let currency =
                read_text(amount.and_then(|amount| amount.get("currency"))).to_lowercase();
            let value = match amount.and_then(|amount| amount.get("value")) {
                Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
                Some(Value::String(text)) => text.trim().parse::<f64>().unwrap_or(f64::NAN),
                _ => f64::NAN,
            };
            if !value.is_finite() || value == 0.0 {
                continue;
            }
            if !currency.is_empty() && currency != "usd" {
                continue;
            }
            let line_item = read_text(result.get("line_item"));
            let (model, what) = match line_item.find(',') {
                Some(comma) if comma > 0 => (
                    line_item[..comma].trim().to_string(),
                    line_item[comma + 1..].trim().to_string(),
                ),
                _ => (String::new(), String::new()),
            };
            lines.push(CostLine {
                day,
                project: read_text(result.get("project_id")),
                token_type: (!model.is_empty())
                    .then(|| token_type_of_cost_line(&what))
                    .flatten(),
                model,
                cost_usd: value,
                description: if line_item.is_empty() {
                    "OpenAI".to_string()
                } else {
                    line_item
                },
            });
        }
    }
    lines
}

/// What a test of an OpenAI admin key reads (`OpenAIConnector.testConnection`): the window's
/// completions usage and costs, the cost shared among the usage.
///
/// # Errors
///
/// OpenAI's refusal.
pub async fn read_test_window(
    client: &mut ProviderClient<'_>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<Vec<UsageRecord>, LlmProviderError> {
    let completions = list_completions_buckets(client, start, end).await?;
    let costs = list_cost_buckets(client, start, end).await?;
    Ok(allocate(
        &read_usage(&completions),
        &read_cost_lines(&costs),
    ))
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
        assert!(validate_admin_key("sk-admin-abc").is_ok());
        assert!(validate_admin_key(" ").is_err());
        assert_eq!(
            validate_admin_key("sk-proj-abc").err().as_deref(),
            Some("This is a project API key. Reading usage and costs needs an OpenAI admin key, which starts with sk-admin-.")
        );
        assert!(validate_admin_key("sk-abc").is_err());
    }

    #[test]
    fn usage_and_costs_are_read_and_the_cost_shared() {
        let usage = read_usage(&buckets(json!([{
            "start_time": 1_765_324_800,
            "results": [
                { "model": "gpt-4o", "project_id": "proj_1", "api_key_id": "key_1", "user_id": "user_1",
                  "input_tokens": 1000, "output_tokens": 300, "input_cached_tokens": 200,
                  "num_model_requests": 4 },
                { "model": "gpt-4o", "project_id": "proj_1", "api_key_id": "key_2", "user_id": "user_2",
                  "input_tokens": 500, "output_tokens": 100, "num_model_requests": 1 }
            ]
        }])));
        assert_eq!(usage.len(), 2);
        assert_eq!(usage[0].cache_read_tokens, 200.0);
        let lines = read_cost_lines(&buckets(json!([{
            "start_time": 1_765_324_800,
            "results": [
                { "project_id": "proj_1", "line_item": "gpt-4o, output", "amount": { "value": 0.4, "currency": "usd" } },
                { "project_id": "proj_1", "line_item": "web search", "amount": { "value": "0.10", "currency": "usd" } },
                { "project_id": "proj_1", "line_item": "gpt-4o, input", "amount": { "value": 1.0, "currency": "eur" } }
            ]
        }])));
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].model, "gpt-4o");
        assert_eq!(lines[1].model, "");
        let records = allocate(&usage, &lines);
        assert_eq!(records.len(), 3);
        let total: f64 = records.iter().filter_map(|record| record.cost_usd).sum();
        assert!((total - 0.5).abs() < 1e-9);
        assert_eq!(records[2].model, "web search");
    }
}
