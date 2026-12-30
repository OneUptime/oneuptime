//! In-container operational helpers that run inside the distroless Rust `app`
//! container (which ships neither Node.js nor a shell).
//!
//! - `oneuptime in-container doctor` (replaces `DoctorInAppContainer.js`):
//!   POSTs to `http://127.0.0.1:${PORT}/api/admin/health/doctor` with the
//!   container's cluster key and prints one `oneuptime-doctor-answer:{...}` line.
//! - `oneuptime in-container support-bundle` (replaces
//!   `SupportBundleInAppContainer.js`): POSTs to
//!   `http://127.0.0.1:${PORT}/api/admin/health/support-bundle` and prints one
//!   `oneuptime-doctor-answer:{...}` line.
//! - `oneuptime in-container date` (replaces `date -u`): this container's
//!   clock, in UTC, to compare with a datastore's and your own.
//! - `oneuptime in-container fetch <url>` (replaces `node -e "fetch(...)"`):
//!   whether OneUptime's own server reaches an address, and if not, why.

use std::error::Error as _;
use std::fmt;
use std::io::Write;
use std::time::Duration;

use chrono::{DateTime, Utc};
use clap::{Args, Subcommand};
use ou_http_kit::cluster_key::{encode_cluster_key_header_value, CLUSTER_KEY_HEADER};
use serde_json::{json, Map, Value};

use crate::http::{ask, own_name, Request};
use crate::in_container_diagnose::{
    run_address_check, run_diagnose_bundle, run_external_address, run_otlp_grpc,
    run_server_findings, OtlpGrpcArgs,
};

/// Prefix of the JSON answer line expected by `DoctorInContainers.js` and `SupportBundle.js`.
pub const APP_ANSWER_MARK: &str = "oneuptime-doctor-answer:";

/// Path for the in-container doctor request.
pub const DOCTOR_PATH: &str = "/api/admin/health/doctor";

/// Path for the in-container support bundle request.
pub const SUPPORT_BUNDLE_PATH: &str = "/api/admin/health/support-bundle";

/// Timeout for the in-container doctor request (matching `DoctorInAppContainer.js`).
pub const DOCTOR_TIMEOUT: Duration = Duration::from_secs(20);

/// Timeout for the in-container support bundle request (matching `SupportBundleInAppContainer.js`).
pub const SUPPORT_BUNDLE_TIMEOUT: Duration = Duration::from_secs(120);

/// Maximum response body length for in-container doctor (4 MiB).
pub const DOCTOR_MAX_BODY_BYTES: usize = 4 * 1024 * 1024;

/// Maximum response body length for in-container support bundle (24 MiB).
pub const SUPPORT_BUNDLE_MAX_BODY_BYTES: usize = 24 * 1024 * 1024;

/// How long `oneuptime in-container fetch` waits for an answer.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// The most redirects `oneuptime in-container fetch` follows, as Node's `fetch` does.
pub const FETCH_MAX_REDIRECTS: usize = 20;

/// Environment lookup callback for tests.
pub type EnvLookup<'a> = &'a dyn Fn(&str) -> Option<String>;

/// Options for `oneuptime in-container`.
#[derive(Debug, Clone, Args)]
pub struct InContainerArgs {
    /// Which in-container check to run.
    #[command(subcommand)]
    pub action: InContainerCommand,
}

/// Subcommands of `oneuptime in-container`.
#[derive(Debug, Clone, Subcommand)]
pub enum InContainerCommand {
    /// Ask the local app server for its doctor health check (`DoctorInAppContainer.js`).
    Doctor,
    /// Ask the local app server for its support bundle (`SupportBundleInAppContainer.js`).
    SupportBundle,
    /// Print `diagnose.sh`'s `SERVER_FINDINGS_SCRIPT` line protocol (`oneuptime in-container server-findings`).
    ServerFindings {
        /// `"1"` if the chart's ConfigMap findings were already printed by `diagnose.sh`.
        #[arg(default_value = "0")]
        chart_findings_said: String,
        /// Kubernetes namespace.
        #[arg(default_value = "oneuptime")]
        namespace: String,
        /// Helm release name.
        #[arg(default_value = "oneuptime")]
        release: String,
    },
    /// Check OTLP over gRPC (h2c) from inside the app pod (`OTLP_GRPC_CHECK_SCRIPT`).
    OtlpGrpc {
        /// `"cluster"` or `"from-here"`.
        #[arg(default_value = "cluster")]
        mode: String,
        /// Target service/host address.
        address: String,
        /// Target port.
        port: u16,
        /// Helm release name.
        #[arg(default_value = "oneuptime")]
        release: String,
        /// Kubernetes namespace.
        #[arg(default_value = "oneuptime")]
        namespace: String,
        /// `kubectl` words to quote in fix instructions.
        #[arg(default_value = "kubectl")]
        kubectl: String,
        /// `"true"` when the gateway expects PROXY protocol v1.
        #[arg(default_value = "false")]
        proxy_protocol: String,
        /// `"true"` when `NGINX_HTTP2=off` on the gateway.
        #[arg(default_value = "false")]
        http2_off: String,
    },
    /// Check DNS, TLS certificate, and reachability of `HOST` (`EXTERNAL_ADDRESS_SCRIPT`).
    ExternalAddress {
        /// Optional readiness proof token from `server-findings`.
        proof: Option<String>,
    },
    /// Run OneUptime's proxy/address check (`ADDRESS_CHECK_SCRIPT`).
    AddressCheck,
    /// Fetch support bundle and doctor JSON for `diagnose.sh --bundle` (`SUPPORT_BUNDLE_SCRIPT`).
    DiagnoseBundle,
    /// Print this container's clock in UTC, as `date -u` does (the image has no `date`).
    Date,
    /// Ask an address from this container and print the HTTP status it answers, or why
    /// there is none (the image has no Node.js or curl). Exits 1 when nothing answered.
    Fetch {
        /// The address to ask, such as a custom channel's URL.
        url: String,
    },
}

/// Outcome of reading the container's cluster key from `ONEUPTIME_SECRET_FILE` or `ONEUPTIME_SECRET`.
#[derive(Clone, PartialEq, Eq)]
pub struct ContainerClusterKey {
    /// The file path configured by `ONEUPTIME_SECRET_FILE`, if non-empty.
    pub key_file: Option<String>,
    /// Read error code/message when reading `key_file` failed.
    pub key_file_error: Option<String>,
    /// The URI-encoded `clusterkey` header value, or `None` if unset/shipped/unreadable.
    pub encoded_header: Option<String>,
}

impl fmt::Debug for ContainerClusterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ContainerClusterKey")
            .field("key_file", &self.key_file)
            .field("key_file_error", &self.key_file_error)
            .field(
                "encoded_header",
                &self.encoded_header.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

/// Maps an I/O error to a Node-style POSIX error code where possible.
pub fn io_error_code(error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::NotFound => "ENOENT".to_string(),
        std::io::ErrorKind::PermissionDenied => "EACCES".to_string(),
        std::io::ErrorKind::IsADirectory => "EISDIR".to_string(),
        std::io::ErrorKind::NotADirectory => "ENOTDIR".to_string(),
        _ => error.to_string(),
    }
}

/// Reads the container's cluster key from `ONEUPTIME_SECRET_FILE` (if set and
/// non-blank) or `ONEUPTIME_SECRET`, rejecting shipped/empty values without
/// ever returning the raw secret on error.
pub fn read_container_cluster_key(env: EnvLookup<'_>) -> ContainerClusterKey {
    let key_file_raw = env("ONEUPTIME_SECRET_FILE")
        .unwrap_or_default()
        .trim()
        .to_string();
    let key_file = (!key_file_raw.is_empty()).then_some(key_file_raw);
    let (secret, key_file_error) = match &key_file {
        Some(path) => match std::fs::read_to_string(path) {
            Ok(content) => (content.trim().to_string(), None),
            Err(error) => (String::new(), Some(io_error_code(&error))),
        },
        None => (env("ONEUPTIME_SECRET").unwrap_or_default(), None),
    };
    let encoded_header = encode_cluster_key_header_value(&secret).ok();
    ContainerClusterKey {
        key_file,
        key_file_error,
        encoded_header,
    }
}

/// Reads the local HTTP port (`PORT`, defaulting to `"3002"`).
pub fn app_port(env: EnvLookup<'_>) -> String {
    env("PORT")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "3002".to_string())
}

/// Queries `path` on `127.0.0.1:<PORT>` with the container's cluster key and
/// writes the single `oneuptime-doctor-answer:<JSON>\n` line to `out`.
pub async fn run_marked_app_request(
    path: &str,
    timeout: Duration,
    max_body_bytes: usize,
    env: EnvLookup<'_>,
    out: &mut dyn Write,
) -> i32 {
    let key = read_container_cluster_key(env);
    let mut obj = Map::new();
    if let Some(ref file) = key.key_file {
        obj.insert("keyFile".to_string(), Value::String(file.clone()));
    }

    let Some(encoded) = key.encoded_header else {
        obj.insert("skipped".to_string(), Value::Bool(true));
        if let Some(err) = key.key_file_error {
            obj.insert("keyFileError".to_string(), Value::String(err));
        }
        let _ = writeln!(out, "{APP_ANSWER_MARK}{}", Value::Object(obj));
        return 0;
    };

    let port = app_port(env);
    let request = Request {
        method: reqwest::Method::POST,
        url: format!("http://127.0.0.1:{port}{path}"),
        host: format!("127.0.0.1:{port}"),
        headers: vec![(CLUSTER_KEY_HEADER.to_string(), encoded)],
        body: None,
        limit: max_body_bytes,
        timeout,
        ca: None,
    };

    match ask(&request).await {
        Ok(answer) => {
            obj.insert("status".to_string(), json!(answer.status));
            obj.insert("body".to_string(), Value::String(answer.body));
        }
        Err(code) => {
            obj.insert("error".to_string(), Value::String(code));
        }
    }

    let _ = writeln!(out, "{APP_ANSWER_MARK}{}", Value::Object(obj));
    0
}

/// Runs `oneuptime in-container <action>` with caller-supplied environment and output.
pub async fn run(args: &InContainerArgs, env: EnvLookup<'_>, out: &mut dyn Write) -> i32 {
    match &args.action {
        InContainerCommand::Doctor => {
            run_marked_app_request(DOCTOR_PATH, DOCTOR_TIMEOUT, DOCTOR_MAX_BODY_BYTES, env, out)
                .await
        }
        InContainerCommand::SupportBundle => {
            run_marked_app_request(
                SUPPORT_BUNDLE_PATH,
                SUPPORT_BUNDLE_TIMEOUT,
                SUPPORT_BUNDLE_MAX_BODY_BYTES,
                env,
                out,
            )
            .await
        }
        InContainerCommand::ServerFindings {
            chart_findings_said,
            namespace,
            release,
        } => {
            let said =
                chart_findings_said == "1" || chart_findings_said.eq_ignore_ascii_case("true");
            run_server_findings(said, namespace, release, env, out).await
        }
        InContainerCommand::OtlpGrpc {
            mode,
            address,
            port,
            release,
            namespace,
            kubectl,
            proxy_protocol,
            http2_off,
        } => {
            let otlp_args = OtlpGrpcArgs {
                mode: mode.clone(),
                address: address.clone(),
                port: *port,
                release: release.clone(),
                namespace: namespace.clone(),
                kubectl: kubectl.clone(),
                proxy_protocol: proxy_protocol == "true",
                http2_off: http2_off == "true",
            };
            run_otlp_grpc(&otlp_args, out).await
        }
        InContainerCommand::ExternalAddress { proof } => {
            run_external_address(proof.as_deref(), env, out).await
        }
        InContainerCommand::AddressCheck => run_address_check(env, out).await,
        InContainerCommand::DiagnoseBundle => run_diagnose_bundle(env, out).await,
        InContainerCommand::Date => {
            let _ = writeln!(out, "{}", date_line(Utc::now()));
            0
        }
        InContainerCommand::Fetch { url } => run_fetch(url, FETCH_TIMEOUT, out).await,
    }
}

/// `at` as `date -u` prints it: `Wed Dec 16 10:31:00 UTC 2026`.
pub fn date_line(at: DateTime<Utc>) -> String {
    at.format("%a %b %e %H:%M:%S UTC %Y").to_string()
}

/// Asks `url` with GET, as Node's `fetch` asks it (following redirects), and
/// prints the HTTP status it answers: any status, even an error status, means
/// this server reaches it. Without one, prints why, and exits 1.
pub async fn run_fetch(url: &str, timeout: Duration, out: &mut dyn Write) -> i32 {
    let client = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
        .user_agent(own_name())
        .redirect(reqwest::redirect::Policy::limited(FETCH_MAX_REDIRECTS))
        .timeout(timeout)
        .build();
    let answered = match client {
        Ok(client) => client.get(url.trim()).send().await,
        Err(error) => Err(error),
    };
    match answered {
        Ok(response) => {
            let _ = writeln!(out, "{}", response.status().as_u16());
            0
        }
        Err(error) => {
            let _ = writeln!(out, "{}", fetch_error_words(&error));
            1
        }
    }
}

/// Why a fetch got no answer, with every cause, as Node prints `error.cause`:
/// `error sending request ...: client error (Connect): dns error: ...`.
fn fetch_error_words(error: &reqwest::Error) -> String {
    let mut words = error.to_string();
    let mut cause = error.source();
    while let Some(next) = cause {
        let said = next.to_string();
        if !words.contains(&said) {
            words.push_str(": ");
            words.push_str(&said);
        }
        cause = next.source();
    }
    words
}

/// Entrypoint for `oneuptime in-container`.
pub async fn main(args: &InContainerArgs) -> i32 {
    let env = |key: &str| std::env::var(key).ok();
    run(args, &env, &mut std::io::stdout()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::post;
    use axum::Router;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    fn env_map(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key: &str| map.get(key).cloned()
    }

    fn parse_marked(output: &str) -> Result<Value, String> {
        let line = output
            .lines()
            .find_map(|l| l.strip_prefix(APP_ANSWER_MARK))
            .ok_or_else(|| format!("missing mark in output: {output:?}"))?;
        serde_json::from_str(line).map_err(|e| e.to_string())
    }

    type RequestLog = Arc<Mutex<Vec<(String, String)>>>;

    #[tokio::test]
    async fn doctor_and_support_bundle_post_cluster_key_and_print_marked_json(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let seen: RequestLog = Arc::new(Mutex::new(Vec::new()));
        let seen_doctor = Arc::clone(&seen);
        let seen_bundle = Arc::clone(&seen);
        let app = Router::new()
            .route(
                DOCTOR_PATH,
                post(
                    |State(log): State<RequestLog>, headers: HeaderMap| async move {
                        let key = headers
                            .get(CLUSTER_KEY_HEADER)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_string();
                        if let Ok(mut guard) = log.lock() {
                            guard.push((DOCTOR_PATH.to_string(), key));
                        }
                        (StatusCode::OK, r#"{"findings":[]}"#)
                    },
                )
                .with_state(seen_doctor),
            )
            .route(
                SUPPORT_BUNDLE_PATH,
                post(
                    |State(log): State<RequestLog>, headers: HeaderMap| async move {
                        let key = headers
                            .get(CLUSTER_KEY_HEADER)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_string();
                        if let Ok(mut guard) = log.lock() {
                            guard.push((SUPPORT_BUNDLE_PATH.to_string(), key));
                        }
                        (StatusCode::OK, r#"{"doctor":{"findings":[]}}"#)
                    },
                )
                .with_state(seen_bundle),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port().to_string();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let secret = "a+b/c=d@e&f-secret-0123456789";
        let env = env_map(&[("PORT", &port), ("ONEUPTIME_SECRET", secret)]);
        let mut out = Vec::new();
        let code = run(
            &InContainerArgs {
                action: InContainerCommand::Doctor,
            },
            &env,
            &mut out,
        )
        .await;
        assert_eq!(code, 0);
        let text = String::from_utf8(out)?;
        assert!(!text.contains(secret));
        let parsed = parse_marked(&text)?;
        assert_eq!(parsed["status"], 200);
        assert_eq!(parsed["body"], r#"{"findings":[]}"#);

        // Support bundle via ONEUPTIME_SECRET_FILE
        let dir = tempfile::tempdir()?;
        let secret_file = dir.path().join("oneuptime-secret");
        std::fs::write(&secret_file, format!("{secret}\n"))?;
        let file_str = secret_file.to_string_lossy().into_owned();
        let env_file = env_map(&[
            ("PORT", &port),
            ("ONEUPTIME_SECRET", "ignored-when-file-is-set"),
            ("ONEUPTIME_SECRET_FILE", &file_str),
        ]);
        let mut out2 = Vec::new();
        let code2 = run(
            &InContainerArgs {
                action: InContainerCommand::SupportBundle,
            },
            &env_file,
            &mut out2,
        )
        .await;
        assert_eq!(code2, 0);
        let text2 = String::from_utf8(out2)?;
        assert!(!text2.contains(secret));
        let parsed2 = parse_marked(&text2)?;
        assert_eq!(parsed2["status"], 200);
        assert_eq!(parsed2["keyFile"], file_str);
        assert_eq!(parsed2["body"], r#"{"doctor":{"findings":[]}}"#);

        let recorded = seen.lock().map_err(|e| e.to_string())?.clone();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0].0, DOCTOR_PATH);
        assert_eq!(recorded[1].0, SUPPORT_BUNDLE_PATH);
        assert_eq!(
            recorded[0].1,
            encode_cluster_key_header_value(secret).map_err(|e| e.to_string())?
        );
        assert_eq!(recorded[0].1, recorded[1].1);

        server.abort();
        Ok(())
    }

    #[test]
    fn date_is_printed_as_date_u_prints_it() -> Result<(), Box<dyn std::error::Error>> {
        let at = DateTime::parse_from_rfc3339("2026-12-06T09:05:07Z")?.with_timezone(&Utc);
        assert_eq!(date_line(at), "Sun Dec  6 09:05:07 UTC 2026");
        let at = DateTime::parse_from_rfc3339("2026-12-16T10:31:00Z")?.with_timezone(&Utc);
        assert_eq!(date_line(at), "Wed Dec 16 10:31:00 UTC 2026");
        Ok(())
    }

    #[tokio::test]
    async fn date_prints_this_containers_clock() -> Result<(), Box<dyn std::error::Error>> {
        let before = Utc::now();
        let mut out = Vec::new();
        let code = run(
            &InContainerArgs {
                action: InContainerCommand::Date,
            },
            &env_map(&[]),
            &mut out,
        )
        .await;
        assert_eq!(code, 0);
        let printed = String::from_utf8(out)?;
        let line = printed.trim_end();
        assert!(line.ends_with(&before.format("%Y").to_string()), "{line}");
        assert!(line.contains(" UTC "), "{line}");
        Ok(())
    }

    #[tokio::test]
    async fn fetch_prints_any_status_and_follows_redirects(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new()
            .route(
                "/moved",
                axum::routing::get(|| async {
                    (
                        StatusCode::FOUND,
                        [(axum::http::header::LOCATION, "/refused")],
                    )
                }),
            )
            .route(
                "/refused",
                axum::routing::get(|| async { (StatusCode::FORBIDDEN, "no") }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let server = tokio::spawn(async move { axum::serve(listener, app).await });

        // An error status is an answer: the server reaches it.
        let mut out = Vec::new();
        let code = run(
            &InContainerArgs {
                action: InContainerCommand::Fetch {
                    url: format!("http://{address}/moved"),
                },
            },
            &env_map(&[]),
            &mut out,
        )
        .await;
        assert_eq!(code, 0);
        assert_eq!(String::from_utf8(out)?, "403\n");
        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn fetch_says_why_nothing_answered() -> Result<(), Box<dyn std::error::Error>> {
        // A port nothing listens on: the connection is refused.
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        drop(listener);
        let mut out = Vec::new();
        let code = run_fetch(
            &format!("http://{address}/"),
            Duration::from_secs(5),
            &mut out,
        )
        .await;
        assert_eq!(code, 1);
        let said = String::from_utf8(out)?;
        assert!(said.contains("error sending request"), "{said}");
        assert!(said.to_lowercase().contains("connect"), "{said}");

        // Not an address at all.
        let mut out = Vec::new();
        assert_eq!(
            run_fetch("not a url", Duration::from_secs(5), &mut out).await,
            1
        );
        assert!(!String::from_utf8(out)?.trim().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn skips_shipped_secret_and_reports_missing_key_file_without_connecting(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let env_shipped = env_map(&[
            ("PORT", "1"),
            ("ONEUPTIME_SECRET", "please-change-this-key"),
        ]);
        let mut out = Vec::new();
        let code = run(
            &InContainerArgs {
                action: InContainerCommand::Doctor,
            },
            &env_shipped,
            &mut out,
        )
        .await;
        assert_eq!(code, 0);
        let parsed = parse_marked(&String::from_utf8(out)?)?;
        assert_eq!(parsed, json!({ "skipped": true }));

        let dir = tempfile::tempdir()?;
        let missing = dir.path().join("missing-secret");
        let missing_str = missing.to_string_lossy().into_owned();
        let env_missing = env_map(&[
            ("PORT", "1"),
            ("ONEUPTIME_SECRET", "real-secret-ignored"),
            ("ONEUPTIME_SECRET_FILE", &missing_str),
        ]);
        let mut out2 = Vec::new();
        let code2 = run(
            &InContainerArgs {
                action: InContainerCommand::SupportBundle,
            },
            &env_missing,
            &mut out2,
        )
        .await;
        assert_eq!(code2, 0);
        let parsed2 = parse_marked(&String::from_utf8(out2)?)?;
        assert_eq!(
            parsed2,
            json!({ "keyFile": missing_str, "skipped": true, "keyFileError": "ENOENT" })
        );
        Ok(())
    }
}
