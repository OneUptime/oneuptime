//! Azure Communication Services (Node `Providers/AzureAcs/*`).
//!
//! Placing a call only makes the phone ring. When it is answered Azure says so, and has to be
//! asked to speak, to listen for a key and to hang up. What the call is to say is kept until then
//! where every server of the installation finds it.

use std::sync::LazyLock;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::Utc;
use http::{header, HeaderMap, HeaderName, HeaderValue};
use ou_cache::{CacheBackend, LocalCacheBackend};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use url::{Position, Url};
use uuid::Uuid;

use super::asker::{credential, header_value, json_headers, Asker, Purpose};
use super::{ask, filled, missing, object, refused, Message, Request};
use crate::voice_sms::provider_words::{provider_name, scrubbed_provider_text, AZURE_DOMAINS};
use crate::voice_sms::{
    build_azure_acs_recognize_payload, hmac_sha256, path_segment, AlternativeCallGather,
    AlternativeProviderConfig, TelephonyError,
};

const SMS_PATH: &str = "/sms?api-version=2021-03-07";
const CALLS_PATH: &str = "/calling/callConnections";
const CALLS_VERSION: &str = "api-version=2024-04-15";

/// Where a call is kept while it rings (Node `ACS_CALL_STATE_NAMESPACE`).
const CALL_NAMESPACE: &str = "azure-acs-call-state";
const CALL_KEPT_FOR: Duration = Duration::from_secs(900);
/// The calls this process placed, for an installation without a cache its servers share.
static PLACED_HERE: LazyLock<LocalCacheBackend> = LazyLock::new(|| LocalCacheBackend::new(10_000));

pub(super) fn sms(message: &Message<'_>) -> Result<Request, TelephonyError> {
    let Some(sender) = message.sms_sender() else {
        return Err(missing(
            "Azure Communication Services: From Phone Number is required for SMS.",
        ));
    };
    let body = json!({
        "from": sender,
        "smsRecipients": [{
            "to": message.to,
            // Azure sends one of these once, however often it is asked to.
            "repeatabilityRequestId": Uuid::new_v4().to_string(),
            "repeatabilityFirstSent": http_date(),
        }],
        "message": message.text,
        "smsSendOptions": object([
            ("enableDeliveryReport", Some(json!(true))),
            ("tag", message.config.call_id.as_deref().map(Into::into)),
        ]),
    });
    signed(message.config, SMS_PATH, Some(body))
}

/// Why no SMS was sent, which Azure says in an answer of 202 (Node `AzureAcsSmsProvider.ts`).
pub(super) fn not_sent(answered: &Value, config: &AlternativeProviderConfig) -> Option<String> {
    let first = answered.pointer("/value/0")?;
    if first.get("successful") != Some(&Value::Bool(false)) {
        return None;
    }
    let said = first.get("errorMessage").and_then(Value::as_str);
    let why = filled(said).map_or_else(
        || {
            let status = first.get("httpStatusCode").and_then(Value::as_u64);
            format!("HTTP {}", status.unwrap_or(400))
        },
        str::to_owned,
    );
    Some(format!(
        "Azure Communication Services did not send the SMS ({}). Check the provider's From Number and the number the SMS was sent to.",
        scrubbed_provider_text(&why, &config.secrets())
    ))
}

/// The request that places a call. What it is to say is kept in `shared`.
pub(super) async fn call(
    message: &Message<'_>,
    shared: Option<&dyn CacheBackend>,
) -> Result<Request, TelephonyError> {
    let config = message.config;
    let Some(sender) = message.setting("fromNumber") else {
        return Err(missing(
            "Azure Communication Services: From Phone Number is required for voice calls.",
        ));
    };
    let (Some(events_url), Some(log)) = (message.callback_url(), config.call_id.as_deref()) else {
        return Err(missing(
            "Azure Communication Services: Public Host URL is required for Call Automation event callbacks.",
        ));
    };
    let reads_out = message.setting("cognitiveServicesEndpoint");
    let body = object([
        (
            "targets",
            Some(json!([{ "kind": "phoneNumber", "phoneNumber": { "value": message.to } }])),
        ),
        ("sourceCallerIdNumber", Some(json!({ "value": sender }))),
        ("callbackUri", Some(json!(events_url))),
        // The service that turns text into speech.
        (
            "callIntelligenceOptions",
            reads_out.map(|url| json!({ "cognitiveServicesEndpoint": url.trim_end_matches('/') })),
        ),
    ]);
    let mut request = signed(config, &format!("{CALLS_PATH}?{CALLS_VERSION}"), Some(body))?;
    // Azure places a call it is asked for twice once, when both times name it so.
    for (name, value) in [
        ("repeatability-request-id", Uuid::new_v4().to_string()),
        ("repeatability-first-sent", http_date()),
    ] {
        let value = header_value(message.name(), &value)?;
        request.headers.insert(HeaderName::from_static(name), value);
    }
    let keypad = message.keypad.as_ref();
    let placed = PlacedCall {
        call_log_id: log.to_owned(),
        endpoint: endpoint_of(config).unwrap_or_default(),
        target_phone: message.to.to_owned(),
        spoken_text: message.words(),
        voice_name: message
            .voice()
            .unwrap_or_else(|| voice_for(message.language()).to_owned()),
        gather_num_digits: keypad.map(|keypad| keypad.num_digits),
        gather_timeout_seconds: keypad.map(AlternativeCallGather::wait_seconds),
        gather_response_url: keypad.and_then(|keypad| keypad.action_url.clone()),
    };
    placed.keep(shared).await;
    Ok(request)
}

/// What a call that rings is to say when it is answered, as Node's servers keep it too.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlacedCall {
    call_log_id: String,
    endpoint: String,
    target_phone: String,
    spoken_text: String,
    voice_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gather_num_digits: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gather_timeout_seconds: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gather_response_url: Option<String>,
}

impl PlacedCall {
    async fn keep(&self, shared: Option<&dyn CacheBackend>) {
        let key = format!("{CALL_NAMESPACE}-{}", self.call_log_id);
        let written = json!(self).to_string();
        let kept = match shared {
            Some(shared) => shared.set(&key, written.clone(), CALL_KEPT_FOR).await,
            None => Ok(()),
        };
        if let Err(error) = kept.and(PLACED_HERE.set(&key, written, CALL_KEPT_FOR).await) {
            tracing::warn!(%error, call_log_id = self.call_log_id, "What a call is to say could not be kept: if another server hears that it was answered, it says nothing");
        }
    }

    /// The call of the log `call_log_id`, while it is known.
    pub(crate) async fn of_log(
        call_log_id: &str,
        shared: Option<&dyn CacheBackend>,
    ) -> Option<Self> {
        let key = format!("{CALL_NAMESPACE}-{call_log_id}");
        let anywhere = match shared {
            Some(shared) => shared.get(&key).await.unwrap_or_else(|error| {
                tracing::warn!(%error, call_log_id, "What a call is to say could not be read");
                None
            }),
            None => None,
        };
        let written = match anywhere {
            Some(written) => written,
            None => PLACED_HERE.get(&key).await.ok().flatten()?,
        };
        serde_json::from_str(&written).ok()
    }

    /// Whether the call was placed on these settings (Node `findAzureAcsAccessKey`).
    pub(crate) fn is_of(&self, config: &AlternativeProviderConfig) -> bool {
        endpoint_of(config).is_some_and(|endpoint| endpoint.eq_ignore_ascii_case(&self.endpoint))
    }

    /// Has Azure read the call's words to the person who answered, and listen for a key when it
    /// asks for one. The call is `connection` to Azure.
    pub(crate) async fn speak(
        &self,
        asker: &Asker,
        config: &AlternativeProviderConfig,
        connection: &str,
    ) -> Result<(), TelephonyError> {
        let (action, body) = match self.gather_num_digits.filter(|digits| *digits > 0) {
            Some(num_digits) => {
                let keypad = AlternativeCallGather {
                    num_digits,
                    timeout_seconds: self.gather_timeout_seconds.unwrap_or_default(),
                    action_url: None,
                    intro_message: None,
                    no_input_message: None,
                };
                let body = build_azure_acs_recognize_payload(
                    &self.target_phone,
                    &self.spoken_text,
                    &self.voice_name,
                    &keypad,
                );
                ("recognize", body)
            }
            None => {
                let words = json!({ "text": self.spoken_text, "voiceName": self.voice_name });
                let person =
                    json!({ "kind": "phoneNumber", "phoneNumber": { "value": self.target_phone } });
                let body = json!({
                    "playSources": [{ "kind": "text", "text": words }],
                    "playTo": [person],
                });
                ("play", body)
            }
        };
        of_connection(asker, config, connection, action, Some(body)).await
    }
}

/// Ends the call that is `connection` to Azure, for everybody on it.
pub(crate) async fn hang_up(
    asker: &Asker,
    config: &AlternativeProviderConfig,
    connection: &str,
) -> Result<(), TelephonyError> {
    // Node asked for it with DELETE, which Azure has for leaving a call and not for ending it.
    of_connection(asker, config, connection, "terminate", None).await
}

async fn of_connection(
    asker: &Asker,
    config: &AlternativeProviderConfig,
    connection: &str,
    action: &str,
    body: Option<Value>,
) -> Result<(), TelephonyError> {
    let path = format!(
        "{CALLS_PATH}/{}:{action}?{CALLS_VERSION}",
        path_segment(connection)
    );
    let request = signed(config, &path, body)?;
    let answer = ask(asker, config, true, Purpose::Call, request).await?;
    if answer.status.is_success() {
        Ok(())
    } else {
        Err(refused(config, true, &answer))
    }
}

/// The address of the settings' resource, when it is one of Azure's.
fn endpoint_of(config: &AlternativeProviderConfig) -> Option<String> {
    let endpoint = config.saved.setting("endpoint")?;
    let endpoint = endpoint.trim_end_matches('/');
    let url = Url::parse(endpoint).ok()?;
    let host = url.host_str()?;
    let is_azure = AZURE_DOMAINS.iter().any(|domain| {
        host.strip_suffix(domain)
            .and_then(|before| before.strip_suffix('.'))
            .is_some_and(|resource| !resource.is_empty())
    });
    (url.scheme() == "https" && is_azure).then(|| endpoint.to_owned())
}

fn http_date() -> String {
    Utc::now().format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

/// A request signed with the settings' access key, which is not sent itself
/// (Node `signAzureAcsRequest`).
fn signed(
    config: &AlternativeProviderConfig,
    path_and_query: &str,
    body: Option<Value>,
) -> Result<Request, TelephonyError> {
    let Some(endpoint) = endpoint_of(config) else {
        return Err(missing(
            "Azure Communication Services: Endpoint must be a valid https://*.communication.azure.com (or Azure Government *.communication.azure.us) URL.",
        ));
    };
    let Some(access_key) = config.saved.secret("accessKey") else {
        return Err(missing(
            "Azure Communication Services: Access Key is required.",
        ));
    };
    let key = STANDARD.decode(&access_key).map_err(|_| {
        missing("Azure Communication Services: Access Key must be base64 text, as Azure shows it.")
    })?;
    let name = provider_name(config.kind, true);
    let body = body.map(|body| body.to_string());
    let mut headers = match &body {
        Some(_) => json_headers(name, None)?,
        None => {
            HeaderMap::from_iter([(header::ACCEPT, HeaderValue::from_static("application/json"))])
        }
    };
    let request = Request::to(
        &format!("{endpoint}{path_and_query}"),
        HeaderMap::new(),
        body,
    )?;
    let date = http_date();
    let hash = STANDARD.encode(Sha256::digest(request.body.as_deref().unwrap_or_default()));
    let to_sign = format!(
        "POST\n{}\n{date};{};{hash}",
        &request.url[Position::BeforePath..Position::AfterQuery],
        &request.url[Position::BeforeHost..Position::AfterPort]
    );
    let signature = STANDARD.encode(hmac_sha256(&key, to_sign.as_bytes()));
    let authorization = format!(
        "HMAC-SHA256 SignedHeaders=x-ms-date;host;x-ms-content-sha256&Signature={signature}"
    );
    headers.insert(header::AUTHORIZATION, credential(name, &authorization)?);
    headers.insert(
        HeaderName::from_static("x-ms-date"),
        header_value(name, &date)?,
    );
    headers.insert(
        HeaderName::from_static("x-ms-content-sha256"),
        header_value(name, &hash)?,
    );
    Ok(Request { headers, ..request })
}

/// The voice that speaks a language (Node `LANGUAGE_TO_AZURE_NEURAL_VOICE`).
fn voice_for(language: &str) -> &'static str {
    let language = language.trim().to_lowercase();
    match language.split(['-', '_']).next().unwrap_or_default() {
        "de" => "de-DE-KatjaNeural",
        "fr" => "fr-FR-DeniseNeural",
        "es" => "es-ES-ElviraNeural",
        "pt" => "pt-BR-FranciscaNeural",
        "it" => "it-IT-ElsaNeural",
        "nl" => "nl-NL-ColetteNeural",
        "ja" => "ja-JP-NanamiNeural",
        "zh" => "zh-CN-XiaoxiaoNeural",
        "ko" => "ko-KR-SunHiNeural",
        "hi" => "hi-IN-SwaraNeural",
        "pl" => "pl-PL-ZofiaNeural",
        "ru" => "ru-RU-SvetlanaNeural",
        "sv" => "sv-SE-SofieNeural",
        "da" => "da-DK-ChristelNeural",
        "nb" | "no" => "nb-NO-PernilleNeural",
        "tr" => "tr-TR-EmelNeural",
        "ar" => "ar-SA-ZariyahNeural",
        _ => "en-US-JennyNeural",
    }
}
