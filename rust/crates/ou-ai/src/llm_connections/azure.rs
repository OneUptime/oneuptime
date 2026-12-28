//! Azure OpenAI and Microsoft Foundry (Node's `AzureOpenAIConnector` and `AzureMonitorClient`):
//! every Azure OpenAI and Foundry resource of a subscription, read from Azure Monitor's platform
//! metrics - tokens and requests per day, per resource and model - signed in as an app
//! registration with the Monitoring Reader role on the subscription.
//!
//! Azure Monitor counts tokens, not money, and names no person or key: the cost is OneUptime's
//! list-price estimate (written by [`super::writer`]), and the person and key stay empty.
//!
//! - `GET {arm}/subscriptions/{id}/providers/Microsoft.CognitiveServices/accounts`: the
//!   resources (`value[]`, `nextLink`).
//! - `GET {arm}{account id}/deployments`: each deployment's model.
//! - `GET {arm}{account id}/providers/Microsoft.Insights/metrics`: daily totals.
//!
//! The newer per-model metrics (`InputTokens`, `OutputTokens`, `ModelRequests`, split by
//! `ModelName`) are read first. A resource that has none of them - an older Azure OpenAI
//! resource - is read from `ProcessedPromptTokens`, `GeneratedTokens` and
//! `AzureOpenAIRequests`, split by deployment, and each deployment is named by its model.

use std::collections::HashMap;
use std::time::Duration;

use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{Map, Value};

use super::entra::{validate_guid, validate_tenant_id, EntraTokenClient, MicrosoftCloud};
use super::error::{FailureKind, LlmProviderError};
use super::http::{
    build_query_string, encode_uri_component, get_json, read_array, read_object, Step,
};
use super::usage::{read_text, UsageFetch, UsageRecord, UsageWindow};
use super::{ConnectorTransport, Settings};

/// The resource list's API version (`AZURE_RESOURCE_API_VERSION`).
pub const AZURE_RESOURCE_API_VERSION: &str = "2024-10-01";

/// Azure Monitor's API version (`AZURE_METRICS_API_VERSION`).
pub const AZURE_METRICS_API_VERSION: &str = "2023-10-01";

/// The resource kinds that serve models: Azure OpenAI and Foundry (`AZURE_MODEL_ACCOUNT_KINDS`).
pub const AZURE_MODEL_ACCOUNT_KINDS: [&str; 2] = ["openai", "aiservices"];

/// Series per metric a request returns (Azure's default is 10).
const METRICS_TOP: usize = 500;

/// The most pages a list follows.
const MAX_LIST_PAGES: usize = 20;

/// Resources read in one read, so a sprawling subscription stays bounded (`MAX_ACCOUNTS`).
pub const MAX_ACCOUNTS: usize = 50;

/// The per-model metrics (`MODEL_METRICS`).
pub const MODEL_METRICS: [&str; 6] = [
    "InputTokens",
    "OutputTokens",
    "ModelRequests",
    "cacheReadInputTokens",
    "ephemeral5mInputTokens",
    "ephemeral1hInputTokens",
];

/// An older resource's metrics, which name only the deployment (`LEGACY_METRICS`).
pub const LEGACY_METRICS: [&str; 3] = [
    "ProcessedPromptTokens",
    "GeneratedTokens",
    "AzureOpenAIRequests",
];

/// What an Azure failure names.
const PROVIDER_TITLE: &str = "Azure";

/// The settings' own rules (`validateSettings`): a tenant, a client and a subscription Entra
/// and Resource Manager take, and a cloud OneUptime knows.
///
/// # Errors
///
/// What is wrong, for the form.
pub fn validate(settings: &Settings) -> Result<(), String> {
    validate_tenant_id(&settings.config_text("tenantId"))?;
    validate_guid(&settings.config_text("clientId"), "Application (client) ID")?;
    validate_guid(&settings.config_text("subscriptionId"), "Subscription ID")?;
    MicrosoftCloud::resolve(&settings.config_text("cloud"))?;
    Ok(())
}

/// A resource that serves models (`AzureModelAccount`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelAccount {
    /// Its Resource Manager id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// `OpenAI` or `AIServices`.
    pub kind: String,
    /// Its region.
    pub location: String,
}

/// One day's total of one metric, in one series (`AzureMetricPoint`).
#[derive(Debug, Clone, PartialEq)]
pub struct MetricPoint {
    /// The metric.
    pub metric: String,
    /// Its UTC day.
    pub day: DateTime<Utc>,
    /// The day's total.
    pub total: f64,
    /// The series' dimensions, by lower-cased name.
    pub dimensions: HashMap<String, String>,
}

/// `assertResourceId`: a resource id goes into a URL path, so only the shape Resource Manager
/// gives - nothing that could leave the path.
///
/// # Errors
///
/// Anything else.
pub fn assert_resource_id(id: &str) -> Result<(), LlmProviderError> {
    if !id.starts_with("/subscriptions/")
        || id.contains('?')
        || id.contains('#')
        || id.contains("..")
        || id.contains("//")
        || id.len() > 1000
    {
        let shown = String::from_utf16_lossy(&id.encode_utf16().take(100).collect::<Vec<u16>>());
        return Err(LlmProviderError::new(
            &format!("Not an Azure resource id: {shown}"),
            FailureKind::Other,
            &[],
        ));
    }
    Ok(())
}

/// The day series of an Azure Monitor answer (`readMetricPoints`): `{ value: [{ name: { value },
/// timeseries: [{ metadatavalues: [{ name: { value }, value }], data: [{ timeStamp, total }]
/// }] }] }`. A point with no total, a zero one or no time is left out.
pub fn read_metric_points(response: &Map<String, Value>) -> Vec<MetricPoint> {
    let mut points = Vec::new();
    for metric in read_array(response.get("value")) {
        let metric = read_object(Some(metric));
        let metric_name = read_text(read_object(metric.get("name")).get("value"));
        for series in read_array(metric.get("timeseries")) {
            let series = read_object(Some(series));
            let mut dimensions = HashMap::new();
            for value in read_array(series.get("metadatavalues")) {
                let value = read_object(Some(value));
                let name = read_text(read_object(value.get("name")).get("value")).to_lowercase();
                if !name.is_empty() {
                    dimensions.insert(name, read_text(value.get("value")));
                }
            }
            for point in read_array(series.get("data")) {
                let point = read_object(Some(point));
                let total = match point.get("total") {
                    Some(Value::Number(number)) => number.as_f64(),
                    Some(Value::String(text)) if !text.trim().is_empty() => {
                        text.trim().parse::<f64>().ok()
                    }
                    _ => None,
                };
                let Some(total) = total.filter(|total| total.is_finite() && *total != 0.0) else {
                    continue;
                };
                let Some(day) = utc_day_of(&read_text(point.get("timeStamp"))) else {
                    continue;
                };
                points.push(MetricPoint {
                    metric: metric_name.clone(),
                    day,
                    total,
                    dimensions: dimensions.clone(),
                });
            }
        }
    }
    points
}

/// The UTC day an ISO time falls on.
fn utc_day_of(text: &str) -> Option<DateTime<Utc>> {
    let at = DateTime::parse_from_rfc3339(text).ok()?.with_timezone(&Utc);
    NaiveDate::from_ymd_opt(
        chrono::Datelike::year(&at),
        chrono::Datelike::month(&at),
        chrono::Datelike::day(&at),
    )?
    .and_hms_opt(0, 0, 0)
    .map(|day| day.and_utc())
}

/// One record per day and model of a resource (`toRecords`), from the per-model metrics
/// (dimension `modelname`) or, with `deployment_models`, the per-deployment ones (dimension
/// `modeldeploymentname`).
pub fn to_records(
    account: &ModelAccount,
    points: &[MetricPoint],
    deployment_models: Option<&HashMap<String, String>>,
) -> Vec<UsageRecord> {
    let mut order: Vec<(DateTime<Utc>, String)> = Vec::new();
    let mut records: HashMap<(DateTime<Utc>, String), UsageRecord> = HashMap::new();
    for point in points {
        let deployment = point
            .dimensions
            .get("modeldeploymentname")
            .cloned()
            .unwrap_or_default();
        let model = match deployment_models {
            Some(models) => models
                .get(&deployment)
                .cloned()
                .unwrap_or_else(|| deployment.clone()),
            None => point
                .dimensions
                .get("modelname")
                .filter(|name| !name.is_empty())
                .cloned()
                .unwrap_or_else(|| deployment.clone()),
        };
        let key = (point.day, model.clone());
        let record = records.entry(key.clone()).or_insert_with(|| {
            order.push(key);
            UsageRecord {
                day: point.day,
                model,
                person: String::new(),
                project: account.name.clone(),
                api_key: String::new(),
                input_tokens: 0.0,
                output_tokens: 0.0,
                cache_read_tokens: 0.0,
                cache_write_tokens: 0.0,
                requests: None,
                cost_usd: None,
            }
        });
        match point.metric.as_str() {
            "InputTokens" | "ProcessedPromptTokens" => record.input_tokens += point.total,
            "OutputTokens" | "GeneratedTokens" => record.output_tokens += point.total,
            "ModelRequests" | "AzureOpenAIRequests" => {
                record.requests = Some(record.requests.unwrap_or(0.0) + point.total);
            }
            "cacheReadInputTokens" => record.cache_read_tokens += point.total,
            "ephemeral5mInputTokens" | "ephemeral1hInputTokens" => {
                record.cache_write_tokens += point.total;
            }
            _ => {}
        }
    }
    order
        .into_iter()
        .filter_map(|key| records.remove(&key))
        .collect()
}

/// Azure Resource Manager and Azure Monitor, as the connection reads them.
pub struct MonitorClient<'a> {
    transport: &'a dyn ConnectorTransport,
    tokens: EntraTokenClient<'a>,
    subscription_id: String,
    cloud: MicrosoftCloud,
    client_secret: String,
    timeout: Option<Duration>,
    requests: usize,
}

/// A client holds a secret: only how much it read is printed.
impl std::fmt::Debug for MonitorClient<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MonitorClient")
            .field("cloud", &self.cloud)
            .field("requests", &self.requests)
            .finish_non_exhaustive()
    }
}

impl<'a> MonitorClient<'a> {
    /// A client of the subscription the settings name.
    ///
    /// # Errors
    ///
    /// Settings that cannot sign in, said for the form.
    pub fn new(
        transport: &'a dyn ConnectorTransport,
        settings: &Settings,
        timeout: Option<Duration>,
    ) -> Result<Self, String> {
        let subscription_id = settings.config_text("subscriptionId");
        validate_guid(&subscription_id, "Subscription ID")?;
        let cloud = MicrosoftCloud::resolve(&settings.config_text("cloud"))?;
        let client_secret = settings.secret_text("clientSecret");
        let tokens = EntraTokenClient::new(
            transport,
            &settings.config_text("tenantId"),
            &settings.config_text("clientId"),
            &client_secret,
            cloud,
            PROVIDER_TITLE,
            timeout,
        )?;
        Ok(Self {
            transport,
            tokens,
            subscription_id,
            cloud,
            client_secret,
            timeout,
            requests: 0,
        })
    }

    /// The requests made so far, the sign-ins among them (`getRequestCount`).
    pub fn request_count(&self) -> usize {
        self.requests + self.tokens.requests
    }

    fn management_base_url(&self) -> &'static str {
        self.cloud.endpoints().management_base_url
    }

    async fn get(&mut self, url: &str, step: &str) -> Result<Map<String, Value>, LlmProviderError> {
        let token = self.tokens.access_token(self.management_base_url()).await?;
        self.requests += 1;
        let secrets = [self.client_secret.clone(), token.clone()];
        get_json(
            self.transport,
            url,
            &[
                ("Authorization", format!("Bearer {token}")),
                ("Accept", "application/json".to_string()),
            ],
            self.timeout,
            Step {
                step,
                provider_title: PROVIDER_TITLE,
                secret_values: &secrets,
            },
        )
        .await
    }

    /// The items of every page, following `nextLink` only on the management host: a link
    /// elsewhere is not followed with the token (`listPaged`).
    async fn list_paged(
        &mut self,
        first_url: String,
        step: &str,
    ) -> Result<Vec<Map<String, Value>>, LlmProviderError> {
        let mut items = Vec::new();
        let mut url = first_url;
        let management_host = host_of(self.management_base_url());
        for _ in 0..MAX_LIST_PAGES {
            if url.is_empty() {
                break;
            }
            let response = self.get(&url, step).await?;
            items.extend(
                read_array(response.get("value"))
                    .iter()
                    .map(|item| read_object(Some(item))),
            );
            let next = read_text(response.get("nextLink"));
            if next.is_empty() || next == url {
                break;
            }
            match host_of(&next) {
                Some(host) if Some(&host) == management_host.as_ref() => url = next,
                _ => break,
            }
        }
        Ok(items)
    }

    /// The subscription's Azure OpenAI and Foundry resources (`listModelAccounts`).
    ///
    /// # Errors
    ///
    /// A page's failure.
    pub async fn list_model_accounts(&mut self) -> Result<Vec<ModelAccount>, LlmProviderError> {
        let url = format!(
            "{}/subscriptions/{}/providers/Microsoft.CognitiveServices/accounts?{}",
            self.management_base_url(),
            encode_uri_component(self.subscription_id.trim()),
            build_query_string(&[("api-version", AZURE_RESOURCE_API_VERSION.to_string())])
        );
        Ok(self
            .list_paged(url, "resources request")
            .await?
            .iter()
            .map(|account| ModelAccount {
                id: read_text(account.get("id")),
                name: read_text(account.get("name")),
                kind: read_text(account.get("kind")),
                location: read_text(account.get("location")),
            })
            .filter(|account| {
                !account.id.is_empty()
                    && AZURE_MODEL_ACCOUNT_KINDS.contains(&account.kind.to_lowercase().as_str())
            })
            .collect())
    }

    /// Each deployment's name, and the model it serves (`listDeploymentModels`).
    ///
    /// # Errors
    ///
    /// A resource id of another shape, or a page's failure.
    pub async fn list_deployment_models(
        &mut self,
        account_id: &str,
    ) -> Result<HashMap<String, String>, LlmProviderError> {
        assert_resource_id(account_id)?;
        let url = format!(
            "{}{account_id}/deployments?{}",
            self.management_base_url(),
            build_query_string(&[("api-version", AZURE_RESOURCE_API_VERSION.to_string())])
        );
        let mut models = HashMap::new();
        for deployment in self.list_paged(url, "deployments request").await? {
            let name = read_text(deployment.get("name"));
            let model = read_object(read_object(deployment.get("properties")).get("model"));
            if !name.is_empty() {
                let model_name = read_text(model.get("name"));
                models.insert(
                    name.clone(),
                    if model_name.is_empty() {
                        name
                    } else {
                        model_name
                    },
                );
            }
        }
        Ok(models)
    }

    /// Daily totals of some metrics of one resource, split by its dimensions, each filtered
    /// with `'*'` (`getDailyMetrics`).
    ///
    /// # Errors
    ///
    /// A resource id of another shape, or the request's failure.
    pub async fn daily_metrics(
        &mut self,
        account_id: &str,
        metric_names: &[&str],
        dimensions: &[&str],
        window: UsageWindow,
    ) -> Result<Vec<MetricPoint>, LlmProviderError> {
        assert_resource_id(account_id)?;
        let filter = dimensions
            .iter()
            .map(|dimension| format!("{dimension} eq '*'"))
            .collect::<Vec<_>>()
            .join(" and ");
        let url = format!(
            "{}{account_id}/providers/Microsoft.Insights/metrics?{}",
            self.management_base_url(),
            build_query_string(&[
                ("api-version", AZURE_METRICS_API_VERSION.to_string()),
                ("metricnames", metric_names.join(",")),
                (
                    "timespan",
                    format!("{}/{}", iso(window.start_day), iso(window.end_day))
                ),
                ("interval", "P1D".to_string()),
                ("aggregation", "Total".to_string()),
                ("$filter", filter),
                ("top", METRICS_TOP.to_string()),
            ])
        );
        let response = self.get(&url, "metrics request").await?;
        Ok(read_metric_points(&response))
    }
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// The host of `url` (JavaScript's `new URL(url).host`), none when it is no URL.
fn host_of(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    let host = parsed.host_str()?.to_lowercase();
    Some(match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host,
    })
}

/// One resource's records (`readAccount`): its per-model metrics, or an older resource's
/// per-deployment ones named by the models the deployments serve.
async fn read_account(
    client: &mut MonitorClient<'_>,
    account: &ModelAccount,
    window: UsageWindow,
) -> Result<Vec<UsageRecord>, LlmProviderError> {
    let points = client
        .daily_metrics(
            &account.id,
            &MODEL_METRICS,
            &["ModelDeploymentName", "ModelName"],
            window,
        )
        .await?;
    if !points.is_empty() {
        return Ok(to_records(account, &points, None));
    }
    let legacy = client
        .daily_metrics(
            &account.id,
            &LEGACY_METRICS,
            &["ModelDeploymentName"],
            window,
        )
        .await?;
    if legacy.is_empty() {
        return Ok(Vec::new());
    }
    let models = client.list_deployment_models(&account.id).await?;
    Ok(to_records(account, &legacy, Some(&models)))
}

/// One read of the subscription over `window` (`fetchUsage`).
///
/// # Errors
///
/// A request's failure; a subscription the app registration sees no resource in fails as a
/// missing permission, with the role to give.
pub async fn fetch_usage(
    client: &mut MonitorClient<'_>,
    subscription_id: &str,
    window: UsageWindow,
) -> Result<UsageFetch, LlmProviderError> {
    let accounts = client.list_model_accounts().await?;
    // A list that succeeds with none has nothing to read: a role on scopes that hold none of
    // them, or the wrong subscription (#12551). Taken for a quiet account, it moved the reads
    // on past days nobody read.
    if accounts.is_empty() {
        return Err(LlmProviderError::new(
            &format!("The app registration can see no Azure OpenAI or Foundry resource in subscription {subscription_id}: check that it is the subscription that holds them. Give the app registration the Monitoring Reader role on the subscription, or on the resource groups, that hold them."),
            FailureKind::Permission,
            &[],
        ));
    }
    let mut warnings = Vec::new();
    if accounts.len() > MAX_ACCOUNTS {
        warnings.push(format!(
            "The subscription has {} Azure OpenAI and Foundry resources; the first {MAX_ACCOUNTS} are read.",
            accounts.len()
        ));
    }
    let read: Vec<&ModelAccount> = accounts.iter().take(MAX_ACCOUNTS).collect();
    let mut records = Vec::new();
    for account in &read {
        records.extend(read_account(client, account, window).await?);
    }
    Ok(UsageFetch {
        records,
        request_count: client.request_count(),
        warnings,
        resources: Some(read.len()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn account() -> ModelAccount {
        ModelAccount {
            id: "/subscriptions/s/resourceGroups/g/providers/Microsoft.CognitiveServices/accounts/eastus-ai".to_string(),
            name: "eastus-ai".to_string(),
            kind: "OpenAI".to_string(),
            location: "eastus".to_string(),
        }
    }

    fn series(metric: &str, dimensions: Value, data: Value) -> Value {
        json!({
            "name": { "value": metric },
            "timeseries": [{ "metadatavalues": dimensions, "data": data }]
        })
    }

    #[test]
    fn the_metrics_are_read_per_day_and_dimension() {
        let response = json!({
            "value": [
                series(
                    "InputTokens",
                    json!([
                        { "name": { "value": "ModelDeploymentName" }, "value": "chat" },
                        { "name": { "value": "ModelName" }, "value": "gpt-4o" }
                    ]),
                    json!([
                        { "timeStamp": "2026-12-10T00:00:00Z", "total": 1200 },
                        { "timeStamp": "2026-12-11T00:00:00Z", "total": 0 },
                        { "timeStamp": "2026-12-12T00:00:00Z" },
                        { "timeStamp": "not a time", "total": 5 }
                    ])
                ),
                series(
                    "ModelRequests",
                    json!([{ "name": { "value": "ModelName" }, "value": "gpt-4o" }]),
                    json!([{ "timeStamp": "2026-12-10T00:00:00Z", "total": 7 }])
                )
            ]
        });
        let points = read_metric_points(response.as_object().unwrap_or(&Map::new()));
        assert_eq!(points.len(), 2);
        assert_eq!(points[0].metric, "InputTokens");
        assert_eq!(points[0].total, 1200.0);
        assert_eq!(
            points[0].dimensions.get("modelname").map(String::as_str),
            Some("gpt-4o")
        );
        assert_eq!(points[0].day.to_rfc3339(), "2026-12-10T00:00:00+00:00");

        let records = to_records(&account(), &points, None);
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(
            (
                record.model.as_str(),
                record.project.as_str(),
                record.person.as_str()
            ),
            ("gpt-4o", "eastus-ai", "")
        );
        assert_eq!(
            (record.input_tokens, record.requests, record.cost_usd),
            (1200.0, Some(7.0), None)
        );
    }

    #[test]
    fn an_older_resource_names_each_deployment_by_its_model() {
        let point = |metric: &str, deployment: &str, total: f64| MetricPoint {
            metric: metric.to_string(),
            day: DateTime::parse_from_rfc3339("2026-12-10T00:00:00Z")
                .map(|at| at.with_timezone(&Utc))
                .unwrap_or_default(),
            total,
            dimensions: HashMap::from([(
                "modeldeploymentname".to_string(),
                deployment.to_string(),
            )]),
        };
        let models = HashMap::from([("chat".to_string(), "gpt-4o-mini".to_string())]);
        let records = to_records(
            &account(),
            &[
                point("ProcessedPromptTokens", "chat", 100.0),
                point("GeneratedTokens", "chat", 40.0),
                point("AzureOpenAIRequests", "chat", 3.0),
                point("ProcessedPromptTokens", "gone", 9.0),
                point("cacheReadInputTokens", "chat", 10.0),
                point("ephemeral5mInputTokens", "chat", 2.0),
                point("ephemeral1hInputTokens", "chat", 1.0),
            ],
            Some(&models),
        );
        let summary: Vec<String> = records
            .iter()
            .map(|record| {
                format!(
                    "{} in {} out {} read {} written {} requests {:?}",
                    record.model,
                    record.input_tokens,
                    record.output_tokens,
                    record.cache_read_tokens,
                    record.cache_write_tokens,
                    record.requests
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                "gpt-4o-mini in 100 out 40 read 10 written 3 requests Some(3.0)",
                "gone in 9 out 0 read 0 written 0 requests None",
            ]
        );
    }

    #[test]
    fn only_a_resource_id_goes_into_a_path() {
        assert!(assert_resource_id(&account().id).is_ok());
        for id in [
            "https://evil.example/x",
            "/subscriptions/s/../x",
            "/subscriptions/s?x=1",
            "/subscriptions/s#x",
            "/subscriptions//x",
        ] {
            let failure = assert_resource_id(id).err().map(|error| error.message);
            assert_eq!(failure, Some(format!("Not an Azure resource id: {id}")));
        }
        assert_eq!(
            host_of("https://management.azure.com/x?y"),
            Some("management.azure.com".to_string())
        );
        assert_eq!(host_of("not a url"), None);
    }
}
