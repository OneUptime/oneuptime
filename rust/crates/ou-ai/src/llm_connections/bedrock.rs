//! Amazon Bedrock (Node's `AwsBedrockConnector` and `CloudWatchClient`): Bedrock in one or more
//! AWS Regions, read from the `AWS/Bedrock` CloudWatch metrics Bedrock publishes for every
//! model invocation - `InputTokenCount`, `OutputTokenCount`, `CacheReadInputTokenCount`,
//! `CacheWriteInputTokenCount` and `Invocations`, per `ModelId`, summed by UTC day.
//!
//! CloudWatch counts tokens, not money, and names no person or key: the cost is OneUptime's
//! list-price estimate ([`super::writer`]), and the Region is the project. Only the
//! `ModelId`-only series is read: Bedrock's `ModelId` + `ContextWindow` series is a subset of
//! it, so adding it would count long-context calls twice.
//!
//! CloudWatch is asked over its AWS JSON 1.0 protocol - `POST https://monitoring.{region}.
//! amazonaws.com/` with `X-Amz-Target: GraniteServiceVersion20100801.ListMetrics` or
//! `.GetMetricData` - signed with AWS Signature Version 4 for the service `monitoring`.

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use chrono::{DateTime, Utc};
use http::Method;
use ou_http_kit::aws_sigv4::{sign_aws_request, AwsSignInput};
use ou_security_connectors::aws_security_hub::is_region;
use ou_security_connectors::HttpRequest;
use serde_json::{json, Map, Value};

use super::error::{FailureKind, LlmProviderError};
use super::http::{read_array, read_object, send_json, Step, LLM_PROVIDER_DEFAULT_TIMEOUT};
use super::usage::{read_text, start_of_utc_day, UsageFetch, UsageRecord, UsageWindow};
use super::{ConnectorTransport, Settings};

/// Bedrock's CloudWatch namespace (`BEDROCK_NAMESPACE`).
pub const BEDROCK_NAMESPACE: &str = "AWS/Bedrock";

/// The metrics read, in the order the queries name them (`METRICS`).
pub const METRICS: [&str; 5] = [
    "InputTokenCount",
    "OutputTokenCount",
    "CacheReadInputTokenCount",
    "CacheWriteInputTokenCount",
    "Invocations",
];

/// Regions one connection reads, so a typo cannot fan out into dozens (`MAX_REGIONS`).
pub const MAX_REGIONS: usize = 10;

/// Models read per Region (`MAX_MODELS_PER_REGION`).
pub const MAX_MODELS_PER_REGION: usize = 100;

/// CloudWatch's signing name (`CLOUDWATCH_SERVICE`).
pub const CLOUDWATCH_SERVICE: &str = "monitoring";

const TARGET_PREFIX: &str = "GraniteServiceVersion20100801";
const MAX_QUERIES_PER_CALL: usize = 500;
const MAX_PAGES: usize = 20;
const PROVIDER_TITLE: &str = "Amazon CloudWatch";

/// The codes that mean the key, the secret or the signature was refused
/// (`AUTHENTICATION_CODES`).
const AUTHENTICATION_CODES: [&str; 11] = [
    "UnrecognizedClientException",
    "InvalidClientTokenId",
    "InvalidSignatureException",
    "SignatureDoesNotMatch",
    "IncompleteSignature",
    "IncompleteSignatureException",
    "ExpiredToken",
    "ExpiredTokenException",
    "MissingAuthenticationToken",
    "MissingAuthenticationTokenException",
    "RequestExpired",
];

/// The Regions of the setting, trimmed, in lower case and without repeats (`readRegions`).
pub fn read_regions(value: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    value
        .split(',')
        .map(|region| region.trim().to_lowercase())
        .filter(|region| !region.is_empty() && seen.insert(region.clone()))
        .collect()
}

fn validate_region(region: &str) -> Result<(), String> {
    if is_region(region.trim()) {
        Ok(())
    } else {
        Err(
            "Region must be an AWS Region code such as us-east-1, eu-central-1 or us-gov-west-1."
                .to_string(),
        )
    }
}

fn validate_access_key_id(value: &str) -> Result<(), String> {
    let trimmed = value.trim();
    if (16..=128).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_alphanumeric()) {
        Ok(())
    } else {
        Err("Access key ID must be 16-128 letters or digits, such as the 20-character id that starts with AKIA (long-lived) or ASIA (temporary).".to_string())
    }
}

/// The settings' own rules (`validateSettings`): an access key, one to ten Regions AWS has, and
/// the key's secret.
///
/// # Errors
///
/// What is wrong, for the form.
pub fn validate(settings: &Settings) -> Result<(), String> {
    validate_access_key_id(&settings.config_text("accessKeyId"))?;
    let regions = read_regions(&settings.config_text("regions"));
    if regions.is_empty() {
        return Err("Name at least one AWS Region, such as us-east-1.".to_string());
    }
    if regions.len() > MAX_REGIONS {
        return Err(format!(
            "Name at most {MAX_REGIONS} AWS Regions in one connection."
        ));
    }
    for region in &regions {
        validate_region(region)?;
    }
    if settings.secret_text("secretAccessKey").is_empty() {
        return Err("Secret access key is required.".to_string());
    }
    Ok(())
}

/// One `GetMetricData` query (`CloudWatchMetricQuery`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetricQuery {
    /// `q<model>_<metric>`.
    pub id: String,
    /// The metric.
    pub metric_name: String,
    /// The model it is read for.
    pub model_id: String,
}

/// One query's daily sums (`CloudWatchMetricResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct MetricResult {
    /// The query's id.
    pub id: String,
    /// Each sum's time, in milliseconds since the epoch (`NaN` when unreadable).
    pub timestamps: Vec<f64>,
    /// The sums.
    pub values: Vec<f64>,
}

/// The queries for these models, ids `q<model>_<metric>` (`buildQueries`).
pub fn build_queries(model_ids: &[String]) -> Vec<MetricQuery> {
    model_ids
        .iter()
        .enumerate()
        .flat_map(|(model_index, model_id)| {
            METRICS
                .iter()
                .enumerate()
                .map(move |(metric_index, metric_name)| MetricQuery {
                    id: format!("q{model_index}_{metric_index}"),
                    metric_name: (*metric_name).to_string(),
                    model_id: model_id.clone(),
                })
        })
        .collect()
}

/// One record per day and model of a Region (`toRecords`). Bedrock's `InputTokenCount` leaves
/// the cached tokens out; a record counts every input token, as the GenAI conventions do, so
/// they are added in.
pub fn to_records(
    region: &str,
    model_ids: &[String],
    results: &[MetricResult],
) -> Vec<UsageRecord> {
    let mut order: Vec<(DateTime<Utc>, String)> = Vec::new();
    let mut records: HashMap<(DateTime<Utc>, String), UsageRecord> = HashMap::new();
    for result in results {
        let mut parts = result.id.get(1..).unwrap_or_default().split('_');
        let index = |part: Option<&str>| part.and_then(|part| part.parse::<usize>().ok());
        let (Some(model_id), Some(metric_name)) = (
            index(parts.next()).and_then(|at| model_ids.get(at)),
            index(parts.next()).and_then(|at| METRICS.get(at)),
        ) else {
            continue;
        };
        for (position, timestamp) in result.timestamps.iter().enumerate() {
            let value = result.values.get(position).copied().unwrap_or(0.0);
            if !timestamp.is_finite() || !value.is_finite() || value <= 0.0 {
                continue;
            }
            let Some(at) = DateTime::<Utc>::from_timestamp_millis(*timestamp as i64) else {
                continue;
            };
            let day = start_of_utc_day(at);
            let key = (day, model_id.clone());
            let record = records.entry(key.clone()).or_insert_with(|| {
                order.push(key);
                UsageRecord {
                    day,
                    model: model_id.clone(),
                    person: String::new(),
                    project: region.to_string(),
                    api_key: String::new(),
                    input_tokens: 0.0,
                    output_tokens: 0.0,
                    cache_read_tokens: 0.0,
                    cache_write_tokens: 0.0,
                    requests: Some(0.0),
                    cost_usd: None,
                }
            });
            match *metric_name {
                "InputTokenCount" => record.input_tokens += value,
                "OutputTokenCount" => record.output_tokens += value,
                "CacheReadInputTokenCount" => record.cache_read_tokens += value,
                "CacheWriteInputTokenCount" => record.cache_write_tokens += value,
                _ => record.requests = Some(record.requests.unwrap_or(0.0) + value),
            }
        }
    }
    order
        .into_iter()
        .filter_map(|key| records.remove(&key))
        .map(|mut record| {
            record.input_tokens += record.cache_read_tokens + record.cache_write_tokens;
            record
        })
        .collect()
}

/// The error code of a CloudWatch JSON answer: the part of `__type` after `#`, or `""`
/// (`errorCodeOf`).
pub fn error_code_of(body: &str) -> String {
    let Ok(parsed) = serde_json::from_str::<Value>(body) else {
        return String::new();
    };
    let kind = read_text(read_object(Some(&parsed)).get("__type"));
    match kind.rfind('#') {
        Some(at) => kind[at + 1..].to_string(),
        None => kind,
    }
}

/// CloudWatch answers a refused key or signature with a 400 that names the code; read without
/// it, it would look like a setting to fix (`classify`).
fn classify(failure: LlmProviderError) -> LlmProviderError {
    let code = error_code_of(failure.response_body.as_deref().unwrap_or_default());
    let kind = if AUTHENTICATION_CODES.contains(&code.as_str()) {
        FailureKind::Authentication
    } else if code == "AccessDeniedException" || code == "AccessDenied" {
        FailureKind::Permission
    } else if code == "Throttling" || code == "ThrottlingException" {
        FailureKind::RateLimited
    } else {
        return failure;
    };
    LlmProviderError {
        kind,
        response_body: None,
        ..failure
    }
}

/// Epoch seconds (the JSON protocol) or an ISO time, in milliseconds (`readTimestamp`).
fn read_timestamp(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().map_or(f64::NAN, |seconds| seconds * 1000.0),
        Value::String(text) => DateTime::parse_from_rfc3339(text.trim())
            .map_or(f64::NAN, |at| at.timestamp_millis() as f64),
        _ => f64::NAN,
    }
}

/// JavaScript's `Number(value)` for a sum.
fn js_number(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) if text.trim().is_empty() => 0.0,
        Some(Value::String(text)) => text.trim().parse().unwrap_or(f64::NAN),
        Some(Value::Null) => 0.0,
        _ => f64::NAN,
    }
}

/// CloudWatch in one Region, as the connection reads it.
pub struct CloudWatchClient<'a> {
    transport: &'a dyn ConnectorTransport,
    region: String,
    access_key_id: String,
    secret_access_key: String,
    timeout: Option<Duration>,
    now: DateTime<Utc>,
    requests: usize,
}

/// A client holds a secret: only its Region and how much it read are printed.
impl std::fmt::Debug for CloudWatchClient<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloudWatchClient")
            .field("region", &self.region)
            .field("requests", &self.requests)
            .finish_non_exhaustive()
    }
}

impl<'a> CloudWatchClient<'a> {
    /// A client of `region` with the settings' key, signing as of `now`.
    ///
    /// # Errors
    ///
    /// A Region, a key id or a secret AWS would refuse, said for the form.
    pub fn new(
        transport: &'a dyn ConnectorTransport,
        settings: &Settings,
        region: &str,
        timeout: Option<Duration>,
        now: DateTime<Utc>,
    ) -> Result<Self, String> {
        validate_region(region)?;
        let access_key_id = settings.config_text("accessKeyId");
        validate_access_key_id(&access_key_id)?;
        let secret_access_key = settings.secret_text("secretAccessKey");
        if secret_access_key.is_empty() {
            return Err("Secret access key is required.".to_string());
        }
        Ok(Self {
            transport,
            region: region.trim().to_string(),
            access_key_id: access_key_id.trim().to_string(),
            secret_access_key,
            timeout,
            now,
            requests: 0,
        })
    }

    /// The requests made so far (`getRequestCount`).
    pub fn request_count(&self) -> usize {
        self.requests
    }

    /// `monitoring.{region}.amazonaws.com`, `amazonaws.com.cn` in China (`getHost`).
    pub fn host(&self) -> String {
        let domain = if self.region.starts_with("cn-") {
            "amazonaws.com.cn"
        } else {
            "amazonaws.com"
        };
        format!("{CLOUDWATCH_SERVICE}.{}.{domain}", self.region)
    }

    async fn call(
        &mut self,
        action: &str,
        payload: &Value,
    ) -> Result<Map<String, Value>, LlmProviderError> {
        let body = payload.to_string();
        let host = self.host();
        let target = format!("{TARGET_PREFIX}.{action}");
        let headers = [
            ("Content-Type", "application/x-amz-json-1.0"),
            ("X-Amz-Target", target.as_str()),
            ("Accept", "application/json"),
        ];
        let signed = sign_aws_request(&AwsSignInput {
            method: "POST",
            host: &host,
            path: "/",
            query: &[],
            headers: &headers,
            body: body.as_bytes(),
            access_key_id: &self.access_key_id,
            secret_access_key: &self.secret_access_key,
            session_token: None,
            region: &self.region,
            service: CLOUDWATCH_SERVICE,
            now: self.now,
        });
        self.requests += 1;
        let timeout = self
            .timeout
            .filter(|timeout| !timeout.is_zero())
            .unwrap_or(LLM_PROVIDER_DEFAULT_TIMEOUT);
        let mut request = HttpRequest::new(Method::POST, format!("https://{host}/"), timeout);
        for (name, value) in &signed {
            request = request.header(name, value.clone());
        }
        request.body = Some(ou_security_connectors::HttpBody::Text(body));
        let step = format!("{action} request");
        let secrets = [self.secret_access_key.clone()];
        send_json(
            self.transport,
            request,
            Step {
                step: &step,
                provider_title: PROVIDER_TITLE,
                secret_values: &secrets,
            },
        )
        .await
        .map_err(classify)
    }

    /// Every value of a dimension among the metrics of a name that carry it alone
    /// (`listMetricDimensionValues`), sorted.
    ///
    /// # Errors
    ///
    /// A page's failure.
    pub async fn list_metric_dimension_values(
        &mut self,
        namespace: &str,
        metric_name: &str,
        dimension_name: &str,
    ) -> Result<Vec<String>, LlmProviderError> {
        let mut values = BTreeSet::new();
        let mut next_token = String::new();
        for _ in 0..MAX_PAGES {
            let mut payload = json!({
                "Namespace": namespace,
                "MetricName": metric_name,
                "Dimensions": [{ "Name": dimension_name }],
            });
            if !next_token.is_empty() {
                payload["NextToken"] = json!(next_token);
            }
            let response = self.call("ListMetrics", &payload).await?;
            for metric in read_array(response.get("Metrics")) {
                let dimensions = read_array(read_object(Some(metric)).get("Dimensions")).to_vec();
                // The dimension alone: the ModelId + ContextWindow series is a subset of it.
                let [dimension] = dimensions.as_slice() else {
                    continue;
                };
                let dimension = read_object(Some(dimension));
                if read_text(dimension.get("Name")) == dimension_name {
                    let value = read_text(dimension.get("Value"));
                    if !value.is_empty() {
                        values.insert(value);
                    }
                }
            }
            let next = read_text(response.get("NextToken"));
            if next.is_empty() || next == next_token {
                break;
            }
            next_token = next;
        }
        Ok(values.into_iter().collect())
    }

    /// Daily sums of the queries over `[start, end)` (`getDailySums`), at most 500 queries a
    /// call.
    ///
    /// # Errors
    ///
    /// A call's failure.
    pub async fn daily_sums(
        &mut self,
        namespace: &str,
        queries: &[MetricQuery],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<MetricResult>, LlmProviderError> {
        let mut order: Vec<String> = Vec::new();
        let mut results: HashMap<String, MetricResult> = HashMap::new();
        for batch in queries.chunks(MAX_QUERIES_PER_CALL) {
            let mut next_token = String::new();
            for _ in 0..MAX_PAGES {
                let mut payload = json!({
                    "MetricDataQueries": batch.iter().map(|query| json!({
                        "Id": query.id,
                        "MetricStat": {
                            "Metric": {
                                "Namespace": namespace,
                                "MetricName": query.metric_name,
                                "Dimensions": [{ "Name": "ModelId", "Value": query.model_id }],
                            },
                            "Period": 86400,
                            "Stat": "Sum",
                        },
                        "ReturnData": true,
                    })).collect::<Vec<_>>(),
                    "StartTime": start.timestamp(),
                    "EndTime": end.timestamp(),
                    "ScanBy": "TimestampAscending",
                });
                if !next_token.is_empty() {
                    payload["NextToken"] = json!(next_token);
                }
                let response = self.call("GetMetricData", &payload).await?;
                for raw in read_array(response.get("MetricDataResults")) {
                    let result = read_object(Some(raw));
                    let id = read_text(result.get("Id"));
                    if id.is_empty() {
                        continue;
                    }
                    let entry = results.entry(id.clone()).or_insert_with(|| {
                        order.push(id.clone());
                        MetricResult {
                            id,
                            timestamps: Vec::new(),
                            values: Vec::new(),
                        }
                    });
                    let values = read_array(result.get("Values"));
                    for (position, timestamp) in
                        read_array(result.get("Timestamps")).iter().enumerate()
                    {
                        entry.timestamps.push(read_timestamp(timestamp));
                        entry.values.push(js_number(values.get(position)));
                    }
                }
                let next = read_text(response.get("NextToken"));
                if next.is_empty() || next == next_token {
                    break;
                }
                next_token = next;
            }
        }
        Ok(order
            .into_iter()
            .filter_map(|id| results.remove(&id))
            .collect())
    }
}

/// One read of every Region the settings name, over `window` (`fetchUsage`).
///
/// # Errors
///
/// A Region's failure; settings AWS would refuse, said for the form.
pub async fn fetch_usage(
    transport: &dyn ConnectorTransport,
    settings: &Settings,
    window: UsageWindow,
    timeout: Option<Duration>,
    now: DateTime<Utc>,
) -> Result<UsageFetch, LlmProviderError> {
    let secrets = settings.secret_values();
    let mut fetched = UsageFetch::default();
    for region in read_regions(&settings.config_text("regions")) {
        let mut client = CloudWatchClient::new(transport, settings, &region, timeout, now)
            .map_err(|message| LlmProviderError::new(&message, FailureKind::Settings, &secrets))?;
        let all_models = client
            .list_metric_dimension_values(BEDROCK_NAMESPACE, "InputTokenCount", "ModelId")
            .await?;
        let model_ids: Vec<String> = all_models
            .iter()
            .take(MAX_MODELS_PER_REGION)
            .cloned()
            .collect();
        if !model_ids.is_empty() {
            let results = client
                .daily_sums(
                    BEDROCK_NAMESPACE,
                    &build_queries(&model_ids),
                    window.start_day,
                    window.end_day,
                )
                .await?;
            fetched
                .records
                .extend(to_records(&region, &model_ids, &results));
            if all_models.len() > model_ids.len() {
                fetched.warnings.push(format!(
                    "{region} has {} Bedrock models; the first {MAX_MODELS_PER_REGION} are read.",
                    all_models.len()
                ));
            }
        }
        fetched.request_count += client.request_count();
    }
    Ok(fetched)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_regions_are_read_once_each() {
        assert_eq!(
            read_regions(" us-east-1, US-WEST-2,,us-east-1 "),
            vec!["us-east-1".to_string(), "us-west-2".to_string()]
        );
        assert!(read_regions(" , ").is_empty());
    }

    #[test]
    fn a_day_of_a_model_counts_its_cached_tokens_as_input() {
        let models = vec![
            "anthropic.claude-sonnet-4".to_string(),
            "amazon.nova-pro".to_string(),
        ];
        let queries = build_queries(&models);
        assert_eq!(queries.len(), 10);
        assert_eq!(queries[6].id, "q1_1");
        assert_eq!(queries[6].metric_name, "OutputTokenCount");
        let day = 1_797_465_600_000.0; // 2026-12-17T00:00:00Z
        let result = |id: &str, value: f64| MetricResult {
            id: id.to_string(),
            timestamps: vec![day, f64::NAN],
            values: vec![value, 5.0],
        };
        let records = to_records(
            "us-east-1",
            &models,
            &[
                result("q0_0", 1000.0),
                result("q0_1", 200.0),
                result("q0_2", 300.0),
                result("q0_3", 50.0),
                result("q0_4", 7.0),
                result("q1_0", 0.0),
                result("q9_0", 99.0),
                result("bad", 99.0),
            ],
        );
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(
            (record.model.as_str(), record.project.as_str()),
            ("anthropic.claude-sonnet-4", "us-east-1")
        );
        assert_eq!(record.day.to_rfc3339(), "2026-12-17T00:00:00+00:00");
        assert_eq!(
            (
                record.input_tokens,
                record.output_tokens,
                record.cache_read_tokens,
                record.cache_write_tokens,
                record.requests
            ),
            (1350.0, 200.0, 300.0, 50.0, Some(7.0))
        );
    }

    #[test]
    fn a_refused_key_is_told_from_a_setting_by_its_code() {
        assert_eq!(
            error_code_of(
                r#"{"__type":"com.amazon.coral.service#UnrecognizedClientException","message":"x"}"#
            ),
            "UnrecognizedClientException"
        );
        assert_eq!(
            error_code_of(r#"{"__type":"AccessDenied"}"#),
            "AccessDenied"
        );
        assert_eq!(error_code_of("not json"), "");
        let failure = |body: &str| LlmProviderError {
            message: "Amazon CloudWatch ListMetrics request failed with HTTP 400".to_string(),
            kind: FailureKind::Other,
            status_code: Some(400),
            response_body: Some(body.to_string()),
        };
        assert_eq!(
            classify(failure(r##"{"__type":"#InvalidSignatureException"}"##)).kind,
            FailureKind::Authentication
        );
        assert_eq!(
            classify(failure(r##"{"__type":"#AccessDeniedException"}"##)).kind,
            FailureKind::Permission
        );
        assert_eq!(
            classify(failure(r##"{"__type":"#ThrottlingException"}"##)).kind,
            FailureKind::RateLimited
        );
        assert_eq!(
            classify(failure(r##"{"__type":"#InvalidParameterValue"}"##)).kind,
            FailureKind::Other
        );
        assert_eq!(read_timestamp(&json!(1_797_465_600)), day_millis());
        assert_eq!(read_timestamp(&json!("2026-12-17T00:00:00Z")), day_millis());
        assert!(read_timestamp(&json!(true)).is_nan());
    }

    fn day_millis() -> f64 {
        1_797_465_600_000.0
    }
}
