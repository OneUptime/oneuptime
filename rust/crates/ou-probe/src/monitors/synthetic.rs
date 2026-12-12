//! Synthetic monitor client (`BrowserRunnerClient`) dispatching browser script jobs
//! over HTTP (`http://...`) or Unix domain socket (`unix:///path/to.sock`) to the
//! isolated `oneuptime-browser-runner` Playwright sidecar with strict timeouts,
//! concurrency limits, TOTP redaction, screenshot byte caps, and complete fault isolation.

use crate::monitors::totp::{TotpCodeIssuer, TotpSecretSpec};
use crate::wire::{BrowserType, CapturedMetric, ScreenSizeType, SyntheticMonitorResponse};
use bytes::Bytes;
use http::{header, HeaderValue, Method, Request, Uri};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::UnixStream;
use tokio::sync::Semaphore;

/// Maximum combined base64 screenshot bytes accepted per synthetic run (`10 MiB`).
pub const MAX_SYNTHETIC_SCREENSHOT_BYTES: usize = 10 * 1024 * 1024;

/// Transport endpoint for reaching the `oneuptime-browser-runner` sidecar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserRunnerEndpoint {
    /// TCP HTTP endpoint (e.g. `http://127.0.0.1:4100`).
    Http(String),
    /// Local Unix domain socket path (e.g. `/tmp/oneuptime-browser-runner.sock`).
    UnixSocket(PathBuf),
}

impl BrowserRunnerEndpoint {
    /// Parses `PROBE_BROWSER_RUNNER_URL` (`http://...`, `https://...`, or `unix:///path/to.sock`).
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if let Some(path) = trimmed.strip_prefix("unix://") {
            if path.is_empty() {
                return Err("unix:// browser runner path is empty".to_string());
            }
            return Ok(Self::UnixSocket(PathBuf::from(path)));
        }
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            return Ok(Self::Http(trimmed.trim_end_matches('/').to_string()));
        }
        Err(format!(
            "unsupported browser runner URL '{trimmed}' (expected http://, https://, or unix://)"
        ))
    }
}

/// Request payload dispatched to `POST /run` on `oneuptime-browser-runner`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserRunnerJobRequest {
    /// Playwright script body to execute.
    pub script: String,
    /// Browser engine (`Chromium` or `Firefox`).
    pub browser_type: BrowserType,
    /// Viewport preset (`Desktop`, `Tablet`, `Mobile`).
    pub screen_size_type: ScreenSizeType,
    /// Viewport width in pixels.
    pub viewport_width: u32,
    /// Viewport height in pixels.
    pub viewport_height: u32,
    /// Hard script timeout in milliseconds.
    pub timeout_ms: u64,
    /// Whether the sidecar's SSRF guard may allow RFC 1918 private IPs.
    pub allow_private_networks: bool,
}

/// JSON response payload returned by `oneuptime-browser-runner` `POST /run`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserRunnerJobResponse {
    /// Optional return value from the script.
    #[serde(default)]
    pub result: Option<Value>,
    /// Script or browser runtime error, if any.
    #[serde(default)]
    pub script_error: Option<String>,
    /// Captured `console.log` lines.
    #[serde(default)]
    pub log_messages: Vec<String>,
    /// Captured metrics.
    #[serde(default)]
    pub captured_metrics: Vec<CapturedMetric>,
    /// Base64 screenshots keyed by screenshot name.
    #[serde(default)]
    pub screenshots: Option<BTreeMap<String, String>>,
    /// Sidecar-measured execution duration in ms.
    #[serde(rename = "executionTimeInMS", default)]
    pub execution_time_in_ms: f64,
}

/// Fault-isolated client for dispatching `SyntheticMonitor` checks to `oneuptime-browser-runner`.
#[derive(Debug, Clone)]
pub struct BrowserRunnerClient {
    endpoint: Option<BrowserRunnerEndpoint>,
    http: Client,
    concurrency_sem: Arc<Semaphore>,
    allow_private_networks: bool,
}

impl BrowserRunnerClient {
    /// Creates a new `BrowserRunnerClient`. Passing `endpoint: None` disables browser runs
    /// and returns clean `SyntheticMonitorResponse` errors without crashing the probe.
    pub fn new(
        endpoint: Option<BrowserRunnerEndpoint>,
        max_concurrency: usize,
        allow_private_networks: bool,
    ) -> Self {
        let http = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_default();
        Self {
            endpoint,
            http,
            concurrency_sem: Arc::new(Semaphore::new(max_concurrency.max(1))),
            allow_private_networks,
        }
    }

    /// Returns `true` if a sidecar endpoint is configured.
    pub fn is_configured(&self) -> bool {
        self.endpoint.is_some()
    }

    /// Executes `script` across every `(browser, screen_size)` combination with full
    /// fault isolation: sidecar crashes, OOMs, disconnects, or timeouts produce clean
    /// `SyntheticMonitorResponse` error entries and NEVER stall or crash the probe.
    pub async fn run_synthetic_monitor(
        &self,
        script: &str,
        browsers: &[BrowserType],
        screen_sizes: &[ScreenSizeType],
        timeout: Duration,
        totp_secrets: &BTreeMap<String, TotpSecretSpec>,
    ) -> Vec<SyntheticMonitorResponse> {
        let effective_browsers: &[BrowserType] = if browsers.is_empty() {
            &[BrowserType::Chromium]
        } else {
            browsers
        };
        let effective_screens: &[ScreenSizeType] = if screen_sizes.is_empty() {
            &[ScreenSizeType::Desktop]
        } else {
            screen_sizes
        };

        let mut results = Vec::with_capacity(effective_browsers.len() * effective_screens.len());
        for &browser in effective_browsers {
            for &screen in effective_screens {
                let res = self
                    .run_single(script, browser, screen, timeout, totp_secrets)
                    .await;
                results.push(res);
            }
        }
        results
    }

    async fn run_single(
        &self,
        script: &str,
        browser_type: BrowserType,
        screen_size_type: ScreenSizeType,
        timeout: Duration,
        totp_secrets: &BTreeMap<String, TotpSecretSpec>,
    ) -> SyntheticMonitorResponse {
        let start = Instant::now();
        let Some(ref endpoint) = self.endpoint else {
            return error_synthetic_response(
                browser_type,
                screen_size_type,
                "Synthetic browser runner sidecar is not configured (set PROBE_BROWSER_RUNNER_URL)"
                    .to_string(),
                0.0,
            );
        };

        let mut totp = TotpCodeIssuer::new(totp_secrets.clone());
        let filled_script = match totp.fill_now(script) {
            Ok(s) => s,
            Err(e) => {
                return error_synthetic_response(
                    browser_type,
                    screen_size_type,
                    totp.redact_str(&e.to_string()),
                    start.elapsed().as_secs_f64() * 1000.0,
                );
            }
        };

        let Ok(_permit) = tokio::time::timeout(timeout, self.concurrency_sem.acquire()).await
        else {
            return error_synthetic_response(
                browser_type,
                screen_size_type,
                "Timed out waiting for synthetic monitor concurrency slot".to_string(),
                start.elapsed().as_secs_f64() * 1000.0,
            );
        };

        let (viewport_width, viewport_height) = screen_size_type.viewport();
        let req_body = BrowserRunnerJobRequest {
            script: filled_script,
            browser_type,
            screen_size_type,
            viewport_width,
            viewport_height,
            timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(60_000),
            allow_private_networks: self.allow_private_networks,
        };

        let transport_timeout = timeout + Duration::from_secs(5);
        let dispatch_res = match endpoint {
            BrowserRunnerEndpoint::Http(base_url) => {
                self.dispatch_http(base_url, &req_body, transport_timeout)
                    .await
            }
            BrowserRunnerEndpoint::UnixSocket(sock_path) => {
                self.dispatch_unix_socket(sock_path, &req_body, transport_timeout)
                    .await
            }
        };

        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        match dispatch_res {
            Ok(runner_resp) => {
                let screenshots = runner_resp.screenshots.map(|mut map| {
                    let mut kept = BTreeMap::new();
                    let mut total = 0usize;
                    for (k, v) in std::mem::take(&mut map) {
                        if total.saturating_add(v.len()) <= MAX_SYNTHETIC_SCREENSHOT_BYTES {
                            total = total.saturating_add(v.len());
                            kept.insert(k, v);
                        }
                    }
                    kept
                });
                SyntheticMonitorResponse {
                    result: runner_resp.result.map(|v| totp.redact_value(&v)),
                    script_error: runner_resp.script_error.map(|e| totp.redact_str(&e)),
                    log_messages: runner_resp
                        .log_messages
                        .iter()
                        .map(|m| totp.redact_str(m))
                        .collect(),
                    captured_metrics: runner_resp.captured_metrics,
                    execution_time_in_ms: if runner_resp.execution_time_in_ms > 0.0 {
                        runner_resp.execution_time_in_ms
                    } else {
                        elapsed_ms
                    },
                    screenshots,
                    browser_type,
                    screen_size_type,
                    retry_attempts: None,
                    total_attempts: Some(1),
                }
            }
            Err(err_msg) => error_synthetic_response(
                browser_type,
                screen_size_type,
                totp.redact_str(&err_msg),
                elapsed_ms,
            ),
        }
    }

    async fn dispatch_http(
        &self,
        base_url: &str,
        job: &BrowserRunnerJobRequest,
        timeout: Duration,
    ) -> Result<BrowserRunnerJobResponse, String> {
        let url = format!("{base_url}/run");
        let resp = self
            .http
            .post(&url)
            .timeout(timeout)
            .json(job)
            .send()
            .await
            .map_err(|e| format!("browser runner HTTP request failed: {e}"))?;
        let status = resp.status();
        let body = resp
            .bytes()
            .await
            .map_err(|e| format!("browser runner read failed: {e}"))?;
        if !status.is_success() {
            return Err(format!(
                "browser runner returned HTTP {status}: {}",
                String::from_utf8_lossy(&body)
            ));
        }
        serde_json::from_slice(&body)
            .map_err(|e| format!("browser runner returned invalid JSON: {e}"))
    }

    async fn dispatch_unix_socket(
        &self,
        socket_path: &PathBuf,
        job: &BrowserRunnerJobRequest,
        timeout: Duration,
    ) -> Result<BrowserRunnerJobResponse, String> {
        // A plain struct of strings, numbers and enums always serializes.
        let payload = serde_json::to_vec(job).unwrap_or_default();
        let mut req = Request::new(Full::new(Bytes::from(payload)));
        *req.method_mut() = Method::POST;
        *req.uri_mut() = Uri::from_static("/run");
        req.headers_mut()
            .insert(header::HOST, HeaderValue::from_static("localhost"));
        req.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );

        let fut = async move {
            let stream = UnixStream::connect(socket_path)
                .await
                .map_err(|e| format!("browser runner unix socket connect failed: {e}"))?;
            let resp = async {
                let (mut sender, conn) = http1::handshake(TokioIo::new(stream)).await?;
                tokio::spawn(conn);
                sender.send_request(req).await
            }
            .await
            .map_err(|e| format!("browser runner unix request failed: {e}"))?;
            let status = resp.status();
            let bytes = resp
                .into_body()
                .collect()
                .await
                .map_err(|e| format!("browser runner unix body read failed: {e}"))?
                .to_bytes();

            if !status.is_success() {
                return Err(format!(
                    "browser runner unix returned HTTP {status}: {}",
                    String::from_utf8_lossy(&bytes)
                ));
            }
            serde_json::from_slice(&bytes)
                .map_err(|e| format!("browser runner unix invalid JSON: {e}"))
        };

        tokio::time::timeout(timeout, fut)
            .await
            .map_err(|_| "browser runner unix socket request timed out".to_string())?
    }
}

fn error_synthetic_response(
    browser_type: BrowserType,
    screen_size_type: ScreenSizeType,
    err: String,
    execution_time_in_ms: f64,
) -> SyntheticMonitorResponse {
    SyntheticMonitorResponse {
        result: None,
        script_error: Some(err),
        log_messages: Vec::new(),
        captured_metrics: Vec::new(),
        execution_time_in_ms,
        screenshots: None,
        browser_type,
        screen_size_type,
        retry_attempts: None,
        total_attempts: Some(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{joined, serve, serve_raw_http};
    use axum::{http::StatusCode, routing::post, Json, Router};
    use serde_json::json;
    use std::path::Path;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixListener;

    /// Answers one connection on a Unix socket at `path` with the raw bytes in
    /// `response`, then closes it.
    fn serve_raw_unix(path: &Path, response: &'static [u8]) -> std::io::Result<()> {
        tokio::spawn(answer_raw_unix_once(UnixListener::bind(path)?, response));
        Ok(())
    }

    async fn answer_raw_unix_once(
        listener: UnixListener,
        response: &'static [u8],
    ) -> std::io::Result<()> {
        let (mut stream, _) = listener.accept().await?;
        let mut request = [0u8; 8192];
        let _ = stream.read(&mut request).await?;
        stream.write_all(response).await?;
        Ok(())
    }

    fn job() -> BrowserRunnerJobRequest {
        BrowserRunnerJobRequest {
            script: "return 1;".to_string(),
            browser_type: BrowserType::Chromium,
            screen_size_type: ScreenSizeType::Desktop,
            viewport_width: 1440,
            viewport_height: 900,
            timeout_ms: 1_000,
            allow_private_networks: false,
        }
    }

    async fn run_once(client: &BrowserRunnerClient, script: &str) -> SyntheticMonitorResponse {
        let mut results = client
            .run_synthetic_monitor(script, &[], &[], Duration::from_secs(2), &BTreeMap::new())
            .await;
        results.remove(0)
    }

    #[tokio::test]
    async fn synthetic_client_dispatches_over_http_unix_and_isolates_faults(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Endpoint parsing
        assert!(matches!(
            BrowserRunnerEndpoint::parse("http://127.0.0.1:4100")?,
            BrowserRunnerEndpoint::Http(_)
        ));
        assert!(matches!(
            BrowserRunnerEndpoint::parse("unix:///tmp/runner.sock")?,
            BrowserRunnerEndpoint::UnixSocket(_)
        ));
        assert!(BrowserRunnerEndpoint::parse("unix://").is_err());
        assert!(BrowserRunnerEndpoint::parse("ftp://bad").is_err());

        // 1. Unconfigured client returns clean error without crashing
        let uncfg = BrowserRunnerClient::new(None, 2, false);
        assert!(!uncfg.is_configured());
        let uncfg_res = uncfg
            .run_synthetic_monitor(
                "return 1;",
                &[],
                &[],
                Duration::from_secs(1),
                &BTreeMap::new(),
            )
            .await;
        assert_eq!(uncfg_res.len(), 1);
        assert!(uncfg_res[0]
            .script_error
            .as_deref()
            .is_some_and(|e| e.contains("not configured")));

        // 2. HTTP mock sidecar success
        let app = Router::new().route(
            "/run",
            post(|Json(job): Json<BrowserRunnerJobRequest>| async move {
                if job.script.contains("CRASH_SIDECAR") {
                    return (StatusCode::INTERNAL_SERVER_ERROR, "OOM killed".to_string());
                }
                let body = json!({
                    "result": { "title": "OneUptime", "width": job.viewport_width },
                    "logMessages": ["visited page"],
                    "capturedMetrics": [{ "name": "lcp", "value": 320.0 }],
                    "screenshots": { "home": "iVBORw0KGgo=" },
                    "executionTimeInMS": 145.5
                });
                (StatusCode::OK, body.to_string())
            }),
        );
        let addr = serve(app).await?;

        let http_client = BrowserRunnerClient::new(
            Some(BrowserRunnerEndpoint::Http(format!("http://{addr}"))),
            2,
            false,
        );
        let ok = http_client
            .run_synthetic_monitor(
                "await page.goto('https://example.com');",
                &[BrowserType::Chromium],
                &[ScreenSizeType::Desktop, ScreenSizeType::Mobile],
                Duration::from_secs(3),
                &BTreeMap::new(),
            )
            .await;
        assert_eq!(ok.len(), 2);
        assert!(ok[0].script_error.is_none());
        assert_eq!(
            ok[0].result,
            Some(json!({ "title": "OneUptime", "width": 1440 }))
        );
        assert_eq!(
            ok[1].result,
            Some(json!({ "title": "OneUptime", "width": 375 }))
        );

        // Sidecar 500/OOM fault isolation
        let crashed = http_client
            .run_synthetic_monitor(
                "CRASH_SIDECAR",
                &[BrowserType::Chromium],
                &[ScreenSizeType::Desktop],
                Duration::from_secs(2),
                &BTreeMap::new(),
            )
            .await;
        assert!(crashed[0]
            .script_error
            .as_deref()
            .is_some_and(|e| e.contains("OOM killed")));

        // 3. Unix domain socket sidecar dispatch
        let dir = tempfile::tempdir()?;
        let sock_path = dir.path().join("browser-runner.sock");
        serve_raw_unix(
            &sock_path,
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 96\r\n\
              Connection: close\r\n\r\n{\"result\":{\"unix\":true},\"logMessages\":[\"unix ok\"],\
              \"capturedMetrics\":[],\"executionTimeInMS\":22.0}",
        )?;
        let unix_client =
            BrowserRunnerClient::new(Some(BrowserRunnerEndpoint::UnixSocket(sock_path)), 2, false);
        let ures = unix_client
            .run_synthetic_monitor(
                "return 1;",
                &[BrowserType::Firefox],
                &[ScreenSizeType::Tablet],
                Duration::from_secs(2),
                &BTreeMap::new(),
            )
            .await;
        assert!(ures[0].script_error.is_none());
        assert_eq!(ures[0].result, Some(json!({ "unix": true })));

        // 4. Error branches: bad TOTP secret, HTTP unreachable, HTTP bad JSON, zero executionTime fallback,
        //    Unix missing socket, Unix 500, Unix bad JSON, Unix timeout, concurrency slot timeout
        let mut bad_secrets = BTreeMap::new();
        bad_secrets.insert(
            "BAD".to_string(),
            TotpSecretSpec {
                secret: "!!!".to_string(),
                algorithm: crate::monitors::totp::TotpAlgorithm::Sha1,
                digits: 6,
                period: 30,
            },
        );
        let totp_err = http_client
            .run_synthetic_monitor(
                "const c = '{{monitorSecrets.BAD}}';",
                &[BrowserType::Chromium],
                &[ScreenSizeType::Desktop],
                Duration::from_secs(1),
                &bad_secrets,
            )
            .await;
        assert!(totp_err[0].script_error.is_some());

        let dead_http = BrowserRunnerClient::new(
            Some(BrowserRunnerEndpoint::Http(
                "http://127.0.0.1:1".to_string(),
            )),
            1,
            false,
        );
        let dead_res = dead_http
            .run_synthetic_monitor(
                "return 1;",
                &[],
                &[],
                Duration::from_millis(500),
                &BTreeMap::new(),
            )
            .await;
        assert!(dead_res[0].script_error.is_some());

        let bad_json_app = Router::new().route(
            "/run",
            post(|Json(job): Json<BrowserRunnerJobRequest>| async move {
                if job.script.contains("ZERO_MS") {
                    return (
                        StatusCode::OK,
                        r#"{"result":1,"logMessages":[],"capturedMetrics":[],"executionTimeInMS":0.0}"#
                            .to_string(),
                    );
                }
                (StatusCode::OK, "not-json".to_string())
            }),
        );
        let bj_addr = serve(bad_json_app).await?;
        let bj_client = BrowserRunnerClient::new(
            Some(BrowserRunnerEndpoint::Http(format!("http://{bj_addr}"))),
            1,
            false,
        );
        let bj_res = bj_client
            .run_synthetic_monitor("BAD", &[], &[], Duration::from_secs(1), &BTreeMap::new())
            .await;
        assert!(bj_res[0]
            .script_error
            .as_deref()
            .is_some_and(|e| e.contains("invalid JSON")));
        let zero_ms_res = bj_client
            .run_synthetic_monitor(
                "ZERO_MS",
                &[],
                &[],
                Duration::from_secs(1),
                &BTreeMap::new(),
            )
            .await;
        assert!(zero_ms_res[0].script_error.is_none());
        assert!(zero_ms_res[0].execution_time_in_ms >= 0.0);

        // Concurrency slot timeout: hold the single permit while running with 10ms timeout
        let held = bj_client.concurrency_sem.acquire().await?;
        let slot_to = bj_client
            .run_synthetic_monitor(
                "ZERO_MS",
                &[],
                &[],
                Duration::from_millis(10),
                &BTreeMap::new(),
            )
            .await;
        assert!(slot_to[0]
            .script_error
            .as_deref()
            .is_some_and(|e| e.contains("concurrency slot")));
        drop(held);

        // Unix missing socket + Unix HTTP 500 + Unix bad JSON
        let missing_unix = BrowserRunnerClient::new(
            Some(BrowserRunnerEndpoint::UnixSocket(
                dir.path().join("nope.sock"),
            )),
            1,
            false,
        );
        let mu_res = missing_unix
            .run_synthetic_monitor(
                "return 1;",
                &[],
                &[],
                Duration::from_millis(200),
                &BTreeMap::new(),
            )
            .await;
        assert!(mu_res[0].script_error.is_some());

        let err_sock = dir.path().join("err.sock");
        serve_raw_unix(
            &err_sock,
            b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 4\r\nConnection: close\r\n\r\nfail",
        )?;
        let err_uc =
            BrowserRunnerClient::new(Some(BrowserRunnerEndpoint::UnixSocket(err_sock)), 1, false);
        let u500 = err_uc
            .run_synthetic_monitor(
                "return 1;",
                &[],
                &[],
                Duration::from_secs(1),
                &BTreeMap::new(),
            )
            .await;
        assert!(u500[0]
            .script_error
            .as_deref()
            .is_some_and(|e| e.contains("500")));
        let bad_sock = dir.path().join("bad.sock");
        serve_raw_unix(
            &bad_sock,
            b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nbad",
        )?;
        let bad_uc =
            BrowserRunnerClient::new(Some(BrowserRunnerEndpoint::UnixSocket(bad_sock)), 1, false);
        let ubad = bad_uc
            .run_synthetic_monitor(
                "return 1;",
                &[],
                &[],
                Duration::from_secs(1),
                &BTreeMap::new(),
            )
            .await;
        assert!(ubad[0]
            .script_error
            .as_deref()
            .is_some_and(|e| e.contains("invalid JSON")));
        Ok(())
    }

    #[tokio::test]
    async fn runner_script_errors_are_redacted_and_screenshots_are_capped(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let big = "A".repeat(MAX_SYNTHETIC_SCREENSHOT_BYTES / 2 + 1);
        let app = Router::new().route(
            "/run",
            post(move || {
                let body = json!({
                    "scriptError": "assertion failed",
                    "screenshots": { "a-first": big.clone(), "b-second": big.clone(), "c-small": "x" },
                    "executionTimeInMS": 5.0
                });
                async move { body.to_string() }
            }),
        );
        let addr = serve(app).await?;
        let client = BrowserRunnerClient::new(
            Some(BrowserRunnerEndpoint::Http(format!("http://{addr}"))),
            1,
            false,
        );
        let res = run_once(&client, "return 1;").await;
        assert_eq!(res.script_error.as_deref(), Some("assertion failed"));
        let kept: Vec<String> = res.screenshots.unwrap_or_default().into_keys().collect();
        // The second large screenshot would exceed the cap; the small one still fits.
        assert_eq!(kept, vec!["a-first".to_string(), "c-small".to_string()]);
        Ok(())
    }

    #[tokio::test]
    async fn a_truncated_http_response_from_the_runner_is_an_error(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (addr, server) =
            serve_raw_http(b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\n{\"result\"").await?;
        let client = BrowserRunnerClient::new(
            Some(BrowserRunnerEndpoint::Http(format!("http://{addr}"))),
            1,
            false,
        );
        let res = run_once(&client, "return 1;").await;
        let err = res.script_error.unwrap_or_default();
        assert!(err.starts_with("browser runner read failed"), "{err}");
        drop(client);
        assert!(joined(server)
            .await??
            .starts_with(b"POST /run HTTP/1.1\r\n"));
        Ok(())
    }

    #[tokio::test]
    async fn unix_runner_that_hangs_up_or_truncates_is_an_error(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let hang_up = dir.path().join("hang-up.sock");
        serve_raw_unix(&hang_up, b"")?;
        let client =
            BrowserRunnerClient::new(Some(BrowserRunnerEndpoint::UnixSocket(hang_up)), 1, false);
        let err = run_once(&client, "return 1;")
            .await
            .script_error
            .unwrap_or_default();
        assert!(
            err.starts_with("browser runner unix request failed"),
            "{err}"
        );

        let truncated = dir.path().join("truncated.sock");
        serve_raw_unix(
            &truncated,
            b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\n{\"res",
        )?;
        let client =
            BrowserRunnerClient::new(Some(BrowserRunnerEndpoint::UnixSocket(truncated)), 1, false);
        let err = run_once(&client, "return 1;")
            .await
            .script_error
            .unwrap_or_default();
        assert!(
            err.starts_with("browser runner unix body read failed"),
            "{err}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn unix_runner_that_never_answers_times_out() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("silent.sock");
        // Bound but never accepted: the connection queues in the backlog unanswered.
        let _silent = UnixListener::bind(&path)?;
        let client = BrowserRunnerClient::new(None, 1, false);
        let err = client
            .dispatch_unix_socket(&path, &job(), Duration::from_millis(50))
            .await
            .err();
        assert_eq!(
            err.as_deref(),
            Some("browser runner unix socket request timed out")
        );
        Ok(())
    }
}
