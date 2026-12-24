//! Whether an incoming call webhook is from the provider of the number that was called.
//!
//! It is checked with the configuration that number was set up with and with nothing else: not by
//! another provider's header, not with another project's secret, and not with the server's own
//! account, which on OneUptime Cloud serves every project (Node: `API/IncomingCall.ts` and each
//! call provider's `validateWebhookSignature`).

use axum::http::HeaderMap;
use std::collections::BTreeMap;
use std::fmt;

use crate::router::alt_callbacks::{
    provider_kind_of, verify_telnyx_webhook_signature, verify_vonage_webhook_jwt, webhook_secret,
};
use crate::router::call_keypad::verify_any_twilio_auth_token;
use crate::router::header_str;
use crate::router::stores::ProjectCallSmsConfigRecord;
use crate::voice_sms::{
    verify_plivo_v3_signature, verify_sip_voice_gateway_signature, TelephonyProviderKind,
};

/// A webhook as it came in.
pub(super) struct Webhook<'a> {
    pub(super) headers: &'a HeaderMap,
    /// The addresses it may have been signed for.
    pub(super) urls: &'a [String],
    /// The form it posted.
    pub(super) params: &'a BTreeMap<String, Vec<String>>,
    pub(super) body: &'a [u8],
}

/// Why a webhook is not taken to be the provider's. For the server's log: whoever sent it is told
/// "Forbidden" and no more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Untrusted {
    /// The configuration lacks the secret its provider's webhooks are checked with.
    NoSecret,
    /// It has no signature, or one that was not made with that secret.
    Signature,
}

impl fmt::Display for Untrusted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoSecret => {
                "the configuration has no secret to check its provider's webhooks with"
            }
            Self::Signature => "its signature is missing or wrong",
        })
    }
}

impl Webhook<'_> {
    /// Checks that the provider of `config` signed this webhook, as of `now` (seconds since 1970).
    pub(super) fn check(
        &self,
        config: &ProjectCallSmsConfigRecord,
        now: i64,
    ) -> Result<(), Untrusted> {
        let secret = webhook_secret(config).ok_or(Untrusted::NoSecret)?;
        let header = |name: &str| header_str(self.headers, name);
        let signed = match provider_kind_of(config) {
            TelephonyProviderKind::Twilio => {
                verify_any_twilio_auth_token(&[secret], self.headers, self.urls, self.params)
            }
            TelephonyProviderKind::Telnyx => verify_telnyx_webhook_signature(
                &secret,
                header("telnyx-timestamp"),
                header("telnyx-signature-ed25519"),
                self.body,
                now,
            ),
            TelephonyProviderKind::Vonage => {
                verify_vonage_webhook_jwt(header("authorization"), &secret, self.body, now)
            }
            TelephonyProviderKind::Plivo => {
                let nonce = header("x-plivo-signature-v3-nonce").unwrap_or_default();
                let signature = header("x-plivo-signature-v3").unwrap_or_default();
                self.urls.iter().any(|url| {
                    verify_plivo_v3_signature(&secret, url, self.params, nonce, signature)
                })
            }
            TelephonyProviderKind::SipVoiceGateway => {
                let signature = header("x-oneuptime-signature").unwrap_or_default();
                std::str::from_utf8(self.body)
                    .is_ok_and(|body| verify_sip_voice_gateway_signature(body, signature, &secret))
            }
            // No other provider's calls reach OneUptime.
            _ => false,
        };
        if signed {
            Ok(())
        } else {
            Err(Untrusted::Signature)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice_sms::{compute_twilio_signature, sign_sip_voice_gateway_payload};
    use aws_lc_rs::hmac;
    use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
    use axum::http::HeaderValue;
    use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
    use base64::Engine as _;
    use serde_json::{json, Value};
    use sha2::{Digest, Sha256};
    use std::error::Error;

    type TestResult = Result<(), Box<dyn Error>>;

    /// One secret for every account, so that a webhook is never refused for the secret's sake.
    const SECRET: &str = "one-secret-for-every-provider";
    const URL: &str = "https://oneuptime.example/notification/incoming-call/voice";
    const NOW: i64 = 1_700_000_000;
    const PROVIDERS: [&str; 5] = ["Twilio", "Telnyx", "Vonage", "Plivo", "SipVoiceGateway"];

    fn telnyx_key() -> Result<Ed25519KeyPair, Box<dyn Error>> {
        Ok(Ed25519KeyPair::from_seed_unchecked(&[7; 32])?)
    }

    fn hmac_sha256(secret: &str, input: &str) -> Vec<u8> {
        let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
        hmac::sign(&key, input.as_bytes()).as_ref().to_vec()
    }

    /// A configuration of `provider` with these settings and secrets, and no Twilio token.
    fn config_with(provider: &str, settings: Value, secrets: &Value) -> ProjectCallSmsConfigRecord {
        ProjectCallSmsConfigRecord {
            id: String::new(),
            project_id: String::new(),
            provider_type: Some(provider.to_owned()),
            twilio_account_sid: None,
            twilio_auth_token: None,
            twilio_primary_phone_number: None,
            twilio_call_voice: None,
            provider_config: Some(settings),
            provider_secrets: Some(secrets.to_string()),
        }
    }

    /// A configuration of `provider` that holds every provider's secrets, as one switched from
    /// another provider to this one would.
    fn config(provider: &str) -> Result<ProjectCallSmsConfigRecord, Box<dyn Error>> {
        let public_key = STANDARD.encode(telnyx_key()?.public_key().as_ref());
        let secrets = json!({
            "publicKey": public_key,
            "signatureSecret": SECRET,
            "authToken": SECRET,
            "gatewaySecret": SECRET,
            "webhookVerifyToken": SECRET,
        });
        Ok(ProjectCallSmsConfigRecord {
            twilio_auth_token: Some(SECRET.to_owned()),
            ..config_with(provider, json!({}), &secrets)
        })
    }

    /// A webhook, and the headers its provider signs it with.
    struct Sent {
        headers: HeaderMap,
        params: BTreeMap<String, Vec<String>>,
        body: Vec<u8>,
    }

    impl Sent {
        /// The webhook `provider` sends about a call from `caller`, signed with `secret`.
        fn by(provider: &str, secret: &str, caller: &str) -> Result<Self, Box<dyn Error>> {
            let is_form = matches!(provider, "Twilio" | "Plivo");
            let mut sent = Self {
                headers: HeaderMap::new(),
                params: BTreeMap::new(),
                body: json!({ "to": "+14155550100", "from": caller })
                    .to_string()
                    .into_bytes(),
            };
            if is_form {
                sent.body =
                    format!("From={}&To=%2B14155550100", caller.replace('+', "%2B")).into_bytes();
                sent.params = BTreeMap::from([
                    ("From".to_owned(), vec![caller.to_owned()]),
                    ("To".to_owned(), vec!["+14155550100".to_owned()]),
                ]);
            }
            let text = String::from_utf8(sent.body.clone())?;
            let signed: Vec<(&'static str, String)> = match provider {
                "Twilio" => vec![(
                    "x-twilio-signature",
                    compute_twilio_signature(secret, URL, &sent.params),
                )],
                "Telnyx" => {
                    let signature = telnyx_key()?.sign(format!("{NOW}|{text}").as_bytes());
                    vec![
                        ("telnyx-timestamp", NOW.to_string()),
                        (
                            "telnyx-signature-ed25519",
                            STANDARD.encode(signature.as_ref()),
                        ),
                    ]
                }
                "Vonage" => {
                    let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256","typ":"JWT"}"#);
                    let claims =
                        json!({ "iat": NOW, "payload_hash": hex::encode(Sha256::digest(&text)) });
                    let input = format!("{header}.{}", URL_SAFE_NO_PAD.encode(claims.to_string()));
                    let signature = URL_SAFE_NO_PAD.encode(hmac_sha256(secret, &input));
                    vec![("authorization", format!("Bearer {input}.{signature}"))]
                }
                "Plivo" => {
                    let input = format!("{URL}?From{caller}To+14155550100.nonce-1");
                    vec![
                        (
                            "x-plivo-signature-v3",
                            STANDARD.encode(hmac_sha256(secret, &input)),
                        ),
                        ("x-plivo-signature-v3-nonce", "nonce-1".to_owned()),
                    ]
                }
                _ => vec![(
                    "x-oneuptime-signature",
                    sign_sip_voice_gateway_payload(&text, secret),
                )],
            };
            for (name, value) in signed {
                sent.headers.insert(name, HeaderValue::from_str(&value)?);
            }
            Ok(sent)
        }

        fn checked_with(&self, config: &ProjectCallSmsConfigRecord) -> Result<(), Untrusted> {
            Webhook {
                headers: &self.headers,
                urls: &["https://elsewhere.example/".to_owned(), URL.to_owned()],
                params: &self.params,
                body: &self.body,
            }
            .check(config, NOW)
        }
    }

    #[test]
    fn a_webhook_is_taken_from_the_provider_of_the_configuration_alone() -> TestResult {
        for sender in PROVIDERS {
            let webhook = Sent::by(sender, SECRET, "+14155559999")?;
            for provider in PROVIDERS {
                let expected = if sender == provider {
                    Ok(())
                } else {
                    Err(Untrusted::Signature)
                };
                assert_eq!(
                    webhook.checked_with(&config(provider)?),
                    expected,
                    "{sender}'s webhook, {provider}'s configuration"
                );
            }
            // A provider whose calls do not come to OneUptime signs none of these.
            for provider in ["AwsEndUserMessaging", "Sinch", "CustomHttp", "SMPP"] {
                assert!(
                    webhook.checked_with(&config(provider)?).is_err(),
                    "{sender}'s webhook, {provider}'s configuration"
                );
            }
        }
        // A configuration that names no provider is a Twilio one.
        let mut unnamed = config("Twilio")?;
        unnamed.provider_type = None;
        for sender in PROVIDERS {
            let webhook = Sent::by(sender, SECRET, "+14155559999")?;
            assert_eq!(
                webhook.checked_with(&unnamed).is_ok(),
                sender == "Twilio",
                "{sender}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_missing_malformed_or_wrong_signature_is_refused() -> TestResult {
        for provider in PROVIDERS {
            let config = config(provider)?;
            let genuine = Sent::by(provider, SECRET, "+14155559999")?;
            let names: Vec<_> = genuine.headers.keys().cloned().collect();

            // Without any of its headers, or with one that is empty or no signature at all.
            for name in &names {
                for replacement in [None, Some(""), Some("not a signature"), Some("sha256=")] {
                    let mut webhook = Sent::by(provider, SECRET, "+14155559999")?;
                    match replacement {
                        None => {
                            webhook.headers.remove(name);
                        }
                        Some(value) => {
                            webhook
                                .headers
                                .insert(name.clone(), HeaderValue::from_static(value));
                        }
                    }
                    assert_eq!(
                        webhook.checked_with(&config),
                        Err(Untrusted::Signature),
                        "{provider}: {name} {replacement:?}"
                    );
                }
            }

            // A genuine signature on a webhook that says something else.
            let mut changed = Sent::by(provider, SECRET, "+14155550666")?;
            changed.headers = genuine.headers.clone();
            assert_eq!(
                changed.checked_with(&config),
                Err(Untrusted::Signature),
                "{provider}: another body"
            );

            // One that another account's secret made: another project's, or the server's own.
            // (Telnyx's is made with one key here, so the other account is the one that checks.)
            let by_another = Sent::by(provider, "another-account-s-secret", "+14155559999")?;
            let mut another = config;
            if provider == "Telnyx" {
                let key = Ed25519KeyPair::from_seed_unchecked(&[9; 32])?;
                let key = STANDARD.encode(key.public_key().as_ref());
                another.provider_secrets = Some(json!({ "publicKey": key }).to_string());
            }
            assert_eq!(
                by_another.checked_with(&another),
                Err(Untrusted::Signature),
                "{provider}: another account"
            );
        }
        Ok(())
    }

    #[test]
    fn a_configuration_without_its_secret_trusts_nobody() -> TestResult {
        for provider in PROVIDERS {
            let webhook = Sent::by(provider, SECRET, "+14155559999")?;
            for blank in [json!({}), json!({ "publicKey": " ", "authToken": "" })] {
                let config = config_with(provider, json!({}), &blank);
                let refused = webhook.checked_with(&config);
                assert_eq!(refused, Err(Untrusted::NoSecret), "{provider}");
            }
            // What makes the calls and signs the API's requests is no webhook secret.
            let others = json!({
                "apiKey": SECRET, "apiSecret": SECRET, "authId": SECRET, "secret": SECRET,
                "webhookSecret": SECRET, "applicationId": SECRET, "privateKey": SECRET,
            });
            let config = config_with(provider, others.clone(), &others);
            let refused = webhook.checked_with(&config);
            assert_eq!(refused, Err(Untrusted::NoSecret), "{provider}");
        }
        Ok(())
    }

    /// Where the Dashboard's forms save them.
    #[test]
    fn a_public_key_is_a_setting_and_a_gateway_s_secret_its_shared_secret() -> TestResult {
        let public_key = STANDARD.encode(telnyx_key()?.public_key().as_ref());
        let telnyx = config_with("Telnyx", json!({ "publicKey": public_key }), &json!({}));
        Sent::by("Telnyx", SECRET, "+14155559999")?
            .checked_with(&telnyx)
            .map_err(|refused| refused.to_string())?;

        let shared = json!({ "sharedSecret": SECRET });
        let gateway = config_with("SipVoiceGateway", json!({}), &shared);
        Sent::by("SipVoiceGateway", SECRET, "+14155559999")?
            .checked_with(&gateway)
            .map_err(|refused| refused.to_string())?;
        Ok(())
    }
}
