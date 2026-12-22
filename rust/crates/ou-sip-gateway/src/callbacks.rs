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

#[cfg(test)]
mod tests {
    use super::*;
    use http::{Request, Response};
    use http_body_util::Full;
    use hyper::body::{Bytes, Incoming};
    use hyper::service::service_fn;
    use hyper_util::rt::TokioIo;
    use tokio::net::TcpListener;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn validates_callback_url_schemes_and_signatures() {
        assert!(is_valid_callback_url("http://127.0.0.1:8080/hook"));
        assert!(is_valid_callback_url(
            "https://oneuptime.example.com/callback"
        ));
        assert!(!is_valid_callback_url("ftp://example.com/hook"));
        assert!(!is_valid_callback_url("file:///etc/passwd"));
        assert!(!is_valid_callback_url("javascript:alert(1)"));
        assert!(!is_valid_callback_url("not-a-url"));
        assert!(!is_valid_callback_url("http://"));

        // Empty or missing secret accepts any body.
        assert!(verify_gateway_signature("{}", None, None));
        assert!(verify_gateway_signature("{}", None, Some("")));

        // Non-empty secret requires `sha256=<valid hex>`.
        let body = r#"{"ok":true}"#;
        let sig = sign_gateway_body(body, "top-secret");
        assert!(verify_gateway_signature(
            body,
            Some(&sig),
            Some("top-secret")
        ));
        assert!(!verify_gateway_signature(
            body,
            Some("bad-prefix"),
            Some("top-secret")
        ));
        assert!(!verify_gateway_signature(
            body,
            Some(&sig),
            Some("wrong-secret")
        ));
        assert!(!verify_gateway_signature(body, None, Some("top-secret")));
    }

    #[tokio::test]
    async fn post_signed_rejects_invalid_scheme_and_read_bounded_enforces_cap() -> TestResult {
        assert!(
            post_signed("ftp://127.0.0.1/hook", "{}".to_owned(), Some("s"))
                .await
                .is_none()
        );

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(
                            TokioIo::new(stream),
                            service_fn(|req: Request<Incoming>| async move {
                                let body = if req.uri().path() == "/large" {
                                    "X".repeat(256)
                                } else {
                                    "small-ok".to_owned()
                                };
                                Ok::<_, std::convert::Infallible>(Response::new(Full::new(
                                    Bytes::from(body),
                                )))
                            }),
                        )
                        .await;
                });
            }
        });

        let ok_resp = post_signed(
            &format!("http://{addr}/small"),
            "{}".to_owned(),
            Some("sec"),
        )
        .await
        .ok_or("expected response from /small")?;
        assert_eq!(
            read_bounded_response_text(ok_resp, 64).await.as_deref(),
            Some("small-ok")
        );

        let large_resp = post_signed(&format!("http://{addr}/large"), "{}".to_owned(), None)
            .await
            .ok_or("expected response from /large")?;
        assert!(
            read_bounded_response_text(large_resp, 64).await.is_none(),
            "response exceeding max_bytes must return None"
        );

        server.abort();
        Ok(())
    }
}
