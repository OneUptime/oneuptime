//! The SIEMs events are sent to (`Destinations/Splunk/SplunkHecSender.ts`,
//! `ElasticSecurity/ElasticSecuritySender.ts`, `MicrosoftSentinel/MicrosoftSentinelSender.ts`),
//! each with its own sign-in, its own limits and its own words for what went wrong.
//!
//! Not here yet: Google SecOps (`GoogleSecOps/GoogleSecOpsSender.ts`). A destination of it says
//! so and sends nothing.

use super::send::{
    describe_text, send_in_batches, BatchOutcome, BatchPoster, DestinationAnswer,
    DestinationRequest, DestinationTransport, OutgoingEvent, SendResult,
};
use async_trait::async_trait;
use chrono::Utc;
use ou_security::siem_events::{
    to_ecs_document, to_sentinel_record, to_splunk_hec_event, SecurityEventRecord,
};
use serde_json::{json, Map, Value};
use std::time::Duration;
use tokio::sync::Mutex;
use url::form_urlencoded;
use uuid::Uuid;

const SPLUNK_DEFAULT_SOURCE_TYPE: &str = "oneuptime:security";
const SENTINEL_DEFAULT_STREAM_NAME: &str = "Custom-OneUptimeSecurityEvents_CL";
const SENTINEL_API_VERSION: &str = "2023-01-01";
const ELASTIC_DEFAULT_DATA_STREAM: &str = "logs-oneuptime.security-default";

/// What a destination to Google SecOps says until it can be sent to.
pub const GOOGLE_SECOPS_NOT_SENT_MESSAGE: &str =
    "Security events are not sent to Google SecOps by this OneUptime server yet.";
/// What a provider no SIEM has says (`SecurityEventDestinationRegistry.getSender`).
pub const UNKNOWN_PROVIDER_MESSAGE: &str =
    "Provider must be one of the SIEMs OneUptime can send security events to.";

/// The SIEMs (`SecurityEventDestinationProvider`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Siem {
    /// Google SecOps.
    GoogleSecOps,
    /// Splunk, by its HTTP Event Collector.
    Splunk,
    /// Microsoft Sentinel, by Azure Monitor's Logs Ingestion API.
    MicrosoftSentinel,
    /// Elastic Security, by Elasticsearch's bulk API.
    ElasticSecurity,
}

impl Siem {
    /// The SIEM a provider names.
    pub fn parse(provider: &str) -> Option<Self> {
        Some(match provider {
            "google-secops" => Self::GoogleSecOps,
            "splunk" => Self::Splunk,
            "microsoft-sentinel" => Self::MicrosoftSentinel,
            "elastic-security" => Self::ElasticSecurity,
            _ => return None,
        })
    }

    /// Its name.
    pub fn title(self) -> &'static str {
        match self {
            Self::GoogleSecOps => "Google SecOps",
            Self::Splunk => "Splunk",
            Self::MicrosoftSentinel => "Microsoft Sentinel",
            Self::ElasticSecurity => "Elastic Security",
        }
    }

    /// The product the events OneUptime read from this SIEM name: those are never sent back to
    /// it (`importedProductNames`).
    pub fn imported_product_name(self) -> &'static str {
        match self {
            Self::Splunk => "Splunk Enterprise Security",
            other => other.title(),
        }
    }
}

/// A destination's settings (`SecurityEventDestinationSettings`).
#[derive(Clone, PartialEq)]
pub struct DestinationSettings {
    /// The SIEM.
    pub siem: Siem,
    /// Where it is.
    pub config: Map<String, Value>,
    /// How OneUptime signs in to it.
    pub secrets: Map<String, Value>,
}

impl std::fmt::Debug for DestinationSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DestinationSettings")
            .field("siem", &self.siem)
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

fn setting<'a>(values: &'a Map<String, Value>, key: &str) -> &'a str {
    values
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
}

impl DestinationSettings {
    fn config(&self, key: &str) -> &str {
        setting(&self.config, key)
    }

    fn secret(&self, key: &str) -> &str {
        setting(&self.secrets, key)
    }
}

fn https_url(text: &str, not_a_url: &str, not_https: &str) -> Result<url::Url, String> {
    let parsed = url::Url::parse(text).map_err(|_| not_a_url.to_string())?;
    if parsed.scheme() == "https" {
        Ok(parsed)
    } else {
        Err(not_https.to_string())
    }
}

fn is_splunk_index_name(name: &str) -> bool {
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    name.len() <= 80
        && name.starts_with(plain)
        && name.chars().all(|c| plain(c) || c == '_' || c == '-')
}

fn is_elastic_index_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name.len() <= 255
        && !name.starts_with(['-', '_', '+'])
        && !name
            .chars()
            .any(|c| c.is_uppercase() || " \\/*?\"<>|,#:".contains(c))
}

fn is_guid(text: &str) -> bool {
    text.len() == 36
        && text.char_indices().all(|(index, c)| match index {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

fn is_entra_tenant(text: &str) -> bool {
    is_guid(text)
        || (text.len() <= 253
            && text.contains('.')
            && text.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            }))
}

fn is_dcr_immutable_id(text: &str) -> bool {
    text.strip_prefix("dcr-")
        .is_some_and(|id| id.len() == 32 && id.chars().all(|c| c.is_ascii_hexdigit()))
}

fn is_sentinel_stream_name(text: &str) -> bool {
    text.len() <= 80
        && text.strip_prefix("Custom-").is_some_and(|name| {
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

/// An Azure cloud's addresses.
struct AzureCloud {
    login: &'static str,
    scope: &'static str,
    ingestion_suffix: &'static str,
}

fn azure_cloud(settings: &DestinationSettings) -> AzureCloud {
    if settings.config("cloud") == "usgov" {
        AzureCloud {
            login: "https://login.microsoftonline.us",
            scope: "https://monitor.azure.us//.default",
            ingestion_suffix: ".ingest.monitor.azure.us",
        }
    } else {
        AzureCloud {
            login: "https://login.microsoftonline.com",
            scope: "https://monitor.azure.com//.default",
            ingestion_suffix: ".ingest.monitor.azure.com",
        }
    }
}

/// Checks a destination's settings before anything is sent with them: a SIEM this server sends
/// nothing to yet says so, and the others' settings are held to their own rules.
///
/// # Errors
///
/// What is wrong, in the words the form shows.
pub fn validate_settings(settings: &DestinationSettings) -> Result<(), String> {
    if settings.siem == Siem::GoogleSecOps {
        return Err(GOOGLE_SECOPS_NOT_SENT_MESSAGE.to_string());
    }
    validate_siem_rules(settings)
}

/// The SIEM's own rules for a destination's settings, which a save holds them to (each sender's
/// `validateSettings`): Google SecOps's included, whose destinations are saved as Node saved
/// them though nothing is sent to it yet.
///
/// # Errors
///
/// What is wrong, in the words the form shows.
pub fn validate_siem_rules(settings: &DestinationSettings) -> Result<(), String> {
    match settings.siem {
        Siem::GoogleSecOps => ou_security_connectors::google_secops::validate_instance_settings(
            &settings.config,
            &settings.secrets,
        ),
        Siem::Splunk => {
            https_url(
                settings.config("hecUrl"),
                "HEC URL must be an absolute https URL, e.g. https://splunk.example.com:8088.",
                "HEC URL must start with https://: the HEC token travels with every request.",
            )?;
            let index = settings.config("index");
            if !index.is_empty() && !is_splunk_index_name(index) {
                return Err("Index must be a Splunk index name: lowercase letters, digits, underscores and hyphens.".to_string());
            }
            let source_type = settings.config("sourceType");
            if source_type.len() > 100 || !source_type.chars().all(|c| c.is_ascii_graphic()) {
                return Err(
                    "Source type must be one word without spaces, such as oneuptime:security."
                        .to_string(),
                );
            }
            if settings.secret("hecToken").is_empty() {
                return Err("HEC token is required for Splunk.".to_string());
            }
            Ok(())
        }
        Siem::ElasticSecurity => {
            https_url(
                settings.config("elasticsearchUrl"),
                "Elasticsearch URL must be an absolute https URL, e.g. https://my-deployment.es.us-east-1.aws.elastic.cloud.",
                "Elasticsearch URL must start with https://: the API key travels with every request.",
            )?;
            let data_stream = settings.config("dataStream");
            if !data_stream.is_empty() && !is_elastic_index_name(data_stream) {
                return Err("Data stream must be an Elasticsearch data stream name: lowercase, without spaces or \\ / * ? \" < > | , # :.".to_string());
            }
            if settings.secret("apiKey").is_empty() {
                return Err("API key is required for Elastic Security.".to_string());
            }
            Ok(())
        }
        Siem::MicrosoftSentinel => validate_sentinel(settings),
    }
}

fn validate_sentinel(settings: &DestinationSettings) -> Result<(), String> {
    if !is_entra_tenant(settings.config("tenantId")) {
        return Err("Directory (tenant) ID must be the tenant's GUID or a verified domain such as contoso.onmicrosoft.com.".to_string());
    }
    if !is_guid(settings.config("clientId")) {
        return Err(
            "Application (client) ID must be a GUID, from the app registration's Overview page."
                .to_string(),
        );
    }
    let suffix = azure_cloud(settings).ingestion_suffix;
    let wrong_host = format!("Logs ingestion endpoint must be an https address ending in {suffix}, from the data collection endpoint's (or rule's) Overview page.");
    let endpoint = https_url(
        settings.config("logsIngestionEndpoint"),
        "Logs ingestion endpoint must be an https URL, e.g. https://my-dce-abcd.eastus-1.ingest.monitor.azure.com.",
        &wrong_host,
    )?;
    if !endpoint
        .host_str()
        .is_some_and(|host| host.to_lowercase().ends_with(suffix))
    {
        return Err(wrong_host);
    }
    if !is_dcr_immutable_id(settings.config("dcrImmutableId")) {
        return Err("Data collection rule immutable ID must look like dcr-0123456789abcdef0123456789abcdef, from the rule's JSON view.".to_string());
    }
    let stream = settings.config("streamName");
    if !stream.is_empty() && !is_sentinel_stream_name(stream) {
        return Err("Stream must be the rule's custom stream, Custom- and the table's name, such as Custom-OneUptimeSecurityEvents_CL.".to_string());
    }
    if settings.secret("clientSecret").is_empty() {
        return Err("Client secret is required for Microsoft Sentinel.".to_string());
    }
    Ok(())
}

fn or_default<'a>(value: &'a str, default: &'a str) -> &'a str {
    if value.is_empty() {
        default
    } else {
        value
    }
}

/// A path segment, percent-encoded (`encodeURIComponent`, for the ids and names here).
fn path_segment(text: &str) -> String {
    form_urlencoded::byte_serialize(text.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}

// ---------------------------------------------------------------------------
// Splunk
// ---------------------------------------------------------------------------

const HEC_EVENT_PATH: &str = "/services/collector/event";
const HEC_INVALID_DATA_FORMAT_CODE: i64 = 6;
const HEC_INCORRECT_INDEX_CODE: i64 = 7;
/// The codes of an event, not of the token or the server.
const HEC_EVENT_LEVEL_CODES: [i64; 3] = [12, 13, 15];

struct Splunk<'a> {
    settings: &'a DestinationSettings,
    transport: &'a dyn DestinationTransport,
}

fn answer_number(answer: &DestinationAnswer, key: &str) -> Option<i64> {
    answer.json()?.get(key)?.as_i64()
}

/// `splunkHecEventUrl`: the collector's event endpoint, whichever of its addresses was given.
fn splunk_event_url(hec_url: &str) -> String {
    let Ok(parsed) = url::Url::parse(hec_url) else {
        return hec_url.to_string();
    };
    let path = parsed.path().trim_end_matches('/');
    let path = if path.ends_with(HEC_EVENT_PATH) {
        path.to_string()
    } else if path.ends_with("/services/collector") {
        format!("{path}/event")
    } else {
        format!("{path}{HEC_EVENT_PATH}")
    };
    format!("{}{path}", parsed.origin().ascii_serialization())
}

impl Splunk<'_> {
    fn events(&self, records: &[SecurityEventRecord]) -> Vec<OutgoingEvent> {
        let index = self.settings.config("index");
        let source_type = or_default(
            self.settings.config("sourceType"),
            SPLUNK_DEFAULT_SOURCE_TYPE,
        );
        records
            .iter()
            .map(|record| OutgoingEvent {
                id: record.id.clone(),
                body: to_splunk_hec_event(record, index, source_type),
            })
            .collect()
    }
}

#[async_trait]
impl BatchPoster for Splunk<'_> {
    fn limits(&self) -> (usize, usize) {
        (500, 800 * 1024)
    }

    async fn post(&self, batch: &[OutgoingEvent]) -> Result<BatchOutcome, String> {
        let answer = self
            .transport
            .post(DestinationRequest {
                url: splunk_event_url(self.settings.config("hecUrl")),
                headers: vec![
                    (
                        "authorization",
                        format!("Splunk {}", self.settings.secret("hecToken")),
                    ),
                    ("content-type", "application/json".to_string()),
                    ("x-splunk-request-channel", Uuid::new_v4().to_string()),
                ],
                body: batch
                    .iter()
                    .map(|event| event.body.to_string())
                    .collect::<Vec<_>>()
                    .join("\n"),
            })
            .await?;
        // The collector took the events before the one whose format it refused.
        let accepted = (!answer.is_ok()
            && answer_number(&answer, "code") == Some(HEC_INVALID_DATA_FORMAT_CODE))
        .then(|| answer_number(&answer, "invalid-event-number"))
        .flatten()
        .and_then(|number| usize::try_from(number).ok());
        Ok(BatchOutcome {
            accepted_before_refusal: accepted,
            answer,
            ..BatchOutcome::default()
        })
    }

    fn is_splittable(&self, outcome: &BatchOutcome) -> bool {
        let code = answer_number(&outcome.answer, "code");
        outcome.answer.status == 413
            || (outcome.answer.status == 400
                && code.is_some_and(|code| {
                    code == HEC_INVALID_DATA_FORMAT_CODE || HEC_EVENT_LEVEL_CODES.contains(&code)
                }))
    }

    /// `describeSplunkSendFailure`.
    fn describe_failure(&self, answer: &DestinationAnswer) -> String {
        let status = answer.status;
        let code = answer_number(answer, "code");
        let text = answer
            .json()
            .and_then(|json| json.get("text")?.as_str().map(describe_text))
            .unwrap_or_default();
        let said = if text.is_empty() {
            String::new()
        } else {
            format!(", {text}")
        };
        if code == Some(HEC_INCORRECT_INDEX_CODE) {
            return format!(
                "Splunk refused the index \"{}\" for this HEC token (HTTP {status}{said}). Allow the index on the token, or leave Index empty to use the token's default index.",
                self.settings.config("index")
            );
        }
        if status == 401 || status == 403 || code.is_some_and(|code| (1..=4).contains(&code)) {
            return format!("Splunk refused the HEC token (HTTP {status}{said}). Check that the token is right and enabled.");
        }
        if status == 404 {
            return "Splunk did not find the HTTP Event Collector at this address (HTTP 404). Check the HEC URL: port 8088 on Splunk Enterprise, https://http-inputs-<stack>.splunkcloud.com on Splunk Cloud.".to_string();
        }
        if status == 429 || status == 503 || code == Some(9) {
            return format!(
                "Splunk is busy (HTTP {status}{said}). OneUptime tries again on the next run."
            );
        }
        let detail = answer.describe();
        let detail = if text.is_empty() && !detail.is_empty() {
            format!(" {detail}")
        } else {
            String::new()
        };
        format!("Splunk did not accept the events (HTTP {status}{said}).{detail}")
    }

    fn describe_unreachable(&self, error: &str) -> String {
        format!("Could not reach Splunk's HTTP Event Collector: {error}")
    }
}

// ---------------------------------------------------------------------------
// Elastic Security
// ---------------------------------------------------------------------------

struct Elastic<'a> {
    settings: &'a DestinationSettings,
    transport: &'a dyn DestinationTransport,
}

fn with_detail(said: String, answer: &DestinationAnswer) -> String {
    let detail = answer.describe();
    if detail.is_empty() {
        said
    } else {
        format!("{said} {detail}")
    }
}

/// What Elasticsearch says of each document of a bulk request it took (`readBulkAnswer`): one it
/// already has is stored, one it was too busy for is asked for again, and the rest it refused.
fn read_bulk_answer(answer: DestinationAnswer, count: usize) -> BatchOutcome {
    let json = answer.json().unwrap_or_default();
    let mut outcome = BatchOutcome {
        answer,
        ..BatchOutcome::default()
    };
    if json.get("errors") != Some(&Value::Bool(true)) {
        return outcome;
    }
    let items = json.get("items").and_then(Value::as_array);
    for (position, item) in items.into_iter().flatten().take(count).enumerate() {
        let Some(result) = item.get("create").or_else(|| item.get("index")) else {
            outcome.rejected.insert(position);
            continue;
        };
        let status = result.get("status").and_then(Value::as_u64).unwrap_or(0);
        match status {
            200..=299 | 409 => {}
            429 | 500.. => {
                outcome.retry.insert(position);
            }
            _ => {
                outcome.rejected.insert(position);
                if outcome.rejection_reason.is_empty() {
                    let error = result.get("error");
                    let reason = ["type", "reason"]
                        .iter()
                        .filter_map(|key| error?.get(*key)?.as_str())
                        .filter(|part| !part.is_empty())
                        .collect::<Vec<_>>()
                        .join(": ");
                    outcome.rejection_reason = if reason.is_empty() {
                        format!("Elasticsearch refused a document (HTTP {status}).")
                    } else {
                        format!(
                            "Elasticsearch refused a document (HTTP {status}): {}",
                            describe_text(&reason)
                        )
                    };
                }
            }
        }
    }
    outcome
}

#[async_trait]
impl BatchPoster for Elastic<'_> {
    fn limits(&self) -> (usize, usize) {
        (500, 2 * 1024 * 1024)
    }

    async fn post(&self, batch: &[OutgoingEvent]) -> Result<BatchOutcome, String> {
        let stream = or_default(
            self.settings.config("dataStream"),
            ELASTIC_DEFAULT_DATA_STREAM,
        );
        let mut body = String::new();
        for event in batch {
            // Stored by the event's id: one sent twice is one document.
            let action = if event.id.is_empty() {
                json!({ "create": { "_index": stream } })
            } else {
                json!({ "create": { "_index": stream, "_id": event.id } })
            };
            body.push_str(&format!("{action}\n{}\n", event.body));
        }
        let answer = self
            .transport
            .post(DestinationRequest {
                url: format!(
                    "{}/_bulk",
                    self.settings
                        .config("elasticsearchUrl")
                        .trim_end_matches('/')
                ),
                headers: vec![
                    (
                        "authorization",
                        format!("ApiKey {}", self.settings.secret("apiKey")),
                    ),
                    ("content-type", "application/x-ndjson".to_string()),
                ],
                body,
            })
            .await?;
        Ok(if answer.is_ok() {
            read_bulk_answer(answer, batch.len())
        } else {
            BatchOutcome {
                answer,
                ..BatchOutcome::default()
            }
        })
    }

    fn is_splittable(&self, outcome: &BatchOutcome) -> bool {
        outcome.answer.status == 413
    }

    /// `describeElasticSendFailure`.
    fn describe_failure(&self, answer: &DestinationAnswer) -> String {
        let said = match answer.status {
            401 => "Elasticsearch refused the API key (HTTP 401). Check that the key is the encoded value and has not expired.".to_string(),
            403 => "The API key cannot write to the data stream (HTTP 403). Give it the create_doc privilege on the data stream.".to_string(),
            404 => "Elasticsearch did not find the bulk endpoint at this address (HTTP 404). Check the Elasticsearch URL: it is the deployment's Elasticsearch endpoint, not Kibana's.".to_string(),
            429 => "Elasticsearch is rejecting requests for now (HTTP 429). OneUptime tries again on the next run.".to_string(),
            status => format!("Elasticsearch did not accept the documents (HTTP {status})."),
        };
        with_detail(said, answer)
    }

    fn describe_unreachable(&self, error: &str) -> String {
        format!("Could not reach Elasticsearch: {error}")
    }
}

// ---------------------------------------------------------------------------
// Microsoft Sentinel
// ---------------------------------------------------------------------------

struct Sentinel<'a> {
    settings: &'a DestinationSettings,
    transport: &'a dyn DestinationTransport,
    token: Mutex<String>,
}

impl Sentinel<'_> {
    /// A token of the app registration (`getAccessToken`).
    async fn access_token(&self) -> Result<String, String> {
        let cloud = azure_cloud(self.settings);
        let body = form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "client_credentials")
            .append_pair("client_id", self.settings.config("clientId"))
            .append_pair("client_secret", self.settings.secret("clientSecret"))
            .append_pair("scope", cloud.scope)
            .finish();
        let answer = self
            .transport
            .post(DestinationRequest {
                url: format!(
                    "{}/{}/oauth2/v2.0/token",
                    cloud.login,
                    path_segment(self.settings.config("tenantId"))
                ),
                headers: vec![(
                    "content-type",
                    "application/x-www-form-urlencoded".to_string(),
                )],
                body,
            })
            .await
            .map_err(|error| format!("Could not reach Microsoft Entra for a token: {error}"))?;
        let json = answer.json().unwrap_or_default();
        let text = |key: &str| json.get(key).and_then(Value::as_str).unwrap_or("");
        let token = text("access_token");
        if answer.is_ok() && !token.is_empty() {
            return Ok(token.to_string());
        }
        let error = describe_text(or_default(text("error_description"), text("error")));
        let error = if error.is_empty() {
            error
        } else {
            format!(" {error}")
        };
        Err(format!(
            "Microsoft Entra did not give the app registration a token (HTTP {}). Check the tenant, the client ID and the client secret.{error}",
            answer.status
        ))
    }

    async fn post_with(&self, token: &str, body: &str) -> Result<DestinationAnswer, String> {
        self.transport
            .post(DestinationRequest {
                url: format!(
                    "{}/dataCollectionRules/{}/streams/{}?api-version={SENTINEL_API_VERSION}",
                    self.settings
                        .config("logsIngestionEndpoint")
                        .trim_end_matches('/'),
                    path_segment(self.settings.config("dcrImmutableId")),
                    path_segment(or_default(
                        self.settings.config("streamName"),
                        SENTINEL_DEFAULT_STREAM_NAME
                    ))
                ),
                headers: vec![
                    ("authorization", format!("Bearer {token}")),
                    ("content-type", "application/json".to_string()),
                ],
                body: body.to_string(),
            })
            .await
    }
}

#[async_trait]
impl BatchPoster for Sentinel<'_> {
    fn limits(&self) -> (usize, usize) {
        (500, 900 * 1024)
    }

    async fn post(&self, batch: &[OutgoingEvent]) -> Result<BatchOutcome, String> {
        let body = Value::Array(batch.iter().map(|event| event.body.clone()).collect()).to_string();
        let mut token = self.token.lock().await;
        let mut answer = self.post_with(&token, &body).await?;
        if answer.status == 401 {
            // The token ran out while a long send went on.
            *token = self.access_token().await?;
            answer = self.post_with(&token, &body).await?;
        }
        Ok(BatchOutcome {
            answer,
            ..BatchOutcome::default()
        })
    }

    fn is_splittable(&self, outcome: &BatchOutcome) -> bool {
        matches!(outcome.answer.status, 400 | 413)
    }

    /// `describeSentinelSendFailure`.
    fn describe_failure(&self, answer: &DestinationAnswer) -> String {
        let said = match answer.status {
            401 => "Azure refused the app registration's token (HTTP 401). Check the tenant, the client ID and the client secret.".to_string(),
            403 => "The app registration cannot send to this data collection rule (HTTP 403). Give it the Monitoring Metrics Publisher role on the rule.".to_string(),
            404 => "Azure did not find the data collection rule or its stream (HTTP 404). Check the immutable ID, the stream name and the logs ingestion endpoint.".to_string(),
            429 => "Azure Monitor is throttling this app registration (HTTP 429). OneUptime tries again on the next run.".to_string(),
            status => format!("Microsoft Sentinel did not accept the records (HTTP {status})."),
        };
        with_detail(said, answer)
    }

    fn describe_unreachable(&self, error: &str) -> String {
        format!("Could not reach Azure Monitor's logs ingestion endpoint: {error}")
    }
}

// ---------------------------------------------------------------------------
// Sending
// ---------------------------------------------------------------------------

/// Sends events to a destination, in order (each sender's `send`).
///
/// # Errors
///
/// When the destination's settings do not let anything be sent.
pub async fn send(
    transport: &dyn DestinationTransport,
    settings: &DestinationSettings,
    records: &[SecurityEventRecord],
    delays: &[Duration],
) -> Result<SendResult, String> {
    validate_settings(settings)?;
    if records.is_empty() {
        return Ok(SendResult::default());
    }
    Ok(match settings.siem {
        Siem::GoogleSecOps => return Err(GOOGLE_SECOPS_NOT_SENT_MESSAGE.to_string()),
        Siem::Splunk => {
            let splunk = Splunk {
                settings,
                transport,
            };
            send_in_batches(&splunk, &splunk.events(records), delays).await
        }
        Siem::ElasticSecurity => {
            let events: Vec<OutgoingEvent> = records
                .iter()
                .map(|record| OutgoingEvent {
                    id: record.id.clone(),
                    body: to_ecs_document(record),
                })
                .collect();
            send_in_batches(
                &Elastic {
                    settings,
                    transport,
                },
                &events,
                delays,
            )
            .await
        }
        Siem::MicrosoftSentinel => {
            let sentinel = Sentinel {
                settings,
                transport,
                token: Mutex::new(String::new()),
            };
            // No token, nothing is sent: the run stops and says why.
            match sentinel.access_token().await {
                Ok(token) => *sentinel.token.lock().await = token,
                Err(failure) => {
                    return Ok(SendResult {
                        failure,
                        ..SendResult::default()
                    })
                }
            }
            let events: Vec<OutgoingEvent> = records
                .iter()
                .map(|record| OutgoingEvent {
                    id: record.id.clone(),
                    body: to_sentinel_record(record),
                })
                .collect();
            send_in_batches(&sentinel, &events, delays).await
        }
    })
}

/// The event a destination is tested with (`buildDestinationTestRecord`).
fn test_record(siem: Siem, product_name: &str) -> SecurityEventRecord {
    let now = Utc::now();
    SecurityEventRecord {
        time: now,
        created_at: Some(now),
        event_uid: format!("oneuptime-test-{}", now.timestamp_millis()),
        class_name: "Connection test".to_string(),
        severity_id: 1,
        severity_name: "Informational".to_string(),
        message: format!(
            "{product_name} connection test: this destination can send security events to {}.",
            siem.title()
        ),
        vendor_name: product_name.to_string(),
        product_name: format!("{product_name} Security Events"),
        ..SecurityEventRecord::default()
    }
}

/// Sends one test event to a destination (each sender's `sendTestEvent`).
///
/// # Errors
///
/// Why the SIEM did not take it, in the words the form shows.
pub async fn send_test_event(
    transport: &dyn DestinationTransport,
    settings: &DestinationSettings,
    product_name: &str,
) -> Result<(), String> {
    let record = test_record(settings.siem, product_name);
    let result = send(transport, settings, std::slice::from_ref(&record), &[]).await?;
    if !result.failure.is_empty() {
        return Err(result.failure);
    }
    if result.rejected > 0 {
        return Err(or_default(
            &result.rejection_reason,
            "The SIEM did not store the test event. Try again in a moment.",
        )
        .to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex as SyncMutex;

    /// Answers requests in order, the last one again and again, and keeps them.
    #[derive(Debug)]
    struct FakeSiem {
        answers: Vec<(u16, Value)>,
        asked: SyncMutex<Vec<DestinationRequest>>,
    }

    impl FakeSiem {
        fn answering(answers: &[(u16, Value)]) -> Self {
            Self {
                answers: answers.to_vec(),
                asked: SyncMutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl DestinationTransport for FakeSiem {
        async fn post(&self, request: DestinationRequest) -> Result<DestinationAnswer, String> {
            let mut asked = self.asked.lock();
            let (status, body) = self
                .answers
                .get(asked.len())
                .or(self.answers.last())
                .cloned()
                .ok_or("no answer")?;
            asked.push(request);
            Ok(DestinationAnswer {
                status,
                body: body.to_string(),
            })
        }
    }

    fn settings(siem: Siem, config: Value, secrets: Value) -> DestinationSettings {
        DestinationSettings {
            siem,
            config: config.as_object().cloned().unwrap_or_default(),
            secrets: secrets.as_object().cloned().unwrap_or_default(),
        }
    }

    fn splunk() -> DestinationSettings {
        settings(
            Siem::Splunk,
            json!({ "hecUrl": "https://splunk.example.com:8088/", "index": "security" }),
            json!({ "hecToken": "0000-token" }),
        )
    }

    fn elastic() -> DestinationSettings {
        settings(
            Siem::ElasticSecurity,
            json!({ "elasticsearchUrl": "https://es.example.com/" }),
            json!({ "apiKey": "encoded" }),
        )
    }

    fn sentinel() -> DestinationSettings {
        settings(
            Siem::MicrosoftSentinel,
            json!({
                "tenantId": "contoso.onmicrosoft.com",
                "clientId": "00000000-0000-0000-0000-000000000001",
                "logsIngestionEndpoint": "https://my-dce.eastus-1.ingest.monitor.azure.com",
                "dcrImmutableId": "dcr-0123456789abcdef0123456789abcdef",
            }),
            json!({ "clientSecret": "hush" }),
        )
    }

    fn records(count: usize) -> Vec<SecurityEventRecord> {
        (0..count)
            .map(|index| SecurityEventRecord {
                id: format!("e-{index}"),
                message: format!("event {index}"),
                ..SecurityEventRecord::default()
            })
            .collect()
    }

    fn header<'a>(request: &'a DestinationRequest, name: &str) -> &'a str {
        request
            .headers
            .iter()
            .find(|(known, _)| *known == name)
            .map_or("", |(_, value)| value.as_str())
    }

    #[tokio::test]
    async fn splunk_is_posted_newline_separated_events_with_its_token() {
        let siem = FakeSiem::answering(&[(200, json!({ "text": "Success", "code": 0 }))]);
        let result = send(&siem, &splunk(), &records(2), &[]).await;
        assert_eq!(result.map(|r| (r.sent, r.failure)), Ok((2, String::new())));
        let asked = siem.asked.lock();
        assert_eq!(asked.len(), 1);
        assert_eq!(
            asked[0].url,
            "https://splunk.example.com:8088/services/collector/event"
        );
        assert_eq!(header(&asked[0], "authorization"), "Splunk 0000-token");
        let lines: Vec<Value> = asked[0]
            .body
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1]["index"], json!("security"));
        assert_eq!(lines[1]["sourcetype"], json!("oneuptime:security"));
        assert_eq!(lines[1]["event"]["message"], json!("event 1"));
    }

    #[tokio::test]
    async fn splunk_says_which_event_it_refused_and_gets_the_rest() {
        let siem = FakeSiem::answering(&[
            (
                400,
                json!({ "text": "Invalid data format", "code": 6, "invalid-event-number": 1 }),
            ),
            (200, json!({ "code": 0 })),
        ]);
        let result = send(&siem, &splunk(), &records(3), &[]).await;
        assert_eq!(
            result.map(|r| (r.sent, r.rejected, r.rejection_reason)),
            Ok((
                2,
                1,
                "Splunk did not accept the events (HTTP 400, Invalid data format).".to_string()
            ))
        );
        assert_eq!(siem.asked.lock().len(), 2);
    }

    #[tokio::test]
    async fn elastic_is_asked_to_create_each_document_once_by_its_id() {
        let siem = FakeSiem::answering(&[(
            200,
            json!({ "errors": true, "items": [
                { "create": { "status": 201 } },
                { "create": { "status": 409 } },
                { "create": { "status": 400, "error": { "type": "mapper_parsing_exception", "reason": "failed to parse" } } },
            ] }),
        )]);
        let result = send(&siem, &elastic(), &records(3), &[]).await;
        assert_eq!(
            result.map(|r| (r.sent, r.rejected, r.rejection_reason)),
            Ok((
                2,
                1,
                "Elasticsearch refused a document (HTTP 400): mapper_parsing_exception: failed to parse".to_string()
            ))
        );
        let asked = siem.asked.lock();
        assert_eq!(asked[0].url, "https://es.example.com/_bulk");
        assert_eq!(header(&asked[0], "authorization"), "ApiKey encoded");
        assert_eq!(
            asked[0]
                .body
                .lines()
                .next()
                .and_then(|l| serde_json::from_str::<Value>(l).ok()),
            Some(
                json!({ "create": { "_index": "logs-oneuptime.security-default", "_id": "e-0" } })
            )
        );
        assert_eq!(asked[0].body.lines().count(), 6);
        assert!(read_bulk_answer(DestinationAnswer::default(), 1)
            .rejected
            .is_empty());
    }

    #[tokio::test]
    async fn sentinel_signs_in_posts_to_the_rules_stream_and_signs_in_again_when_the_token_ran_out()
    {
        let siem = FakeSiem::answering(&[
            (200, json!({ "access_token": "first" })),
            (401, Value::Null),
            (200, json!({ "access_token": "second" })),
            (204, Value::Null),
        ]);
        let result = send(&siem, &sentinel(), &records(1), &[]).await;
        assert_eq!(result.map(|r| (r.sent, r.failure)), Ok((1, String::new())));
        let asked = siem.asked.lock();
        assert_eq!(
            asked[0].url,
            "https://login.microsoftonline.com/contoso.onmicrosoft.com/oauth2/v2.0/token"
        );
        assert!(asked[0].body.contains("client_secret=hush"));
        assert!(asked[0]
            .body
            .contains("scope=https%3A%2F%2Fmonitor.azure.com%2F%2F.default"));
        assert_eq!(
            asked[3].url,
            "https://my-dce.eastus-1.ingest.monitor.azure.com/dataCollectionRules/dcr-0123456789abcdef0123456789abcdef/streams/Custom-OneUptimeSecurityEvents_CL?api-version=2023-01-01"
        );
        assert_eq!(header(&asked[3], "authorization"), "Bearer second");
    }

    #[tokio::test]
    async fn a_siem_that_refuses_the_sign_in_is_said_and_nothing_is_lost() {
        let siem = FakeSiem::answering(&[(
            401,
            json!({ "error": "invalid_client", "error_description": "AADSTS7000215: Invalid client secret provided." }),
        )]);
        let result = send(&siem, &sentinel(), &records(1), &[]).await;
        assert_eq!(
            result.map(|r| (r.processed, r.failure)),
            Ok((0, "Microsoft Entra did not give the app registration a token (HTTP 401). Check the tenant, the client ID and the client secret. AADSTS7000215: Invalid client secret provided.".to_string()))
        );
        let siem = FakeSiem::answering(&[(403, json!({ "text": "Invalid token", "code": 4 }))]);
        assert_eq!(
            send_test_event(&siem, &splunk(), "OneUptime").await,
            Err("Splunk refused the HEC token (HTTP 403, Invalid token). Check that the token is right and enabled.".to_string())
        );
    }

    #[tokio::test]
    async fn a_destination_is_tested_with_one_event_that_says_what_it_is() {
        let siem = FakeSiem::answering(&[(200, json!({ "errors": false }))]);
        assert_eq!(
            send_test_event(&siem, &elastic(), "Acme Watch").await,
            Ok(())
        );
        let asked = siem.asked.lock();
        assert!(asked[0].body.contains(
            "Acme Watch connection test: this destination can send security events to Elastic Security."
        ));
        // No id: each test is an event of its own.
        assert!(!asked[0].body.contains("\"_id\""));
    }

    #[test]
    fn settings_no_request_should_carry_are_refused_in_the_forms_words() {
        for (changed, words) in [
            (
                settings(
                    Siem::Splunk,
                    json!({ "hecUrl": "http://splunk.example.com:8088" }),
                    json!({ "hecToken": "t" }),
                ),
                "HEC URL must start with https://",
            ),
            (
                settings(
                    Siem::Splunk,
                    json!({ "hecUrl": "https://s.example.com", "index": "_internal" }),
                    json!({ "hecToken": "t" }),
                ),
                "Index must be a Splunk index name",
            ),
            (
                settings(
                    Siem::ElasticSecurity,
                    json!({ "elasticsearchUrl": "https://es.example.com", "dataStream": "Logs" }),
                    json!({ "apiKey": "k" }),
                ),
                "Data stream must be an Elasticsearch data stream name",
            ),
            (
                settings(
                    Siem::ElasticSecurity,
                    json!({ "elasticsearchUrl": "https://es.example.com" }),
                    json!({}),
                ),
                "API key is required",
            ),
            (
                settings(Siem::GoogleSecOps, json!({}), json!({})),
                "Security events are not sent to Google SecOps",
            ),
        ] {
            let refused = validate_settings(&changed);
            assert!(
                refused.as_ref().is_err_and(|e| e.starts_with(words)),
                "{refused:?}"
            );
        }
        let mut elsewhere = sentinel();
        elsewhere.config.insert(
            "logsIngestionEndpoint".to_string(),
            json!("https://collector.example.com"),
        );
        assert!(validate_settings(&elsewhere)
            .is_err_and(|e| e.contains("ending in .ingest.monitor.azure.com")));
        for valid in [splunk(), elastic(), sentinel()] {
            assert_eq!(validate_settings(&valid), Ok(()));
        }
        // What is written of a destination never holds how to sign in to it.
        assert!(!format!("{:?}", sentinel()).contains("hush"));
    }
}
