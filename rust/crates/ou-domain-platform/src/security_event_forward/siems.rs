//! The SIEMs events are sent to (`Destinations/GoogleSecOps/GoogleSecOpsSender.ts`,
//! `Splunk/SplunkHecSender.ts`, `ElasticSecurity/ElasticSecuritySender.ts`,
//! `MicrosoftSentinel/MicrosoftSentinelSender.ts`), each with its own sign-in, its own limits and
//! its own words for what went wrong.

use super::send::{
    describe_text, send_in_batches, BatchOutcome, BatchPoster, DestinationAnswer,
    DestinationRequest, DestinationTransport, OutgoingEvent, SendResult,
};
use async_trait::async_trait;
use chrono::Utc;
use ou_log_redaction::redact_error_body;
use ou_security::google_secops_udm::{to_udm_event, UdmEventType};
use ou_security::log_parsers::js::{js_string_to_number, js_trim};
use ou_security::siem_events::{
    to_ecs_document, to_sentinel_record, to_splunk_hec_event, SecurityEventRecord,
};
use ou_security_connectors::google::{describe_sign_in_failure, ServiceAccount};
use ou_security_connectors::google_secops::{
    chronicle_api_base_url, extract_error_reason, CHRONICLE_SCOPE,
};
use ou_security_connectors::redaction::{redact_text, scrub};
use serde_json::{json, Map, Value};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use url::form_urlencoded;
use uuid::Uuid;

const GOOGLE_SECOPS_MAX_EVENTS_PER_REQUEST: usize = 100;
const GOOGLE_SECOPS_MAX_BYTES_PER_REQUEST: usize = 900 * 1024;
const GOOGLE_SECOPS_TOKEN_SLACK: Duration = Duration::from_secs(60);
const GOOGLE_SECOPS_DEFAULT_TOKEN_LIFETIME_SECS: f64 = 3600.0;
const SPLUNK_DEFAULT_SOURCE_TYPE: &str = "oneuptime:security";
const SENTINEL_DEFAULT_STREAM_NAME: &str = "Custom-OneUptimeSecurityEvents_CL";
const SENTINEL_API_VERSION: &str = "2023-01-01";
const ELASTIC_DEFAULT_DATA_STREAM: &str = "logs-oneuptime.security-default";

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

/// Checks a destination's settings before anything is sent with them, holding every SIEM to its
/// own rules.
///
/// # Errors
///
/// What is wrong, in the words the form shows.
pub fn validate_settings(settings: &DestinationSettings) -> Result<(), String> {
    validate_siem_rules(settings)
}

/// The SIEM's own rules for a destination's settings, which a save holds them to (each sender's
/// `validateSettings`).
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

/// The errors Elasticsearch gives a document for its data stream, its index or the key, not for
/// what the document holds.
const ELASTIC_STREAM_ERRORS: [&str; 6] = [
    "cluster_block_exception",
    "index_closed_exception",
    "index_not_found_exception",
    "invalid_index_name_exception",
    "security_exception",
    "validation_exception",
];

/// What a person must put right when the data stream takes no document at all.
fn describe_stream_refusal(status: u64, kind: &str, error: &str) -> String {
    let said = if kind == "cluster_block_exception" {
        format!("Elasticsearch lets nothing be written to the data stream (HTTP {status}). Remove the block on its index.")
    } else if matches!(status, 401 | 403) {
        format!("The API key cannot write to the data stream (HTTP {status}). Give it the create_doc privilege on the data stream.")
    } else {
        format!("The data stream takes no documents (HTTP {status}). Check its name, its index and its index template in Elasticsearch.")
    };
    if error.is_empty() {
        said
    } else {
        format!("{said} {error}")
    }
}

/// What Elasticsearch says of each document of a bulk request it took (`readBulkAnswer`): one it
/// already has is stored, one it was too busy for is asked for again, and the rest it refused -
/// for what the document holds, or for the key or the data stream, which the documents after it
/// would be refused for as well.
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
        let result = item.get("create").or_else(|| item.get("index"));
        let status = result
            .and_then(|result| result.get("status")?.as_u64())
            .unwrap_or(0);
        match status {
            200..=299 | 409 => continue,
            429 | 500.. => {
                outcome.retry.insert(position);
                continue;
            }
            _ => {}
        }
        let said = |key: &str| {
            result
                .and_then(|result| result.get("error")?.get(key)?.as_str())
                .unwrap_or("")
        };
        let kind = said("type");
        let error = [kind, said("reason")]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(": ");
        let error = describe_text(&error);
        if matches!(status, 401 | 403 | 404) || ELASTIC_STREAM_ERRORS.contains(&kind) {
            let reason = describe_stream_refusal(status, kind, &error);
            outcome.shut_at = Some((position, reason));
            break;
        }
        let reason = if error.is_empty() {
            format!("Elasticsearch refused a document (HTTP {status}).")
        } else {
            format!("Elasticsearch refused a document (HTTP {status}): {error}")
        };
        outcome.refused.insert(position, reason);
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

/// Whether Azure refused the stream the rows were sent to, whatever they hold.
fn is_unknown_stream(answer: &DestinationAnswer) -> bool {
    answer
        .json()
        .is_some_and(|json| json["error"]["code"] == "InvalidStream")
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
        let answer = &outcome.answer;
        answer.status == 413 || (answer.status == 400 && !is_unknown_stream(answer))
    }

    /// `describeSentinelSendFailure`.
    fn describe_failure(&self, answer: &DestinationAnswer) -> String {
        let said = match answer.status {
            400 if is_unknown_stream(answer) => "The data collection rule has no such stream (HTTP 400). Check the stream name.".to_string(),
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
// Google SecOps
// ---------------------------------------------------------------------------

/// What a person must fix when Google SecOps refuses what this destination sends
/// (`describeGoogleSecOpsSendFailure`).
pub fn describe_google_secops_send_failure(
    status: u16,
    error_reason: &str,
    error_text: &str,
) -> String {
    let detail = if error_text.is_empty() {
        String::new()
    } else {
        format!(" {error_text}")
    };
    if status == 401 {
        return format!(
            "Google SecOps refused the service account's token (HTTP 401). The key may be revoked, or this server's clock may be wrong.{detail}"
        );
    }
    if status == 403 || error_reason == "IAM_PERMISSION_DENIED" {
        return format!(
            "The service account cannot import events into this Google SecOps instance (HTTP {status}). Grant it chronicle.events.import, for example with the Chronicle API Editor role, and check the instance resource name.{detail}"
        );
    }
    if status == 404 {
        return format!(
            "Google SecOps did not find the instance (HTTP 404). Check the region and the instance resource name.{detail}"
        );
    }
    if status == 429 {
        return format!(
            "Google SecOps is rate limiting this service account (HTTP 429). OneUptime tries again on the next run.{detail}"
        );
    }
    format!("Google SecOps did not accept the events (HTTP {status}).{detail}")
}

fn google_token_lifetime_secs(expires_in: Option<&Value>) -> Option<f64> {
    let seconds = match expires_in {
        None | Some(Value::Null) => GOOGLE_SECOPS_DEFAULT_TOKEN_LIFETIME_SECS,
        Some(Value::String(text)) if text.is_empty() => GOOGLE_SECOPS_DEFAULT_TOKEN_LIFETIME_SECS,
        Some(Value::String(text)) => js_string_to_number(text),
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(_) => f64::NAN,
    };
    (seconds.is_finite() && seconds > 0.0).then_some(seconds)
}

struct GoogleSecOps<'a> {
    records: &'a [SecurityEventRecord],
    account: ServiceAccount,
    import_url: String,
    transport: &'a dyn DestinationTransport,
    token: Mutex<Option<(String, Instant)>>,
}

impl<'a> GoogleSecOps<'a> {
    fn new(
        settings: &DestinationSettings,
        transport: &'a dyn DestinationTransport,
        records: &'a [SecurityEventRecord],
    ) -> Result<Self, String> {
        let account = ServiceAccount::read(settings.secret("serviceAccountJson"))
            .map_err(|error| error.message().to_string())?;
        let base_url = chronicle_api_base_url(
            settings.config("region"),
            settings.config("instanceResourceName"),
        );
        Ok(Self {
            records,
            account,
            import_url: format!("{base_url}/events:import"),
            transport,
            token: Mutex::new(None),
        })
    }

    async fn access_token(&self) -> Result<String, String> {
        {
            let guard = self.token.lock().await;
            if let Some((token, until)) = guard.as_ref() {
                if Instant::now() < *until {
                    return Ok(token.clone());
                }
            }
        }
        let asked = Instant::now();
        let assertion = self
            .account
            .sign_assertion(CHRONICLE_SCOPE, None, Utc::now())
            .map_err(|error| error.message().to_string())?;
        let body = form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer")
            .append_pair("assertion", &assertion)
            .finish();
        let secrets = [assertion.as_str(), self.account.private_key.as_str()];
        let answer = self
            .transport
            .post(DestinationRequest {
                url: self.account.token_uri.clone(),
                headers: vec![
                    ("accept", "application/json".to_string()),
                    (
                        "content-type",
                        "application/x-www-form-urlencoded".to_string(),
                    ),
                ],
                body,
            })
            .await
            .map_err(|error| {
                let why = scrub(&redact_text(&error), &secrets);
                format!("Google SecOps token exchange did not complete: {why}")
            })?;
        if !answer.is_ok() {
            let is_google = answer
                .json()
                .and_then(|value| value.get("error").cloned())
                .is_some_and(|error| match error {
                    Value::String(code) => !js_trim(&code).is_empty(),
                    Value::Object(_) => true,
                    _ => false,
                });
            let why = if is_google {
                let said = describe_sign_in_failure(
                    "Google SecOps",
                    &self.account.email,
                    answer.status,
                    &answer.body,
                    &secrets,
                );
                scrub(&redact_text(&said), &secrets)
            } else {
                scrub(&redact_error_body(&answer.body), &secrets)
            };
            return Err(format!(
                "Google token exchange failed (HTTP {}): {why}",
                answer.status
            ));
        }
        let Some(parsed) = answer.json() else {
            return Err("Google token exchange returned a non-JSON body.".to_string());
        };
        let Some(object) = parsed.as_object() else {
            return Err(
                "Google token exchange returned a body that is not a JSON object.".to_string(),
            );
        };
        let token = match object.get("access_token") {
            Some(Value::String(token)) if !token.is_empty() => token.clone(),
            _ => return Err("Google token exchange returned no access_token.".to_string()),
        };
        let expires = google_token_lifetime_secs(object.get("expires_in")).map(|seconds| {
            let lasts = Duration::from_secs_f64(seconds.min(1e9));
            (
                token.clone(),
                asked + lasts.saturating_sub(GOOGLE_SECOPS_TOKEN_SLACK),
            )
        });
        *self.token.lock().await = expires;
        Ok(token)
    }

    async fn post_import(&self, token: &str, body: &str) -> Result<DestinationAnswer, String> {
        self.transport
            .post(DestinationRequest {
                url: self.import_url.clone(),
                headers: vec![
                    ("authorization", format!("Bearer {token}")),
                    ("content-type", "application/json".to_string()),
                    ("accept", "application/json".to_string()),
                ],
                body: body.to_string(),
            })
            .await
            .map_err(|error| scrub(&redact_text(&error), &[token]))
    }

    /// An event as a `GENERIC_EVENT`, which needs no field.
    fn generic(record: &SecurityEventRecord) -> OutgoingEvent {
        OutgoingEvent {
            id: record.id.clone(),
            body: to_udm_event(record, Some(UdmEventType::GenericEvent)),
        }
    }
}

#[async_trait]
impl BatchPoster for GoogleSecOps<'_> {
    fn limits(&self) -> (usize, usize) {
        (
            GOOGLE_SECOPS_MAX_EVENTS_PER_REQUEST,
            GOOGLE_SECOPS_MAX_BYTES_PER_REQUEST,
        )
    }

    async fn post(&self, batch: &[OutgoingEvent]) -> Result<BatchOutcome, String> {
        let events: Vec<Value> = batch
            .iter()
            .map(|event| json!({ "udm": event.body }))
            .collect();
        let body = json!({ "inlineSource": { "events": events } }).to_string();
        let mut token = self.access_token().await?;
        let mut answer = self.post_import(&token, &body).await?;
        if answer.status == 401 {
            *self.token.lock().await = None;
            token = self.access_token().await?;
            answer = self.post_import(&token, &body).await?;
        }
        answer.body = scrub(&answer.body, &[token.as_str()]);
        Ok(BatchOutcome {
            answer,
            ..BatchOutcome::default()
        })
    }

    fn is_splittable(&self, outcome: &BatchOutcome) -> bool {
        matches!(outcome.answer.status, 400 | 413)
    }

    fn plainer(&self, index: usize) -> Option<OutgoingEvent> {
        self.records.get(index).map(Self::generic)
    }

    fn describe_failure(&self, answer: &DestinationAnswer) -> String {
        describe_google_secops_send_failure(
            answer.status,
            &extract_error_reason(&answer.body),
            &redact_error_body(&answer.body),
        )
    }

    fn describe_unreachable(&self, error: &str) -> String {
        format!("Could not reach Google SecOps: {error}")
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
    send_until_refused(transport, settings, records, delays, usize::MAX).await
}

/// As [`send`], until the SIEM has refused `in_a_row` events one after the other.
pub(super) async fn send_until_refused(
    transport: &dyn DestinationTransport,
    settings: &DestinationSettings,
    records: &[SecurityEventRecord],
    delays: &[Duration],
    in_a_row: usize,
) -> Result<SendResult, String> {
    validate_settings(settings)?;
    if records.is_empty() {
        return Ok(SendResult::default());
    }
    Ok(match settings.siem {
        Siem::GoogleSecOps => {
            let google = GoogleSecOps::new(settings, transport, records)?;
            let events = events_of(records, |record| to_udm_event(record, None));
            send_in_batches(&google, &events, delays, in_a_row).await
        }
        Siem::Splunk => {
            let splunk = Splunk {
                settings,
                transport,
            };
            send_in_batches(&splunk, &splunk.events(records), delays, in_a_row).await
        }
        Siem::ElasticSecurity => {
            let elastic = Elastic {
                settings,
                transport,
            };
            let events = events_of(records, to_ecs_document);
            send_in_batches(&elastic, &events, delays, in_a_row).await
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
            let events = events_of(records, to_sentinel_record);
            send_in_batches(&sentinel, &events, delays, in_a_row).await
        }
    })
}

/// The records as `body` writes them.
fn events_of(
    records: &[SecurityEventRecord],
    body: impl Fn(&SecurityEventRecord) -> Value,
) -> Vec<OutgoingEvent> {
    records
        .iter()
        .map(|record| OutgoingEvent {
            id: record.id.clone(),
            body: body(record),
        })
        .collect()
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
    if settings.siem == Siem::GoogleSecOps {
        validate_settings(settings)?;
        let google = GoogleSecOps::new(settings, transport, &[])?;
        let answer = google.post(&[GoogleSecOps::generic(&record)]).await?.answer;
        return if answer.is_ok() {
            Ok(())
        } else {
            Err(google.describe_failure(&answer))
        };
    }
    let result = send(transport, settings, std::slice::from_ref(&record), &[]).await?;
    if !result.failure.is_empty() {
        return Err(result.failure);
    }
    match result.refused.into_iter().next() {
        Some(refusal) => Err(refusal.reason),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::send::Refusal;
    use super::*;
    use aws_lc_rs::encoding::{AsDer as _, Pkcs8V1Der};
    use aws_lc_rs::rsa::KeySize;
    use aws_lc_rs::signature::RsaKeyPair;
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;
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

    fn refusal(index: usize, reason: &str) -> Refusal {
        Refusal {
            index,
            reason: reason.to_string(),
        }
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
            result,
            Ok(SendResult {
                processed: 3,
                sent: 2,
                refused: vec![refusal(
                    1,
                    "Splunk did not accept the events (HTTP 400, Invalid data format)."
                )],
                failure: String::new(),
            })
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
            result,
            Ok(SendResult {
                processed: 3,
                sent: 2,
                refused: vec![refusal(
                    2,
                    "Elasticsearch refused a document (HTTP 400): mapper_parsing_exception: failed to parse"
                )],
                failure: String::new(),
            })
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
            .refused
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

    /// Elasticsearch's answer to a bulk request, each of whose documents came to `status`.
    fn bulk_answer(request: &DestinationRequest, status: u16, kind: &str) -> DestinationAnswer {
        let error = json!({ "type": kind, "reason": "said why" });
        let document = json!({ "create": { "status": status, "error": error } });
        let documents = request.body.lines().count() / 2;
        DestinationAnswer {
            status: 200,
            body: json!({ "errors": true, "items": vec![document; documents] }).to_string(),
        }
    }

    /// Gives a token to whoever signs in, and answers everything else with `answer`.
    fn gives_a_token(
        request: &DestinationRequest,
        answer: DestinationAnswer,
    ) -> Result<DestinationAnswer, String> {
        Ok(if request.url.contains("token") {
            DestinationAnswer {
                status: 200,
                body: json!({ "access_token": "token", "expires_in": 3600 }).to_string(),
            }
        } else {
            answer
        })
    }

    #[tokio::test]
    async fn a_siem_that_refuses_every_event_for_itself_is_sent_a_few_and_each_is_named() {
        let google = google_secops(&google_service_account_json());
        for (settings, said) in [
            (splunk(), "Splunk did not accept the events (HTTP 400"),
            (
                elastic(),
                "Elasticsearch refused a document (HTTP 400): mapper_parsing_exception",
            ),
            (
                sentinel(),
                "Microsoft Sentinel did not accept the records (HTTP 400)",
            ),
            (google, "Google SecOps did not accept the events (HTTP 400)"),
        ] {
            let siem = secops_transport(|request, _| {
                if request.url.ends_with("/_bulk") {
                    return Ok(bulk_answer(request, 400, "mapper_parsing_exception"));
                }
                let answer = DestinationAnswer {
                    status: 400,
                    body: json!({ "code": 6 }).to_string(),
                };
                gives_a_token(request, answer)
            });
            let sent = send_until_refused(&siem, &settings, &records(8), &[], 3).await;
            let sent = sent.unwrap_or_default();
            assert_eq!((sent.sent, sent.taken_through()), (0, 0), "{sent:?}");
            // Elasticsearch answers for each event of a request.
            let answered = match settings.siem {
                Siem::ElasticSecurity => 8,
                _ => 3,
            };
            assert_eq!((sent.processed, sent.refused.len()), (answered, answered));
            assert!(sent.failure.is_empty(), "{sent:?}");
            for refusal in &sent.refused {
                assert!(refusal.reason.starts_with(said), "{}", refusal.reason);
            }
        }
    }

    #[tokio::test]
    async fn an_event_refused_among_others_is_named_and_the_others_are_taken() {
        let google = google_secops(&google_service_account_json());
        for (settings, said) in [
            (splunk(), "Splunk did not accept the events (HTTP 400"),
            (
                sentinel(),
                "Microsoft Sentinel did not accept the records (HTTP 400)",
            ),
            (google, "Google SecOps did not accept the events (HTTP 400)"),
        ] {
            let siem = secops_transport(|request, _| {
                let is_refused = request.body.contains("event 2");
                let answer = DestinationAnswer {
                    status: if is_refused { 400 } else { 200 },
                    body: json!({ "code": 6 }).to_string(),
                };
                gives_a_token(request, answer)
            });
            let sent = send(&siem, &settings, &records(5), &[]).await;
            let sent = sent.unwrap_or_default();
            assert_eq!((sent.processed, sent.sent), (5, 4), "{sent:?}");
            assert!(sent.failure.is_empty(), "{sent:?}");
            let refused: Vec<usize> = sent.refused.iter().map(|refusal| refusal.index).collect();
            assert_eq!(refused, [2]);
            assert!(sent.refused[0].reason.starts_with(said), "{sent:?}");
        }
    }

    /// Nothing about an event would change these answers, so none counts as refused.
    #[tokio::test]
    async fn a_refusal_for_the_key_or_the_place_stops_the_send_with_every_event_kept() {
        let google = google_secops(&google_service_account_json());
        let without_the_right = "The API key cannot write to the data stream (HTTP 403). Give it the create_doc privilege on the data stream. security_exception: said why";
        for (settings, status, said, words) in [
            (
                splunk(),
                400,
                json!({ "text": "Incorrect index", "code": 7, "invalid-event-number": 1 }),
                "Splunk refused the index \"security\" for this HEC token (HTTP 400, Incorrect index).",
            ),
            (elastic(), 403, json!("security_exception"), without_the_right),
            (
                elastic(),
                403,
                json!("cluster_block_exception"),
                "Elasticsearch lets nothing be written to the data stream (HTTP 403).",
            ),
            (
                elastic(),
                404,
                json!("index_not_found_exception"),
                "The data stream takes no documents (HTTP 404).",
            ),
            (
                elastic(),
                400,
                json!("validation_exception"),
                "The data stream takes no documents (HTTP 400).",
            ),
            (
                sentinel(),
                403,
                json!({}),
                "The app registration cannot send to this data collection rule (HTTP 403).",
            ),
            (
                sentinel(),
                400,
                json!({ "error": { "code": "InvalidStream" } }),
                "The data collection rule has no such stream (HTTP 400).",
            ),
            (
                google,
                403,
                json!({}),
                "The service account cannot import events into this Google SecOps instance (HTTP 403).",
            ),
        ] {
            let siem = secops_transport(|request, _| {
                if let Some(kind) = said.as_str() {
                    return Ok(bulk_answer(request, status, kind));
                }
                let answer = DestinationAnswer {
                    status,
                    body: said.to_string(),
                };
                gives_a_token(request, answer)
            });
            let sent = send(&siem, &settings, &records(8), &[]).await;
            let sent = sent.unwrap_or_default();
            assert_eq!((sent.processed, sent.sent), (0, 0), "{sent:?}");
            assert!(sent.refused.is_empty(), "{sent:?}");
            assert!(sent.failure.starts_with(words), "{}", sent.failure);
        }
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
                settings(
                    Siem::GoogleSecOps,
                    json!({ "region": "mars", "instanceResourceName": "projects/p/locations/mars/instances/i" }),
                    json!({ "serviceAccountJson": "{}" }),
                ),
                "Region must be a Google SecOps regional prefix",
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

    fn google_service_account_json() -> String {
        let pair = RsaKeyPair::generate(KeySize::Rsa2048);
        let pem = pair
            .ok()
            .and_then(|p| {
                p.as_der().ok().map(|der: Pkcs8V1Der<'_>| {
                    format!(
                        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
                        STANDARD.encode(der.as_ref())
                    )
                })
            })
            .unwrap_or_default();
        json!({
            "type": "service_account",
            "client_email": "exporter@example.iam.gserviceaccount.com",
            "private_key": pem,
            "token_uri": "https://oauth2.googleapis.com/token",
        })
        .to_string()
    }

    fn google_secops(key: &str) -> DestinationSettings {
        settings(
            Siem::GoogleSecOps,
            json!({
                "region": "us",
                "instanceResourceName": "projects/acme/locations/us/instances/inst-1",
            }),
            json!({ "serviceAccountJson": key }),
        )
    }

    struct DynamicSecOps<F> {
        handler: F,
        asked: SyncMutex<Vec<DestinationRequest>>,
    }

    impl<F> std::fmt::Debug for DynamicSecOps<F> {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("DynamicSecOps").finish_non_exhaustive()
        }
    }

    #[async_trait]
    impl<F> DestinationTransport for DynamicSecOps<F>
    where
        F: Fn(&DestinationRequest, usize) -> Result<DestinationAnswer, String> + Send + Sync,
    {
        async fn post(&self, request: DestinationRequest) -> Result<DestinationAnswer, String> {
            let index = {
                let mut asked = self.asked.lock();
                let idx = asked.len();
                asked.push(request.clone());
                idx
            };
            (self.handler)(&request, index)
        }
    }

    fn secops_transport<F>(handler: F) -> DynamicSecOps<F>
    where
        F: Fn(&DestinationRequest, usize) -> Result<DestinationAnswer, String> + Send + Sync,
    {
        DynamicSecOps {
            handler,
            asked: SyncMutex::new(Vec::new()),
        }
    }

    fn google_error_body(status: u16, message: &str, reason: Option<&str>) -> String {
        let details = reason
            .map(|r| {
                vec![json!({ "@type": "type.googleapis.com/google.rpc.ErrorInfo", "reason": r })]
            })
            .unwrap_or_default();
        json!({
            "error": {
                "code": status,
                "message": message,
                "details": details,
            }
        })
        .to_string()
    }

    #[tokio::test]
    async fn google_secops_exchanges_token_batches_by_100_and_reuses_token() {
        let key = google_service_account_json();
        let token_calls = SyncMutex::new(0usize);
        let import_sizes = SyncMutex::new(Vec::<usize>::new());
        let transport = secops_transport(|req, _| {
            if req.url == "https://oauth2.googleapis.com/token" {
                let mut count = token_calls.lock();
                *count += 1;
                assert!(req
                    .body
                    .contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer"));
                return Ok(DestinationAnswer {
                    status: 200,
                    body:
                        json!({ "access_token": format!("token-{}", *count), "expires_in": 3600 })
                            .to_string(),
                });
            }
            assert_eq!(
                req.url,
                "https://us-chronicle.googleapis.com/v1alpha/projects/acme/locations/us/instances/inst-1/events:import"
            );
            assert_eq!(header(req, "authorization"), "Bearer token-1");
            let parsed: Value = serde_json::from_str(&req.body).unwrap_or_default();
            let len = parsed["inlineSource"]["events"]
                .as_array()
                .map_or(0, Vec::len);
            import_sizes.lock().push(len);
            Ok(DestinationAnswer {
                status: 200,
                body: "{}".to_string(),
            })
        });
        let result = send(&transport, &google_secops(&key), &records(250), &[]).await;
        assert_eq!(
            result,
            Ok(SendResult {
                processed: 250,
                sent: 250,
                refused: Vec::new(),
                failure: String::new(),
            })
        );
        assert_eq!(*token_calls.lock(), 1);
        assert_eq!(*import_sizes.lock(), vec![100, 100, 50]);
    }

    #[tokio::test]
    async fn google_secops_refreshes_expired_token_on_401_and_splits_with_generic_fallback() {
        let key = google_service_account_json();
        let token_calls = SyncMutex::new(0usize);
        let import_calls = SyncMutex::new(0usize);
        let transport = secops_transport(|req, _| {
            if req.url == "https://oauth2.googleapis.com/token" {
                let mut count = token_calls.lock();
                *count += 1;
                return Ok(DestinationAnswer {
                    status: 200,
                    body: json!({ "access_token": format!("tok-{}", *count), "expires_in": 3600 })
                        .to_string(),
                });
            }
            let mut imports = import_calls.lock();
            *imports += 1;
            if *imports == 1 {
                return Ok(DestinationAnswer {
                    status: 401,
                    body: String::new(),
                });
            }
            let parsed: Value = serde_json::from_str(&req.body).unwrap_or_default();
            let events = parsed["inlineSource"]["events"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            // Reject USER_LOGIN events so the sender splits and falls back to GENERIC_EVENT.
            let has_login = events
                .iter()
                .any(|e| e["udm"]["metadata"]["eventType"] == json!("USER_LOGIN"));
            // Permanently reject "bad-1" even as GENERIC_EVENT.
            let has_bad = events
                .iter()
                .any(|e| e["udm"]["metadata"]["productLogId"] == json!("bad-1"));
            if has_login || has_bad {
                return Ok(DestinationAnswer {
                    status: 400,
                    body: google_error_body(400, "Invalid UDM event", None),
                });
            }
            Ok(DestinationAnswer {
                status: 200,
                body: "{}".to_string(),
            })
        });
        let login = SecurityEventRecord {
            id: "e-login".to_string(),
            event_uid: "login-1".to_string(),
            class_uid: 3002,
            principal_user: "admin".to_string(),
            principal_ip: "203.0.113.7".to_string(),
            ..SecurityEventRecord::default()
        };
        let bad = SecurityEventRecord {
            id: "e-bad".to_string(),
            event_uid: "bad-1".to_string(),
            ..SecurityEventRecord::default()
        };
        let good = SecurityEventRecord {
            id: "e-good".to_string(),
            event_uid: "good-1".to_string(),
            ..SecurityEventRecord::default()
        };
        let result = send(&transport, &google_secops(&key), &[login, bad, good], &[]).await;
        let result = result.unwrap_or_default();
        assert_eq!((result.processed, result.sent), (3, 2));
        assert!(result.failure.is_empty());
        assert_eq!(result.refused.len(), 1);
        assert_eq!(result.refused[0].index, 1);
        assert!(result.refused[0].reason.contains("HTTP 400"));
        assert_eq!(*token_calls.lock(), 2);
    }

    #[tokio::test]
    async fn google_secops_stops_immediately_on_403_and_retries_503_and_tests_connection() {
        let key = google_service_account_json();
        let import_calls = SyncMutex::new(0usize);
        let denied = secops_transport(|req, _| {
            if req.url == "https://oauth2.googleapis.com/token" {
                return Ok(DestinationAnswer {
                    status: 200,
                    body: json!({ "access_token": "tok-1", "expires_in": 3600 }).to_string(),
                });
            }
            *import_calls.lock() += 1;
            Ok(DestinationAnswer {
                status: 403,
                body: google_error_body(403, "Permission denied", Some("IAM_PERMISSION_DENIED")),
            })
        });
        let res = send(&denied, &google_secops(&key), &records(3), &[]).await;
        let res = res.unwrap_or_default();
        assert_eq!(res.processed, 0);
        assert!(
            res.failure.contains("chronicle.events.import"),
            "{}",
            res.failure
        );
        assert_eq!(*import_calls.lock(), 1);

        // Retryable 503 recovers on attempt 3.
        let attempts = SyncMutex::new(0usize);
        let flaky = secops_transport(|req, _| {
            if req.url == "https://oauth2.googleapis.com/token" {
                return Ok(DestinationAnswer {
                    status: 200,
                    body: json!({ "access_token": "tok-1", "expires_in": 3600 }).to_string(),
                });
            }
            let mut n = attempts.lock();
            *n += 1;
            Ok(DestinationAnswer {
                status: if *n < 3 { 503 } else { 200 },
                body: "{}".to_string(),
            })
        });
        let res = send(&flaky, &google_secops(&key), &records(2), &[]).await;
        assert_eq!(res.map(|r| (r.sent, r.failure)), Ok((2, String::new())));
        assert_eq!(*attempts.lock(), 3);

        // Test event sends one GENERIC_EVENT and succeeds.
        let ok_test = secops_transport(|req, _| {
            if req.url == "https://oauth2.googleapis.com/token" {
                return Ok(DestinationAnswer {
                    status: 200,
                    body: json!({ "access_token": "tok-test", "expires_in": 3600 }).to_string(),
                });
            }
            let parsed: Value = serde_json::from_str(&req.body).unwrap_or_default();
            assert_eq!(
                parsed["inlineSource"]["events"][0]["udm"]["metadata"]["eventType"],
                json!("GENERIC_EVENT")
            );
            assert!(parsed["inlineSource"]["events"][0]["udm"]["metadata"]["description"]
                .as_str()
                .unwrap_or_default()
                .contains("Acme connection test: this destination can send security events to Google SecOps."));
            Ok(DestinationAnswer {
                status: 200,
                body: "{}".to_string(),
            })
        });
        assert_eq!(
            send_test_event(&ok_test, &google_secops(&key), "Acme").await,
            Ok(())
        );
        assert!(send_test_event(&denied, &google_secops(&key), "Acme")
            .await
            .is_err_and(|e| e.contains("chronicle.events.import")));
    }
}
