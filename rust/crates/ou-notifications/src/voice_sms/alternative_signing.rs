//! Signing, payload-builder, and voice-XML/SVAML/SSML helpers for alternative telephony providers.

use super::twiml_speech::{
    escape_twiml_attribute, escape_twiml_text, prompt_timeout_seconds, to_twiml_text, TwimlStep,
};
use super::{hmac_sha256, AlternativeCallGather, TelephonyError, CALL_KEYPAD_FINISH_ON_KEY};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use md5::Md5;
use serde_json::{json, Value};
use sha2::Digest as _;
use subtle::ConstantTimeEq;
use uuid::Uuid;

/// How many times a call asks for a key again, and the seconds it waits before that (Node
/// `CALL_PROMPT_REPEATS`, `CALL_PROMPT_REPEAT_PAUSE_IN_SECONDS`).
const PROMPT_REPEATS: u32 = 1;
const PROMPT_REPEAT_PAUSE_SECONDS: u32 = 5;
/// How long an Azure call waits for the next key of several.
const AZURE_NEXT_KEY_SECONDS: u32 = 5;

/// Strips a leading `+` from an E.164 phone number (`VonageAuth.stripLeadingPlus`).
pub fn strip_leading_plus(phone: &str) -> String {
    let trimmed = phone.trim();
    trimmed.strip_prefix('+').unwrap_or(trimmed).to_owned()
}

fn decode_rsa_private_key_pem(pem_raw: &str) -> Result<RsaKeyPair, TelephonyError> {
    let normalized = if pem_raw.contains("\\n") {
        pem_raw.replace("\\n", "\n")
    } else {
        pem_raw.to_owned()
    };
    let trimmed = normalized.trim();
    let (label, is_pkcs1) = if trimmed.contains("BEGIN RSA PRIVATE KEY") {
        ("RSA PRIVATE KEY", true)
    } else if trimmed.contains("BEGIN PRIVATE KEY") {
        ("PRIVATE KEY", false)
    } else {
        return Err(TelephonyError::Validation(
            "Vonage: Private Key must be a PKCS#1 or PKCS#8 RSA PEM block.".to_owned(),
        ));
    };
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let start_idx = trimmed
        .find(&begin)
        .ok_or_else(|| TelephonyError::Validation("Vonage: missing PEM header.".to_owned()))?
        + begin.len();
    let end_idx = trimmed[start_idx..]
        .find(&end)
        .ok_or_else(|| TelephonyError::Validation("Vonage: missing PEM footer.".to_owned()))?
        + start_idx;
    let b64: String = trimmed[start_idx..end_idx]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let der = STANDARD
        .decode(&b64)
        .map_err(|e| TelephonyError::Validation(format!("Vonage: invalid PEM base64: {e}")))?;
    if is_pkcs1 {
        RsaKeyPair::from_der(&der)
    } else {
        RsaKeyPair::from_pkcs8(&der)
    }
    .map_err(|e| TelephonyError::Validation(format!("Vonage: invalid RSA private key: {e}")))
}

/// Signs a Vonage Voice API v1 RS256 Application JWT (`VonageAuth.signVonageJwt`).
pub fn sign_vonage_jwt(
    application_id: &str,
    private_key_pem: &str,
    now_epoch_secs: i64,
    ttl_secs: i64,
) -> Result<String, TelephonyError> {
    let app_id = application_id.trim();
    if app_id.is_empty() || private_key_pem.trim().is_empty() {
        return Err(TelephonyError::Validation(
            "Vonage: Application ID and Private Key are required to sign JWT.".to_owned(),
        ));
    }
    let key_pair = decode_rsa_private_key_pem(private_key_pem)?;
    let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT"}"#);
    let claims = json!({
        "application_id": app_id,
        "iat": now_epoch_secs,
        "exp": now_epoch_secs + ttl_secs,
        "jti": Uuid::new_v4().to_string(),
    });
    let payload = URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes());
    let signing_input = format!("{header}.{payload}");
    let rng = SystemRandom::new();
    let mut sig = vec![0u8; key_pair.public_modulus_len()];
    key_pair
        .sign(&RSA_PKCS1_SHA256, &rng, signing_input.as_bytes(), &mut sig)
        .map_err(|e| TelephonyError::Validation(format!("Vonage: failed to sign JWT: {e}")))?;
    let sig_b64 = URL_SAFE_NO_PAD.encode(&sig);
    Ok(format!("{signing_input}.{sig_b64}"))
}

/// Computes Sinch Voice Application HMAC-SHA256 authorization header & `x-timestamp`
/// (`SinchAuth.signSinchVoiceRequest`).
pub fn sign_sinch_voice_request(
    method: &str,
    path: &str,
    body: &str,
    content_type: &str,
    application_key: &str,
    application_secret: &str,
    timestamp_iso: &str,
) -> Result<(String, String), TelephonyError> {
    let key = application_key.trim();
    if key.is_empty() || application_secret.trim().is_empty() {
        return Err(TelephonyError::Validation(
            "Sinch Voice: Application Key and Base64 Application Secret are required.".to_owned(),
        ));
    }
    let secret_bytes = STANDARD.decode(application_secret.trim()).map_err(|e| {
        TelephonyError::Validation(format!(
            "Sinch Voice: Application Secret must be valid base64: {e}"
        ))
    })?;
    let content_md5 = if body.is_empty() {
        String::new()
    } else {
        STANDARD.encode(Md5::digest(body.as_bytes()))
    };
    let canonical = format!(
        "{}\n{}\n{}\nx-timestamp:{}\n{}",
        method.to_ascii_uppercase(),
        content_md5,
        content_type,
        timestamp_iso,
        path
    );
    let sig = STANDARD.encode(hmac_sha256(&secret_bytes, canonical.as_bytes()));
    Ok((format!("Application {key}:{sig}"), timestamp_iso.to_owned()))
}

/// Signs a SIP Voice Gateway JSON payload (`sha256=<hex>`, `SipVoiceGatewayCallProvider.ts`).
pub fn sign_sip_voice_gateway_payload(raw_body: &str, secret: &str) -> String {
    format!(
        "sha256={}",
        hex::encode(hmac_sha256(secret.as_bytes(), raw_body.as_bytes()))
    )
}

/// Verifies a SIP Voice Gateway `X-OneUptime-Signature` header in constant time.
pub fn verify_sip_voice_gateway_signature(
    raw_body: &str,
    signature_header: &str,
    secret: &str,
) -> bool {
    let received = signature_header.trim();
    if !received.starts_with("sha256=") || secret.is_empty() {
        return false;
    }
    let expected = sign_sip_voice_gateway_payload(raw_body, secret);
    bool::from(received.as_bytes().ct_eq(expected.as_bytes()))
}

fn build_plivo_speak_tag(text: &str, voice: Option<&str>, language: Option<&str>) -> String {
    let mut speak_open = String::from("<Speak");
    if let Some(v) = voice.map(str::trim).filter(|s| !s.is_empty()) {
        speak_open.push_str(&format!(r#" voice="{}""#, escape_twiml_attribute(v)));
    }
    if let Some(l) = language.map(str::trim).filter(|s| !s.is_empty()) {
        speak_open.push_str(&format!(r#" language="{}""#, escape_twiml_attribute(l)));
    }
    speak_open.push('>');
    format!(
        "{speak_open}{}</Speak>",
        escape_twiml_text(&to_twiml_text(text))
    )
}

/// Builds Plivo Voice XML (`<Response><Speak ...>...</Speak><Hangup/></Response>`).
pub fn build_plivo_voice_xml(message: &str, voice: Option<&str>, language: Option<&str>) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><Response>{}<Hangup/></Response>"#,
        build_plivo_speak_tag(message, voice, language)
    )
}

/// Builds Plivo Voice XML from structured [`TwimlStep`]s with `<GetInput>` DTMF gather
/// support (`PlivoOutboundCallProvider.buildPlivoVoiceXml`, `A4-T3-16`).
pub fn build_plivo_voice_xml_with_steps(
    steps: &[TwimlStep],
    fallback_message: Option<&str>,
    voice: Option<&str>,
    language: Option<&str>,
) -> String {
    let mut parts = vec![
        r#"<?xml version="1.0" encoding="UTF-8"?>"#.to_owned(),
        "<Response>".to_owned(),
    ];
    let mut pending_says: Vec<&str> = Vec::new();
    let mut has_gather = false;

    for step in steps {
        match step {
            TwimlStep::Say { message } | TwimlStep::SaySpoken { message, .. } => {
                if !message.trim().is_empty() {
                    pending_says.push(message.trim());
                }
            }
            TwimlStep::Pause { seconds } => {
                let len = (*seconds).clamp(1, 60);
                parts.push(format!(r#"<Wait length="{len}"/>"#));
            }
            TwimlStep::Gather {
                action_url,
                num_digits,
                timeout_seconds,
                intro_message,
                no_input_message,
            } if *num_digits > 0 => {
                has_gather = true;
                let timeout = prompt_timeout_seconds(*timeout_seconds);
                let mut attrs = vec![
                    r#"inputType="dtmf""#.to_owned(),
                    format!(r#"numDigits="{num_digits}""#),
                    format!(r#"executionTimeout="{timeout}""#),
                    r#"method="POST""#.to_owned(),
                    r#"redirect="true""#.to_owned(),
                ];
                let trimmed_action = action_url.trim();
                if !trimmed_action.is_empty() {
                    attrs.push(format!(
                        r#"action="{}""#,
                        escape_twiml_attribute(trimmed_action)
                    ));
                }
                parts.push(format!("<GetInput {}>", attrs.join(" ")));
                for msg in &pending_says {
                    parts.push(build_plivo_speak_tag(msg, voice, language));
                }
                if !intro_message.trim().is_empty() {
                    let prompt = build_plivo_speak_tag(intro_message.trim(), voice, language);
                    parts.push(prompt.clone());
                    for _ in 0..PROMPT_REPEATS {
                        parts.push(format!(r#"<Wait length="{PROMPT_REPEAT_PAUSE_SECONDS}"/>"#));
                        parts.push(prompt.clone());
                    }
                }
                parts.push("</GetInput>".to_owned());
                if let Some(no_input) = no_input_message
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    parts.push(build_plivo_speak_tag(no_input, voice, language));
                }
                pending_says.clear();
            }
            _ => {}
        }
    }

    for msg in pending_says {
        parts.push(build_plivo_speak_tag(msg, voice, language));
    }
    if !has_gather && steps.is_empty() {
        if let Some(msg) = fallback_message.map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(build_plivo_speak_tag(msg, voice, language));
        }
    }
    parts.push("<Hangup/>".to_owned());
    parts.push("</Response>".to_owned());
    parts.join("")
}

fn build_telnyx_say_tag(text: &str, voice: Option<&str>, language: Option<&str>) -> String {
    let mut say_open = String::from("<Say");
    if let Some(v) = voice.map(str::trim).filter(|s| !s.is_empty()) {
        say_open.push_str(&format!(r#" voice="{}""#, escape_twiml_attribute(v)));
    }
    if let Some(l) = language.map(str::trim).filter(|s| !s.is_empty()) {
        say_open.push_str(&format!(r#" language="{}""#, escape_twiml_attribute(l)));
    }
    say_open.push('>');
    format!(
        "{say_open}{}</Say>",
        escape_twiml_text(&to_twiml_text(text))
    )
}

/// Builds Telnyx TeXML (`<Response><Say ...>...</Say><Hangup/></Response>`).
pub fn build_telnyx_texml(message: &str, voice: Option<&str>, language: Option<&str>) -> String {
    build_telnyx_texml_with_gather(message, voice, language, None)
}

/// Builds Telnyx TeXML with optional `<Gather input="dtmf" ...>` prompt
/// (`TelnyxOutboundCallProvider.ts:63-83`, `A4-T3-16`).
pub fn build_telnyx_texml_with_gather(
    message: &str,
    voice: Option<&str>,
    language: Option<&str>,
    gather: Option<&AlternativeCallGather>,
) -> String {
    let Some(g) = gather.filter(|g| g.num_digits > 0) else {
        let said = if message.trim().is_empty() {
            String::new()
        } else {
            build_telnyx_say_tag(message, voice, language)
        };
        return format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><Response>{said}<Hangup/></Response>"#
        );
    };
    let mut attrs = vec![
        r#"input="dtmf""#.to_owned(),
        format!(r#"numDigits="{}""#, g.num_digits),
        format!(r#"timeout="{}""#, g.wait_seconds()),
        r#"method="POST""#.to_owned(),
        format!(
            r#"finishOnKey="{}""#,
            escape_twiml_attribute(CALL_KEYPAD_FINISH_ON_KEY)
        ),
    ];
    if let Some(action) = g
        .action_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        attrs.push(format!(r#"action="{}""#, escape_twiml_attribute(action)));
    }
    let mut out = String::from(r#"<?xml version="1.0" encoding="UTF-8"?><Response>"#);
    out.push_str(&format!("<Gather {}>", attrs.join(" ")));
    if !message.trim().is_empty() {
        out.push_str(&build_telnyx_say_tag(message.trim(), voice, language));
    }
    if let Some(intro) = g
        .intro_message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != message.trim())
    {
        let prompt = build_telnyx_say_tag(intro, voice, language);
        out.push_str(&prompt);
        for _ in 0..PROMPT_REPEATS {
            out.push_str(&format!(
                r#"<Pause length="{PROMPT_REPEAT_PAUSE_SECONDS}"/>"#
            ));
            out.push_str(&prompt);
        }
    }
    out.push_str("</Gather>");
    if let Some(no_input) = g
        .no_input_message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.push_str(&build_telnyx_say_tag(no_input, voice, language));
    }
    out.push_str("<Hangup/></Response>");
    out
}

/// Builds the SVAML with which a Sinch call reads out its words and waits for a key, 1 or 2
/// (`SinchCallProvider.buildSinchSvamlRunMenu`).
pub fn build_sinch_ace_dtmf_svaml(
    spoken_text: &str,
    locale: Option<&str>,
    gather: &AlternativeCallGather,
) -> Value {
    let intro = gather
        .intro_message
        .as_deref()
        .map(str::trim)
        .filter(|intro| *intro != spoken_text.trim());
    let words = [Some(spoken_text.trim()), intro]
        .into_iter()
        .flatten()
        .filter(|words| !words.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let prompt = format!("#tts[{words}]");
    let options = [1, 2].map(|key| json!({ "dtmf": key, "action": format!("return({key})") }));
    json!({
        "action": {
            "name": "runMenu",
            "locale": locale.unwrap_or("en-US"),
            "mainMenu": "main",
            "enableVoice": false,
            "barge": true,
            "menus": [{
                "id": "main",
                "mainPrompt": prompt,
                "repeatPrompt": prompt,
                "repeats": PROMPT_REPEATS,
                "maxDigits": gather.num_digits.max(1),
                "timeoutMills": gather.wait_seconds() * 1_000,
                "options": options,
            }],
        },
    })
}

/// Builds the Azure Communication Services Call Automation `:recognize` DTMF payload
/// (`AzureAcsCallProvider.triggerAzureAcsConnectedAction`, `A4-T3-16`).
pub fn build_azure_acs_recognize_payload(
    target_phone: &str,
    spoken_text: &str,
    voice_name: &str,
    gather: &AlternativeCallGather,
) -> Value {
    json!({
        "recognizeInputType": "dtmf",
        "playPrompt": {
            "kind": "text",
            "text": {
                "text": spoken_text,
                "voiceName": voice_name,
            }
        },
        "interruptPrompt": true,
        "recognizeOptions": {
            "interruptPrompt": true,
            "initialSilenceTimeoutInSeconds": gather.wait_seconds(),
            "targetParticipant": {
                "kind": "phoneNumber",
                "phoneNumber": { "value": target_phone }
            },
            "dtmfOptions": {
                "interToneTimeoutInSeconds": AZURE_NEXT_KEY_SECONDS,
                "maxTonesToCollect": gather.num_digits.max(1),
            }
        }
    })
}

/// Resolves an Amazon Polly `VoiceId` for AWS End User Messaging Voice
/// (`AwsEndUserMessagingCallProvider.resolvePollyVoiceId`).
pub fn resolve_polly_voice_id(explicit_voice: Option<&str>, language: Option<&str>) -> String {
    if let Some(v) = explicit_voice.map(str::trim).filter(|s| !s.is_empty()) {
        return v.to_ascii_uppercase();
    }
    let primary = language.unwrap_or("en").trim().to_ascii_lowercase();
    let code = primary.split(['-', '_']).next().unwrap_or("en");
    match code {
        "de" => "VICKI",
        "fr" => "LEA",
        "es" => "LUCIA",
        "pt" => "CAMILA",
        "it" => "BIANCA",
        "nl" => "LOTTE",
        "ja" => "MIZUKI",
        "zh" => "ZHIYU",
        "ko" => "SEOYEON",
        "hi" => "ADITI",
        "pl" => "EWA",
        "ru" => "TATYANA",
        "sv" => "ASTRID",
        "da" => "NAJA",
        "nb" | "no" => "LIV",
        "tr" => "FILIZ",
        "ar" => "ZEINA",
        _ => "MATTHEW",
    }
    .to_owned()
}

/// Builds Polly SSML `<speak>...</speak>` for AWS End User Messaging Voice
/// (`AwsEndUserMessagingCallProvider.buildPollySsml`).
pub fn build_polly_ssml(message: &str) -> String {
    let lines: Vec<String> = message
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| {
            escape_twiml_text(&to_twiml_text(l))
                .replace('"', "&quot;")
                .replace('\'', "&apos;")
        })
        .collect();
    if lines.is_empty() {
        return "<speak>OneUptime alert notification.</speak>".to_owned();
    }
    format!(
        r#"<speak>{}</speak>"#,
        lines.join(r#"<break time="400ms"/>"#)
    )
}
