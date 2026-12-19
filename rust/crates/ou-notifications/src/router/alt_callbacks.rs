//! Alternative telephony provider configuration mapping and authenticated
//! delivery-status / answer webhook handlers (`#14109`).
//!
//! Mirrors Node's `Notification/API/SMS.ts`, `Notification/API/Call.ts`, and
//! `Notification/Providers/*/*Callback.ts`:
//! - SMS callbacks: AWS SNS/End User Messaging, Telnyx, Vonage, Plivo, Azure ACS
//!   Event Grid, Sinch.
//! - Call callbacks: Telnyx, Vonage, Plivo answer XML + status, Azure ACS Call
//!   Automation, Sinch Voice (ACE/DICE SVAML), SIP Voice Gateway.

use crate::router::stores::ProjectCallSmsConfigRecord;
use crate::router::{
    constant_time_str_eq, header_str, is_stale_sms_status, json_error, parse_form_params,
    twilio_webhook_urls, NotificationRouterState,
};
use crate::sending_health::{ServerSendingChannel, ServerSendingOutcome};
use crate::voice_sms::{
    build_plivo_voice_xml, sign_sinch_voice_request, verify_plivo_v3_signature,
    verify_sip_voice_gateway_signature, AlternativeProviderConfig, TelephonyProviderKind,
};
use aws_lc_rs::{hmac, signature};
use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, RawQuery, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::Utc;
use ou_delivery_ledger::{DeliveryConfig, DeliveryProvider};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Arc;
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

fn read_json_str(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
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
fn read_json_number(obj: &serde_json::Map<String, Value>, key: &str) -> Option<f64> {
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

fn parse_secrets_object(raw: Option<&str>) -> serde_json::Map<String, Value> {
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
    build_alt_config_from_maps(
        kind,
        &cfg,
        &sec,
        record.twilio_call_voice.as_deref(),
        is_call,
    )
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
        sip_override,
        timeout_ms,
        custom_ca_pem,
        reject_unauthorized,
        smpp,
        snpp,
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
    let path = match (kind, is_call) {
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
    if (now_epoch_secs - ts).abs() > TELNYX_MAX_SKEW_SECS {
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

/// Verifies a Vonage HS256 webhook JWT (`VonageAuth.verifyVonageWebhookJwt`), including
/// optional `exp` (with 30s grace) and `payload_hash` (SHA-256 hex of raw body).
pub fn verify_vonage_webhook_jwt(
    authorization_header: Option<&str>,
    signature_secret: &str,
    raw_body: Option<&[u8]>,
    now_epoch_secs: i64,
) -> bool {
    let secret = signature_secret.trim();
    let header = authorization_header.unwrap_or("").trim();
    if secret.is_empty() || header.is_empty() {
        return false;
    }
    let token = if header.len() > 7 && header[..7].eq_ignore_ascii_case("bearer ") {
        header[7..].trim()
    } else {
        header
    };
    let mut parts = token.split('.');
    let (Some(h_b64), Some(p_b64), Some(s_b64), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let Ok(header_bytes) = URL_SAFE_NO_PAD.decode(h_b64.trim_end_matches('=')) else {
        return false;
    };
    let Ok(header_json) = serde_json::from_slice::<Value>(&header_bytes) else {
        return false;
    };
    if header_json.get("alg").and_then(Value::as_str) != Some("HS256") {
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
    let Ok(payload_bytes) = URL_SAFE_NO_PAD.decode(p_b64.trim_end_matches('=')) else {
        return false;
    };
    let Ok(claims) = serde_json::from_slice::<Value>(&payload_bytes) else {
        return false;
    };
    if let Some(exp) = claims.get("exp").and_then(Value::as_i64) {
        if exp < now_epoch_secs - 30 {
            return false;
        }
    }
    if let (Some(claimed_hash), Some(body_bytes)) =
        (claims.get("payload_hash").and_then(Value::as_str), raw_body)
    {
        let actual_hash = hex::encode(Sha256::digest(body_bytes));
        let normalized_claimed = claimed_hash.trim().to_ascii_lowercase();
        if !constant_time_str_eq(&actual_hash, &normalized_claimed) {
            return false;
        }
    }
    true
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
    match client.get(subscribe_url).send().await {
        Ok(resp) => resp.status().is_success(),
        Err(_) => false,
    }
}

// ============================================================================
// Candidate Secret Loaders (Server State + GlobalConfig + ProjectCallSMSConfig)
// ============================================================================

async fn collect_global_alt_secrets(
    state: &NotificationRouterState,
    provider_type: &str,
    _keys: &[&str],
) -> Vec<String> {
    let Some(store) = &state.data_store else {
        return Vec::new();
    };
    let Some(kind) = parse_telephony_provider_kind(provider_type) else {
        return Vec::new();
    };
    let Ok(server_cfg) = store.load_server_telephony_config().await else {
        return Vec::new();
    };
    server_cfg.collect_alt_provider_secrets(kind)
}

async fn collect_project_secrets(
    state: &NotificationRouterState,
    project_id: Option<&str>,
    provider_type: &str,
    keys: &[&str],
) -> Vec<String> {
    let mut out = collect_global_alt_secrets(state, provider_type, keys).await;
    let Some(store) = &state.data_store else {
        return out;
    };
    let Ok(configs) = store
        .list_call_sms_configs_by_provider(project_id, provider_type)
        .await
    else {
        return out;
    };
    for cfg in configs {
        let sec = parse_secrets_object(cfg.provider_secrets.as_deref());
        if let Some(val) = read_json_str(&sec, keys) {
            if !out.contains(&val) {
                out.push(val);
            }
        }
        if let Some(cfg_map) = cfg.provider_config.as_ref().and_then(Value::as_object) {
            if let Some(val) = read_json_str(cfg_map, keys) {
                if !out.contains(&val) {
                    out.push(val);
                }
            }
        }
    }
    out
}

/// The accounts whose secret `token` is (`findAwsWebhookTokenMatches`,
/// `findAzureEventGridTokenMatches`): `None` for the installation's own (its environment,
/// `server_secrets`, or its telephony settings), and the project of each project config that has it.
async fn accounts_of_callback_token(
    state: &NotificationRouterState,
    token: &str,
    server_secrets: &[String],
    provider_type: &str,
    keys: &[&str],
) -> Vec<Option<String>> {
    let token = token.trim();
    if token.is_empty() {
        return Vec::new();
    }
    let mut accounts = Vec::new();
    let installation = collect_global_alt_secrets(state, provider_type, keys).await;
    if server_secrets
        .iter()
        .chain(installation.iter())
        .any(|expected| constant_time_str_eq(expected, token))
    {
        accounts.push(None);
    }
    let Some(store) = &state.data_store else {
        return accounts;
    };
    let Ok(configs) = store
        .list_call_sms_configs_by_provider(None, provider_type)
        .await
    else {
        return accounts;
    };
    for cfg in configs {
        let secrets = parse_secrets_object(cfg.provider_secrets.as_deref());
        let in_config = cfg
            .provider_config
            .as_ref()
            .and_then(Value::as_object)
            .and_then(|config| read_json_str(config, keys));
        if read_json_str(&secrets, keys)
            .into_iter()
            .chain(in_config)
            .any(|expected| constant_time_str_eq(&expected, token))
        {
            accounts.push(Some(cfg.project_id));
        }
    }
    accounts
}

/// Whose account a report came in on, for a provider that reports on a webhook or a connection
/// set up once for its account (`resolveAuthorizedAwsAccount`, `resolveAuthorizedSinchApp`, then
/// `getProviderConfigOfAccount`): the project's own when its account matched for the message's
/// project, else the server's own.
fn config_of_accounts(accounts: &[Option<String>], project: Option<&str>) -> DeliveryConfig {
    let is_project_s_own = accounts
        .iter()
        .flatten()
        .any(|owner| project.is_some_and(|project| project.eq_ignore_ascii_case(owner)));
    if is_project_s_own {
        DeliveryConfig::Project
    } else {
        DeliveryConfig::Server
    }
}

/// Whether one of `accounts` may report on a message of `project` (`resolveAuthorizedAwsAccount`,
/// `resolveAuthorizedAzureAccount`, `resolveAuthorizedSinchApp`): the installation's own account
/// reports on any, a project's only on its own project's.
fn may_report_on(accounts: &[Option<String>], project: Option<&str>) -> bool {
    accounts.iter().any(|account| match account {
        None => true,
        Some(owner) => project.is_some_and(|project| project.eq_ignore_ascii_case(owner)),
    })
}

async fn apply_sms_callback_update(
    store: &dyn crate::router::stores::NotificationDataStore,
    log: &crate::router::stores::SmsLogCallbackRecord,
    next_status: &str,
    status_message: Option<&str>,
    error_code: Option<&str>,
    config: DeliveryConfig,
    provider: DeliveryProvider,
) {
    if is_stale_sms_status(log.status.as_deref(), next_status) {
        return;
    }
    let moved = store
        .move_sms_log_status(
            &log.id,
            log.status.as_deref(),
            next_status,
            status_message,
            error_code,
        )
        .await
        .unwrap_or(false);
    // How it ended, for OneUptime Health > Delivery: once, by the callback that moved its log
    // into it, on the account the report came for (`recordDelivery`).
    if moved {
        crate::delivery_reports::count_sms_report(
            log.status.as_deref(),
            next_status,
            crate::delivery_reports::ReportedMessage {
                provider,
                config,
                is_on_call_page: log.user_on_call_log_timeline_id.is_some(),
                project_id: log.project_id.as_deref(),
                written_at: log.created_at,
            },
            None,
        );
    }
    if let (Some(tid), Some((tl_status, tl_default_msg))) = (
        log.user_on_call_log_timeline_id.as_deref(),
        timeline_outcome_for_sms_status(next_status),
    ) {
        let msg = status_message
            .filter(|s| !s.is_empty())
            .unwrap_or(tl_default_msg);
        let _ = store
            .record_on_call_timeline_provider_report(tid, tl_status, msg)
            .await;
    }
    if next_status == "Delivered" {
        let _ = store
            .record_server_sending_health(&ServerSendingOutcome::success(ServerSendingChannel::Sms))
            .await;
    } else if matches!(next_status, "Failed" | "Undelivered") {
        let msg = status_message
            .filter(|s| !s.is_empty())
            .unwrap_or("SMS delivery failed");
        let _ = store
            .record_server_sending_health(&ServerSendingOutcome::recipient_refusal(
                ServerSendingChannel::Sms,
                "",
                msg,
                error_code.map(str::to_owned),
            ))
            .await;
    }
}

/// A delivery receipt an SMSC sent on a bound SMPP session (`handleSmppDeliveryReceipt`):
/// the SMS log of the message it names, found by the message id the SMSC gave it,
/// moved into the receipt's status, with the SMSC's error code; its final status
/// counted once, on `config`, whose account the session is; and the on-call page's
/// notification told how it went. `false` when it names no message OneUptime sent.
pub async fn apply_smpp_delivery_receipt(
    store: &dyn crate::router::stores::NotificationDataStore,
    receipt: &crate::smpp_session::SmppDeliveryReceipt,
    config: DeliveryConfig,
) -> bool {
    let Ok(Some(log)) = store
        .find_sms_log_by_provider_message_id(&receipt.message_id)
        .await
    else {
        return false;
    };
    let error_code = receipt.err.as_deref().filter(|err| *err != "000");
    let status_message = format!(
        "SMPP delivery receipt: {}{}. Message ID: {}",
        receipt.stat,
        error_code
            .map(|err| format!(" (err: {err})"))
            .unwrap_or_default(),
        receipt.message_id
    );
    apply_sms_callback_update(
        store,
        &log,
        receipt.status,
        Some(&status_message),
        error_code,
        config,
        DeliveryProvider::Smpp,
    )
    .await;
    // Delivered: the page's notification says the SMSC delivered it (`recordProviderReport`).
    if receipt.status == "Delivered" {
        if let Some(timeline_id) = log.user_on_call_log_timeline_id.as_deref() {
            let _ = store
                .record_on_call_timeline_provider_report(timeline_id, "Sent", &status_message)
                .await;
        }
    }
    true
}

/// What an SMPP session does with its SMSC's delivery receipts: writes them to the
/// SMS logs in `store` ([`apply_smpp_delivery_receipt`]).
pub struct StoreSmppReceipts(Arc<dyn crate::router::stores::NotificationDataStore>);

impl StoreSmppReceipts {
    /// Receipts written to `store`.
    pub fn new(store: Arc<dyn crate::router::stores::NotificationDataStore>) -> Self {
        Self(store)
    }
}

impl std::fmt::Debug for StoreSmppReceipts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoreSmppReceipts").finish_non_exhaustive()
    }
}

#[async_trait::async_trait]
impl crate::smpp_session::SmppReceipts for StoreSmppReceipts {
    async fn receipt(
        &self,
        receipt: crate::smpp_session::SmppDeliveryReceipt,
        account: DeliveryConfig,
    ) {
        if !apply_smpp_delivery_receipt(self.0.as_ref(), &receipt, account).await {
            tracing::debug!(
                message_id = %receipt.message_id,
                "An SMPP delivery receipt named no SMS OneUptime sent."
            );
        }
    }
}

async fn apply_call_callback_update(
    store: &dyn crate::router::stores::NotificationDataStore,
    log: &crate::router::stores::CallLogCallbackRecord,
    next_status: &str,
    status_message: Option<&str>,
    error_code: Option<&str>,
    config: DeliveryConfig,
    provider: DeliveryProvider,
) {
    if !is_call_status_before_outcome(log.status.as_deref()) {
        return;
    }
    // How the call ended, for OneUptime Health > Delivery: once, by the callback that wrote it
    // (`recordCallEnd`).
    crate::delivery_reports::count_call_report(
        next_status,
        crate::delivery_reports::ReportedMessage {
            provider,
            config,
            is_on_call_page: log.user_on_call_log_timeline_id.is_some(),
            project_id: log.project_id.as_deref(),
            written_at: log.created_at,
        },
    );
    let _ = store
        .update_call_log_status(&log.id, next_status, status_message, error_code)
        .await;
    if let (Some(tid), Some((tl_status, tl_default_msg))) = (
        log.user_on_call_log_timeline_id.as_deref(),
        timeline_outcome_for_call_status(next_status),
    ) {
        let msg = status_message
            .filter(|s| !s.is_empty())
            .unwrap_or(tl_default_msg);
        let _ = store
            .record_on_call_timeline_provider_report(tid, tl_status, msg)
            .await;
    }
    if next_status == "Success" {
        let _ = store
            .record_server_sending_health(&ServerSendingOutcome::success(
                ServerSendingChannel::Call,
            ))
            .await;
    } else if next_status == "Error" {
        let msg = status_message
            .filter(|s| !s.is_empty())
            .unwrap_or("Call failed");
        let _ = store
            .record_server_sending_health(&ServerSendingOutcome::recipient_refusal(
                ServerSendingChannel::Call,
                "",
                msg,
                error_code.map(str::to_owned),
            ))
            .await;
    }
}

fn merge_unique(base: &[String], extra: Vec<String>) -> Vec<String> {
    let mut out = base.to_vec();
    for item in extra {
        if !item.is_empty() && !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

fn form_or_json_str(
    json_body: Option<&Value>,
    form_body: &BTreeMap<String, Vec<String>>,
    keys: &[&str],
) -> Option<String> {
    if let Some(val) = json_body {
        for key in keys {
            if let Some(s) = val.get(*key).and_then(Value::as_str) {
                let t = s.trim();
                if !t.is_empty() {
                    return Some(t.to_owned());
                }
            }
        }
    }
    for key in keys {
        if let Some(s) = form_body.get(*key).and_then(|v| v.first()) {
            let t = s.trim();
            if !t.is_empty() {
                return Some(t.to_owned());
            }
        }
    }
    None
}

// ============================================================================
// SMS Delivery-Status Callback Handlers (6 Routes)
// ============================================================================

/// `POST /sms/aws-status-callback/{token}` (`AwsDeliveryCallback.ts`).
pub async fn handle_aws_sms_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path(token): Path<String>,
    body: Bytes,
) -> Response {
    // The accounts whose SNS subscription the event came in on.
    let accounts = accounts_of_callback_token(
        &state,
        &token,
        &state.alt_callback_secrets.aws_webhook_verify_tokens,
        "AwsEndUserMessaging",
        &["webhookVerifyToken", "webhook_verify_token"],
    )
    .await;
    if accounts.is_empty() {
        return json_error(StatusCode::FORBIDDEN, "invalid aws webhook token");
    }

    let Ok(envelope) = serde_json::from_slice::<Value>(&body) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid json");
    };
    let sns_type = envelope.get("Type").and_then(Value::as_str).unwrap_or("");
    if sns_type == "SubscriptionConfirmation" {
        let subscribe_url = envelope
            .get("SubscribeURL")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !is_valid_aws_sns_subscribe_url(subscribe_url) {
            return json_error(StatusCode::FORBIDDEN, "invalid aws sns subscribe url");
        }
        let confirmed = confirm_aws_sns_subscription(subscribe_url).await;
        return (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "subscriptionValidated": true,
                "subscriptionConfirmed": confirmed
            })),
        )
            .into_response();
    }

    let payload: Value = if let Some(msg_str) = envelope.get("Message").and_then(Value::as_str) {
        serde_json::from_str::<Value>(msg_str).unwrap_or_else(|_| envelope.clone())
    } else {
        envelope
    };

    let event_type = payload
        .get("eventType")
        .or_else(|| payload.get("status"))
        .or_else(|| payload.pointer("/delivery/status"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let message_id = payload
        .get("originationMessageId")
        .or_else(|| payload.get("messageId"))
        .or_else(|| payload.pointer("/delivery/messageId"))
        .and_then(Value::as_str)
        .unwrap_or("");

    if let (Some(store), Some(next_status)) = (&state.data_store, map_aws_sms_status(event_type)) {
        if let Ok(Some(log)) = store.find_sms_log_by_provider_message_id(message_id).await {
            // A project's token reports only on its own project's messages.
            if !may_report_on(&accounts, log.project_id.as_deref()) {
                return json_error(StatusCode::FORBIDDEN, "invalid aws webhook token");
            }
            apply_sms_callback_update(
                store.as_ref(),
                &log,
                next_status,
                None,
                None,
                config_of_accounts(&accounts, log.project_id.as_deref()),
                DeliveryProvider::AwsEndUserMessaging,
            )
            .await;
        }
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// `POST /sms/telnyx-status-callback/{sms_log_id}/{token}` (`TelnyxDeliveryCallback.ts`).
pub async fn handle_telnyx_sms_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((sms_log_id, token)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "sms log store not configured");
    };
    let Ok(Some(log)) = store.find_sms_log_for_callback(&sms_log_id).await else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback");
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let proj_keys =
        collect_project_secrets(&state, log.project_id.as_deref(), "Telnyx", &["publicKey"]).await;
    let keys = merge_unique(&state.alt_callback_secrets.telnyx_public_keys, proj_keys);
    let ts = header_str(&headers, "telnyx-timestamp");
    let sig = header_str(&headers, "telnyx-signature-ed25519");
    let now = Utc::now().timestamp();
    if keys.is_empty()
        || !keys
            .iter()
            .any(|k| verify_telnyx_webhook_signature(k, ts, sig, &body, now))
    {
        return json_error(StatusCode::FORBIDDEN, "invalid telnyx signature");
    }

    let parsed = serde_json::from_slice::<Value>(&body).ok();
    let raw_status = parsed
        .as_ref()
        .and_then(|v| {
            v.pointer("/data/payload/to/0/status")
                .or_else(|| v.pointer("/data/payload/status"))
                .or_else(|| v.get("status"))
                .and_then(Value::as_str)
        })
        .unwrap_or("");
    if let Some(next_status) = map_telnyx_sms_status(raw_status) {
        apply_sms_callback_update(
            store.as_ref(),
            &log,
            next_status,
            None,
            None,
            crate::delivery_reports::provider_config_of_query(query.as_deref()),
            DeliveryProvider::Telnyx,
        )
        .await;
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// `POST /sms/vonage-status-callback/{sms_log_id}/{token}` (`VonageDeliveryCallback.ts`).
pub async fn handle_vonage_sms_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((sms_log_id, token)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "sms log store not configured");
    };
    let Ok(Some(log)) = store.find_sms_log_for_callback(&sms_log_id).await else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback");
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let proj_secrets = collect_project_secrets(
        &state,
        log.project_id.as_deref(),
        "Vonage",
        &["signatureSecret"],
    )
    .await;
    let secrets = merge_unique(
        &state.alt_callback_secrets.vonage_signature_secrets,
        proj_secrets,
    );
    if !secrets.is_empty() {
        let auth = header_str(&headers, "authorization");
        let now = Utc::now().timestamp();
        if !secrets
            .iter()
            .any(|s| verify_vonage_webhook_jwt(auth, s, Some(&body), now))
        {
            return json_error(StatusCode::FORBIDDEN, "invalid vonage signature");
        }
    }

    let json_body = serde_json::from_slice::<Value>(&body).ok();
    let form_body = parse_form_params(&body);
    let raw_status =
        form_or_json_str(json_body.as_ref(), &form_body, &["status"]).unwrap_or_default();
    if let Some(next_status) = map_vonage_sms_status(&raw_status) {
        apply_sms_callback_update(
            store.as_ref(),
            &log,
            next_status,
            None,
            None,
            crate::delivery_reports::provider_config_of_query(query.as_deref()),
            DeliveryProvider::Vonage,
        )
        .await;
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// `POST /sms/plivo-status-callback/{sms_log_id}/{token}` (`PlivoDeliveryCallback.ts`).
pub async fn handle_plivo_sms_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((sms_log_id, token)): Path<(String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "sms log store not configured");
    };
    let Ok(Some(log)) = store.find_sms_log_for_callback(&sms_log_id).await else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback");
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let proj_tokens =
        collect_project_secrets(&state, log.project_id.as_deref(), "Plivo", &["authToken"]).await;
    let tokens = merge_unique(&state.alt_callback_secrets.plivo_auth_tokens, proj_tokens);
    let sig = header_str(&headers, "x-plivo-signature-v3").unwrap_or("");
    let nonce = header_str(&headers, "x-plivo-signature-v3-nonce").unwrap_or("");
    let urls = twilio_webhook_urls(&state.twilio_public_base_url, &headers, &uri);
    let form_body = parse_form_params(&body);
    let sig_ok = !tokens.is_empty()
        && tokens.iter().any(|auth_tok| {
            urls.iter()
                .any(|url| verify_plivo_v3_signature(auth_tok, url, &form_body, nonce, sig))
        });
    if !sig_ok {
        return json_error(StatusCode::FORBIDDEN, "invalid plivo signature");
    }

    let json_body = serde_json::from_slice::<Value>(&body).ok();
    let raw_status = form_or_json_str(
        json_body.as_ref(),
        &form_body,
        &["Status", "MessageStatus", "status"],
    )
    .unwrap_or_default();
    if let Some(next_status) = map_plivo_sms_status(&raw_status) {
        apply_sms_callback_update(
            store.as_ref(),
            &log,
            next_status,
            None,
            None,
            crate::delivery_reports::provider_config_of_query(uri.query()),
            DeliveryProvider::Plivo,
        )
        .await;
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// `POST /sms/azure-acs-events/{token}` (`AzureAcsEventCallback.ts`).
pub async fn handle_azure_acs_sms_events(
    State(state): State<Arc<NotificationRouterState>>,
    Path(token): Path<String>,
    body: Bytes,
) -> Response {
    // The accounts whose Event Grid subscription the events came in on.
    let accounts = accounts_of_callback_token(
        &state,
        &token,
        &state.alt_callback_secrets.azure_webhook_secrets,
        "AzureCommunicationServices",
        &["webhookSecret", "webhook_secret"],
    )
    .await;
    if accounts.is_empty() {
        return json_error(StatusCode::FORBIDDEN, "invalid azure webhook secret");
    }

    let Ok(parsed) = serde_json::from_slice::<Value>(&body) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid json");
    };
    let events: Vec<&Value> = match parsed.as_array() {
        Some(arr) => arr.iter().collect(),
        None => vec![&parsed],
    };
    for ev in &events {
        let ev_type = ev.get("eventType").and_then(Value::as_str).unwrap_or("");
        if ev_type == "Microsoft.EventGrid.SubscriptionValidationEvent" {
            if let Some(code) = ev.pointer("/data/validationCode").and_then(Value::as_str) {
                return (StatusCode::OK, Json(json!({ "validationResponse": code })))
                    .into_response();
            }
        }
    }
    if let Some(store) = &state.data_store {
        for ev in events {
            let ev_type = ev.get("eventType").and_then(Value::as_str).unwrap_or("");
            if ev_type == "Microsoft.Communication.SMSDeliveryReportReceived" {
                let message_id = ev
                    .pointer("/data/messageId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let delivery_status = ev
                    .pointer("/data/deliveryStatus")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Some(next_status) = map_azure_sms_status(delivery_status) {
                    if let Ok(Some(log)) =
                        store.find_sms_log_by_provider_message_id(message_id).await
                    {
                        // A project's secret reports only on its own project's messages.
                        if may_report_on(&accounts, log.project_id.as_deref()) {
                            apply_sms_callback_update(
                                store.as_ref(),
                                &log,
                                next_status,
                                None,
                                None,
                                config_of_accounts(&accounts, log.project_id.as_deref()),
                                DeliveryProvider::AzureCommunicationServices,
                            )
                            .await;
                        }
                    }
                }
            }
        }
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// `POST /sms/sinch-status-callback/{sms_log_id}/{token}` (`SinchDeliveryCallback.ts`).
pub async fn handle_sinch_sms_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((sms_log_id, token)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "sms log store not configured");
    };
    let Ok(Some(log)) = store.find_sms_log_for_callback(&sms_log_id).await else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback");
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let parsed = serde_json::from_slice::<Value>(&body).ok();
    let raw_status = parsed
        .as_ref()
        .and_then(|v| {
            v.get("status")
                .or_else(|| v.pointer("/statuses/0/status"))
                .and_then(Value::as_str)
        })
        .unwrap_or("");
    if let Some(next_status) = map_sinch_sms_status(raw_status) {
        apply_sms_callback_update(
            store.as_ref(),
            &log,
            next_status,
            None,
            None,
            crate::delivery_reports::provider_config_of_query(query.as_deref()),
            DeliveryProvider::Sinch,
        )
        .await;
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

// ============================================================================
// Call Delivery-Status & Answer Callback Handlers (7 Routes)
// ============================================================================

/// `POST /call/telnyx-status-callback/{call_log_id}/{token}` (`TelnyxDeliveryCallback.ts`).
pub async fn handle_telnyx_call_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((call_log_id, token)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "call log store not configured");
    };
    let Ok(Some(log)) = store.find_call_log_for_callback(&call_log_id).await else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback");
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let proj_keys =
        collect_project_secrets(&state, log.project_id.as_deref(), "Telnyx", &["publicKey"]).await;
    let keys = merge_unique(&state.alt_callback_secrets.telnyx_public_keys, proj_keys);
    let ts = header_str(&headers, "telnyx-timestamp");
    let sig = header_str(&headers, "telnyx-signature-ed25519");
    let now = Utc::now().timestamp();
    if keys.is_empty()
        || !keys
            .iter()
            .any(|k| verify_telnyx_webhook_signature(k, ts, sig, &body, now))
    {
        return json_error(StatusCode::FORBIDDEN, "invalid telnyx signature");
    }

    let json_body = serde_json::from_slice::<Value>(&body).ok();
    let form_body = parse_form_params(&body);
    let call_status = form_or_json_str(
        json_body.as_ref(),
        &form_body,
        &["CallStatus", "callStatus", "status"],
    )
    .or_else(|| {
        json_body
            .as_ref()
            .and_then(|v| v.pointer("/data/event_type").and_then(Value::as_str))
            .map(str::to_owned)
    })
    .unwrap_or_default();
    let answered_by = form_or_json_str(
        json_body.as_ref(),
        &form_body,
        &["AnsweredBy", "answeredBy"],
    )
    .unwrap_or_default();

    if let Some(next_status) = map_telnyx_call_status(&call_status, &answered_by) {
        apply_call_callback_update(
            store.as_ref(),
            &log,
            next_status,
            None,
            None,
            crate::delivery_reports::provider_config_of_query(query.as_deref()),
            DeliveryProvider::Telnyx,
        )
        .await;
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// `POST /call/vonage-status-callback/{call_log_id}/{token}` (`VonageDeliveryCallback.ts`).
pub async fn handle_vonage_call_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((call_log_id, token)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "call log store not configured");
    };
    let Ok(Some(log)) = store.find_call_log_for_callback(&call_log_id).await else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback");
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let proj_secrets = collect_project_secrets(
        &state,
        log.project_id.as_deref(),
        "Vonage",
        &["signatureSecret"],
    )
    .await;
    let secrets = merge_unique(
        &state.alt_callback_secrets.vonage_signature_secrets,
        proj_secrets,
    );
    if !secrets.is_empty() {
        let auth = header_str(&headers, "authorization");
        let now = Utc::now().timestamp();
        if !secrets
            .iter()
            .any(|s| verify_vonage_webhook_jwt(auth, s, Some(&body), now))
        {
            return json_error(StatusCode::FORBIDDEN, "invalid vonage signature");
        }
    }

    let parsed = serde_json::from_slice::<Value>(&body).ok();
    let raw_status = parsed
        .as_ref()
        .and_then(|v| v.get("status").and_then(Value::as_str))
        .unwrap_or("");
    if let Some(next_status) = map_vonage_call_status(raw_status) {
        apply_call_callback_update(
            store.as_ref(),
            &log,
            next_status,
            None,
            None,
            crate::delivery_reports::provider_config_of_query(query.as_deref()),
            DeliveryProvider::Vonage,
        )
        .await;
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// `POST /call/plivo-answer/{call_log_id}/{token}` (`PlivoDeliveryCallback.ts`):
/// returns Plivo `<Response><Speak>...</Speak><Hangup/></Response>` XML.
pub async fn handle_plivo_answer_webhook(
    State(state): State<Arc<NotificationRouterState>>,
    Path((call_log_id, token)): Path<(String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "call log store not configured");
    };
    let Ok(Some(log)) = store.find_call_log_for_callback(&call_log_id).await else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback");
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let proj_tokens =
        collect_project_secrets(&state, log.project_id.as_deref(), "Plivo", &["authToken"]).await;
    let tokens = merge_unique(&state.alt_callback_secrets.plivo_auth_tokens, proj_tokens);
    if !tokens.is_empty() {
        let sig = header_str(&headers, "x-plivo-signature-v3").unwrap_or("");
        let nonce = header_str(&headers, "x-plivo-signature-v3-nonce").unwrap_or("");
        let urls = twilio_webhook_urls(&state.twilio_public_base_url, &headers, &uri);
        let form_body = parse_form_params(&body);
        let sig_ok = tokens.iter().any(|auth_tok| {
            urls.iter()
                .any(|url| verify_plivo_v3_signature(auth_tok, url, &form_body, nonce, sig))
        });
        if !sig_ok {
            return json_error(StatusCode::FORBIDDEN, "invalid plivo signature");
        }
    }

    let xml = match store.find_call_log_call_data(&log.id).await {
        Ok(Some(call_data)) => {
            if let Some(msg) = extract_spoken_message(&call_data) {
                let voice = call_data.get("voice").and_then(Value::as_str);
                let lang = call_data.get("language").and_then(Value::as_str);
                build_plivo_voice_xml(&msg, voice, lang)
            } else {
                FALLBACK_PLIVO_XML.to_owned()
            }
        }
        _ => FALLBACK_PLIVO_XML.to_owned(),
    };
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/xml; charset=utf-8")],
        xml,
    )
        .into_response()
}

/// `POST /call/plivo-status-callback/{call_log_id}/{token}` (`PlivoDeliveryCallback.ts`).
pub async fn handle_plivo_call_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((call_log_id, token)): Path<(String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "call log store not configured");
    };
    let Ok(Some(log)) = store.find_call_log_for_callback(&call_log_id).await else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback");
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let proj_tokens =
        collect_project_secrets(&state, log.project_id.as_deref(), "Plivo", &["authToken"]).await;
    let tokens = merge_unique(&state.alt_callback_secrets.plivo_auth_tokens, proj_tokens);
    let sig = header_str(&headers, "x-plivo-signature-v3").unwrap_or("");
    let nonce = header_str(&headers, "x-plivo-signature-v3-nonce").unwrap_or("");
    let urls = twilio_webhook_urls(&state.twilio_public_base_url, &headers, &uri);
    let form_body = parse_form_params(&body);
    let sig_ok = !tokens.is_empty()
        && tokens.iter().any(|auth_tok| {
            urls.iter()
                .any(|url| verify_plivo_v3_signature(auth_tok, url, &form_body, nonce, sig))
        });
    if !sig_ok {
        return json_error(StatusCode::FORBIDDEN, "invalid plivo signature");
    }

    let json_body = serde_json::from_slice::<Value>(&body).ok();
    let call_status = form_or_json_str(json_body.as_ref(), &form_body, &["CallStatus", "status"])
        .unwrap_or_default();
    let machine = form_or_json_str(json_body.as_ref(), &form_body, &["Machine", "machine"])
        .unwrap_or_default();
    if let Some(next_status) = map_plivo_call_status(&call_status, &machine) {
        apply_call_callback_update(
            store.as_ref(),
            &log,
            next_status,
            None,
            None,
            crate::delivery_reports::provider_config_of_query(uri.query()),
            DeliveryProvider::Plivo,
        )
        .await;
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// `POST /call/azure-acs-events/{call_log_id}/{token}` (`AzureAcsEventCallback.ts`).
pub async fn handle_azure_acs_call_events(
    State(state): State<Arc<NotificationRouterState>>,
    Path((call_log_id, token)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "call log store not configured");
    };
    let Ok(Some(log)) = store.find_call_log_for_callback(&call_log_id).await else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback");
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let Ok(parsed) = serde_json::from_slice::<Value>(&body) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid json");
    };
    let events: Vec<&Value> = match parsed.as_array() {
        Some(arr) => arr.iter().collect(),
        None => vec![&parsed],
    };
    for ev in &events {
        let ev_type = ev
            .get("type")
            .or_else(|| ev.get("eventType"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if ev_type == "Microsoft.EventGrid.SubscriptionValidationEvent" {
            if let Some(code) = ev.pointer("/data/validationCode").and_then(Value::as_str) {
                return (StatusCode::OK, Json(json!({ "validationResponse": code })))
                    .into_response();
            }
        }
        if ev_type == "Microsoft.Communication.RecognizeCompleted" {
            let tone = ev
                .pointer("/data/recognizeResult/dtmfResult/tones/0")
                .or_else(|| ev.pointer("/data/dtmfResult/tones/0"))
                .or_else(|| ev.pointer("/data/tones/0"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if let (Some(digit), Some(tid)) = (
                map_azure_dtmf_tone(tone),
                log.user_on_call_log_timeline_id.as_deref(),
            ) {
                let _ = store.apply_on_call_keypad_digit(tid, digit).await;
            }
            continue;
        }
        if ev_type == "Microsoft.Communication.CreateCallFailed" {
            let sub_code = ev
                .pointer("/data/resultInformation/subCode")
                .or_else(|| ev.pointer("/data/resultInformation/code"))
                .and_then(Value::as_u64);
            let reason = ev
                .pointer("/data/resultInformation/message")
                .and_then(Value::as_str);
            let next_status = match sub_code {
                Some(486) => "Busy",
                Some(480) | Some(408) => "Missed Call",
                _ => "Error",
            };
            let code_str = sub_code.map(|c| c.to_string());
            apply_call_callback_update(
                store.as_ref(),
                &log,
                next_status,
                reason,
                code_str.as_deref(),
                crate::delivery_reports::provider_config_of_query(query.as_deref()),
                DeliveryProvider::AzureCommunicationServices,
            )
            .await;
            continue;
        }
        if let Some(next_status) = map_azure_call_event_status(ev_type) {
            apply_call_callback_update(
                store.as_ref(),
                &log,
                next_status,
                None,
                None,
                crate::delivery_reports::provider_config_of_query(query.as_deref()),
                DeliveryProvider::AzureCommunicationServices,
            )
            .await;
        }
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// `POST /call/sinch-voice-callback` (`SinchDeliveryCallback.ts`).
pub async fn handle_sinch_voice_callback(
    State(state): State<Arc<NotificationRouterState>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut apps = state.alt_callback_secrets.sinch_voice_apps.clone();
    if let Some(store) = &state.data_store {
        if let Ok(server_cfg) = store.load_server_telephony_config().await {
            if let Some(alt) = server_cfg
                .call_alt_provider
                .as_ref()
                .filter(|c| c.kind == TelephonyProviderKind::Sinch)
            {
                if !alt.api_key.is_empty() {
                    if let Some(secret) = alt.api_secret.as_deref().filter(|s| !s.is_empty()) {
                        apps.push(SinchVoiceAppSecret {
                            application_key: alt.api_key.clone(),
                            application_secret: secret.to_owned(),
                            project_id: None,
                        });
                    }
                }
            }
        }
        if let Ok(configs) = store.list_call_sms_configs_by_provider(None, "Sinch").await {
            for cfg in configs {
                let sec = parse_secrets_object(cfg.provider_secrets.as_deref());
                let cfg_map = cfg
                    .provider_config
                    .as_ref()
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                if let (Some(app_key), Some(app_secret)) = (
                    read_json_str(&cfg_map, &["applicationKey", "application_key"]),
                    read_json_str(&sec, &["applicationSecret", "application_secret"]),
                ) {
                    apps.push(SinchVoiceAppSecret {
                        application_key: app_key,
                        application_secret: app_secret,
                        project_id: Some(cfg.project_id),
                    });
                }
            }
        }
    }

    let raw_body = String::from_utf8_lossy(&body);
    let content_type = header_str(&headers, "content-type").unwrap_or("application/json");
    let ts_header = header_str(&headers, "x-timestamp");
    let auth_header = header_str(&headers, "authorization");
    let path = uri.path();
    let rewritten_path = crate::voice_sms::rewrite_twilio_public_path(path);

    let signed_by: Vec<Option<String>> = apps
        .iter()
        .filter(|app| {
            verify_sinch_voice_callback_signature(
                "POST",
                path,
                &raw_body,
                content_type,
                ts_header,
                auth_header,
                &app.application_key,
                &app.application_secret,
            ) || (rewritten_path != path
                && verify_sinch_voice_callback_signature(
                    "POST",
                    &rewritten_path,
                    &raw_body,
                    content_type,
                    ts_header,
                    auth_header,
                    &app.application_key,
                    &app.application_secret,
                ))
        })
        .map(|app| app.project_id.clone())
        .collect();
    if signed_by.is_empty() {
        return json_error(StatusCode::FORBIDDEN, "invalid sinch voice signature");
    }
    // A project's application acts only on its own project's calls.
    let refused = || json_error(StatusCode::FORBIDDEN, "invalid sinch voice signature");

    let Ok(event) = serde_json::from_slice::<Value>(&body) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid json");
    };
    let ev_name = event
        .get("event")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let call_id = event
        .get("callid")
        .or_else(|| event.get("callId"))
        .and_then(Value::as_str)
        .unwrap_or("");

    if ev_name == "pie" {
        let digit = event
            .pointer("/menuResult/value")
            .or_else(|| event.pointer("/menuResult/input"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if let Some(store) = &state.data_store {
            if let Ok(Some(log)) = store.find_call_log_by_provider_call_id(call_id).await {
                if !may_report_on(&signed_by, log.project_id.as_deref()) {
                    return refused();
                }
                if let Some(tid) = log.user_on_call_log_timeline_id.as_deref() {
                    let _ = store.apply_on_call_keypad_digit(tid, digit).await;
                }
            }
        }
        return (
            StatusCode::OK,
            Json(json!({
                "action": { "name": "hangup" }
            })),
        )
            .into_response();
    }

    if ev_name == "dice" {
        let result = event.get("result").and_then(Value::as_str).unwrap_or("");
        let reason = event.get("reason").and_then(Value::as_str).unwrap_or("");
        if let (Some(store), Some(next_status)) =
            (&state.data_store, map_sinch_dice_outcome(result, reason))
        {
            if let Ok(Some(log)) = store.find_call_log_by_provider_call_id(call_id).await {
                if !may_report_on(&signed_by, log.project_id.as_deref()) {
                    return refused();
                }
                apply_call_callback_update(
                    store.as_ref(),
                    &log,
                    next_status,
                    None,
                    None,
                    config_of_accounts(&signed_by, log.project_id.as_deref()),
                    DeliveryProvider::Sinch,
                )
                .await;
            }
        }
        return (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    }

    // ACE / ICE: return SVAML instruction speaking the alert message and hanging up.
    let mut spoken = "OneUptime alert notification.".to_owned();
    if let Some(store) = &state.data_store {
        if let Ok(Some(log)) = store.find_call_log_by_provider_call_id(call_id).await {
            if !may_report_on(&signed_by, log.project_id.as_deref()) {
                return refused();
            }
            if let Ok(Some(call_data)) = store.find_call_log_call_data(&log.id).await {
                if let Some(msg) = extract_spoken_message(&call_data) {
                    spoken = msg;
                }
            }
        }
    }
    (
        StatusCode::OK,
        Json(json!({
            "instructions": [{ "name": "say", "text": spoken }],
            "action": { "name": "hangup" }
        })),
    )
        .into_response()
}

/// `POST /call/sip-status-callback/{call_log_id}/{token}` (`SipVoiceGatewayCallback.ts`).
pub async fn handle_sip_voice_gateway_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((call_log_id, token)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "call log store not configured");
    };
    let Ok(Some(log)) = store.find_call_log_for_callback(&call_log_id).await else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback");
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let proj_secrets = collect_project_secrets(
        &state,
        log.project_id.as_deref(),
        "SipVoiceGateway",
        &["gatewaySecret", "sharedSecret", "secret"],
    )
    .await;
    let secrets = merge_unique(
        &state.alt_callback_secrets.sip_gateway_secrets,
        proj_secrets,
    );
    let sig = header_str(&headers, "x-oneuptime-signature").unwrap_or("");
    let raw_body = String::from_utf8_lossy(&body);
    // Parity with Node SipVoiceGatewayCallback.ts (#14454 Finding 2):
    // When a shared secret is configured, verify HMAC; when no secret is configured,
    // authenticate on the per-call statusCallbackToken alone.
    if !secrets.is_empty()
        && !secrets
            .iter()
            .any(|sec| verify_sip_voice_gateway_signature(&raw_body, sig, sec))
    {
        return json_error(StatusCode::FORBIDDEN, "invalid sip voice gateway signature");
    }

    let parsed = serde_json::from_slice::<Value>(&body).ok();
    let raw_status = parsed
        .as_ref()
        .and_then(|v| {
            v.get("status")
                .or_else(|| v.get("outcome"))
                .or_else(|| v.get("callStatus"))
                .and_then(Value::as_str)
        })
        .unwrap_or("");
    let sip_code = parsed.as_ref().and_then(|v| {
        v.get("sipStatusCode")
            .or_else(|| v.get("sipCode"))
            .and_then(|c| {
                c.as_u64()
                    .map(|n| n.to_string())
                    .or_else(|| c.as_str().map(str::to_owned))
            })
    });
    let dtmf_digit = parsed
        .as_ref()
        .and_then(|v| v.get("dtmfDigit").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let composed_message = Some(sip_voice_gateway_status_message(
        parsed.as_ref(),
        raw_status,
        sip_code.as_deref(),
        dtmf_digit,
    ));

    if let (Some(digit), Some(tid)) = (dtmf_digit, log.user_on_call_log_timeline_id.as_deref()) {
        if matches!(digit, "1" | "2" | "3") {
            let _ = store.apply_on_call_keypad_digit(tid, digit).await;
        }
    }

    if let Some(next_status) = map_sip_voice_gateway_outcome(raw_status) {
        apply_call_callback_update(
            store.as_ref(),
            &log,
            next_status,
            composed_message.as_deref(),
            sip_code.as_deref(),
            crate::delivery_reports::provider_config_of_query(query.as_deref()),
            DeliveryProvider::SipVoiceGateway,
        )
        .await;
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// What a SIP Voice Gateway status callback writes as the call's status message, as Node's
/// `processSipVoiceGatewayStatusCallback` wrote it: the gateway's `statusMessage` (else that
/// the gateway reported the status), then its SIP code and the key pressed, in brackets.
pub fn sip_voice_gateway_status_message(
    body: Option<&Value>,
    raw_status: &str,
    sip_code: Option<&str>,
    dtmf_digit: Option<&str>,
) -> String {
    let base = body
        .and_then(|v| v.get("statusMessage"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(
            || format!("SIP Voice Gateway reported call status: {raw_status}."),
            str::to_owned,
        );
    let details: Vec<String> = sip_code
        .map(|code| format!("SIP {code}"))
        .into_iter()
        .chain(dtmf_digit.map(|digit| format!("DTMF {digit}")))
        .collect();
    if details.is_empty() {
        base
    } else {
        format!("{base} ({})", details.join(", "))
    }
}

fn extract_spoken_message(call_data: &Value) -> Option<String> {
    if let Some(msg) = call_data.get("message").and_then(Value::as_str) {
        let t = msg.trim();
        if !t.is_empty() {
            return Some(t.to_owned());
        }
    }
    let items = call_data
        .get("steps")
        .or_else(|| call_data.get("data"))
        .and_then(Value::as_array)?;
    let mut parts = Vec::new();
    for item in items {
        if let Some(msg) = item
            .get("message")
            .or_else(|| item.get("sayMessage"))
            .and_then(Value::as_str)
        {
            let t = msg.trim();
            if !t.is_empty() {
                parts.push(t.to_owned());
            }
        }
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A report that came in on the project's own account counts on it, as Node's
    /// `resolveAuthorizedAwsAccount` picked it first; else on the server's own.
    #[test]
    fn a_report_counts_on_the_project_s_own_account_when_it_matched() {
        let project = "6f1c-project";
        let both = [None, Some(project.to_uppercase())];
        assert_eq!(
            config_of_accounts(&both, Some(project)),
            DeliveryConfig::Project
        );
        let servers = [None, Some("another-project".to_string())];
        assert_eq!(
            config_of_accounts(&servers, Some(project)),
            DeliveryConfig::Server
        );
        assert_eq!(config_of_accounts(&both, None), DeliveryConfig::Server);
    }
}
