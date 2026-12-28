//! Why a step's request got no answer, as the step says it: a runbook's HTTP step (Node's
//! `runHttpStep`) and a workflow's API steps (`ApiComponentUtils.describeFailure`). In Node's
//! words, and never with the request's URL, which can hold a secret (#16983).

use crate::client::{PinnedRequestError, Unanswered};
use crate::tls::{CertificateCheck, CertificateProblem, Failure, NameMismatch};
use ou_connect::TunnelRefused;
use std::fmt;
use std::time::Duration;
use url::Url;

/// How a step checks its server's certificate (`HttpStepCertificateSettings`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepCertificateCheck<'a> {
    /// As every request does.
    AsEveryRequest,
    /// By a CA certificate of its own, which may be a variable's value.
    ByItsCa(Option<StepCaVariable<'a>>),
    /// Not at all.
    Skipped,
}

impl From<StepCertificateCheck<'_>> for CertificateCheck {
    fn from(check: StepCertificateCheck<'_>) -> Self {
        match check {
            StepCertificateCheck::Skipped => Self::Skipped,
            StepCertificateCheck::AsEveryRequest | StepCertificateCheck::ByItsCa(_) => {
                Self::of_process()
            }
        }
    }
}

/// The variable a step's CA certificate names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepCaVariable<'a> {
    /// Its name.
    pub name: &'a str,
    /// Where its value is changed.
    pub kept_under: &'a str,
}

/// A step's request, sent with [`crate::PinnedRequest::send`], as far as the words of its failure
/// depend on it.
#[derive(Debug, Clone, Copy)]
pub struct StepRequest<'a> {
    /// Where it was sent.
    pub url: &'a Url,
    /// How long it had for its answer.
    pub time_limit: Duration,
    /// How it checked the server's certificate.
    pub certificate_check: StepCertificateCheck<'a>,
}

/// Why a step's request got no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepFailure {
    /// Said in full, with what to do: its server's certificate was refused, or the answer was
    /// too large to read.
    Told(String),
    /// The reason alone: `connect ECONNREFUSED 203.0.113.7:443`.
    Reason(String),
}

impl fmt::Display for StepFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (Self::Told(words) | Self::Reason(words)) = self;
        f.write_str(words)
    }
}

/// Why a request to `url` that failed with `error` never left for its server, in words that say
/// what to do: the outbound proxy did not let it through, or a setting of it cannot be used.
/// `None` when it was sent. Of the URL only the host and port are said, and nothing of the proxy.
pub fn not_sent(error: &PinnedRequestError, url: &Url) -> Option<String> {
    match error {
        PinnedRequestError::Unanswered { reason, .. } => match reason {
            Unanswered::NotSent(words) => Some(words.clone()),
            Unanswered::Other(words) => proxy_refused(words, url),
            _ => None,
        },
        _ => None,
    }
}

/// What the client's `words` say of an outbound proxy that opened no connection to `url`'s server
/// (`ProxyTunnelRefusal`), for want of a login or not, or that was itself not reached.
pub(crate) fn proxy_refused(words: &str, url: &Url) -> Option<String> {
    let (_, why) = words.split_once("tunnel error: ")?;
    Some(if why.starts_with("proxy authorization required") {
        proxy_wants_a_login(url)
    } else if why.starts_with("failed to create underlying connection") {
        proxy_not_reached(url)
    } else {
        proxy_opened_no_connection(None, url)
    })
}

/// What a request to `url` says when the outbound proxy opened no connection to its server, and
/// what it answered, where that is known.
pub(crate) fn proxy_opened_no_connection(refused: Option<TunnelRefused>, url: &Url) -> String {
    let server = server_of(url);
    let not_sent = match refused {
        Some(refused) => {
            let answer = refused.answer();
            format!(": it answered {answer}. The request was not sent")
        }
        None => ", so the request was not sent".to_string(),
    };
    format!("The outbound proxy did not open a connection to {server}{not_sent}. Ask whoever runs this OneUptime server to let the proxy reach that host.")
}

/// What a request to `url` says when the outbound proxy did not take the login it was given.
pub(crate) fn proxy_wants_a_login(url: &Url) -> String {
    let server = server_of(url);
    format!("The outbound proxy answered 407 Proxy Authentication Required: it did not take OneUptime's user name and password, so the request to {server} was not sent. Ask whoever runs this OneUptime server to check the user name and password in HTTPS_PROXY, HTTP_PROXY or ALL_PROXY.")
}

/// What a request to `url` says when there was no connection to the outbound proxy.
pub(crate) fn proxy_not_reached(url: &Url) -> String {
    let server = server_of(url);
    format!("The outbound proxy could not be reached, so the request to {server} was not sent. Ask whoever runs this OneUptime server to check the proxy set in HTTPS_PROXY, HTTP_PROXY or ALL_PROXY.")
}

/// What a request to `url` says when the outbound proxy is reached over TLS, and that failed.
pub(crate) fn no_tls_with_the_proxy(failure: &Failure, url: &Url) -> String {
    let server = server_of(url);
    let code = failure.code().map(|code| format!(" ({code})"));
    let code = code.unwrap_or_default();
    match failure {
        Failure::Certificate(_) | Failure::Name(_) => format!("The outbound proxy's certificate could not be verified{code}, so the request to {server} was not sent. Allow self-signed certificates and a CA certificate are about the request's server, never the proxy: ask whoever runs this OneUptime server to check the proxy set in HTTPS_PROXY, HTTP_PROXY or ALL_PROXY. OneUptime can trust the CA that signed its certificate: TRUSTED_CA_CERTIFICATES_FILE on Docker Compose, ssl.trustedCaBundle on Kubernetes."),
        Failure::Other { .. } => format!("The TLS connection to the outbound proxy failed{code}, so the request to {server} was not sent. Ask whoever runs this OneUptime server to check the proxy set in HTTPS_PROXY, HTTP_PROXY or ALL_PROXY: one that takes no TLS begins with http://."),
    }
}

/// `api.example.com:443`.
fn server_of(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    let port = url.port_or_known_default().unwrap_or_default();
    format!("{host}:{port}")
}

impl StepRequest<'_> {
    /// Why the request failed with `error`, `elapsed` after it was sent.
    pub fn failure(&self, error: &PinnedRequestError, elapsed: Duration) -> StepFailure {
        let reason = match error {
            PinnedRequestError::TooLarge { max_bytes, .. } => {
                return StepFailure::Told(answer_too_large("The answer", *max_bytes))
            }
            PinnedRequestError::TooManyValues { .. } | PinnedRequestError::NoMemory { .. } => {
                return StepFailure::Told(error.to_string())
            }
            PinnedRequestError::Unanswered { reason, .. } => reason,
            _ if elapsed >= self.time_limit => return self.out_of_time(),
            // axios's words for an answer whose body stopped before its end.
            PinnedRequestError::Aborted { .. } => {
                return StepFailure::Reason("stream has been aborted".to_string())
            }
            PinnedRequestError::Ssrf(_)
            | PinnedRequestError::DecodeFailed { .. }
            | PinnedRequestError::BudgetSpent { .. } => {
                return StepFailure::Reason(error.to_string())
            }
        };
        match reason {
            Unanswered::Certificate(problem) => {
                StepFailure::Told(self.certificate_refused(problem.code()))
            }
            Unanswered::NameMismatch(_) => {
                StepFailure::Told(self.certificate_refused(NameMismatch::CODE))
            }
            Unanswered::Other(words) => self.other(cause_in(words), elapsed),
            known => StepFailure::Reason(known.to_string()),
        }
    }

    /// axios's words for a request that took longer than its limit.
    fn out_of_time(&self) -> StepFailure {
        let limit = self.time_limit.as_millis();
        StepFailure::Reason(format!("timeout of {limit}ms exceeded"))
    }

    /// A failure the client has words of its own for.
    fn other(&self, words: &str, elapsed: Duration) -> StepFailure {
        if elapsed >= self.time_limit {
            return self.out_of_time();
        }
        StepFailure::Reason(proxy_refused(words, self.url).unwrap_or_else(|| words.to_string()))
    }

    fn host(&self) -> &str {
        self.url.host_str().unwrap_or_default()
    }

    /// What the step says of a certificate refused with Node's `code`: that nothing was sent, and
    /// what to do, the safer way first (`getHttpStepCertificateFailureMessage`).
    fn certificate_refused(&self, code: &str) -> String {
        let untrusted = [
            CertificateProblem::SelfSigned,
            CertificateProblem::FirstUnverified,
            CertificateProblem::SelfSignedInChain,
            CertificateProblem::IssuerUnknown,
        ];
        // A certificate made anew under the same name has another key: the step holds the old one.
        let is_of_another_key = code == BAD_SIGNATURE
            && matches!(self.certificate_check, StepCertificateCheck::ByItsCa(_));
        if is_of_another_key || untrusted.iter().any(|problem| problem.code() == code) {
            return match self.certificate_check {
                StepCertificateCheck::ByItsCa(Some(StepCaVariable { name, kept_under })) => format!("The server's certificate is not signed by the step's CA certificate, the variable \"{name}\", so the request was not sent. Under {kept_under}, replace its value with the certificate of the CA that signed it, or the server's own certificate when it is self-signed."),
                StepCertificateCheck::ByItsCa(None) => "The server's certificate is not signed by the step's CA certificate, so the request was not sent. Under the step's More fields, paste the certificate of the CA that signed it, or the server's own certificate when it is self-signed.".to_string(),
                _ => "The server's certificate is self-signed, or signed by a CA OneUptime does not trust, so the request was not sent. Under the step's More fields, paste that CA's certificate in CA certificate, or turn on Allow self-signed certificates.".to_string(),
            };
        }
        if code == CertificateProblem::Expired.code() {
            return "The server's certificate has expired, so the request was not sent. Renew the certificate on the server, or turn on Allow self-signed certificates under the step's More fields to skip the check.".to_string();
        }
        if code == CertificateProblem::NotYetValid.code() {
            return "The server's certificate is not valid yet, so the request was not sent. Check the clocks of the server and of OneUptime, or turn on Allow self-signed certificates under the step's More fields to skip the check.".to_string();
        }
        if code == NameMismatch::CODE {
            let host = self.host();
            return format!("The server's certificate is not for {host}, so the request was not sent. Call the server by a name its certificate lists, or turn on Allow self-signed certificates under the step's More fields to skip the check.");
        }
        format!("The server's certificate could not be verified ({code}), so the request was not sent. If you trust this server, turn on Allow self-signed certificates under the step's More fields to skip the check.")
    }
}

/// OpenSSL's code for a certificate whose signature is not its issuer's.
const BAD_SIGNATURE: &str = "CERT_SIGNATURE_FAILURE";

/// What a request says whose answer was over its limit, `answer` being what to call it: "The
/// answer", "Zabbix's answer" (`ResponseTooLarge.getMessage`).
pub fn answer_too_large(answer: &str, max_bytes: usize) -> String {
    let size = max_bytes / (1024 * 1024);
    format!("{answer} was larger than {size}\u{a0}MB, so it was not read.")
}

/// The cause in the client's words: of `error sending request: client error (Connect): dns error:
/// no such host` it leaves `dns error: no such host`.
fn cause_in(words: &str) -> &str {
    let cause = words
        .strip_prefix("error sending request: ")
        .unwrap_or(words);
    match cause.strip_prefix("client error (") {
        Some(rest) => rest.split_once("): ").map_or(cause, |(_, cause)| cause),
        None => cause,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(
        reason: Unanswered,
        certificate_check: StepCertificateCheck<'_>,
        elapsed: u64,
    ) -> Result<StepFailure, url::ParseError> {
        let error = PinnedRequestError::Unanswered { reason };
        let request = StepRequest {
            url: &Url::parse("https://api.example.com/v1?key=secret")?,
            time_limit: Duration::from_secs(30),
            certificate_check,
        };
        Ok(request.failure(&error, Duration::from_secs(elapsed)))
    }

    #[test]
    fn a_certificate_refused_for_no_reason_of_its_own_is_told_by_its_code(
    ) -> Result<(), url::ParseError> {
        for code in ["CERT_SIGNATURE_FAILURE", "INVALID_PURPOSE", "CERT_REJECTED"] {
            let reason = Unanswered::Certificate(CertificateProblem::Other {
                code,
                words: "OpenSSL's words",
            });
            // However long it took: the server's certificate is what failed.
            assert_eq!(
                failure(reason, StepCertificateCheck::AsEveryRequest, 31)?,
                StepFailure::Told(format!("The server's certificate could not be verified ({code}), so the request was not sent. If you trust this server, turn on Allow self-signed certificates under the step's More fields to skip the check."))
            );
        }
        Ok(())
    }

    #[test]
    fn of_the_clients_words_the_cause_is_kept() -> Result<(), url::ParseError> {
        let sent = "error sending request";
        for (words, kept) in [
            (
                format!("{sent}: client error (Connect): dns error: no such host"),
                "dns error: no such host",
            ),
            (format!("{sent}: connection error"), "connection error"),
            (sent.to_string(), "error sending request"),
            ("builder error".to_string(), "builder error"),
        ] {
            let failure_after = |elapsed| {
                let reason = Unanswered::Other(words.clone());
                failure(reason, StepCertificateCheck::AsEveryRequest, elapsed)
            };
            assert_eq!(failure_after(1)?, StepFailure::Reason(kept.to_string()));
            assert_eq!(
                failure_after(30)?,
                StepFailure::Reason("timeout of 30000ms exceeded".to_string())
            );
        }
        Ok(())
    }
}
