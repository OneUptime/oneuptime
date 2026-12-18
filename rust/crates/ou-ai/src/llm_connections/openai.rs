//! An OpenAI organization, read with an admin key (Node's `OpenAIAdminClient` and
//! `OpenAIConnector`): the completions and embeddings usage reports by day, model, project, key
//! and person, and the costs report by project and line item, shared among the usage of each
//! model. Names replace OpenAI's ids where the Admin API gives them: project names, key names,
//! people's emails.
//!
//! Contracts relied on, from OpenAI's API reference: an admin key in
//! `Authorization: Bearer sk-admin-...`; `start_time` inclusive and `end_time` exclusive, in Unix
//! seconds; `bucket_width=1d` with at most 31 buckets a page; lists as `name[]=value`; report
//! pages are `{ data: [{ start_time, end_time, results }], has_more, next_page }` followed with
//! `page=next_page`; the list endpoints are `{ data, has_more, last_id }` followed with
//! `after=last_id`, at most 100 a page.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_security_connectors::ConnectorTransport;
use serde_json::{Map, Value};

use super::error::LlmProviderError;
use super::http::{encode_uri_component, read_array, ProviderClient};
use super::usage::{
    allocate, day_from_unix_seconds, read_count, read_text, token_type_of_cost_line, CostLine,
    UsageFetch, UsageRecord, UsageWindow,
};

/// OpenAI's API (`OPENAI_API_BASE_URL`).
pub const OPENAI_API_BASE_URL: &str = "https://api.openai.com/v1";
/// The most buckets a usage or costs page holds.
const PAGE_LIMIT: &str = "31";
/// The most pages one read follows.
const MAX_PAGES: usize = 50;
/// The most items a list page holds.
const LIST_PAGE_LIMIT: &str = "100";
/// The most list pages one read follows.
const MAX_LIST_PAGES: usize = 50;
/// How many projects' keys are looked up by name in one read (`MAX_PROJECTS_WITH_KEY_NAMES`).
const MAX_PROJECTS_WITH_KEY_NAMES: usize = 50;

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

/// A usage report OpenAI keeps (`OpenAIUsageKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageKind {
    /// Chat and completion calls.
    Completions,
    /// Embedding calls.
    Embeddings,
}

impl UsageKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Completions => "completions",
            Self::Embeddings => "embeddings",
        }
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
    list_usage_buckets(client, UsageKind::Completions, start, end).await
}

/// Every day bucket of a usage report for `[start, end)`, grouped by model, project, key and
/// user (`listUsageBuckets`).
///
/// # Errors
///
/// OpenAI's refusal.
pub async fn list_usage_buckets(
    client: &mut ProviderClient<'_>,
    kind: UsageKind,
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
            &format!("/organization/usage/{}", kind.as_str()),
            &params,
            MAX_PAGES,
            &format!("{} usage request", kind.as_str()),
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

/// One row of a usage report: a day bucket and group, with OpenAI's ids (`OpenAIUsageRow`).
#[derive(Debug, Clone, PartialEq)]
pub struct UsageRow {
    /// Its UTC day.
    pub day: DateTime<Utc>,
    /// The model.
    pub model: String,
    /// The project's id.
    pub project_id: String,
    /// The key's id.
    pub api_key_id: String,
    /// The user's id.
    pub user_id: String,
    /// Every input token: OpenAI's `input_tokens` already counts cached and cache-write tokens.
    pub input_tokens: f64,
    /// Output tokens.
    pub output_tokens: f64,
    /// Input tokens read from the cache.
    pub cache_read_tokens: f64,
    /// Input tokens written to the cache.
    pub cache_write_tokens: f64,
    /// Requests.
    pub requests: f64,
}

/// The usage reports' rows, one per day bucket and group (`readUsageRows`).
pub fn read_usage_rows(buckets: &[Map<String, Value>]) -> Vec<UsageRow> {
    let mut rows = Vec::new();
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
            rows.push(UsageRow {
                day,
                model: read_text(result.get("model")),
                project_id: read_text(result.get("project_id")),
                api_key_id: read_text(result.get("api_key_id")),
                user_id: read_text(result.get("user_id")),
                input_tokens: read_count(result.get("input_tokens")),
                output_tokens: read_count(result.get("output_tokens")),
                cache_read_tokens: read_count(result.get("input_cached_tokens")),
                cache_write_tokens: cache_write,
                requests: read_count(result.get("num_model_requests")),
            });
        }
    }
    rows
}

/// A key's name and its owner's email (`OpenAIApiKeyInfo`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApiKeyInfo {
    /// Its name.
    pub name: String,
    /// Its owner's email.
    pub owner_email: String,
}

/// The names that replace OpenAI's ids, as far as they were read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Names {
    /// Project id to name.
    pub projects: HashMap<String, String>,
    /// User id to email.
    pub user_emails: HashMap<String, String>,
    /// Key id to name and owner.
    pub api_keys: HashMap<String, ApiKeyInfo>,
}

/// The name of what `names` calls `id`, the id itself when it has none, `""` for none.
fn named(names: &HashMap<String, String>, id: &str) -> String {
    if id.is_empty() {
        return String::new();
    }
    names.get(id).cloned().unwrap_or_else(|| id.to_string())
}

/// Usage rows with OpenAI's ids turned into names, and the cost shared among them
/// (`toRecords`). An id that has no name stays as it is, so nothing is lost.
pub fn to_records(usage: &[UsageRow], cost_lines: &[CostLine], names: &Names) -> Vec<UsageRecord> {
    let records: Vec<UsageRecord> = usage
        .iter()
        .map(|row| {
            let key = names.api_keys.get(&row.api_key_id);
            let person = Some(named(&names.user_emails, &row.user_id))
                .filter(|person| !person.is_empty())
                .or_else(|| key.map(|key| key.owner_email.clone()))
                .unwrap_or_default();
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
                project: named(&names.projects, &row.project_id),
                api_key,
                input_tokens: row.input_tokens,
                output_tokens: row.output_tokens,
                cache_read_tokens: row.cache_read_tokens,
                cache_write_tokens: row.cache_write_tokens,
                requests: Some(row.requests),
                cost_usd: None,
            }
        })
        .collect();
    let cost_lines: Vec<CostLine> = cost_lines
        .iter()
        .map(|line| CostLine {
            project: named(&names.projects, &line.project),
            ..line.clone()
        })
        .collect();
    allocate(&records, &cost_lines)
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
    Ok(to_records(
        &read_usage_rows(&completions),
        &read_cost_lines(&costs),
        &Names::default(),
    ))
}

/// Every item of a list endpoint, followed with `after=last_id` (`listAll`).
async fn list_all(
    client: &mut ProviderClient<'_>,
    path: &str,
    step: &str,
    extra: &[(&str, String)],
) -> Result<Vec<Map<String, Value>>, LlmProviderError> {
    let mut items = Vec::new();
    let mut after = String::new();
    for _ in 0..MAX_LIST_PAGES {
        let mut query: Vec<(&str, String)> = vec![("limit", LIST_PAGE_LIMIT.to_string())];
        query.extend_from_slice(extra);
        query.push(("after", after.clone()));
        let response = client
            .get(path, &super::http::build_query_string(&query), step)
            .await?;
        for item in read_array(response.get("data")) {
            items.push(item.as_object().cloned().unwrap_or_default());
        }
        let last_id = read_text(response.get("last_id"));
        if response.get("has_more") != Some(&Value::Bool(true))
            || last_id.is_empty()
            || last_id == after
        {
            return Ok(items);
        }
        after = last_id;
    }
    Ok(items)
}

/// An item's `id` and the name it is shown by: `name`, else the id. None without an id.
fn id_and_name(item: &Map<String, Value>) -> Option<(String, String)> {
    let id = read_text(item.get("id"));
    let name = read_text(item.get("name"));
    (!id.is_empty()).then(|| {
        let name = if name.is_empty() { id.clone() } else { name };
        (id, name)
    })
}

/// Project id to name, archived projects included: old usage names them (`listProjectNames`).
async fn list_project_names(
    client: &mut ProviderClient<'_>,
) -> Result<HashMap<String, String>, LlmProviderError> {
    let projects = list_all(
        client,
        "/organization/projects",
        "projects request",
        &[("include_archived", "true".to_string())],
    )
    .await?;
    Ok(projects.iter().filter_map(id_and_name).collect())
}

/// User id to email, or name when the email is hidden (`listUserEmails`).
async fn list_user_emails(
    client: &mut ProviderClient<'_>,
) -> Result<HashMap<String, String>, LlmProviderError> {
    let users = list_all(client, "/organization/users", "users request", &[]).await?;
    Ok(users
        .iter()
        .filter_map(|user| {
            let id = read_text(user.get("id"));
            let nested = user.get("user").and_then(Value::as_object);
            let email = [
                read_text(user.get("email")),
                read_text(nested.and_then(|nested| nested.get("email"))),
                read_text(user.get("name")),
            ]
            .into_iter()
            .find(|text| !text.is_empty())
            .unwrap_or_default();
            (!id.is_empty() && !email.is_empty()).then_some((id, email))
        })
        .collect())
}

/// Key id to name and owner's email, for one project's keys (`listProjectApiKeys`).
async fn list_project_api_keys(
    client: &mut ProviderClient<'_>,
    project_id: &str,
) -> Result<HashMap<String, ApiKeyInfo>, LlmProviderError> {
    let path = format!(
        "/organization/projects/{}/api_keys",
        encode_uri_component(project_id)
    );
    let keys = list_all(
        client,
        &path,
        "API keys request",
        &[("owner_project_access", "any".to_string())],
    )
    .await?;
    Ok(keys
        .iter()
        .filter_map(|key| {
            let (id, name) = id_and_name(key)?;
            let owner_email = key
                .get("owner")
                .and_then(Value::as_object)
                .and_then(|owner| owner.get("user"))
                .and_then(Value::as_object)
                .map(|user| read_text(user.get("email")))
                .unwrap_or_default();
            Some((id, ApiKeyInfo { name, owner_email }))
        })
        .collect())
}

/// The names of what the usage names: the projects, the people, and the keys of the projects
/// the usage names keys in.
async fn read_names(
    client: &mut ProviderClient<'_>,
    usage: &[UsageRow],
) -> Result<Names, LlmProviderError> {
    let projects = list_project_names(client).await?;
    let user_emails = list_user_emails(client).await?;
    let mut seen = HashSet::new();
    let project_ids: Vec<&str> = usage
        .iter()
        .filter(|row| !row.project_id.is_empty() && !row.api_key_id.is_empty())
        .map(|row| row.project_id.as_str())
        .filter(|id| seen.insert(*id))
        .take(MAX_PROJECTS_WITH_KEY_NAMES)
        .collect();
    let mut api_keys = HashMap::new();
    for project_id in project_ids {
        api_keys.extend(list_project_api_keys(client, project_id).await?);
    }
    Ok(Names {
        projects,
        user_emails,
        api_keys,
    })
}

/// The usage of every day in `window` (`OpenAIConnector.fetchUsage`): the completions and
/// embeddings usage, the costs shared among it, and the names OpenAI gives its ids.
///
/// # Errors
///
/// OpenAI's refusal of a report. A failure to read the names leaves OpenAI's ids, and a warning.
pub async fn fetch_usage(
    client: &mut ProviderClient<'_>,
    window: UsageWindow,
) -> Result<UsageFetch, LlmProviderError> {
    let (start, end) = (window.start_day, window.end_day);
    let completions = list_usage_buckets(client, UsageKind::Completions, start, end).await?;
    let embeddings = list_usage_buckets(client, UsageKind::Embeddings, start, end).await?;
    let costs = list_cost_buckets(client, start, end).await?;
    let mut usage = read_usage_rows(&completions);
    usage.extend(read_usage_rows(&embeddings));
    let mut warnings = Vec::new();
    let names = match read_names(client, &usage).await {
        Ok(names) => names,
        Err(_) => {
            warnings.push(
                "Some project, key or people names could not be read, so OpenAI's ids are shown instead."
                    .to_string(),
            );
            Names::default()
        }
    };
    Ok(UsageFetch {
        records: to_records(&usage, &read_cost_lines(&costs), &names),
        request_count: client.requests,
        warnings,
        resources: None,
    })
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
        let usage = read_usage_rows(&buckets(json!([{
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
        let records = to_records(&usage, &lines, &Names::default());
        assert_eq!(records.len(), 3);
        let total: f64 = records.iter().filter_map(|record| record.cost_usd).sum();
        assert!((total - 0.5).abs() < 1e-9);
        assert_eq!(records[2].model, "web search");
        // With no names read, OpenAI's ids are kept.
        assert_eq!(
            (
                records[0].person.as_str(),
                records[0].project.as_str(),
                records[0].api_key.as_str()
            ),
            ("user_1", "proj_1", "key_1")
        );
    }

    #[test]
    fn names_replace_openais_ids_and_a_key_names_its_owner() {
        let usage = read_usage_rows(&buckets(json!([{
            "start_time": 1_765_324_800,
            "results": [
                { "model": "gpt-4o", "project_id": "proj_1", "api_key_id": "key_1", "user_id": "user_1",
                  "input_tokens": 10, "num_model_requests": 1 },
                { "model": "gpt-4o", "project_id": "proj_1", "api_key_id": "key_2",
                  "input_tokens": 10, "num_model_requests": 1 },
                { "model": "gpt-4o", "project_id": "proj_9", "api_key_id": "key_9", "user_id": "user_9",
                  "input_tokens": 10, "num_model_requests": 1 }
            ]
        }])));
        let names = Names {
            projects: [("proj_1".to_string(), "Shop".to_string())]
                .into_iter()
                .collect(),
            user_emails: [("user_1".to_string(), "ada@example.com".to_string())]
                .into_iter()
                .collect(),
            api_keys: [(
                "key_2".to_string(),
                ApiKeyInfo {
                    name: "ci".to_string(),
                    owner_email: "grace@example.com".to_string(),
                },
            )]
            .into_iter()
            .collect(),
        };
        let lines = read_cost_lines(&buckets(json!([{
            "start_time": 1_765_324_800,
            "results": [
                { "project_id": "proj_1", "line_item": "gpt-4o, input", "amount": { "value": 1.0 } }
            ]
        }])));
        let records = to_records(&usage, &lines, &names);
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
                ("ada@example.com", "Shop", "key_1"),
                ("grace@example.com", "Shop", "ci"),
                ("user_9", "proj_9", "key_9"),
            ]
        );
        // The cost line, named too, is shared within its project only.
        assert_eq!(records[0].cost_usd, Some(0.5));
        assert_eq!(records[1].cost_usd, Some(0.5));
        assert_eq!(records[2].cost_usd, None);
    }
}
