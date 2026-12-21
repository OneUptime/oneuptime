//! The signed POSTs the gateway sends: call outcomes, keypad actions and the
//! Incoming Call Policy webhooks (`postCallback` in `Server.ts`,
//! `postSignedWebhook` in `SipInboundServer.ts`).

use std::sync::OnceLock;
use std::time::Duration;

use hmac::{Hmac, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;

/// The header that carries a body's signature.
pub const SIGNATURE_HEADER: &str = "X-OneUptime-Signature";

/// `sha256=` and the hex HMAC-SHA256 of `raw_body` keyed by `secret` (`signGatewayBody`).
pub fn sign_gateway_body(raw_body: &str, secret: &str) -> String {
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else {
        // HMAC takes a key of any length.
        return "sha256=".to_string();
    };
    mac.update(raw_body.as_bytes());
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

/// Whether `signature_header` signs `raw_body` with `secret`, compared in
/// constant time (`verifyGatewaySignature`). With no secret set, every body passes.
pub fn verify_gateway_signature(
    raw_body: &str,
    signature_header: Option<&str>,
    secret: Option<&str>,
) -> bool {
    let Some(secret) = secret.filter(|secret| !secret.is_empty()) else {
        return true;
    };
    let received = ou_config::js::trim(signature_header.unwrap_or_default());
    if !received.starts_with("sha256=") {
        return false;
    }
    let expected = sign_gateway_body(raw_body, secret);
    received.len() == expected.len() && bool::from(received.as_bytes().ct_eq(expected.as_bytes()))
}

/// Maximum bytes read from a signed webhook response body (1 MiB).
pub(crate) const MAX_WEBHOOK_RESPONSE_BYTES: usize = 1024 * 1024;

/// Returns whether `raw` is a valid HTTP(S) callback URL with a host.
pub(crate) fn is_valid_callback_url(raw: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(raw.trim()) else {
        return false;
    };
    matches!(parsed.scheme(), "http" | "https") && parsed.host().is_some()
}

/// The client the gateway's POSTs go out with: the web PKI's roots and the
/// file `NODE_EXTRA_CA_CERTS` names, no proxy from the environment (Node's
/// `fetch` took none), no HTTP redirects (preventing signature leakage and
/// redirect-based SSRF), and undici's timeouts.
fn client() -> Option<&'static reqwest::Client> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            ou_http_kit::trusting_process_roots(reqwest::Client::builder())
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(10))
                .read_timeout(Duration::from_secs(300))
                .build()
                .map_err(|error| tracing::warn!("The callback client could not be made: {error}"))
                .ok()
        })
        .as_ref()
}

/// POSTs `raw_body` as JSON to `url`, signed when there is a secret.
/// Refuses non-HTTP(S) URLs and never follows redirects.
pub(crate) async fn post_signed(
    url: &str,
    raw_body: String,
    secret: Option<&str>,
) -> Option<reqwest::Response> {
    if !is_valid_callback_url(url) {
        tracing::warn!("Refused callback URL with unsupported scheme or missing host");
        return None;
    }
    let client = client()?;
    let mut request = client
        .post(url)
        .header(http::header::CONTENT_TYPE, "application/json");
    if let Some(secret) = secret.filter(|secret| !secret.is_empty()) {
        request = request.header(SIGNATURE_HEADER, sign_gateway_body(&raw_body, secret));
    }
    request.body(raw_body).send().await.ok()
}

/// Reads at most `max_bytes` from `response`'s body; returns `None` if the body exceeds
/// `max_bytes` or fails to stream.
pub(crate) async fn read_bounded_response_text(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Option<String> {
    let mut out = Vec::new();
    while let Ok(Some(chunk)) = response.chunk().await {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            tracing::warn!("Webhook response body exceeded {max_bytes} byte limit");
            return None;
        }
        out.extend_from_slice(&chunk);
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}
