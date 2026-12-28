//! One change to a cloud for a saving, made in steps (Node's `CloudSavingsCloudTypes.ts`),
//! and what every cloud's steps share: the connection's settings, where each cloud is
//! reached, and how a refusal is said.
//!
//! Most changes are one call: stop an instance, start it again. Some wait on the cloud
//! between calls: an instance is started only once its stop has finished. So each cloud's
//! steps take as many calls as they can without waiting and say where they stopped
//! (`progress`, kept on the action's row); the runner takes the next step a minute later,
//! until the change is done or fails. Every step reads before it writes and changes only
//! what is not already so: run again after a failure for now, it does no more than once.

use crate::live_clients::decrypt_secrets_text;
use ou_notifications::WhyNoAnswer;
use ou_runtime::job_places::WaitsOutside;
use reqwest::header::HeaderMap;
use reqwest::RequestBuilder;
use serde_json::{json, Map, Value};
use std::fmt;
use std::time::Duration;
use uuid::Uuid;

/// The most times a change waits on its cloud, a minute apart, before it fails: an hour -
/// a snapshot of a large disk can take that long.
pub const MAX_WAITS: i64 = 60;

/// The tag (a label on Google Cloud) OneUptime puts on a snapshot or a disk it makes for a
/// change, with the change's id (`CLOUD_SAVINGS_ACTION_TAG_KEY`).
pub const ACTION_TAG_KEY: &str = "oneuptime-savings-action";

/// The space that keeps a number with its unit ("3000 IOPS", Node's `NO_BREAK_SPACE`).
pub const NO_BREAK_SPACE: char = '\u{00A0}';

/// The name OneUptime gives a final snapshot of a disk (`getFinalSnapshotName`): what each
/// cloud takes as a name (Google Cloud's is the strictest - lower case letters, digits and
/// hyphens, a letter first, at most 63), and the change's id after it, since a project's
/// snapshot names are one namespace and a disk of the same name can be deleted twice.
pub fn final_snapshot_name(disk_name: &str, action_id: &str) -> String {
    let disk_name = if disk_name.is_empty() {
        "disk"
    } else {
        disk_name
    };
    let mut disk = String::new();
    let mut in_run = false;
    for c in disk_name.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' {
            disk.push(c);
            in_run = false;
        } else if !in_run {
            disk.push('-');
            in_run = true;
        }
    }
    let disk: String = disk.chars().take(36).collect();
    let suffix: String = action_id
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .take(8)
        .collect();
    let mut name = String::new();
    for c in format!("oneuptime-final-{disk}-{suffix}").chars() {
        if !(c == '-' && name.ends_with('-')) {
            name.push(c);
        }
    }
    if name.ends_with('-') {
        name.pop();
    }
    name
}

/// A text a change's steps kept, or "" (Node's `progress.previous || ...`).
pub fn kept_text<'a>(progress: &'a Map<String, Value>, key: &str) -> &'a str {
    progress.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Trimmed text read off a cloud's answer, or "" (Node's `readText`).
pub fn text_at(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

/// A value as JavaScript's `String(value)` writes it: a whole number without a fraction.
pub fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => match (number.as_i64(), number.as_f64()) {
            (Some(whole), _) => whole.to_string(),
            (None, Some(real)) if real.fract() == 0.0 && real.abs() < 1e15 => {
                format!("{real:.0}")
            }
            _ => number.to_string(),
        },
        other => other.to_string(),
    }
}

/// A value as JavaScript's `Number(value) || 0` reads it.
pub fn js_number(value: Option<&Value>) -> f64 {
    let number = match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) if text.trim().is_empty() => Some(0.0),
        Some(Value::String(text)) => text.trim().parse::<f64>().ok(),
        Some(Value::Bool(flag)) => Some(if *flag { 1.0 } else { 0.0 }),
        _ => None,
    };
    number.filter(|number| number.is_finite()).unwrap_or(0.0)
}

/// A number as JSON writes it from JavaScript: a whole one without a fraction.
pub fn number_json(number: f64) -> Value {
    if number.fract() == 0.0 && number.abs() < 1e15 {
        json!(number as i64)
    } else {
        json!(number)
    }
}

/// Extracts stated plain-text refusal words from an HTTP error body, omitting raw HTML/XML
/// markup and raw JSON blobs, collapsing whitespace, and capping length at 500 characters.
pub(crate) fn plain_http_error_detail(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.is_empty() || trimmed.starts_with(['<', '{', '[']) {
        return String::new();
    }
    trimmed
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(500)
        .collect()
}

/// Formats a cloud HTTP error message with an optional extracted plain-text detail, omitting
/// a trailing colon when the provider returned no plain reason (such as an HTML gateway page).
pub(crate) fn format_http_error(
    provider_title: &str,
    step: &str,
    status: u16,
    detail: &str,
) -> String {
    let detail = detail.trim();
    if detail.is_empty() {
        format!("{provider_title} {step} failed with HTTP {status}.")
    } else {
        format!("{provider_title} {step} failed with HTTP {status}: {detail}")
    }
}

/// A value JavaScript reads as true: not null, false, 0 or "" (Node's `value || ...`).
pub fn truthy(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| match value {
        Value::Null | Value::Bool(false) => false,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        _ => true,
    })
}

/// How long one request to a cloud may take.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// What a cloud's step came to.
#[derive(Debug, Clone, PartialEq)]
pub struct StepOutcome {
    /// `true`: made (or already so). `false`: the cloud is still at it; ask again in a minute.
    pub done: bool,
    /// Whether anything in the cloud changed.
    pub changed: bool,
    /// What was done, in a sentence the timeline shows.
    pub summary: String,
    /// Where the change is, kept on the action between steps.
    pub progress: Map<String, Value>,
}

impl StepOutcome {
    /// Made, or already so.
    pub fn done(progress: &Map<String, Value>, changed: bool, summary: impl Into<String>) -> Self {
        let mut progress = progress.clone();
        progress.insert("step".to_string(), json!("done"));
        Self {
            done: true,
            changed,
            summary: summary.into(),
            progress,
        }
    }

    /// The cloud is still at it: one more wait counted.
    pub fn waiting(progress: &Map<String, Value>, summary: impl Into<String>) -> Self {
        let mut progress = progress.clone();
        let waits = progress.get("waits").and_then(Value::as_i64).unwrap_or(0);
        progress.insert("waits".to_string(), json!(waits + 1));
        Self {
            done: false,
            changed: true,
            summary: summary.into(),
            progress,
        }
    }

    /// How many times the change has waited.
    pub fn waits(&self) -> i64 {
        self.progress
            .get("waits")
            .and_then(Value::as_i64)
            .unwrap_or(0)
    }
}

/// Why a step failed, as Node's `CloudConnectionFailureKind` sorts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    /// The credentials were refused.
    Authentication,
    /// The credentials may not make the call.
    Permission,
    /// The connection's settings, or the resource, are not what they should be.
    Settings,
    /// The cloud asked OneUptime to slow down.
    RateLimited,
    /// The cloud did not answer, or failed for now.
    Unavailable,
    /// Anything else the cloud said.
    Other,
}

impl FailureKind {
    /// Canonical wire string matching Node's `CloudConnectionFailureKind`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Authentication => "authentication",
            Self::Permission => "permission",
            Self::Settings => "settings",
            Self::RateLimited => "rate-limited",
            Self::Unavailable => "unavailable",
            Self::Other => "other",
        }
    }
}

/// A step that failed, said in words a person reads on the change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudError {
    /// What went wrong, for the change's row and timeline.
    pub message: String,
    /// How the failure is sorted.
    pub kind: FailureKind,
    /// The HTTP status the cloud answered with, when it answered.
    pub status: Option<u16>,
    /// The cloud's answer, for the code it names.
    pub body: String,
}

impl CloudError {
    /// A failure that is no cloud's answer: a setting, a resource that is gone.
    pub fn settings(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind: FailureKind::Settings,
            status: None,
            body: String::new(),
        }
    }

    /// A resource that is not in its cloud any more.
    pub fn gone(message: impl Into<String>) -> Self {
        Self {
            status: Some(404),
            ..Self::settings(message)
        }
    }

    /// What cannot be done now, and may be done some minutes later.
    pub fn not_now(message: impl Into<String>) -> Self {
        Self {
            kind: FailureKind::Unavailable,
            ..Self::settings(message)
        }
    }

    /// The cloud's answer, sorted by its status.
    pub fn from_status(message: impl Into<String>, status: u16, body: String) -> Self {
        let kind = match status {
            401 => FailureKind::Authentication,
            403 => FailureKind::Permission,
            429 => FailureKind::RateLimited,
            500 | 502 | 503 | 504 => FailureKind::Unavailable,
            _ => FailureKind::Other,
        };
        Self {
            message: message.into(),
            kind,
            status: Some(status),
            body,
        }
    }

    /// The cloud could not be reached: at which host, and why. The rest of the address may hold a
    /// secret, and is not said.
    pub fn unreachable(provider_title: &str, step: &str, error: &reqwest::Error) -> Self {
        let place = error
            .url()
            .and_then(|url| url.host_str())
            .map(|host| format!(" at {host}"))
            .unwrap_or_default();
        let why = WhyNoAnswer::of(error);
        Self {
            message: format!("{provider_title} did not answer the {step}{place}: {why}"),
            kind: FailureKind::Unavailable,
            status: None,
            body: String::new(),
        }
    }
}

/// What a cloud answered a call.
pub(crate) struct Answer {
    pub status: u16,
    pub headers: HeaderMap,
    pub text: String,
}

/// The same, as it came.
pub(crate) struct RawAnswer {
    pub status: u16,
    pub headers: HeaderMap,
    pub bytes: Vec<u8>,
}

/// Sends `request` and reads all of its answer, or its first `limit` bytes where it was accepted.
/// One that breaks off before is none, though the call was accepted: what it did not get to say is
/// not known. Of a refusal there is what came. A job waits for it without its place at the database.
pub(crate) async fn raw_answer_to(
    request: RequestBuilder,
    limit: Option<usize>,
) -> Result<RawAnswer, reqwest::Error> {
    read_answer_to(request, limit).outside().await
}

async fn read_answer_to(
    request: RequestBuilder,
    limit: Option<usize>,
) -> Result<RawAnswer, reqwest::Error> {
    let mut response = request.send().await?;
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let is_accepted = (200..300).contains(&status);
    let limit = limit.filter(|_| is_accepted).unwrap_or(usize::MAX);
    let mut bytes: Vec<u8> = Vec::new();
    while bytes.len() < limit {
        let chunk = match response.chunk().await {
            Ok(Some(chunk)) => chunk,
            Err(error) if is_accepted => return Err(error.with_url(response.url().clone())),
            Ok(None) | Err(_) => break,
        };
        let take = chunk.len().min(limit.saturating_sub(bytes.len()));
        bytes.extend_from_slice(&chunk[..take]);
    }
    Ok(RawAnswer {
        status,
        headers,
        bytes,
    })
}

/// Sends `request` and reads all of its answer, which is text ([`raw_answer_to`]).
pub(crate) async fn answer_to(request: RequestBuilder) -> Result<Answer, reqwest::Error> {
    let RawAnswer {
        status,
        headers,
        bytes,
    } = raw_answer_to(request, None).await?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(Answer {
        status,
        headers,
        text: text.trim_start_matches('\u{feff}').to_string(),
    })
}

/// The JSON object in the answer to a call that was accepted, empty where the cloud said nothing.
/// Anything else, a proxy's page say, does not tell what was asked for.
pub(crate) fn json_answer(
    provider_title: &str,
    step: &str,
    body: &[u8],
) -> Result<Value, CloudError> {
    if body.trim_ascii().is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice::<Value>(body)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| {
            CloudError::not_now(format!(
                "{provider_title} {step} returned a response that is not a JSON object."
            ))
        })
}

impl fmt::Display for CloudError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// Where each cloud is reached: the real hosts, or one local address a test answers at.
#[derive(Debug, Clone, Default)]
pub struct Endpoints {
    local_base: Option<String>,
}

impl Endpoints {
    /// The clouds' own hosts.
    pub fn real() -> Self {
        Self { local_base: None }
    }

    /// Every cloud answered at `base` (a test's fake cloud): AWS's services under
    /// `{base}/aws/{service}/{region}/`, Entra under `{base}/azure-login`, Resource Manager
    /// under `{base}/azure` - Azure Government's under `{base}/azure-usgov-login` and
    /// `{base}/azure-usgov` -, Azure Monitor's regional data plane under
    /// `{base}/azure-metrics/{region}`, Google's token under `{base}/gcp-token`, Compute Engine
    /// under `{base}/gcp`, BigQuery under `{base}/gcp-bigquery` and Resource Manager under
    /// `{base}/gcp-resource-manager`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn local(base: impl Into<String>) -> Self {
        Self {
            local_base: Some(base.into().trim_end_matches('/').to_string()),
        }
    }

    /// The endpoint of an AWS query API in a Region (Node's `getAwsHost`).
    pub fn aws(&self, service: &str, region: &str) -> String {
        match &self.local_base {
            Some(base) => format!("{base}/aws/{service}/{region}/"),
            None => {
                let domain = if region.starts_with("cn-") {
                    "amazonaws.com.cn"
                } else {
                    "amazonaws.com"
                };
                format!("https://{service}.{region}.{domain}/")
            }
        }
    }

    /// IAM's one global endpoint of the partition `region` is in (Node's `getIamEndpoint`):
    /// IAM answers at no Region's own host.
    pub fn aws_iam(&self, region: &str) -> String {
        match &self.local_base {
            Some(base) => format!("{base}/aws/iam/{region}/"),
            None if region.starts_with("us-gov-") => {
                "https://iam.us-gov.amazonaws.com/".to_string()
            }
            None if region.starts_with("cn-") => {
                "https://iam.cn-north-1.amazonaws.com.cn/".to_string()
            }
            None => "https://iam.amazonaws.com/".to_string(),
        }
    }

    /// S3 Control's account-scoped endpoint (`{account_id}.s3-control.{region}.{domain}`).
    pub fn aws_s3_control(&self, account_id: &str, region: &str) -> String {
        match &self.local_base {
            Some(base) => format!("{base}/aws/s3-control/{account_id}/{region}/"),
            None => {
                let domain = if region.starts_with("cn-") {
                    "amazonaws.com.cn"
                } else {
                    "amazonaws.com"
                };
                format!("https://{account_id}.s3-control.{region}.{domain}/")
            }
        }
    }

    /// Savings Plans' endpoint and signing Region for `cost_region`
    /// (`getAwsSavingsPlansEndpoint`): one global endpoint signed for `us-east-1` in the
    /// commercial partition; the Region's own host elsewhere (China at
    /// `savingsplans.cn-northwest-1.amazonaws.com.cn`).
    pub fn aws_savings_plans(&self, cost_region: &str) -> (String, String) {
        let trimmed = cost_region.trim();
        let lower = trimmed.to_lowercase();
        let is_commercial = !lower.starts_with("cn-") && !lower.starts_with("us-gov-");
        if is_commercial {
            let base = match &self.local_base {
                Some(base) => format!("{base}/aws/savingsplans/us-east-1/"),
                None => "https://savingsplans.amazonaws.com/".to_string(),
            };
            (base, "us-east-1".to_string())
        } else {
            (self.aws("savingsplans", trimmed), trimmed.to_string())
        }
    }

    /// Where Microsoft Entra ID hands out a token, for the cloud the connection names.
    pub fn azure_login(&self, us_government: bool) -> String {
        match &self.local_base {
            Some(base) if us_government => format!("{base}/azure-usgov-login"),
            Some(base) => format!("{base}/azure-login"),
            None if us_government => "https://login.microsoftonline.us".to_string(),
            None => "https://login.microsoftonline.com".to_string(),
        }
    }

    /// Azure Resource Manager, for the cloud the connection names.
    pub fn azure_management(&self, us_government: bool) -> String {
        match &self.local_base {
            Some(base) if us_government => format!("{base}/azure-usgov"),
            Some(base) => format!("{base}/azure"),
            None if us_government => "https://management.usgovcloudapi.net".to_string(),
            None => "https://management.azure.com".to_string(),
        }
    }

    /// Azure Monitor's regional metrics data plane, where `metrics:getBatch` is asked: a host of
    /// the Region's own (`<region>.metrics.monitor.azure.com`), in the public cloud alone.
    pub fn azure_metrics_batch(&self, region: &str) -> String {
        match &self.local_base {
            Some(base) => format!("{base}/azure-metrics/{region}"),
            None => format!("https://{region}.metrics.monitor.azure.com"),
        }
    }

    /// The scope a Resource Manager token is asked for: always the real host's.
    pub fn azure_scope(us_government: bool) -> &'static str {
        if us_government {
            "https://management.usgovcloudapi.net/.default"
        } else {
            "https://management.azure.com/.default"
        }
    }

    /// Azure Blob Storage's data-plane host for `account_name`.
    pub fn azure_blob(&self, account_name: &str, us_government: bool) -> String {
        match &self.local_base {
            Some(base) if us_government => format!("{base}/azure-usgov-blob/{account_name}"),
            Some(base) => format!("{base}/azure-blob/{account_name}"),
            None if us_government => format!("https://{account_name}.blob.core.usgovcloudapi.net"),
            None => format!("https://{account_name}.blob.core.windows.net"),
        }
    }

    /// The OAuth scope for Azure Storage data-plane requests (same in public and US Gov clouds).
    pub fn azure_storage_scope() -> &'static str {
        "https://storage.azure.com/.default"
    }

    /// Where Google hands out a token: the service account key's own address.
    pub fn gcp_token(&self, token_uri: &str) -> String {
        match &self.local_base {
            Some(base) => format!("{base}/gcp-token"),
            None => token_uri.to_string(),
        }
    }

    /// Compute Engine's API (v1).
    pub fn gcp_compute(&self) -> String {
        match &self.local_base {
            Some(base) => format!("{base}/gcp"),
            None => "https://compute.googleapis.com/compute/v1".to_string(),
        }
    }

    /// BigQuery's API (v2), where a billing export is queried.
    pub fn gcp_bigquery(&self) -> String {
        match &self.local_base {
            Some(base) => format!("{base}/gcp-bigquery"),
            None => "https://bigquery.googleapis.com/bigquery/v2".to_string(),
        }
    }

    /// Cloud Monitoring's API: a project's time series.
    pub fn gcp_monitoring(&self) -> String {
        match &self.local_base {
            Some(base) => format!("{base}/gcp-monitoring"),
            None => "https://monitoring.googleapis.com/v3".to_string(),
        }
    }

    /// Cloud Asset Inventory's API (v1), where a project's resources are listed.
    pub fn gcp_asset(&self) -> String {
        match &self.local_base {
            Some(base) => format!("{base}/gcp-asset"),
            None => "https://cloudasset.googleapis.com/v1".to_string(),
        }
    }

    /// Log Analytics' API, where a resource's own log lines are queried.
    pub fn azure_log_analytics(&self, us_government: bool) -> String {
        match &self.local_base {
            Some(base) if us_government => format!("{base}/azure-usgov-logs"),
            Some(base) => format!("{base}/azure-logs"),
            None if us_government => "https://api.loganalytics.us".to_string(),
            None => "https://api.loganalytics.io".to_string(),
        }
    }

    /// Cloud Logging's API (v2, `LOGGING_BASE_URL`), where a project's log entries are listed.
    pub fn gcp_logging(&self) -> String {
        match &self.local_base {
            Some(base) => format!("{base}/gcp-logging"),
            None => "https://logging.googleapis.com/v2".to_string(),
        }
    }

    /// Service Health's API (`SERVICE_HEALTH_BASE_URL`).
    pub fn gcp_service_health(&self) -> String {
        match &self.local_base {
            Some(base) => format!("{base}/gcp-service-health"),
            None => "https://servicehealth.googleapis.com/v1".to_string(),
        }
    }

    /// Cloud Monitoring's Prometheus API (v1): PromQL over its own metrics.
    pub fn gcp_prometheus(&self) -> String {
        match &self.local_base {
            Some(base) => format!("{base}/gcp-prometheus"),
            None => "https://monitoring.googleapis.com/v1".to_string(),
        }
    }

    /// The Recommender's API (`RECOMMENDER_BASE_URL`), where a project's ways to spend less
    /// are read.
    pub fn gcp_recommender(&self) -> String {
        match &self.local_base {
            Some(base) => format!("{base}/gcp-recommender"),
            None => "https://recommender.googleapis.com/v1".to_string(),
        }
    }

    /// Resource Manager's API (v3), where an organization's projects are searched.
    pub fn gcp_resource_manager(&self) -> String {
        match &self.local_base {
            Some(base) => format!("{base}/gcp-resource-manager"),
            None => "https://cloudresourcemanager.googleapis.com/v3".to_string(),
        }
    }

    /// Google Cloud Storage's JSON API (v1).
    pub fn gcp_storage(&self) -> String {
        match &self.local_base {
            Some(base) => format!("{base}/gcp-storage"),
            None => "https://storage.googleapis.com/storage/v1".to_string(),
        }
    }

    /// Resource Manager's API (v1), where `projects:testIamPermissions` is asked.
    pub fn gcp_resource_manager_v1(&self) -> String {
        match &self.local_base {
            Some(base) => format!("{base}/gcp-resource-manager-v1"),
            None => "https://cloudresourcemanager.googleapis.com/v1".to_string(),
        }
    }

    /// Network Security's API (v1), where Cloud Armor Enterprise address groups live.
    pub fn gcp_network_security(&self) -> String {
        match &self.local_base {
            Some(base) => format!("{base}/gcp-network-security"),
            None => "https://networksecurity.googleapis.com/v1".to_string(),
        }
    }
}

/// What JavaScript's `encodeURIComponent` leaves as it is: letters, digits and `-_.!~*'()` -
/// how Node wrote a tenant or a subscription into a URL's path.
pub const URI_COMPONENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// A connection's settings as its cloud's steps read them (Node's
/// `CloudConnectionSettings`): its project, its settings and its secrets, decrypted.
#[derive(Clone)]
pub struct ConnectionSettings {
    /// The project the connection is in.
    pub project_id: Uuid,
    /// The connection.
    pub connection_id: Uuid,
    /// `aws`, `azure` or `gcp`.
    pub provider: String,
    /// What the connection's form saved.
    pub config: Map<String, Value>,
    /// Its secrets, decrypted.
    pub secrets: Map<String, Value>,
}

impl fmt::Debug for ConnectionSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The secrets are left out.
        f.debug_struct("ConnectionSettings")
            .field("project_id", &self.project_id)
            .field("connection_id", &self.connection_id)
            .field("provider", &self.provider)
            .finish_non_exhaustive()
    }
}

impl ConnectionSettings {
    /// The settings of a stored connection row: its `config` and its encrypted `secrets`.
    pub fn from_row(
        project_id: Uuid,
        connection_id: Uuid,
        provider: &str,
        config: Option<&Value>,
        secrets_text: &str,
        encryption_secret: &str,
        previous_encryption_secret: Option<&str>,
    ) -> Result<Self, CloudError> {
        let config = match config {
            Some(Value::Object(map)) => map.clone(),
            Some(Value::String(text)) => serde_json::from_str::<Value>(text)
                .ok()
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default(),
            _ => Map::new(),
        };
        let secrets = decrypt_secrets_text(
            secrets_text,
            Some(encryption_secret),
            previous_encryption_secret,
        )
        .map_err(|_| {
            CloudError::settings(
                "OneUptime could not read the connection's saved credentials, so nothing was changed. Save the connection's credentials again.",
            )
        })?;
        Ok(Self {
            project_id,
            connection_id,
            provider: provider.trim().to_lowercase(),
            config,
            secrets,
        })
    }

    /// A setting as Node's `readCloudSetting` reads it: trimmed text, a number or a
    /// switch as text, else empty.
    pub fn config_text(&self, key: &str) -> String {
        read_setting(&self.config, key)
    }

    /// A secret as text, trimmed.
    pub fn secret_text(&self, key: &str) -> String {
        read_setting(&self.secrets, key)
    }

    /// Which cloud an Azure connection is in: Azure Government (US) when its Cloud is `usgov`,
    /// else the public cloud, `public`, which none stands for too (Node's
    /// `EntraTokenClient.resolveCloud`). Every read and every change asks here, so that all that
    /// a connection sends goes to one cloud.
    ///
    /// # Errors
    ///
    /// When Cloud is anything else. Nothing is sent anywhere then.
    pub fn is_azure_government(&self) -> Result<bool, CloudError> {
        let cloud = self.config_text("cloud").to_lowercase();
        match cloud.as_str() {
            "" | "public" => Ok(false),
            "usgov" => Ok(true),
            _ => Err(CloudError::settings(format!(
                "Cloud must be \"public\" or \"usgov\"; received \"{cloud}\"."
            ))),
        }
    }
}

/// Node's `readCloudSetting`.
pub fn read_setting(values: &Map<String, Value>, key: &str) -> String {
    match values.get(key) {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(flag)) => flag.to_string(),
        _ => String::new(),
    }
}

/// Node's `splitCloudConnectionList`: a list typed with commas or spaces, each once.
pub fn split_list(value: &str) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for item in value
        .split(',')
        .flat_map(str::split_whitespace)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !seen.iter().any(|s| s == item) {
            seen.push(item.to_string());
        }
    }
    seen
}

/// `text` with every secret in `secrets` (of four characters or more) taken out.
pub fn scrub(text: &str, secrets: &[&str]) -> String {
    let mut out = text.to_string();
    for secret in secrets {
        let secret = secret.trim();
        if secret.len() >= 4 {
            out = out.replace(secret, "[REDACTED]");
        }
    }
    out
}

/// The first letter of a sentence in capitals: "disk x was not found" -> "Disk x ...".
pub fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The HTTP client every cloud's steps share: no redirects, the process's trusted roots.
pub fn http_client() -> Result<reqwest::Client, String> {
    ou_http_kit::trusting_process_roots(reqwest::Client::builder())
        .timeout(REQUEST_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| format!("The cloud HTTP client could not start: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_count_their_waits() {
        let progress = Map::new();
        let first = StepOutcome::waiting(&progress, "waiting");
        let second = StepOutcome::waiting(&first.progress, "waiting");
        assert_eq!(second.waits(), 2);
        assert!(!second.done);
        let done = StepOutcome::done(&second.progress, true, "done");
        assert_eq!(done.progress.get("step"), Some(&json!("done")));
        assert_eq!(done.waits(), 2);
    }

    #[test]
    fn an_azure_connection_is_in_the_cloud_that_its_settings_name() -> Result<(), CloudError> {
        let is_government = |config: Value| {
            let connection = ConnectionSettings {
                project_id: Uuid::nil(),
                connection_id: Uuid::nil(),
                provider: "azure".to_string(),
                config: config.as_object().cloned().unwrap_or_default(),
                secrets: Map::new(),
            };
            connection.is_azure_government()
        };
        // `public` and `usgov` are the values that the connection's form saves.
        for public in ["public", " Public ", ""] {
            assert!(!is_government(json!({ "cloud": public }))?);
        }
        assert!(!is_government(json!({}))?);
        for government in ["usgov", " USGov "] {
            assert!(is_government(json!({ "cloud": government }))?);
        }
        for other in ["china", "us-government", "usgovernment"] {
            assert_eq!(
                is_government(json!({ "cloud": other }))
                    .err()
                    .map(|error| (error.kind, error.message)),
                Some((
                    FailureKind::Settings,
                    format!("Cloud must be \"public\" or \"usgov\"; received \"{other}\".")
                ))
            );
        }
        Ok(())
    }

    #[test]
    fn endpoints_are_the_real_hosts_or_a_local_fake() {
        let real = Endpoints::real();
        assert_eq!(
            real.aws("ec2", "eu-west-1"),
            "https://ec2.eu-west-1.amazonaws.com/"
        );
        assert_eq!(
            real.aws("rds", "cn-north-1"),
            "https://rds.cn-north-1.amazonaws.com.cn/"
        );
        assert_eq!(real.aws_iam("us-east-1"), "https://iam.amazonaws.com/");
        assert_eq!(
            real.aws_iam("us-gov-west-1"),
            "https://iam.us-gov.amazonaws.com/"
        );
        assert_eq!(
            real.aws_iam("cn-north-1"),
            "https://iam.cn-north-1.amazonaws.com.cn/"
        );
        assert!(real
            .aws_s3_control("123", "us-east-1")
            .contains("amazonaws.com"));
        assert!(real
            .aws_s3_control("123", "cn-north-1")
            .contains("amazonaws.com.cn"));
        assert_eq!(real.aws_savings_plans("eu-west-1").1, "us-east-1");
        assert_eq!(real.aws_savings_plans("cn-northwest-1").1, "cn-northwest-1");
        assert_eq!(real.azure_login(false), "https://login.microsoftonline.com");
        assert_eq!(real.azure_login(true), "https://login.microsoftonline.us");
        assert_eq!(real.azure_management(false), "https://management.azure.com");
        assert_eq!(
            real.azure_management(true),
            "https://management.usgovcloudapi.net"
        );
        assert!(real
            .azure_metrics_batch("eastus")
            .contains("metrics.monitor.azure.com"));
        assert!(Endpoints::azure_scope(false).contains("management.azure.com"));
        assert!(Endpoints::azure_scope(true).contains("usgovcloudapi.net"));
        assert!(real.azure_blob("acct", false).contains("core.windows.net"));
        assert!(real.azure_blob("acct", true).contains("usgovcloudapi.net"));
        assert_eq!(
            Endpoints::azure_storage_scope(),
            "https://storage.azure.com/.default"
        );
        assert_eq!(
            real.azure_log_analytics(false),
            "https://api.loganalytics.io"
        );
        assert_eq!(
            real.azure_log_analytics(true),
            "https://api.loganalytics.us"
        );
        assert_eq!(
            real.gcp_token("https://oauth2.googleapis.com/token"),
            "https://oauth2.googleapis.com/token"
        );
        assert!(real.gcp_compute().contains("compute.googleapis.com"));
        assert!(real.gcp_bigquery().contains("bigquery.googleapis.com"));
        assert!(real.gcp_monitoring().contains("monitoring.googleapis.com"));
        assert!(real.gcp_asset().contains("cloudasset.googleapis.com"));
        assert!(real.gcp_logging().contains("logging.googleapis.com"));
        assert!(real
            .gcp_service_health()
            .contains("servicehealth.googleapis.com"));
        assert!(real.gcp_prometheus().contains("monitoring.googleapis.com"));
        assert!(real
            .gcp_recommender()
            .contains("recommender.googleapis.com"));
        assert!(real
            .gcp_resource_manager()
            .contains("cloudresourcemanager.googleapis.com/v3"));
        assert!(real
            .gcp_resource_manager_v1()
            .contains("cloudresourcemanager.googleapis.com/v1"));
        assert!(real.gcp_storage().contains("storage.googleapis.com"));
        assert!(real
            .gcp_network_security()
            .contains("networksecurity.googleapis.com"));

        let local = Endpoints::local("http://127.0.0.1:9/");
        assert_eq!(
            local.aws("sts", "us-east-1"),
            "http://127.0.0.1:9/aws/sts/us-east-1/"
        );
        assert_eq!(
            local.aws_iam("us-east-1"),
            "http://127.0.0.1:9/aws/iam/us-east-1/"
        );
        assert_eq!(
            local.aws_s3_control("123", "us-east-1"),
            "http://127.0.0.1:9/aws/s3-control/123/us-east-1/"
        );
        assert_eq!(
            local.aws_savings_plans("us-east-1").0,
            "http://127.0.0.1:9/aws/savingsplans/us-east-1/"
        );
        assert_eq!(
            local.azure_metrics_batch("eastus"),
            "http://127.0.0.1:9/azure-metrics/eastus"
        );
        assert_eq!(
            local.azure_blob("acct", false),
            "http://127.0.0.1:9/azure-blob/acct"
        );
        assert_eq!(
            local.azure_log_analytics(false),
            "http://127.0.0.1:9/azure-logs"
        );
        // Azure Government has addresses of its own, so a test sees which cloud was asked.
        assert_eq!(
            [
                local.azure_login(true),
                local.azure_management(true),
                local.azure_blob("acct", true),
                local.azure_log_analytics(true),
            ],
            [
                "http://127.0.0.1:9/azure-usgov-login",
                "http://127.0.0.1:9/azure-usgov",
                "http://127.0.0.1:9/azure-usgov-blob/acct",
                "http://127.0.0.1:9/azure-usgov-logs",
            ]
        );
        assert_eq!(local.gcp_compute(), "http://127.0.0.1:9/gcp");
        assert_eq!(local.gcp_bigquery(), "http://127.0.0.1:9/gcp-bigquery");
        assert_eq!(local.gcp_monitoring(), "http://127.0.0.1:9/gcp-monitoring");
        assert_eq!(local.gcp_asset(), "http://127.0.0.1:9/gcp-asset");
        assert_eq!(local.gcp_logging(), "http://127.0.0.1:9/gcp-logging");
        assert_eq!(
            local.gcp_service_health(),
            "http://127.0.0.1:9/gcp-service-health"
        );
        assert_eq!(local.gcp_prometheus(), "http://127.0.0.1:9/gcp-prometheus");
        assert_eq!(
            local.gcp_recommender(),
            "http://127.0.0.1:9/gcp-recommender"
        );
        assert_eq!(
            local.gcp_resource_manager(),
            "http://127.0.0.1:9/gcp-resource-manager"
        );
        assert_eq!(
            local.gcp_resource_manager_v1(),
            "http://127.0.0.1:9/gcp-resource-manager-v1"
        );
        assert_eq!(local.gcp_storage(), "http://127.0.0.1:9/gcp-storage");
        assert_eq!(
            local.gcp_network_security(),
            "http://127.0.0.1:9/gcp-network-security"
        );

        // Value helpers & scrubbing
        assert_eq!(js_string(&json!(42.0)), "42");
        assert_eq!(js_string(&json!(42.5)), "42.5");
        assert_eq!(js_string(&json!(true)), "true");
        assert_eq!(js_number(Some(&json!(" 3.5 "))), 3.5);
        assert_eq!(js_number(Some(&json!(""))), 0.0);
        assert_eq!(js_number(Some(&json!(true))), 1.0);
        assert_eq!(number_json(10.0), json!(10));
        assert_eq!(number_json(10.5), json!(10.5));
        assert!(truthy(Some(&json!("hi"))).is_some());
        assert!(truthy(Some(&json!(""))).is_none());
        assert!(truthy(Some(&json!(0))).is_none());
        assert!(truthy(Some(&json!(false))).is_none());
        assert_eq!(
            scrub("leak secret-xyz here", &["secret-xyz"]),
            "leak [REDACTED] here"
        );
        let err = CloudError::from_status("denied", 403, String::new());
        assert_eq!(err.kind, FailureKind::Permission);
        assert_eq!(
            CloudError::from_status("auth", 401, String::new()).kind,
            FailureKind::Authentication
        );
        assert_eq!(
            CloudError::from_status("rate", 429, String::new()).kind,
            FailureKind::RateLimited
        );
        assert_eq!(
            CloudError::from_status("srv", 503, String::new()).kind,
            FailureKind::Unavailable
        );
    }

    #[tokio::test]
    async fn a_cloud_that_does_not_answer_is_named_with_its_host_and_the_reason(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Nobody listens there any more.
        let left = std::net::TcpListener::bind("127.0.0.1:0")?;
        let address = format!("http://{}/?X-Amz-Signature=0a1b2c", left.local_addr()?);
        drop(left);
        let asked = http_client()?.get(address).send().await;
        let error = asked.err().ok_or("somebody answered")?;
        let failed = CloudError::unreachable("AWS", "sign-in check", &error);
        assert_eq!(
            failed.message,
            "AWS did not answer the sign-in check at 127.0.0.1: the connection was refused"
        );
        assert_eq!(failed.kind, FailureKind::Unavailable);
        Ok(())
    }

    #[test]
    fn final_snapshots_are_named_as_every_cloud_takes_a_name() {
        let action = "0F8A1B2C-3d4e-5f60-7182-93a4b5c6d7e8";
        assert_eq!(
            final_snapshot_name("vol-0abc", action),
            "oneuptime-final-vol-0abc-0f8a1b2c"
        );
        assert_eq!(
            final_snapshot_name("My Disk__1 (old)", action),
            "oneuptime-final-my-disk-1-old-0f8a1b2c"
        );
        assert_eq!(final_snapshot_name("", ""), "oneuptime-final-disk");
        let long = final_snapshot_name(&"a".repeat(80), action);
        assert_eq!(long, format!("oneuptime-final-{}-0f8a1b2c", "a".repeat(36)));
        assert!(long.len() <= 63);
    }

    #[test]
    fn lists_split_on_commas_and_spaces() {
        assert_eq!(split_list("a, b  c,,a"), vec!["a", "b", "c"]);
        assert!(split_list("").is_empty());
    }

    #[test]
    fn settings_read_text_numbers_and_switches() {
        let values = json!({"a": " x ", "b": 5, "c": true, "d": null});
        let map = values.as_object().cloned().unwrap_or_default();
        assert_eq!(read_setting(&map, "a"), "x");
        assert_eq!(read_setting(&map, "b"), "5");
        assert_eq!(read_setting(&map, "c"), "true");
        assert_eq!(read_setting(&map, "d"), "");
    }

    #[test]
    fn plain_http_error_detail_filters_markup_and_raw_json() {
        assert_eq!(
            plain_http_error_detail("  Gateway   timeout  "),
            "Gateway timeout"
        );
        assert_eq!(
            plain_http_error_detail("<!DOCTYPE html><html><body>502 Bad Gateway</body></html>"),
            ""
        );
        assert_eq!(plain_http_error_detail(r#"{"code":500,"ok":false}"#), "");
        assert_eq!(plain_http_error_detail(r#"[{"x":1}]"#), "");
        assert_eq!(plain_http_error_detail(&"a".repeat(600)).len(), 500);
        assert_eq!(
            format_http_error("AWS", "cost read", 502, ""),
            "AWS cost read failed with HTTP 502."
        );
        assert_eq!(
            format_http_error("AWS", "cost read", 403, "AccessDenied"),
            "AWS cost read failed with HTTP 403: AccessDenied"
        );
    }
}
