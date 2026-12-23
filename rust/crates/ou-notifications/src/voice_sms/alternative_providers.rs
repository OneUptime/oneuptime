//! Alternative telephony provider dispatcher (all 10 alternative providers) and webhook signing/verification.

pub use super::alternative_signing::{
    build_azure_acs_recognize_payload, build_plivo_voice_xml, build_plivo_voice_xml_with_steps,
    build_polly_ssml, build_sinch_ace_dtmf_svaml, build_telnyx_texml,
    build_telnyx_texml_with_gather, resolve_polly_voice_id, sign_sinch_voice_request,
    sign_sip_voice_gateway_payload, sign_vonage_jwt, strip_leading_plus,
    verify_sip_voice_gateway_signature,
};
use super::gateway_client::fit_gateway_message;
use super::twilio_client::ca_bundle_contents;
use super::*;
use crate::email::{sign_aws_sigv4, EmailError};
use crate::smpp_snpp::{
    send_smpp_sms, send_snpp_page, SmppSendRequest, SmppSettings, SnppSendRequest, SnppSettings,
    DEFAULT_SNPP_PORT, DEFAULT_SNPP_TIMEOUT,
};
use base64::engine::general_purpose::STANDARD;
use chrono::{SecondsFormat, Utc};
use http::HeaderName;
use ou_http_kit::{trusting_only, trusting_process_roots, PinnedDnsResolver, SsrfPolicy};
use ou_markdown::{fit_text_to_length, MAX_SMS_LENGTH, TRUNCATED_TEXT_NOTE_PLAIN};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use reqwest::{redirect, Client, RequestBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::Sha256;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use subtle::ConstantTimeEq;
use url::{Host, Position, Url};
use uuid::Uuid;

// ============================================================================
// 5. Alternative Telephony Provider Dispatcher (All 10 Alternative Providers)
// ============================================================================

/// Supported SMS / Outbound Voice telephony providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TelephonyProviderKind {
    /// Native Twilio integration.
    Twilio,
    /// Self-hosted Call & SMS Gateway (`version: 1`).
    Gateway,
    /// Custom HTTP Template webhook provider.
    HttpTemplate,
    /// AWS End User Messaging SMS / Voice v2 (`pinpoint-sms-voice-v2`).
    AwsEndUserMessaging,
    /// Amazon SNS SMS (`sns`).
    AmazonSns,
    /// Telnyx Messaging / TeXML Call Control v2.
    Telnyx,
    /// Vonage SMS / Voice API (RS256 Application JWT for Voice).
    Vonage,
    /// Plivo SMS / Voice API.
    Plivo,
    /// Azure Communication Services (ACS).
    AzureAcs,
    /// Sinch SMS / Voice API (Application HMAC-SHA256 for Voice).
    Sinch,
    /// SIP Voice Gateway HTTP bridge (`X-OneUptime-Signature: sha256=...`).
    SipVoiceGateway,
    /// Direct SMPP v3.4 SMSC transport over TCP/TLS.
    Smpp,
    /// Direct RFC 1861 SNPP paging transport over TCP/TLS.
    Snpp,
}

impl TelephonyProviderKind {
    /// What a message through it is handed to, as `notification.send.count` names it
    /// (`getCallAndSmsProvider`).
    pub fn delivery_provider(self) -> ou_delivery_ledger::DeliveryProvider {
        use ou_delivery_ledger::DeliveryProvider;
        match self {
            Self::Twilio => DeliveryProvider::Twilio,
            Self::Gateway => DeliveryProvider::SmsAndCallGateway,
            Self::HttpTemplate => DeliveryProvider::HttpTemplate,
            Self::AwsEndUserMessaging => DeliveryProvider::AwsEndUserMessaging,
            Self::AmazonSns => DeliveryProvider::AmazonSns,
            Self::Telnyx => DeliveryProvider::Telnyx,
            Self::Vonage => DeliveryProvider::Vonage,
            Self::Plivo => DeliveryProvider::Plivo,
            Self::AzureAcs => DeliveryProvider::AzureCommunicationServices,
            Self::Sinch => DeliveryProvider::Sinch,
            Self::SipVoiceGateway => DeliveryProvider::SipVoiceGateway,
            Self::Smpp => DeliveryProvider::Smpp,
            Self::Snpp => DeliveryProvider::Snpp,
        }
    }
}

/// Structured DTMF keypad prompt configuration carried on an outbound call
/// across alternative voice providers (`A4-T3-16`: Plivo `<GetInput>`, Telnyx
/// `<Gather>`, Vonage NCCO `input`, Sinch `customCallout`/`pie`, Azure ACS
/// `:recognize`, SIP Voice Gateway `dtmf`/`actions`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlternativeCallGather {
    /// Expected number of DTMF digits (`1`).
    pub num_digits: u32,
    /// Seconds to wait before timing out (defaults to 5 when 0).
    pub timeout_seconds: u32,
    /// Optional webhook/callback URL invoked when digits are entered.
    #[serde(default)]
    pub action_url: Option<String>,
    /// Optional intro prompt spoken while listening for DTMF digits.
    #[serde(default)]
    pub intro_message: Option<String>,
    /// Optional fallback message spoken if no digits are pressed.
    #[serde(default)]
    pub no_input_message: Option<String>,
}

/// Configuration for dispatching through any alternative telephony provider.
#[derive(Clone)]
pub struct AlternativeProviderConfig {
    /// Selected provider kind.
    pub kind: TelephonyProviderKind,
    /// Provider API base URL (e.g. `https://api.telnyx.com`, `smpp://host:2775`, `snpp://host:444`).
    pub base_url: String,
    /// Primary credential (API key / Account ID / Application ID / Access Key ID / System ID / Gateway secret).
    pub api_key: String,
    /// Optional secondary credential (Auth token / RSA Private Key PEM / Secret Access Key / API Secret / Application Secret).
    pub api_secret: Option<String>,
    /// Sender number or identifier (`from`).
    pub from: String,
    /// Optional region (AWS), service plan ID (Sinch SMS), or TeXML Application ID (Telnyx Voice).
    pub region_or_plan: Option<String>,
    /// Optional custom JSON body template for `HttpTemplate` (`{{to}}`, `{{message}}`, `{{from}}`).
    pub body_template: Option<String>,
    /// Optional public status callback URL (for delivery/hangup/event callbacks).
    pub status_callback_url: Option<String>,
    /// Optional answer XML URL (Plivo outbound calls).
    pub answer_url: Option<String>,
    /// Optional voice identifier override (e.g. Polly VoiceId / Telnyx voice / Vonage style).
    pub voice: Option<String>,
    /// Optional speech locale (e.g. `"en-US"`, `"de-DE"`).
    pub locale: Option<String>,
    /// Whether binary/text TCP transports (SMPP / SNPP) use TLS.
    pub use_tls: bool,
    /// Optional CallLog UUID forwarded as `callId` to SIP Voice Gateway (`#14454` Finding 2).
    pub call_id: Option<String>,
    /// Optional DTMF keypad action URLs (`"1"` acknowledge, `"2"` escalate, `"3"` resolve)
    /// forwarded as `actions` to SIP Voice Gateway (`#14454` Finding 2).
    pub actions: Option<BTreeMap<String, String>>,
    /// Optional structured DTMF keypad gather settings (`A4-T3-16`).
    pub dtmf_gather: Option<AlternativeCallGather>,
    /// Optional per-project SIP PBX override (`{ pbxHost, pbxPort, transport, domain, username, password, fromNumber }`).
    pub sip_override: Option<Value>,
    /// Optional HTTP request timeout override in milliseconds (SIP Voice Gateway default 30,000 ms).
    pub timeout_ms: Option<u64>,
    /// Optional custom CA certificate PEM trusted for private gateway TLS connections.
    pub custom_ca_pem: Option<String>,
    /// Whether TLS certificate verification is enforced (default `true`; set `Some(false)` for self-signed private gateways).
    pub reject_unauthorized: Option<bool>,
    /// An SMPP account's settings beyond its server, credentials and sender (#15515).
    pub smpp: SmppSettings,
    /// An SNPP account's settings beyond its server and credentials (#15672).
    pub snpp: SnppSettings,
}

impl Default for AlternativeProviderConfig {
    fn default() -> Self {
        Self {
            kind: TelephonyProviderKind::Twilio,
            base_url: String::new(),
            api_key: String::new(),
            api_secret: None,
            from: String::new(),
            region_or_plan: None,
            body_template: None,
            status_callback_url: None,
            answer_url: None,
            voice: None,
            locale: None,
            use_tls: false,
            call_id: None,
            actions: None,
            dtmf_gather: None,
            sip_override: None,
            timeout_ms: None,
            custom_ca_pem: None,
            reject_unauthorized: None,
            smpp: SmppSettings::default(),
            snpp: SnppSettings::default(),
        }
    }
}

impl std::fmt::Debug for AlternativeProviderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlternativeProviderConfig")
            .field("kind", &self.kind)
            .field("base_url", &self.base_url)
            .field("api_key", &"[REDACTED]")
            .field(
                "api_secret",
                &self.api_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("from", &self.from)
            .field("region_or_plan", &self.region_or_plan)
            .field("body_template", &self.body_template)
            .field("status_callback_url", &self.status_callback_url)
            .field("answer_url", &self.answer_url)
            .field("voice", &self.voice)
            .field("locale", &self.locale)
            .field("use_tls", &self.use_tls)
            .field("call_id", &self.call_id)
            .field("has_actions", &self.actions.is_some())
            .field("has_sip_override", &self.sip_override.is_some())
            .field("timeout_ms", &self.timeout_ms)
            .field("has_custom_ca_pem", &self.custom_ca_pem.is_some())
            .field("reject_unauthorized", &self.reject_unauthorized)
            .field("smpp", &self.smpp)
            .field("snpp", &self.snpp)
            .finish()
    }
}

/// Maximum length of a scrubbed upstream provider error body (`ProviderHttpClient.ts:32`).
const MAX_PROVIDER_ERROR_BODY_LENGTH: usize = 500;
/// Maximum raw response bytes read from an upstream telephony provider before truncating.
const MAX_PROVIDER_RESPONSE_READ_BYTES: usize = 64 * 1024;

/// Reads up to `max_bytes` from a `reqwest::Response` so unbounded upstream responses cannot
/// exhaust memory.
async fn read_bounded_response_text(mut resp: reqwest::Response, max_bytes: usize) -> String {
    let mut buf = Vec::new();
    while let Ok(Some(chunk)) = resp.chunk().await {
        let remaining = max_bytes.saturating_sub(buf.len());
        if remaining == 0 {
            break;
        }
        let take = chunk.len().min(remaining);
        buf.extend_from_slice(&chunk[..take]);
        if buf.len() >= max_bytes {
            break;
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// Normalizes whitespace, scrubs any configured provider secrets, and caps upstream error text
/// (`ProviderHttpClient.scrub`).
fn scrub_and_cap_provider_text(
    raw: &str,
    cfg: &AlternativeProviderConfig,
    max_chars: usize,
) -> String {
    let mut cleaned = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut secrets: Vec<&str> = Vec::new();
    let api_key = cfg.api_key.trim();
    if api_key.len() >= 4 {
        secrets.push(api_key);
    }
    if let Some(secret) = cfg.api_secret.as_deref().map(str::trim) {
        if secret.len() >= 4 {
            secrets.push(secret);
        }
    }
    if let Some(pw) = cfg
        .sip_override
        .as_ref()
        .and_then(|v| v.get("password"))
        .and_then(Value::as_str)
        .map(str::trim)
    {
        if pw.len() >= 4 {
            secrets.push(pw);
        }
    }
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    for secret in secrets {
        cleaned = cleaned.replace(secret, "[REDACTED]");
    }
    let char_count = cleaned.chars().count();
    if char_count <= max_chars {
        return cleaned;
    }
    let truncated: String = cleaned.chars().take(max_chars.saturating_sub(3)).collect();
    format!("{truncated}...")
}

/// Result of dispatching an SMS or Voice call via [`AlternativeTelephonyDispatcher`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderDispatchResult {
    /// Provider kind used.
    pub provider: TelephonyProviderKind,
    /// Provider external message/call ID, if returned.
    pub external_id: Option<String>,
    /// HTTP status code returned by the provider.
    pub status_code: u16,
}

/// Where each provider's answer names the message or call it took, as Node's
/// `Providers/*` read them: HTTP template and Sinch SMS `id`, Telnyx `data.id` and
/// `data.call_control_id`, Plivo `message_uuid[0]` and `request_uuid`, Vonage
/// `message_uuid`, `messages[0].message-id` and `uuid`, AWS `MessageId`, Azure ACS
/// `value[0].messageId` and `callConnectionId`, Sinch and SIP voice gateway `callId`.
const PROVIDER_MESSAGE_ID_POINTERS: [&str; 17] = [
    "/id",
    "/data/id",
    "/data/call_sid",
    "/data/sid",
    "/data/call_control_id",
    "/call_sid",
    "/sid",
    "/message_uuid",
    "/message_uuid/0",
    "/request_uuid",
    "/request_uuid/0",
    "/messages/0/message-id",
    "/uuid",
    "/MessageId",
    "/value/0/messageId",
    "/callConnectionId",
    "/callId",
];

/// The ID a provider's answer gives the message or call it took.
fn provider_message_id(answer: &Value) -> Option<String> {
    PROVIDER_MESSAGE_ID_POINTERS.iter().find_map(|pointer| {
        let id = answer.pointer(pointer)?.as_str()?.trim();
        (!id.is_empty()).then(|| id.to_owned())
    })
}

fn aws_signing_error(error: EmailError) -> TelephonyError {
    TelephonyError::Validation(error.to_string())
}

/// Resolves and validates a telephony provider base URL against `policy` and builds
/// a DNS-pinned, non-redirecting HTTP client so SSRF, redirects, and DNS rebinding
/// cannot reach loopback, private, link-local, or cloud metadata addresses.
async fn build_pinned_telephony_client(
    policy: &SsrfPolicy,
    raw_url: &str,
    timeout: Duration,
    ca_bundle: Option<&OsStr>,
) -> Result<Client, TelephonyError> {
    build_pinned_telephony_client_with_tls(policy, raw_url, timeout, ca_bundle, None, true).await
}

async fn build_pinned_telephony_client_with_tls(
    policy: &SsrfPolicy,
    raw_url: &str,
    timeout: Duration,
    ca_bundle: Option<&OsStr>,
    custom_ca_pem: Option<&str>,
    reject_unauthorized: bool,
) -> Result<Client, TelephonyError> {
    let parsed = Url::parse(raw_url).map_err(|e| {
        TelephonyError::Validation(format!("invalid telephony provider base URL: {e}"))
    })?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if !policy.allowed_protocols.iter().any(|p| p == &scheme) {
        return Err(TelephonyError::Validation(format!(
            "telephony provider URL blocked by SSRF policy: disallowed protocol '{scheme}'"
        )));
    }
    let host = parsed.host_str().ok_or_else(|| {
        TelephonyError::Validation("telephony provider URL missing host".to_owned())
    })?;
    let bare_host = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    policy.validate_hostname(bare_host).map_err(|e| {
        TelephonyError::Validation(format!(
            "telephony provider URL blocked by SSRF policy: {e}"
        ))
    })?;
    let port = parsed.port_or_known_default().unwrap_or(443);
    let resolved_ips: Vec<IpAddr> = if let Ok(ip) = bare_host.parse::<IpAddr>() {
        vec![ip]
    } else {
        let mut ips = Vec::new();
        let addrs = tokio::net::lookup_host((bare_host, port))
            .await
            .map_err(|e| {
                TelephonyError::Validation(format!(
                    "failed to resolve telephony provider host: {e}"
                ))
            })?;
        for addr in addrs {
            let ip = addr.ip();
            if !ips.contains(&ip) {
                ips.push(ip);
            }
        }
        ips
    };
    let validated = policy
        .validate_url_and_ips(raw_url, &resolved_ips)
        .map_err(|e| {
            TelephonyError::Validation(format!(
                "telephony provider URL blocked by SSRF policy: {e}"
            ))
        })?;
    let mut builder = match (
        ca_bundle,
        custom_ca_pem.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(path), _) => trusting_only(
            Client::builder(),
            &ca_bundle_contents(path).map_err(TelephonyError::Transport)?,
        ),
        (None, Some(pem)) => trusting_only(Client::builder(), pem.as_bytes()),
        (None, None) => trusting_process_roots(Client::builder()),
    }
    .redirect(redirect::Policy::none())
    .timeout(timeout);
    if !reject_unauthorized {
        builder = builder.danger_accept_invalid_certs(true);
    }
    if let Some(Host::Domain(domain)) = validated.host() {
        builder = builder.dns_resolver(Arc::new(PinnedDnsResolver::new(domain, resolved_ips)));
    }
    builder
        .build()
        .map_err(|e| TelephonyError::Transport(e.to_string()))
}

/// Unified dispatcher across all alternative telephony providers.
#[derive(Debug, Clone)]
pub struct AlternativeTelephonyDispatcher {
    /// Waits before the second and third attempt to a Call & SMS Gateway (`[1s, 4s]`).
    pub gateway_retry_delays: [Duration; 2],
    /// When a request to Twilio is sent again.
    pub twilio_retry: TwilioRetryPolicy,
    ssrf_policy: SsrfPolicy,
    /// What the SMPP sessions it binds do with the delivery receipts their SMSCs send.
    smpp_receipts: Option<Arc<dyn crate::smpp_session::SmppReceipts>>,
}

impl Default for AlternativeTelephonyDispatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl AlternativeTelephonyDispatcher {
    /// Creates a new non-redirecting, SSRF-hardened dispatcher using strict
    /// public-only [`SsrfPolicy::default`].
    pub fn new() -> Self {
        Self {
            gateway_retry_delays: CALL_AND_SMS_GATEWAY_RETRY_DELAYS,
            twilio_retry: TwilioRetryPolicy::default(),
            ssrf_policy: SsrfPolicy::default(),
            smpp_receipts: None,
        }
    }

    /// Hands the delivery receipts an SMSC sends on an SMPP session this
    /// dispatcher binds to `receipts`, which move each message's SMS log.
    #[must_use]
    pub fn with_smpp_receipts(
        mut self,
        receipts: Arc<dyn crate::smpp_session::SmppReceipts>,
    ) -> Self {
        self.smpp_receipts = Some(receipts);
        self
    }

    /// Overrides the SSRF policy applied to telephony provider `base_url`s.
    /// Production defaults use strict public-only [`SsrfPolicy::default`].
    pub fn with_ssrf_policy(mut self, ssrf_policy: SsrfPolicy) -> Self {
        self.ssrf_policy = ssrf_policy;
        self
    }

    /// Dispatches an SMS (`is_call == false`) or voice call (`is_call == true`)
    /// through the configured alternative telephony provider, on the server's own
    /// account.
    pub async fn dispatch(
        &self,
        cfg: &AlternativeProviderConfig,
        to: &str,
        message: &str,
        is_call: bool,
    ) -> Result<ProviderDispatchResult, TelephonyError> {
        self.dispatch_on(cfg, to, message, is_call, false).await
    }

    /// [`Self::dispatch`], on a project's own account when `on_project_account`:
    /// what a provider reports later - an SMPP session's delivery receipts - is
    /// counted on that account (`providerConfig`).
    async fn dispatch_smpp(
        &self,
        cfg: &AlternativeProviderConfig,
        to: &str,
        fitted: String,
        is_call: bool,
        on_project_account: bool,
    ) -> Result<ProviderDispatchResult, TelephonyError> {
        if is_call {
            return Err(TelephonyError::Validation(
                "SMPP supports SMS delivery only, not voice calls.".to_owned(),
            ));
        }
        let (host, port, scheme_tls) = parse_tcp_endpoint(&cfg.base_url, 2775, "SMPP")?;
        let msg_id = send_smpp_sms(
            &self.ssrf_policy,
            &SmppSendRequest {
                host,
                port,
                use_tls: cfg.use_tls || scheme_tls,
                system_id: cfg.api_key.clone(),
                password: cfg.api_secret.clone().unwrap_or_default(),
                source_addr: cfg.from.clone(),
                dest_addr: to.to_owned(),
                message: fitted,
                settings: cfg.smpp.clone(),
                custom_ca_pem: cfg.custom_ca_pem.clone(),
                reject_unauthorized: cfg.reject_unauthorized != Some(false),
            },
            self.smpp_receipts.clone(),
            if on_project_account {
                ou_delivery_ledger::DeliveryConfig::Project
            } else {
                ou_delivery_ledger::DeliveryConfig::Server
            },
        )
        .await?;
        Ok(ProviderDispatchResult {
            provider: TelephonyProviderKind::Smpp,
            external_id: msg_id,
            status_code: 200,
        })
    }

    async fn dispatch_snpp(
        &self,
        cfg: &AlternativeProviderConfig,
        to: &str,
        fitted: String,
        is_call: bool,
    ) -> Result<ProviderDispatchResult, TelephonyError> {
        if is_call {
            return Err(TelephonyError::Validation(
                "SNPP supports paging/SMS delivery only, not voice calls.".to_owned(),
            ));
        }
        let (host, port, scheme_tls) =
            parse_tcp_endpoint(&cfg.base_url, DEFAULT_SNPP_PORT, "SNPP")?;
        // A port that is no integer from 1 to 65535 is written as 0 (`isValidPort`).
        if port == 0 {
            return Err(TelephonyError::Validation(
                "SNPP: Port must be an integer between 1 and 65535.".to_owned(),
            ));
        }
        let resp = send_snpp_page(
            &self.ssrf_policy,
            &SnppSendRequest {
                host,
                port,
                use_tls: cfg.use_tls || scheme_tls,
                login_id: (!cfg.api_key.trim().is_empty()).then(|| cfg.api_key.clone()),
                password: cfg.api_secret.clone(),
                pager_id: to.to_owned(),
                message: fitted,
                use_multi_line_data: cfg.snpp.use_multi_line_data,
                timeout: cfg
                    .snpp
                    .timeout_ms
                    .map_or(DEFAULT_SNPP_TIMEOUT, Duration::from_millis),
                custom_ca_pem: cfg.custom_ca_pem.clone(),
                reject_unauthorized: cfg.reject_unauthorized != Some(false),
            },
        )
        .await?;
        Ok(ProviderDispatchResult {
            provider: TelephonyProviderKind::Snpp,
            external_id: (!resp.text.is_empty()).then_some(resp.text),
            status_code: resp.code,
        })
    }

    fn build_aws_end_user_messaging_request(
        client: &Client,
        base: &str,
        cfg: &AlternativeProviderConfig,
        to: &str,
        fitted: &str,
        is_call: bool,
    ) -> Result<RequestBuilder, TelephonyError> {
        let region = cfg.region_or_plan.as_deref().unwrap_or("us-east-1");
        let (target, payload) = if is_call {
            let voice_id = resolve_polly_voice_id(cfg.voice.as_deref(), cfg.locale.as_deref());
            (
                "PinpointSMSVoiceV2.SendVoiceMessage",
                json!({
                    "DestinationPhoneNumber": to,
                    "OriginationIdentity": cfg.from,
                    "MessageBody": build_polly_ssml(fitted),
                    "MessageBodyTextType": "SSML",
                    "VoiceId": voice_id,
                }),
            )
        } else {
            (
                "PinpointSMSVoiceV2.SendTextMessage",
                json!({
                    "DestinationPhoneNumber": to,
                    "OriginationIdentity": cfg.from,
                    "MessageBody": fitted,
                    "MessageType": "TRANSACTIONAL",
                }),
            )
        };
        let body = payload.to_string().into_bytes();
        let url = format!("{base}/");
        let signed = sign_aws_sigv4(
            "POST",
            &url,
            region,
            "sms-voice",
            &cfg.api_key,
            cfg.api_secret.as_deref().unwrap_or(""),
            None,
            &body,
            Utc::now(),
        )
        .map_err(aws_signing_error)?;
        Ok(client
            .post(url)
            .headers(signed)
            .header(HeaderName::from_static("x-amz-target"), target)
            .header(http::header::CONTENT_TYPE, "application/x-amz-json-1.0")
            .body(body))
    }

    fn build_telnyx_request(
        client: &Client,
        base: &str,
        cfg: &AlternativeProviderConfig,
        to: &str,
        fitted: &str,
        is_call: bool,
    ) -> Result<RequestBuilder, TelephonyError> {
        if is_call {
            let app_id = cfg
                .region_or_plan
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    TelephonyError::Validation(
                        "Telnyx: TeXML Application ID (or Connection ID) is required for voice calls."
                            .to_owned(),
                    )
                })?;
            let texml = build_telnyx_texml_with_gather(
                fitted,
                cfg.voice.as_deref(),
                cfg.locale.as_deref(),
                cfg.dtmf_gather.as_ref(),
            );
            let mut body = Map::new();
            body.insert("To".to_owned(), json!(to));
            body.insert("From".to_owned(), json!(cfg.from));
            body.insert("Texml".to_owned(), json!(texml));
            if let Some(cb) = cfg
                .status_callback_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                body.insert("StatusCallback".to_owned(), json!(cb));
                body.insert(
                    "StatusCallbackEvent".to_owned(),
                    json!("initiated ringing answered completed"),
                );
                body.insert("StatusCallbackMethod".to_owned(), json!("POST"));
            }
            Ok(client
                .post(format!("{base}/v2/texml/calls/{}", path_segment(app_id)))
                .bearer_auth(&cfg.api_key)
                .json(&Value::Object(body)))
        } else {
            let mut body = Map::new();
            body.insert("to".to_owned(), json!(to));
            body.insert("from".to_owned(), json!(cfg.from));
            body.insert("text".to_owned(), json!(fitted));
            if let Some(cb) = cfg
                .status_callback_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                body.insert("webhook_url".to_owned(), json!(cb));
            }
            Ok(client
                .post(format!("{base}/v2/messages"))
                .bearer_auth(&cfg.api_key)
                .json(&Value::Object(body)))
        }
    }

    fn build_vonage_request(
        client: &Client,
        base: &str,
        cfg: &AlternativeProviderConfig,
        to: &str,
        fitted: &str,
        is_call: bool,
    ) -> Result<RequestBuilder, TelephonyError> {
        if is_call {
            let private_key_pem = cfg.api_secret.as_deref().unwrap_or("");
            let jwt = sign_vonage_jwt(&cfg.api_key, private_key_pem, Utc::now().timestamp(), 900)?;
            let mut ncco: Vec<Value> = Vec::new();
            let make_talk = |text: &str, barge_in: bool| {
                let mut talk = Map::new();
                talk.insert("action".to_owned(), json!("talk"));
                talk.insert("text".to_owned(), json!(text));
                talk.insert("bargeIn".to_owned(), json!(barge_in));
                if let Some(lang) = cfg
                    .locale
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    talk.insert("language".to_owned(), json!(lang));
                }
                Value::Object(talk)
            };
            if let Some(gather) = cfg.dtmf_gather.as_ref().filter(|g| g.num_digits > 0) {
                let prompt = match gather
                    .intro_message
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != fitted.trim())
                {
                    Some(intro) if !fitted.trim().is_empty() => {
                        format!("{} {intro}", fitted.trim())
                    }
                    Some(intro) => intro.to_owned(),
                    None => fitted.to_owned(),
                };
                if !prompt.trim().is_empty() {
                    ncco.push(make_talk(&prompt, true));
                }
                let timeout = if gather.timeout_seconds == 0 {
                    CALL_DEFAULT_PROMPT_TIMEOUT_SECONDS
                } else {
                    gather.timeout_seconds.min(MAX_PROMPT_TIMEOUT_SECONDS)
                };
                let mut input_action = Map::new();
                input_action.insert("action".to_owned(), json!("input"));
                input_action.insert("type".to_owned(), json!(["dtmf"]));
                input_action.insert(
                    "dtmf".to_owned(),
                    json!({
                        "maxDigits": gather.num_digits,
                        "timeOut": timeout,
                    }),
                );
                if let Some(action_url) = gather
                    .action_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    input_action.insert("eventUrl".to_owned(), json!([action_url]));
                    input_action.insert("eventMethod".to_owned(), json!("POST"));
                }
                ncco.push(Value::Object(input_action));
                if let Some(no_input) = gather
                    .no_input_message
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    ncco.push(make_talk(no_input, false));
                }
            } else {
                ncco.push(make_talk(fitted, false));
            }
            let mut body = Map::new();
            body.insert(
                "to".to_owned(),
                json!([{ "type": "phone", "number": strip_leading_plus(to) }]),
            );
            body.insert(
                "from".to_owned(),
                json!({ "type": "phone", "number": strip_leading_plus(&cfg.from) }),
            );
            body.insert("ncco".to_owned(), Value::Array(ncco));
            if let Some(cb) = cfg
                .status_callback_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                body.insert("event_url".to_owned(), json!([cb]));
                body.insert("event_method".to_owned(), json!("POST"));
            }
            Ok(client
                .post(format!("{base}/v1/calls"))
                .bearer_auth(&jwt)
                .json(&Value::Object(body)))
        } else {
            let mut body = Map::new();
            body.insert("api_key".to_owned(), json!(cfg.api_key));
            body.insert(
                "api_secret".to_owned(),
                json!(cfg.api_secret.as_deref().unwrap_or("")),
            );
            body.insert("to".to_owned(), json!(strip_leading_plus(to)));
            body.insert("from".to_owned(), json!(strip_leading_plus(&cfg.from)));
            body.insert("text".to_owned(), json!(fitted));
            if let Some(cb) = cfg
                .status_callback_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                body.insert("callback".to_owned(), json!(cb));
            }
            Ok(client
                .post(format!("{base}/sms/json"))
                .json(&Value::Object(body)))
        }
    }

    fn build_plivo_request(
        client: &Client,
        base: &str,
        cfg: &AlternativeProviderConfig,
        to: &str,
        fitted: &str,
        is_call: bool,
    ) -> Result<RequestBuilder, TelephonyError> {
        let account = path_segment(&cfg.api_key);
        let (path, body) = if is_call {
            let answer_url = cfg
                .answer_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    TelephonyError::Validation(
                        "Plivo: answer_url is required to serve Plivo answer XML for outbound calls."
                            .to_owned(),
                    )
                })?;
            let mut payload = Map::new();
            payload.insert("from".to_owned(), json!(cfg.from));
            payload.insert("to".to_owned(), json!(to));
            payload.insert("answer_url".to_owned(), json!(answer_url));
            payload.insert("answer_method".to_owned(), json!("POST"));
            if let Some(cb) = cfg
                .status_callback_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                payload.insert("hangup_url".to_owned(), json!(cb));
                payload.insert("hangup_method".to_owned(), json!("POST"));
            }
            (
                format!("/v1/Account/{account}/Call/"),
                Value::Object(payload),
            )
        } else {
            let mut payload = Map::new();
            payload.insert("src".to_owned(), json!(cfg.from));
            payload.insert("dst".to_owned(), json!(to));
            payload.insert("text".to_owned(), json!(fitted));
            if let Some(cb) = cfg
                .status_callback_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                payload.insert("url".to_owned(), json!(cb));
                payload.insert("method".to_owned(), json!("POST"));
            }
            (
                format!("/v1/Account/{account}/Message/"),
                Value::Object(payload),
            )
        };
        Ok(client
            .post(format!("{base}{path}"))
            .basic_auth(&cfg.api_key, cfg.api_secret.as_deref())
            .json(&body))
    }

    fn build_azure_acs_dispatch_request(
        client: &Client,
        base: &str,
        cfg: &AlternativeProviderConfig,
        to: &str,
        fitted: &str,
        is_call: bool,
    ) -> Result<RequestBuilder, TelephonyError> {
        let (path, body) = if is_call {
            let callback_uri = cfg
                .status_callback_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    TelephonyError::Validation(
                        "Azure Communication Services: status_callback_url (callbackUri) is required for Call Automation outbound calls."
                            .to_owned(),
                    )
                })?;
            let mut call_body = json!({
                "targets": [{
                    "kind": "phoneNumber",
                    "phoneNumber": { "value": to }
                }],
                "sourceCallerIdNumber": { "value": cfg.from },
                "callbackUri": callback_uri
            });
            if let Some(gather) = cfg.dtmf_gather.as_ref().filter(|g| g.num_digits > 0) {
                if let Some(obj) = call_body.as_object_mut() {
                    obj.insert(
                        "operationContext".to_owned(),
                        json!(json!({
                            "callLogId": cfg.call_id,
                            "dtmf": gather,
                        })
                        .to_string()),
                    );
                }
            }
            ("/calling/callConnections?api-version=2024-04-15", call_body)
        } else {
            (
                "/sms?api-version=2021-03-07",
                json!({
                    "from": cfg.from,
                    "smsRecipients": [{
                        "to": to,
                        "repeatabilityRequestId": Uuid::new_v4().to_string(),
                        "repeatabilityFirstSent": Utc::now().format("%a, %d %b %Y %H:%M:%S GMT").to_string(),
                    }],
                    "message": fitted,
                    "smsSendOptions": {
                        "enableDeliveryReport": true
                    }
                }),
            )
        };
        Self::azure_acs_request(
            client,
            &format!("{base}{path}"),
            body.to_string(),
            &cfg.api_key,
        )
    }

    fn build_sinch_request(
        client: &Client,
        base: &str,
        cfg: &AlternativeProviderConfig,
        to: &str,
        fitted: &str,
        is_call: bool,
    ) -> Result<RequestBuilder, TelephonyError> {
        if is_call {
            let path = "/calling/v1/callouts";
            let locale = cfg.locale.as_deref().unwrap_or("en-US");
            let body_json = if let Some(gather) =
                cfg.dtmf_gather.as_ref().filter(|g| g.num_digits > 0)
            {
                let custom = json!({
                    "callLogId": cfg.call_id,
                    "dtmf": gather,
                })
                .to_string();
                json!({
                    "method": "customCallout",
                    "customCallout": {
                        "cli": cfg.from,
                        "destination": { "type": "number", "endpoint": to },
                        "custom": custom,
                        "ice": json!({ "action": { "name": "continue" } }).to_string(),
                        "ace": build_sinch_ace_dtmf_svaml(fitted, Some(locale), gather).to_string(),
                        "pie": json!({ "action": { "name": "hangup" } }).to_string(),
                    }
                })
            } else {
                json!({
                    "method": "ttsCallout",
                    "ttsCallout": {
                        "cli": cfg.from,
                        "destination": { "type": "number", "endpoint": to },
                        "locale": locale,
                        "text": fitted,
                        "enableAce": false,
                        "enableDice": true,
                        "enablePie": false
                    }
                })
            };
            let body_str = body_json.to_string();
            let content_type = "application/json; charset=UTF-8";
            let ts = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
            let (auth_header, x_timestamp) = sign_sinch_voice_request(
                "POST",
                path,
                &body_str,
                content_type,
                &cfg.api_key,
                cfg.api_secret.as_deref().unwrap_or(""),
                &ts,
            )?;
            Ok(client
                .post(format!("{base}{path}"))
                .header(http::header::AUTHORIZATION, auth_header)
                .header(HeaderName::from_static("x-timestamp"), x_timestamp)
                .header(http::header::CONTENT_TYPE, content_type)
                .body(body_str))
        } else {
            let plan = path_segment(cfg.region_or_plan.as_deref().unwrap_or("plan"));
            let mut payload = Map::new();
            payload.insert("from".to_owned(), json!(cfg.from));
            payload.insert("to".to_owned(), json!([to]));
            payload.insert("body".to_owned(), json!(fitted));
            if let Some(cb) = cfg
                .status_callback_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                payload.insert("delivery_report".to_owned(), json!("summary"));
                payload.insert("callback_url".to_owned(), json!(cb));
            }
            Ok(client
                .post(format!("{base}/xms/v1/{plan}/batches"))
                .bearer_auth(&cfg.api_key)
                .json(&Value::Object(payload)))
        }
    }

    fn build_sip_voice_gateway_request(
        client: &Client,
        base: &str,
        cfg: &AlternativeProviderConfig,
        to: &str,
        fitted: &str,
    ) -> RequestBuilder {
        let call_id = cfg
            .call_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let mut payload = Map::new();
        payload.insert("callId".to_owned(), json!(call_id));
        payload.insert("to".to_owned(), json!(to));
        if !cfg.from.trim().is_empty() {
            payload.insert("from".to_owned(), json!(cfg.from.trim()));
        }
        payload.insert("message".to_owned(), json!(fitted));
        if let Some(lang) = cfg
            .locale
            .as_deref()
            .or(cfg.voice.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            payload.insert("language".to_owned(), json!(lang));
        }
        if let Some(actions) = cfg.actions.as_ref().filter(|a| !a.is_empty()) {
            payload.insert("actions".to_owned(), json!(actions));
        }
        if let Some(gather) = cfg.dtmf_gather.as_ref().filter(|g| g.num_digits > 0) {
            payload.insert("dtmf".to_owned(), json!(gather));
        }
        if let Some(cb) = cfg
            .status_callback_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            payload.insert("statusCallbackUrl".to_owned(), json!(cb));
        }
        if let Some(sip) = cfg.sip_override.as_ref().filter(|v| !v.is_null()) {
            payload.insert("sip".to_owned(), sip.clone());
        }
        let raw_body = Value::Object(payload).to_string();
        let mut req = client
            .post(format!("{base}/call"))
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(raw_body.clone());
        if !cfg.api_key.trim().is_empty() {
            let sig = sign_sip_voice_gateway_payload(&raw_body, cfg.api_key.trim());
            req = req.header(HeaderName::from_static("x-oneuptime-signature"), sig);
        }
        req
    }

    pub async fn dispatch_on(
        &self,
        cfg: &AlternativeProviderConfig,
        to: &str,
        message: &str,
        is_call: bool,
        on_project_account: bool,
    ) -> Result<ProviderDispatchResult, TelephonyError> {
        let fitted = if is_call {
            fit_gateway_message(message)
        } else {
            fit_text_to_length(message, MAX_SMS_LENGTH, TRUNCATED_TEXT_NOTE_PLAIN)
        };
        let base = cfg.base_url.trim_end_matches('/');

        match cfg.kind {
            TelephonyProviderKind::Twilio => {
                let ca_bundle = std::env::var_os(TWILIO_CA_BUNDLE);
                let client = build_pinned_telephony_client(
                    &self.ssrf_policy,
                    &cfg.base_url,
                    Duration::from_secs(30),
                    ca_bundle.as_deref(),
                )
                .await?;
                return self.dispatch_twilio(cfg, to, fitted, is_call, client).await;
            }
            TelephonyProviderKind::Gateway => {
                let client = build_pinned_telephony_client(
                    &self.ssrf_policy,
                    &cfg.base_url,
                    Duration::from_secs(10),
                    None,
                )
                .await?;
                return self
                    .dispatch_gateway(cfg, to, fitted, is_call, client)
                    .await;
            }
            TelephonyProviderKind::Smpp => {
                return self
                    .dispatch_smpp(cfg, to, fitted, is_call, on_project_account)
                    .await;
            }
            TelephonyProviderKind::Snpp => {
                return self.dispatch_snpp(cfg, to, fitted, is_call).await;
            }
            _ => {}
        }

        if cfg.kind == TelephonyProviderKind::AzureAcs {
            Url::parse(&cfg.base_url).map_err(|e| {
                TelephonyError::Validation(format!("Azure Communication Services URL: {e}"))
            })?;
            STANDARD.decode(cfg.api_key.trim()).map_err(|e| {
                TelephonyError::Validation(format!(
                    "Azure Communication Services access key must be base64: {e}"
                ))
            })?;
        }

        let timeout = if cfg.kind == TelephonyProviderKind::SipVoiceGateway {
            Duration::from_millis(cfg.timeout_ms.unwrap_or(30_000).clamp(1_000, 120_000))
        } else {
            Duration::from_secs(20)
        };
        let client = build_pinned_telephony_client_with_tls(
            &self.ssrf_policy,
            &cfg.base_url,
            timeout,
            None,
            cfg.custom_ca_pem.as_deref(),
            cfg.reject_unauthorized.unwrap_or(true),
        )
        .await?;

        let request = match cfg.kind {
            TelephonyProviderKind::Twilio
            | TelephonyProviderKind::Gateway
            | TelephonyProviderKind::Smpp
            | TelephonyProviderKind::Snpp => {
                return Err(TelephonyError::Validation(
                    "unexpected telephony provider dispatch branch".to_owned(),
                ));
            }
            TelephonyProviderKind::HttpTemplate => {
                let tpl = cfg
                    .body_template
                    .as_deref()
                    .unwrap_or(r#"{"to":"{{to}}","from":"{{from}}","message":"{{message}}"}"#);
                let rendered = tpl
                    .replace("{{to}}", &json_escape_inner(to))
                    .replace("{{from}}", &json_escape_inner(&cfg.from))
                    .replace("{{message}}", &json_escape_inner(&fitted));
                let request = client
                    .post(base)
                    .header(http::header::CONTENT_TYPE, "application/json")
                    .body(rendered);
                if cfg.api_key.is_empty() {
                    request
                } else {
                    request.bearer_auth(&cfg.api_key)
                }
            }
            TelephonyProviderKind::AwsEndUserMessaging => {
                Self::build_aws_end_user_messaging_request(
                    &client, base, cfg, to, &fitted, is_call,
                )?
            }
            TelephonyProviderKind::AmazonSns => {
                let region = cfg.region_or_plan.as_deref().unwrap_or("us-east-1");
                let body = format!(
                    "Action=Publish&PhoneNumber={}&Message={}",
                    utf8_percent_encode(to, NON_ALPHANUMERIC),
                    utf8_percent_encode(&fitted, NON_ALPHANUMERIC)
                )
                .into_bytes();
                let url = format!("{base}/");
                let signed = sign_aws_sigv4(
                    "POST",
                    &url,
                    region,
                    "sns",
                    &cfg.api_key,
                    cfg.api_secret.as_deref().unwrap_or(""),
                    None,
                    &body,
                    Utc::now(),
                )
                .map_err(aws_signing_error)?;
                client
                    .post(url)
                    .headers(signed)
                    .header(
                        http::header::CONTENT_TYPE,
                        "application/x-www-form-urlencoded",
                    )
                    .body(body)
            }
            TelephonyProviderKind::Telnyx => {
                Self::build_telnyx_request(&client, base, cfg, to, &fitted, is_call)?
            }
            TelephonyProviderKind::Vonage => {
                Self::build_vonage_request(&client, base, cfg, to, &fitted, is_call)?
            }
            TelephonyProviderKind::Plivo => {
                Self::build_plivo_request(&client, base, cfg, to, &fitted, is_call)?
            }
            TelephonyProviderKind::AzureAcs => {
                Self::build_azure_acs_dispatch_request(&client, base, cfg, to, &fitted, is_call)?
            }
            TelephonyProviderKind::Sinch => {
                Self::build_sinch_request(&client, base, cfg, to, &fitted, is_call)?
            }
            TelephonyProviderKind::SipVoiceGateway => {
                Self::build_sip_voice_gateway_request(&client, base, cfg, to, &fitted)
            }
        };

        let resp = request.send().await.map_err(request_error)?;
        let status = resp.status();
        let text = read_bounded_response_text(resp, MAX_PROVIDER_RESPONSE_READ_BYTES).await;
        if !status.is_success() {
            let scrubbed = scrub_and_cap_provider_text(&text, cfg, MAX_PROVIDER_ERROR_BODY_LENGTH);
            if cfg.kind == TelephonyProviderKind::SipVoiceGateway {
                tracing::warn!(
                    status_code = status.as_u16(),
                    response_preview = %scrubbed,
                    "SIP Voice Gateway returned a non-success HTTP status"
                );
                return Err(TelephonyError::Provider {
                    provider: "SipVoiceGateway".to_owned(),
                    status_code: status.as_u16(),
                    message: format!(
                        "SIP Voice Gateway request failed with HTTP {} (response body redacted; check gateway logs).",
                        status.as_u16()
                    ),
                });
            }
            return Err(TelephonyError::Provider {
                provider: format!("{:?}", cfg.kind),
                status_code: status.as_u16(),
                message: scrubbed,
            });
        }
        let parsed: Value = serde_json::from_str(&text).unwrap_or_default();
        if cfg.kind == TelephonyProviderKind::SipVoiceGateway {
            if let Some(outcome) = parsed
                .get("outcome")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
            {
                if outcome == "failed" {
                    let raw_msg = parsed
                        .get("statusMessage")
                        .and_then(Value::as_str)
                        .unwrap_or("SIP Voice Gateway reported call failed.");
                    let msg = scrub_and_cap_provider_text(raw_msg, cfg, 256);
                    return Err(TelephonyError::Provider {
                        provider: "SipVoiceGateway".to_owned(),
                        status_code: status.as_u16(),
                        message: if msg.is_empty() {
                            "SIP Voice Gateway reported call failed.".to_owned()
                        } else {
                            msg
                        },
                    });
                }
            }
        }
        Ok(ProviderDispatchResult {
            provider: cfg.kind,
            external_id: provider_message_id(&parsed).or_else(|| {
                if cfg.kind == TelephonyProviderKind::SipVoiceGateway {
                    cfg.call_id.clone()
                } else {
                    None
                }
            }),
            status_code: status.as_u16(),
        })
    }

    /// Calls `POST {base}/test` on a SIP Voice Gateway (`rust/crates/ou-sip-gateway/src/server.rs`).
    pub async fn test_sip_voice_gateway(
        &self,
        cfg: &AlternativeProviderConfig,
    ) -> Result<Value, TelephonyError> {
        let base = cfg.base_url.trim_end_matches('/');
        let timeout = Duration::from_millis(cfg.timeout_ms.unwrap_or(30_000).clamp(1_000, 120_000));
        let client = build_pinned_telephony_client_with_tls(
            &self.ssrf_policy,
            &cfg.base_url,
            timeout,
            None,
            cfg.custom_ca_pem.as_deref(),
            cfg.reject_unauthorized.unwrap_or(true),
        )
        .await?;
        let mut payload = Map::new();
        if let Some(sip) = cfg.sip_override.as_ref().filter(|v| !v.is_null()) {
            payload.insert("sip".to_owned(), sip.clone());
        }
        let raw_body = Value::Object(payload).to_string();
        let mut req = client
            .post(format!("{base}/test"))
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(raw_body.clone());
        if !cfg.api_key.trim().is_empty() {
            let sig = sign_sip_voice_gateway_payload(&raw_body, cfg.api_key.trim());
            req = req.header(HeaderName::from_static("x-oneuptime-signature"), sig);
        }
        let resp = req.send().await.map_err(request_error)?;
        let status = resp.status();
        let text = read_bounded_response_text(resp, MAX_PROVIDER_RESPONSE_READ_BYTES).await;
        if !status.is_success() {
            let scrubbed = scrub_and_cap_provider_text(&text, cfg, MAX_PROVIDER_ERROR_BODY_LENGTH);
            tracing::warn!(
                status_code = status.as_u16(),
                response_preview = %scrubbed,
                "SIP Voice Gateway /test returned a non-success HTTP status"
            );
            return Err(TelephonyError::Provider {
                provider: "SipVoiceGateway".to_owned(),
                status_code: status.as_u16(),
                message: format!(
                    "SIP Voice Gateway test failed with HTTP {} (response body redacted; check gateway logs).",
                    status.as_u16()
                ),
            });
        }
        Ok(serde_json::from_str(&text).unwrap_or_else(|_| json!({ "ok": true })))
    }

    /// A request to Azure Communication Services signed with its access key (HMAC-SHA256
    /// over method, path and query, date, host and body hash), as Node's
    /// `Providers/AzureAcs/AzureAcsAuth.ts` `signAzureAcsRequest` signs it. The key
    /// itself is never sent.
    fn azure_acs_request(
        client: &Client,
        url: &str,
        body: String,
        access_key: &str,
    ) -> Result<RequestBuilder, TelephonyError> {
        let parsed = Url::parse(url).map_err(|e| {
            TelephonyError::Validation(format!("Azure Communication Services URL: {e}"))
        })?;
        let key = STANDARD.decode(access_key.trim()).map_err(|e| {
            TelephonyError::Validation(format!(
                "Azure Communication Services access key must be base64: {e}"
            ))
        })?;
        let date = Utc::now().format("%a, %d %b %Y %H:%M:%S GMT").to_string();
        let content_hash = STANDARD.encode(Sha256::digest(body.as_bytes()));
        let string_to_sign = format!(
            "POST\n{}\n{date};{};{content_hash}",
            &parsed[Position::BeforePath..Position::AfterQuery],
            &parsed[Position::BeforeHost..Position::AfterPort]
        );
        let signature = STANDARD.encode(hmac_sha256(&key, string_to_sign.as_bytes()));
        Ok(client
            .post(parsed)
            .header(HeaderName::from_static("x-ms-date"), date)
            .header(HeaderName::from_static("x-ms-content-sha256"), content_hash)
            .header(
                http::header::AUTHORIZATION,
                format!(
                    "HMAC-SHA256 SignedHeaders=x-ms-date;host;x-ms-content-sha256&Signature={signature}"
                ),
            )
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(body))
    }

    /// Through Twilio, as [`TwilioClient`] sends.
    async fn dispatch_twilio(
        &self,
        cfg: &AlternativeProviderConfig,
        to: &str,
        message: String,
        is_call: bool,
        client: Client,
    ) -> Result<ProviderDispatchResult, TelephonyError> {
        let mut twilio = TwilioClient::from_parts(
            cfg.api_key.clone(),
            cfg.api_secret.clone().unwrap_or_default(),
            cfg.from.clone(),
            Some(cfg.base_url.clone()),
        );
        twilio.client = Ok(client);
        twilio.retry = self.twilio_retry;
        let sid = if is_call {
            twilio
                .make_call(
                    to,
                    &[TwimlStep::Say { message }, TwimlStep::Hangup],
                    "en-US",
                    None,
                    None,
                    None,
                )
                .await?
        } else {
            twilio.send_sms(to, &message, None).await?
        };
        Ok(ProviderDispatchResult {
            provider: TelephonyProviderKind::Twilio,
            external_id: Some(sid),
            status_code: 201,
        })
    }

    /// Through a Call & SMS Gateway, as [`CallAndSmsGatewayClient`] sends. The request's
    /// `id` is the message's provider ID (Node `GatewaySmsProvider.ts`): the gateway's
    /// status callbacks name it.
    async fn dispatch_gateway(
        &self,
        cfg: &AlternativeProviderConfig,
        to: &str,
        message: String,
        is_call: bool,
        client: Client,
    ) -> Result<ProviderDispatchResult, TelephonyError> {
        let mut gateway = CallAndSmsGatewayClient::new(cfg.base_url.clone(), cfg.api_key.clone());
        gateway.client = client;
        gateway.retry_delays = self.gateway_retry_delays;
        let event = if is_call {
            CallAndSmsGatewayEvent::Call
        } else {
            CallAndSmsGatewayEvent::Sms
        };
        let id = cfg
            .call_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let payload = build_call_and_sms_gateway_payload(&GatewayPayloadInput {
            event,
            id: id.clone(),
            sent_at: Utc::now(),
            to: Some(to.to_owned()),
            message,
            is_sensitive: false,
            project: None,
            actions: None,
            in_language: None,
            status_callback_url: cfg.status_callback_url.clone(),
        });
        let outcome = gateway.send(event, &payload).await;
        match outcome.status_code {
            Some(status_code) if outcome.delivered => Ok(ProviderDispatchResult {
                provider: TelephonyProviderKind::Gateway,
                external_id: Some(id),
                status_code,
            }),
            status_code => Err(TelephonyError::Provider {
                provider: "Gateway".to_owned(),
                status_code: status_code.unwrap_or(502),
                message: outcome.message,
            }),
        }
    }
}

fn parse_tcp_endpoint(
    raw: &str,
    default_port: u16,
    label: &str,
) -> Result<(String, u16, bool), TelephonyError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(TelephonyError::Validation(format!(
            "{label}: host/endpoint URL is required."
        )));
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("tcp://{trimmed}")
    };
    let parsed = Url::parse(&with_scheme)
        .map_err(|e| TelephonyError::Validation(format!("{label}: invalid endpoint URL: {e}")))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| TelephonyError::Validation(format!("{label}: endpoint missing host.")))?
        .to_owned();
    let port = parsed.port().unwrap_or(default_port);
    let scheme_tls = matches!(
        parsed.scheme().to_ascii_lowercase().as_str(),
        "smpps" | "snpps" | "tls" | "https"
    );
    Ok((host, port, scheme_tls))
}

fn json_escape_inner(s: &str) -> String {
    // A string serializes to a JSON string literal: its quotes are its first and last bytes.
    let encoded = Value::from(s).to_string();
    encoded[1..encoded.len() - 1].to_owned()
}

/// Computes Plivo's V3 signature (`X-Plivo-Signature-V3`) of a request as Node's
/// `Providers/Plivo/PlivoWebhookSignature.ts` `computePlivoV3Signature` does:
/// `base64(HMAC-SHA256(auth_token, canonical + "." + nonce))`, where `canonical` is the
/// URL's origin and path, its query sorted by key and value, and — for a POST — `"."`
/// and its form parameters sorted by key, each `key + value` (a key's values sorted).
fn plivo_v3_signature(
    auth_token: &str,
    url: &Url,
    post_params: &BTreeMap<String, Vec<String>>,
    nonce: &str,
) -> String {
    let mut query: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    query.sort();
    let mut canonical = format!("{}{}", url.origin().ascii_serialization(), url.path());
    if !query.is_empty() {
        let sorted: Vec<String> = query.iter().map(|(k, v)| format!("{k}={v}")).collect();
        canonical.push('?');
        canonical.push_str(&sorted.join("&"));
    }
    let post_part: String = post_params
        .iter()
        .map(|(key, values)| {
            let mut pairs: Vec<String> = values.iter().map(|v| format!("{key}{v}")).collect();
            pairs.sort();
            pairs.concat()
        })
        .collect();
    if !post_part.is_empty() {
        canonical.push('.');
        canonical.push_str(&post_part);
    }
    canonical.push('.');
    canonical.push_str(nonce);
    STANDARD.encode(hmac_sha256(auth_token.as_bytes(), canonical.as_bytes()))
}

/// Verifies Plivo's V3 webhook signature header — one or more comma-separated
/// signatures — in constant time, as Node's `verifyPlivoV3Signature` does. `post_params`
/// are a POST's form parameters (empty for a GET); a missing nonce, signature or token,
/// or a URL that cannot be read, never verifies.
pub fn verify_plivo_v3_signature(
    auth_token: &str,
    url: &str,
    post_params: &BTreeMap<String, Vec<String>>,
    nonce: &str,
    signature_header: &str,
) -> bool {
    let (auth_token, nonce, signature_header) =
        (auth_token.trim(), nonce.trim(), signature_header.trim());
    if auth_token.is_empty() || nonce.is_empty() || signature_header.is_empty() {
        return false;
    }
    let Ok(url) = Url::parse(url) else {
        return false;
    };
    let expected = plivo_v3_signature(auth_token, &url, post_params, nonce);
    signature_header
        .split(',')
        .map(str::trim)
        .any(|candidate| bool::from(candidate.as_bytes().ct_eq(expected.as_bytes())))
}

#[cfg(test)]
mod alternative_providers_unit_tests {
    use super::*;
    use axum::http::StatusCode;
    use axum::routing::any;
    use axum::{Json, Router};
    use ou_http_kit::{AllowlistEntry, SsrfPolicy};
    use serde_json::json;
    use tokio::net::TcpListener;

    fn local_dispatcher() -> AlternativeTelephonyDispatcher {
        AlternativeTelephonyDispatcher::new().with_ssrf_policy(SsrfPolicy {
            allow_private_networks: true,
            allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
            ..SsrfPolicy::default()
        })
    }

    #[tokio::test]
    async fn provider_delivery_mapping_validation_errors_and_sip_failures(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Every TelephonyProviderKind::delivery_provider arm
        for kind in [
            TelephonyProviderKind::Twilio,
            TelephonyProviderKind::Gateway,
            TelephonyProviderKind::HttpTemplate,
            TelephonyProviderKind::AwsEndUserMessaging,
            TelephonyProviderKind::AmazonSns,
            TelephonyProviderKind::Telnyx,
            TelephonyProviderKind::Vonage,
            TelephonyProviderKind::Plivo,
            TelephonyProviderKind::AzureAcs,
            TelephonyProviderKind::Sinch,
            TelephonyProviderKind::SipVoiceGateway,
            TelephonyProviderKind::Smpp,
            TelephonyProviderKind::Snpp,
        ] {
            let _ = kind.delivery_provider();
        }

        // Vonage JWT validation errors (missing app id, non-PEM, bad base64, PKCS#1 bad DER)
        assert!(sign_vonage_jwt("", "pem", 1_700_000_000, 300).is_err());
        assert!(sign_vonage_jwt("app-1", "not-a-pem", 1_700_000_000, 300).is_err());
        assert!(sign_vonage_jwt(
            "app-1",
            "-----BEGIN PRIVATE KEY-----\n!!!bad!!!\n-----END PRIVATE KEY-----",
            1_700_000_000,
            300,
        )
        .is_err());
        assert!(sign_vonage_jwt(
            "app-1",
            "-----BEGIN RSA PRIVATE KEY-----\nAAAA\n-----END RSA PRIVATE KEY-----",
            1_700_000_000,
            300,
        )
        .is_err());

        // Sinch voice auth validation errors + empty body MD5 branch
        assert!(sign_sinch_voice_request(
            "POST",
            "/v1",
            "",
            "application/json",
            "",
            "sec",
            "2025-01-01T00:00:00Z"
        )
        .is_err());
        assert!(sign_sinch_voice_request(
            "POST",
            "/v1",
            "",
            "application/json",
            "key",
            "!!!bad!!!",
            "2025-01-01T00:00:00Z"
        )
        .is_err());
        let (auth_hdr, ts_hdr) = sign_sinch_voice_request(
            "POST",
            "/v1/callouts",
            "",
            "application/json",
            "app-k",
            &STANDARD.encode(b"super-secret-key"),
            "2025-01-01T00:00:00Z",
        )?;
        assert!(auth_hdr.starts_with("Application app-k:"));
        assert_eq!(ts_hdr, "2025-01-01T00:00:00Z");

        // aws_signing_error conversion
        let aws_err = aws_signing_error(EmailError::Validation("sig failed".to_owned()));
        assert!(aws_err.to_string().contains("sig failed"));

        // Azure ACS HMAC bad URL and bad base64 key via AlternativeTelephonyDispatcher::azure_acs_request
        let http_client =
            ou_http_kit::trusting_process_roots(reqwest::Client::builder()).build()?;
        assert!(AlternativeTelephonyDispatcher::azure_acs_request(
            &http_client,
            "not-a-url",
            "{}".to_owned(),
            "AAAA"
        )
        .is_err());
        assert!(AlternativeTelephonyDispatcher::azure_acs_request(
            &http_client,
            "https://acs.test/sms",
            "{}".to_owned(),
            "!!!bad!!!"
        )
        .is_err());

        let dispatcher = local_dispatcher();

        // SMPP & SNPP refuse voice calls
        let smpp_cfg = AlternativeProviderConfig {
            kind: TelephonyProviderKind::Smpp,
            base_url: "smpp://127.0.0.1:2775".to_owned(),
            ..AlternativeProviderConfig::default()
        };
        assert!(dispatcher
            .dispatch(&smpp_cfg, "+15551234567", "hi", true)
            .await
            .is_err_and(|e| e.to_string().contains("SMS delivery only")));

        let snpp_cfg = AlternativeProviderConfig {
            kind: TelephonyProviderKind::Snpp,
            base_url: "snpp://127.0.0.1:444".to_owned(),
            ..AlternativeProviderConfig::default()
        };
        assert!(dispatcher
            .dispatch(&snpp_cfg, "+15551234567", "hi", true)
            .await
            .is_err_and(|e| e.to_string().contains("paging/SMS")));

        // Plivo call without answer_url & Azure ACS call without status_callback_url
        let plivo_cfg = AlternativeProviderConfig {
            kind: TelephonyProviderKind::Plivo,
            base_url: "http://127.0.0.1:9".to_owned(),
            api_key: "MA123".to_owned(),
            api_secret: Some("tok".to_owned()),
            from: "+15550000001".to_owned(),
            ..AlternativeProviderConfig::default()
        };
        assert!(dispatcher
            .dispatch(&plivo_cfg, "+15551234567", "hi", true)
            .await
            .is_err_and(|e| e.to_string().contains("answer_url")));

        let acs_cfg = AlternativeProviderConfig {
            kind: TelephonyProviderKind::AzureAcs,
            base_url: "http://127.0.0.1:9".to_owned(),
            api_key: STANDARD.encode(b"0123456789abcdef0123456789abcdef"),
            from: "+15550000001".to_owned(),
            ..AlternativeProviderConfig::default()
        };
        assert!(dispatcher
            .dispatch(&acs_cfg, "+15551234567", "hi", true)
            .await
            .is_err_and(|e| e.to_string().contains("status_callback_url")));

        // Missing host/endpoint URL validation
        let empty_url_cfg = AlternativeProviderConfig {
            kind: TelephonyProviderKind::Telnyx,
            base_url: "   ".to_owned(),
            api_key: "k".to_owned(),
            ..AlternativeProviderConfig::default()
        };
        assert!(dispatcher
            .dispatch(&empty_url_cfg, "+15551234567", "hi", false)
            .await
            .is_err());

        // Custom CA PEM & non-existent CA bundle path + SipVoiceGateway 200 outcome="failed" & 502 error
        let sip_app = Router::new()
            .route(
                "/failed-200/{*rest}",
                any(|| async {
                    (
                        StatusCode::OK,
                        Json(
                            json!({ "outcome": "failed", "statusMessage": "SIP 503 Unavailable" }),
                        ),
                    )
                }),
            )
            .route(
                "/http-502/{*rest}",
                any(|| async { (StatusCode::BAD_GATEWAY, "gateway overloaded") }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, sip_app).await;
        });

        let sip_200_fail = AlternativeProviderConfig {
            kind: TelephonyProviderKind::SipVoiceGateway,
            base_url: format!("{base}/failed-200"),
            api_key: "sec".to_owned(),
            from: "+15550000001".to_owned(),
            ..AlternativeProviderConfig::default()
        };
        assert!(dispatcher
            .dispatch(&sip_200_fail, "+15551234567", "alert", true)
            .await
            .is_err_and(|e| e.to_string().contains("SIP 503")));

        let sip_502 = AlternativeProviderConfig {
            base_url: format!("{base}/http-502"),
            ..sip_200_fail.clone()
        };
        let sip_502_err = dispatcher
            .dispatch(&sip_502, "+15551234567", "alert", true)
            .await;
        assert!(
            matches!(
                &sip_502_err,
                Err(TelephonyError::Provider {
                    status_code: 502,
                    message,
                    ..
                }) if !message.contains("gateway overloaded")
            ),
            "SipVoiceGateway 502 must redact raw upstream response body, got: {sip_502_err:?}"
        );

        let bad_ca = build_pinned_telephony_client(
            &SsrfPolicy {
                allow_private_networks: true,
                allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
                ..SsrfPolicy::default()
            },
            &format!("{base}/failed-200"),
            Duration::from_secs(2),
            Some(std::ffi::OsStr::new(
                "/nonexistent/ca-bundle-does-not-exist.pem",
            )),
        )
        .await;
        assert!(bad_ca.is_err());

        let custom_ca_pem = AlternativeProviderConfig {
            custom_ca_pem: Some(
                "-----BEGIN CERTIFICATE-----\nINVALID\n-----END CERTIFICATE-----".to_owned(),
            ),
            ..sip_200_fail
        };
        assert!(dispatcher
            .dispatch(&custom_ca_pem, "+15551234567", "alert", true)
            .await
            .is_err());

        srv.abort();
        Ok(())
    }
}
