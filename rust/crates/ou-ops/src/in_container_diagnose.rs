//! Distroless in-pod diagnostic helpers invoked by `HelmChart/Public/diagnose.sh`
//! (`oneuptime in-container server-findings | otlp-grpc | external-address | address-check | diagnose-bundle`).
//!
//! Each subcommand emits the exact pipe-delimited line protocol that `diagnose.sh`
//! expects, replacing inline `node -e` scripts on distroless Rust app pods.

use std::io::Write;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use chrono::{DateTime, Utc};
use http::{HeaderValue, Method, Request as HttpRequest};
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http2;
use hyper_util::rt::{TokioExecutor, TokioIo};
use ou_http_kit::cluster_key::CLUSTER_KEY_HEADER;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, DigitallySignedStruct, Error as RustlsError, RootCertStore, SignatureScheme,
};
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use x509_parser::extensions::GeneralName;
use x509_parser::prelude::{FromDer, X509Certificate};

use crate::console::listed;
use crate::doctor::finding::Level;
use crate::doctor::server::{
    products_findings_with_words, server_findings_with_words, unchecked_checks_of,
    unchecked_groups_of, ServerWords,
};
use crate::http::{ask, Asked, Request};
use crate::in_container::{
    app_port, read_container_cluster_key, EnvLookup, DOCTOR_MAX_BODY_BYTES, DOCTOR_PATH,
    DOCTOR_TIMEOUT, SUPPORT_BUNDLE_MAX_BODY_BYTES, SUPPORT_BUNDLE_PATH, SUPPORT_BUNDLE_TIMEOUT,
};
use crate::GUIDES_ORIGIN;

const ADDRESS_CHECK_PATH: &str = "/api/admin/health/address-check";
const ADDRESS_CHECK_TIMEOUT: Duration = Duration::from_secs(45);
const OTLP_TRACE_EXPORT_PATH: &str = "/opentelemetry.proto.collector.trace.v1.TraceService/Export";
const OTLP_ASK_TIMEOUT: Duration = Duration::from_secs(5);
const KUBERNETES_DOCS_REF: &str =
    "See \"Send OTLP over gRPC\" in the chart's docs/configuration.md.";

fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_space = true;
    for ch in text.chars() {
        if ch == '|' || ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn is_valid_address_proof(value: &str) -> bool {
    let Some((left, right)) = value.split_once('.') else {
        return false;
    };
    left.len() == 32
        && right.len() == 64
        && left
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && right
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn public_url_from_env(env: EnvLookup<'_>) -> Option<String> {
    let host = clean(&env("HOST").unwrap_or_default());
    if host.is_empty() {
        return None;
    }
    let host_only = host
        .split_once(':')
        .filter(|(h, _)| !h.starts_with('['))
        .map_or(host.as_str(), |(h, _)| h);
    if matches!(host_only, "localhost" | "127.0.0.1" | "[::1]") || host.starts_with("[::1]:") {
        return None;
    }
    let proto = if clean(&env("HTTP_PROTOCOL").unwrap_or_default()).eq_ignore_ascii_case("https") {
        "https"
    } else {
        "http"
    };
    Some(format!("{proto}://{host}"))
}

fn words_of_code(code: &str) -> String {
    match code {
        "ENOTFOUND" | "EAI_AGAIN" => "the name does not resolve".to_string(),
        "ECONNREFUSED" => "connection refused".to_string(),
        "ETIMEDOUT" => "no answer in time".to_string(),
        "ECONNRESET" => "the connection was closed".to_string(),
        "EHOSTUNREACH" => "the host cannot be reached".to_string(),
        "ENETUNREACH" => "the network cannot be reached".to_string(),
        "DEPTH_ZERO_SELF_SIGNED_CERT" => "it is self-signed".to_string(),
        "SELF_SIGNED_CERT_IN_CHAIN" => {
            "it is signed by a certificate authority of its own".to_string()
        }
        "UNABLE_TO_VERIFY_LEAF_SIGNATURE" | "UNABLE_TO_GET_ISSUER_CERT_LOCALLY" => {
            "its issuer is not one browsers know, or the chain is incomplete".to_string()
        }
        other => {
            let cleaned = clean(other);
            if cleaned.is_empty() {
                "no answer".to_string()
            } else {
                cleaned
            }
        }
    }
}

// ============================================================================
// 1. `oneuptime in-container server-findings`
// ============================================================================

/// Runs the in-pod server findings check (`SERVER_FINDINGS_SCRIPT` in `diagnose.sh`),
/// reusing `doctor/server.rs` with Kubernetes words.
pub async fn run_server_findings(
    chart_findings_said: bool,
    namespace: &str,
    release: &str,
    env: EnvLookup<'_>,
    out: &mut dyn Write,
) -> i32 {
    let words = ServerWords::kubernetes(namespace, release, "kubectl", "this script");
    let key = read_container_cluster_key(env);
    let public_url = public_url_from_env(env);

    let Some(encoded) = key.encoded_header else {
        let (msg, fix) = match (&key.key_file, &key.key_file_error) {
            (Some(file), Some(err)) => (
                format!(
                    "Could not ask OneUptime how it is: the app pod could not read the key file {file} (ONEUPTIME_SECRET_FILE: {err})."
                ),
                words.key_file_fix,
            ),
            (Some(file), None) => (
                format!(
                    "Could not ask OneUptime how it is: the key in {file}, which ONEUPTIME_SECRET_FILE names in the app pod, is empty or still a value OneUptime ships, and OneUptime refuses that value from every caller."
                ),
                words.key_file_fix,
            ),
            (None, _) => (words.key_placeholder, words.key_placeholder_fix),
        };
        let _ = writeln!(out, "SKIP|{}|{}", clean(&msg), clean(&fix));
        return 0;
    };

    let port = app_port(env);
    let request = Request {
        method: reqwest::Method::POST,
        url: format!("http://127.0.0.1:{port}{DOCTOR_PATH}"),
        host: format!("127.0.0.1:{port}"),
        headers: vec![(CLUSTER_KEY_HEADER.to_string(), encoded)],
        body: None,
        limit: DOCTOR_MAX_BODY_BYTES,
        timeout: DOCTOR_TIMEOUT,
        ca: None,
    };
    let asked = ask(&request).await;
    emit_server_findings_lines(
        &asked,
        key.key_file.as_deref(),
        chart_findings_said,
        public_url.as_deref(),
        &words,
        out,
    );
    0
}

/// Formats an [`Asked`] doctor response into `diagnose.sh`'s `report_server_findings` line protocol.
pub fn emit_server_findings_lines(
    asked: &Asked,
    key_file: Option<&str>,
    chart_findings_said: bool,
    public_url: Option<&str>,
    words: &ServerWords,
    out: &mut dyn Write,
) {
    let mut effective_words = words.clone();
    if let Some(file) = key_file.filter(|f| !f.is_empty()) {
        effective_words.key_refused = format!(
            "OneUptime did not accept the key in {file}, which ONEUPTIME_SECRET_FILE names in the app pod, so the doctor cannot ask it how it is: the file changed since OneUptime started, or its pods see different files."
        );
        effective_words.key_refused_fix = words.key_file_refused_fix.clone();
    }

    let findings = server_findings_with_words(Some(asked), public_url, &effective_words);
    let filtered: Vec<_> = findings
        .into_iter()
        .filter(|entry| {
            !(chart_findings_said
                && entry
                    .id
                    .as_deref()
                    .is_some_and(|id| id.starts_with("chart-configuration-")))
        })
        .collect();

    for entry in &filtered {
        if entry.from_server {
            let level = match entry.level {
                Level::Fix => "fix",
                Level::Warn => "warn",
                Level::Note | Level::Ok => "info",
            };
            let comp = clean(entry.component.as_deref().unwrap_or_default());
            let sentence = clean(entry.sentence.as_deref().unwrap_or(&entry.message));
            let fix = clean(entry.fix.as_deref().unwrap_or_default());
            let id = clean(entry.id.as_deref().unwrap_or_default());
            if let Some(guide) = entry.guide.as_deref().filter(|g| !g.is_empty()) {
                let _ = writeln!(out, "{level}|{comp}|{sentence}|{fix}|{id}|{}", clean(guide));
            } else {
                let _ = writeln!(out, "{level}|{comp}|{sentence}|{fix}|{id}");
            }
            for detail in &entry.details {
                let stripped = detail.strip_prefix("- ").unwrap_or(detail);
                let _ = writeln!(out, "DETAIL|{}", clean(stripped));
            }
        } else if matches!(entry.level, Level::Fix | Level::Warn) {
            let level = if entry.level == Level::Fix {
                "fix"
            } else {
                "warn"
            };
            let id = clean(entry.id.as_deref().unwrap_or_default());
            let comp = clean(entry.component.as_deref().unwrap_or_default());
            let msg = clean(&entry.message);
            let fix = clean(entry.fix.as_deref().unwrap_or_default());
            let _ = writeln!(out, "HOST|{level}|{id}|{comp}|{msg}|{fix}");
        }
    }

    let answer = match asked {
        Ok(ans) if ans.status == 200 => ans.json.as_ref().filter(|v| v.is_object()),
        _ => None,
    };
    let Some(answer) = answer else {
        return;
    };

    for (check, title, sentence) in unchecked_checks_of(answer) {
        let _ = writeln!(
            out,
            "UNCHECKED_CHECK|{}|{}|{}",
            clean(&check),
            clean(&title),
            clean(&sentence)
        );
    }
    for (titles, sentence) in unchecked_groups_of(answer) {
        let _ = writeln!(
            out,
            "UNCHECKED|{}|{}|{}",
            clean(&titles),
            clean(&sentence),
            clean(&words.unchecked_fix)
        );
    }
    if answer.get("unchecked").and_then(Value::as_array).is_some() {
        let unchecked_count: usize = filtered.iter().map(|e| e.unchecked_count).sum();
        let checked_count = answer
            .get("checked")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let _ = writeln!(out, "UNCHECKED_COUNT|{unchecked_count}|{checked_count}");
    }

    for entry in products_findings_with_words(answer.get("products"), public_url, &effective_words)
    {
        match entry.level {
            Level::Fix | Level::Warn => {
                let level = if entry.level == Level::Fix {
                    "fix"
                } else {
                    "warn"
                };
                let _ = writeln!(
                    out,
                    "{level}|Products|{}|{}|{}",
                    clean(&entry.message),
                    clean(entry.fix.as_deref().unwrap_or_default()),
                    clean(entry.id.as_deref().unwrap_or_default())
                );
            }
            Level::Note => {
                let _ = writeln!(out, "PRODUCT_NOTE|{}", clean(&entry.message));
            }
            Level::Ok => {}
        }
    }

    if let Some(checked) = answer.get("checked").and_then(Value::as_array) {
        let items: Vec<String> = checked
            .iter()
            .filter_map(Value::as_str)
            .map(clean)
            .collect();
        let _ = writeln!(out, "CHECKED|{}", items.join(","));
    }

    let version = answer
        .get("version")
        .and_then(|v| v.get("current"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let _ = writeln!(out, "VERSION|{}", clean(version));

    if let Some(proof) = answer
        .get("addressProof")
        .and_then(Value::as_str)
        .filter(|p| is_valid_address_proof(p))
    {
        let _ = writeln!(out, "PROOF|{proof}");
    }
}

// ============================================================================
// 2. `oneuptime in-container otlp-grpc`
// ============================================================================

/// Arguments for `oneuptime in-container otlp-grpc`.
#[derive(Debug, Clone)]
pub struct OtlpGrpcArgs {
    /// `"cluster"` or `"from-here"`.
    pub mode: String,
    /// Target host/IP.
    pub address: String,
    /// Target TCP port.
    pub port: u16,
    /// Helm release name.
    pub release: String,
    /// Kubernetes namespace.
    pub namespace: String,
    /// `kubectl` prefix words (e.g. `"kubectl"` or `"kubectl --context foo"`).
    pub kubectl: String,
    /// Whether the gateway expects PROXY protocol v1 (`PROXY UNKNOWN\r\n`).
    pub proxy_protocol: bool,
    /// Whether `NGINX_HTTP2=off` on the gateway Deployment.
    pub http2_off: bool,
}

/// What one call to an OTLP over gRPC port got (`askOtlpGrpc`'s answer).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OtlpGrpcAnswer {
    /// The HTTP status of the answer, when there was one.
    pub http_status: Option<u16>,
    /// Its `grpc-status`, when it had one.
    pub grpc_status: Option<String>,
    /// Why there was no answer: a code such as `ECONNREFUSED` or `ETIMEDOUT`.
    pub error: Option<String>,
}

impl OtlpGrpcAnswer {
    /// No answer, for the reason `code`.
    pub fn failed(code: &str) -> Self {
        Self {
            error: Some(code.to_string()),
            ..Self::default()
        }
    }
}

/// A finding of the OTLP over gRPC check, as `OtlpGrpcCheck.js`'s
/// `kubernetesOtlpGrpcFindings` (`cluster`) and
/// `kubernetesOtlpGrpcFromHereFindings` (`from-here`) say it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtlpGrpcFinding {
    /// `ok` or `warn`.
    pub level: &'static str,
    /// Its stable id, such as `otlp-grpc-unreachable`.
    pub id: &'static str,
    /// What it says.
    pub message: String,
    /// What to do: empty for `ok`.
    pub fix: String,
}

fn grpc_status_name(code: &str) -> String {
    let name = match code.trim().parse::<u32>().ok() {
        Some(0) => Some("OK"),
        Some(1) => Some("CANCELLED"),
        Some(2) => Some("UNKNOWN"),
        Some(3) => Some("INVALID_ARGUMENT"),
        Some(4) => Some("DEADLINE_EXCEEDED"),
        Some(5) => Some("NOT_FOUND"),
        Some(6) => Some("ALREADY_EXISTS"),
        Some(7) => Some("PERMISSION_DENIED"),
        Some(8) => Some("RESOURCE_EXHAUSTED"),
        Some(9) => Some("FAILED_PRECONDITION"),
        Some(10) => Some("ABORTED"),
        Some(11) => Some("OUT_OF_RANGE"),
        Some(12) => Some("UNIMPLEMENTED"),
        Some(13) => Some("INTERNAL"),
        Some(14) => Some("UNAVAILABLE"),
        Some(15) => Some("DATA_LOSS"),
        Some(16) => Some("UNAUTHENTICATED"),
        _ => None,
    };
    match name {
        Some(label) => format!("{code} {label}"),
        None => code.to_string(),
    }
}

fn describe_host_port(address: &str, port: u16) -> String {
    if address.contains(':') && !address.starts_with('[') {
        format!("[{address}]:{port}")
    } else {
        format!("{address}:{port}")
    }
}

/// One unary call to the trace service at `address:port`, as an
/// OpenTelemetry exporter with `insecure: true` makes it (`askOtlpGrpc`):
/// HTTP/2 with prior knowledge, one empty message, no key, opened with
/// `PROXY UNKNOWN` when `send_proxy_protocol`. Never fails: no answer is an
/// [`OtlpGrpcAnswer::error`].
pub async fn ask_otlp_grpc(address: &str, port: u16, send_proxy_protocol: bool) -> OtlpGrpcAnswer {
    let fut = async {
        let mut stream = match TcpStream::connect((address, port)).await {
            Ok(s) => s,
            Err(err) => {
                let code = match err.kind() {
                    std::io::ErrorKind::ConnectionRefused => "ECONNREFUSED",
                    std::io::ErrorKind::ConnectionReset => "ECONNRESET",
                    std::io::ErrorKind::TimedOut => "ETIMEDOUT",
                    std::io::ErrorKind::AddrNotAvailable | std::io::ErrorKind::NotFound => {
                        "ENOTFOUND"
                    }
                    _ => "ERROR",
                };
                return OtlpGrpcAnswer {
                    error: Some(code.to_string()),
                    ..OtlpGrpcAnswer::default()
                };
            }
        };

        if send_proxy_protocol {
            if let Err(err) = stream.write_all(b"PROXY UNKNOWN\r\n").await {
                return OtlpGrpcAnswer {
                    error: Some(err.to_string()),
                    ..OtlpGrpcAnswer::default()
                };
            }
        }

        let (mut sender, conn) =
            match http2::handshake(TokioExecutor::new(), TokioIo::new(stream)).await {
                Ok(pair) => pair,
                Err(err) => {
                    return OtlpGrpcAnswer {
                        error: Some(format!("ERR_HTTP2_SESSION: {err}")),
                        ..OtlpGrpcAnswer::default()
                    };
                }
            };
        let conn_task = tokio::spawn(async move {
            let _ = conn.await;
        });

        let authority = describe_host_port(address, port);
        let uri = format!("http://{authority}{OTLP_TRACE_EXPORT_PATH}");
        let req = match HttpRequest::builder()
            .method(Method::POST)
            .uri(&uri)
            .header("content-type", HeaderValue::from_static("application/grpc"))
            .header("te", HeaderValue::from_static("trailers"))
            .body(Full::new(Bytes::from_static(&[0, 0, 0, 0, 0])))
        {
            Ok(req) => req,
            Err(err) => {
                conn_task.abort();
                return OtlpGrpcAnswer {
                    error: Some(err.to_string()),
                    ..OtlpGrpcAnswer::default()
                };
            }
        };

        let response = match sender.send_request(req).await {
            Ok(resp) => resp,
            Err(err) => {
                conn_task.abort();
                return OtlpGrpcAnswer {
                    error: Some(format!("ERR_HTTP2_STREAM: {err}")),
                    ..OtlpGrpcAnswer::default()
                };
            }
        };

        let http_status = Some(response.status().as_u16());
        let mut grpc_status = response
            .headers()
            .get("grpc-status")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);

        if let Ok(collected) = response.into_body().collect().await {
            if let Some(trailers) = collected.trailers() {
                if let Some(val) = trailers.get("grpc-status").and_then(|v| v.to_str().ok()) {
                    grpc_status = Some(val.to_string());
                }
            }
        }
        conn_task.abort();

        OtlpGrpcAnswer {
            http_status,
            grpc_status,
            error: None,
        }
    };

    tokio::time::timeout(OTLP_ASK_TIMEOUT, fut)
        .await
        .unwrap_or_else(|_| OtlpGrpcAnswer {
            error: Some("ETIMEDOUT".to_string()),
            ..OtlpGrpcAnswer::default()
        })
}

/// The address `args` asks: the gateway Service's name when none is given.
fn otlp_grpc_address_of(args: &OtlpGrpcArgs) -> String {
    let release = if args.release.is_empty() {
        "oneuptime"
    } else {
        args.release.as_str()
    };
    match args.address.trim() {
        "" => format!("{release}-nginx"),
        address => address.to_string(),
    }
}

/// Runs the in-pod OTLP over gRPC check (`OTLP_GRPC_CHECK_SCRIPT` in `diagnose.sh`).
pub async fn run_otlp_grpc(args: &OtlpGrpcArgs, out: &mut dyn Write) -> i32 {
    if args.port == 0 {
        return 0;
    }
    let send_proxy = args.mode == "cluster" && args.proxy_protocol;
    let answer = ask_otlp_grpc(&otlp_grpc_address_of(args), args.port, send_proxy).await;
    if let Some(finding) = otlp_grpc_finding_of(args, &answer) {
        let _ = writeln!(
            out,
            "{}|{}|nginx|{}|{}",
            finding.level,
            clean(finding.id),
            clean(&finding.message),
            clean(&finding.fix)
        );
    }
    0
}

/// What the OTLP over gRPC check says of `answer` (`kubernetesOtlpGrpcFindings`
/// for `cluster`, `kubernetesOtlpGrpcFromHereFindings` for `from-here`);
/// `None` without a port.
pub fn otlp_grpc_finding_of(
    args: &OtlpGrpcArgs,
    answer: &OtlpGrpcAnswer,
) -> Option<OtlpGrpcFinding> {
    if args.port == 0 {
        return None;
    }
    let release = if args.release.is_empty() {
        "oneuptime"
    } else {
        args.release.as_str()
    };
    let namespace = if args.namespace.is_empty() {
        "oneuptime"
    } else {
        args.namespace.as_str()
    };
    let kubectl = if args.kubectl.is_empty() {
        "kubectl"
    } else {
        args.kubectl.as_str()
    };
    let service = format!("{release}-nginx");
    let address = otlp_grpc_address_of(args);
    let where_str = describe_host_port(&address, args.port);

    let (level, id, message, fix) = if args.mode == "from-here" {
        if let Some(grpc) = answer.grpc_status.as_deref() {
            (
                "ok",
                "otlp-grpc-answers-from-here",
                format!(
                    "From this computer, OTLP over gRPC without TLS answers at {where_str} ({service}): grpc-status {}.",
                    grpc_status_name(grpc)
                ),
                String::new(),
            )
        } else if let Some(status) = answer.http_status {
            if matches!(status, 502..=504) {
                (
                    "warn",
                    "otlp-grpc-ingest-down-from-here",
                    format!("From this computer, {where_str} ({service}) answers OTLP over gRPC, but the telemetry ingest behind it does not (HTTP {status}): exporters outside the cluster get nothing through."),
                    format!("Check that the app or ingest pods are running ({kubectl} -n {namespace} get pods -l appname=oneuptime), and read their logs for the reason: {kubectl} -n {namespace} logs deploy/{release}-app --tail=200."),
                )
            } else {
                (
                    "warn",
                    "otlp-grpc-port-taken-from-here",
                    format!("From this computer, something answers at {where_str} ({service}) with HTTP {status} and no grpc-status, so it is not OneUptime's OTLP over gRPC port: exporters outside the cluster get nothing through."),
                    format!("Check that the load balancer for {service} passes TCP or HTTP/2 (h2c) on port {} straight through to the gateway without downgrading it to HTTP/1.1. {KUBERNETES_DOCS_REF}", args.port),
                )
            }
        } else {
            let err = answer.error.as_deref().unwrap_or("no answer");
            let proxy_note = if args.proxy_protocol {
                format!(" With nginx.proxyProtocol.enabled, also check that the load balancer sends the PROXY protocol on port {}, or the gateway drops the connection.", args.port)
            } else {
                String::new()
            };
            (
                "warn",
                "otlp-grpc-unreachable-from-here",
                format!("From this computer, nothing answers OTLP over gRPC at {where_str} ({service}, {err}): exporters outside the cluster get nothing through."),
                format!("Check that the load balancer and firewall for {service} accept connections on port {} from outside the cluster.{proxy_note} If exporters only send from inside the cluster or through an Ingress or Gateway, set nginx.ports.otlpGrpc: null or nginx.service.type: ClusterIP in your Helm values and run helm upgrade.", args.port),
            )
        }
    } else {
        let nginx_pods = format!("{kubectl} -n {namespace} get pods -l app={release}-nginx");
        let nginx_logs = format!("{kubectl} -n {namespace} logs deploy/{release}-nginx --tail=200");
        let app_logs = format!("{kubectl} -n {namespace} logs deploy/{release}-app --tail=200");
        let close_port = format!("To close the port instead, set nginx.ports.otlpGrpc: null in your Helm values and run helm upgrade. {KUBERNETES_DOCS_REF}");

        if let Some(grpc) = answer.grpc_status.as_deref() {
            (
                "ok",
                "otlp-grpc-answers",
                format!(
                    "OneUptime takes OTLP over gRPC without TLS at {where_str} (nginx.ports.otlpGrpc): its telemetry ingest answered a call there with grpc-status {}.",
                    grpc_status_name(grpc)
                ),
                String::new(),
            )
        } else if args.http2_off {
            (
                "warn",
                "otlp-grpc-http2-off",
                format!("The Service {service} publishes OTLP over gRPC at {where_str} (nginx.ports.otlpGrpc), but nginx.http2: false (NGINX_HTTP2=off) turns HTTP/2 off there, and gRPC runs over HTTP/2 only: exporters that send OTLP over gRPC get nothing through."),
                format!("Remove nginx.http2: false from your Helm values once you have upgraded past the nginx issue it was set for, then run helm upgrade. {close_port}"),
            )
        } else if let Some(status) = answer.http_status {
            if matches!(status, 502..=504) {
                (
                    "warn",
                    "otlp-grpc-ingest-down",
                    format!("The gateway answers OTLP over gRPC at {where_str} (nginx.ports.otlpGrpc), but the telemetry ingest behind it does not (HTTP {status}): telemetry sent over gRPC is lost."),
                    format!("Check that the app or ingest pods are running ({kubectl} -n {namespace} get pods -l appname=oneuptime), and read their logs for the reason: {app_logs}."),
                )
            } else {
                (
                    "warn",
                    "otlp-grpc-port-taken",
                    format!("Something answers at {where_str} (nginx.ports.otlpGrpc) with HTTP {status} and no grpc-status, so it is not OneUptime's OTLP over gRPC port: exporters that send there get nothing through."),
                    format!("Check the gateway pods and image ({nginx_pods}; {nginx_logs}), as an older gateway image does not serve OTLP over gRPC on port 4317. {close_port}"),
                )
            }
        } else {
            let err = answer.error.as_deref().unwrap_or("no answer");
            let proxy_note = if args.proxy_protocol {
                format!(" The gateway expects the PROXY protocol (nginx.proxyProtocol.enabled); if nginx was not reloaded after turning it on or off, restart deploy/{release}-nginx.")
            } else {
                String::new()
            };
            (
                "warn",
                "otlp-grpc-unreachable",
                format!("Nothing answers OTLP over gRPC at {where_str}, which the Service {service} publishes as nginx.ports.otlpGrpc ({err}): exporters that send OTLP over gRPC get nothing through."),
                format!("Check that the gateway pods are running and on the chart's image ({nginx_pods}; {nginx_logs}), and that no NetworkPolicy blocks the app pod from reaching {service} on port {}.{proxy_note} {close_port}", args.port),
            )
        }
    };

    Some(OtlpGrpcFinding {
        level,
        id,
        message,
        fix,
    })
}

// ============================================================================
// 3. `oneuptime in-container external-address`
// ============================================================================

#[derive(Debug)]
struct InspectingCertVerifier {
    inner: Arc<WebPkiServerVerifier>,
    captured: Arc<Mutex<Option<CapturedCert>>>,
}

#[derive(Debug, Clone)]
struct CapturedCert {
    leaf_der: Vec<u8>,
    authorized: bool,
    reason: String,
    wrong_name: bool,
}

impl ServerCertVerifier for InspectingCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        let verified = self.inner.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        );
        let (authorized, reason, wrong_name) = match verified {
            Ok(_) => (true, String::new(), false),
            Err(ref err) => {
                let text = err.to_string();
                let is_wrong_name =
                    text.contains("not valid for name") || text.contains("NotValidForName");
                (false, text, is_wrong_name)
            }
        };
        if let Ok(mut guard) = self.captured.lock() {
            *guard = Some(CapturedCert {
                leaf_der: end_entity.as_ref().to_vec(),
                authorized,
                reason,
                wrong_name,
            });
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

fn parse_host_port(host: &str, default_port: u16) -> Option<(String, u16)> {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let (ip, after) = rest.split_once(']')?;
        if ip.is_empty()
            || !ip
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        {
            return None;
        }
        let port = if let Some(port_str) = after.strip_prefix(':') {
            port_str.parse::<u16>().ok()?
        } else if after.is_empty() {
            default_port
        } else {
            return None;
        };
        return Some((ip.to_ascii_lowercase(), port));
    }
    let (hostname, port) = match trimmed.rsplit_once(':') {
        Some((h, p)) if p.bytes().all(|b| b.is_ascii_digit()) && !p.is_empty() => {
            (h, p.parse::<u16>().ok()?)
        }
        _ => (trimmed, default_port),
    };
    if hostname.is_empty()
        || !hostname
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return None;
    }
    Some((hostname.to_ascii_lowercase(), port))
}

fn list_up_to_three(items: &[String]) -> String {
    if items.len() <= 3 {
        items.join(", ")
    } else {
        format!("{} and {} more", items[..3].join(", "), items.len() - 3)
    }
}

fn say_ext(out: &mut dyn Write, level: &str, title: &str, sentence: &str, fix: &str, id: &str) {
    let _ = writeln!(
        out,
        "{level}|{title}|{}|{}|{id}",
        clean(sentence),
        clean(fix)
    );
}

async fn inspect_tls_cert(hostname: &str, port: u16) -> Result<CapturedCert, String> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let native = rustls_native_certs::load_native_certs();
    for cert in native.certs {
        let _ = roots.add(cert);
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let inner = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), Arc::clone(&provider))
        .build()
        .map_err(|e| e.to_string())?;
    let captured = Arc::new(Mutex::new(None));
    let verifier = Arc::new(InspectingCertVerifier {
        inner,
        captured: Arc::clone(&captured),
    });
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(config));
    let server_name = ServerName::try_from(hostname.to_string()).map_err(|e| e.to_string())?;

    let stream = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect((hostname, port)))
        .await
        .map_err(|_| "ETIMEDOUT".to_string())?
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::ConnectionRefused => "ECONNREFUSED".to_string(),
            std::io::ErrorKind::ConnectionReset => "ECONNRESET".to_string(),
            std::io::ErrorKind::TimedOut => "ETIMEDOUT".to_string(),
            _ => err.to_string(),
        })?;

    let _tls = tokio::time::timeout(
        Duration::from_secs(5),
        connector.connect(server_name, stream),
    )
    .await
    .map_err(|_| "ETIMEDOUT".to_string())?
    .map_err(|err| err.to_string())?;

    let cert = captured
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
        .ok_or_else(|| "no peer certificate".to_string())?;
    Ok(cert)
}

async fn check_external_dns(hostname: &str, port: u16, out: &mut dyn Write) -> bool {
    let resolved = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::net::lookup_host((hostname, port)),
    )
    .await;
    match resolved {
        Ok(Ok(addrs)) => {
            let mut ips: Vec<String> = Vec::new();
            for addr in addrs {
                let ip = addr.ip().to_string();
                if !ips.contains(&ip) {
                    ips.push(ip);
                }
            }
            if ips.is_empty() {
                say_ext(
                    out,
                    "warn",
                    "Address",
                    &format!("From inside the cluster, {hostname} does not resolve (the name does not resolve), so it was not opened from here."),
                    &format!("If it resolves elsewhere, nothing is wrong. If not, create a DNS record for {hostname} that points at the external address of the load balancer or ingress people reach OneUptime through."),
                    "host-does-not-resolve",
                );
                return false;
            }
            say_ext(
                out,
                "ok",
                "Address",
                &format!(
                    "{hostname} resolves to {} inside the cluster.",
                    list_up_to_three(&ips)
                ),
                "",
                "host-resolves",
            );
            true
        }
        Ok(Err(_)) => {
            say_ext(
                out,
                "warn",
                "Address",
                &format!("From inside the cluster, {hostname} does not resolve (the name does not resolve), so it was not opened from here."),
                &format!("If it resolves elsewhere, nothing is wrong. If not, create a DNS record for {hostname} that points at the external address of the load balancer or ingress people reach OneUptime through."),
                "host-does-not-resolve",
            );
            false
        }
        Err(_) => {
            say_ext(
                out,
                "warn",
                "Address",
                &format!("From inside the cluster, {hostname} does not resolve (no answer in time), so it was not opened from here."),
                &format!("If it resolves elsewhere, nothing is wrong. If not, create a DNS record for {hostname} that points at the external address of the load balancer or ingress people reach OneUptime through."),
                "host-does-not-resolve",
            );
            false
        }
    }
}

async fn check_external_https_cert(hostname: &str, port: u16, base: &str, out: &mut dyn Write) {
    match inspect_tls_cert(hostname, port).await {
        Err(err) => {
            say_ext(
                out,
                "warn",
                "HTTPS",
                &format!(
                    "From inside the cluster, {hostname} does not answer over HTTPS on port {port} ({}).",
                    words_of_code(&err)
                ),
                &format!("If people can open {base} from elsewhere, nothing is wrong: some clusters cannot reach their own load balancer. If they cannot, check that the load balancer or ingress for {hostname} listens on port {port}."),
                "https-not-answering",
            );
        }
        Ok(captured) => {
            emit_captured_cert_finding(hostname, &captured, out);
        }
    }
}

fn emit_captured_cert_finding(hostname: &str, captured: &CapturedCert, out: &mut dyn Write) {
    let cert_fix = "With cert-manager, kubectl describe certificate -A shows why it was not issued or renewed. With ssl.provision, the worker and app pod logs say why: look for CoreSSL.";
    let parsed = X509Certificate::from_der(&captured.leaf_der)
        .ok()
        .map(|(_, c)| c);
    let issuer = parsed
        .as_ref()
        .and_then(|cert| {
            cert.issuer()
                .iter_organization()
                .next()
                .or_else(|| cert.issuer().iter_common_name().next())
                .and_then(|attr| attr.as_str().ok())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "an unknown issuer".to_string());
    let mut names: Vec<String> = Vec::new();
    if let Some(cert) = parsed.as_ref() {
        if let Ok(Some(san)) = cert.subject_alternative_name() {
            for general in &san.value.general_names {
                match general {
                    GeneralName::DNSName(dns) => names.push((*dns).to_string()),
                    GeneralName::IPAddress(bytes) => {
                        if bytes.len() == 4 {
                            let ip = IpAddr::from([bytes[0], bytes[1], bytes[2], bytes[3]]);
                            names.push(ip.to_string());
                        } else if bytes.len() == 16 {
                            let mut arr = [0u8; 16];
                            arr.copy_from_slice(bytes);
                            names.push(IpAddr::from(arr).to_string());
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    let now_ts = Utc::now().timestamp();
    let not_before = parsed.as_ref().map(|c| c.validity().not_before.timestamp());
    let not_after = parsed.as_ref().map(|c| c.validity().not_after.timestamp());
    let until = not_after
        .and_then(|ts| DateTime::from_timestamp(ts, 0))
        .map(|dt| dt.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "an unknown date".to_string());
    let day_secs: i64 = 24 * 60 * 60;
    let days_left = not_after.map(|ts| (ts - now_ts).div_euclid(day_secs));
    let warn_secs = match (not_before, not_after) {
        (Some(nb), Some(na)) if na > nb && (na - nb) < 89 * day_secs => {
            (14.0 * day_secs as f64) * ((na - nb) as f64 / (90.0 * day_secs as f64))
        }
        _ => 14.0 * day_secs as f64,
    };
    let expiring_soon = not_after.is_some_and(|na| ((na - now_ts) as f64) < warn_secs);

    if days_left.is_some_and(|d| d < 0) {
        say_ext(
            out,
            "fix",
            "HTTPS",
            &format!(
                "The certificate {hostname} presents expired on {until}, so browsers refuse it."
            ),
            cert_fix,
            "certificate-expired",
        );
    } else if captured.wrong_name {
        let covered = if names.is_empty() {
            "no host name".to_string()
        } else {
            list_up_to_three(&names)
        };
        say_ext(
            out,
            "fix",
            "HTTPS",
            &format!("The certificate {hostname} presents is not for it: it is for {covered}, from {issuer}, so browsers refuse it."),
            &format!("Have a certificate issued for {hostname}: name it in the tls hosts of your Ingress, or set ssl.provision for host in your Helm values. {cert_fix}"),
            "certificate-wrong-name",
        );
    } else if !captured.authorized {
        say_ext(
            out,
            "fix",
            "HTTPS",
            &format!(
                "Browsers do not trust the certificate {hostname} presents: {} (from {issuer}).",
                words_of_code(&captured.reason)
            ),
            &format!("If it comes from a certificate authority of your own, nothing is wrong for computers that trust it. Otherwise: {cert_fix}"),
            "certificate-untrusted",
        );
    } else if expiring_soon {
        let remaining = match (days_left, not_after) {
            (Some(d), _) if d >= 1 => format!("{d} days"),
            (_, Some(na)) => format!("{} hours", (na - now_ts).max(0) / 3600),
            _ => "0 hours".to_string(),
        };
        say_ext(
            out,
            "warn",
            "HTTPS",
            &format!("The certificate for {hostname} expires on {until}, in {remaining}, and has not been renewed yet."),
            cert_fix,
            "certificate-expiring",
        );
    } else {
        say_ext(
            out,
            "ok",
            "HTTPS",
            &format!(
                "The certificate for {hostname}, from {issuer}, covers {} and is valid until {until}.",
                list_up_to_three(&names)
            ),
            "",
            "certificate-valid",
        );
    }
}

async fn check_external_reachability(
    hostname: &str,
    protocol: &str,
    base: &str,
    proof: &str,
    out: &mut dyn Write,
) {
    let client = match ou_http_kit::trusting_process_roots(reqwest::Client::builder())
        .danger_accept_invalid_certs(true)
        .timeout(Duration::from_secs(10))
        .build()
    {
        Ok(c) => c,
        Err(err) => {
            say_ext(
                out,
                "warn",
                "Address",
                &format!("From inside the cluster, {base} could not be opened ({err})."),
                &format!("If people can open it from elsewhere, nothing is wrong: some clusters cannot reach their own load balancer. If they cannot, point {hostname} at the external address of the load balancer or ingress people reach OneUptime through."),
                "address-unreachable-from-cluster",
            );
            return;
        }
    };

    let url = format!("{base}/status-page-api/custom-domain-readiness/{proof}");
    match client.get(&url).send().await {
        Err(err) => {
            let reason = if err.is_timeout() {
                "ETIMEDOUT".to_string()
            } else if err.is_connect() {
                "ECONNREFUSED".to_string()
            } else {
                err.to_string()
            };
            say_ext(
                out,
                "warn",
                "Address",
                &format!(
                    "From inside the cluster, {base} could not be opened ({}).",
                    words_of_code(&reason)
                ),
                &format!("If people can open it from elsewhere, nothing is wrong: some clusters cannot reach their own load balancer. If they cannot, point {hostname} at the external address of the load balancer or ingress people reach OneUptime through."),
                "address-unreachable-from-cluster",
            );
        }
        Ok(resp) => {
            let status = resp.status().as_u16();
            if status != 200 {
                say_ext(
                    out,
                    "fix",
                    "Address",
                    &format!("{base} answers (HTTP {status}), but not as this OneUptime, so people who open it do not reach this installation."),
                    &format!("Point {hostname} at the external address of the load balancer or ingress people reach this OneUptime through, and check that it passes every request for {hostname} on to OneUptime."),
                    "address-not-this-oneuptime",
                );
                return;
            }
            say_ext(
                out,
                "ok",
                "Address",
                &format!("From inside the cluster, {base} reaches this OneUptime."),
                "",
                "address-reaches",
            );
            let body = resp.text().await.unwrap_or_default();
            let parsed: Option<Value> = serde_json::from_str(&body).ok();
            if let Some(seen) = parsed
                .as_ref()
                .and_then(|v| v.get("request"))
                .and_then(Value::as_object)
            {
                let reached_as = seen
                    .get("host")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let reached_as = reached_as
                    .trim_start_matches('[')
                    .trim_end_matches(']')
                    .trim_end_matches('.');
                let expected_host = hostname.trim_end_matches('.');
                if reached_as != expected_host {
                    let as_phrase = if reached_as.is_empty() {
                        "with no host name it could read".to_string()
                    } else {
                        format!("as {reached_as}")
                    };
                    let host_fix = "Have it pass on the Host header the browser sent: ingress-nginx, Traefik and cloud load balancers do unless told otherwise. Look for an upstream-vhost annotation or a Host rewrite on the route to OneUptime.";
                    if matches!(reached_as, "localhost" | "ingress") {
                        say_ext(
                            out,
                            "warn",
                            "Address",
                            &format!("The ingress or load balancer in front of OneUptime changes the host name: a request to {base} reached OneUptime {as_phrase}. The dashboard still opens, but status pages and dashboards on their own domains cannot be served through it."),
                            host_fix,
                            "proxy-rewrites-host",
                        );
                    } else {
                        say_ext(
                            out,
                            "fix",
                            "Address",
                            &format!("The ingress or load balancer in front of OneUptime changes the host name: a request to {base} reached OneUptime {as_phrase}, so people who open {base} are told OneUptime is not set up for that address, and signing in fails."),
                            host_fix,
                            "proxy-rewrites-host",
                        );
                    }
                }
                if protocol == "https"
                    && seen.get("isHttps").and_then(Value::as_bool) == Some(false)
                {
                    say_ext(
                        out,
                        "warn",
                        "Address",
                        &format!("The ingress or load balancer that ends TLS in front of OneUptime drops X-Forwarded-Proto: OneUptime took an HTTPS request to {base} for plain HTTP. Links it writes for status pages start with http://, the sign-in cookies of status pages and dashboards on custom domains are not kept on HTTPS, and Twilio calls to incoming call policies are refused."),
                        "Have it send X-Forwarded-Proto: https. ingress-nginx sends it when it ends TLS itself; behind a load balancer that ends TLS before it, set use-forwarded-headers to true in the ingress-nginx ConfigMap.",
                        "proxy-drops-forwarded-proto",
                    );
                }
            }
        }
    }
}

/// Runs the in-pod external address check (`EXTERNAL_ADDRESS_SCRIPT` in `diagnose.sh`).
pub async fn run_external_address(
    proof_arg: Option<&str>,
    env: EnvLookup<'_>,
    out: &mut dyn Write,
) -> i32 {
    let host = env("HOST").unwrap_or_default().trim().to_string();
    let protocol = if env("HTTP_PROTOCOL")
        .unwrap_or_default()
        .trim()
        .eq_ignore_ascii_case("https")
    {
        "https"
    } else {
        "http"
    };
    let proof = proof_arg
        .filter(|p| is_valid_address_proof(p))
        .unwrap_or_default();
    let default_port = if protocol == "https" { 443 } else { 80 };
    let Some((hostname, port)) = parse_host_port(&host, default_port) else {
        let shown_host = {
            let c = clean(&host);
            if c.is_empty() {
                "empty".to_string()
            } else {
                c
            }
        };
        say_ext(
            out,
            "warn",
            "Address",
            &format!("host in your Helm values ({shown_host}) is not a host name, so the address people open was not checked."),
            "Set host to the domain people open OneUptime at, such as oneuptime.example.com, then run helm upgrade.",
            "host-invalid",
        );
        return 0;
    };

    let is_ip = hostname.parse::<IpAddr>().is_ok();
    let is_loopback = matches!(
        hostname.as_str(),
        "localhost" | "ingress" | "0.0.0.0" | "::" | "::1"
    ) || hostname.starts_with("127.")
        || hostname.ends_with(".localhost");
    if is_loopback {
        say_ext(
            out,
            "warn",
            "Address",
            &format!("host in your Helm values is {hostname}: the links OneUptime sends lead nowhere, and people who open it at any other address are told it is not set up for that address."),
            "Set host to the domain people open OneUptime at, such as oneuptime.example.com, then run helm upgrade.",
            "host-loopback",
        );
        return 0;
    }

    let base = format!("{protocol}://{host}");
    let _ = writeln!(out, "HOST|{host}|{protocol}");

    if !is_ip && !check_external_dns(&hostname, port, out).await {
        return 0;
    }

    if protocol == "https" {
        check_external_https_cert(&hostname, port, &base, out).await;
    }

    if proof.is_empty() {
        say_ext(
            out,
            "info",
            "Address",
            &format!("Whether {base} reaches this OneUptime was not checked: OneUptime did not answer its own checks above."),
            "",
            "address-reach-unchecked",
        );
        return 0;
    }

    check_external_reachability(&hostname, protocol, &base, proof, out).await;
    0
}

// ============================================================================
// 4. `oneuptime in-container address-check`
// ============================================================================

/// Runs the in-pod address check (`ADDRESS_CHECK_SCRIPT` in `diagnose.sh`).
pub async fn run_address_check(env: EnvLookup<'_>, out: &mut dyn Write) -> i32 {
    let key = read_container_cluster_key(env);
    let Some(encoded) = key.encoded_header else {
        return 0;
    };
    let port = app_port(env);
    let host = env("HOST").unwrap_or_default().trim().to_string();
    let protocol = if env("HTTP_PROTOCOL")
        .unwrap_or_default()
        .trim()
        .eq_ignore_ascii_case("https")
    {
        "https"
    } else {
        "http"
    };
    let base = format!("{protocol}://{host}");

    let request = Request {
        method: reqwest::Method::POST,
        url: format!("http://127.0.0.1:{port}{ADDRESS_CHECK_PATH}"),
        host: format!("127.0.0.1:{port}"),
        headers: vec![(CLUSTER_KEY_HEADER.to_string(), encoded)],
        body: None,
        limit: DOCTOR_MAX_BODY_BYTES,
        timeout: ADDRESS_CHECK_TIMEOUT,
        ca: None,
    };

    match ask(&request).await {
        Err(code) => {
            let _ = writeln!(
                out,
                "ERROR|What the proxy in front of OneUptime lets through to {} was not checked: OneUptime did not finish the check ({}).",
                clean(&base),
                clean(&words_of_code(&code))
            );
        }
        Ok(answer) => {
            if matches!(answer.status, 404 | 400 | 401) {
                return 0;
            }
            if answer.status != 200 {
                let _ = writeln!(
                    out,
                    "ERROR|What the proxy in front of OneUptime lets through to {} was not checked: OneUptime did not finish the check (HTTP {}).",
                    clean(&base),
                    answer.status
                );
                return 0;
            }
            let Some(json) = answer.json else {
                let _ = writeln!(
                    out,
                    "ERROR|What the proxy in front of OneUptime lets through to {} was not checked: OneUptime did not finish the check (unreadable JSON).",
                    clean(&base)
                );
                return 0;
            };
            if let Some(findings) = json.get("findings").and_then(Value::as_array) {
                for finding in findings {
                    let level = finding
                        .get("level")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if !matches!(level, "fix" | "warn" | "info") {
                        continue;
                    }
                    let title = clean(
                        finding
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or_default(),
                    );
                    let sentence = clean(
                        finding
                            .get("sentence")
                            .and_then(Value::as_str)
                            .unwrap_or_default(),
                    );
                    let fix = clean(
                        finding
                            .get("fixSentence")
                            .and_then(Value::as_str)
                            .unwrap_or_default(),
                    );
                    let id = clean(
                        finding
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or_default(),
                    );
                    let guide = finding
                        .get("guidePath")
                        .and_then(Value::as_str)
                        .filter(|p| p.starts_with('/'))
                        .map(|p| clean(&format!("{GUIDES_ORIGIN}{p}")));
                    if let Some(g) = guide {
                        let _ = writeln!(out, "{level}|{title}|{sentence}|{fix}|{id}|{g}");
                    } else {
                        let _ = writeln!(out, "{level}|{title}|{sentence}|{fix}|{id}");
                    }
                }
            }
            let result = json.get("result").and_then(Value::as_object);
            let steps = result
                .and_then(|r| r.get("steps"))
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            let step_of = |name: &str| {
                steps
                    .iter()
                    .find(|s| s.get("step").and_then(Value::as_str) == Some(name))
            };
            let address = clean(
                result
                    .and_then(|r| r.get("address"))
                    .and_then(Value::as_str)
                    .unwrap_or(&base),
            );
            let dns = step_of("dns");
            let reach = step_of("reach");
            let unreached = if let Some(d) =
                dns.filter(|s| s.get("outcome").and_then(Value::as_str) != Some("ok"))
            {
                if d.get("outcome").and_then(Value::as_str) == Some("failed") {
                    Some("the name does not resolve there".to_string())
                } else {
                    Some(words_of_code(
                        d.get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("ETIMEDOUT"),
                    ))
                }
            } else if let Some(r) =
                reach.filter(|s| s.get("outcome").and_then(Value::as_str) != Some("ok"))
            {
                if let Some(status) = r.get("status").and_then(Value::as_u64) {
                    Some(format!("HTTP {status}, not this OneUptime"))
                } else {
                    Some(words_of_code(
                        r.get("error").and_then(Value::as_str).unwrap_or_default(),
                    ))
                }
            } else {
                None
            };
            if let Some(why) = unreached {
                let _ = writeln!(
                    out,
                    "UNREACHED|What the proxy in front of OneUptime lets through was not checked: from inside the cluster, {address} could not be opened ({}).",
                    clean(&why)
                );
            }
            let mut passed: Vec<String> = Vec::new();
            if step_of("websocket")
                .is_some_and(|s| s.get("outcome").and_then(Value::as_str) == Some("ok"))
            {
                passed.push("WebSocket connections are passed on".to_string());
            }
            if let Some(size) = step_of("request-size")
                .filter(|s| s.get("outcome").and_then(Value::as_str) == Some("ok"))
            {
                let bytes = size.get("bytes").and_then(Value::as_u64).unwrap_or(0);
                let mb = format!("{:.1}", bytes as f64 / 1_000_000.0);
                let mb = mb.trim_end_matches('0').trim_end_matches('.');
                passed.push(format!("requests of {mb} MB get through"));
            }
            if step_of("grpc")
                .is_some_and(|s| s.get("outcome").and_then(Value::as_str) == Some("ok"))
            {
                passed.push("OTLP over gRPC is answered".to_string());
            }
            if !passed.is_empty() {
                let _ = writeln!(out, "PASSED|Through {address}, {}.", listed(&passed));
            }
        }
    }
    0
}

// ============================================================================
// 5. `oneuptime in-container diagnose-bundle`
// ============================================================================

/// Runs the in-pod support bundle fetch (`SUPPORT_BUNDLE_SCRIPT` in `diagnose.sh`).
pub async fn run_diagnose_bundle(env: EnvLookup<'_>, out: &mut dyn Write) -> i32 {
    let key = read_container_cluster_key(env);
    let Some(encoded) = key.encoded_header else {
        match (&key.key_file, &key.key_file_error) {
            (Some(file), Some(err)) => {
                let _ = writeln!(
                    out,
                    "SKIP|the app pod could not read the key file {} (ONEUPTIME_SECRET_FILE: {}), so it was not asked",
                    clean(file),
                    clean(err)
                );
            }
            (Some(file), None) => {
                let _ = writeln!(
                    out,
                    "SKIP|the key in {}, which ONEUPTIME_SECRET_FILE names in the app pod, is one OneUptime refuses from every caller, so it was not asked",
                    clean(file)
                );
            }
            (None, _) => {
                let _ = writeln!(
                    out,
                    "SKIP|the app pod runs with a key OneUptime refuses from every caller, so it was not asked"
                );
            }
        }
        return 0;
    };

    let port = app_port(env);
    let request = Request {
        method: reqwest::Method::POST,
        url: format!("http://127.0.0.1:{port}{SUPPORT_BUNDLE_PATH}"),
        host: format!("127.0.0.1:{port}"),
        headers: vec![(CLUSTER_KEY_HEADER.to_string(), encoded)],
        body: None,
        limit: SUPPORT_BUNDLE_MAX_BODY_BYTES,
        timeout: SUPPORT_BUNDLE_TIMEOUT,
        ca: None,
    };

    match ask(&request).await {
        Err(code) => {
            let _ = writeln!(out, "ERROR|{}", clean(&code));
        }
        Ok(answer) => {
            if answer.status != 200 {
                let suffix = if answer.status == 404 {
                    ", as a OneUptime older than this way of asking does"
                } else {
                    ""
                };
                let _ = writeln!(out, "ERROR|the app answered HTTP {}{suffix}", answer.status);
                return 0;
            }
            let Some(bundle) = answer.json else {
                let _ = writeln!(out, "ERROR|unreadable JSON from app");
                return 0;
            };
            let _ = writeln!(out, "BUNDLE");
            if let Ok(pretty) = serde_json::to_string_pretty(&bundle) {
                let _ = writeln!(out, "{pretty}");
            }
            if let Some(doctor) = bundle.get("doctor").filter(|v| !v.is_null()) {
                let _ = writeln!(out, "DOCTOR");
                if let Ok(pretty) = serde_json::to_string_pretty(doctor) {
                    let _ = writeln!(out, "{pretty}");
                }
            }
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::{get, post};
    use axum::Router;
    use rcgen::{CertificateParams, DistinguishedName, DnType, KeyPair, SanType};
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    use super::*;

    async fn spawn_http(router: Router) -> Result<SocketAddr, std::io::Error> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(addr)
    }

    async fn unused_port() -> Result<u16, std::io::Error> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        drop(listener);
        Ok(port)
    }

    fn make_self_signed_cert(
        sans: Vec<SanType>,
        org: Option<&str>,
        cn: Option<&str>,
        not_before_offset_secs: i64,
        not_after_offset_secs: i64,
    ) -> Result<(Vec<u8>, Vec<u8>), Box<dyn std::error::Error>> {
        let mut params = CertificateParams::default();
        params.subject_alt_names = sans;
        let mut dn = DistinguishedName::new();
        if let Some(o) = org {
            dn.push(DnType::OrganizationName, o);
        }
        if let Some(c) = cn {
            dn.push(DnType::CommonName, c);
        }
        params.distinguished_name = dn;
        let now = std::time::SystemTime::now();
        let shift = |offset: i64| {
            if offset >= 0 {
                now + Duration::from_secs(offset as u64)
            } else {
                now - Duration::from_secs(offset.unsigned_abs())
            }
        };
        params.not_before = shift(not_before_offset_secs).into();
        params.not_after = shift(not_after_offset_secs).into();
        let key = KeyPair::generate()?;
        let cert = params.self_signed(&key)?;
        Ok((cert.der().to_vec(), key.serialize_der()))
    }

    async fn spawn_tls_once(
        cert_der: Vec<u8>,
        key_der: Vec<u8>,
    ) -> Result<(SocketAddr, tokio::task::JoinHandle<()>), Box<dyn std::error::Error>> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let server_config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(cert_der)],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_der)),
            )?;
        let acceptor = TlsAcceptor::from(Arc::new(server_config));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let handle = tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                if let Ok(mut tls) = acceptor.accept(stream).await {
                    let _ = tls.shutdown().await;
                }
            }
        });
        Ok((addr, handle))
    }

    #[test]
    fn helpers_cover_clean_proof_public_url_words_and_host_port() {
        assert_eq!(clean("  a | b \n\t c  "), "a b c");
        assert_eq!(clean("|||   "), "");
        assert!(!is_valid_address_proof("nodot"));
        assert!(!is_valid_address_proof("abc.def"));
        assert!(!is_valid_address_proof(&format!(
            "{}.{}",
            "g".repeat(32),
            "b".repeat(64)
        )));

        let empty_env = |_: &str| None;
        assert_eq!(public_url_from_env(&empty_env), None);
        let loopback_v6 = |k: &str| (k == "HOST").then(|| "[::1]:8080".to_string());
        assert_eq!(public_url_from_env(&loopback_v6), None);
        let loopback_v4 = |k: &str| (k == "HOST").then(|| "127.0.0.1:3000".to_string());
        assert_eq!(public_url_from_env(&loopback_v4), None);
        let http_host = |k: &str| match k {
            "HOST" => Some("status.example.com:8080".to_string()),
            "HTTP_PROTOCOL" => Some("http".to_string()),
            _ => None,
        };
        assert_eq!(
            public_url_from_env(&http_host).as_deref(),
            Some("http://status.example.com:8080")
        );

        for (code, expected) in [
            ("ENOTFOUND", "the name does not resolve"),
            ("EAI_AGAIN", "the name does not resolve"),
            ("ECONNREFUSED", "connection refused"),
            ("ETIMEDOUT", "no answer in time"),
            ("ECONNRESET", "the connection was closed"),
            ("EHOSTUNREACH", "the host cannot be reached"),
            ("ENETUNREACH", "the network cannot be reached"),
            ("DEPTH_ZERO_SELF_SIGNED_CERT", "it is self-signed"),
            (
                "SELF_SIGNED_CERT_IN_CHAIN",
                "it is signed by a certificate authority of its own",
            ),
            (
                "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
                "its issuer is not one browsers know, or the chain is incomplete",
            ),
            (
                "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
                "its issuer is not one browsers know, or the chain is incomplete",
            ),
            ("   |  ", "no answer"),
            ("CUSTOM|ERR", "CUSTOM ERR"),
        ] {
            assert_eq!(words_of_code(code), expected);
        }

        assert_eq!(parse_host_port("", 80), None);
        assert_eq!(
            parse_host_port("[::1]", 443),
            Some(("::1".to_string(), 443))
        );
        assert_eq!(parse_host_port("[]", 443), None);
        assert_eq!(parse_host_port("[::1]extra", 443), None);
        assert_eq!(parse_host_port("[::1]:notaport", 443), None);
        assert_eq!(parse_host_port("[zz]:443", 443), None);
        assert_eq!(parse_host_port("bad_host", 80), None);
        assert_eq!(parse_host_port(":80", 80), None);
        assert_eq!(
            parse_host_port("Example.COM", 443),
            Some(("example.com".to_string(), 443))
        );

        assert_eq!(
            list_up_to_three(&[
                "a".to_string(),
                "b".to_string(),
                "c".to_string(),
                "d".to_string(),
                "e".to_string()
            ]),
            "a, b, c and 2 more"
        );
        assert_eq!(
            describe_host_port("2001:db8::1", 4317),
            "[2001:db8::1]:4317"
        );
        assert_eq!(
            describe_host_port("[2001:db8::1]", 4317),
            "[2001:db8::1]:4317"
        );
    }

    #[test]
    fn otlp_grpc_findings_and_status_names_cover_all_branches() {
        for (code, expected) in [
            ("0", "0 OK"),
            ("1", "1 CANCELLED"),
            ("2", "2 UNKNOWN"),
            ("3", "3 INVALID_ARGUMENT"),
            ("4", "4 DEADLINE_EXCEEDED"),
            ("5", "5 NOT_FOUND"),
            ("6", "6 ALREADY_EXISTS"),
            ("7", "7 PERMISSION_DENIED"),
            ("8", "8 RESOURCE_EXHAUSTED"),
            ("9", "9 FAILED_PRECONDITION"),
            ("10", "10 ABORTED"),
            ("11", "11 OUT_OF_RANGE"),
            ("12", "12 UNIMPLEMENTED"),
            ("13", "13 INTERNAL"),
            ("14", "14 UNAVAILABLE"),
            ("15", "15 DATA_LOSS"),
            ("16", "16 UNAUTHENTICATED"),
            ("99", "99"),
        ] {
            assert_eq!(grpc_status_name(code), expected);
        }

        let zero_port = OtlpGrpcArgs {
            mode: "cluster".to_string(),
            address: String::new(),
            port: 0,
            release: String::new(),
            namespace: String::new(),
            kubectl: String::new(),
            proxy_protocol: false,
            http2_off: false,
        };
        assert_eq!(
            otlp_grpc_finding_of(&zero_port, &OtlpGrpcAnswer::default()),
            None
        );

        let base_from_here = OtlpGrpcArgs {
            mode: "from-here".to_string(),
            address: String::new(),
            port: 4317,
            release: String::new(),
            namespace: String::new(),
            kubectl: String::new(),
            proxy_protocol: true,
            http2_off: false,
        };
        assert_eq!(
            otlp_grpc_finding_of(
                &base_from_here,
                &OtlpGrpcAnswer {
                    http_status: Some(200),
                    grpc_status: Some("0".to_string()),
                    error: None,
                },
            )
            .map(|f| f.id),
            Some("otlp-grpc-answers-from-here")
        );
        assert_eq!(
            otlp_grpc_finding_of(
                &base_from_here,
                &OtlpGrpcAnswer {
                    http_status: Some(503),
                    grpc_status: None,
                    error: None,
                },
            )
            .map(|f| f.id),
            Some("otlp-grpc-ingest-down-from-here")
        );
        assert_eq!(
            otlp_grpc_finding_of(
                &base_from_here,
                &OtlpGrpcAnswer {
                    http_status: Some(404),
                    grpc_status: None,
                    error: None,
                },
            )
            .map(|f| f.id),
            Some("otlp-grpc-port-taken-from-here")
        );
        let unreach_pp =
            otlp_grpc_finding_of(&base_from_here, &OtlpGrpcAnswer::failed("ECONNREFUSED"));
        assert!(unreach_pp
            .as_ref()
            .is_some_and(|f| f.id == "otlp-grpc-unreachable-from-here"
                && f.fix.contains("proxyProtocol.enabled")));
        let mut from_here_no_pp = base_from_here.clone();
        from_here_no_pp.proxy_protocol = false;
        let unreach_no_pp = otlp_grpc_finding_of(&from_here_no_pp, &OtlpGrpcAnswer::default());
        assert!(unreach_no_pp.as_ref().is_some_and(
            |f| f.message.contains("no answer") && !f.fix.contains("proxyProtocol.enabled")
        ));

        let mut cluster = OtlpGrpcArgs {
            mode: "cluster".to_string(),
            address: "10.0.0.5".to_string(),
            port: 4317,
            release: "ou".to_string(),
            namespace: "prod".to_string(),
            kubectl: "kubectl --context prod".to_string(),
            proxy_protocol: true,
            http2_off: true,
        };
        assert_eq!(
            otlp_grpc_finding_of(&cluster, &OtlpGrpcAnswer::failed("ERR_HTTP2")).map(|f| f.id),
            Some("otlp-grpc-http2-off")
        );
        cluster.http2_off = false;
        assert_eq!(
            otlp_grpc_finding_of(
                &cluster,
                &OtlpGrpcAnswer {
                    http_status: Some(502),
                    grpc_status: None,
                    error: None,
                },
            )
            .map(|f| f.id),
            Some("otlp-grpc-ingest-down")
        );
        assert_eq!(
            otlp_grpc_finding_of(
                &cluster,
                &OtlpGrpcAnswer {
                    http_status: Some(200),
                    grpc_status: None,
                    error: None,
                },
            )
            .map(|f| f.id),
            Some("otlp-grpc-port-taken")
        );
        let c_unreach_pp = otlp_grpc_finding_of(&cluster, &OtlpGrpcAnswer::failed("ETIMEDOUT"));
        assert!(c_unreach_pp.as_ref().is_some_and(
            |f| f.id == "otlp-grpc-unreachable" && f.fix.contains("restart deploy/ou-nginx")
        ));
        cluster.proxy_protocol = false;
        let c_unreach = otlp_grpc_finding_of(&cluster, &OtlpGrpcAnswer::default());
        assert!(c_unreach.as_ref().is_some_and(
            |f| f.id == "otlp-grpc-unreachable" && !f.fix.contains("restart deploy/ou-nginx")
        ));
    }

    #[tokio::test]
    async fn server_findings_address_check_and_diagnose_bundle_emit_diagnose_protocol(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let proof = format!("{}.{}", "a".repeat(32), "b".repeat(64));
        let proof_clone = proof.clone();
        let router = Router::new()
            .route(
                DOCTOR_PATH,
                post(move |_headers: HeaderMap| {
                    let proof = proof_clone.clone();
                    async move {
                        (
                            StatusCode::OK,
                            serde_json::json!({
                                "findings": [
                                    {
                                        "id": "valkey-memory",
                                        "level": "fix",
                                        "title": "Valkey",
                                        "sentence": "Valkey memory is at 90%.",
                                        "fixSentence": "Raise memory.",
                                        "guidePath": "/docs/self-hosted/oneuptime-health#valkey-memory",
                                        "details": ["90% of maxmemory"]
                                    },
                                    {
                                        "id": "disk-warn",
                                        "level": "warn",
                                        "title": "Disk",
                                        "sentence": "Disk is getting full.",
                                        "fixSentence": "Add disk."
                                    },
                                    {
                                        "id": "info-note",
                                        "level": "info",
                                        "title": "Info",
                                        "sentence": "All queues nominal."
                                    },
                                    {
                                        "id": "chart-configuration-old-default",
                                        "level": "warn",
                                        "title": "Helm chart",
                                        "sentence": "Already said by chart.",
                                        "fixSentence": "Fix values."
                                    }
                                ],
                                "products": {
                                    "limited": true,
                                    "enabled": ["status-pages", "monitors"],
                                    "disabled": ["logs"]
                                },
                                "unchecked": [
                                    {
                                        "check": "queue-workers",
                                        "title": "Queue workers",
                                        "sentence": "Could not be checked."
                                    }
                                ],
                                "checked": ["postgres", "clickhouse"],
                                "version": { "current": "18.8.0" },
                                "addressProof": proof
                            })
                            .to_string(),
                        )
                    }
                }),
            )
            .route(
                ADDRESS_CHECK_PATH,
                post(|| async {
                    (
                        StatusCode::OK,
                        serde_json::json!({
                            "findings": [
                                {
                                    "level": "fix",
                                    "title": "WebSocket",
                                    "sentence": "Blocked.",
                                    "fixSentence": "Enable Upgrade.",
                                    "id": "ws-blocked",
                                    "guidePath": "/docs/ws"
                                },
                                {
                                    "level": "warn",
                                    "title": "Size",
                                    "sentence": "Small body.",
                                    "fixSentence": "Raise body size.",
                                    "id": "body-small"
                                },
                                {
                                    "level": "debug",
                                    "title": "Ignored",
                                    "sentence": "Skip me."
                                }
                            ],
                            "result": {
                                "address": "https://oneuptime.example.com",
                                "steps": [
                                    {"step": "dns", "outcome": "ok"},
                                    {"step": "reach", "outcome": "ok"},
                                    {"step": "websocket", "outcome": "ok"},
                                    {"step": "request-size", "outcome": "ok", "bytes": 50000000},
                                    {"step": "grpc", "outcome": "ok"}
                                ]
                            }
                        })
                        .to_string(),
                    )
                }),
            )
            .route(
                SUPPORT_BUNDLE_PATH,
                post(|| async {
                    (
                        StatusCode::OK,
                        serde_json::json!({
                            "schemaVersion": 1,
                            "doctor": { "version": { "current": "18.8.0" } }
                        })
                        .to_string(),
                    )
                }),
            );

        let addr = spawn_http(router).await?;
        let port = addr.port().to_string();
        let env = |key: &str| match key {
            "PORT" => Some(port.clone()),
            "ONEUPTIME_SECRET" => Some("real-cluster-key-12345".to_string()),
            "HOST" => Some("oneuptime.example.com".to_string()),
            "HTTP_PROTOCOL" => Some("https".to_string()),
            _ => None,
        };

        let mut sf_out = Vec::new();
        assert_eq!(
            run_server_findings(true, "prod", "ou", &env, &mut sf_out).await,
            0
        );
        let sf_text = String::from_utf8(sf_out)?;
        assert!(sf_text.contains("fix|Valkey|Valkey memory is at 90%.|Raise memory."));
        assert!(sf_text.contains("warn|Disk|Disk is getting full.|Add disk.|disk-warn\n"));
        assert!(sf_text.contains("info|Info|All queues nominal.||info-note\n"));
        assert!(sf_text.contains("DETAIL|90% of maxmemory"));
        assert!(!sf_text.contains("chart-configuration-old-default"));
        assert!(
            sf_text.contains("UNCHECKED_CHECK|queue-workers|Queue workers|Could not be checked.")
        );
        assert!(sf_text.contains("UNCHECKED|Queue workers|Could not be checked.|See Admin > OneUptime Health, and read the app pod's log: kubectl -n prod logs deploy/ou-app --tail=200"));
        assert!(sf_text.contains("UNCHECKED_COUNT|1|2"));
        assert!(sf_text.contains("CHECKED|postgres,clickhouse"));
        assert!(sf_text.contains("VERSION|18.8.0"));
        assert!(sf_text.contains(&format!("PROOF|{proof}")));

        let mut ac_out = Vec::new();
        assert_eq!(run_address_check(&env, &mut ac_out).await, 0);
        let ac_text = String::from_utf8(ac_out)?;
        assert!(ac_text.contains(
            "fix|WebSocket|Blocked.|Enable Upgrade.|ws-blocked|https://oneuptime.com/docs/ws"
        ));
        assert!(ac_text.contains("warn|Size|Small body.|Raise body size.|body-small\n"));
        assert!(!ac_text.contains("Skip me."));
        assert!(ac_text.contains("PASSED|Through https://oneuptime.example.com, WebSocket connections are passed on, requests of 50 MB get through and OTLP over gRPC is answered."));

        let mut b_out = Vec::new();
        assert_eq!(run_diagnose_bundle(&env, &mut b_out).await, 0);
        let b_text = String::from_utf8(b_out)?;
        assert!(b_text.starts_with("BUNDLE\n"));
        assert!(b_text.contains("\nDOCTOR\n"));
        assert!(b_text.contains("\"18.8.0\""));

        // Placeholder key -> SKIP
        let bad_env = |key: &str| match key {
            "ONEUPTIME_SECRET" => Some("secret".to_string()),
            _ => None,
        };
        let mut skip_out = Vec::new();
        assert_eq!(
            run_server_findings(false, "oneuptime", "oneuptime", &bad_env, &mut skip_out).await,
            0
        );
        let skip_text = String::from_utf8(skip_out)?;
        assert!(skip_text.starts_with("SKIP|Could not ask OneUptime how it is:"));

        let mut b_skip = Vec::new();
        assert_eq!(run_diagnose_bundle(&bad_env, &mut b_skip).await, 0);
        assert!(String::from_utf8(b_skip)?.starts_with("SKIP|"));

        // Unreadable key file & shipped key file -> SKIP in both server_findings and diagnose_bundle
        let dir = tempfile::tempdir()?;
        let missing_path = dir.path().join("missing-secret").display().to_string();
        let missing_file_env = |key: &str| match key {
            "ONEUPTIME_SECRET_FILE" => Some(missing_path.clone()),
            _ => None,
        };
        let mut out = Vec::new();
        assert_eq!(
            run_server_findings(false, "ns", "rel", &missing_file_env, &mut out).await,
            0
        );
        assert!(String::from_utf8(out)?.contains("could not read the key file"));
        let mut out = Vec::new();
        assert_eq!(run_diagnose_bundle(&missing_file_env, &mut out).await, 0);
        assert!(String::from_utf8(out)?.contains("could not read the key file"));

        let shipped_path = dir.path().join("shipped-secret");
        std::fs::write(&shipped_path, "secret\n")?;
        let shipped_str = shipped_path.display().to_string();
        let shipped_file_env = |key: &str| match key {
            "ONEUPTIME_SECRET_FILE" => Some(shipped_str.clone()),
            _ => None,
        };
        let mut out = Vec::new();
        assert_eq!(
            run_server_findings(false, "ns", "rel", &shipped_file_env, &mut out).await,
            0
        );
        assert!(String::from_utf8(out)?.contains("is empty or still a value OneUptime ships"));
        let mut out = Vec::new();
        assert_eq!(run_diagnose_bundle(&shipped_file_env, &mut out).await, 0);
        assert!(String::from_utf8(out)?.contains("is one OneUptime refuses from every caller"));
        Ok(())
    }

    #[tokio::test]
    async fn server_findings_address_check_and_diagnose_bundle_cover_error_and_edge_branches(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. Key refused with key_file + products fix/warn/note
        let words = ServerWords::kubernetes("prod", "ou", "kubectl", "this script");
        let refused: Asked = Ok(crate::http::Answer {
            status: 401,
            body: String::new(),
            json: None,
        });
        let mut out = Vec::new();
        emit_server_findings_lines(
            &refused,
            Some("/run/secrets/cluster-key"),
            false,
            None,
            &words,
            &mut out,
        );
        let text = String::from_utf8(out)?;
        assert!(text.contains("HOST|warn|server-key-refused|"), "{text}");
        assert!(text.contains("/run/secrets/cluster-key"), "{text}");

        let conn_err: Asked = Err("ECONNREFUSED".to_string());
        let mut out = Vec::new();
        emit_server_findings_lines(&conn_err, None, false, None, &words, &mut out);
        assert!(String::from_utf8(out)?.contains("HOST|fix|server-not-answering|"));

        // Products warning (unknownNames) + note (switchedOff)
        let products_ans: Asked = Ok(crate::http::Answer {
            status: 200,
            body: String::new(),
            json: Some(serde_json::json!({
                "findings": [],
                "products": {
                    "switchedOff": [{"title": "Logs", "product": "logs"}],
                    "offByIngestion": [],
                    "unknownNames": ["mystery"],
                    "source": "env"
                },
                "checked": [],
                "version": { "current": "18.8.0" }
            })),
        });
        let mut out = Vec::new();
        emit_server_findings_lines(&products_ans, None, false, None, &words, &mut out);
        let text = String::from_utf8(out)?;
        assert!(text.contains("PRODUCT_NOTE|"), "{text}");
        assert!(text.contains("warn|Products|"), "{text}");

        // 2. address_check: missing key returns silently
        let no_key_env = |_: &str| None;
        let mut out = Vec::new();
        assert_eq!(run_address_check(&no_key_env, &mut out).await, 0);
        assert!(out.is_empty());

        // address_check & diagnose_bundle against dead port -> ERROR|...
        let dead_port = unused_port().await?.to_string();
        let dead_env = |k: &str| match k {
            "PORT" => Some(dead_port.clone()),
            "ONEUPTIME_SECRET" => Some("real-cluster-key-12345".to_string()),
            "HOST" => Some("example.com".to_string()),
            _ => None,
        };
        let mut out = Vec::new();
        assert_eq!(run_address_check(&dead_env, &mut out).await, 0);
        assert!(String::from_utf8(out)?.starts_with("ERROR|"));
        let mut out = Vec::new();
        assert_eq!(run_diagnose_bundle(&dead_env, &mut out).await, 0);
        assert!(String::from_utf8(out)?.starts_with("ERROR|"));

        // address_check 404 (silent) and diagnose_bundle 404 (older message)
        let router_404 = Router::new()
            .route(ADDRESS_CHECK_PATH, post(|| async { StatusCode::NOT_FOUND }))
            .route(
                SUPPORT_BUNDLE_PATH,
                post(|| async { StatusCode::NOT_FOUND }),
            );
        let addr_404 = spawn_http(router_404).await?;
        let port_404 = addr_404.port().to_string();
        let env_404 = |k: &str| match k {
            "PORT" => Some(port_404.clone()),
            "ONEUPTIME_SECRET" => Some("real-cluster-key-12345".to_string()),
            "HOST" => Some("example.com".to_string()),
            _ => None,
        };
        let mut out = Vec::new();
        assert_eq!(run_address_check(&env_404, &mut out).await, 0);
        assert!(out.is_empty());
        let mut out = Vec::new();
        assert_eq!(run_diagnose_bundle(&env_404, &mut out).await, 0);
        assert!(String::from_utf8(out)?.contains("HTTP 404, as a OneUptime older"));

        // address_check 500 + diagnose_bundle 500
        let router_500 = Router::new()
            .route(
                ADDRESS_CHECK_PATH,
                post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
            )
            .route(
                SUPPORT_BUNDLE_PATH,
                post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
            );
        let addr_500 = spawn_http(router_500).await?;
        let port_500 = addr_500.port().to_string();
        let env_500 = |k: &str| match k {
            "PORT" => Some(port_500.clone()),
            "ONEUPTIME_SECRET" => Some("real-cluster-key-12345".to_string()),
            "HOST" => Some("example.com".to_string()),
            _ => None,
        };
        let mut out = Vec::new();
        assert_eq!(run_address_check(&env_500, &mut out).await, 0);
        assert!(String::from_utf8(out)?.contains("HTTP 500"));
        let mut out = Vec::new();
        assert_eq!(run_diagnose_bundle(&env_500, &mut out).await, 0);
        assert!(String::from_utf8(out)?.contains("HTTP 500"));

        // address_check & diagnose_bundle unreadable JSON
        let router_bad_json = Router::new()
            .route(
                ADDRESS_CHECK_PATH,
                post(|| async { (StatusCode::OK, "{bad") }),
            )
            .route(
                SUPPORT_BUNDLE_PATH,
                post(|| async { (StatusCode::OK, "{bad") }),
            );
        let addr_bad = spawn_http(router_bad_json).await?;
        let port_bad = addr_bad.port().to_string();
        let env_bad = |k: &str| match k {
            "PORT" => Some(port_bad.clone()),
            "ONEUPTIME_SECRET" => Some("real-cluster-key-12345".to_string()),
            "HOST" => Some("example.com".to_string()),
            _ => None,
        };
        let mut out = Vec::new();
        assert_eq!(run_address_check(&env_bad, &mut out).await, 0);
        assert!(String::from_utf8(out)?.contains("unreadable JSON"));
        let mut out = Vec::new();
        assert_eq!(run_diagnose_bundle(&env_bad, &mut out).await, 0);
        assert!(String::from_utf8(out)?.contains("unreadable JSON from app"));

        // address_check unreached DNS failed, DNS error, reach status, reach error, and bundle without doctor
        let cases = [
            (
                serde_json::json!({
                    "result": {
                        "address": "http://example.com",
                        "steps": [{"step": "dns", "outcome": "failed"}]
                    }
                }),
                "the name does not resolve there",
            ),
            (
                serde_json::json!({
                    "result": {
                        "address": "http://example.com",
                        "steps": [{"step": "dns", "outcome": "error", "error": "ETIMEDOUT"}]
                    }
                }),
                "no answer in time",
            ),
            (
                serde_json::json!({
                    "result": {
                        "address": "http://example.com",
                        "steps": [
                            {"step": "dns", "outcome": "ok"},
                            {"step": "reach", "outcome": "failed", "status": 502}
                        ]
                    }
                }),
                "HTTP 502, not this OneUptime",
            ),
            (
                serde_json::json!({
                    "result": {
                        "address": "http://example.com",
                        "steps": [
                            {"step": "dns", "outcome": "ok"},
                            {"step": "reach", "outcome": "error", "error": "ECONNREFUSED"}
                        ]
                    }
                }),
                "connection refused",
            ),
        ];
        for (payload, expected) in cases {
            let body = payload.to_string();
            let router = Router::new()
                .route(
                    ADDRESS_CHECK_PATH,
                    post(move || async move { (StatusCode::OK, body) }),
                )
                .route(
                    SUPPORT_BUNDLE_PATH,
                    post(|| async {
                        (
                            StatusCode::OK,
                            serde_json::json!({"schemaVersion": 1}).to_string(),
                        )
                    }),
                );
            let addr = spawn_http(router).await?;
            let port = addr.port().to_string();
            let env = |k: &str| match k {
                "PORT" => Some(port.clone()),
                "ONEUPTIME_SECRET" => Some("real-cluster-key-12345".to_string()),
                "HOST" => Some("example.com".to_string()),
                _ => None,
            };
            let mut out = Vec::new();
            assert_eq!(run_address_check(&env, &mut out).await, 0);
            let txt = String::from_utf8(out)?;
            assert!(
                txt.contains("UNREACHED|") && txt.contains(expected),
                "{txt}"
            );
            let mut bout = Vec::new();
            assert_eq!(run_diagnose_bundle(&env, &mut bout).await, 0);
            let btxt = String::from_utf8(bout)?;
            assert!(btxt.starts_with("BUNDLE\n") && !btxt.contains("\nDOCTOR\n"));
        }
        Ok(())
    }

    #[tokio::test]
    async fn otlp_grpc_h2c_and_proxy_protocol_work() -> Result<(), Box<dyn std::error::Error>> {
        // port == 0 is a no-op
        let mut zero_out = Vec::new();
        let zero_args = OtlpGrpcArgs {
            mode: "cluster".to_string(),
            address: "127.0.0.1".to_string(),
            port: 0,
            release: "ou".to_string(),
            namespace: "prod".to_string(),
            kubectl: "kubectl".to_string(),
            proxy_protocol: false,
            http2_off: false,
        };
        assert_eq!(run_otlp_grpc(&zero_args, &mut zero_out).await, 0);
        assert!(zero_out.is_empty());

        // Refused port -> ECONNREFUSED
        let dead = unused_port().await?;
        let ans_dead = ask_otlp_grpc("127.0.0.1", dead, false).await;
        assert_eq!(ans_dead.error.as_deref(), Some("ECONNREFUSED"));

        // Plain non-HTTP/2 server closes -> ERR_HTTP2_SESSION or ERR_HTTP2_STREAM
        let bad_listener = TcpListener::bind("127.0.0.1:0").await?;
        let bad_addr = bad_listener.local_addr()?;
        let bad_task = tokio::spawn(async move {
            if let Ok((mut stream, _)) = bad_listener.accept().await {
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await;
                let _ = stream.shutdown().await;
            }
        });
        let bad_ans = ask_otlp_grpc("127.0.0.1", bad_addr.port(), false).await;
        let _ = bad_task.await;
        assert!(bad_ans.error.is_some());

        // Real h2c server replying with grpc-status: 16 in headers
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server_task = tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                let svc =
                    hyper::service::service_fn(|_req: HttpRequest<hyper::body::Incoming>| async {
                        http::Response::builder()
                            .status(200)
                            .header("content-type", "application/grpc")
                            .header("grpc-status", "16")
                            .body(Full::new(Bytes::new()))
                    });
                let _ = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                    .serve_connection(TokioIo::new(stream), svc)
                    .await;
            }
        });

        let mut out = Vec::new();
        let args = OtlpGrpcArgs {
            mode: "cluster".to_string(),
            address: "127.0.0.1".to_string(),
            port: addr.port(),
            release: "ou".to_string(),
            namespace: "prod".to_string(),
            kubectl: "kubectl".to_string(),
            proxy_protocol: false,
            http2_off: false,
        };
        assert_eq!(run_otlp_grpc(&args, &mut out).await, 0);
        let text = String::from_utf8(out)?;
        assert!(
            text.starts_with("ok|otlp-grpc-answers|nginx|"),
            "unexpected output: {text}"
        );
        assert!(text.contains("grpc-status 16 UNAUTHENTICATED"));
        let _ = server_task.await;

        // Real PROXY protocol v1 + h2c server
        let pp_listener = TcpListener::bind("127.0.0.1:0").await?;
        let pp_addr = pp_listener.local_addr()?;
        let seen_proxy = Arc::new(Mutex::new(String::new()));
        let seen_proxy_srv = Arc::clone(&seen_proxy);
        let pp_task = tokio::spawn(async move {
            if let Ok((mut stream, _)) = pp_listener.accept().await {
                let mut hdr = [0u8; 15];
                if stream.read_exact(&mut hdr).await.is_ok() {
                    if let Ok(mut g) = seen_proxy_srv.lock() {
                        *g = String::from_utf8_lossy(&hdr).into_owned();
                    }
                    let svc = hyper::service::service_fn(
                        |_req: HttpRequest<hyper::body::Incoming>| async {
                            http::Response::builder()
                                .status(200)
                                .header("content-type", "application/grpc")
                                .header("grpc-status", "16")
                                .body(Full::new(Bytes::new()))
                        },
                    );
                    let _ = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                        .serve_connection(TokioIo::new(stream), svc)
                        .await;
                }
            }
        });

        let mut pp_out = Vec::new();
        let pp_args = OtlpGrpcArgs {
            mode: "cluster".to_string(),
            address: "127.0.0.1".to_string(),
            port: pp_addr.port(),
            release: "ou".to_string(),
            namespace: "prod".to_string(),
            kubectl: "kubectl".to_string(),
            proxy_protocol: true,
            http2_off: false,
        };
        assert_eq!(run_otlp_grpc(&pp_args, &mut pp_out).await, 0);
        let _ = pp_task.await;
        assert_eq!(
            seen_proxy.lock().ok().map(|s| s.clone()).as_deref(),
            Some("PROXY UNKNOWN\r\n")
        );
        assert!(String::from_utf8(pp_out)?.starts_with("ok|otlp-grpc-answers|nginx|"));
        Ok(())
    }

    #[tokio::test]
    async fn external_address_dns_tls_cert_and_reachability_cover_all_outcomes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Loopback, invalid, empty, and non-resolving external addresses
        let mut loop_out = Vec::new();
        let loop_env = |key: &str| match key {
            "HOST" => Some("localhost".to_string()),
            _ => None,
        };
        assert_eq!(
            run_external_address(None, &loop_env, &mut loop_out).await,
            0
        );
        assert!(String::from_utf8(loop_out)?.contains("|host-loopback"));

        let mut inv_out = Vec::new();
        let inv_env = |key: &str| match key {
            "HOST" => Some("https://bad/host".to_string()),
            _ => None,
        };
        assert_eq!(run_external_address(None, &inv_env, &mut inv_out).await, 0);
        assert!(String::from_utf8(inv_out)?.contains("|host-invalid"));

        let mut empty_out = Vec::new();
        let empty_env = |_: &str| None;
        assert_eq!(
            run_external_address(None, &empty_env, &mut empty_out).await,
            0
        );
        assert!(String::from_utf8(empty_out)?.contains("(empty)"));

        // Non-loopback IP with no proof -> address-reach-unchecked
        let mut no_proof_out = Vec::new();
        let ip_env = |key: &str| match key {
            "HOST" => Some("198.51.100.10:8080".to_string()),
            "HTTP_PROTOCOL" => Some("http".to_string()),
            _ => None,
        };
        assert_eq!(
            run_external_address(None, &ip_env, &mut no_proof_out).await,
            0
        );
        let txt = String::from_utf8(no_proof_out)?;
        assert!(txt.contains("HOST|198.51.100.10:8080|http"));
        assert!(txt.contains("|address-reach-unchecked"));

        // DNS check: localhost resolves, .invalid does not
        let mut dns_ok = Vec::new();
        assert!(check_external_dns("localhost", 80, &mut dns_ok).await);
        assert!(String::from_utf8(dns_ok)?.contains("|host-resolves"));

        let mut dns_fail = Vec::new();
        assert!(!check_external_dns("nonexistent.oneuptime.invalid", 80, &mut dns_fail).await);
        assert!(String::from_utf8(dns_fail)?.contains("|host-does-not-resolve"));

        // HTTPS cert check: connection refused -> https-not-answering
        let dead = unused_port().await?;
        let mut https_err = Vec::new();
        check_external_https_cert("127.0.0.1", dead, "https://127.0.0.1", &mut https_err).await;
        assert!(String::from_utf8(https_err)?.contains("|https-not-answering"));

        // HTTPS cert check over real loopback TLS: untrusted self-signed cert
        let (cert_der, key_der) = make_self_signed_cert(
            vec![
                SanType::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST)),
                SanType::IpAddress(IpAddr::V6(Ipv6Addr::LOCALHOST)),
                SanType::DnsName("a.example.com".try_into()?),
                SanType::DnsName("b.example.com".try_into()?),
            ],
            Some("TestOrg"),
            None,
            -86_400,
            86_400 * 100,
        )?;
        let (tls_addr, tls_handle) = spawn_tls_once(cert_der.clone(), key_der).await?;
        let mut untrusted_out = Vec::new();
        check_external_https_cert(
            "127.0.0.1",
            tls_addr.port(),
            "https://127.0.0.1",
            &mut untrusted_out,
        )
        .await;
        let _ = tls_handle.await;
        let utxt = String::from_utf8(untrusted_out)?;
        assert!(utxt.contains("|certificate-untrusted"), "{utxt}");
        assert!(utxt.contains("from TestOrg"), "{utxt}");

        // Real loopback TLS with wrong-name cert (DNS only for other.example.com, connecting to localhost)
        let (wrong_der, wrong_key) = make_self_signed_cert(
            vec![SanType::DnsName("other.example.com".try_into()?)],
            None,
            Some("CN Only Issuer"),
            -86_400,
            86_400 * 100,
        )?;
        let (wrong_addr, wrong_handle) = spawn_tls_once(wrong_der.clone(), wrong_key).await?;
        let mut wrong_out = Vec::new();
        check_external_https_cert(
            "127.0.0.1",
            wrong_addr.port(),
            "https://127.0.0.1",
            &mut wrong_out,
        )
        .await;
        let _ = wrong_handle.await;
        let wtxt = String::from_utf8(wrong_out)?;
        assert!(
            wtxt.contains("|certificate-untrusted") || wtxt.contains("|certificate-wrong-name"),
            "{wtxt}"
        );

        // Direct emit_captured_cert_finding for expired, wrong_name (with & without SANs), expiring (days & hours, short-lived), valid
        let (expired_der, _) = make_self_signed_cert(
            vec![SanType::DnsName("example.com".try_into()?)],
            Some("Expired CA"),
            None,
            -86_400 * 20,
            -86_400 * 2,
        )?;
        let mut exp_out = Vec::new();
        emit_captured_cert_finding(
            "example.com",
            &CapturedCert {
                leaf_der: expired_der,
                authorized: false,
                reason: "expired".to_string(),
                wrong_name: false,
            },
            &mut exp_out,
        );
        assert!(String::from_utf8(exp_out)?.contains("|certificate-expired"));

        let mut wn_out = Vec::new();
        emit_captured_cert_finding(
            "example.com",
            &CapturedCert {
                leaf_der: wrong_der,
                authorized: false,
                reason: "NotValidForName".to_string(),
                wrong_name: true,
            },
            &mut wn_out,
        );
        let wntxt = String::from_utf8(wn_out)?;
        assert!(wntxt.contains("|certificate-wrong-name") && wntxt.contains("CN Only Issuer"));

        let (no_san_der, _) = make_self_signed_cert(vec![], None, None, -86_400, 86_400 * 90)?;
        let mut wn_empty_out = Vec::new();
        emit_captured_cert_finding(
            "example.com",
            &CapturedCert {
                leaf_der: no_san_der,
                authorized: false,
                reason: "NotValidForName".to_string(),
                wrong_name: true,
            },
            &mut wn_empty_out,
        );
        assert!(String::from_utf8(wn_empty_out)?.contains("no host name"));

        // Expiring in days (standard 90-day cert, 5 days left)
        let (exp_days_der, _) = make_self_signed_cert(
            vec![SanType::DnsName("example.com".try_into()?)],
            Some("LetsEncrypt"),
            None,
            -86_400 * 85,
            86_400 * 5 + 3600,
        )?;
        let mut ed_out = Vec::new();
        emit_captured_cert_finding(
            "example.com",
            &CapturedCert {
                leaf_der: exp_days_der,
                authorized: true,
                reason: String::new(),
                wrong_name: false,
            },
            &mut ed_out,
        );
        let edtxt = String::from_utf8(ed_out)?;
        assert!(edtxt.contains("|certificate-expiring") && edtxt.contains("days"));

        // Expiring in hours (short-lived 6-day cert, 5 hours left)
        let (exp_hrs_der, _) = make_self_signed_cert(
            vec![SanType::DnsName("example.com".try_into()?)],
            Some("ShortCA"),
            None,
            -86_400 * 5,
            5 * 3600 + 60,
        )?;
        let mut eh_out = Vec::new();
        emit_captured_cert_finding(
            "example.com",
            &CapturedCert {
                leaf_der: exp_hrs_der,
                authorized: true,
                reason: String::new(),
                wrong_name: false,
            },
            &mut eh_out,
        );
        let ehtxt = String::from_utf8(eh_out)?;
        assert!(ehtxt.contains("|certificate-expiring") && ehtxt.contains("hours"));

        // Valid authorized cert
        let mut val_out = Vec::new();
        emit_captured_cert_finding(
            "127.0.0.1",
            &CapturedCert {
                leaf_der: cert_der,
                authorized: true,
                reason: String::new(),
                wrong_name: false,
            },
            &mut val_out,
        );
        let valtxt = String::from_utf8(val_out)?;
        assert!(valtxt.contains("|certificate-valid") && valtxt.contains("and 1 more"));

        // Reachability checks against loopback HTTP server
        let proof = format!("{}.{}", "a".repeat(32), "b".repeat(64));
        let path = format!("/status-page-api/custom-domain-readiness/{proof}");

        // 1. Connection refused
        let mut r_err = Vec::new();
        check_external_reachability(
            "example.com",
            "http",
            &format!("http://127.0.0.1:{dead}"),
            &proof,
            &mut r_err,
        )
        .await;
        assert!(String::from_utf8(r_err)?.contains("|address-unreachable-from-cluster"));

        // 2. Non-200 status -> address-not-this-oneuptime
        let r_404 =
            spawn_http(Router::new().route(&path, get(|| async { StatusCode::NOT_FOUND }))).await?;
        let mut out_404 = Vec::new();
        check_external_reachability(
            "example.com",
            "http",
            &format!("http://127.0.0.1:{}", r_404.port()),
            &proof,
            &mut out_404,
        )
        .await;
        assert!(String::from_utf8(out_404)?.contains("|address-not-this-oneuptime"));

        // 3. 200 matching host
        let r_ok = spawn_http(Router::new().route(
            &path,
            get(|| async {
                (
                    StatusCode::OK,
                    serde_json::json!({"request": {"host": "example.com.", "isHttps": true}})
                        .to_string(),
                )
            }),
        ))
        .await?;
        let mut out_ok = Vec::new();
        check_external_reachability(
            "example.com",
            "https",
            &format!("http://127.0.0.1:{}", r_ok.port()),
            &proof,
            &mut out_ok,
        )
        .await;
        let ok_txt = String::from_utf8(out_ok)?;
        assert!(ok_txt.contains("|address-reaches") && !ok_txt.contains("proxy-rewrites-host"));

        // 4. 200 host rewritten to localhost -> warn|proxy-rewrites-host + https isHttps:false -> warn|proxy-drops-forwarded-proto
        let r_rw_warn = spawn_http(Router::new().route(
            &path,
            get(|| async {
                (
                    StatusCode::OK,
                    serde_json::json!({"request": {"host": "localhost", "isHttps": false}})
                        .to_string(),
                )
            }),
        ))
        .await?;
        let mut out_rw_warn = Vec::new();
        check_external_reachability(
            "example.com",
            "https",
            &format!("http://127.0.0.1:{}", r_rw_warn.port()),
            &proof,
            &mut out_rw_warn,
        )
        .await;
        let rw_warn_txt = String::from_utf8(out_rw_warn)?;
        assert!(
            rw_warn_txt.contains("warn|Address|") && rw_warn_txt.contains("|proxy-rewrites-host")
        );
        assert!(rw_warn_txt.contains("|proxy-drops-forwarded-proto"));

        // 5. 200 host empty -> fix|proxy-rewrites-host with "no host name it could read"
        let r_rw_fix = spawn_http(Router::new().route(
            &path,
            get(|| async {
                (
                    StatusCode::OK,
                    serde_json::json!({"request": {"host": "", "isHttps": true}}).to_string(),
                )
            }),
        ))
        .await?;
        let mut out_rw_fix = Vec::new();
        check_external_reachability(
            "example.com",
            "http",
            &format!("http://127.0.0.1:{}", r_rw_fix.port()),
            &proof,
            &mut out_rw_fix,
        )
        .await;
        let rw_fix_txt = String::from_utf8(out_rw_fix)?;
        assert!(
            rw_fix_txt.contains("fix|Address|")
                && rw_fix_txt.contains("with no host name it could read")
        );

        // 6. Unresolvable DNS + unreachable reachability + abrupt TCP close on ask_otlp_grpc
        let mut out_dns = Vec::new();
        assert!(!check_external_dns("nonexistent.invalid.", 443, &mut out_dns).await);
        assert!(String::from_utf8(out_dns)?.contains("host-does-not-resolve"));

        let mut out_unreach = Vec::new();
        check_external_reachability(
            "127.0.0.1",
            "http",
            "http://127.0.0.1:1",
            &proof,
            &mut out_unreach,
        )
        .await;
        assert!(String::from_utf8(out_unreach)?.contains("address-unreachable-from-cluster"));

        let drop_listener = TcpListener::bind("127.0.0.1:0").await?;
        let drop_port = drop_listener.local_addr()?.port();
        let drop_task = tokio::spawn(async move {
            if let Ok((stream, _)) = drop_listener.accept().await {
                drop(stream);
            }
        });
        let dropped = ask_otlp_grpc("127.0.0.1", drop_port, false).await;
        assert!(dropped.error.is_some());
        drop_task.abort();
        Ok(())
    }
}
