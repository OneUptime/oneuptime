//! Alternative telephony provider configuration mapping and authenticated
//! delivery-status / answer webhook handlers (`#14109`).
//!
//! Mirrors Node's `Notification/API/SMS.ts`, `Notification/API/Call.ts`, and
//! `Notification/Providers/*/*Callback.ts`:
//! - SMS callbacks: AWS SNS/End User Messaging, Telnyx, Vonage, Plivo, Azure ACS
//!   Event Grid, Sinch.
//! - Call callbacks: Telnyx, Vonage, Plivo answer XML + status, Azure ACS Call
//!   Automation, Sinch Voice (ACE/DICE SVAML), SIP Voice Gateway.

use crate::router::constant_time_str_eq;
use crate::router::stores::ProjectCallSmsConfigRecord;
use crate::voice_sms::{
    sign_sinch_voice_request, AlternativeProviderConfig, TelephonyProviderKind,
};
use aws_lc_rs::{hmac, signature};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use ou_http_kit::is_within_timestamp_tolerance;
use ou_runtime::job_places::WaitsOutside;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::time::Duration;
use subtle::ConstantTimeEq;

/// Fallback Plivo XML matching Node `PlivoDeliveryCallback.ts` (`FALLBACK_PLIVO_XML`).
pub const FALLBACK_PLIVO_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?><Response><Speak>OneUptime alert notification.</Speak><Hangup/></Response>"#;

/// Maximum clock skew accepted on Telnyx Ed25519 webhook timestamps (seconds).
const TELNYX_MAX_SKEW_SECS: i64 = 300;

/// RFC 8410 DER SubjectPublicKeyInfo prefix for a 32-byte Ed25519 public key.
const ED25519_SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

/// Configured Sinch Voice application credentials for `POST /call/sinch-voice-callback`.
#[derive(Clone, Default)]
pub struct SinchVoiceAppSecret {
    pub application_key: String,
    pub application_secret: String,
    pub project_id: Option<String>,
}

impl std::fmt::Debug for SinchVoiceAppSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SinchVoiceAppSecret")
            .field("application_key", &self.application_key)
            .field("application_secret", &"[REDACTED]")
            .field("project_id", &self.project_id)
            .finish()
    }
}

/// Server-level webhook verification secrets for alternative telephony providers (`#14109`).
///
/// Project-level secrets are additionally loaded from `ProjectCallSMSConfig` whenever
/// `state.data_store` is attached.
#[derive(Clone, Default)]
pub struct AltProviderCallbackSecrets {
    pub aws_webhook_verify_tokens: Vec<String>,
    pub telnyx_public_keys: Vec<String>,
    pub vonage_signature_secrets: Vec<String>,
    pub plivo_auth_tokens: Vec<String>,
    pub azure_webhook_secrets: Vec<String>,
    pub sinch_voice_apps: Vec<SinchVoiceAppSecret>,
    pub sip_gateway_secrets: Vec<String>,
}

impl std::fmt::Debug for AltProviderCallbackSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AltProviderCallbackSecrets")
            .field("aws_tokens", &self.aws_webhook_verify_tokens.len())
            .field("telnyx_keys", &self.telnyx_public_keys.len())
            .field("vonage_secrets", &self.vonage_signature_secrets.len())
            .field("plivo_tokens", &self.plivo_auth_tokens.len())
            .field("azure_secrets", &self.azure_webhook_secrets.len())
            .field("sinch_apps", &self.sinch_voice_apps.len())
            .field("sip_secrets", &self.sip_gateway_secrets.len())
            .finish()
    }
}

// ============================================================================
// Provider Type & Config Mapping (ProjectCallSMSConfig / JSON -> AlternativeProviderConfig)
// ============================================================================

/// Parses a Node `CallAndSmsProviderType` or Rust enum string into [`TelephonyProviderKind`].
pub fn parse_telephony_provider_kind(raw: &str) -> Option<TelephonyProviderKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "twilio" => Some(TelephonyProviderKind::Twilio),
        "callandsmsgateway" | "call_and_sms_gateway" | "call-and-sms-gateway" | "gateway" => {
            Some(TelephonyProviderKind::Gateway)
        }
        "customhttp" | "httptemplate" | "http_template" | "http-template" => {
            Some(TelephonyProviderKind::HttpTemplate)
        }
        "telnyx" => Some(TelephonyProviderKind::Telnyx),
        "vonage" | "nexmo" => Some(TelephonyProviderKind::Vonage),
        "plivo" => Some(TelephonyProviderKind::Plivo),
        "awsendusermessaging" | "aws_end_user_messaging" | "aws-end-user-messaging" => {
            Some(TelephonyProviderKind::AwsEndUserMessaging)
        }
        "amazonsns" | "amazon_sns" | "awssns" | "aws_sns" | "aws-sns" => {
            Some(TelephonyProviderKind::AmazonSns)
        }
        "azurecommunicationservices"
        | "azure_communication_services"
        | "azure-communication-services"
        | "azureacs"
        | "azure_acs" => Some(TelephonyProviderKind::AzureAcs),
        "sinch" => Some(TelephonyProviderKind::Sinch),
        "sipvoicegateway" | "sip_voice_gateway" | "sip-voice-gateway" => {
            Some(TelephonyProviderKind::SipVoiceGateway)
        }
        "smpp" => Some(TelephonyProviderKind::Smpp),
        "snpp" => Some(TelephonyProviderKind::Snpp),
        _ => None,
    }
}

/// Canonical Node `CallAndSmsProviderType` string stored in `SmsLog` / `CallLog` / `ProjectCallSMSConfig`.
pub const fn provider_kind_db_name(kind: TelephonyProviderKind) -> &'static str {
    match kind {
        TelephonyProviderKind::Twilio => "Twilio",
        TelephonyProviderKind::Gateway => "CallAndSmsGateway",
        TelephonyProviderKind::HttpTemplate => "CustomHttp",
        TelephonyProviderKind::Telnyx => "Telnyx",
        TelephonyProviderKind::Vonage => "Vonage",
        TelephonyProviderKind::Plivo => "Plivo",
        TelephonyProviderKind::AwsEndUserMessaging => "AwsEndUserMessaging",
        TelephonyProviderKind::AmazonSns => "AmazonSns",
        TelephonyProviderKind::AzureAcs => "AzureCommunicationServices",
        TelephonyProviderKind::Sinch => "Sinch",
        TelephonyProviderKind::SipVoiceGateway => "SipVoiceGateway",
        TelephonyProviderKind::Smpp => "Smpp",
        TelephonyProviderKind::Snpp => "Snpp",
    }
}

/// The provider a configuration is of: Twilio when it names none, as every one was Twilio's
/// before there was a choice.
pub(crate) fn provider_kind_of(config: &ProjectCallSmsConfigRecord) -> TelephonyProviderKind {
    config
        .provider_type
        .as_deref()
        .and_then(parse_telephony_provider_kind)
        .unwrap_or(TelephonyProviderKind::Twilio)
}

/// What the webhooks of a configuration's provider are checked with: the secret it was given for
/// them, never one that only the requests to the provider are made with. None when it has none,
/// and for a provider whose webhooks are checked otherwise or not at all.
pub(crate) fn webhook_secret(config: &ProjectCallSmsConfigRecord) -> Option<String> {
    let secrets = parse_secrets_object(config.provider_secrets.as_deref());
    let secret = |name: &str| read_json_str(&secrets, &[name]);
    match provider_kind_of(config) {
        TelephonyProviderKind::Twilio => config
            .twilio_auth_token
            .clone()
            .filter(|token| !token.trim().is_empty()),
        // A public key is no secret: the Dashboard's form saves it among the settings.
        TelephonyProviderKind::Telnyx => secret("publicKey").or_else(|| {
            let settings = config.provider_config.as_ref().and_then(Value::as_object)?;
            read_json_str(settings, &["publicKey"])
        }),
        TelephonyProviderKind::Vonage => secret("signatureSecret"),
        TelephonyProviderKind::Plivo => secret("authToken"),
        TelephonyProviderKind::AwsEndUserMessaging => secret("webhookVerifyToken"),
        TelephonyProviderKind::AzureAcs => secret("webhookSecret"),
        TelephonyProviderKind::SipVoiceGateway => {
            secret("gatewaySecret").or_else(|| secret("sharedSecret"))
        }
        _ => None,
    }
}

pub(crate) fn read_json_str(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(val) = obj.get(*key) {
            if let Some(s) = val.as_str() {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_owned());
                }
            } else if let Some(inner) = val
                .as_object()
                .and_then(|o| o.get("value"))
                .and_then(Value::as_str)
            {
                let trimmed = inner.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_owned());
                }
            }
        }
    }
    None
}

/// A number of a provider's settings, as Node's `readNumber` read it: a JSON number, or text
/// that is one.
pub(crate) fn read_json_number(obj: &serde_json::Map<String, Value>, key: &str) -> Option<f64> {
    match obj.get(key)? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) if !text.trim().is_empty() => text.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|number| number.is_finite())
}

/// A switch of a provider's settings, as Node's `readBoolean` read it: a JSON boolean, or
/// `true` / `false` written as text.
fn read_json_switch(obj: &serde_json::Map<String, Value>, key: &str) -> Option<bool> {
    match obj.get(key)? {
        Value::Bool(switch) => Some(*switch),
        Value::String(text) => match text.trim().to_ascii_lowercase().as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// The byte a PDU field holds of `number`, as Node's encoder wrote it (`& 0xff`).
fn low_byte(number: f64) -> u8 {
    (number.trunc() as i64 & 0xff) as u8
}

pub(crate) fn parse_secrets_object(raw: Option<&str>) -> serde_json::Map<String, Value> {
    raw.and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn default_provider_base_url(kind: TelephonyProviderKind, region: Option<&str>) -> String {
    match kind {
        TelephonyProviderKind::Telnyx => "https://api.telnyx.com".to_owned(),
        TelephonyProviderKind::Vonage => "https://api.nexmo.com".to_owned(),
        TelephonyProviderKind::Plivo => "https://api.plivo.com".to_owned(),
        TelephonyProviderKind::AwsEndUserMessaging => {
            let r = region.unwrap_or("us-east-1");
            format!("https://sms-voice.{r}.amazonaws.com")
        }
        TelephonyProviderKind::AmazonSns => {
            let r = region.unwrap_or("us-east-1");
            format!("https://sns.{r}.amazonaws.com")
        }
        TelephonyProviderKind::Sinch => {
            let r = region.unwrap_or("us");
            format!("https://{r}.sms.api.sinch.com")
        }
        _ => String::new(),
    }
}

/// Converts a saved `ProjectCallSMSConfig` database row into an [`AlternativeProviderConfig`]
/// ready for [`crate::AlternativeTelephonyDispatcher::dispatch`] (`#14109`).
///
/// Returns `None` when the row is a Twilio config or has no recognized non-Twilio provider type.
pub fn project_call_sms_config_to_alternative_config(
    record: &ProjectCallSmsConfigRecord,
    is_call: bool,
) -> Option<AlternativeProviderConfig> {
    let kind = record
        .provider_type
        .as_deref()
        .and_then(parse_telephony_provider_kind)?;
    if kind == TelephonyProviderKind::Twilio {
        return None;
    }
    let cfg = record
        .provider_config
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let sec = parse_secrets_object(record.provider_secrets.as_deref());
    let config = build_alt_config_from_maps(
        kind,
        &cfg,
        &sec,
        record.twilio_call_voice.as_deref(),
        is_call,
    )?;
    Some(AlternativeProviderConfig {
        webhook_secret: webhook_secret(record),
        ..config
    })
}

/// Parses an inline `customProviderConfig` JSON object from `/sms/send` or `/call/make-call`.
pub fn parse_custom_provider_config(
    body: &Value,
    is_call: bool,
) -> Option<AlternativeProviderConfig> {
    let custom = body
        .get("customProviderConfig")
        .or_else(|| body.get("custom_provider_config"))?
        .as_object()?;
    let provider_type = read_json_str(custom, &["providerType", "provider_type", "kind"])?;
    let kind = parse_telephony_provider_kind(&provider_type)?;
    if kind == TelephonyProviderKind::Twilio {
        return None;
    }
    let cfg = custom
        .get("providerConfig")
        .or_else(|| custom.get("provider_config"))
        .and_then(Value::as_object)
        .unwrap_or(custom);
    let sec = custom
        .get("providerSecrets")
        .or_else(|| custom.get("provider_secrets"))
        .and_then(|v| {
            v.as_object()
                .cloned()
                .or_else(|| v.as_str().map(|s| parse_secrets_object(Some(s))))
        })
        .unwrap_or_else(|| custom.clone());
    let voice = read_json_str(custom, &["callVoice", "call_voice", "voice"]);
    build_alt_config_from_maps(kind, cfg, &sec, voice.as_deref(), is_call)
}

fn build_alt_config_from_maps(
    kind: TelephonyProviderKind,
    cfg: &serde_json::Map<String, Value>,
    sec: &serde_json::Map<String, Value>,
    default_voice: Option<&str>,
    is_call: bool,
) -> Option<AlternativeProviderConfig> {
    let region_or_plan = match kind {
        TelephonyProviderKind::AwsEndUserMessaging | TelephonyProviderKind::AmazonSns => {
            read_json_str(cfg, &["region", "awsRegion", "region_or_plan"])
        }
        TelephonyProviderKind::Telnyx => read_json_str(
            cfg,
            &[
                "texmlApplicationId",
                "connectionId",
                "messagingProfileId",
                "region_or_plan",
            ],
        ),
        TelephonyProviderKind::Sinch => {
            read_json_str(cfg, &["servicePlanId", "region", "region_or_plan"])
        }
        _ => read_json_str(cfg, &["region_or_plan", "region"]),
    };

    let base_url = read_json_str(
        cfg,
        &[
            "baseUrl",
            "base_url",
            "endpoint",
            "gatewayUrl",
            "url",
            "host",
        ],
    )
    .map(|raw| {
        if matches!(
            kind,
            TelephonyProviderKind::Smpp | TelephonyProviderKind::Snpp
        ) && !raw.contains("://")
        {
            let scheme = if kind == TelephonyProviderKind::Smpp {
                "smpp"
            } else {
                "snpp"
            };
            // Node's `readNumber(config, "port") ?? DEFAULT_*_PORT`, held to `isValidPort` as
            // the message is sent: a port that is no integer from 1 to 65535 is written as 0,
            // which the send refuses in Node's words.
            let port = match read_json_number(cfg, "port") {
                None if kind == TelephonyProviderKind::Smpp => 2775,
                None => 444,
                Some(port) if port.fract() == 0.0 && (1.0..=65_535.0).contains(&port) => {
                    port as u64
                }
                Some(_) => 0,
            };
            format!("{scheme}://{raw}:{port}")
        } else {
            raw
        }
    })
    .unwrap_or_else(|| default_provider_base_url(kind, region_or_plan.as_deref()));

    let (api_key, api_secret) = match kind {
        TelephonyProviderKind::Plivo => (
            read_json_str(cfg, &["authId", "auth_id", "api_key"]).unwrap_or_default(),
            read_json_str(sec, &["authToken", "auth_token", "api_secret"]),
        ),
        TelephonyProviderKind::Vonage if is_call => (
            read_json_str(cfg, &["applicationId", "application_id", "api_key"]).unwrap_or_default(),
            read_json_str(
                sec,
                &["privateKey", "privateKeyPem", "private_key", "api_secret"],
            ),
        ),
        TelephonyProviderKind::Vonage => (
            read_json_str(cfg, &["apiKey", "api_key"]).unwrap_or_default(),
            read_json_str(sec, &["apiSecret", "api_secret"]),
        ),
        TelephonyProviderKind::AwsEndUserMessaging | TelephonyProviderKind::AmazonSns => (
            read_json_str(sec, &["accessKeyId", "access_key_id", "api_key"])
                .or_else(|| read_json_str(cfg, &["accessKeyId", "access_key_id"]))
                .unwrap_or_default(),
            read_json_str(sec, &["secretAccessKey", "secret_access_key", "api_secret"]),
        ),
        TelephonyProviderKind::AzureAcs => (
            read_json_str(sec, &["accessKey", "access_key", "api_key"])
                .or_else(|| read_json_str(cfg, &["accessKey", "api_key"]))
                .unwrap_or_default(),
            read_json_str(sec, &["api_secret"]),
        ),
        TelephonyProviderKind::Sinch if is_call => (
            read_json_str(cfg, &["applicationKey", "application_key", "api_key"])
                .unwrap_or_default(),
            read_json_str(
                sec,
                &["applicationSecret", "application_secret", "api_secret"],
            ),
        ),
        TelephonyProviderKind::Sinch => (
            read_json_str(sec, &["apiToken", "api_token", "api_key"]).unwrap_or_default(),
            read_json_str(sec, &["api_secret"]),
        ),
        TelephonyProviderKind::SipVoiceGateway => (
            read_json_str(sec, &["gatewaySecret", "sharedSecret", "secret", "api_key"])
                .unwrap_or_default(),
            None,
        ),
        // The password as it was written, spaces and all (`readRawString`).
        TelephonyProviderKind::Smpp => (
            read_json_str(cfg, &["systemId", "system_id", "username", "api_key"])
                .unwrap_or_default(),
            sec.get("password")
                .and_then(Value::as_str)
                .filter(|password| !password.is_empty())
                .map(str::to_owned)
                .or_else(|| read_json_str(sec, &["password", "api_secret"])),
        ),
        // The password as it was written, spaces and all (`readRawString`).
        TelephonyProviderKind::Snpp => (
            read_json_str(cfg, &["loginId", "login_id", "username", "api_key"]).unwrap_or_default(),
            sec.get("password")
                .and_then(Value::as_str)
                .filter(|password| !password.is_empty())
                .map(str::to_owned)
                .or_else(|| read_json_str(sec, &["password", "api_secret"])),
        ),
        _ => (
            read_json_str(sec, &["apiKey", "api_key", "authToken", "secret"])
                .or_else(|| read_json_str(cfg, &["apiKey", "api_key"]))
                .unwrap_or_default(),
            read_json_str(sec, &["apiSecret", "api_secret", "authToken"]),
        ),
    };

    let from = read_json_str(
        cfg,
        &[
            "fromNumber",
            "from_number",
            "from",
            "smsFrom",
            "sms_from",
            "callerId",
            "caller_id",
        ],
    )
    .unwrap_or_default();
    let voice = read_json_str(cfg, &["callVoice", "call_voice", "voice"])
        .or_else(|| default_voice.map(str::to_owned));
    let locale = read_json_str(
        cfg,
        &["locale", "language", "voiceLanguage", "voice_language"],
    );
    let body_template = read_json_str(cfg, &["bodyTemplate", "body_template"]);
    let status_callback_url = read_json_str(cfg, &["statusCallbackUrl", "status_callback_url"]);
    let answer_url = read_json_str(cfg, &["answerUrl", "answer_url"]);
    let use_tls = cfg
        .get("useTls")
        .or_else(|| cfg.get("use_tls"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let timeout_ms = cfg
        .get("timeoutMs")
        .or_else(|| cfg.get("timeout_ms"))
        .and_then(Value::as_u64);
    let mut custom_ca_pem = read_json_str(cfg, &["customCaPem", "custom_ca_pem"]);
    let mut reject_unauthorized = cfg
        .get("rejectUnauthorized")
        .or_else(|| cfg.get("reject_unauthorized"))
        .and_then(Value::as_bool);
    let mut use_tls = use_tls;
    let mut from = from;
    let mut smpp = crate::smpp_snpp::SmppSettings::default();
    let mut snpp = crate::smpp_snpp::SnppSettings::default();
    if kind == TelephonyProviderKind::Snpp {
        // `SnppSmsProvider.sendSms`: the CA among the secrets first, switches and numbers
        // written as text too; below zero is no wait at all, as Node's timers took it.
        custom_ca_pem = read_json_str(sec, &["customCaPem", "custom_ca_pem"]).or(custom_ca_pem);
        reject_unauthorized = read_json_switch(cfg, "rejectUnauthorized").or(reject_unauthorized);
        use_tls = read_json_switch(cfg, "useTls").unwrap_or(use_tls);
        snpp = crate::smpp_snpp::SnppSettings {
            use_multi_line_data: read_json_switch(cfg, "useMultiLineData").unwrap_or(false),
            timeout_ms: read_json_number(cfg, "timeoutMs").map(|ms| ms.max(0.0) as u64),
        };
    }
    if kind == TelephonyProviderKind::Smpp {
        // `SmppSmsProvider.sendSms`: the sender as `sourceAddr` (the API's) or `fromNumber` (the
        // dashboard's), the CA among the secrets first, switches written as text too.
        if let Some(source) = read_json_str(cfg, &["sourceAddr", "source_addr"]) {
            from = source;
        }
        custom_ca_pem = read_json_str(sec, &["customCaPem", "custom_ca_pem"]).or(custom_ca_pem);
        reject_unauthorized = read_json_switch(cfg, "rejectUnauthorized").or(reject_unauthorized);
        use_tls = read_json_switch(cfg, "useTls").unwrap_or(use_tls);
        smpp = crate::smpp_snpp::SmppSettings {
            system_type: read_json_str(cfg, &["systemType", "system_type"]).unwrap_or_default(),
            bind_mode: read_json_str(cfg, &["bindMode", "bind_mode"]),
            // Below zero is no wait at all, as Node's timers took it.
            enquire_link_interval_ms: read_json_number(cfg, "enquireLinkIntervalMs")
                .map(|ms| ms.max(0.0) as u64),
            response_timeout_ms: read_json_number(cfg, "responseTimeoutMs")
                .map(|ms| ms.max(0.0) as u64),
            source_addr_ton: read_json_number(cfg, "sourceAddrTon").map(low_byte),
            source_addr_npi: read_json_number(cfg, "sourceAddrNpi").map(low_byte),
            dest_addr_ton: read_json_number(cfg, "destAddrTon").map(low_byte),
            dest_addr_npi: read_json_number(cfg, "destAddrNpi").map(low_byte),
        };
    }
    let sip_override = if kind == TelephonyProviderKind::SipVoiceGateway {
        let mut sip = serde_json::Map::new();
        if let Some(host) = read_json_str(cfg, &["sipPbxHost", "sip_pbx_host"]) {
            sip.insert("pbxHost".to_owned(), Value::String(host));
        }
        if let Some(port) = cfg
            .get("sipPbxPort")
            .or_else(|| cfg.get("sip_pbx_port"))
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
            })
        {
            sip.insert("pbxPort".to_owned(), Value::from(port));
        }
        if let Some(transport) = read_json_str(cfg, &["sipTransport", "sip_transport"]) {
            sip.insert("transport".to_owned(), Value::String(transport));
        }
        if let Some(domain) = read_json_str(cfg, &["sipDomain", "sip_domain"]) {
            sip.insert("domain".to_owned(), Value::String(domain));
        }
        if let Some(username) = read_json_str(cfg, &["sipUsername", "sip_username"]) {
            sip.insert("username".to_owned(), Value::String(username));
        }
        if let Some(password) = read_json_str(sec, &["sipPassword", "sip_password"]) {
            sip.insert("password".to_owned(), Value::String(password));
        }
        if !from.is_empty() {
            sip.insert("fromNumber".to_owned(), Value::String(from.clone()));
        }
        if sip.is_empty() {
            None
        } else {
            Some(Value::Object(sip))
        }
    } else {
        None
    };

    Some(AlternativeProviderConfig {
        kind,
        base_url,
        api_key,
        api_secret,
        from,
        region_or_plan,
        body_template,
        status_callback_url,
        answer_url,
        voice,
        locale,
        use_tls,
        call_id: None,
        actions: None,
        dtmf_gather: None,
        sip_override,
        timeout_ms,
        custom_ca_pem,
        reject_unauthorized,
        smpp,
        snpp,
        webhook_secret: None,
        is_sensitive: false,
    })
}

/// Builds the public status-callback URL for an outbound message dispatched via an alternative provider.
pub fn alt_provider_status_callback_url(
    public_base_url: &str,
    kind: TelephonyProviderKind,
    log_id: &str,
    token: &str,
    is_call: bool,
) -> Option<String> {
    let base = public_base_url.trim_end_matches('/');
    if base.is_empty() {
        return None;
    }
    let path = match (kind, is_call) {
        (TelephonyProviderKind::Gateway, false) => {
            format!("/notification/call-and-sms-gateway/status-callback/sms/{log_id}/{token}")
        }
        (TelephonyProviderKind::Gateway, true) => {
            format!("/notification/call-and-sms-gateway/status-callback/call/{log_id}/{token}")
        }
        (TelephonyProviderKind::Telnyx, false) => {
            format!("/notification/sms/telnyx-status-callback/{log_id}/{token}")
        }
        (TelephonyProviderKind::Telnyx, true) => {
            format!("/notification/call/telnyx-status-callback/{log_id}/{token}")
        }
        (TelephonyProviderKind::Vonage, false) => {
            format!("/notification/sms/vonage-status-callback/{log_id}/{token}")
        }
        (TelephonyProviderKind::Vonage, true) => {
            format!("/notification/call/vonage-status-callback/{log_id}/{token}")
        }
        (TelephonyProviderKind::Plivo, false) => {
            format!("/notification/sms/plivo-status-callback/{log_id}/{token}")
        }
        (TelephonyProviderKind::Plivo, true) => {
            format!("/notification/call/plivo-status-callback/{log_id}/{token}")
        }
        (TelephonyProviderKind::AzureAcs, true) => {
            format!("/notification/call/azure-acs-events/{log_id}/{token}")
        }
        (TelephonyProviderKind::Sinch, false) => {
            format!("/notification/sms/sinch-status-callback/{log_id}/{token}")
        }
        (TelephonyProviderKind::Sinch, true) => {
            "/notification/call/sinch-voice-callback".to_owned()
        }
        (TelephonyProviderKind::SipVoiceGateway, true) => {
            format!("/notification/call/sip-status-callback/{log_id}/{token}")
        }
        _ => return None,
    };
    Some(format!("{base}{path}"))
}

// ============================================================================
// Pure-Rust Cryptographic Signature Verifiers
// ============================================================================

/// Parses a Telnyx Ed25519 public key from either raw 32-byte Base64, 44-byte SPKI DER Base64,
/// or PEM-encoded `-----BEGIN PUBLIC KEY-----` (`TelnyxWebhookSignature.ts`).
pub fn decode_telnyx_ed25519_public_key(raw_key: &str) -> Option<[u8; 32]> {
    let trimmed = raw_key.trim();
    if trimmed.is_empty() {
        return None;
    }
    let decoded = if trimmed.contains("BEGIN PUBLIC KEY") {
        let body: String = trimmed
            .lines()
            .filter(|line| !line.trim().starts_with("-----"))
            .collect();
        STANDARD.decode(body.as_bytes()).ok()?
    } else {
        STANDARD.decode(trimmed.as_bytes()).ok()?
    };
    if decoded.len() == 32 {
        let mut out = [0u8; 32];
        out.copy_from_slice(&decoded);
        return Some(out);
    }
    if decoded.len() == 44 && decoded.starts_with(&ED25519_SPKI_PREFIX) {
        let mut out = [0u8; 32];
        out.copy_from_slice(&decoded[12..44]);
        return Some(out);
    }
    None
}

/// Verifies a Telnyx Ed25519 webhook signature over `"{timestamp}|{raw_body}"` within ±300s
/// (`TelnyxWebhookSignature.verifyTelnyxWebhookSignature`).
pub fn verify_telnyx_webhook_signature(
    public_key_raw: &str,
    timestamp_header: Option<&str>,
    signature_header: Option<&str>,
    raw_body: &[u8],
    now_epoch_secs: i64,
) -> bool {
    let Some(pub_bytes) = decode_telnyx_ed25519_public_key(public_key_raw) else {
        return false;
    };
    let ts_str = timestamp_header.unwrap_or("").trim();
    let Ok(ts) = ts_str.parse::<i64>() else {
        return false;
    };
    if !is_within_timestamp_tolerance(now_epoch_secs, ts, TELNYX_MAX_SKEW_SECS) {
        return false;
    }
    let sig_b64 = signature_header.unwrap_or("").trim();
    let Ok(sig_bytes) = STANDARD.decode(sig_b64.as_bytes()) else {
        return false;
    };
    if sig_bytes.len() != 64 {
        return false;
    }
    let mut msg = Vec::with_capacity(ts_str.len() + 1 + raw_body.len());
    msg.extend_from_slice(ts_str.as_bytes());
    msg.push(b'|');
    msg.extend_from_slice(raw_body);
    let key = signature::UnparsedPublicKey::new(&signature::ED25519, &pub_bytes);
    key.verify(&msg, &sig_bytes).is_ok()
}

/// Whether Vonage sent a webhook: its `Authorization` is an HS256 JWT signed with the account's
/// signature secret, not expired, and made for this very body
/// (`VonageAuth.verifyVonageWebhookJwt`).
///
/// `payload_hash` is the SHA-256 of the body, in hex. Vonage always sends it with a body, so a
/// token that lacks it does not vouch for one: it may be another webhook's, sent again with a
/// body of the sender's own.
pub fn verify_vonage_webhook_jwt(
    authorization_header: Option<&str>,
    signature_secret: &str,
    raw_body: &[u8],
    now_epoch_secs: i64,
) -> bool {
    let secret = signature_secret.trim();
    let header = authorization_header.unwrap_or("").trim();
    if secret.is_empty() || header.is_empty() {
        return false;
    }
    let token = match header.get(..7) {
        Some(scheme) if scheme.eq_ignore_ascii_case("bearer ") => header[7..].trim(),
        _ => header,
    };
    let mut parts = token.split('.');
    let (Some(h_b64), Some(p_b64), Some(s_b64), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let json_part = |part: &str| -> Option<Value> {
        let decoded = URL_SAFE_NO_PAD.decode(part.trim_end_matches('=')).ok()?;
        serde_json::from_slice(&decoded).ok()
    };
    if json_part(h_b64).is_none_or(|header| header["alg"] != "HS256") {
        return false;
    }
    let Ok(received_sig) = URL_SAFE_NO_PAD.decode(s_b64.trim_end_matches('=')) else {
        return false;
    };
    let signing_input = format!("{h_b64}.{p_b64}");
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let expected_sig = hmac::sign(&key, signing_input.as_bytes());
    if !bool::from(received_sig.as_slice().ct_eq(expected_sig.as_ref())) {
        return false;
    }
    let Some(claims) = json_part(p_b64) else {
        return false;
    };
    let not_expired = match &claims["exp"] {
        Value::Null => true,
        exp => exp
            .as_f64()
            .is_some_and(|exp| exp >= (now_epoch_secs - 30) as f64),
    };
    let made_for_body = match &claims["payload_hash"] {
        Value::Null => raw_body.is_empty(),
        Value::String(claimed) => constant_time_str_eq(
            &hex::encode(Sha256::digest(raw_body)),
            &claimed.trim().to_ascii_lowercase(),
        ),
        _ => false,
    };
    not_expired && made_for_body
}

/// Verifies a Sinch Voice callback HMAC-SHA256 `Authorization: Application {key}:{sig}` header
/// (`SinchAuth.verifySinchVoiceCallbackSignature`).
#[allow(clippy::too_many_arguments)]
pub fn verify_sinch_voice_callback_signature(
    method: &str,
    path: &str,
    raw_body: &str,
    content_type: &str,
    timestamp_header: Option<&str>,
    authorization_header: Option<&str>,
    application_key: &str,
    application_secret: &str,
) -> bool {
    let auth = authorization_header.unwrap_or("").trim();
    let ts = timestamp_header.unwrap_or("").trim();
    if !auth.starts_with("Application ") || ts.is_empty() {
        return false;
    }
    let Ok((expected_auth, _)) = sign_sinch_voice_request(
        method,
        path,
        raw_body,
        content_type,
        application_key,
        application_secret,
        ts,
    ) else {
        return false;
    };
    constant_time_str_eq(auth, &expected_auth)
}

/// Validates an AWS SNS `SubscribeURL` (`https://sns.<region>.amazonaws.com[.cn]/...`).
pub fn is_valid_aws_sns_subscribe_url(raw_url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(raw_url.trim()) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let lower = host.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("sns.") else {
        return false;
    };
    let region = rest
        .strip_suffix(".amazonaws.com")
        .or_else(|| rest.strip_suffix(".amazonaws.com.cn"));
    let Some(region) = region else {
        return false;
    };
    let segments: Vec<&str> = region.split('-').collect();
    match segments.as_slice() {
        [country, dir, num] => {
            country.len() == 2
                && country.bytes().all(|b| b.is_ascii_lowercase())
                && (2..=12).contains(&dir.len())
                && dir.bytes().all(|b| b.is_ascii_lowercase())
                && (1..=2).contains(&num.len())
                && num.bytes().all(|b| b.is_ascii_digit())
        }
        [country, gov, dir, num] => {
            country.len() == 2
                && country.bytes().all(|b| b.is_ascii_lowercase())
                && *gov == "gov"
                && (2..=12).contains(&dir.len())
                && dir.bytes().all(|b| b.is_ascii_lowercase())
                && (1..=2).contains(&num.len())
                && num.bytes().all(|b| b.is_ascii_digit())
        }
        _ => false,
    }
}

// ============================================================================
// Status Mappers (100% Node Parity)
// ============================================================================

pub fn map_aws_sms_status(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "TEXT_DELIVERED" | "SUCCESS" => Some("Delivered"),
        "TEXT_UNREACHABLE"
        | "TEXT_BLOCKED"
        | "TEXT_CARRIER_BLOCKED"
        | "TEXT_CARRIER_UNREACHABLE"
        | "TEXT_SPAM"
        | "TEXT_TTL_EXPIRED"
        | "TEXT_INVALID"
        | "TEXT_INVALID_MESSAGE"
        | "TEXT_PROTECT_BLOCKED" => Some("Undelivered"),
        "TEXT_UNKNOWN" | "FAILURE" | "FAILED" => Some("Failed"),
        "TEXT_QUEUED" | "TEXT_SENT" | "TEXT_PENDING" => Some("Sent"),
        _ => None,
    }
}

pub fn map_telnyx_sms_status(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "delivered" => Some("Delivered"),
        "delivery_failed" | "delivery_unconfirmed" | "undelivered" => Some("Undelivered"),
        "sending_failed" | "failed" => Some("Failed"),
        "queued" | "sending" | "sent" => Some("Sent"),
        _ => None,
    }
}

pub fn map_telnyx_call_status(call_status: &str, answered_by: &str) -> Option<&'static str> {
    match answered_by.trim().to_ascii_lowercase().as_str() {
        "machine_start"
        | "machine_end_beep"
        | "machine_end_silence"
        | "machine_end_other"
        | "fax" => return Some("Voicemail"),
        _ => {}
    }
    match call_status.trim().to_ascii_lowercase().as_str() {
        "completed" | "answered" | "call.hangup" => Some("Success"),
        "no-answer" | "no_answer" => Some("Missed Call"),
        "busy" => Some("Busy"),
        "failed" | "canceled" => Some("Error"),
        _ => None,
    }
}

pub fn map_vonage_sms_status(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "delivered" => Some("Delivered"),
        "expired" | "rejected" | "undeliverable" => Some("Undelivered"),
        "failed" | "unknown" => Some("Failed"),
        "accepted" | "buffered" | "submitted" => Some("Sent"),
        _ => None,
    }
}

pub fn map_vonage_call_status(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        // Node #13497: "answered" is mid-call, not an end; "completed" or "machine" ends it.
        "completed" => Some("Success"),
        "machine" => Some("Voicemail"),
        "timeout" | "unanswered" => Some("Missed Call"),
        "busy" => Some("Busy"),
        "failed" | "rejected" | "cancelled" | "canceled" => Some("Error"),
        _ => None,
    }
}

pub fn map_plivo_sms_status(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "delivered" => Some("Delivered"),
        "undelivered" | "rejected" => Some("Undelivered"),
        "failed" => Some("Failed"),
        "queued" | "sent" => Some("Sent"),
        _ => None,
    }
}

pub fn map_plivo_call_status(call_status: &str, machine: &str) -> Option<&'static str> {
    if machine.trim().eq_ignore_ascii_case("true") {
        return Some("Voicemail");
    }
    match call_status.trim().to_ascii_lowercase().as_str() {
        "completed" | "in-progress" | "answered" => Some("Success"),
        "no-answer" | "timeout" => Some("Missed Call"),
        "busy" => Some("Busy"),
        "failed" | "cancel" | "canceled" => Some("Error"),
        _ => None,
    }
}

pub fn map_azure_sms_status(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "delivered" => Some("Delivered"),
        "expired" | "optedout" | "undeliverable" => Some("Undelivered"),
        "failed" => Some("Failed"),
        "pending" | "accepted" => Some("Sent"),
        _ => None,
    }
}

pub fn map_azure_call_event_status(event_type: &str) -> Option<&'static str> {
    match event_type.trim() {
        "Microsoft.Communication.CallDisconnected" | "Microsoft.Communication.PlayCompleted" => {
            Some("Success")
        }
        "Microsoft.Communication.CreateCallFailed" | "Microsoft.Communication.PlayFailed" => {
            Some("Error")
        }
        "Microsoft.Communication.CallConnected" => Some("Calling"),
        _ => None,
    }
}

pub fn map_sinch_sms_status(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "delivered" => Some("Delivered"),
        "expired" | "rejected" | "aborted" | "cancelled" | "deleted" => Some("Undelivered"),
        "failed" | "unknown" => Some("Failed"),
        "queued" | "dispatched" => Some("Sent"),
        _ => None,
    }
}

pub fn map_sinch_dice_outcome(result: &str, reason: &str) -> Option<&'static str> {
    let res = result.trim().to_ascii_uppercase();
    let rsn = reason.trim().to_ascii_uppercase();
    if res == "ANSWERED" || rsn == "CALLEEHANGUP" || rsn == "CALLERHANGUP" {
        return Some("Success");
    }
    if res == "BUSY" {
        return Some("Busy");
    }
    if res == "NOANSWER" || rsn == "TIMEOUT" {
        return Some("Missed Call");
    }
    if res == "FAILED" || res == "DENIED" || res == "N/A" {
        return Some("Error");
    }
    None
}

pub fn map_sip_voice_gateway_outcome(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "answered" | "completed" | "success" => Some("Success"),
        "busy" => Some("Busy"),
        "no-answer" | "no_answer" | "timeout" | "missed" => Some("Missed Call"),
        "failed" | "error" | "rejected" => Some("Error"),
        _ => None,
    }
}

/// Returns true when a `CallLog.status` is still pre-outcome and safe to transition
/// (`Queued`, `Calling`, `Ringing`, `In Progress`, `Sent`, or empty).
/// Once a final status (`Success`, `Busy`, `Missed Call`, `Voicemail`, `Error`, `Failed`,
/// `Canceled`) is recorded, late callbacks must not overwrite it (`#14454` Finding 2).
pub fn is_call_status_before_outcome(existing: Option<&str>) -> bool {
    matches!(
        existing.map(str::trim),
        None | Some("")
            | Some("Queued")
            | Some("Calling")
            | Some("Ringing")
            | Some("In Progress")
            | Some("Sent")
    )
}

/// Maps an SMS delivery outcome to a `UserOnCallLogTimeline` `(status, message)` when failed/undelivered.
pub fn timeline_outcome_for_sms_status(status: &str) -> Option<(&'static str, &'static str)> {
    match status.trim() {
        "Undelivered" => Some(("Error", "SMS was undelivered by carrier.")),
        "Failed" | "Error" => Some(("Error", "SMS delivery failed.")),
        _ => None,
    }
}

/// Maps a call delivery outcome to a `UserOnCallLogTimeline` `(status, message)` when unanswered/failed.
pub fn timeline_outcome_for_call_status(status: &str) -> Option<(&'static str, &'static str)> {
    match status.trim() {
        "Busy" => Some(("Not Answered", "Call was busy.")),
        "Missed Call" => Some(("Not Answered", "Call was not answered.")),
        "Voicemail" => Some(("Not Answered", "Call was answered by voicemail.")),
        "Error" | "Failed" => Some(("Error", "Call failed.")),
        _ => None,
    }
}

/// Maps an Azure ACS DTMF tone string (`"one"`, `"two"`, `"three"`, or digit) to a keypad digit.
pub fn map_azure_dtmf_tone(tone: &str) -> Option<&'static str> {
    match tone.trim().to_ascii_lowercase().as_str() {
        "one" | "1" => Some("1"),
        "two" | "2" => Some("2"),
        "three" | "3" => Some("3"),
        _ => None,
    }
}

/// Confirms an AWS SNS `SubscriptionConfirmation` by issuing a non-redirecting HTTPS GET
/// to the validated `SubscribeURL` (`#14455` Finding 5).
pub async fn confirm_aws_sns_subscription(subscribe_url: &str) -> bool {
    let Ok(client) = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
    else {
        return false;
    };
    match client.get(subscribe_url).send().outside().await {
        Ok(resp) => resp.status().is_success(),
        Err(_) => false,
    }
}

mod handlers;

pub use handlers::{
    apply_smpp_delivery_receipt, handle_aws_sms_status_callback, handle_azure_acs_call_events,
    handle_azure_acs_sms_events, handle_plivo_answer_webhook, handle_plivo_call_status_callback,
    handle_plivo_sms_status_callback, handle_sinch_sms_status_callback,
    handle_sinch_voice_callback, handle_sip_voice_gateway_status_callback,
    handle_telnyx_call_status_callback, handle_telnyx_sms_status_callback,
    handle_vonage_call_status_callback, handle_vonage_sms_status_callback,
    sip_voice_gateway_status_message, StoreSmppReceipts,
};

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::signature::KeyPair;
    use ou_delivery_ledger::DeliveryConfig;
    use serde_json::json;

    /// A report that came in on the project's own account counts on it, as Node's
    /// `resolveAuthorizedAwsAccount` picked it first; else on the server's own.
    #[test]
    fn a_report_counts_on_the_project_s_own_account_when_it_matched() {
        let project = "6f1c-project";
        let both = [None, Some(project.to_uppercase())];
        assert_eq!(
            handlers::config_of_accounts(&both, Some(project)),
            DeliveryConfig::Project
        );
        let servers = [None, Some("another-project".to_string())];
        assert_eq!(
            handlers::config_of_accounts(&servers, Some(project)),
            DeliveryConfig::Server
        );
        assert_eq!(
            handlers::config_of_accounts(&both, None),
            DeliveryConfig::Server
        );
    }

    #[test]
    fn telnyx_webhook_timestamp_overflow_never_panics_or_bypasses_replay_window() {
        let pkcs8 =
            signature::Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new());
        assert!(pkcs8.is_ok(), "failed to generate Ed25519 key");
        let Ok(pkcs8) = pkcs8 else {
            return;
        };
        let key_pair = signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref());
        assert!(key_pair.is_ok(), "failed to parse Ed25519 key");
        let Ok(key_pair) = key_pair else {
            return;
        };
        let pub_b64 = STANDARD.encode(key_pair.public_key().as_ref());
        let body = br#"{"data":{"event_type":"message.finalized"}}"#;
        let now = 1_700_000_000_i64;

        // Valid timestamp succeeds.
        let valid_ts = now.to_string();
        let mut msg = format!("{valid_ts}|").into_bytes();
        msg.extend_from_slice(body);
        let valid_sig = STANDARD.encode(key_pair.sign(&msg).as_ref());
        assert!(verify_telnyx_webhook_signature(
            &pub_b64,
            Some(&valid_ts),
            Some(&valid_sig),
            body,
            now
        ));

        // Extreme / wrapping timestamps must return false without panicking even with a valid signature.
        for bad_ts in [
            i64::MIN,
            i64::MAX,
            now.wrapping_sub(i64::MIN),
            now.wrapping_add(i64::MIN),
            now - TELNYX_MAX_SKEW_SECS - 1,
            now + TELNYX_MAX_SKEW_SECS + 1,
        ] {
            let ts_str = bad_ts.to_string();
            let mut bad_msg = format!("{ts_str}|").into_bytes();
            bad_msg.extend_from_slice(body);
            let bad_sig = STANDARD.encode(key_pair.sign(&bad_msg).as_ref());
            assert!(
                !verify_telnyx_webhook_signature(
                    &pub_b64,
                    Some(&ts_str),
                    Some(&bad_sig),
                    body,
                    now
                ),
                "expected timestamp {bad_ts} to be rejected"
            );
        }
    }

    /// A Vonage webhook's `Authorization` with these claims, signed with `secret`.
    fn vonage_authorization(claims: &str, secret: &str) -> String {
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256","typ":"JWT"}"#);
        let input = format!("{header}.{}", URL_SAFE_NO_PAD.encode(claims));
        let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
        let signature = URL_SAFE_NO_PAD.encode(hmac::sign(&key, input.as_bytes()).as_ref());
        format!("Bearer {input}.{signature}")
    }

    const NOW: i64 = 1_700_000_000;

    #[test]
    fn a_vonage_token_vouches_for_the_body_it_was_made_for_alone() {
        let body = br#"{"uuid":"call-1","status":"answered"}"#;
        let hash = hex::encode(Sha256::digest(body));
        let accepted = |claims: Value, body: &[u8]| {
            let authorization = vonage_authorization(&claims.to_string(), "secret");
            verify_vonage_webhook_jwt(Some(&authorization), "secret", body, NOW)
        };
        assert!(accepted(json!({ "payload_hash": hash }), body));
        let written_otherwise = format!(" {} ", hash.to_uppercase());
        assert!(accepted(json!({ "payload_hash": written_otherwise }), body));

        // Another body under the same token.
        for other in [&b"{}"[..], b"", br#"{"uuid":"call-2","status":"answered"}"#] {
            assert!(!accepted(json!({ "payload_hash": hash }), other));
        }
        // A token that says nothing of the body, or says it wrong.
        for claims in [
            json!({ "iat": NOW, "api_key": "abcd1234" }),
            json!({ "payload_hash": null }),
            json!({ "payload_hash": "" }),
            json!({ "payload_hash": &hash[..63] }),
            json!({ "payload_hash": [hash.clone()] }),
            json!({ "payload_hash": true }),
            json!([]),
        ] {
            assert!(!accepted(claims.clone(), body), "{claims}");
        }

        // A request without a body, as a GET is, has nothing to hash.
        assert!(accepted(json!({ "iat": NOW }), b""));
        let of_nothing = hex::encode(Sha256::digest(b""));
        assert!(accepted(json!({ "payload_hash": of_nothing }), b""));
    }

    #[test]
    fn a_vonage_token_is_refused_when_it_is_malformed_expired_or_another_account_s() {
        let body = b"{}";
        let hash = hex::encode(Sha256::digest(body));
        let verified = |authorization: &str, secret: &str| {
            verify_vonage_webhook_jwt(Some(authorization), secret, body, NOW)
        };
        let genuine = vonage_authorization(&json!({ "payload_hash": hash }).to_string(), "secret");
        let token = genuine.trim_start_matches("Bearer ").to_owned();
        for as_sent in [genuine.clone(), token.clone(), format!("bearer  {token} ")] {
            assert!(verified(&as_sent, " secret "), "{as_sent}");
        }

        assert!(!verify_vonage_webhook_jwt(None, "secret", body, NOW));
        for secret in ["", " ", "another-secret", "secre"] {
            assert!(!verified(&genuine, secret), "{secret:?}");
        }
        let (unsigned, signature) = token.rsplit_once('.').unwrap_or_default();
        for malformed in [
            String::new(),
            "Bearer ".to_owned(),
            "Bearer é.é.é".to_owned(),
            unsigned.to_owned(),
            format!("{unsigned}."),
            format!("{unsigned}.{}", &signature[1..]),
            format!("{unsigned}.***"),
            format!("{token}.{signature}"),
        ] {
            assert!(!verified(&malformed, "secret"), "{malformed:?}");
        }

        // Signed right, but by its own word with something else.
        for header in [r#"{"alg":"none"}"#, r#"{"alg":"HS512"}"#, "{}", "HS256"] {
            let claims = json!({ "payload_hash": hash }).to_string();
            let input = format!(
                "{}.{}",
                URL_SAFE_NO_PAD.encode(header),
                URL_SAFE_NO_PAD.encode(claims)
            );
            let key = hmac::Key::new(hmac::HMAC_SHA256, b"secret");
            let signature = URL_SAFE_NO_PAD.encode(hmac::sign(&key, input.as_bytes()).as_ref());
            assert!(
                !verified(&format!("{input}.{signature}"), "secret"),
                "{header}"
            );
        }

        for (exp, accepted) in [
            (json!(NOW + 60), true),
            (json!(NOW - 30), true),
            (json!(NOW as f64 - 29.5), true),
            (Value::Null, true),
            (json!(NOW - 31), false),
            (json!(NOW as f64 - 30.5), false),
            (json!((NOW + 60).to_string()), false),
        ] {
            let claims = json!({ "payload_hash": hash, "exp": exp }).to_string();
            let authorization = vonage_authorization(&claims, "secret");
            assert_eq!(verified(&authorization, "secret"), accepted, "{exp}");
        }
    }

    #[test]
    fn debug_redaction_provider_names_config_builders_and_status_mappers() {
        let sinch_app = SinchVoiceAppSecret {
            application_key: "app-key-1".to_owned(),
            application_secret: "top-secret-val".to_owned(),
            project_id: Some("proj-1".to_owned()),
        };
        let sinch_dbg = format!("{sinch_app:?}");
        assert!(sinch_dbg.contains("app-key-1"));
        assert!(sinch_dbg.contains("[REDACTED]"));
        assert!(!sinch_dbg.contains("top-secret-val"));

        let secrets_dbg = format!("{:?}", AltProviderCallbackSecrets::default());
        assert!(secrets_dbg.contains("AltProviderCallbackSecrets"));
        assert!(secrets_dbg.contains("sinch_apps: 0"));

        // Every provider_kind_db_name and default_provider_base_url branch
        let all_kinds = [
            TelephonyProviderKind::Twilio,
            TelephonyProviderKind::Gateway,
            TelephonyProviderKind::HttpTemplate,
            TelephonyProviderKind::Telnyx,
            TelephonyProviderKind::Vonage,
            TelephonyProviderKind::Plivo,
            TelephonyProviderKind::AwsEndUserMessaging,
            TelephonyProviderKind::AmazonSns,
            TelephonyProviderKind::AzureAcs,
            TelephonyProviderKind::Sinch,
            TelephonyProviderKind::SipVoiceGateway,
            TelephonyProviderKind::Smpp,
            TelephonyProviderKind::Snpp,
        ];
        for kind in all_kinds {
            assert!(!provider_kind_db_name(kind).is_empty());
            let _ = default_provider_base_url(kind, Some("eu-west-1"));
        }
        assert!(
            default_provider_base_url(TelephonyProviderKind::AwsEndUserMessaging, None)
                .contains("us-east-1")
        );
        assert!(
            default_provider_base_url(TelephonyProviderKind::AmazonSns, None).contains("us-east-1")
        );
        assert!(
            default_provider_base_url(TelephonyProviderKind::Sinch, None)
                .contains("us.sms.api.sinch.com")
        );

        // read_json_str wrapped {"value": "..."} and read_json_switch/number edge cases
        let mut map = serde_json::Map::new();
        map.insert("wrapped".to_owned(), json!({ "value": "  unwrapped  " }));
        map.insert("blank_wrapped".to_owned(), json!({ "value": "   " }));
        map.insert("sw_true".to_owned(), json!("TRUE"));
        map.insert("sw_false".to_owned(), json!("false"));
        map.insert("sw_bad".to_owned(), json!("maybe"));
        map.insert("sw_num".to_owned(), json!(1));
        assert_eq!(
            read_json_str(&map, &["wrapped"]).as_deref(),
            Some("unwrapped")
        );
        assert_eq!(read_json_str(&map, &["blank_wrapped"]), None);
        assert_eq!(read_json_switch(&map, "sw_true"), Some(true));
        assert_eq!(read_json_switch(&map, "sw_false"), Some(false));
        assert_eq!(read_json_switch(&map, "sw_bad"), None);
        assert_eq!(read_json_switch(&map, "sw_num"), None);

        // project_call_sms_config_to_alternative_config across Vonage (SMS & Call), AWS EUM,
        // Amazon SNS, Azure ACS, Sinch (SMS & Call), SipVoiceGateway, SMPP, SNPP (invalid port -> 0)
        let make_rec = |ptype: &str, cfg: Value, sec: Value| ProjectCallSmsConfigRecord {
            id: "c1".to_owned(),
            project_id: "p1".to_owned(),
            provider_type: Some(ptype.to_owned()),
            twilio_account_sid: None,
            twilio_auth_token: None,
            twilio_primary_phone_number: None,
            twilio_call_voice: Some("Polly.Joanna".to_owned()),
            provider_config: Some(cfg),
            provider_secrets: Some(sec.to_string()),
        };

        let von_call = project_call_sms_config_to_alternative_config(
            &make_rec(
                "Vonage",
                json!({ "applicationId": "app-1", "fromNumber": "+15551110000" }),
                json!({ "privateKeyPem": "PEM" }),
            ),
            true,
        );
        assert_eq!(von_call.as_ref().map(|c| c.api_key.as_str()), Some("app-1"));

        let von_sms = project_call_sms_config_to_alternative_config(
            &make_rec(
                "Vonage",
                json!({ "apiKey": "vk", "fromNumber": "+15551110000" }),
                json!({ "apiSecret": "vs" }),
            ),
            false,
        );
        assert_eq!(von_sms.as_ref().map(|c| c.api_key.as_str()), Some("vk"));

        let aws_eum = project_call_sms_config_to_alternative_config(
            &make_rec(
                "AwsEndUserMessaging",
                json!({ "region": "us-west-2", "fromNumber": "+15551110001" }),
                json!({ "accessKeyId": "AKIA", "secretAccessKey": "SEC" }),
            ),
            false,
        );
        assert!(aws_eum.is_some_and(|c| c.base_url.contains("us-west-2")));

        let acs = project_call_sms_config_to_alternative_config(
            &make_rec(
                "AzureAcs",
                json!({ "endpoint": "https://acs.example.com", "fromNumber": "+15551110002" }),
                json!({ "accessKey": "KEY==" }),
            ),
            false,
        );
        assert_eq!(acs.as_ref().map(|c| c.api_key.as_str()), Some("KEY=="));

        let sinch_call = project_call_sms_config_to_alternative_config(
            &make_rec(
                "Sinch",
                json!({ "applicationKey": "sk", "fromNumber": "+15551110003" }),
                json!({ "applicationSecret": "ss" }),
            ),
            true,
        );
        assert_eq!(sinch_call.as_ref().map(|c| c.api_key.as_str()), Some("sk"));

        let sinch_sms = project_call_sms_config_to_alternative_config(
            &make_rec(
                "Sinch",
                json!({ "servicePlanId": "sp-1", "fromNumber": "+15551110003" }),
                json!({ "apiToken": "st" }),
            ),
            false,
        );
        assert_eq!(sinch_sms.as_ref().map(|c| c.api_key.as_str()), Some("st"));

        let snpp_bad_port = project_call_sms_config_to_alternative_config(
            &make_rec(
                "Snpp",
                json!({ "host": "pager.example.com", "port": 99999 }),
                json!({ "password": " pw " }),
            ),
            false,
        );
        assert!(snpp_bad_port.is_some_and(|c| c.base_url.ends_with(":0")));

        // Status & DTMF mappers
        assert_eq!(map_sinch_sms_status("expired"), Some("Undelivered"));
        assert_eq!(map_sinch_sms_status("failed"), Some("Failed"));
        assert_eq!(map_sinch_sms_status("queued"), Some("Sent"));
        assert_eq!(map_sinch_sms_status("other"), None);
        assert_eq!(map_sinch_dice_outcome("FAILED", ""), Some("Error"));
        assert_eq!(map_sinch_dice_outcome("OTHER", "OTHER"), None);
        assert_eq!(map_azure_dtmf_tone("two"), Some("2"));
        assert_eq!(map_azure_dtmf_tone("three"), Some("3"));
        assert_eq!(map_azure_dtmf_tone("9"), None);
        assert_eq!(map_azure_sms_status("expired"), Some("Undelivered"));
        assert_eq!(map_azure_sms_status("failed"), Some("Failed"));
        assert_eq!(map_azure_sms_status("pending"), Some("Sent"));
        assert_eq!(map_azure_sms_status("other"), None);
        assert_eq!(
            map_azure_call_event_status("Microsoft.Communication.CreateCallFailed"),
            Some("Error")
        );
        assert_eq!(
            map_azure_call_event_status("Microsoft.Communication.CallConnected"),
            Some("Calling")
        );
        assert_eq!(map_azure_call_event_status("Unknown"), None);
        assert_eq!(
            map_plivo_call_status("completed", "true"),
            Some("Voicemail")
        );
        assert_eq!(map_plivo_call_status("busy", "false"), Some("Busy"));
        assert_eq!(map_plivo_call_status("failed", "false"), Some("Error"));
        assert_eq!(map_plivo_call_status("unknown", "false"), None);
        assert_eq!(map_sip_voice_gateway_outcome("busy"), Some("Busy"));
        assert_eq!(map_sip_voice_gateway_outcome("failed"), Some("Error"));
        assert_eq!(map_sip_voice_gateway_outcome("other"), None);
        assert_eq!(
            timeline_outcome_for_sms_status("Undelivered").map(|x| x.0),
            Some("Error")
        );
        assert_eq!(
            timeline_outcome_for_call_status("Busy").map(|x| x.0),
            Some("Not Answered")
        );
        assert_eq!(
            timeline_outcome_for_call_status("Error").map(|x| x.0),
            Some("Error")
        );
        assert!(timeline_outcome_for_call_status("Success").is_none());

        // Telnyx / Vonage / Plivo SMS & Voice status mappers (every arm)
        assert_eq!(map_telnyx_sms_status("sending_failed"), Some("Failed"));
        assert_eq!(map_telnyx_sms_status("queued"), Some("Sent"));
        assert_eq!(map_telnyx_sms_status("other"), None);
        assert_eq!(map_telnyx_call_status("no_answer", ""), Some("Missed Call"));
        assert_eq!(map_telnyx_call_status("canceled", ""), Some("Error"));
        assert_eq!(map_telnyx_call_status("other", ""), None);
        assert_eq!(map_vonage_sms_status("failed"), Some("Failed"));
        assert_eq!(map_vonage_sms_status("submitted"), Some("Sent"));
        assert_eq!(map_vonage_sms_status("other"), None);
        assert_eq!(map_vonage_call_status("busy"), Some("Busy"));
        assert_eq!(map_vonage_call_status("rejected"), Some("Error"));
        assert_eq!(map_plivo_sms_status("undelivered"), Some("Undelivered"));
        assert_eq!(map_plivo_sms_status("failed"), Some("Failed"));
        assert_eq!(map_plivo_sms_status("sent"), Some("Sent"));
        assert_eq!(map_plivo_sms_status("other"), None);

        // Ed25519 PEM & 44-byte SPKI decoding + invalid length + SNS China domain + non-AWS cert URL
        let raw_32 = [0x42u8; 32];
        let mut spki = Vec::with_capacity(44);
        spki.extend_from_slice(&ED25519_SPKI_PREFIX);
        spki.extend_from_slice(&raw_32);
        let spki_b64 = STANDARD.encode(&spki);
        let pem = format!("-----BEGIN PUBLIC KEY-----\n{spki_b64}\n-----END PUBLIC KEY-----");
        assert_eq!(decode_telnyx_ed25519_public_key(&pem), Some(raw_32));
        assert_eq!(decode_telnyx_ed25519_public_key(&spki_b64), Some(raw_32));
        assert_eq!(
            decode_telnyx_ed25519_public_key(&STANDARD.encode([1u8; 10])),
            None
        );
        assert!(is_valid_aws_sns_subscribe_url(
            "https://sns.cn-north-1.amazonaws.com.cn/?Action=ConfirmSubscription"
        ));
        assert!(!is_valid_aws_sns_subscribe_url(
            "https://sns.evil.example.com/cert.pem"
        ));
    }
}
