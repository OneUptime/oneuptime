//! What a failed certificate order says (Node's `CertificateOrderError`, #12969).
//!
//! The ACME server's answer says what is wrong, and it is often not the ports: a DNS record that
//! is gone, a CAA record, a rate limit with a time to wait, port 80 answering from another
//! server. So the sentence the domain's Status column, Check now, OneUptime Health and the logs
//! give names what happened, and the one thing to do about it ([`describe`]):
//!
//! - the ACME server's problem: "Let's Encrypt refused the certificate for <domain>: <detail>",
//!   and the next step of its kind;
//! - no answer from the ACME server at all: "OneUptime could not reach Let's Encrypt", directly
//!   or through the outbound proxy;
//! - what OneUptime itself would not order with (a setting, an account key it cannot use) says
//!   what it says.
//!
//! On OneUptime Cloud a cause the domain's owner cannot act on (the shared account's limits,
//! Let's Encrypt out of reach, anything unexpected) says to contact support; a DNS or CAA record
//! is theirs to fix, and said.

use crate::acme::AcmeOrderError;
use crate::tls::{AcmeConfig, TlsError};
use chrono::{DateTime, NaiveDateTime, Utc};
use ou_admin::certificate_order_failures::{
    classify_detail, CertificateOrderError, CertificateOrderFailureCause as Cause,
};
use ou_http_kit::ProxyConfig;
use url::Url;

/// Let's Encrypt's API, which this server must reach over HTTPS.
pub const LETS_ENCRYPT_API_HOST: &str = "acme-v02.api.letsencrypt.org";

/// How much of the ACME server's detail, or of an unexpected error, is kept.
const LONGEST_DETAIL_LENGTH: usize = 500;

/// Node's codes for an HTTPS certificate whose issuer it does not trust: an ACME server of your
/// own whose certificate authority OneUptime is not told to trust yet (#12984).
const UNTRUSTED_ISSUER_CODES: [&str; 6] = [
    "UNABLE_TO_GET_ISSUER_CERT",
    "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
    "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
    "DEPTH_ZERO_SELF_SIGNED_CERT",
    "SELF_SIGNED_CERT_IN_CHAIN",
    "CERT_UNTRUSTED",
];

/// What an order's error is put in words with (`CertificateOrderErrorFacts`).
#[derive(Debug, Clone, Copy)]
pub struct OrderErrorFacts<'a> {
    /// The name that was ordered.
    pub domain: &'a str,
    /// `HOST`'s own certificate: its records are the admin's.
    pub is_primary_host: bool,
    /// OneUptime Cloud (`BILLING_ENABLED`).
    pub is_billing_enabled: bool,
    /// The ACME server the order went to.
    pub config: &'a AcmeConfig,
    /// The outbound proxy this server's requests go through.
    pub proxy: &'a ProxyConfig,
    /// The DNS provider that added `HOST`'s TXT record, when `HOST`'s name is proved over DNS
    /// (`ACME_DNS_PROVIDER`, #12984): "Cloudflare".
    pub dns_challenge_provider: Option<&'a str>,
}

/// On OneUptime Cloud, what a cause that is not the customer's says.
pub fn support_sentence(domain: &str) -> String {
    format!("Unable to order certificate for {domain}. Please contact support at support@oneuptime.com for more information.")
}

/// What the words call the ACME server, at the start of a sentence and within one
/// (`CertificateOrderAuthorityWords`).
struct Authority {
    name: String,
    in_sentence: String,
    host: String,
    directory_url: String,
    is_lets_encrypt: bool,
}

impl Authority {
    /// The server `config` names: Let's Encrypt, or the one `ACME_DIRECTORY_URL` does (#12984).
    fn of(config: &AcmeConfig) -> Self {
        let url = Url::parse(config.directory_url.trim()).ok();
        let host = url
            .as_ref()
            .and_then(Url::host_str)
            .map(str::to_ascii_lowercase)
            .unwrap_or_else(|| config.directory_url.trim().to_string());
        if config.uses_lets_encrypt_budget() {
            return Self {
                name: "Let's Encrypt".to_string(),
                in_sentence: "Let's Encrypt".to_string(),
                directory_url: format!("https://{LETS_ENCRYPT_API_HOST}/directory"),
                host: LETS_ENCRYPT_API_HOST.to_string(),
                is_lets_encrypt: true,
            };
        }
        Self {
            name: format!("The ACME server {host}"),
            in_sentence: format!("the ACME server {host}"),
            host,
            directory_url: config.directory_url.trim().to_string(),
            is_lets_encrypt: false,
        }
    }
}

/// What a failed order says, and what OneUptime read in it (`CertificateOrderError.describe`).
pub fn describe(error: &AcmeOrderError, facts: &OrderErrorFacts<'_>) -> CertificateOrderError {
    let domain = facts.domain;
    let authority = Authority::of(facts.config);
    match error {
        AcmeOrderError::NotOrdered(sentence) => CertificateOrderError {
            message: sentence.clone(),
            cause: Cause::Other,
        },
        AcmeOrderError::Unanswered(request) => unreachable(
            facts,
            &authority,
            &request.url,
            &network_reason(request.code.as_deref(), &request.message),
            request.code.as_deref(),
        ),
        AcmeOrderError::NoDirectory { status } => unreachable(
            facts,
            &authority,
            &authority.directory_url,
            &status.map_or_else(|| "it answered with nothing".to_string(), status_reason),
            None,
        ),
        AcmeOrderError::Refused {
            problem,
            retry_after,
        } => {
            // A server that says what is wrong only in the problems under its own.
            let said = if problem.detail.trim().is_empty() {
                problem.subproblems.first().unwrap_or(problem)
            } else {
                problem
            };
            let detail = said.detail.trim();
            let cause = classify_detail(detail, Some(&said.problem_type));
            // About the shared account rather than the domain, or nothing OneUptime knows.
            if facts.is_billing_enabled && matches!(cause, Cause::Other | Cause::AccountRateLimit) {
                return CertificateOrderError {
                    message: support_sentence(domain),
                    cause,
                };
            }
            let detail = if detail.is_empty() {
                said.problem_type.trim()
            } else {
                detail
            };
            CertificateOrderError {
                message: format!(
                    "{} refused the certificate for {domain}: {} {}",
                    authority.name,
                    sentence_of(detail),
                    next_step(
                        facts,
                        &authority,
                        cause,
                        read_retry_after(detail).or(*retry_after)
                    )
                ),
                cause,
            }
        }
        AcmeOrderError::Tls(error) => {
            let message = match error {
                TlsError::Acme(message) => message.clone(),
                other => other.to_string(),
            };
            unexpected(facts, &message)
        }
    }
}

/// What an error that is no answer of the ACME server's says: what it was, and where to look.
pub fn unexpected(facts: &OrderErrorFacts<'_>, message: &str) -> CertificateOrderError {
    let domain = facts.domain;
    let message = if facts.is_billing_enabled {
        support_sentence(domain)
    } else {
        let message = match message.trim() {
            "" => "the order failed without saying why",
            message => message,
        };
        format!(
            "Unable to order certificate for {domain}: {} OneUptime orders again by itself. If it keeps failing, look for {domain} in the app and worker logs; LOG_LEVEL=DEBUG logs each step.",
            sentence_of(message)
        )
    };
    CertificateOrderError {
        message,
        cause: Cause::Other,
    }
}

/// The ACME server out of reach: how the request went, and what to open
/// (`letsEncryptUnreachable`).
fn unreachable(
    facts: &OrderErrorFacts<'_>,
    authority: &Authority,
    url: &str,
    reason: &str,
    code: Option<&str>,
) -> CertificateOrderError {
    let cause = Cause::LetsEncryptUnreachable;
    if facts.is_billing_enabled {
        return CertificateOrderError {
            message: support_sentence(facts.domain),
            cause,
        };
    }
    let proxy = proxy_of(facts.proxy, url);
    let Authority {
        in_sentence,
        host,
        directory_url,
        ..
    } = authority;
    let message = match (authority.is_lets_encrypt, proxy) {
        (false, _) if code.is_some_and(|code| UNTRUSTED_ISSUER_CODES.contains(&code)) => format!(
            "OneUptime does not trust the HTTPS certificate of {in_sentence}: {reason}. Have OneUptime trust the certificate authority that issued it - its root certificate in the file TRUSTED_CA_CERTIFICATES_FILE names on Docker Compose, or in ssl.trustedCaBundle on Kubernetes - then restart OneUptime."
        ),
        (false, Some(proxy)) => format!(
            "OneUptime could not reach {in_sentence} through the outbound proxy {proxy}: {reason}. Check that the proxy lets this server reach {host} over HTTPS, or add {host} to NO_PROXY when it is inside your network."
        ),
        (false, None) => format!(
            "OneUptime could not reach {in_sentence} directly, without a proxy: {reason}. Check ACME_DIRECTORY_URL ({directory_url}), and let this server make HTTPS requests to {host}."
        ),
        (true, Some(proxy)) => format!(
            "OneUptime could not reach Let's Encrypt ({LETS_ENCRYPT_API_HOST}) through the outbound proxy {proxy}: {reason}. Check that the proxy lets this server reach {LETS_ENCRYPT_API_HOST} over HTTPS."
        ),
        (true, None) => format!(
            "OneUptime could not reach Let's Encrypt ({LETS_ENCRYPT_API_HOST}) directly, without a proxy: {reason}. Let this server make HTTPS requests to {LETS_ENCRYPT_API_HOST}, or set HTTPS_PROXY to the proxy it must go through."
        ),
    };
    CertificateOrderError { message, cause }
}

/// The one thing to do about a refusal of `cause` (`nextStepOf`).
fn next_step(
    facts: &OrderErrorFacts<'_>,
    authority: &Authority,
    cause: Cause,
    retry_after: Option<DateTime<Utc>>,
) -> String {
    let domain = facts.domain;
    let Authority {
        name, in_sentence, ..
    } = authority;
    let at = retry_after.map(format_time);
    match cause {
        // HOST's name proved with its TXT record (#12984), not on port 80.
        Cause::Dns => match facts.dns_challenge_provider.filter(|_| facts.is_primary_host) {
            Some(provider) => format!(
                "Check that {provider} serves the zone of {domain}, as the NS records at its registrar say: {in_sentence} reads the TXT record _acme-challenge.{domain} from the zone's name servers."
            ),
            None if facts.is_primary_host => {
                format!("Point the A or AAAA record of {domain} at this server.")
            }
            None => format!(
                "Check the DNS records of {domain}: its CNAME record must point at OneUptime, as its DNS Setup shows."
            ),
        },
        Cause::Caa if authority.is_lets_encrypt => "Add letsencrypt.org to that CAA record (0 issue \"letsencrypt.org\"), or remove the record.".to_string(),
        Cause::Caa => format!(
            "Allow the certificate authority of {in_sentence} in that CAA record, or remove the record."
        ),
        Cause::NameRateLimit => match at {
            Some(at) => format!(
                "Nothing to change: {in_sentence} allows another order after {at}, and OneUptime orders again by itself."
            ),
            None => "Nothing to change: OneUptime orders again by itself once the limit has passed.".to_string(),
        },
        Cause::AccountRateLimit => match (authority.is_lets_encrypt, at) {
            (false, Some(at)) => format!(
                "Nothing to change on the domain: this installation's account on {in_sentence} may order again after {at}, and OneUptime orders again by itself."
            ),
            (false, None) => format!(
                "Nothing to change on the domain: OneUptime orders again by itself once this installation's account on {in_sentence} may order again."
            ),
            (true, Some(at)) => format!(
                "Nothing to change on the domain: this installation's Let's Encrypt account may order again after {at}, and OneUptime orders again by itself."
            ),
            (true, None) => "Nothing to change on the domain: OneUptime orders again by itself once this installation's Let's Encrypt account may order again.".to_string(),
        },
        Cause::Connection if authority.is_lets_encrypt => format!(
            "Let's Encrypt must reach {domain} on port 80: open port 80 of this server to the internet, and check that the domain's DNS record points at it."
        ),
        Cause::Connection => format!(
            "{name} must reach {domain} on port 80: let it reach port 80 of this server, and check that the domain's DNS record points at it."
        ),
        Cause::IncorrectResponse => format!(
            "Port 80 of {domain} reaches another server, or a proxy that does not pass /.well-known/acme-challenge/ on to OneUptime: point the domain at OneUptime, or have the proxy pass that path on."
        ),
        Cause::RejectedName if !authority.is_lets_encrypt => format!(
            "{name} does not issue certificates for {domain}: check which names it may issue certificates for."
        ),
        Cause::RejectedName if facts.is_primary_host => "Let's Encrypt issues certificates only for public domain names: set HOST to one.".to_string(),
        Cause::RejectedName => "Let's Encrypt issues certificates only for public domain names it allows: use another domain.".to_string(),
        Cause::CnameRemoved
        | Cause::SelfCheck
        | Cause::LetsEncryptUnreachable
        | Cause::Other => "OneUptime orders again by itself.".to_string(),
    }
}

/// Why a request got no answer, in words: "the connection was refused (ECONNREFUSED)"
/// (`networkReason`).
fn network_reason(code: Option<&str>, message: &str) -> String {
    let named = match code.unwrap_or_default() {
        "ENOTFOUND" | "EAI_AGAIN" => Some("the name does not resolve"),
        "ECONNREFUSED" => Some("the connection was refused"),
        "ETIMEDOUT" | "ECONNABORTED" | "ESOCKETTIMEDOUT" => Some("the connection timed out"),
        "ECONNRESET" => Some("the connection was reset"),
        "EHOSTUNREACH" | "ENETUNREACH" => Some("there is no route to it"),
        _ => None,
    };
    let message = truncate(message.trim());
    match (named, code) {
        (Some(named), Some(code)) => format!("{named} ({code})"),
        (_, Some(code)) if !message.is_empty() && !message.contains(code) => {
            format!("{message} ({code})")
        }
        (_, Some(code)) if message.is_empty() => code.to_string(),
        _ if message.is_empty() => "no answer".to_string(),
        _ => message,
    }
}

fn status_reason(status: u16) -> String {
    if status == 407 {
        "the proxy asked for a user name and password (HTTP 407)".to_string()
    } else {
        format!("it answered HTTP {status}")
    }
}

/// The outbound proxy a request to `url` goes through: its host and port, never the user name
/// or password it holds.
fn proxy_of(proxy: &ProxyConfig, url: &str) -> Option<String> {
    let url = Url::parse(url).ok()?;
    let proxy = Url::parse(proxy.proxy_for(&url)?).ok()?;
    let host = proxy.host_str()?;
    Some(match proxy.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    })
}

/// When Let's Encrypt's rate limit says another order may come: its "retry after 2026-12-05
/// 10:00:00 UTC". `None` when it does not say (`readRetryAfter`).
pub fn read_retry_after(detail: &str) -> Option<DateTime<Utc>> {
    const WORDS: &str = "retry after ";
    let at = detail.to_ascii_lowercase().find(WORDS)? + WORDS.len();
    let said: String = detail.get(at..)?.chars().take(19).collect();
    let said = said.replacen('T', " ", 1);
    let minutes: String = said.chars().take(16).collect();
    NaiveDateTime::parse_from_str(&said, "%Y-%m-%d %H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(&minutes, "%Y-%m-%d %H:%M"))
        .ok()
        .map(|at| at.and_utc())
}

/// "2026-12-05 10:00 UTC".
fn format_time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M UTC").to_string()
}

/// The detail as one sentence: cut to length, and ended (`sentenceOf`).
fn sentence_of(text: &str) -> String {
    let sentence = truncate(&text.split_whitespace().collect::<Vec<_>>().join(" "));
    if sentence.ends_with(['.', '!', '?']) {
        sentence
    } else {
        format!("{sentence}.")
    }
}

fn truncate(text: &str) -> String {
    if text.chars().count() <= LONGEST_DETAIL_LENGTH {
        return text.to_string();
    }
    let kept: String = text.chars().take(LONGEST_DETAIL_LENGTH - 3).collect();
    format!("{}...", kept.trim_end())
}

#[cfg(test)]
mod tests {
    //! What Node's `CertificateOrderError.test.ts` expects, sentence by sentence.

    use super::*;
    use crate::acme::{AcmeProblemDetails, UnansweredRequest};
    use std::collections::BTreeMap;

    const DOMAIN: &str = "status.acme.com";
    const DNS: &str = "DNS problem: NXDOMAIN looking up A for status.acme.com - check that a DNS record exists for this domain";
    const CAA: &str = "CAA record for acme.com prevents issuance";
    const RATE_LIMIT: &str = "too many certificates (5) already issued for this exact set of identifiers in the last 168h0m0s, retry after 2026-12-05 10:00:00 UTC: see https://letsencrypt.org/docs/rate-limits/#new-certificates-per-exact-set-of-hostnames";
    const ACCOUNT_RATE_LIMIT: &str = "too many new orders (300) from this account in the last 3h0m0s, retry after 2026-12-04 15:00:00 UTC: see https://letsencrypt.org/docs/rate-limits/#new-orders-per-account";
    const TIMEOUT: &str = "203.0.113.7: Fetching http://status.acme.com/.well-known/acme-challenge/abc: Timeout during connect (likely firewall problem)";
    const INCORRECT: &str = "203.0.113.7: Invalid response from http://status.acme.com/.well-known/acme-challenge/abc: 404";
    const REJECTED: &str = "Error creating new order :: Cannot issue for \"intranet.local\": Domain name does not end with a valid public suffix (TLD)";

    /// The facts of an order from Let's Encrypt, or from `own` (an ACME server of your own), on
    /// a self-hosted server with no outbound proxy.
    struct Setting {
        config: AcmeConfig,
        proxy: ProxyConfig,
        is_primary_host: bool,
        is_billing_enabled: bool,
        dns: Option<&'static str>,
    }

    impl Setting {
        fn lets_encrypt() -> Self {
            Self {
                config: AcmeConfig::default(),
                proxy: ProxyConfig::from_map(&BTreeMap::new()),
                is_primary_host: false,
                is_billing_enabled: false,
                dns: None,
            }
        }

        fn own() -> Self {
            Self {
                config: AcmeConfig {
                    directory_url: "https://ca.example.internal/acme/acme/directory".to_string(),
                    ..AcmeConfig::default()
                },
                ..Self::lets_encrypt()
            }
        }

        fn behind_a_proxy(self) -> Self {
            let env = BTreeMap::from([(
                "HTTPS_PROXY".to_string(),
                "http://user:hunter2@proxy.internal:3128".to_string(),
            )]);
            Self {
                proxy: ProxyConfig::from_map(&env),
                ..self
            }
        }

        fn on_cloud(self) -> Self {
            Self {
                is_billing_enabled: true,
                ..self
            }
        }

        fn say(&self, error: &AcmeOrderError) -> CertificateOrderError {
            describe(
                error,
                &OrderErrorFacts {
                    domain: DOMAIN,
                    is_primary_host: self.is_primary_host,
                    is_billing_enabled: self.is_billing_enabled,
                    config: &self.config,
                    proxy: &self.proxy,
                    dns_challenge_provider: self.dns,
                },
            )
        }
    }

    fn refusal_of(kind: &str, detail: &str) -> AcmeOrderError {
        AcmeOrderError::Refused {
            problem: Box::new(AcmeProblemDetails {
                problem_type: kind.to_string(),
                detail: detail.to_string(),
                ..AcmeProblemDetails::default()
            }),
            retry_after: None,
        }
    }

    fn refusal(detail: &str) -> AcmeOrderError {
        refusal_of("urn:ietf:params:acme:error:malformed", detail)
    }

    fn unanswered(url: &str, code: &str, message: &str) -> AcmeOrderError {
        AcmeOrderError::Unanswered(UnansweredRequest {
            url: url.to_string(),
            code: (!code.is_empty()).then(|| code.to_string()),
            message: message.to_string(),
        })
    }

    const DIRECTORY: &str = "https://acme-v02.api.letsencrypt.org/directory";
    const OWN_DIRECTORY: &str = "https://ca.example.internal/acme/acme/directory";

    #[test]
    fn lets_encrypts_answer_is_said_with_the_next_step_of_its_kind() {
        for (detail, cause, next) in [
            (DNS, Cause::Dns, "Check the DNS records of status.acme.com: its CNAME record must point at OneUptime"),
            (CAA, Cause::Caa, "Add letsencrypt.org to that CAA record (0 issue \"letsencrypt.org\")"),
            (RATE_LIMIT, Cause::NameRateLimit, "Nothing to change: Let's Encrypt allows another order after 2026-12-05 10:00 UTC"),
            (ACCOUNT_RATE_LIMIT, Cause::AccountRateLimit, "this installation's Let's Encrypt account may order again after 2026-12-04 15:00 UTC"),
            (TIMEOUT, Cause::Connection, "Let's Encrypt must reach status.acme.com on port 80: open port 80 of this server to the internet"),
            (INCORRECT, Cause::IncorrectResponse, "a proxy that does not pass /.well-known/acme-challenge/ on to OneUptime"),
            (REJECTED, Cause::RejectedName, "Let's Encrypt issues certificates only for public domain names it allows"),
        ] {
            let said = Setting::lets_encrypt().say(&refusal(detail));
            assert_eq!(said.cause, cause, "{detail}");
            assert!(
                said.message.starts_with(&format!(
                    "Let's Encrypt refused the certificate for {DOMAIN}: {detail}"
                )),
                "{}",
                said.message
            );
            assert!(said.message.contains(next), "{}", said.message);
        }
        // The same words of a secondary validation.
        assert_eq!(
            Setting::lets_encrypt()
                .say(&refusal(&format!("During secondary validation: {TIMEOUT}")))
                .cause,
            Cause::Connection
        );
    }

    #[test]
    fn hosts_dns_is_this_servers_or_its_dns_providers() {
        let host = Setting {
            is_primary_host: true,
            ..Setting::lets_encrypt()
        };
        assert!(host
            .say(&refusal(DNS))
            .message
            .contains("Point the A or AAAA record of status.acme.com at this server."));
        let over_dns = Setting {
            dns: Some("Cloudflare"),
            ..host
        };
        assert!(over_dns.say(&refusal(DNS)).message.contains(
            "Check that Cloudflare serves the zone of status.acme.com, as the NS records at its registrar say: Let's Encrypt reads the TXT record _acme-challenge.status.acme.com from the zone's name servers."
        ));
    }

    #[test]
    fn the_problems_type_decides_over_its_words_and_one_without_words_is_still_an_answer() {
        let caa = Setting::lets_encrypt().say(&refusal_of(
            "urn:ietf:params:acme:error:caa",
            "Issuance for this name is not allowed today",
        ));
        assert_eq!(caa.cause, Cause::Caa);
        assert!(caa.message.starts_with(
            "Let's Encrypt refused the certificate for status.acme.com: Issuance for this name is not allowed today."
        ));
        let down = Setting::lets_encrypt().say(&refusal_of(
            "urn:ietf:params:acme:error:serverInternal",
            "The service is down for maintenance",
        ));
        assert_eq!(down.cause, Cause::Other);
        assert_eq!(
            down.message,
            "Let's Encrypt refused the certificate for status.acme.com: The service is down for maintenance. OneUptime orders again by itself."
        );
        // A server that says why only in the problems under its own.
        let nested = AcmeOrderError::Refused {
            problem: Box::new(AcmeProblemDetails {
                problem_type: "urn:ietf:params:acme:error:compound".to_string(),
                subproblems: vec![AcmeProblemDetails {
                    problem_type: "urn:ietf:params:acme:error:dns".to_string(),
                    detail: "no such name".to_string(),
                    ..AcmeProblemDetails::default()
                }],
                ..AcmeProblemDetails::default()
            }),
            retry_after: None,
        };
        let said = Setting::lets_encrypt().say(&nested);
        assert_eq!(said.cause, Cause::Dns);
        assert!(said.message.contains("no such name."), "{}", said.message);
    }

    #[test]
    fn lets_encrypt_out_of_reach_says_how_the_request_went() {
        let gone = unanswered(
            DIRECTORY,
            "ENOTFOUND",
            "getaddrinfo ENOTFOUND acme-v02.api.letsencrypt.org",
        );
        let directly = Setting::lets_encrypt().say(&gone);
        assert_eq!(directly.cause, Cause::LetsEncryptUnreachable);
        assert_eq!(
            directly.message,
            "OneUptime could not reach Let's Encrypt (acme-v02.api.letsencrypt.org) directly, without a proxy: the name does not resolve (ENOTFOUND). Let this server make HTTPS requests to acme-v02.api.letsencrypt.org, or set HTTPS_PROXY to the proxy it must go through."
        );
        // The proxy named without its user name and password.
        assert_eq!(
            Setting::lets_encrypt().behind_a_proxy().say(&gone).message,
            "OneUptime could not reach Let's Encrypt (acme-v02.api.letsencrypt.org) through the outbound proxy proxy.internal:3128: the name does not resolve (ENOTFOUND). Check that the proxy lets this server reach acme-v02.api.letsencrypt.org over HTTPS."
        );
        let refused_by_the_proxy = AcmeOrderError::NoDirectory { status: Some(407) };
        assert!(Setting::lets_encrypt()
            .say(&refused_by_the_proxy)
            .message
            .contains("the proxy asked for a user name and password (HTTP 407)"));
        let nothing = AcmeOrderError::NoDirectory { status: None };
        assert!(Setting::lets_encrypt()
            .say(&nothing)
            .message
            .contains("without a proxy: it answered with nothing."));
        // A failure without a code, and one with neither code nor words.
        let odd = unanswered(DIRECTORY, "", "tunnel error: unsuccessful");
        assert!(Setting::lets_encrypt()
            .say(&odd)
            .message
            .contains("without a proxy: tunnel error: unsuccessful."));
        let silent = unanswered(DIRECTORY, "", "");
        assert!(Setting::lets_encrypt()
            .say(&silent)
            .message
            .contains("without a proxy: no answer."));
    }

    #[test]
    fn on_oneuptime_cloud_only_the_customers_causes_are_said() {
        let cloud = Setting::lets_encrypt().on_cloud();
        let caa = cloud.say(&refusal(CAA));
        assert!(caa.message.contains(CAA), "{}", caa.message);
        for (error, cause) in [
            (refusal(ACCOUNT_RATE_LIMIT), Cause::AccountRateLimit),
            (
                unanswered(DIRECTORY, "ETIMEDOUT", "connect ETIMEDOUT"),
                Cause::LetsEncryptUnreachable,
            ),
            (
                AcmeOrderError::Tls(TlsError::Acme("connection pool exhausted".to_string())),
                Cause::Other,
            ),
            (
                refusal_of("urn:ietf:params:acme:error:serverInternal", "down"),
                Cause::Other,
            ),
        ] {
            assert_eq!(
                cloud.say(&error),
                CertificateOrderError {
                    message: "Unable to order certificate for status.acme.com. Please contact support at support@oneuptime.com for more information.".to_string(),
                    cause,
                }
            );
        }
    }

    #[test]
    fn what_is_not_the_acme_servers_says_what_it_was_and_where_to_look() {
        let said = Setting::lets_encrypt().say(&AcmeOrderError::Tls(TlsError::Acme(
            "connection pool exhausted".to_string(),
        )));
        assert_eq!(said.cause, Cause::Other);
        assert_eq!(
            said.message,
            "Unable to order certificate for status.acme.com: connection pool exhausted. OneUptime orders again by itself. If it keeps failing, look for status.acme.com in the app and worker logs; LOG_LEVEL=DEBUG logs each step."
        );
        // What OneUptime itself refuses to order with says what it says.
        let own = AcmeOrderError::from(TlsError::Acme(
            crate::acme::ACCOUNT_KEY_UNREADABLE_MESSAGE.to_string(),
        ));
        assert_eq!(
            Setting::lets_encrypt().on_cloud().say(&own).message,
            crate::acme::ACCOUNT_KEY_UNREADABLE_MESSAGE
        );
    }

    #[test]
    fn a_long_answer_is_cut_and_a_retry_time_is_read_alone() {
        let long = format!("{INCORRECT} {}", "x".repeat(2000));
        let said = Setting::lets_encrypt().say(&refusal(&long)).message;
        assert!(said.len() < 800, "{said}");
        assert!(said.contains("..."), "{said}");
        assert_eq!(
            read_retry_after(RATE_LIMIT).map(format_time).as_deref(),
            Some("2026-12-05 10:00 UTC")
        );
        assert_eq!(
            read_retry_after("Retry After 2026-12-05T10:07").map(format_time),
            Some("2026-12-05 10:07 UTC".to_string())
        );
        assert_eq!(read_retry_after(CAA), None);
        assert_eq!(read_retry_after("retry after a while"), None);
        // The header's time, when the words give none.
        let limited = AcmeOrderError::Refused {
            problem: Box::new(AcmeProblemDetails {
                problem_type: "urn:ietf:params:acme:error:rateLimited".to_string(),
                detail: "too many failed authorizations recently".to_string(),
                ..AcmeProblemDetails::default()
            }),
            retry_after: read_retry_after("retry after 2026-12-06 08:00"),
        };
        assert!(Setting::lets_encrypt()
            .say(&limited)
            .message
            .contains("allows another order after 2026-12-06 08:00 UTC"));
    }

    #[test]
    fn another_acme_server_is_named_in_lets_encrypts_place() {
        let caa = Setting::own().say(&refusal(CAA));
        assert_eq!(
            caa.message,
            format!("The ACME server ca.example.internal refused the certificate for {DOMAIN}: {CAA}. Allow the certificate authority of the ACME server ca.example.internal in that CAA record, or remove the record.")
        );
        for (detail, next) in [
            (RATE_LIMIT, "Nothing to change: the ACME server ca.example.internal allows another order after 2026-12-05 10:00 UTC"),
            (ACCOUNT_RATE_LIMIT, "this installation's account on the ACME server ca.example.internal may order again after 2026-12-04 15:00 UTC"),
            (TIMEOUT, "The ACME server ca.example.internal must reach status.acme.com on port 80: let it reach port 80 of this server"),
            (REJECTED, "The ACME server ca.example.internal does not issue certificates for status.acme.com: check which names it may issue certificates for."),
        ] {
            let said = Setting::own().say(&refusal(detail)).message;
            assert!(said.contains(next), "{said}");
            assert!(!said.contains("Let's Encrypt"), "{said}");
        }
        assert_eq!(
            Setting::own()
                .say(&unanswered(OWN_DIRECTORY, "ECONNREFUSED", "connect ECONNREFUSED 10.0.0.9:443"))
                .message,
            "OneUptime could not reach the ACME server ca.example.internal directly, without a proxy: the connection was refused (ECONNREFUSED). Check ACME_DIRECTORY_URL (https://ca.example.internal/acme/acme/directory), and let this server make HTTPS requests to ca.example.internal."
        );
        assert_eq!(
            Setting::own()
                .behind_a_proxy()
                .say(&unanswered(OWN_DIRECTORY, "ETIMEDOUT", "connect ETIMEDOUT"))
                .message,
            "OneUptime could not reach the ACME server ca.example.internal through the outbound proxy proxy.internal:3128: the connection timed out (ETIMEDOUT). Check that the proxy lets this server reach ca.example.internal over HTTPS, or add ca.example.internal to NO_PROXY when it is inside your network."
        );
        assert_eq!(
            Setting::own()
                .say(&unanswered(OWN_DIRECTORY, "UNABLE_TO_GET_ISSUER_CERT_LOCALLY", "unable to get local issuer certificate"))
                .message,
            "OneUptime does not trust the HTTPS certificate of the ACME server ca.example.internal: unable to get local issuer certificate (UNABLE_TO_GET_ISSUER_CERT_LOCALLY). Have OneUptime trust the certificate authority that issued it - its root certificate in the file TRUSTED_CA_CERTIFICATES_FILE names on Docker Compose, or in ssl.trustedCaBundle on Kubernetes - then restart OneUptime."
        );
        assert!(Setting::own()
            .say(&AcmeOrderError::NoDirectory { status: Some(404) })
            .message
            .contains("OneUptime could not reach the ACME server ca.example.internal directly, without a proxy: it answered HTTP 404."));

        // Non-URL directory_url falls back to raw string; empty problem detail falls back to problem_type;
        // non-Acme TlsError and empty unexpected message are rendered cleanly.
        let mut custom = Setting::own();
        custom.config.directory_url = "not-a-valid-url".to_string();
        let refused_no_detail = AcmeOrderError::Refused {
            problem: Box::new(AcmeProblemDetails {
                problem_type: "urn:ietf:params:acme:error:unauthorized".to_string(),
                detail: "   ".to_string(),
                status: Some(403),
                subproblems: Vec::new(),
            }),
            retry_after: None,
        };
        let said = custom.say(&refused_no_detail).message;
        assert!(said.contains("not-a-valid-url"), "{said}");
        assert!(
            said.contains("urn:ietf:params:acme:error:unauthorized"),
            "{said}"
        );

        let tls_cert_err = custom.say(&AcmeOrderError::Tls(TlsError::Certificate(
            "bad cert chain".to_string(),
        )));
        assert!(tls_cert_err.message.contains("bad cert chain"));

        let facts = OrderErrorFacts {
            domain: "status.acme.com",
            config: &custom.config,
            proxy: &custom.proxy,
            is_primary_host: custom.is_primary_host,
            is_billing_enabled: custom.is_billing_enabled,
            dns_challenge_provider: custom.dns,
        };
        let blank_unexpected = unexpected(&facts, "   ");
        assert!(blank_unexpected
            .message
            .contains("the order failed without saying why"));
    }
}
