//! Twilio Voice/SMS, exact TwiML builder (`<= 4,000` bytes), Twilio HMAC-SHA1
//! webhook signature & dual-lock callback verification, Call & SMS Gateway
//! (`version: 1`, `3` attempts `[1s, 4s]`), Alternative Telephony Provider
//! Dispatcher (all 10 alternative providers), and PhoneNumber lifecycle service.

use crate::email::sign_aws_sigv4;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use http::{HeaderMap, HeaderName, HeaderValue};
use ou_http_kit::{sign_oneuptime_webhook, verify_sha256_signature};
use ou_markdown::{
    fit_text_to_length, fit_texts_to_budget, utf16_len, MAX_CALL_AND_SMS_GATEWAY_MESSAGE_LENGTH,
    MAX_CALL_TWIML_LENGTH, MAX_SMS_LENGTH, TRUNCATED_TEXT_NOTE_PLAIN,
};
use reqwest::{redirect, Client};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha1::Sha1;
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::time::Duration;
use subtle::ConstantTimeEq;
use thiserror::Error;
use uuid::Uuid;

// ============================================================================
// Constants & Errors
// ============================================================================

/// Twilio status callback retry fragment appended to webhook URLs.
pub const TWILIO_CALLBACK_RETRY_FRAGMENT: &str = "#rc=3&rp=ct,5xx";
/// Twilio AMD machine detection mode.
pub const TWILIO_MACHINE_DETECTION_MODE: &str = "DetectMessageEnd";
/// Call & SMS Gateway payload schema version.
pub const CALL_AND_SMS_GATEWAY_PAYLOAD_VERSION: u32 = 1;
/// Call & SMS Gateway User-Agent header.
pub const CALL_AND_SMS_GATEWAY_USER_AGENT: &str = "OneUptime-CallAndSmsGateway/1.0";
/// Call & SMS Gateway maximum request body length (`200,000` chars).
pub const MAX_SIGNED_WEBHOOK_BODY_LENGTH: usize = 200_000;
/// Maximum TwiML iterative shrinking passes.
const MAX_TWIML_FIT_ATTEMPTS: usize = 4;

/// Errors returned by voice, SMS, telephony gateway, and phone number operations.
#[derive(Debug, Error)]
pub enum TelephonyError {
    /// Invalid request parameter or configuration.
    #[error("invalid telephony input: {0}")]
    Validation(String),
    /// Provider HTTP API rejected the request.
    #[error("{provider} returned HTTP {status_code}: {message}")]
    Provider {
        /// Provider name.
        provider: String,
        /// HTTP status code.
        status_code: u16,
        /// Error detail.
        message: String,
    },
    /// Transport / network error.
    #[error("telephony transport error: {0}")]
    Transport(String),
}

// ============================================================================
// 1. TwiML Builder (Fitted to 4,000 Bytes) + Speech Fallback + Keypad Tokens
// ============================================================================

/// One step in a voice call script rendered to TwiML.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TwimlStep {
    /// Spoken message (`<Say>`).
    Say {
        /// Text to speak.
        message: String,
    },
    /// Silence pause (`<Pause length="N"/>`).
    Pause {
        /// Seconds to pause (`1..=60`).
        seconds: u32,
    },
    /// DTMF keypad gather (`<Gather input="dtmf" ...>`).
    Gather {
        /// Action callback URL invoked when digits are entered.
        action_url: String,
        /// Expected number of digits (`1`).
        num_digits: u32,
        /// Seconds to wait before timing out.
        timeout_seconds: u32,
        /// Prompt spoken inside `<Gather>`.
        intro_message: String,
        /// Optional fallback message spoken if no digits are pressed.
        no_input_message: Option<String>,
    },
    /// Forward call to phone number (`<Dial><Number>`).
    Dial {
        /// Target E.164 phone number.
        phone_number: String,
        /// Optional caller ID override.
        caller_id: Option<String>,
    },
    /// Terminate call (`<Hangup/>`).
    Hangup,
}

/// Resolved voice & language attributes for Twilio `<Say>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpokenVoice {
    /// Twilio / Polly voice identifier (e.g. `Polly.Joanna`, `Polly.Vicki`, `alice`).
    pub voice: String,
    /// BCP-47 speech language tag (e.g. `en-US`, `de-DE`).
    pub language: String,
    /// True when the requested language had no TTS voice and fell back to English.
    pub fell_back_to_english: bool,
}

/// Resolves a reader language + optional preferred voice with automatic English fallback.
pub fn resolve_spoken_voice(language: &str, preferred_voice: Option<&str>) -> SpokenVoice {
    let norm = language.trim().to_ascii_lowercase();
    let (default_voice, bcp47, fallback) = match norm.as_str() {
        "" | "en" | "en-us" => ("Polly.Joanna", "en-US", false),
        "en-gb" => ("Polly.Amy", "en-GB", false),
        "de" | "de-de" => ("Polly.Vicki", "de-DE", false),
        "fr" | "fr-fr" => ("Polly.Lea", "fr-FR", false),
        "es" | "es-es" => ("Polly.Lucia", "es-ES", false),
        "pt" | "pt-br" => ("Polly.Camila", "pt-BR", false),
        "ja" | "ja-jp" => ("Polly.Mizuki", "ja-JP", false),
        "zh" | "zh-cn" => ("Polly.Zhiyu", "cmn-CN", false),
        // Unsupported language (e.g. Persian "fa") falls back cleanly to English.
        _ => ("Polly.Joanna", "en-US", true),
    };
    let voice = preferred_voice
        .map(str::trim)
        .filter(|v| !v.is_empty() && !fallback)
        .unwrap_or(default_voice)
        .to_owned();
    SpokenVoice {
        voice,
        language: bcp47.to_owned(),
        fell_back_to_english: fallback,
    }
}

fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

fn twiml_text_escaped_len(text: &str) -> usize {
    let mut len = utf16_len(text);
    for b in text.bytes() {
        if b == b'&' {
            len += 4; // &amp;
        } else if b == b'<' || b == b'>' {
            len += 3; // &lt; / &gt;
        }
    }
    len
}

fn render_twiml_raw(steps: &[TwimlStep], voice: &SpokenVoice) -> String {
    let v = xml_escape(&voice.voice);
    let lang = xml_escape(&voice.language);
    let mut out = String::from(r#"<?xml version="1.0" encoding="UTF-8"?><Response>"#);

    for step in steps {
        match step {
            TwimlStep::Say { message } => {
                out.push_str(&format!(
                    r#"<Say voice="{v}" language="{lang}">{}</Say>"#,
                    xml_escape(message)
                ));
            }
            TwimlStep::Pause { seconds } => {
                let secs = (*seconds).clamp(1, 60);
                out.push_str(&format!(r#"<Pause length="{secs}"/>"#));
            }
            TwimlStep::Gather {
                action_url,
                num_digits,
                timeout_seconds,
                intro_message,
                no_input_message,
            } => {
                out.push_str(&format!(
                    r##"<Gather input="dtmf" numDigits="{}" timeout="{}" finishOnKey="#" action="{}">"##,
                    (*num_digits).max(1),
                    (*timeout_seconds).clamp(1, 60),
                    xml_escape(action_url)
                ));
                if !intro_message.is_empty() {
                    out.push_str(&format!(
                        r#"<Say voice="{v}" language="{lang}">{}</Say>"#,
                        xml_escape(intro_message)
                    ));
                }
                out.push_str("</Gather>");
                if let Some(no_in) = no_input_message.as_deref().filter(|s| !s.is_empty()) {
                    out.push_str(&format!(
                        r#"<Say voice="{v}" language="{lang}">{}</Say>"#,
                        xml_escape(no_in)
                    ));
                }
            }
            TwimlStep::Dial {
                phone_number,
                caller_id,
            } => {
                if let Some(cid) = caller_id.as_deref().filter(|s| !s.is_empty()) {
                    out.push_str(&format!(
                        r#"<Dial callerId="{}"><Number>{}</Number></Dial>"#,
                        xml_escape(cid),
                        xml_escape(phone_number)
                    ));
                } else {
                    out.push_str(&format!(
                        r#"<Dial><Number>{}</Number></Dial>"#,
                        xml_escape(phone_number)
                    ));
                }
            }
            TwimlStep::Hangup => out.push_str("<Hangup/>"),
        }
    }

    out.push_str("</Response>");
    out
}

/// Builds a complete TwiML XML document fitted strictly within
/// `MAX_CALL_TWIML_LENGTH` (`4,000` characters) using water-level shrinking across
/// `<Say>` and `<Gather>` prompts with GSM-7 [`TRUNCATED_TEXT_NOTE_PLAIN`].
pub fn build_twiml_for_call(
    steps: &[TwimlStep],
    language: &str,
    preferred_voice: Option<&str>,
) -> String {
    let voice = resolve_spoken_voice(language, preferred_voice);
    let initial = render_twiml_raw(steps, &voice);
    if utf16_len(&initial) <= MAX_CALL_TWIML_LENGTH {
        return initial;
    }

    let mut texts: Vec<String> = Vec::new();
    for step in steps {
        match step {
            TwimlStep::Say { message } => texts.push(message.clone()),
            TwimlStep::Gather {
                intro_message,
                no_input_message,
                ..
            } => {
                texts.push(intro_message.clone());
                if let Some(m) = no_input_message {
                    texts.push(m.clone());
                }
            }
            _ => {}
        }
    }
    if texts.is_empty() {
        return initial;
    }

    let initial_text_len: usize = texts.iter().map(|t| twiml_text_escaped_len(t)).sum();
    let overhead = utf16_len(&initial).saturating_sub(initial_text_len);
    let mut text_budget = MAX_CALL_TWIML_LENGTH.saturating_sub(overhead);
    let mut current_twiml = initial;

    for _ in 0..MAX_TWIML_FIT_ATTEMPTS {
        let fitted = fit_texts_to_budget(
            &texts,
            text_budget,
            |s, _| twiml_text_escaped_len(s),
            |_| TRUNCATED_TEXT_NOTE_PLAIN,
        );
        let mut idx = 0usize;
        let rebuilt_steps: Vec<TwimlStep> = steps
            .iter()
            .map(|step| match step {
                TwimlStep::Say { .. } => {
                    let msg = fitted.get(idx).cloned().unwrap_or_default();
                    idx += 1;
                    TwimlStep::Say { message: msg }
                }
                TwimlStep::Gather {
                    action_url,
                    num_digits,
                    timeout_seconds,
                    no_input_message,
                    ..
                } => {
                    let intro = fitted.get(idx).cloned().unwrap_or_default();
                    idx += 1;
                    let no_in = no_input_message.as_ref().map(|_| {
                        let m = fitted.get(idx).cloned().unwrap_or_default();
                        idx += 1;
                        m
                    });
                    TwimlStep::Gather {
                        action_url: action_url.clone(),
                        num_digits: *num_digits,
                        timeout_seconds: *timeout_seconds,
                        intro_message: intro,
                        no_input_message: no_in,
                    }
                }
                other => other.clone(),
            })
            .collect();

        current_twiml = render_twiml_raw(&rebuilt_steps, &voice);
        if utf16_len(&current_twiml) <= MAX_CALL_TWIML_LENGTH {
            return current_twiml;
        }
        text_budget = (text_budget * 8) / 10;
    }

    current_twiml
}

/// Signs an on-call DTMF keypad action token (`HMAC-SHA256(secret, "{timeline_id}:{action}:{expires}")`).
pub fn sign_keypad_token(secret: &str, timeline_id: &str, action: &str, expires_at: i64) -> String {
    let payload = format!("{timeline_id}:{action}:{expires_at}");
    let mut mac = match Hmac::<Sha256>::new_from_slice(secret.as_bytes()) {
        Ok(m) => m,
        Err(_) => return String::new(),
    };
    mac.update(payload.as_bytes());
    let sig = hex::encode(mac.finalize().into_bytes());
    format!("{expires_at}.{sig}")
}

/// Verifies an on-call DTMF keypad action token in constant time and checks expiration.
pub fn verify_keypad_token(
    secret: &str,
    timeline_id: &str,
    action: &str,
    token: &str,
    now_secs: i64,
) -> bool {
    let Some((exp_str, presented_hex)) = token.split_once('.') else {
        return false;
    };
    let Ok(expires_at) = exp_str.parse::<i64>() else {
        return false;
    };
    if expires_at < now_secs {
        return false;
    }
    let expected = sign_keypad_token(secret, timeline_id, action, expires_at);
    let Some((_, expected_hex)) = expected.split_once('.') else {
        return false;
    };
    presented_hex.len() == expected_hex.len()
        && bool::from(presented_hex.as_bytes().ct_eq(expected_hex.as_bytes()))
}

// ============================================================================
// 2. TwilioWebhookSignature (HMAC-SHA1 Base64 + Dual-Lock :token)
// ============================================================================

/// Computes Twilio's `X-Twilio-Signature`: `base64(HMAC-SHA1(auth_token, url + sorted_params))`.
pub fn compute_twilio_signature(
    auth_token: &str,
    url: &str,
    params: &BTreeMap<String, Vec<String>>,
) -> String {
    let mut data = String::from(url);
    for (k, values) in params {
        for v in values {
            data.push_str(k);
            data.push_str(v);
        }
    }
    let mut mac = match Hmac::<Sha1>::new_from_slice(auth_token.as_bytes()) {
        Ok(m) => m,
        Err(_) => return String::new(),
    };
    mac.update(data.as_bytes());
    STANDARD.encode(mac.finalize().into_bytes())
}

/// Verifies Twilio's `X-Twilio-Signature` header against candidate public URLs
/// (reconstructed from forwarded headers + ingress `/api/notification` -> `/notification` rewrite)
/// AND optional dual-lock URL `:token` in constant time.
pub fn verify_twilio_webhook_signature(
    auth_token: &str,
    signature_header: &str,
    candidate_urls: &[String],
    params: &BTreeMap<String, Vec<String>>,
    expected_url_token: Option<&str>,
    presented_url_token: Option<&str>,
) -> bool {
    if auth_token.is_empty() || signature_header.trim().is_empty() {
        return false;
    }
    if let Some(exp_tok) = expected_url_token {
        let pres = presented_url_token.unwrap_or("");
        if exp_tok.is_empty()
            || pres.len() != exp_tok.len()
            || !bool::from(pres.as_bytes().ct_eq(exp_tok.as_bytes()))
        {
            return false;
        }
    }
    let sig = signature_header.trim();
    candidate_urls.iter().any(|url| {
        let expected = compute_twilio_signature(auth_token, url, params);
        expected.len() == sig.len() && bool::from(expected.as_bytes().ct_eq(sig.as_bytes()))
    })
}

/// Masks a Twilio Account SID (`AC…1234`) for refusal logs without leaking secrets.
pub fn mask_twilio_account_sid(sid: &str) -> String {
    let clean: String = sid.chars().filter(char::is_ascii_alphanumeric).collect();
    if clean.len() != 34 {
        return "invalid Twilio account SID".to_owned();
    }
    format!("{}…{}", &clean[..2], &clean[clean.len() - 4..])
}

/// Rewrites internal `/api/notification/...` path to public `/notification/...` path for signature verification.
pub fn rewrite_twilio_public_path(path: &str) -> String {
    if path == "/api/notification" {
        "/notification".to_owned()
    } else if let Some(rest) = path.strip_prefix("/api/notification/") {
        format!("/notification/{rest}")
    } else if let Some(rest) = path.strip_prefix("/api/notification?") {
        format!("/notification?{rest}")
    } else {
        path.to_owned()
    }
}

/// Appends `#rc=3&rp=ct,5xx` to a Twilio status callback URL if not already present.
pub fn with_twilio_callback_retry_fragment(url: &str) -> String {
    if url.contains('#') {
        url.to_owned()
    } else {
        format!("{url}{TWILIO_CALLBACK_RETRY_FRAGMENT}")
    }
}

// ============================================================================
// 3. Twilio SMS & Voice Client
// ============================================================================

/// Twilio REST API v2010 client (SMS, Voice Call, Phone Numbers).
#[derive(Debug, Clone)]
pub struct TwilioClient {
    /// Twilio Account SID (`AC...`).
    pub account_sid: String,
    /// Twilio Auth Token.
    pub auth_token: String,
    /// Default From E.164 number.
    pub from_number: String,
    /// Base URL (`https://api.twilio.com` or local mock server URL).
    pub base_url: String,
    client: Client,
}

impl TwilioClient {
    /// Creates a new non-redirecting Twilio client.
    pub fn new(
        account_sid: impl Into<String>,
        auth_token: impl Into<String>,
        from_number: impl Into<String>,
        base_url: Option<String>,
    ) -> Self {
        let client = Client::builder()
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            account_sid: account_sid.into(),
            auth_token: auth_token.into(),
            from_number: from_number.into(),
            base_url: base_url.unwrap_or_else(|| "https://api.twilio.com".to_owned()),
            client,
        }
    }

    fn auth_header(&self) -> Result<HeaderValue, TelephonyError> {
        let basic = STANDARD.encode(format!("{}:{}", self.account_sid, self.auth_token).as_bytes());
        HeaderValue::from_str(&format!("Basic {basic}"))
            .map_err(|e| TelephonyError::Validation(e.to_string()))
    }

    /// Sends an SMS fitted to `MAX_SMS_LENGTH` (`1,600`) with GSM-7 truncation note.
    pub async fn send_sms(
        &self,
        to: &str,
        body: &str,
        status_callback_url: Option<&str>,
    ) -> Result<String, TelephonyError> {
        let fitted = fit_text_to_length(body, MAX_SMS_LENGTH, TRUNCATED_TEXT_NOTE_PLAIN);
        let url = format!(
            "{}/2010-04-01/Accounts/{}/Messages.json",
            self.base_url.trim_end_matches('/'),
            self.account_sid
        );
        let mut form = vec![
            ("To", to.to_owned()),
            ("From", self.from_number.clone()),
            ("Body", fitted),
        ];
        if let Some(cb) = status_callback_url {
            form.push(("StatusCallback", with_twilio_callback_retry_fragment(cb)));
        }

        let resp = self
            .client
            .post(&url)
            .header(http::header::AUTHORIZATION, self.auth_header()?)
            .form(&form)
            .send()
            .await
            .map_err(|e| TelephonyError::Transport(e.to_string()))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(TelephonyError::Provider {
                provider: "Twilio".to_owned(),
                status_code: status.as_u16(),
                message: text,
            });
        }
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        Ok(parsed
            .get("sid")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned())
    }

    /// Places a Twilio voice call with `DetectMessageEnd` AMD, fitted TwiML (`<= 4,000`),
    /// and `#rc=3&rp=ct,5xx` retry fragment on status callback URL.
    pub async fn make_call(
        &self,
        to: &str,
        steps: &[TwimlStep],
        language: &str,
        preferred_voice: Option<&str>,
        status_callback_url: Option<&str>,
        enable_amd: bool,
    ) -> Result<String, TelephonyError> {
        let twiml = build_twiml_for_call(steps, language, preferred_voice);
        let url = format!(
            "{}/2010-04-01/Accounts/{}/Calls.json",
            self.base_url.trim_end_matches('/'),
            self.account_sid
        );
        let mut form = vec![
            ("To", to.to_owned()),
            ("From", self.from_number.clone()),
            ("Twiml", twiml),
        ];
        if enable_amd {
            form.push(("MachineDetection", TWILIO_MACHINE_DETECTION_MODE.to_owned()));
        }
        if let Some(cb) = status_callback_url {
            form.push(("StatusCallback", with_twilio_callback_retry_fragment(cb)));
        }

        let resp = self
            .client
            .post(&url)
            .header(http::header::AUTHORIZATION, self.auth_header()?)
            .form(&form)
            .send()
            .await
            .map_err(|e| TelephonyError::Transport(e.to_string()))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(TelephonyError::Provider {
                provider: "Twilio".to_owned(),
                status_code: status.as_u16(),
                message: text,
            });
        }
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        Ok(parsed
            .get("sid")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned())
    }

    /// Searches available phone numbers in a country (`US`, `GB`, etc.).
    pub async fn search_available_numbers(
        &self,
        country_iso: &str,
        area_code: Option<&str>,
    ) -> Result<Vec<AvailablePhoneNumber>, TelephonyError> {
        let mut url = format!(
            "{}/2010-04-01/Accounts/{}/AvailablePhoneNumbers/{}/Local.json",
            self.base_url.trim_end_matches('/'),
            self.account_sid,
            country_iso.trim().to_ascii_uppercase()
        );
        if let Some(ac) = area_code.filter(|s| !s.is_empty()) {
            url.push_str(&format!("?AreaCode={ac}"));
        }
        let resp = self
            .client
            .get(&url)
            .header(http::header::AUTHORIZATION, self.auth_header()?)
            .send()
            .await
            .map_err(|e| TelephonyError::Transport(e.to_string()))?;
        let status = resp.status();
        let body: Value = resp
            .json()
            .await
            .map_err(|e| TelephonyError::Transport(e.to_string()))?;
        if !status.is_success() {
            return Err(TelephonyError::Provider {
                provider: "Twilio".to_owned(),
                status_code: status.as_u16(),
                message: body.to_string(),
            });
        }
        let nums = body
            .get("available_phone_numbers")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        Some(AvailablePhoneNumber {
                            phone_number: item.get("phone_number")?.as_str()?.to_owned(),
                            friendly_name: item
                                .get("friendly_name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned(),
                            iso_country: item
                                .get("iso_country")
                                .and_then(Value::as_str)
                                .unwrap_or(country_iso)
                                .to_owned(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(nums)
    }

    /// Purchases a phone number and configures optional voice webhook URL.
    pub async fn purchase_number(
        &self,
        phone_number: &str,
        voice_url: Option<&str>,
    ) -> Result<PurchasedPhoneNumber, TelephonyError> {
        let url = format!(
            "{}/2010-04-01/Accounts/{}/IncomingPhoneNumbers.json",
            self.base_url.trim_end_matches('/'),
            self.account_sid
        );
        let mut form = vec![("PhoneNumber", phone_number.to_owned())];
        if let Some(vu) = voice_url {
            form.push(("VoiceUrl", vu.to_owned()));
        }
        let resp = self
            .client
            .post(&url)
            .header(http::header::AUTHORIZATION, self.auth_header()?)
            .form(&form)
            .send()
            .await
            .map_err(|e| TelephonyError::Transport(e.to_string()))?;
        let status = resp.status();
        let body: Value = resp
            .json()
            .await
            .map_err(|e| TelephonyError::Transport(e.to_string()))?;
        if !status.is_success() {
            return Err(TelephonyError::Provider {
                provider: "Twilio".to_owned(),
                status_code: status.as_u16(),
                message: body.to_string(),
            });
        }
        Ok(PurchasedPhoneNumber {
            sid: body
                .get("sid")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            phone_number: body
                .get("phone_number")
                .and_then(Value::as_str)
                .unwrap_or(phone_number)
                .to_owned(),
        })
    }

    /// Idempotently releases a purchased phone number (HTTP `404` counts as already released).
    pub async fn release_number(&self, incoming_number_sid: &str) -> Result<bool, TelephonyError> {
        let url = format!(
            "{}/2010-04-01/Accounts/{}/IncomingPhoneNumbers/{}.json",
            self.base_url.trim_end_matches('/'),
            self.account_sid,
            incoming_number_sid
        );
        let resp = self
            .client
            .delete(&url)
            .header(http::header::AUTHORIZATION, self.auth_header()?)
            .send()
            .await
            .map_err(|e| TelephonyError::Transport(e.to_string()))?;
        let status = resp.status();
        if status.is_success() {
            return Ok(true);
        }
        if status.as_u16() == 404 {
            // Idempotent: number was already released.
            return Ok(false);
        }
        let msg = resp.text().await.unwrap_or_default();
        Err(TelephonyError::Provider {
            provider: "Twilio".to_owned(),
            status_code: status.as_u16(),
            message: msg,
        })
    }
}

/// Phone number search result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvailablePhoneNumber {
    /// E.164 phone number.
    pub phone_number: String,
    /// Human-readable display number.
    pub friendly_name: String,
    /// ISO-3166 alpha-2 country code.
    pub iso_country: String,
}

/// Purchased phone number handle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurchasedPhoneNumber {
    /// Provider phone number resource SID.
    pub sid: String,
    /// E.164 phone number.
    pub phone_number: String,
}

// ============================================================================
// 4. Call & SMS Gateway (`version: 1`, 3 attempts `[1s, 4s]`, Dual-Lock Callback)
// ============================================================================

/// Event type dispatched to the Call & SMS Gateway.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CallAndSmsGatewayEvent {
    /// Outbound SMS message.
    Sms,
    /// Outbound voice call.
    Call,
    /// Connectivity test event (gateway returns 2xx without dialing).
    Test,
}

impl CallAndSmsGatewayEvent {
    /// Header string sent in `X-OneUptime-Event`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sms => "sms",
            Self::Call => "call",
            Self::Test => "test",
        }
    }
}

/// Localized spoken call content attached in `inLanguage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayInLanguage {
    /// BCP-47 language code (e.g. `de`, `pt`, `zh-TW`).
    pub language: String,
    /// Localized call script fitted to `MAX_CALL_AND_SMS_GATEWAY_MESSAGE_LENGTH`.
    pub message: String,
}

/// On-call action links passed to the Call & SMS Gateway.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayActionLinks {
    /// Signed acknowledge action link.
    pub acknowledge: String,
    /// Signed escalate action link.
    pub escalate: String,
    /// Signed resolve action link.
    pub resolve: String,
}

/// Input to construct a Call & SMS Gateway `version: 1` JSON payload.
#[derive(Debug, Clone)]
pub struct GatewayPayloadInput {
    /// `sms` or `call`.
    pub event: CallAndSmsGatewayEvent,
    /// Stable message ID across retries.
    pub id: String,
    /// Creation timestamp.
    pub sent_at: DateTime<Utc>,
    /// Recipient E.164 number (`None` for `Test`).
    pub to: Option<String>,
    /// Message text (fitted to `16,384` chars).
    pub message: String,
    /// Marks OTP / sensitive messages so gateways redact logs.
    pub is_sensitive: bool,
    /// Optional project `(id, name)` reference.
    pub project: Option<(String, String)>,
    /// Optional on-call action links.
    pub actions: Option<GatewayActionLinks>,
    /// Optional localized spoken text (calls only).
    pub in_language: Option<GatewayInLanguage>,
    /// Optional signed status callback URL.
    pub status_callback_url: Option<String>,
}

/// Builds the contract `version: 1` Call & SMS Gateway JSON payload.
pub fn build_call_and_sms_gateway_payload(input: &GatewayPayloadInput) -> Value {
    let fitted_msg = fit_text_to_length(
        &input.message,
        MAX_CALL_AND_SMS_GATEWAY_MESSAGE_LENGTH,
        TRUNCATED_TEXT_NOTE_PLAIN,
    );
    let in_lang_val = if input.event == CallAndSmsGatewayEvent::Call {
        input.in_language.as_ref().and_then(|il| {
            let lang = il.language.trim();
            let msg = il.message.trim();
            if lang.is_empty() || msg.is_empty() {
                None
            } else {
                Some(json!({
                    "language": lang,
                    "message": fit_text_to_length(msg, MAX_CALL_AND_SMS_GATEWAY_MESSAGE_LENGTH, TRUNCATED_TEXT_NOTE_PLAIN),
                }))
            }
        })
    } else {
        None
    };

    let mut obj = json!({
        "version": CALL_AND_SMS_GATEWAY_PAYLOAD_VERSION,
        "event": input.event.as_str(),
        "id": input.id,
        "sentAt": input.sent_at.to_rfc3339(),
        "to": input.to,
        "message": fitted_msg,
        "isSensitive": input.is_sensitive,
        "project": input.project.as_ref().map(|(id, name)| json!({"id": id, "name": name})),
        "actions": input.actions,
        "inLanguage": in_lang_val,
    });
    if let Some(cb) = &input.status_callback_url {
        if let Some(map) = obj.as_object_mut() {
            map.insert("statusCallbackUrl".to_owned(), Value::String(cb.clone()));
        }
    }
    obj
}

/// Outcome of posting to the Call & SMS Gateway.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewaySendOutcome {
    /// True when the gateway accepted the request with 2xx.
    pub delivered: bool,
    /// Last HTTP status code received.
    pub status_code: Option<u16>,
    /// Total attempts executed (`1..=3`).
    pub attempts: u32,
    /// Human-readable delivery or error message.
    pub message: String,
}

/// Signed HTTP client for the installation's own Call & SMS Gateway (3 attempts `[1s, 4s]`).
#[derive(Debug, Clone)]
pub struct CallAndSmsGatewayClient {
    /// Gateway endpoint URL.
    pub url: String,
    /// Shared HMAC-SHA256 signing secret.
    pub secret: String,
    /// Retry delays before attempt 2 and attempt 3 (default `[1s, 4s]`).
    pub retry_delays: [Duration; 2],
    client: Client,
}

impl CallAndSmsGatewayClient {
    /// Creates a new Call & SMS Gateway client with default `[1s, 4s]` retry schedule.
    pub fn new(url: impl Into<String>, secret: impl Into<String>) -> Self {
        let client = Client::builder()
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            url: url.into(),
            secret: secret.into(),
            retry_delays: [Duration::from_secs(1), Duration::from_secs(4)],
            client,
        }
    }

    /// Sends a signed payload (`X-OneUptime-Event`, `X-OneUptime-Signature: sha256=<hex>`)
    /// with up to 3 attempts, retrying only transport failures and `408 | 429 | 5xx`.
    pub async fn send(&self, event: CallAndSmsGatewayEvent, payload: &Value) -> GatewaySendOutcome {
        let body = payload.to_string();
        if body.len() > MAX_SIGNED_WEBHOOK_BODY_LENGTH {
            return GatewaySendOutcome {
                delivered: false,
                status_code: None,
                attempts: 0,
                message: format!(
                    "Gateway payload exceeds {MAX_SIGNED_WEBHOOK_BODY_LENGTH} characters."
                ),
            };
        }

        let signature = sign_oneuptime_webhook(&self.secret, body.as_bytes());
        let mut last_status = None;
        let mut last_error = String::new();
        let mut attempts = 0u32;

        for attempt in 0..3u32 {
            if attempt > 0 {
                tokio::time::sleep(self.retry_delays[(attempt - 1) as usize]).await;
            }
            attempts += 1;
            let res = self
                .client
                .post(&self.url)
                .header(http::header::CONTENT_TYPE, "application/json")
                .header(http::header::USER_AGENT, CALL_AND_SMS_GATEWAY_USER_AGENT)
                .header("x-oneuptime-event", event.as_str())
                .header("x-oneuptime-signature", &signature)
                .body(body.clone())
                .send()
                .await;

            match res {
                Ok(resp) => {
                    let code = resp.status().as_u16();
                    last_status = Some(code);
                    if resp.status().is_success() {
                        return GatewaySendOutcome {
                            delivered: true,
                            status_code: Some(code),
                            attempts,
                            message: format!("Delivered to Call and SMS gateway (HTTP {code})."),
                        };
                    }
                    last_error = format!("HTTP {code}");
                    let retryable = code == 408 || code == 429 || code >= 500;
                    if !retryable {
                        break;
                    }
                }
                Err(err) => {
                    last_status = None;
                    last_error = err.to_string();
                }
            }
        }

        GatewaySendOutcome {
            delivered: false,
            status_code: last_status,
            attempts,
            message: format!("Not delivered after {attempts} attempt(s): {last_error}"),
        }
    }
}

/// Verifies a dual-lock Call & SMS Gateway status callback: checks BOTH
/// `X-OneUptime-Signature: sha256=<hex>` AND constant-time URL `:token`.
pub fn verify_gateway_status_callback(
    secret: &str,
    signature_header: &str,
    raw_body: &[u8],
    expected_url_token: &str,
    presented_url_token: &str,
) -> bool {
    if expected_url_token.is_empty()
        || presented_url_token.len() != expected_url_token.len()
        || !bool::from(
            presented_url_token
                .as_bytes()
                .ct_eq(expected_url_token.as_bytes()),
        )
    {
        return false;
    }
    verify_sha256_signature(secret, raw_body, signature_header)
}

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
    /// Telnyx Messaging / Call Control v2.
    Telnyx,
    /// Vonage SMS / Voice API.
    Vonage,
    /// Plivo SMS / Voice API.
    Plivo,
    /// Azure Communication Services (ACS).
    AzureAcs,
    /// Sinch SMS / Voice API.
    Sinch,
    /// SIP Voice Gateway HTTP bridge.
    SipVoiceGateway,
}

/// Configuration for dispatching through any alternative telephony provider.
#[derive(Debug, Clone)]
pub struct AlternativeProviderConfig {
    /// Selected provider kind.
    pub kind: TelephonyProviderKind,
    /// Provider API base URL (e.g. `https://api.telnyx.com` or local mock URL).
    pub base_url: String,
    /// Primary credential (API key / Account ID / Access Key ID / Gateway secret).
    pub api_key: String,
    /// Optional secondary credential (Auth token / Secret Access Key / API Secret).
    pub api_secret: Option<String>,
    /// Sender number or identifier (`from`).
    pub from: String,
    /// Optional region (AWS providers) or service plan ID (Sinch).
    pub region_or_plan: Option<String>,
    /// Optional custom JSON body template for `HttpTemplate` (`{{to}}`, `{{message}}`, `{{from}}`).
    pub body_template: Option<String>,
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

/// Unified dispatcher across all alternative telephony providers.
#[derive(Debug, Clone)]
pub struct AlternativeTelephonyDispatcher {
    client: Client,
}

impl Default for AlternativeTelephonyDispatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl AlternativeTelephonyDispatcher {
    /// Creates a new non-redirecting dispatcher.
    pub fn new() -> Self {
        let client = Client::builder()
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self { client }
    }

    /// Dispatches an SMS (`is_call == false`) or voice call (`is_call == true`)
    /// through the configured alternative telephony provider.
    pub async fn dispatch(
        &self,
        cfg: &AlternativeProviderConfig,
        to: &str,
        message: &str,
        is_call: bool,
    ) -> Result<ProviderDispatchResult, TelephonyError> {
        let fitted = if is_call {
            fit_text_to_length(
                message,
                MAX_CALL_AND_SMS_GATEWAY_MESSAGE_LENGTH,
                TRUNCATED_TEXT_NOTE_PLAIN,
            )
        } else {
            fit_text_to_length(message, MAX_SMS_LENGTH, TRUNCATED_TEXT_NOTE_PLAIN)
        };

        if cfg.kind == TelephonyProviderKind::Gateway {
            let mut gw = CallAndSmsGatewayClient::new(&cfg.base_url, &cfg.api_key);
            gw.retry_delays = [Duration::from_millis(5), Duration::from_millis(10)];
            let event = if is_call {
                CallAndSmsGatewayEvent::Call
            } else {
                CallAndSmsGatewayEvent::Sms
            };
            let payload = build_call_and_sms_gateway_payload(&GatewayPayloadInput {
                event,
                id: Uuid::new_v4().to_string(),
                sent_at: Utc::now(),
                to: Some(to.to_owned()),
                message: fitted,
                is_sensitive: false,
                project: None,
                actions: None,
                in_language: None,
                status_callback_url: None,
            });
            let out = gw.send(event, &payload).await;
            if out.delivered {
                return Ok(ProviderDispatchResult {
                    provider: TelephonyProviderKind::Gateway,
                    external_id: None,
                    status_code: out.status_code.unwrap_or(200),
                });
            }
            return Err(TelephonyError::Provider {
                provider: "Gateway".to_owned(),
                status_code: out.status_code.unwrap_or(502),
                message: out.message,
            });
        }

        let base = cfg.base_url.trim_end_matches('/');
        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );

        let (url, body_bytes): (String, Vec<u8>) = match cfg.kind {
            TelephonyProviderKind::HttpTemplate => {
                let tpl = cfg
                    .body_template
                    .as_deref()
                    .unwrap_or(r#"{"to":"{{to}}","from":"{{from}}","message":"{{message}}"}"#);
                let rendered = tpl
                    .replace("{{to}}", &json_escape_inner(to))
                    .replace("{{from}}", &json_escape_inner(&cfg.from))
                    .replace("{{message}}", &json_escape_inner(&fitted));
                if !cfg.api_key.is_empty() {
                    headers.insert(
                        http::header::AUTHORIZATION,
                        HeaderValue::from_str(&format!("Bearer {}", cfg.api_key))
                            .map_err(|e| TelephonyError::Validation(e.to_string()))?,
                    );
                }
                (base.to_owned(), rendered.into_bytes())
            }
            TelephonyProviderKind::AwsEndUserMessaging => {
                let region = cfg.region_or_plan.as_deref().unwrap_or("us-east-1");
                let target = if is_call {
                    "PinpointSMSVoiceV2.SendVoiceMessage"
                } else {
                    "PinpointSMSVoiceV2.SendTextMessage"
                };
                let body = json!({
                    "DestinationPhoneNumber": to,
                    "OriginationIdentity": cfg.from,
                    "MessageBody": fitted,
                })
                .to_string()
                .into_bytes();
                let sig_hdrs = sign_aws_sigv4(
                    "POST",
                    &format!("{base}/"),
                    region,
                    "sms-voice",
                    &cfg.api_key,
                    cfg.api_secret.as_deref().unwrap_or(""),
                    None,
                    &body,
                    Utc::now(),
                )
                .map_err(|e| TelephonyError::Validation(e.to_string()))?;
                headers.extend(sig_hdrs);
                headers.insert(
                    HeaderName::from_static("x-amz-target"),
                    HeaderValue::from_static(target),
                );
                headers.insert(
                    http::header::CONTENT_TYPE,
                    HeaderValue::from_static("application/x-amz-json-1.0"),
                );
                (format!("{base}/"), body)
            }
            TelephonyProviderKind::AmazonSns => {
                let region = cfg.region_or_plan.as_deref().unwrap_or("us-east-1");
                let body = format!(
                    "Action=Publish&PhoneNumber={}&Message={}",
                    percent_encoding::utf8_percent_encode(to, percent_encoding::NON_ALPHANUMERIC),
                    percent_encoding::utf8_percent_encode(
                        &fitted,
                        percent_encoding::NON_ALPHANUMERIC
                    )
                )
                .into_bytes();
                let sig_hdrs = sign_aws_sigv4(
                    "POST",
                    &format!("{base}/"),
                    region,
                    "sns",
                    &cfg.api_key,
                    cfg.api_secret.as_deref().unwrap_or(""),
                    None,
                    &body,
                    Utc::now(),
                )
                .map_err(|e| TelephonyError::Validation(e.to_string()))?;
                headers.extend(sig_hdrs);
                headers.insert(
                    http::header::CONTENT_TYPE,
                    HeaderValue::from_static("application/x-www-form-urlencoded"),
                );
                (format!("{base}/"), body)
            }
            TelephonyProviderKind::Telnyx => {
                headers.insert(
                    http::header::AUTHORIZATION,
                    HeaderValue::from_str(&format!("Bearer {}", cfg.api_key))
                        .map_err(|e| TelephonyError::Validation(e.to_string()))?,
                );
                let path = if is_call { "/v2/calls" } else { "/v2/messages" };
                let body = if is_call {
                    json!({ "to": to, "from": cfg.from, "connection_id": cfg.region_or_plan.as_deref().unwrap_or("default"), "answering_machine_detection": "detect", "client_state": STANDARD.encode(fitted.as_bytes()) })
                } else {
                    json!({ "to": to, "from": cfg.from, "text": fitted })
                };
                (format!("{base}{path}"), body.to_string().into_bytes())
            }
            TelephonyProviderKind::Vonage => {
                let body = if is_call {
                    headers.insert(
                        http::header::AUTHORIZATION,
                        HeaderValue::from_str(&format!("Bearer {}", cfg.api_key))
                            .map_err(|e| TelephonyError::Validation(e.to_string()))?,
                    );
                    json!({
                        "to": [{ "type": "phone", "number": to }],
                        "from": { "type": "phone", "number": cfg.from },
                        "ncco": [{ "action": "talk", "text": fitted }]
                    })
                } else {
                    json!({
                        "api_key": cfg.api_key,
                        "api_secret": cfg.api_secret.as_deref().unwrap_or(""),
                        "to": to,
                        "from": cfg.from,
                        "text": fitted
                    })
                };
                let path = if is_call { "/v1/calls" } else { "/sms/json" };
                (format!("{base}{path}"), body.to_string().into_bytes())
            }
            TelephonyProviderKind::Plivo => {
                let basic = STANDARD.encode(
                    format!(
                        "{}:{}",
                        cfg.api_key,
                        cfg.api_secret.as_deref().unwrap_or("")
                    )
                    .as_bytes(),
                );
                headers.insert(
                    http::header::AUTHORIZATION,
                    HeaderValue::from_str(&format!("Basic {basic}"))
                        .map_err(|e| TelephonyError::Validation(e.to_string()))?,
                );
                let path = if is_call {
                    format!("/v1/Account/{}/Call/", cfg.api_key)
                } else {
                    format!("/v1/Account/{}/Message/", cfg.api_key)
                };
                let body = if is_call {
                    json!({ "to": to, "from": cfg.from, "answer_url": format!("{base}/answer"), "text": fitted })
                } else {
                    json!({ "dst": to, "src": cfg.from, "text": fitted })
                };
                (format!("{base}{path}"), body.to_string().into_bytes())
            }
            TelephonyProviderKind::AzureAcs => {
                let path = if is_call {
                    "/calling/callConnections?api-version=2024-04-15"
                } else {
                    "/sms?api-version=2021-03-07"
                };
                let body = if is_call {
                    json!({ "targets": [{ "phoneNumber": { "value": to } }], "sourceCallerIdNumber": { "value": cfg.from }, "message": fitted })
                } else {
                    json!({ "from": cfg.from, "smsRecipients": [{ "to": to }], "message": fitted })
                };
                let body_bytes = body.to_string().into_bytes();
                let hash = STANDARD.encode(Sha256::digest(&body_bytes));
                headers.insert(
                    HeaderName::from_static("x-ms-content-sha256"),
                    HeaderValue::from_str(&hash)
                        .map_err(|e| TelephonyError::Validation(e.to_string()))?,
                );
                headers.insert(
                    http::header::AUTHORIZATION,
                    HeaderValue::from_str(&format!("HMAC-SHA256 {}", cfg.api_key))
                        .map_err(|e| TelephonyError::Validation(e.to_string()))?,
                );
                (format!("{base}{path}"), body_bytes)
            }
            TelephonyProviderKind::Sinch => {
                headers.insert(
                    http::header::AUTHORIZATION,
                    HeaderValue::from_str(&format!("Bearer {}", cfg.api_key))
                        .map_err(|e| TelephonyError::Validation(e.to_string()))?,
                );
                let plan = cfg.region_or_plan.as_deref().unwrap_or("plan");
                let path = if is_call {
                    "/calling/v1/callouts".to_owned()
                } else {
                    format!("/xms/v1/{plan}/batches")
                };
                let body = if is_call {
                    json!({ "method": "ttsCallout", "ttsCallout": { "cli": cfg.from, "destination": { "type": "number", "endpoint": to }, "text": fitted } })
                } else {
                    json!({ "from": cfg.from, "to": [to], "body": fitted })
                };
                (format!("{base}{path}"), body.to_string().into_bytes())
            }
            TelephonyProviderKind::SipVoiceGateway => {
                headers.insert(
                    http::header::AUTHORIZATION,
                    HeaderValue::from_str(&format!("Bearer {}", cfg.api_key))
                        .map_err(|e| TelephonyError::Validation(e.to_string()))?,
                );
                let body = json!({ "to": to, "from": cfg.from, "text": fitted, "mode": if is_call { "call" } else { "sms" } });
                (format!("{base}/v1/calls"), body.to_string().into_bytes())
            }
            TelephonyProviderKind::Twilio => {
                let tw = TwilioClient::new(
                    &cfg.api_key,
                    cfg.api_secret.as_deref().unwrap_or(""),
                    &cfg.from,
                    Some(cfg.base_url.clone()),
                );
                let sid = if is_call {
                    tw.make_call(
                        to,
                        &[TwimlStep::Say { message: fitted }, TwimlStep::Hangup],
                        "en-US",
                        None,
                        None,
                        true,
                    )
                    .await?
                } else {
                    tw.send_sms(to, &fitted, None).await?
                };
                return Ok(ProviderDispatchResult {
                    provider: TelephonyProviderKind::Twilio,
                    external_id: Some(sid),
                    status_code: 201,
                });
            }
            TelephonyProviderKind::Gateway => {
                return Err(TelephonyError::Validation(
                    "gateway dispatched before generic provider match".to_owned(),
                ));
            }
        };

        let resp = self
            .client
            .post(&url)
            .headers(headers)
            .body(body_bytes)
            .send()
            .await
            .map_err(|e| TelephonyError::Transport(e.to_string()))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(TelephonyError::Provider {
                provider: format!("{:?}", cfg.kind),
                status_code: status.as_u16(),
                message: text,
            });
        }
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let ext_id = parsed
            .get("id")
            .or_else(|| parsed.get("message_uuid"))
            .or_else(|| parsed.get("request_uuid"))
            .or_else(|| parsed.get("MessageId"))
            .or_else(|| parsed.pointer("/data/id"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        Ok(ProviderDispatchResult {
            provider: cfg.kind,
            external_id: ext_id,
            status_code: status.as_u16(),
        })
    }
}

fn json_escape_inner(s: &str) -> String {
    let encoded = serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""));
    encoded
        .strip_prefix('"')
        .and_then(|x| x.strip_suffix('"'))
        .unwrap_or(&encoded)
        .to_owned()
}

/// Verifies Plivo V3 webhook signature (`HMAC-SHA256(auth_token, url + nonce)` base64).
pub fn verify_plivo_v3_signature(
    auth_token: &str,
    url: &str,
    nonce: &str,
    signature_header: &str,
) -> bool {
    if auth_token.is_empty() || signature_header.is_empty() {
        return false;
    }
    let mut mac = match Hmac::<Sha256>::new_from_slice(auth_token.as_bytes()) {
        Ok(m) => m,
        Err(_) => return false,
    };
    mac.update(url.as_bytes());
    mac.update(nonce.as_bytes());
    let expected = STANDARD.encode(mac.finalize().into_bytes());
    signature_header.split(',').map(str::trim).any(|cand| {
        cand.len() == expected.len() && bool::from(cand.as_bytes().ct_eq(expected.as_bytes()))
    })
}
