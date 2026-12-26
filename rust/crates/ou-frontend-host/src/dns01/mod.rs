//! `HOST`'s name proved with a DNS record: DNS-01 (#12984, Node's `Greenlock/Dns01/*`).
//!
//! The ACME server checks that `HOST` is this installation's before it issues `HOST`'s
//! certificate. Over HTTP-01, the default, it fetches a file from `HOST` on port 80, which Let's
//! Encrypt does from the internet. With `ACME_DNS_PROVIDER` it reads the TXT record
//! `_acme-challenge.<HOST>` instead, which OneUptime adds through the DNS provider's API before
//! the check and removes after it, so port 80 can stay closed.
//!
//! `HOST`'s certificate alone: a custom domain is its owner's name, in a zone OneUptime cannot
//! write to, and stays on HTTP-01.

mod cloudflare;
mod route53;

pub use cloudflare::CloudflareDns;
pub use route53::{DefaultCredentialChain, Route53Dns, Route53Keys, ServerAwsCredentials};

use crate::acme::UnansweredRequest;
use async_trait::async_trait;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ou_config::EnvSource;
use ou_http_kit::{node_tls_config, through_the_outbound_proxy, CertificateCheck};
use reqwest::{redirect, Client, RequestBuilder};
use sha2::{Digest, Sha256};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

/// What a challenge's record is named after the name it proves.
pub const ACME_DNS_RECORD_PREFIX: &str = "_acme-challenge.";

/// How long one request to a provider's API may take (`DNS_PROVIDER_REQUEST_TIMEOUT_MS`).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// A TXT record of the challenge: `_acme-challenge.<HOST>`, and its value.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AcmeDnsRecord {
    /// Its name.
    pub name: String,
    /// Its value.
    pub value: String,
}

impl AcmeDnsRecord {
    /// The record that proves `domain` for a challenge whose key authorization is
    /// `key_authorization` (RFC 8555, section 8.4).
    pub fn proving(domain: &str, key_authorization: &str) -> Self {
        Self {
            name: record_name_for(domain),
            value: URL_SAFE_NO_PAD.encode(Sha256::digest(key_authorization.as_bytes())),
        }
    }
}

/// What a DNS provider does for `HOST`'s DNS-01 challenge.
#[async_trait]
pub trait AcmeDnsProvider: Send + Sync + fmt::Debug {
    /// Its name, as the order's errors say it: `Cloudflare`.
    fn title(&self) -> &'static str;

    /// Adds the record to the zone that holds it, and returns once the provider serves it.
    ///
    /// # Errors
    ///
    /// Why the provider did not, and what to change.
    async fn add_txt_record(&self, record: &AcmeDnsRecord) -> Result<(), String>;

    /// Removes it again; one that is not there any more is nothing to do.
    ///
    /// # Errors
    ///
    /// Why the provider did not.
    async fn remove_txt_record(&self, record: &AcmeDnsRecord) -> Result<(), String>;
}

/// The TXT record the ACME server reads for a name: `_acme-challenge.<name>`
/// (`AcmeDnsChallenge.recordNameFor`).
pub fn record_name_for(domain: &str) -> String {
    let name = domain.trim().to_lowercase();
    let name = name.strip_suffix('.').unwrap_or(&name);
    format!("{ACME_DNS_RECORD_PREFIX}{name}")
}

fn provider_name(env: &EnvSource) -> String {
    env.get_non_empty("ACME_DNS_PROVIDER")
        .unwrap_or_default()
        .to_lowercase()
}

/// The name of the provider `ACME_DNS_PROVIDER` names, as an order's error says it; `None` when
/// it names none, or one OneUptime does not know (`AcmeDnsChallenge.providerTitle`).
pub fn provider_title(env: &EnvSource) -> Option<&'static str> {
    match provider_name(env).as_str() {
        "cloudflare" => Some(cloudflare::TITLE),
        "route53" => Some(route53::TITLE),
        _ => None,
    }
}

/// The provider `ACME_DNS_PROVIDER` names, with its settings; `None` when it names none
/// (`AcmeDnsChallenge.readProvider`). Route 53 without its two keys signs with the server's own
/// AWS credentials.
///
/// # Errors
///
/// What to change, for a provider OneUptime cannot add records with, or one whose settings are
/// missing.
pub fn read_provider(env: &EnvSource) -> Result<Option<Arc<dyn AcmeDnsProvider>>, String> {
    let setting = |name: &str| env.get_non_empty(name);
    match provider_name(env).as_str() {
        "" => Ok(None),
        "cloudflare" => {
            let token = setting("ACME_DNS_CLOUDFLARE_API_TOKEN").ok_or(
                "ACME_DNS_PROVIDER is cloudflare, and ACME_DNS_CLOUDFLARE_API_TOKEN is empty: set it to a Cloudflare API token with Zone > Zone > Read and Zone > DNS > Edit for HOST's zone.",
            )?;
            Ok(Some(Arc::new(CloudflareDns::new(token)?)))
        }
        "route53" => {
            let keys = match (
                setting("ACME_DNS_ROUTE53_ACCESS_KEY_ID"),
                setting("ACME_DNS_ROUTE53_SECRET_ACCESS_KEY"),
            ) {
                (Some(access_key_id), Some(secret_access_key)) => Some(Route53Keys {
                    access_key_id,
                    secret_access_key,
                    session_token: None,
                }),
                (None, None) => None,
                (Some(_), None) => return Err(
                    "ACME_DNS_ROUTE53_ACCESS_KEY_ID is set, and ACME_DNS_ROUTE53_SECRET_ACCESS_KEY is empty: set both, or neither to use the server's own AWS credentials.".to_string(),
                ),
                (None, Some(_)) => return Err(
                    "ACME_DNS_ROUTE53_SECRET_ACCESS_KEY is set, and ACME_DNS_ROUTE53_ACCESS_KEY_ID is empty: set both, or neither to use the server's own AWS credentials.".to_string(),
                ),
            };
            let zone = setting("ACME_DNS_ROUTE53_HOSTED_ZONE_ID");
            Ok(Some(Arc::new(Route53Dns::new(
                keys,
                zone.as_deref(),
                Arc::new(DefaultCredentialChain::default()),
            )?)))
        }
        unknown => Err(format!(
            "ACME_DNS_PROVIDER is \"{unknown}\", which is not a DNS provider OneUptime can add records with: set cloudflare or route53, or leave it empty to prove HOST's name on port 80."
        )),
    }
}

/// The zones that could hold a challenge's record, nearest first: for
/// `_acme-challenge.oneuptime.example.com`, `oneuptime.example.com` and then `example.com`.
/// Never a top-level domain alone (`zoneCandidatesOf`).
fn zone_candidates_of(record_name: &str) -> Vec<String> {
    let name = record_name.to_lowercase();
    let mut labels: Vec<&str> = name.split('.').filter(|label| !label.is_empty()).collect();
    if labels.first() == Some(&"_acme-challenge") {
        labels.remove(0);
    }
    (0..labels.len().saturating_sub(1))
        .map(|start| labels[start..].join("."))
        .collect()
}

/// A provider's answer, whatever its status.
struct ProviderAnswer {
    status: u16,
    body: String,
}

impl ProviderAnswer {
    fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// The client the providers' APIs are asked with: through the outbound proxy, trusting this
/// process's roots, as every other request of the server is, and never redirected.
fn client() -> Result<Client, String> {
    let tls = node_tls_config(CertificateCheck::Required)
        .map_err(|err| format!("The DNS provider's HTTP client could not be set up: {err}"))?;
    through_the_outbound_proxy(Client::builder().use_preconfigured_tls(tls))
        .redirect(redirect::Policy::none())
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|err| format!("The DNS provider's HTTP client could not be set up: {err}"))
}

/// Sends one request to a provider's API: any answer, whatever its status.
///
/// # Errors
///
/// The words of a request that got no answer, without what it sent (`reasonOfFailedRequest`).
async fn send(request: RequestBuilder) -> Result<ProviderAnswer, String> {
    let reason = |error: reqwest::Error| {
        if error.is_timeout() {
            return format!("no answer within {} seconds", REQUEST_TIMEOUT.as_secs());
        }
        let unanswered = UnansweredRequest::of("", &error);
        unanswered.code.unwrap_or(unanswered.message)
    };
    let response = request.send().await.map_err(reason)?;
    let status = response.status().as_u16();
    let body = response.text().await.map_err(reason)?;
    Ok(ProviderAnswer { status, body })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(settings: &[(&str, &str)]) -> Result<Option<Arc<dyn AcmeDnsProvider>>, String> {
        read_provider(&EnvSource::from_pairs(settings.iter().copied()))
    }

    #[test]
    fn a_name_is_proved_with_its_challenge_record() {
        assert_eq!(
            record_name_for("OneUptime.Example.com."),
            "_acme-challenge.oneuptime.example.com"
        );
        // RFC 8555's digest of the key authorization, base64url without padding.
        let record = AcmeDnsRecord::proving("oneuptime.example.com", "token.thumbprint");
        assert_eq!(record.name, "_acme-challenge.oneuptime.example.com");
        assert_eq!(record.value.len(), 43);
        assert!(!record.value.contains(['+', '/', '=']), "{}", record.value);
    }

    #[test]
    fn the_zones_that_could_hold_it_are_tried_nearest_first() {
        assert_eq!(
            zone_candidates_of("_acme-challenge.oneuptime.example.com."),
            ["oneuptime.example.com", "example.com"]
        );
        assert_eq!(zone_candidates_of("_acme-challenge.com"), [""; 0]);
    }

    #[test]
    fn the_provider_is_the_one_acme_dns_provider_names() -> Result<(), String> {
        assert!(read(&[])?.is_none());
        let named = |settings: &[(&str, &str)]| -> Result<Option<&'static str>, String> {
            Ok(read(settings)?.map(|provider| provider.title()))
        };
        assert_eq!(
            named(&[
                ("ACME_DNS_PROVIDER", " Cloudflare "),
                ("ACME_DNS_CLOUDFLARE_API_TOKEN", "token-1"),
            ])?,
            Some("Cloudflare")
        );
        // With the server's own AWS credentials when no keys are set.
        assert_eq!(
            named(&[("ACME_DNS_PROVIDER", "route53")])?,
            Some("Amazon Route 53")
        );
        for (name, title) in [
            ("cloudflare", Some("Cloudflare")),
            (" Route53", Some("Amazon Route 53")),
            ("godaddy", None),
            ("", None),
        ] {
            let env = EnvSource::from_pairs([("ACME_DNS_PROVIDER", name)]);
            assert_eq!(provider_title(&env), title, "{name:?}");
        }
        Ok(())
    }

    #[test]
    fn settings_no_record_can_be_added_with_say_what_to_change() {
        for (settings, words) in [
            (
                &[("ACME_DNS_PROVIDER", "cloudflare")][..],
                "ACME_DNS_PROVIDER is cloudflare, and ACME_DNS_CLOUDFLARE_API_TOKEN is empty",
            ),
            (
                &[
                    ("ACME_DNS_PROVIDER", "route53"),
                    ("ACME_DNS_ROUTE53_ACCESS_KEY_ID", "AKIDEXAMPLE"),
                ],
                "ACME_DNS_ROUTE53_ACCESS_KEY_ID is set, and ACME_DNS_ROUTE53_SECRET_ACCESS_KEY is empty",
            ),
            (
                &[
                    ("ACME_DNS_PROVIDER", "route53"),
                    ("ACME_DNS_ROUTE53_SECRET_ACCESS_KEY", "secret"),
                ],
                "ACME_DNS_ROUTE53_SECRET_ACCESS_KEY is set, and ACME_DNS_ROUTE53_ACCESS_KEY_ID is empty",
            ),
            (
                &[
                    ("ACME_DNS_PROVIDER", "route53"),
                    ("ACME_DNS_ROUTE53_HOSTED_ZONE_ID", "Z01; DROP"),
                ],
                "ACME_DNS_ROUTE53_HOSTED_ZONE_ID is \"Z01; DROP\", which is not a hosted zone's ID",
            ),
            (
                &[("ACME_DNS_PROVIDER", "godaddy")],
                "ACME_DNS_PROVIDER is \"godaddy\", which is not a DNS provider OneUptime can add records with: set cloudflare or route53",
            ),
        ] {
            let refusal = read(settings).err().unwrap_or_default();
            assert!(refusal.starts_with(words), "{settings:?}: {refusal}");
        }
    }
}
