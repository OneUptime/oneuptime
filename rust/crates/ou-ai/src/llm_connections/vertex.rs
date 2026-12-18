//! Google Vertex AI (Node's `GoogleVertexAIConnector`, `GoogleMonitoringClient` and
//! `GoogleServiceAccountToken`): Vertex AI's models in one Google Cloud project - Gemini, and
//! Model Garden's partner models such as Claude - read from the Cloud Monitoring metrics Vertex
//! AI publishes for the `aiplatform.googleapis.com/PublisherModel` resource, signed in as a
//! service account with the Monitoring Viewer role on the project.
//!
//! - `publisher/online_serving/token_count`: tokens, label `type` = `input` or `output`.
//! - `publisher/online_serving/model_invocation_count`: requests.
//!
//! Both are read as hourly sums grouped by the resource's `model_user_id` (the model) and
//! `location` (the Region, kept as the project), and added up into UTC days here. Cloud
//! Monitoring counts tokens, not money, and names no person or key: the cost is OneUptime's
//! list-price estimate ([`super::writer`]).

use std::collections::HashMap;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_security_connectors::google::{describe_sign_in_failure, ServiceAccount};
use serde_json::{Map, Value};

use super::error::{FailureKind, LlmProviderError};
use super::http::{
    build_query_string, encode_uri_component, get_json, read_array, read_object, send_json, Step,
    LLM_PROVIDER_DEFAULT_TIMEOUT,
};
use super::usage::{read_count, read_text, start_of_utc_day, UsageFetch, UsageRecord, UsageWindow};
use super::{ConnectorTransport, Settings};

/// Tokens (`VERTEX_TOKEN_COUNT_METRIC`).
pub const VERTEX_TOKEN_COUNT_METRIC: &str =
    "aiplatform.googleapis.com/publisher/online_serving/token_count";

/// Requests (`VERTEX_INVOCATION_COUNT_METRIC`).
pub const VERTEX_INVOCATION_COUNT_METRIC: &str =
    "aiplatform.googleapis.com/publisher/online_serving/model_invocation_count";

const MODEL_LABEL: &str = "resource.label.model_user_id";
const LOCATION_LABEL: &str = "resource.label.location";
const TOKEN_TYPE_LABEL: &str = "metric.label.type";

/// Cloud Monitoring (`GOOGLE_MONITORING_BASE_URL`).
pub const GOOGLE_MONITORING_BASE_URL: &str = "https://monitoring.googleapis.com/v3";

/// What the service account's token may do (`GOOGLE_MONITORING_READ_SCOPE`).
pub const GOOGLE_MONITORING_READ_SCOPE: &str = "https://www.googleapis.com/auth/monitoring.read";

const PAGE_SIZE: usize = 10_000;
const MAX_PAGES: usize = 20;
const PROVIDER_TITLE: &str = "Google Cloud Monitoring";

/// A token is asked for again this long before Google says it expires.
const EXPIRY_SLACK: chrono::Duration = chrono::Duration::seconds(60);

/// How long a token Google gives no lifetime for is kept.
const DEFAULT_TOKEN_LIFETIME_SECONDS: f64 = 5.0 * 60.0;

const HOUR_MILLISECONDS: i64 = 60 * 60 * 1000;

/// `validateProjectId`: 6 to 30 lowercase letters, digits and hyphens, starting with a letter
/// and not ending with a hyphen (`/^[a-z][a-z0-9-]{4,28}[a-z0-9]$/`). It goes into a URL path,
/// so nothing else is taken.
///
/// # Errors
///
/// What the setting must be.
pub fn validate_project_id(project_id: &str) -> Result<(), String> {
    let bytes = project_id.trim().as_bytes();
    let is_project_id = (6..=30).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes[1..bytes.len() - 1]
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
        && (bytes[bytes.len() - 1].is_ascii_lowercase() || bytes[bytes.len() - 1].is_ascii_digit());
    if is_project_id {
        Ok(())
    } else {
        Err("Project ID must be a Google Cloud project id: 6-30 lowercase letters, digits and hyphens, such as my-project-123456.".to_string())
    }
}

/// The settings' own rules (`validateSettings`): a project id, and a service account key
/// Google takes.
///
/// # Errors
///
/// What is wrong, for the form.
pub fn validate(settings: &Settings) -> Result<(), String> {
    validate_project_id(&settings.config_text("projectId"))?;
    let key = settings.secret_text("serviceAccountJson");
    if key.is_empty() {
        return Err("Service account key (JSON) is required.".to_string());
    }
    ServiceAccount::read(&key).map_err(|error| error.message().to_string())?;
    Ok(())
}

/// One hour of one series (`GoogleMonitoringPoint`).
#[derive(Debug, Clone, PartialEq)]
pub struct MonitoringPoint {
    /// The start of the hour it covers.
    pub hour: DateTime<Utc>,
    /// The hour's sum.
    pub value: f64,
    /// The metric's labels.
    pub metric_labels: HashMap<String, String>,
    /// The resource's labels.
    pub resource_labels: HashMap<String, String>,
}

/// JavaScript's `Number(value)` for what a time series' value holds.
fn js_number(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) if text.trim().is_empty() => 0.0,
        Value::String(text) => text.trim().parse::<f64>().unwrap_or(f64::NAN),
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        _ => f64::NAN,
    }
}

fn labels(raw: Option<&Value>) -> HashMap<String, String> {
    read_object(raw)
        .iter()
        .map(|(key, value)| (key.clone(), read_text(Some(value))))
        .collect()
}

fn millis_of(text: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.timestamp_millis())
}

/// The hours of a `timeSeries.list` answer (`readPoints`): `{ timeSeries: [{ metric: { labels },
/// resource: { labels }, points: [{ interval: { startTime, endTime }, value: { int64Value } }] }] }`.
/// An aligned point covers the hour before its end; a point with no value, a zero one or no
/// time is left out.
pub fn read_points(response: &Map<String, Value>) -> Vec<MonitoringPoint> {
    let mut points = Vec::new();
    for series in read_array(response.get("timeSeries")) {
        let series = read_object(Some(series));
        let metric_labels = labels(read_object(series.get("metric")).get("labels"));
        let resource_labels = labels(read_object(series.get("resource")).get("labels"));
        for point in read_array(series.get("points")) {
            let point = read_object(Some(point));
            let interval = read_object(point.get("interval"));
            let value = read_object(point.get("value"));
            let numeric = match value.get("int64Value").filter(|value| !value.is_null()) {
                Some(int) => js_number(int),
                None => value
                    .get("doubleValue")
                    .filter(|value| !value.is_null())
                    .map_or(f64::NAN, js_number),
            };
            let start = millis_of(&read_text(interval.get("startTime")));
            let end = millis_of(&read_text(interval.get("endTime")));
            let hour_start = match (start, end) {
                (Some(start), Some(end)) if start < end => Some(start),
                (_, Some(end)) => Some(end - HOUR_MILLISECONDS),
                _ => None,
            };
            let Some(hour) = hour_start.and_then(DateTime::<Utc>::from_timestamp_millis) else {
                continue;
            };
            if !numeric.is_finite() || numeric == 0.0 {
                continue;
            }
            points.push(MonitoringPoint {
                hour,
                value: numeric,
                metric_labels: metric_labels.clone(),
                resource_labels: resource_labels.clone(),
            });
        }
    }
    points
}

/// A record's identity: its UTC day, model and Region.
type DayKey = (DateTime<Utc>, String, String);

/// The hours of both metrics added up into one record per UTC day, model and Region
/// (`toRecords`).
pub fn to_records(tokens: &[MonitoringPoint], invocations: &[MonitoringPoint]) -> Vec<UsageRecord> {
    let mut order: Vec<DayKey> = Vec::new();
    let mut records: HashMap<DayKey, UsageRecord> = HashMap::new();
    let mut record_of = |point: &MonitoringPoint| -> DayKey {
        let day = start_of_utc_day(point.hour);
        let model = point
            .resource_labels
            .get("model_user_id")
            .cloned()
            .unwrap_or_default();
        let location = point
            .resource_labels
            .get("location")
            .cloned()
            .unwrap_or_default();
        let key = (day, model.clone(), location.clone());
        records.entry(key.clone()).or_insert_with(|| {
            order.push(key.clone());
            UsageRecord {
                day,
                model,
                person: String::new(),
                project: location,
                api_key: String::new(),
                input_tokens: 0.0,
                output_tokens: 0.0,
                cache_read_tokens: 0.0,
                cache_write_tokens: 0.0,
                requests: Some(0.0),
                cost_usd: None,
            }
        });
        key
    };
    let mut adds: Vec<(DayKey, &str, f64)> = Vec::new();
    for point in tokens {
        let key = record_of(point);
        let kind = point
            .metric_labels
            .get("type")
            .map(|kind| kind.to_lowercase())
            .unwrap_or_default();
        match kind.as_str() {
            "input" => adds.push((key, "input", point.value)),
            "output" => adds.push((key, "output", point.value)),
            _ => {}
        }
    }
    for point in invocations {
        let key = record_of(point);
        adds.push((key, "requests", point.value));
    }
    for (key, what, value) in adds {
        if let Some(record) = records.get_mut(&key) {
            match what {
                "input" => record.input_tokens += value,
                "output" => record.output_tokens += value,
                _ => record.requests = Some(record.requests.unwrap_or(0.0) + value),
            }
        }
    }
    order
        .into_iter()
        .filter_map(|key| records.remove(&key))
        .collect()
}

/// Cloud Monitoring's `timeSeries.list`, as the connection reads it.
pub struct MonitoringClient<'a> {
    transport: &'a dyn ConnectorTransport,
    account: ServiceAccount,
    project_id: String,
    timeout: Option<Duration>,
    token: Option<(String, DateTime<Utc>)>,
    requests: usize,
    sign_ins: usize,
}

/// A client holds a key and a token: only how much it read is printed.
impl std::fmt::Debug for MonitoringClient<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MonitoringClient")
            .field("requests", &self.requests)
            .field("sign_ins", &self.sign_ins)
            .finish_non_exhaustive()
    }
}

impl<'a> MonitoringClient<'a> {
    /// A client of the project the settings name, as their service account.
    ///
    /// # Errors
    ///
    /// Settings that cannot sign in, said for the form.
    pub fn new(
        transport: &'a dyn ConnectorTransport,
        settings: &Settings,
        timeout: Option<Duration>,
    ) -> Result<Self, String> {
        let project_id = settings.config_text("projectId");
        validate_project_id(&project_id)?;
        let account = ServiceAccount::read(&settings.secret_text("serviceAccountJson"))
            .map_err(|error| error.message().to_string())?;
        Ok(Self {
            transport,
            account,
            project_id,
            timeout,
            token: None,
            requests: 0,
            sign_ins: 0,
        })
    }

    /// The requests made so far, the sign-ins among them (`getRequestCount`).
    pub fn request_count(&self) -> usize {
        self.requests + self.sign_ins
    }

    /// A token for Cloud Monitoring, kept until it expires (`getAccessToken`).
    async fn access_token(&mut self) -> Result<String, LlmProviderError> {
        let now = Utc::now();
        if let Some((token, expires_at)) = &self.token {
            if *expires_at - EXPIRY_SLACK > now {
                return Ok(token.clone());
            }
        }
        let timeout = self
            .timeout
            .filter(|timeout| !timeout.is_zero())
            .unwrap_or(LLM_PROVIDER_DEFAULT_TIMEOUT);
        let (assertion, request) = self
            .account
            .exchange(GOOGLE_MONITORING_READ_SCOPE, None, now, timeout)
            .map_err(|error| LlmProviderError::new(error.message(), FailureKind::Settings, &[]))?;
        self.sign_ins += 1;
        let secrets = vec![self.account.private_key.clone(), assertion];
        let body = send_json(
            self.transport,
            request,
            Step {
                step: "sign-in",
                provider_title: PROVIDER_TITLE,
                secret_values: &secrets,
            },
        )
        .await
        .map_err(|failure| {
            // No answer at all, or a 2xx that was no JSON, is said as it is: only an answer
            // outside 2xx is Google's refusal or failure to sign in.
            let Some(status) = failure
                .status_code
                .filter(|status| !(200..300).contains(status))
            else {
                return failure;
            };
            let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
            let message = describe_sign_in_failure(
                PROVIDER_TITLE,
                &self.account.email,
                status,
                failure.response_body.as_deref().unwrap_or_default(),
                &secret_refs,
            );
            // Google answers a revoked or deleted key with 400 invalid_grant.
            let kind = if matches!(status, 400 | 401) {
                FailureKind::Authentication
            } else {
                failure.kind
            };
            let mut described = LlmProviderError::new(&message, kind, &secrets);
            described.status_code = Some(status);
            described.response_body = failure.response_body;
            described
        })?;
        let token = read_text(body.get("access_token"));
        if token.is_empty() {
            return Err(LlmProviderError::new(
                &format!("{PROVIDER_TITLE} sign-in returned no access token."),
                FailureKind::Authentication,
                &[],
            ));
        }
        let lifetime = match read_count(body.get("expires_in")) {
            seconds if seconds > 0.0 => seconds,
            _ => DEFAULT_TOKEN_LIFETIME_SECONDS,
        };
        let expires_at = now + chrono::Duration::milliseconds((lifetime * 1000.0) as i64);
        self.token = Some((token.clone(), expires_at));
        Ok(token)
    }

    /// Hourly sums of one metric over `[start, end)`, grouped by `group_by_fields`
    /// (`listHourlySums`); both times on the hour.
    ///
    /// # Errors
    ///
    /// The sign-in's or a page's failure.
    pub async fn list_hourly_sums(
        &mut self,
        metric_type: &str,
        group_by_fields: &[&str],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<MonitoringPoint>, LlmProviderError> {
        let mut points = Vec::new();
        let mut page_token = String::new();
        for _ in 0..MAX_PAGES {
            let token = self.access_token().await?;
            let mut params: Vec<(&str, String)> = vec![
                ("filter", format!("metric.type=\"{metric_type}\"")),
                ("interval.startTime", iso(start)),
                ("interval.endTime", iso(end)),
                ("aggregation.alignmentPeriod", "3600s".to_string()),
                ("aggregation.perSeriesAligner", "ALIGN_SUM".to_string()),
                ("aggregation.crossSeriesReducer", "REDUCE_SUM".to_string()),
            ];
            params.extend(
                group_by_fields
                    .iter()
                    .map(|field| ("aggregation.groupByFields", (*field).to_string())),
            );
            params.push(("pageSize", PAGE_SIZE.to_string()));
            params.push(("pageToken", page_token.clone()));
            self.requests += 1;
            let url = format!(
                "{GOOGLE_MONITORING_BASE_URL}/projects/{}/timeSeries?{}",
                encode_uri_component(self.project_id.trim()),
                build_query_string(&params)
            );
            let secrets = [token.clone()];
            let response = get_json(
                self.transport,
                &url,
                &[
                    ("Authorization", format!("Bearer {token}")),
                    ("Accept", "application/json".to_string()),
                ],
                self.timeout,
                Step {
                    step: "time series request",
                    provider_title: PROVIDER_TITLE,
                    secret_values: &secrets,
                },
            )
            .await?;
            points.extend(read_points(&response));
            let next = read_text(response.get("nextPageToken"));
            if next.is_empty() || next == page_token {
                break;
            }
            page_token = next;
        }
        Ok(points)
    }
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// One read of the project over `window` (`fetchUsage`): hourly points that end on the hour,
/// and never in the future.
///
/// # Errors
///
/// The sign-in's or a request's failure.
pub async fn fetch_usage(
    client: &mut MonitoringClient<'_>,
    window: UsageWindow,
    now: DateTime<Utc>,
) -> Result<UsageFetch, LlmProviderError> {
    let last_hour = DateTime::<Utc>::from_timestamp_millis(
        now.timestamp_millis().div_euclid(HOUR_MILLISECONDS) * HOUR_MILLISECONDS,
    )
    .unwrap_or(now);
    let end = window.end_day.min(last_hour);
    if end <= window.start_day {
        return Ok(UsageFetch::default());
    }
    let tokens = client
        .list_hourly_sums(
            VERTEX_TOKEN_COUNT_METRIC,
            &[MODEL_LABEL, LOCATION_LABEL, TOKEN_TYPE_LABEL],
            window.start_day,
            end,
        )
        .await?;
    let invocations = client
        .list_hourly_sums(
            VERTEX_INVOCATION_COUNT_METRIC,
            &[MODEL_LABEL, LOCATION_LABEL],
            window.start_day,
            end,
        )
        .await?;
    Ok(UsageFetch {
        records: to_records(&tokens, &invocations),
        request_count: client.request_count(),
        warnings: Vec::new(),
        resources: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_project_id_is_one_google_cloud_gives() {
        for id in ["my-project-123456", "abcdef", " a1b2c3 "] {
            assert_eq!(validate_project_id(id), Ok(()), "{id}");
        }
        for id in [
            "",
            "abcde",
            "1abcdef",
            "my-project-",
            "My-project",
            "my_project",
            "my/project/x",
            &"a".repeat(31),
        ] {
            assert!(validate_project_id(id).is_err(), "{id}");
        }
    }

    #[test]
    fn hours_are_added_up_into_days_per_model_and_region() {
        let response = json!({
            "timeSeries": [
                {
                    "metric": { "labels": { "type": "input" } },
                    "resource": { "labels": { "model_user_id": "gemini-2.5-pro", "location": "us-central1" } },
                    "points": [
                        { "interval": { "startTime": "2026-12-17T22:00:00Z", "endTime": "2026-12-17T23:00:00Z" }, "value": { "int64Value": "1000" } },
                        { "interval": { "endTime": "2026-12-18T00:00:00Z" }, "value": { "int64Value": "500" } },
                        { "interval": { "endTime": "2026-12-18T01:00:00Z" }, "value": { "int64Value": "0" } },
                        { "interval": { "endTime": "not a time" }, "value": { "int64Value": "7" } }
                    ]
                },
                {
                    "metric": { "labels": { "type": "OUTPUT" } },
                    "resource": { "labels": { "model_user_id": "gemini-2.5-pro", "location": "us-central1" } },
                    "points": [
                        { "interval": { "endTime": "2026-12-17T23:00:00Z" }, "value": { "doubleValue": 300.0 } }
                    ]
                }
            ]
        });
        let tokens = read_points(response.as_object().unwrap_or(&Map::new()));
        assert_eq!(tokens.len(), 3);
        // A point that names only its end covers the hour before it.
        assert_eq!(tokens[1].hour.to_rfc3339(), "2026-12-17T23:00:00+00:00");
        let invocations = vec![MonitoringPoint {
            hour: tokens[0].hour,
            value: 12.0,
            metric_labels: HashMap::new(),
            resource_labels: tokens[0].resource_labels.clone(),
        }];
        let records = to_records(&tokens, &invocations);
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(
            (
                record.model.as_str(),
                record.project.as_str(),
                record.person.as_str()
            ),
            ("gemini-2.5-pro", "us-central1", "")
        );
        assert_eq!(record.day.to_rfc3339(), "2026-12-17T00:00:00+00:00");
        assert_eq!(
            (
                record.input_tokens,
                record.output_tokens,
                record.requests,
                record.cost_usd
            ),
            (1500.0, 300.0, Some(12.0), None)
        );
    }
}
