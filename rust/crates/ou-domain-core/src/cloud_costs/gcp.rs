//! What a Google Cloud project costs per day, from the billing account's export to BigQuery
//! (Node's `Gcp/GcpCosts.ts` and the Google Cloud connector's `readCosts`).
//!
//! Google Cloud has no API that answers costs. They are in the billing account's export to
//! BigQuery, which a person turns on once in the console (Billing > Billing export) and names
//! to the connection (its `billingExportTable` setting, "project.dataset.table"). A read runs
//! one query over the window (BigQuery `jobs.query`, a read-only standard SQL query with named
//! parameters) - grouped by day, project, service, Region, the cost's labels and, with the
//! detailed export, resource - each group's charge on every basis: billed (its cost), amortized
//! (with the commitments' credits taken off) and net (with every credit taken off) - in the
//! billing account's currency, and in US dollars at the export's own rate.
//!
//! It signs in as the connection's service account, read-only.

use super::records::{
    AccountOutcome, CostRecord, CostState, CostsRead, ReadBudget, ReadError, Window,
    BUDGET_SPENT_MESSAGE, CLOUD_COST_DEFAULT_CURRENCY,
};
use crate::cloud_budgets::costs::is_usd;
use crate::cloud_budgets::words::to_day;
use crate::cloud_savings::cloud::{
    answer_to, format_http_error, plain_http_error_detail, scrub, split_list, Answer, CloudError,
    ConnectionSettings, FailureKind,
};
use crate::cloud_savings::clouds::Clouds;
use crate::live_clients::sign_gcp_service_account_jwt;
use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, Utc};
use ou_model_hooks::js;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};

const PROVIDER_TITLE: &str = "Google Cloud";

/// The connection's setting that names its billing export (`GCP_BILLING_EXPORT_TABLE_FIELD_KEY`).
pub const BILLING_EXPORT_TABLE_FIELD_KEY: &str = "billingExportTable";

/// The scope a read signs in with: read-only (`GCP_CLOUD_PLATFORM_READ_SCOPE`).
pub const CLOUD_PLATFORM_READ_SCOPE: &str =
    "https://www.googleapis.com/auth/cloud-platform.read-only";

/// The longest one query may wait for its answer before it is asked again.
const QUERY_WAIT_MS: u64 = 30 * 1000;
const QUERY_MAX_ROWS: u64 = 10_000;
/// Polls and pages of one query at most (`GCP_COST_MAX_CALLS`).
pub const GCP_COST_MAX_CALLS: usize = 20;
/// Pages of an organization's projects at most.
const PROJECT_MAX_PAGES: usize = 20;
/// The most projects of an organization one connection reads (`GCP_MAX_ORGANIZATION_PROJECTS`).
pub const GCP_MAX_ORGANIZATION_PROJECTS: usize = 50;

/// The credits that are a commitment's (`GCP_AMORTIZED_CREDIT_TYPES`): taken off the charge,
/// they make it amortized.
pub const GCP_AMORTIZED_CREDIT_TYPES: [&str; 4] = [
    "COMMITTED_USAGE_DISCOUNT",
    "COMMITTED_USAGE_DISCOUNT_DOLLAR_BASE",
    "FEE_UTILIZATION_OFFSET",
    "SUBSCRIPTION_BENEFIT",
];

/// `encodeURIComponent`'s set: everything but letters, digits and `-_.!~*'()`.
const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// A URL component, as `encodeURIComponent` writes it.
pub(crate) fn encode(value: &str) -> String {
    utf8_percent_encode(value, COMPONENT).to_string()
}

fn is_part(text: &str) -> bool {
    (1..=1024).contains(&text.len()) && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `isValidGcpBillingExportTable`: a table as BigQuery names one - project, dataset and table,
/// each its own characters, apart by dots - and nothing else, as it is written into the query.
pub fn is_valid_billing_export_table(table: &str) -> bool {
    let parts: Vec<&str> = table.trim().split('.').collect();
    let [project, dataset, name] = parts.as_slice() else {
        return false;
    };
    let bytes = project.as_bytes();
    let project_ok = (6..=63).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_lowercase)
        && bytes
            .last()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && bytes
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-');
    project_ok && is_part(dataset) && is_part(name)
}

/// `isDetailedGcpBillingExport`: the detailed export names each cost's resource.
pub fn is_detailed_export(table: &str) -> bool {
    table
        .trim()
        .to_lowercase()
        .contains("gcp_billing_export_resource_v1_")
}

/// `buildGcpBillingExportQuery`: the query over a window - each group's charge before credits
/// (billed), with the commitments' credits taken off (amortized), and with every credit taken
/// off (net); then the same three in US dollars, each row's at its own rate, and whether every
/// row of the group had a rate to convert at (`has_usd`). The table is checked before it is
/// written in; the window is named parameters.
pub fn build_billing_export_query(table: &str) -> String {
    let detailed = is_detailed_export(table);
    let credit_types = GCP_AMORTIZED_CREDIT_TYPES
        .iter()
        .map(|kind| format!("'{kind}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let amortized_credits = format!(
        "IFNULL((SELECT SUM(credit.amount) FROM UNNEST(credits) AS credit WHERE credit.type IN ({credit_types})), 0)"
    );
    let all_credits = "IFNULL((SELECT SUM(credit.amount) FROM UNNEST(credits) AS credit), 0)";
    [
        "SELECT FORMAT_DATE('%F', DATE(usage_start_time, 'UTC')) AS day,".to_string(),
        "IFNULL(project.id, '') AS project_id,".to_string(),
        "IFNULL(service.description, '') AS service,".to_string(),
        "IFNULL(location.region, '') AS region,".to_string(),
        if detailed {
            "IFNULL(resource.global_name, '') AS resource_id,".to_string()
        } else {
            "'' AS resource_id,".to_string()
        },
        "currency,".to_string(),
        "SUM(cost) AS billed_cost,".to_string(),
        "TO_JSON_STRING(ARRAY(SELECT AS STRUCT label.key, label.value FROM UNNEST(labels) AS label ORDER BY label.key)) AS labels_json,".to_string(),
        format!("SUM(cost + {amortized_credits}) AS amortized_cost,"),
        format!("SUM(cost + {all_credits}) AS net_cost,"),
        "SUM(SAFE_DIVIDE(cost, currency_conversion_rate)) AS billed_cost_usd,".to_string(),
        format!(
            "SUM(SAFE_DIVIDE(cost + {amortized_credits}, currency_conversion_rate)) AS amortized_cost_usd,"
        ),
        format!("SUM(SAFE_DIVIDE(cost + {all_credits}, currency_conversion_rate)) AS net_cost_usd,"),
        "LOGICAL_AND(IFNULL(currency_conversion_rate, 0) > 0) AS has_usd".to_string(),
        format!("FROM `{}`", table.trim()),
        "WHERE usage_start_time >= TIMESTAMP(@start)".to_string(),
        "AND usage_start_time < TIMESTAMP(@end)".to_string(),
        "AND _PARTITIONTIME >= TIMESTAMP_SUB(TIMESTAMP(@start), INTERVAL 1 DAY)".to_string(),
        "GROUP BY day, project_id, service, region, resource_id, currency, labels_json".to_string(),
        "HAVING billed_cost != 0 OR amortized_cost != 0 OR net_cost != 0".to_string(),
    ]
    .join(" ")
}

fn text_of(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(flag)) => flag.to_string(),
        _ => String::new(),
    }
}

fn array_of(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// `readGcpLabels`: a cost's labels as the query writes them - `[{"key":"team","value":"web"}]`
/// - as tags. Anything else is no tags.
pub fn read_labels(value: &str) -> BTreeMap<String, String> {
    let mut tags = BTreeMap::new();
    if !value.trim().starts_with('[') {
        return tags;
    }
    let Ok(Value::Array(entries)) = serde_json::from_str::<Value>(value) else {
        return tags;
    };
    for entry in &entries {
        let key = text_of(entry.get("key"));
        if !key.is_empty() {
            tags.insert(key, text_of(entry.get("value")));
        }
    }
    tags
}

/// `Number(cell)`: a cell's text as a number; nothing is `NaN`.
fn number(cell: Option<&String>) -> f64 {
    match cell {
        Some(text) => js::string_to_number(text),
        None => f64::NAN,
    }
}

/// `readBillingExport`'s rows: each row's cells, as text, as daily costs.
pub fn read_export_rows(rows: &[Vec<String>], detailed: bool) -> Vec<CostRecord> {
    let mut records = Vec::new();
    for cells in rows {
        let cell = |index: usize| cells.get(index).cloned().unwrap_or_default();
        let amount = number(cells.get(6));
        // A row without the bases' columns (an older answer) is billed on every basis.
        let amortized = number(cells.get(8).or(cells.get(6)));
        let net = number(cells.get(9).or(cells.get(6)));
        if cell(0).is_empty()
            || !amount.is_finite()
            || !amortized.is_finite()
            || !net.is_finite()
            || (amount == 0.0 && amortized == 0.0 && net == 0.0)
        {
            continue;
        }
        let currency = {
            let code = cell(5);
            if code.is_empty() {
                CLOUD_COST_DEFAULT_CURRENCY.to_string()
            } else {
                code
            }
        };
        let in_usd: [f64; 3] = [10, 11, 12].map(|index| {
            cells
                .get(index)
                .filter(|text| !text.is_empty())
                .map_or(f64::NAN, |text| js::string_to_number(text))
        });
        let has_usd = !is_usd(&currency)
            && cell(13).to_lowercase() == "true"
            && in_usd.iter().all(|value| value.is_finite());
        records.push(CostRecord {
            account_id: cell(1),
            day: cell(0),
            service: cell(2),
            region: cell(3),
            resource_id: if detailed {
                cell(4).trim().to_string()
            } else {
                String::new()
            },
            currency,
            amount,
            amortized_amount: Some(amortized),
            net_amount: Some(net),
            amount_in_usd: has_usd.then(|| in_usd[0]),
            amortized_amount_in_usd: has_usd.then(|| in_usd[1]),
            net_amount_in_usd: has_usd.then(|| in_usd[2]),
            tags: read_labels(&cell(7)),
            is_service_total: false,
        });
    }
    records
}

/// The service account key's fields a sign-in needs (`readKey`).
pub(crate) struct Key {
    client_email: String,
    private_key: String,
    token_uri: String,
    project_id: String,
}

impl Key {
    /// The project the key belongs to: where a query of the billing export runs.
    pub(crate) fn project_id(&self) -> &str {
        &self.project_id
    }
}

pub(crate) fn read_key(settings: &ConnectionSettings) -> Result<Key, CloudError> {
    let raw = settings.secret_text("serviceAccountJson");
    if raw.is_empty() {
        return Err(CloudError::settings(
            "Service account key (JSON) is required.",
        ));
    }
    let parsed: Value = serde_json::from_str(&raw).map_err(|_| {
        CloudError::settings("Service account key must be the JSON file Google Cloud gave.")
    })?;
    let text = |key: &str| {
        parsed
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string()
    };
    let key = Key {
        client_email: text("client_email"),
        private_key: text("private_key"),
        token_uri: {
            let uri = text("token_uri");
            if uri.is_empty() {
                "https://oauth2.googleapis.com/token".to_string()
            } else {
                uri
            }
        },
        project_id: text("project_id"),
    };
    if key.client_email.is_empty() || key.private_key.is_empty() {
        return Err(CloudError::settings(
            "Service account key must have client_email and private_key.",
        ));
    }
    let token_host_ok = url::Url::parse(&key.token_uri)
        .ok()
        .filter(|u| u.scheme() == "https")
        .and_then(|u| u.host_str().map(str::to_lowercase))
        .is_some_and(|host| host == "oauth2.googleapis.com" || host.ends_with(".googleapis.com"));
    if !token_host_ok {
        return Err(CloudError::settings(
            "Service account token_uri must be a valid HTTPS Google endpoint.",
        ));
    }
    Ok(key)
}

/// Signs the service account in, read-only (`GoogleServiceAccountToken`): a token kept until
/// shortly before it ends.
pub(crate) async fn sign_in(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    key: &Key,
) -> Result<String, ReadError> {
    let cache_key = format!(
        "gcp|{}|{}|{CLOUD_PLATFORM_READ_SCOPE}",
        settings.connection_id, key.client_email
    );
    if let Some(token) = clouds.kept_token(&cache_key) {
        return Ok(token);
    }
    let assertion = sign_gcp_service_account_jwt(
        &key.client_email,
        &key.private_key,
        &key.token_uri,
        CLOUD_PLATFORM_READ_SCOPE,
        Utc::now().timestamp(),
    )
    .map_err(CloudError::settings)?;
    let form = format!(
        "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={}",
        utf8_percent_encode(&assertion, NON_ALPHANUMERIC)
    );
    let request = clouds
        .http
        .post(clouds.endpoints.gcp_token(&key.token_uri))
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(form);
    let Answer {
        status, text: body, ..
    } = answer_to(request)
        .await
        .map_err(|e| CloudError::unreachable(PROVIDER_TITLE, "token request", &e))?;
    let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    if !(200..300).contains(&status) {
        let description = text_of(
            parsed
                .get("error_description")
                .or_else(|| parsed.get("error")),
        );
        let mut error = CloudError::from_status(
            scrub(
                &format!(
                    "Google did not sign the service account in (HTTP {status}): {description}"
                ),
                &[&key.private_key, &assertion],
            ),
            status,
            scrub(&body, &[&key.private_key, &assertion]),
        );
        if matches!(status, 400 | 401) {
            error.kind = FailureKind::Authentication;
        }
        return Err(error.into());
    }
    let token = text_of(parsed.get("access_token"));
    if token.is_empty() {
        return Err(CloudError::settings("Google did not return an access token.").into());
    }
    let expires_in = parsed
        .get("expires_in")
        .and_then(Value::as_u64)
        .unwrap_or(3600);
    clouds.keep_token(cache_key, &token, expires_in);
    Ok(token)
}

/// `GcpInventoryClient.classify`: a 403 that says the API is off is a setting to turn on, said
/// with the command that turns that API on; any other 403 is a missing role.
pub(crate) fn classify(mut error: CloudError, api: &str) -> CloudError {
    let body = error.body.to_lowercase();
    if error.status == Some(403)
        && (body.contains("has not been used") || body.contains("is disabled"))
    {
        error.message = format!(
            "{} Turn it on for the project: gcloud services enable {api}",
            error.message
        );
        error.kind = FailureKind::Settings;
    } else if error.status == Some(403) {
        error.kind = FailureKind::Permission;
    }
    error
}

/// Google's own reason in an error answer: `error.message`, else plain non-markup text.
pub(crate) fn google_reason(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|parsed| {
            parsed
                .get("error")
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
                .map(|m| m.trim().to_string())
        })
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| plain_http_error_detail(body))
}

/// One call of a Google API (`request`): every try a request of the read's budget, asked
/// again when Google answers with a rate limit or a gateway that did not get through.
pub(crate) async fn request(
    clouds: &Clouds,
    token: &str,
    url: &str,
    body: Option<&Value>,
    step: &str,
    api: &str,
    budget: &ReadBudget,
) -> Result<Value, ReadError> {
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        budget.spend()?;
        let mut call = match body {
            Some(body) => clouds
                .http
                .post(url)
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body.to_string()),
            None => clouds.http.get(url),
        };
        call = call
            .bearer_auth(token)
            .header(reqwest::header::ACCEPT, "application/json");
        let Answer { status, text, .. } = answer_to(call)
            .await
            .map_err(|error| CloudError::unreachable(PROVIDER_TITLE, step, &error))?;
        if (200..300).contains(&status) {
            return match serde_json::from_str::<Value>(&text) {
                Ok(value) if value.is_object() => Ok(value),
                _ => Err(CloudError::from_status(
                    format!(
                        "{PROVIDER_TITLE} {step} returned a response that is not a JSON object (HTTP {status})."
                    ),
                    status,
                    String::new(),
                )
                .into()),
            };
        }
        if matches!(status, 429 | 502 | 503 | 504 | 529) && attempt < clouds.attempts {
            clouds.pause(attempt).await;
            continue;
        }
        let reason = google_reason(&text);
        let error = CloudError::from_status(
            scrub(
                &format_http_error(PROVIDER_TITLE, step, status, &reason),
                &[token],
            ),
            status,
            scrub(&text, &[token]),
        );
        return Err(classify(error, api).into());
    }
}

/// `runQuery`: a read-only query over the window (`@start`, `@end` as named parameters), run
/// as a job in `query_project`, followed to its last page - each row's cells as text. The
/// second figure is `false` when it stopped at `GCP_COST_MAX_CALLS`.
pub(crate) async fn run_query(
    clouds: &Clouds,
    token: &str,
    query_project: &str,
    query: &str,
    window: Window,
    budget: &ReadBudget,
) -> Result<(Vec<Vec<String>>, bool), ReadError> {
    const API: &str = "bigquery.googleapis.com";
    let base = format!(
        "{}/projects/{}/queries",
        clouds.endpoints.gcp_bigquery(),
        encode(query_project)
    );
    let body = json!({
        "query": query,
        "useLegacySql": false,
        "parameterMode": "NAMED",
        "queryParameters": [
            {"name": "start", "parameterType": {"type": "STRING"}, "parameterValue": {"value": to_day(window.start)}},
            {"name": "end", "parameterType": {"type": "STRING"}, "parameterValue": {"value": to_day(window.end)}},
        ],
        "timeoutMs": QUERY_WAIT_MS,
        "maxResults": QUERY_MAX_ROWS,
    });
    let mut answer = request(
        clouds,
        token,
        &base,
        Some(&body),
        "billing export query",
        API,
        budget,
    )
    .await?;
    let job = answer.get("jobReference").cloned().unwrap_or(Value::Null);
    let job_id = text_of(job.get("jobId"));
    let location = text_of(job.get("location"));
    let mut rows = Vec::new();
    for _ in 0..GCP_COST_MAX_CALLS {
        let mut query_string = Vec::new();
        if !location.is_empty() {
            query_string.push(format!("location={}", encode(&location)));
        }
        if answer.get("jobComplete") != Some(&Value::Bool(false)) {
            for row in array_of(answer.get("rows")) {
                rows.push(
                    array_of(row.get("f"))
                        .iter()
                        .map(|cell| text_of(cell.get("v")))
                        .collect(),
                );
            }
            let page_token = text_of(answer.get("pageToken"));
            if page_token.is_empty() {
                return Ok((rows, true));
            }
            query_string.push(format!("pageToken={}", encode(&page_token)));
        }
        query_string.push(format!("maxResults={QUERY_MAX_ROWS}"));
        query_string.push(format!("timeoutMs={QUERY_WAIT_MS}"));
        let url = format!("{base}/{}?{}", encode(&job_id), query_string.join("&"));
        answer = request(
            clouds,
            token,
            &url,
            None,
            "billing export results",
            API,
            budget,
        )
        .await?;
    }
    Ok((rows, false))
}

/// A project as the search of an organization's projects lists it.
#[derive(Debug, Clone)]
struct FoundProject {
    id: String,
    name: String,
    created_at: String,
}

/// `searchProjects`: every active project the service account may see - for a connection that
/// reads a whole organization, whose roles were granted on it.
async fn search_projects(
    clouds: &Clouds,
    token: &str,
    budget: &ReadBudget,
) -> Result<Vec<FoundProject>, ReadError> {
    let mut projects = Vec::new();
    let mut page_token = String::new();
    for _ in 0..PROJECT_MAX_PAGES {
        let mut url = format!(
            "{}/projects:search?query={}&pageSize=500",
            clouds.endpoints.gcp_resource_manager(),
            encode("state:ACTIVE")
        );
        if !page_token.is_empty() {
            url.push_str(&format!("&pageToken={}", encode(&page_token)));
        }
        let answer = request(
            clouds,
            token,
            &url,
            None,
            "projects request",
            "cloudresourcemanager.googleapis.com",
            budget,
        )
        .await?;
        for project in array_of(answer.get("projects")) {
            let id = text_of(project.get("projectId"));
            if !id.is_empty() {
                projects.push(FoundProject {
                    id,
                    name: text_of(project.get("displayName")),
                    created_at: text_of(project.get("createTime")),
                });
            }
        }
        let next = text_of(answer.get("nextPageToken"));
        if next.is_empty() || next == page_token {
            break;
        }
        page_token = next;
    }
    Ok(projects)
}

/// Whether the connection reads every project of a Google Cloud organization.
pub fn is_organization(settings: &ConnectionSettings) -> bool {
    settings.config_text("readScope") == "organization"
}

/// `getProjects`: the projects the connection names, or its key's own.
pub fn named_projects(settings: &ConnectionSettings) -> Vec<String> {
    let named = split_list(&settings.config_text("projectIds"));
    if !named.is_empty() {
        return named;
    }
    read_key(settings)
        .ok()
        .map(|key| key.project_id)
        .filter(|id| !id.is_empty())
        .into_iter()
        .collect()
}

/// The organization's projects as the read state keeps them: id and name.
pub fn organization_projects(state: &Map<String, Value>) -> Vec<(String, String)> {
    array_of(state.get("organizationAccounts"))
        .iter()
        .filter_map(|project| {
            let id = text_of(project.get("id")).trim().to_string();
            (!id.is_empty()).then(|| (id, text_of(project.get("name"))))
        })
        .collect()
}

/// The organization's projects that were created on `day` or later, by id (lower case).
pub(super) fn projects_created_since(
    state: &Map<String, Value>,
    day: NaiveDate,
) -> HashSet<String> {
    array_of(state.get("organizationAccounts"))
        .iter()
        .filter(|project| {
            DateTime::parse_from_rfc3339(&text_of(project.get("createdAt")))
                .is_ok_and(|at| at.with_timezone(&Utc).date_naive() >= day)
        })
        .map(|project| text_of(project.get("id")).trim().to_lowercase())
        .collect()
}

/// `resolveProjects`: the projects a read reads - those the connection names (or the key's
/// own) - or, for an organization, every active project the service account may see, searched
/// once a day and kept in the read state.
pub(crate) async fn resolve_projects(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    key: &Key,
    state: &mut Map<String, Value>,
    now: DateTime<Utc>,
    budget: &ReadBudget,
) -> Result<Vec<String>, ReadError> {
    if !is_organization(settings) {
        return Ok(named_projects(settings));
    }
    let known = organization_projects(state);
    let listed_at = state
        .get("organizationListedAt")
        .and_then(Value::as_str)
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.with_timezone(&Utc));
    if !known.is_empty() && listed_at.is_some_and(|at| now - at < ChronoDuration::days(1)) {
        return Ok(known.into_iter().map(|(id, _)| id).collect());
    }
    let token = sign_in(clouds, settings, key).await?;
    let mut found = search_projects(clouds, &token, budget).await?;
    let count = found.len();
    found.truncate(GCP_MAX_ORGANIZATION_PROJECTS);
    state.insert(
        "organizationAccounts".to_string(),
        Value::Array(
            found
                .iter()
                .map(|project| {
                    json!({
                        "id": project.id,
                        "name": project.name,
                        "createdAt": project.created_at,
                    })
                })
                .collect(),
        ),
    );
    state.insert("organizationAccountCount".to_string(), json!(count));
    state.insert(
        "organizationListedAt".to_string(),
        json!(super::summary::iso(now)),
    );
    if found.is_empty() {
        return Ok(named_projects(settings));
    }
    Ok(found.into_iter().map(|project| project.id).collect())
}

/// `describeGcpCostFailure`: why costs could not be read, in words the person can act on.
pub fn describe_cost_failure(
    error: &ReadError,
    table: &str,
    query_project: &str,
) -> (CostState, String) {
    let ReadError::Cloud(failure) = error else {
        return (CostState::Failed, BUDGET_SPENT_MESSAGE.to_string());
    };
    if failure.kind == FailureKind::Settings {
        return (CostState::NotSetUp, failure.message.clone());
    }
    if failure.status == Some(404) {
        return (
            CostState::NotSetUp,
            format!(
                "The billing export {table} was not found. Check its name under the connection's More fields: project.dataset.table, as BigQuery shows it."
            ),
        );
    }
    if failure.kind == FailureKind::Permission {
        let project = if query_project.is_empty() {
            "its own project"
        } else {
            query_project
        };
        return (
            CostState::NotAllowed,
            format!(
                "The service account may not read the billing export. Give it BigQuery Data Viewer on the export's dataset, and BigQuery Job User on {project} (run the setup command again)."
            ),
        );
    }
    (
        CostState::Failed,
        failure.message.chars().take(500).collect(),
    )
}

/// The Google Cloud connector's `readCosts`: what the connection's projects cost per day, from
/// the billing export it names - one query, run in the service account's own project. Without
/// a billing export there is nothing to read, and the projects say how to choose one. A refused
/// credential is the error that fails the read.
pub async fn read_costs(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    state: &mut Map<String, Value>,
    window: Window,
    now: DateTime<Utc>,
    budget: &ReadBudget,
) -> Result<CostsRead, ReadError> {
    let key = read_key(settings)?;
    let projects = resolve_projects(clouds, settings, &key, state, now, budget).await?;
    let table = settings.config_text(BILLING_EXPORT_TABLE_FIELD_KEY);
    if table.is_empty() || !is_valid_billing_export_table(&table) {
        let message = if table.is_empty() {
            "Google Cloud's costs come from your billing export to BigQuery. Turn it on in the console (Billing > Billing export), then name its table under the connection's More fields."
        } else {
            "The billing export table must be written as project.dataset.table, as BigQuery shows it."
        };
        return Ok(CostsRead {
            accounts: AccountOutcome::all(&projects, CostState::NotSetUp, Some(message)),
            complete: true,
            ..CostsRead::default()
        });
    }
    let query_project = if key.project_id.is_empty() {
        projects.first().cloned().unwrap_or_default()
    } else {
        key.project_id.clone()
    };
    let read = async {
        let token = sign_in(clouds, settings, &key).await?;
        run_query(
            clouds,
            &token,
            &query_project,
            &build_billing_export_query(&table),
            window,
            budget,
        )
        .await
    }
    .await;
    match read {
        Ok((rows, true)) => Ok(CostsRead {
            records: read_export_rows(&rows, is_detailed_export(&table)),
            accounts: AccountOutcome::all(&projects, CostState::Reading, None),
            complete: true,
            ..CostsRead::default()
        }),
        Ok((_, false)) => {
            let message = "The billing export query took longer than one read waits: it is run again shortly.";
            Ok(CostsRead {
                accounts: AccountOutcome::all(&projects, CostState::Failed, Some(message)),
                warnings: vec![message.to_string()],
                complete: false,
                is_too_large: true,
                ..CostsRead::default()
            })
        }
        Err(ReadError::Cloud(error)) if error.kind == FailureKind::Authentication => {
            Err(ReadError::Cloud(error))
        }
        Err(error) => {
            let (state, message) = describe_cost_failure(&error, &table, &query_project);
            Ok(CostsRead {
                accounts: AccountOutcome::all(&projects, state, Some(&message)),
                warnings: vec![message],
                complete: false,
                is_too_large: error == ReadError::BudgetSpent,
                ..CostsRead::default()
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_savings::aws::AwsKeys;
    use aws_lc_rs::encoding::AsDer;
    use aws_lc_rs::encoding::Pkcs8V1Der;
    use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
    use axum::extract::Path;
    use axum::http::StatusCode;
    use axum::routing::any;
    use axum::Router;
    use base64::Engine;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::net::TcpListener;
    use uuid::Uuid;

    fn settings(config: Value, secrets: Value) -> ConnectionSettings {
        ConnectionSettings {
            project_id: Uuid::nil(),
            connection_id: Uuid::nil(),
            provider: "gcp".to_string(),
            config: config.as_object().cloned().unwrap_or_default(),
            secrets: secrets.as_object().cloned().unwrap_or_default(),
        }
    }

    #[test]
    fn a_billing_export_table_is_project_dataset_and_table() {
        assert!(is_valid_billing_export_table(
            " my-billing-1.billing_ds.gcp_billing_export_v1_01ABCD_234567 "
        ));
        assert!(!is_valid_billing_export_table("short.ds.table"));
        assert!(!is_valid_billing_export_table("My-Project.ds.table"));
        assert!(!is_valid_billing_export_table("my-project-.ds.table"));
        assert!(!is_valid_billing_export_table("my-project.ds"));
        assert!(!is_valid_billing_export_table("my-project.ds.ta-ble"));
        assert!(!is_valid_billing_export_table("my-project.ds.t`; DROP"));
        assert!(is_detailed_export(
            "p-123456.ds.gcp_billing_export_resource_v1_01"
        ));
        assert!(!is_detailed_export("p-123456.ds.gcp_billing_export_v1_01"));
    }

    #[test]
    fn the_query_names_its_table_and_the_detailed_exports_resource() {
        let query = build_billing_export_query("p-123456.ds.gcp_billing_export_resource_v1_01");
        assert!(query.contains("FROM `p-123456.ds.gcp_billing_export_resource_v1_01`"));
        assert!(query.contains("IFNULL(resource.global_name, '') AS resource_id,"));
        assert!(query.contains("'COMMITTED_USAGE_DISCOUNT', 'COMMITTED_USAGE_DISCOUNT_DOLLAR_BASE', 'FEE_UTILIZATION_OFFSET', 'SUBSCRIPTION_BENEFIT'"));
        assert!(query.ends_with("HAVING billed_cost != 0 OR amortized_cost != 0 OR net_cost != 0"));
        assert!(build_billing_export_query("p-123456.ds.t").contains("'' AS resource_id,"));
    }

    #[test]
    fn rows_read_as_costs_with_their_dollars_and_labels() {
        let row = |cells: &[&str]| cells.iter().map(|c| (*c).to_string()).collect::<Vec<_>>();
        let rows = vec![
            row(&[
                "2026-12-01",
                "web-1",
                "Compute Engine",
                "us-central1",
                "//vm/1",
                "EUR",
                "10.5",
                r#"[{"key":"team","value":"web"}]"#,
                "8",
                "7",
                "12",
                "9.5",
                "8.5",
                "true",
            ]),
            row(&[
                "2026-12-01",
                "web-1",
                "BigQuery",
                "",
                "",
                "USD",
                "2",
                "[]",
                "2",
                "2",
                "2",
                "2",
                "2",
                "true",
            ]),
            // Nothing on any basis, and no day: left out.
            row(&["2026-12-01", "web-1", "S", "", "", "USD", "0", "", "0", "0"]),
            row(&["", "web-1", "S", "", "", "USD", "3"]),
            // An older answer: billed on every basis, no dollars.
            row(&["2026-12-02", "web-1", "S", "", "", "EUR", "3"]),
        ];
        let records = read_export_rows(&rows, true);
        assert_eq!(records.len(), 3);
        assert_eq!(records[0].amount, 10.5);
        assert_eq!(records[0].amortized_amount, Some(8.0));
        assert_eq!(records[0].amount_in_usd, Some(12.0));
        assert_eq!(records[0].resource_id, "//vm/1");
        assert_eq!(records[0].tags.get("team").map(String::as_str), Some("web"));
        // Billed in dollars: its own figure, no dollars said.
        assert_eq!(records[1].amount_in_usd, None);
        assert_eq!(records[2].net_amount, Some(3.0));
        assert_eq!(records[2].amount_in_usd, None);
        assert!(read_export_rows(&rows, false)[0].resource_id.is_empty());
        assert!(read_labels("{}").is_empty());
        assert!(read_labels("[oops").is_empty());
    }

    #[test]
    fn the_projects_are_the_named_or_the_keys_own() {
        let key = json!({"serviceAccountJson": json!({"project_id": "key-project"}).to_string()});
        assert_eq!(
            named_projects(&settings(json!({"projectIds": "a-1, b-2"}), key.clone())),
            vec!["a-1".to_string(), "b-2".to_string()]
        );
        // No usable key: nothing named.
        assert!(named_projects(&settings(json!({}), key)).is_empty());
        assert!(is_organization(&settings(
            json!({"readScope": "organization"}),
            json!({})
        )));
        let state = json!({"organizationAccounts": [{"id": "p-1", "name": "One"}, {"name": "x"}]});
        assert_eq!(
            organization_projects(state.as_object().unwrap_or(&Map::new())),
            vec![("p-1".to_string(), "One".to_string())]
        );
    }

    #[test]
    fn a_failure_is_said_in_words_the_person_can_act_on() {
        let not_found = ReadError::Cloud(CloudError::from_status("nf", 404, String::new()));
        let (state, message) = describe_cost_failure(&not_found, "p-1.ds.t", "p-1");
        assert_eq!(state, CostState::NotSetUp);
        assert!(message.contains("p-1.ds.t was not found"));
        let denied = classify(
            CloudError::from_status("denied", 403, "{}".to_string()),
            "bigquery.googleapis.com",
        );
        let (state, message) = describe_cost_failure(&ReadError::Cloud(denied), "p-1.ds.t", "");
        assert_eq!(state, CostState::NotAllowed);
        assert!(message.contains("BigQuery Job User on its own project"));
        let off = classify(
            CloudError::from_status(
                "off",
                403,
                "BigQuery API has not been used in project 1".to_string(),
            ),
            "bigquery.googleapis.com",
        );
        assert_eq!(off.kind, FailureKind::Settings);
        let (state, message) = describe_cost_failure(&ReadError::Cloud(off), "t", "p");
        assert_eq!(state, CostState::NotSetUp);
        assert!(message.ends_with("gcloud services enable bigquery.googleapis.com"));
        assert_eq!(
            describe_cost_failure(&ReadError::BudgetSpent, "t", "p").1,
            BUDGET_SPENT_MESSAGE
        );
        assert_eq!(
            google_reason(r#"{"error":{"message":"Not found: Table"}}"#),
            "Not found: Table"
        );
        assert_eq!(
            google_reason("<html><body>502 Bad Gateway</body></html>"),
            ""
        );
        assert_eq!(google_reason(r#"{"status":500}"#), "");
        assert_eq!(google_reason("plain gateway error"), "plain gateway error");
    }

    #[tokio::test]
    async fn gcp_read_costs_runs_bigquery_pagination_org_search_and_error_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
        let der: Pkcs8V1Der<'static> = key.as_der()?;
        let body = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            body.as_bytes()
                .chunks(64)
                .map(|c| String::from_utf8_lossy(c).to_string())
                .collect::<Vec<_>>()
                .join("\n")
        );
        let sa_json = json!({
            "client_email": "billing@my-billing-1.iam.gserviceaccount.com",
            "private_key": pem.as_str(),
            "project_id": "my-billing-1",
            "token_uri": "https://oauth2.googleapis.com/token"
        })
        .to_string();

        let bq_calls = Arc::new(AtomicUsize::new(0));
        let bq_calls_srv = Arc::clone(&bq_calls);

        let app = Router::new()
            .route(
                "/gcp-token",
                any(|| async {
                    (
                        StatusCode::OK,
                        json!({"access_token": "gcp-cost-tok", "expires_in": 3600}).to_string(),
                    )
                }),
            )
            .route(
                "/gcp-resource-manager/{*rest}",
                any(|| async {
                    (
                        StatusCode::OK,
                        json!({
                            "projects": [
                                {"projectId": "my-billing-1", "displayName": "Billing Main"},
                                {
                                    "projectId": "prod-app-2",
                                    "displayName": "Prod App",
                                    "createTime": "2026-11-14T08:30:00.125Z"
                                }
                            ]
                        })
                        .to_string(),
                    )
                }),
            )
            .route(
                "/gcp-bigquery/{*rest}",
                any(move |Path(rest): Path<String>| {
                    let bq_calls_srv = Arc::clone(&bq_calls_srv);
                    async move {
                        if rest.contains("projects/notfound-proj/") {
                            return (
                                StatusCode::NOT_FOUND,
                                json!({"error": {"message": "Not found: Table"}}).to_string(),
                            );
                        }
                        let n = bq_calls_srv.fetch_add(1, Ordering::SeqCst);
                        if n == 0 {
                            // First response: jobComplete=false -> polls GET /queries/job-1
                            (
                                StatusCode::OK,
                                json!({
                                    "jobComplete": false,
                                    "jobReference": {"jobId": "job-1", "location": "US"}
                                })
                                .to_string(),
                            )
                        } else if n == 1 {
                            // Second response: page 1 with pageToken
                            (
                                StatusCode::OK,
                                json!({
                                    "jobComplete": true,
                                    "pageToken": "pg-2",
                                    "rows": [{
                                        "f": [
                                            {"v": "2026-11-15"}, {"v": "my-billing-1"}, {"v": "Compute Engine"},
                                            {"v": "us-central1"}, {"v": "//vm/1"}, {"v": "USD"}, {"v": "45.5"},
                                            {"v": "[]"}, {"v": "40.0"}, {"v": "38.0"}, {"v": "45.5"},
                                            {"v": "40.0"}, {"v": "38.0"}, {"v": "true"}
                                        ]
                                    }]
                                })
                                .to_string(),
                            )
                        } else {
                            // Final page
                            (
                                StatusCode::OK,
                                json!({
                                    "jobComplete": true,
                                    "rows": [{
                                        "f": [
                                            {"v": "2026-11-16"}, {"v": "prod-app-2"}, {"v": "Cloud SQL"},
                                            {"v": "us-central1"}, {"v": ""}, {"v": "USD"}, {"v": "12.0"},
                                            {"v": "[]"}, {"v": "12.0"}, {"v": "12.0"}, {"v": "12.0"},
                                            {"v": "12.0"}, {"v": "12.0"}, {"v": "true"}
                                        ]
                                    }]
                                })
                                .to_string(),
                            )
                        }
                    }
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let clouds = Clouds::local(
            &format!("http://{addr}"),
            AwsKeys {
                access_key_id: "AKIA".to_string(),
                secret_access_key: "SECRET".to_string(),
                session_token: None,
            },
        )?;
        let now = DateTime::parse_from_rfc3339("2026-11-16T12:00:00Z")?.with_timezone(&Utc);
        let window = Window {
            start: NaiveDate::from_ymd_opt(2026, 11, 14).unwrap_or_default(),
            end: NaiveDate::from_ymd_opt(2026, 11, 16).unwrap_or_default(),
        };
        let budget = ReadBudget::new(20, Duration::from_secs(20));

        // 1. Organization discovery + multi-page BigQuery read
        let mut state = Map::new();
        let conn = settings(
            json!({
                "readScope": "organization",
                "billingExportTable": "my-billing-1.billing_ds.gcp_billing_export_resource_v1_01"
            }),
            json!({"serviceAccountJson": sa_json.clone()}),
        );
        let read = read_costs(&clouds, &conn, &mut state, window, now, &budget)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(read.complete);
        assert_eq!(read.records.len(), 2);
        assert_eq!(read.accounts.len(), 2);
        assert!(state.contains_key("organizationAccounts"));
        let created = projects_created_since(&state, window.start);
        assert_eq!(created, HashSet::from(["prod-app-2".to_string()]));
        assert!(projects_created_since(&state, window.end).is_empty());

        // Cached org projects reused within 1 day + missing table returns NotSetUp
        let conn_no_table = settings(
            json!({"readScope": "organization"}),
            json!({"serviceAccountJson": sa_json.clone()}),
        );
        let no_table = read_costs(&clouds, &conn_no_table, &mut state, window, now, &budget)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(no_table.accounts[0].state, CostState::NotSetUp);

        // Invalid table name returns NotSetUp
        let conn_bad_table = settings(
            json!({"projectIds": "my-billing-1", "billingExportTable": "bad"}),
            json!({"serviceAccountJson": sa_json.clone()}),
        );
        let bad_table = read_costs(&clouds, &conn_bad_table, &mut state, window, now, &budget)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(bad_table.accounts[0].state, CostState::NotSetUp);

        // 404 table error maps to NotSetUp with warning
        let sa_nf = json!({
            "client_email": "billing@notfound-proj.iam.gserviceaccount.com",
            "private_key": pem.as_str(),
            "project_id": "notfound-proj",
            "token_uri": "https://oauth2.googleapis.com/token"
        })
        .to_string();
        let conn_nf = settings(
            json!({"projectIds": "notfound-proj", "billingExportTable": "notfound-proj.ds.gcp_billing_export_v1_01"}),
            json!({"serviceAccountJson": sa_nf}),
        );
        let nf_read = read_costs(&clouds, &conn_nf, &mut state, window, now, &budget)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(!nf_read.complete);
        assert_eq!(nf_read.accounts[0].state, CostState::NotSetUp);

        Ok(())
    }

    #[tokio::test]
    async fn gcp_costs_coverage_push_key_validation_token_and_request_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. read_key validation errors & default token_uri
        let key_rsa = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
        let der: Pkcs8V1Der<'static> = key_rsa.as_der()?;
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            base64::engine::general_purpose::STANDARD.encode(der.as_ref())
        );
        assert!(read_key(&settings(json!({}), json!({}))).is_err());
        assert!(read_key(&settings(
            json!({}),
            json!({"serviceAccountJson": "not-json"})
        ))
        .is_err());
        assert!(read_key(&settings(
            json!({}),
            json!({"serviceAccountJson": r#"{"client_email":"","private_key":""}"#})
        ))
        .is_err());
        assert!(read_key(&settings(
            json!({}),
            json!({"serviceAccountJson": json!({"client_email":"a@b","private_key":pem,"token_uri":"https://evil.example/tok"}).to_string()})
        ))
        .is_err());
        let valid_default = read_key(&settings(
            json!({}),
            json!({"serviceAccountJson": json!({"client_email":"a@b","private_key":pem,"project_id":"p1"}).to_string()}),
        ))
        .map_err(|e| e.message)?;
        assert_eq!(valid_default.project_id(), "p1");

        // 2. classify disabled API vs permission 403
        let disabled = classify(
            CloudError::from_status("off", 403, "API has not been used in project".into()),
            "bigquery.googleapis.com",
        );
        assert_eq!(disabled.kind, FailureKind::Settings);
        assert!(disabled
            .message
            .contains("gcloud services enable bigquery.googleapis.com"));
        let perm = classify(
            CloudError::from_status("denied", 403, "missing role".into()),
            "bigquery.googleapis.com",
        );
        assert_eq!(perm.kind, FailureKind::Permission);

        // 3. sign_in errors (400, empty token, unreachable) + request errors (non-JSON-object 200, 503 retry -> 403, unreachable, budget spent)
        let queue =
            std::sync::Arc::new(parking_lot::Mutex::new(std::collections::VecDeque::from([
                (
                    StatusCode::BAD_REQUEST,
                    r#"{"error_description":"revoked"}"#.to_string(),
                ),
                (StatusCode::OK, r#"{"access_token":""}"#.to_string()),
                (StatusCode::OK, "[]".to_string()),
                (StatusCode::SERVICE_UNAVAILABLE, "busy".to_string()),
                (
                    StatusCode::FORBIDDEN,
                    r#"{"error":{"message":"permission denied"}}"#.to_string(),
                ),
            ])));
        let queue_srv = std::sync::Arc::clone(&queue);
        let app = Router::new().fallback(any(move || {
            let queue_srv = std::sync::Arc::clone(&queue_srv);
            async move {
                queue_srv
                    .lock()
                    .pop_front()
                    .unwrap_or((StatusCode::OK, "{}".to_string()))
            }
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let clouds = Clouds::local(
            &format!("http://{addr}"),
            AwsKeys {
                access_key_id: "AKIA".into(),
                secret_access_key: "SECRET".into(),
                session_token: None,
            },
        )?;
        let dead = Clouds::local(
            "http://127.0.0.1:1",
            AwsKeys {
                access_key_id: "AKIA".into(),
                secret_access_key: "SECRET".into(),
                session_token: None,
            },
        )?;
        let conn = settings(
            json!({}),
            json!({"serviceAccountJson": json!({"client_email":"a@b","private_key":pem,"project_id":"p1"}).to_string()}),
        );
        assert!(sign_in(&clouds, &conn, &valid_default).await.is_err());
        assert!(sign_in(&clouds, &conn, &valid_default).await.is_err());
        assert!(sign_in(&dead, &conn, &valid_default).await.is_err());

        let budget = ReadBudget::new(10, Duration::from_secs(10));
        // Non-JSON-object 200 ("[]")
        assert!(request(
            &clouds,
            "tok",
            &format!("http://{addr}/arr"),
            None,
            "q",
            "bq",
            &budget
        )
        .await
        .is_err());
        // 503 retry -> 403 error with POST body
        assert!(request(
            &clouds,
            "tok",
            &format!("http://{addr}/post"),
            Some(&json!({"q":1})),
            "q",
            "bq",
            &budget
        )
        .await
        .is_err());
        // Unreachable
        assert!(request(
            &dead,
            "tok",
            "http://127.0.0.1:1/dead",
            None,
            "q",
            "bq",
            &budget
        )
        .await
        .is_err());
        // Exhausted budget
        let zero = ReadBudget::new(0, Duration::from_secs(10));
        assert!(matches!(
            request(
                &clouds,
                "tok",
                &format!("http://{addr}/x"),
                None,
                "q",
                "bq",
                &zero
            )
            .await,
            Err(ReadError::BudgetSpent)
        ));

        // describe_cost_failure: 403 empty query_project, 403 named query_project, 500 Failed
        let (st_own, msg_own) = describe_cost_failure(
            &ReadError::Cloud(CloudError::from_status("denied", 403, String::new())),
            "p.ds.tbl",
            "",
        );
        assert_eq!(st_own, CostState::NotAllowed);
        assert!(msg_own.contains("its own project"));
        let (st_500, _) = describe_cost_failure(
            &ReadError::Cloud(CloudError::from_status("boom", 500, String::new())),
            "p.ds.tbl",
            "p",
        );
        assert_eq!(st_500, CostState::Failed);

        // read_costs: missing billing export table, invalid table format, and failed query
        let now = DateTime::parse_from_rfc3339("2026-12-18T12:00:00Z")?.with_timezone(&Utc);
        let win = Window {
            start: chrono::NaiveDate::from_ymd_opt(2026, 12, 1).ok_or("d1")?,
            end: chrono::NaiveDate::from_ymd_opt(2026, 12, 18).ok_or("d2")?,
        };
        let conn_no_tbl = settings(
            json!({"projectId": "p1"}),
            json!({"serviceAccountJson": json!({"client_email":"a@b","private_key":pem,"project_id":"p1"}).to_string()}),
        );
        let r_no_tbl = read_costs(&clouds, &conn_no_tbl, &mut Map::new(), win, now, &budget)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(r_no_tbl.accounts[0].state, CostState::NotSetUp);

        let conn_bad_tbl = settings(
            json!({"projectId": "p1", "billingExportTable": "not_three_parts"}),
            json!({"serviceAccountJson": json!({"client_email":"a@b","private_key":pem,"project_id":"p1"}).to_string()}),
        );
        let r_bad_tbl = read_costs(&clouds, &conn_bad_tbl, &mut Map::new(), win, now, &budget)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(r_bad_tbl.accounts[0].state, CostState::NotSetUp);

        let conn_fail_tbl = settings(
            json!({"projectId": "shop-prod", "billingExportTable": "shop-prod.billing.gcp_billing_export_v1_012345_6789AB_CDEF01"}),
            json!({"serviceAccountJson": json!({"client_email":"a@b","private_key":pem,"project_id":"shop-prod"}).to_string()}),
        );
        let r_fail = read_costs(&dead, &conn_fail_tbl, &mut Map::new(), win, now, &budget)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(r_fail.accounts[0].state, CostState::Failed);
        assert!(!r_fail.warnings.is_empty());

        // Incomplete BigQuery job past GCP_COST_MAX_CALLS -> is_too_large: true
        {
            let mut q = queue.lock();
            q.clear();
            q.push_back((StatusCode::OK, r#"{"access_token":"tok"}"#.to_string()));
            for _ in 0..=GCP_COST_MAX_CALLS {
                q.push_back((
                    StatusCode::OK,
                    r#"{"jobComplete":false,"jobReference":{"jobId":"job-1","location":"US"}}"#
                        .to_string(),
                ));
            }
        }
        let big_budget = ReadBudget::new(
            u32::try_from(GCP_COST_MAX_CALLS).unwrap_or(20) + 5,
            Duration::from_secs(10),
        );
        let r_slow = read_costs(
            &clouds,
            &conn_fail_tbl,
            &mut Map::new(),
            win,
            now,
            &big_budget,
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert!(!r_slow.complete);
        assert!(r_slow.is_too_large);
        assert_eq!(r_slow.accounts[0].state, CostState::Failed);
        assert!(r_slow
            .warnings
            .iter()
            .any(|w| w.contains("took longer than one read waits")));

        srv.abort();
        Ok(())
    }
}
