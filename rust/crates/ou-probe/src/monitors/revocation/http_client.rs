//! Fetches an OCSP response or a CRL from the address a certificate names
//! (`RevocationHttpClient.ts`).
//!
//! That address comes from the certificate the monitored server presented, so it goes through
//! the same address policy, DNS pinning and proxy settings as a monitor's own URL: a probe
//! that may not reach private addresses does not reach them this way either. Every request has
//! a deadline and a size limit, and redirects are followed only for a CRL, a few hops, each
//! hop checked again.

use super::cache::Validators;
use crate::monitors::website_api::{
    read_bounded_bytes, resolve_and_validate_ssrf, AttemptFailure, PinnedRequest,
    RESPONSE_TOO_LARGE,
};
use crate::outbound_proxy::ProbeProxy;
use crate::trusted_ca::TrustedCas;
use bytes::Bytes;
use http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use ou_http_kit::SsrfPolicy;
use std::future::Future;
use std::time::Duration;

/// One OCSP request (`OCSP_REQUEST_TIMEOUT_IN_MS`). One its check stops waiting for runs on,
/// and fills the cache for the next check.
pub(super) const OCSP_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// One CRL download (`CRL_DOWNLOAD_TIMEOUT_IN_MS`).
const CRL_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10);

/// An OCSP response is a few kilobytes; most CRLs are well under a megabyte.
const MAX_OCSP_RESPONSE_BYTES: usize = 1024 * 1024;
const MAX_CRL_BYTES: usize = 16 * 1024 * 1024;

const CRL_REDIRECTS_FOLLOWED: usize = 3;

/// How a refusal of an address names what was asked.
const TARGET_LABEL: &str = "Certificate revocation server";

/// How the probe reaches the OCSP responders and CRLs a certificate names: as its monitors
/// reach what they check.
#[derive(Debug, Clone)]
pub(crate) struct RevocationEgress {
    pub(crate) ssrf_policy: SsrfPolicy,
    /// What a refusal of a private address adds: the setting that would allow it.
    pub(crate) private_network_hint: String,
    pub(crate) proxy: ProbeProxy,
    pub(crate) trusted_cas: TrustedCas,
}

/// A CRL's server's answer.
#[derive(Debug)]
pub(super) enum CrlAnswer {
    /// The CRL, with what its server named the copy it sent.
    Body(Bytes, Validators),
    /// Unchanged since the copy it was asked about.
    NotModified,
}

struct Request<'a> {
    url: &'a str,
    method: Method,
    headers: HeaderMap,
    body: Option<Vec<u8>>,
    timeout: Duration,
    max_redirects: usize,
}

impl RevocationEgress {
    /// Asks the OCSP responder at `url`: its response, or why there is none, worded to follow
    /// "The OCSP responder at <url>".
    pub(super) async fn ask_ocsp_responder(
        &self,
        url: &str,
        request: Vec<u8>,
    ) -> Result<Bytes, String> {
        let request = Request {
            url,
            method: Method::POST,
            headers: HeaderMap::from_iter([
                (
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/ocsp-request"),
                ),
                (
                    header::ACCEPT,
                    HeaderValue::from_static("application/ocsp-response"),
                ),
            ]),
            body: Some(request),
            timeout: OCSP_REQUEST_TIMEOUT,
            max_redirects: 0,
        };
        self.before_deadline(request.timeout, async {
            let response = self.send(&request).await?;
            body_of(response, MAX_OCSP_RESPONSE_BYTES).await
        })
        .await
    }

    /// Downloads the CRL at `url`, unless the copy `kept` names is still its server's current
    /// one: the server then answers 304, and nothing is downloaded. Why there is no CRL is
    /// worded to follow "The CRL at <url>".
    pub(super) async fn download_crl(
        &self,
        url: &str,
        kept: Option<&Validators>,
    ) -> Result<CrlAnswer, String> {
        let mut headers = HeaderMap::from_iter([(
            header::ACCEPT,
            HeaderValue::from_static("application/pkix-crl, application/x-pkcs7-crl, */*"),
        )]);
        let mut ask_by = |name: HeaderName, value: Option<&String>| {
            if let Some(value) = value.and_then(|value| HeaderValue::from_str(value).ok()) {
                headers.insert(name, value);
            }
        };
        ask_by(
            header::IF_NONE_MATCH,
            kept.and_then(|named| named.etag.as_ref()),
        );
        ask_by(
            header::IF_MODIFIED_SINCE,
            kept.and_then(|named| named.last_modified.as_ref()),
        );
        let is_conditional = kept.is_some_and(|named| !named.is_empty());
        let request = Request {
            url,
            method: Method::GET,
            headers,
            body: None,
            timeout: CRL_DOWNLOAD_TIMEOUT,
            max_redirects: CRL_REDIRECTS_FOLLOWED,
        };
        self.before_deadline(request.timeout, async {
            let response = self.send(&request).await?;
            if response.status() == StatusCode::NOT_MODIFIED && is_conditional {
                return Ok(CrlAnswer::NotModified);
            }
            let named = |header: HeaderName| {
                let value = response.headers().get(header)?.to_str().ok()?;
                (!value.is_empty()).then(|| value.to_string())
            };
            let validators = Validators {
                etag: named(header::ETAG),
                last_modified: named(header::LAST_MODIFIED),
            };
            Ok(CrlAnswer::Body(
                body_of(response, MAX_CRL_BYTES).await?,
                validators,
            ))
        })
        .await
    }

    async fn before_deadline<T>(
        &self,
        timeout: Duration,
        answer: impl Future<Output = Result<T, String>>,
    ) -> Result<T, String> {
        tokio::time::timeout(timeout, answer)
            .await
            .unwrap_or_else(|_| {
                Err(format!(
                    "did not answer within {} seconds",
                    seconds(timeout)
                ))
            })
    }

    /// Sends a request, following a CRL's redirects, each hop checked again; the answer after
    /// the last hop, whatever its status.
    async fn send(&self, request: &Request<'_>) -> Result<reqwest::Response, String> {
        let mut url = request.url.to_string();
        let mut redirects = 0;
        loop {
            let (approved, addresses, _) = resolve_and_validate_ssrf(
                &url,
                &self.ssrf_policy,
                Some(&self.private_network_hint),
                TARGET_LABEL,
            )
            .await
            .map_err(unreached)?;
            let hop = PinnedRequest::prepare(
                self.trusted_cas.trusted_by(reqwest::Client::builder()),
                &approved,
                &addresses,
                request.headers.clone(),
                &self.proxy,
                self.trusted_cas.certificates(),
                request.timeout,
            )
            .await
            .map_err(unreached)?;
            let mut sent = hop
                .client
                .request(request.method.clone(), hop.url.clone())
                .headers(hop.headers.clone());
            if let Some(body) = &request.body {
                sent = sent.body(body.clone());
            }
            let response = sent
                .send()
                .await
                .map_err(|error| unreached(hop.failure(&error, request.timeout)))?;
            if !is_redirect(response.status()) {
                return Ok(response);
            }
            let location = response
                .headers()
                .get(header::LOCATION)
                .and_then(|location| location.to_str().ok())
                .filter(|location| !location.is_empty() && redirects < request.max_redirects)
                .ok_or_else(|| {
                    format!(
                        "answered with a redirect (HTTP {})",
                        response.status().as_u16()
                    )
                })?;
            url = approved
                .join(location)
                .map_err(|error| format!("could not be reached ({error})"))?
                .to_string();
            redirects += 1;
        }
    }
}

fn is_redirect(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT
    )
}

/// The body of a 200 answer; any other is no answer.
async fn body_of(response: reqwest::Response, max_bytes: usize) -> Result<Bytes, String> {
    if response.status() != StatusCode::OK {
        return Err(format!("answered HTTP {}", response.status().as_u16()));
    }
    read_bounded_bytes(response, max_bytes)
        .await
        .map_err(unreached)
}

/// Why a request got no answer (`RevocationHttpClient.describeFailure`).
fn unreached(failure: AttemptFailure) -> String {
    if failure.error_code.as_deref() == Some(RESPONSE_TOO_LARGE) {
        return "sent more data than the probe accepts".to_string();
    }
    format!("could not be reached ({})", failure.failure_cause)
}

/// A wait in seconds, to a tenth of one: "5", "2.5".
pub(super) fn seconds(wait: Duration) -> String {
    format!("{}", (wait.as_secs_f64() * 10.0).round() / 10.0)
}
