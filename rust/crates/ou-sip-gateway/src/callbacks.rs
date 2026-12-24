//! The signed POSTs the gateway sends: call outcomes, keypad actions and the
//! Incoming Call Policy webhooks (`postCallback` in `Server.ts`,
//! `postSignedWebhook` in `SipInboundServer.ts`).

use std::sync::OnceLock;
use std::time::Duration;

use hmac::{Hmac, Mac};
use ou_config::EnvSource;
use ou_http_kit::program_user_agent;
use ou_http_kit::unanswered_reason;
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
/// redirect-based SSRF), and undici's timeouts. Its requests say what sends them.
fn client() -> Option<&'static reqwest::Client> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            let version = EnvSource::from_os_pairs(std::env::vars_os()).app_version();
            let builder = ou_http_kit::trusting_process_roots(reqwest::Client::builder());
            ou_http_kit::connecting_within(builder, Duration::from_secs(10))
                .user_agent(program_user_agent("OneUptime-SipVoiceGateway", &version))
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .read_timeout(Duration::from_secs(300))
                .build()
                .map_err(|error| tracing::warn!("The callback client could not be made: {error}"))
                .ok()
        })
        .as_ref()
}

/// POSTs `raw_body` as JSON to `url`, signed when there is a secret: the answer, or why there is
/// none. Refuses non-HTTP(S) URLs and never follows redirects.
pub(crate) async fn post_signed(
    url: &str,
    raw_body: String,
    secret: Option<&str>,
) -> Result<reqwest::Response, String> {
    if !is_valid_callback_url(url) {
        tracing::warn!("Refused callback URL with unsupported scheme or missing host");
        return Err("its URL is no http or https URL".to_string());
    }
    let client = client().ok_or("the gateway's HTTP client could not be made")?;
    let mut request = client
        .post(url)
        .header(http::header::CONTENT_TYPE, "application/json");
    if let Some(secret) = secret.filter(|secret| !secret.is_empty()) {
        request = request.header(SIGNATURE_HEADER, sign_gateway_body(&raw_body, secret));
    }
    let sent = request.body(raw_body).send().await;
    sent.map_err(|error| unanswered_reason(&error, &[]).to_string())
}

/// How many seconds a report waits each time before it is sent again: ten minutes in all, which
/// OneUptime is back within after a restart or an update.
const SENT_AGAIN_AFTER: [u64; 12] = [1, 2, 4, 8, 15, 30, 60, 60, 60, 120, 120, 120];

/// How long OneUptime has to answer a report.
const ANSWERS_WITHIN: Duration = Duration::from_secs(30);

/// What became of a call, or a key that was pressed on it, for the address OneUptime gave for it.
pub(crate) struct Report {
    pub(crate) url: String,
    pub(crate) raw_body: String,
    pub(crate) secret: Option<String>,
}

impl Report {
    /// Posts it, signed. `false` when OneUptime did not take it and may do so another time: nobody
    /// answers there, or it has a failure of its own.
    pub(crate) async fn is_settled(&self) -> bool {
        let post = post_signed(&self.url, self.raw_body.clone(), self.secret.as_deref());
        let answer = tokio::time::timeout(ANSWERS_WITHIN, post)
            .await
            .unwrap_or_else(|_| Err("no answer in time".to_owned()))
            .map(|answer| answer.status());
        let said = answer
            .as_ref()
            .map_or_else(Clone::clone, ToString::to_string);
        let status = answer.ok();
        if status.is_none_or(|status| {
            status.is_server_error() || matches!(status.as_u16(), 408 | 425 | 429)
        }) {
            tracing::warn!(%said, "OneUptime did not take what became of a call");
            return false;
        }
        if status.is_some_and(|status| !status.is_success()) {
            tracing::warn!(%said, "OneUptime refused what became of a call");
        }
        true
    }

    /// Sends it again until it is settled: a pressed key that got lost would have its person
    /// called again, or the next one.
    pub(crate) async fn send_again(&self) -> bool {
        self.send_again_after(SENT_AGAIN_AFTER.map(Duration::from_secs))
            .await
    }

    async fn send_again_after(&self, waits: impl IntoIterator<Item = Duration>) -> bool {
        for wait in waits {
            tokio::time::sleep(wait).await;
            if self.is_settled().await {
                return true;
            }
        }
        tracing::error!("What became of a call is given up, as OneUptime did not take it");
        false
    }
}

/// `response`'s body, of `max_bytes` at most: else why it could not be read whole.
pub(crate) async fn read_bounded_response_text(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<String, String> {
    let mut out = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if out.len().saturating_add(chunk.len()) > max_bytes => {
                return Err(format!("its answer is larger than {max_bytes} bytes"));
            }
            Ok(Some(chunk)) => out.extend_from_slice(&chunk),
            Ok(None) => return Ok(String::from_utf8_lossy(&out).into_owned()),
            Err(error) => {
                let reason = unanswered_reason(&error, &[]);
                return Err(format!("its answer was cut off: {reason}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::{Request, Response};
    use http_body_util::Full;
    use hyper::body::{Bytes, Incoming};
    use hyper::service::service_fn;
    use hyper_util::rt::TokioIo;
    use ou_http_kit::testing::CalledServer;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Where the next requests are answered so in turn, each after its connection's first bytes:
    /// nothing is a connection that breaks. What they posted comes back when all were made.
    async fn answering(
        answers: &'static [&'static str],
    ) -> std::io::Result<(
        String,
        tokio::task::JoinHandle<std::io::Result<Vec<String>>>,
    )> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/report", listener.local_addr()?);
        let asked = tokio::spawn(async move {
            let mut asked = Vec::new();
            for answer in answers {
                let (mut stream, _) = listener.accept().await?;
                let mut request = Vec::new();
                while !request.ends_with(b"}") {
                    if stream.read_buf(&mut request).await? == 0 {
                        break;
                    }
                }
                let request = String::from_utf8_lossy(&request).into_owned();
                let (_, body) = request.split_once("\r\n\r\n").unwrap_or_default();
                asked.push(body.to_owned());
                if !answer.is_empty() {
                    let answer = format!(
                        "HTTP/1.1 {answer}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                    );
                    stream.write_all(answer.as_bytes()).await?;
                }
            }
            Ok(asked)
        });
        Ok((url, asked))
    }

    fn report_to(url: String) -> Report {
        Report {
            url,
            raw_body: r#"{"digit":"1"}"#.to_owned(),
            secret: Some("top-secret".to_owned()),
        }
    }

    /// A firewall in front of OneUptime, and its access log, know the gateway by this name.
    #[tokio::test]
    async fn every_request_to_oneuptime_names_the_gateway_and_its_version() -> TestResult {
        let oneuptime = CalledServer::answering("{}").await?;
        let report = report_to(format!("{}/report", oneuptime.url()));
        assert!(report.is_settled().await);
        let version = EnvSource::from_process_env()?.app_version();
        let name = format!("OneUptime-SipVoiceGateway/{version}");
        assert_eq!(oneuptime.callers(), [format!("POST /report {name}")]);
        Ok(())
    }

    #[tokio::test]
    async fn a_pressed_key_is_sent_again_until_oneuptime_takes_it() -> TestResult {
        const SOON: [Duration; 5] = [Duration::from_millis(5); 5];
        let (url, asked) = answering(&["", "503 Service Unavailable", "200 OK"]).await?;
        let report = report_to(url);
        assert!(!report.is_settled().await);
        assert!(report.send_again_after(SOON).await);
        assert_eq!(asked.await??, [r#"{"digit":"1"}"#; 3]);

        // Nobody listens there now.
        assert!(!report.is_settled().await);
        assert!(!report.send_again_after(SOON).await);

        assert!(SENT_AGAIN_AFTER.iter().sum::<u64>() >= 60);
        Ok(())
    }

    #[tokio::test]
    async fn a_report_that_is_refused_is_not_sent_again() -> TestResult {
        for refused in [&["403 Forbidden"], &["404 Not Found"], &["302 Found"]] {
            let (url, asked) = answering(refused).await?;
            assert!(report_to(url).is_settled().await, "{refused:?}");
            assert_eq!(asked.await??.len(), 1, "{refused:?}");
        }
        Ok(())
    }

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
                .is_err()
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
        .await?;
        assert_eq!(
            read_bounded_response_text(ok_resp, 64).await.as_deref(),
            Ok("small-ok")
        );

        let large_resp =
            post_signed(&format!("http://{addr}/large"), "{}".to_owned(), None).await?;
        assert!(
            read_bounded_response_text(large_resp, 64).await.is_err(),
            "a response over max_bytes is not read"
        );

        server.abort();
        Ok(())
    }
}
