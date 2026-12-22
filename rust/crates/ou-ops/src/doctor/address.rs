//! Public address reachability, proxy header checks (`Doctor.js::addressFindings`,
//! `proxyFindings`), server-side address check (`DoctorAddressCheck.js`),
//! TLS certificate inspection & CoreSSL logs (`Doctor.js::certificateFindings`),
//! and Docker Compose OTLP over gRPC checks (`OtlpGrpcCheck.js`).

use std::io::ErrorKind;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use ou_http_kit::cluster_key::{encode_cluster_key_header_value, CLUSTER_KEY_HEADER};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, DigitallySignedStruct, Error as RustlsError, RootCertStore, SignatureScheme,
};
use serde_json::Value;
use tokio::net::TcpStream;
use tokio::task::JoinSet;
use tokio_rustls::TlsConnector;
use x509_parser::prelude::{FromDer, X509Certificate};

use super::config_checks::{split_host, DOCS_URL};
use super::finding::{Finding, Level};
use super::server::{answer_of, server_fix_of, server_guide_of};
use super::services::log_lines_of;
use crate::console::listed;
use crate::http::{ask, Asked, Request};
use crate::in_container_diagnose::OtlpGrpcAnswer;
use crate::ingress::ingress_of;
use crate::settings::{is_placeholder_value, Settings};
use crate::CONFIG_FILE;

/// Endpoint for server-side proxy/WebSocket/body-size/gRPC checks (`ADDRESS_CHECK_PATH`).
pub const ADDRESS_CHECK_PATH: &str = "/api/admin/health/address-check";
/// Timeout for [`ADDRESS_CHECK_PATH`] (`ADDRESS_CHECK_TIMEOUT_MS`).
pub const ADDRESS_CHECK_TIMEOUT: Duration = Duration::from_secs(60);
/// Days before expiry when a 90-day certificate warns (`CERTIFICATE_WARN_DAYS`).
pub const CERTIFICATE_WARN_DAYS: i64 = 14;
/// TLS handshake timeout (`TLS_TIMEOUT_MS`).
pub const TLS_TIMEOUT: Duration = Duration::from_secs(10);
/// RFC 8305 connection attempt stagger across multiple resolved addresses
/// (matching Node's `net.autoSelectFamilyAttemptTimeout` of 250ms).
const HAPPY_EYEBALLS_DELAY: Duration = Duration::from_millis(250);
/// Compose OTLP gRPC setting name.
pub const OTLP_GRPC_SETTING: &str = "ONEUPTIME_OTLP_GRPC_PORT";
const OTLP_GRPC_DOCS_URL: &str =
    "https://oneuptime.com/docs/installation/docker-compose#send-otlp-over-grpc";
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const INGRESS_OWN_NAMES: [&str; 2] = ["localhost", "ingress"];

/// Whether `host` is empty, loopback, or a wildcard listen address (`isLoopbackOrEmpty`).
pub fn is_loopback_or_empty(host: &str) -> bool {
    let (hostname, _) = split_host(host);
    let lower = hostname.to_ascii_lowercase();
    lower.is_empty()
        || matches!(
            lower.as_str(),
            "localhost" | "127.0.0.1" | "::1" | "[::1]" | "0.0.0.0" | "::" | "[::]"
        )
}

/// `Doctor.js::addressFindings`: whether `HOST` reaches this OneUptime via
/// `GET <publicUrl>/status-page-api/custom-domain-readiness/<proof>`.
pub fn address_findings(public_url: &str, response: &Asked) -> Vec<Finding> {
    match response {
        Ok(answer) if answer.status == 200 => vec![Finding::ok(
            "address-reaches",
            format!("{public_url} reaches this OneUptime."),
        )],
        Ok(_) => vec![Finding::fix(
            "address-not-this-oneuptime",
            format!(
                "{public_url} answers ({}), but not as this OneUptime, so people who open it do not reach this server.",
                answer_of(Some(response))
            ),
            "Point HOST's DNS record at this server. If a proxy is in front, have it pass every request on to OneUptime, with the host name the browser asked for.",
        )],
        Err(_) => vec![Finding::warn(
            "address-unreachable-from-server",
            format!(
                "This server could not open {public_url} ({}).",
                answer_of(Some(response))
            ),
            "If people can open it from elsewhere, nothing is wrong: some networks do not let a server reach its own public address. If they cannot, point HOST's DNS record at this server and open ports 80 and 443 in its firewall.",
        )],
    }
}

fn comparable_hostname(hostname: &str) -> String {
    let trimmed = hostname.trim().to_ascii_lowercase();
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&trimmed);
    unbracketed
        .strip_suffix('.')
        .unwrap_or(unbracketed)
        .to_string()
}

/// `Doctor.js::proxyFindings`: checks whether a reverse proxy rewrote `Host` or
/// dropped `X-Forwarded-Proto` based on `response.json.request`.
pub fn proxy_findings(public_url: &str, host: &str, response: &Asked) -> Vec<Finding> {
    let Ok(answer) = response else {
        return Vec::new();
    };
    if answer.status != 200 {
        return Vec::new();
    }
    let Some(seen) = answer
        .json
        .as_ref()
        .and_then(|j| j.get("request"))
        .filter(|v| v.is_object())
    else {
        return Vec::new();
    };

    let proxy_guide = format!("{DOCS_URL}#use-your-own-reverse-proxy");
    let expected = comparable_hostname(&split_host(host).0);
    let reached = seen
        .get("host")
        .and_then(Value::as_str)
        .map(comparable_hostname)
        .unwrap_or_default();
    let host_fix = "Have the proxy pass on the Host header the browser sent: Caddy and Traefik do unless told otherwise, Nginx with proxy_set_header Host $host; and Apache with ProxyPreserveHost On. A cloud load balancer passes it on.";

    let mut findings = Vec::new();
    if reached != expected {
        let as_text = if reached.is_empty() {
            "with no host name it could read".to_string()
        } else {
            format!("as {reached}")
        };
        if INGRESS_OWN_NAMES.contains(&reached.as_str()) {
            findings.push(Finding::warn(
                "proxy-rewrites-host",
                format!(
                    "A proxy in front of OneUptime changes the host name: a request to {public_url} reached OneUptime {as_text}. The dashboard still opens, but status pages and dashboards on their own domains cannot be served through this proxy."
                ),
                format!("{host_fix} See {proxy_guide}"),
            ));
        } else {
            findings.push(Finding::fix(
                "proxy-rewrites-host",
                format!(
                    "A proxy in front of OneUptime changes the host name: a request to {public_url} reached OneUptime {as_text}, so people who open {public_url} get \"OneUptime is not set up for this address\", and signing in fails."
                ),
                format!("{host_fix} See {proxy_guide}"),
            ));
        }
    }

    if public_url.starts_with("https:") && seen.get("isHttps") == Some(&Value::Bool(false)) {
        findings.push(Finding::warn(
            "proxy-drops-forwarded-proto",
            format!(
                "A proxy in front of OneUptime drops X-Forwarded-Proto: OneUptime took an HTTPS request to {public_url} for plain HTTP. Links it writes for status pages start with http://, the sign-in cookies of status pages and dashboards on custom domains are not kept on HTTPS, and Twilio's calls to incoming call policies are refused."
            ),
            format!(
                "Have the proxy send X-Forwarded-Proto: https. Caddy, Traefik and cloud load balancers send it; in Nginx add proxy_set_header X-Forwarded-Proto $scheme; See {proxy_guide}"
            ),
        ));
    }

    if findings.is_empty() {
        let https_part = if public_url.starts_with("https:") {
            " and as HTTPS"
        } else {
            ""
        };
        findings.push(Finding::ok(
            "proxy-passes-host",
            format!("Requests to {public_url} reach OneUptime with their host name{https_part}."),
        ));
    }

    findings
}

// ============================================================================
// DoctorAddressCheck.js
// ============================================================================

/// Calls `POST <ingress>/api/admin/health/address-check` with the cluster key.
/// Returns `None` when `ONEUPTIME_SECRET` is empty or a shipped placeholder.
pub async fn ask_address_check(settings: &Settings) -> Option<Asked> {
    let secret = settings.trimmed("ONEUPTIME_SECRET");
    if secret.is_empty() || is_placeholder_value(&secret) {
        return None;
    }
    let ingress = ingress_of(settings);
    let key = encode_cluster_key_header_value(&secret).ok()?;
    let request = Request {
        method: reqwest::Method::POST,
        url: format!("{}{ADDRESS_CHECK_PATH}", ingress.url),
        host: ingress.host,
        headers: vec![(CLUSTER_KEY_HEADER.to_string(), key)],
        body: None,
        limit: 1024 * 1024,
        timeout: ADDRESS_CHECK_TIMEOUT,
        ca: None,
    };
    Some(ask(&request).await)
}

fn step_of<'a>(result: Option<&'a Value>, name: &str) -> Option<&'a Value> {
    result?
        .get("steps")
        .and_then(Value::as_array)?
        .iter()
        .find(|step| step.get("step").and_then(Value::as_str) == Some(name))
}

fn megabytes_of(bytes: f64) -> String {
    let mb = bytes.max(0.0) / 1_000_000.0;
    let rounded = (mb * 10.0).round() / 10.0;
    if (rounded.fract()).abs() < f64::EPSILON {
        format!("{} MB", rounded as i64)
    } else {
        format!("{rounded:.1} MB")
    }
}

fn unreached_words_of(result: Option<&Value>) -> Option<String> {
    let dns = step_of(result, "dns");
    if let Some(dns) = dns.filter(|s| s.get("outcome").and_then(Value::as_str) != Some("ok")) {
        if dns.get("outcome").and_then(Value::as_str) == Some("failed") {
            return Some("the name does not resolve there".to_string());
        }
        let err = dns
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("ETIMEDOUT")
            .to_string();
        return Some(answer_of(Some(&Err(err))));
    }
    let reach = step_of(result, "reach");
    if let Some(reach) = reach.filter(|s| s.get("outcome").and_then(Value::as_str) != Some("ok")) {
        if let Some(status) = reach.get("status").and_then(Value::as_u64) {
            if status > 0 {
                return Some(format!("HTTP {status}, not this OneUptime"));
            }
        }
        let err = reach
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("ERROR")
            .to_string();
        return Some(answer_of(Some(&Err(err))));
    }
    None
}

/// `DoctorAddressCheck.js::addressCheckFindings`.
pub fn address_check_findings(response: Option<&Asked>, public_url: &str) -> Vec<Finding> {
    let Some(response) = response else {
        return Vec::new();
    };
    if let Ok(ans) = response {
        if matches!(ans.status, 400 | 401 | 404) {
            return Vec::new();
        }
    }
    let answer_json = match response {
        Ok(ans) if ans.status == 200 => ans.json.as_ref().filter(|v| v.is_object()),
        _ => None,
    };
    let Some(answer) = answer_json else {
        return vec![Finding::note(
            "address-check-unanswered",
            format!(
                "What the proxy in front of OneUptime lets through to {public_url} was not checked: OneUptime did not finish the check ({}).",
                answer_of(Some(response))
            ),
        )];
    };

    let result = answer.get("result").filter(|v| v.is_object());
    let address = result
        .and_then(|r| r.get("address"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(public_url);

    let mut findings = Vec::new();
    let mut notes = Vec::new();

    if let Some(list) = answer.get("findings").and_then(Value::as_array) {
        for entry in list {
            let Some(sentence) = entry
                .get("sentence")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let level = match entry.get("level").and_then(Value::as_str) {
                Some("fix") => Level::Fix,
                Some("warn") => Level::Warn,
                Some("info") => Level::Note,
                _ => continue,
            };
            let is_info = level == Level::Note;
            let fix = if is_info {
                None
            } else {
                server_fix_of(entry, Some(public_url))
            };
            let guide = server_guide_of(entry, fix.as_deref());
            let title = entry
                .get("title")
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty());
            let id = entry.get("id").and_then(Value::as_str).unwrap_or_default();
            let mut made = Finding::new(
                id,
                level,
                format!(
                    "{}{sentence}",
                    title.map(|t| format!("{t}: ")).unwrap_or_default()
                ),
                fix,
            );
            made.component = title.map(str::to_string);
            made.from_server = true;
            made.sentence = Some(sentence.to_string());
            made.guide = guide;
            if is_info {
                notes.push(made);
            } else {
                findings.push(made);
            }
        }
    }

    if let Some(unreached) = unreached_words_of(result) {
        notes.push(Finding::note(
            "address-check-unreachable",
            format!(
                "What the proxy in front of OneUptime lets through was not checked: from OneUptime's own containers, {address} could not be opened ({unreached})."
            ),
        ));
    }

    let mut passed: Vec<String> = Vec::new();
    for step_name in ["websocket", "request-size", "grpc"] {
        if let Some(step) = step_of(result, step_name)
            .filter(|s| s.get("outcome").and_then(Value::as_str) == Some("ok"))
        {
            match step_name {
                "websocket" => passed.push("WebSocket connections are passed on".to_string()),
                "request-size" => {
                    let bytes = step.get("bytes").and_then(Value::as_f64).unwrap_or(0.0);
                    passed.push(format!("requests of {} get through", megabytes_of(bytes)));
                }
                "grpc" => passed.push("OTLP over gRPC is answered".to_string()),
                _ => {}
            }
        }
    }
    if !passed.is_empty() {
        findings.push(Finding::ok(
            "address-check-passed",
            format!("Through {address}, {}.", listed(&passed)),
        ));
    }

    findings.extend(notes);
    findings
}

// ============================================================================
// TLS Certificate Inspection & CoreSSL Logs
// ============================================================================

/// Outcome of inspecting a host's TLS certificate (`Doctor.js::defaultCertificate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CertificateOutcome {
    Presented(CertificateInfo),
    Failed(String),
}

/// Details of a presented leaf certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertificateInfo {
    pub authorized: bool,
    pub authorization_error: Option<String>,
    pub subject: String,
    pub issuer: String,
    pub valid_from: Option<DateTime<Utc>>,
    pub valid_to: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
struct CapturedCert {
    leaf_der: Vec<u8>,
    authorized: bool,
    reason: Option<String>,
}

#[derive(Debug)]
struct InspectingVerifier {
    inner: Arc<WebPkiServerVerifier>,
    captured: Arc<Mutex<Option<CapturedCert>>>,
}

impl ServerCertVerifier for InspectingVerifier {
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
        let (authorized, reason) = match verified {
            Ok(_) => (true, None),
            Err(err) => (false, Some(err.to_string())),
        };
        if let Ok(mut guard) = self.captured.lock() {
            *guard = Some(CapturedCert {
                leaf_der: end_entity.as_ref().to_vec(),
                authorized,
                reason,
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

fn map_connect_error(err: &std::io::Error) -> String {
    match err.kind() {
        ErrorKind::ConnectionRefused => "ECONNREFUSED".to_string(),
        ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted | ErrorKind::UnexpectedEof => {
            "ECONNRESET".to_string()
        }
        ErrorKind::TimedOut => "ETIMEDOUT".to_string(),
        ErrorKind::HostUnreachable => "EHOSTUNREACH".to_string(),
        ErrorKind::NetworkUnreachable => "ENETUNREACH".to_string(),
        _ => {
            let text = err.to_string().to_ascii_lowercase();
            if text.contains("failed to lookup address")
                || text.contains("name or service not known")
                || text.contains("nodename nor servname")
                || text.contains("temporary failure in name resolution")
                || text.contains("no such host")
                || text.contains("dns")
            {
                "ENOTFOUND".to_string()
            } else {
                "ERROR".to_string()
            }
        }
    }
}

/// Deduplicates resolved socket addresses and interleaves address families (RFC 8305 §4)
/// while preserving the OS-preferred first family and relative order within each family.
fn interleave_address_families(addrs: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let mut unique: Vec<SocketAddr> = Vec::with_capacity(addrs.len());
    for addr in addrs {
        if !unique.contains(&addr) {
            unique.push(addr);
        }
    }
    let Some(first) = unique.first().copied() else {
        return unique;
    };
    let first_is_v6 = first.is_ipv6();
    let mut primary = unique
        .iter()
        .copied()
        .filter(|a| a.is_ipv6() == first_is_v6);
    let mut secondary = unique
        .iter()
        .copied()
        .filter(|a| a.is_ipv6() != first_is_v6);
    let mut ordered = Vec::with_capacity(unique.len());
    loop {
        let p = primary.next();
        let s = secondary.next();
        if let Some(addr) = p {
            ordered.push(addr);
        }
        if let Some(addr) = s {
            ordered.push(addr);
        }
        if p.is_none() && s.is_none() {
            break;
        }
    }
    ordered
}

/// Connects to the first reachable address in `addrs` within `total_timeout`,
/// falling back immediately when an address fails (e.g. `::1` returning `ECONNREFUSED`
/// while `127.0.0.1` is listening) and staggering across slow/blackholed addresses
/// like Node's `tls.connect` (`autoSelectFamily`).
async fn connect_first_reachable(
    addrs: Vec<SocketAddr>,
    total_timeout: Duration,
) -> Result<TcpStream, String> {
    let ordered = interleave_address_families(addrs);
    if ordered.is_empty() {
        return Err("ENOTFOUND".to_string());
    }

    let deadline = tokio::time::Instant::now() + total_timeout;
    let mut in_flight: JoinSet<std::io::Result<TcpStream>> = JoinSet::new();
    let mut next_idx = 0usize;
    let mut last_err: Option<std::io::Error> = None;

    loop {
        if in_flight.is_empty() {
            if let Some(&addr) = ordered.get(next_idx) {
                next_idx += 1;
                in_flight.spawn(TcpStream::connect(addr));
            } else {
                break;
            }
        }

        tokio::select! {
            () = tokio::time::sleep_until(deadline) => {
                return Err("ETIMEDOUT".to_string());
            }
            () = tokio::time::sleep(HAPPY_EYEBALLS_DELAY), if next_idx < ordered.len() => {
                if let Some(&addr) = ordered.get(next_idx) {
                    next_idx += 1;
                    in_flight.spawn(TcpStream::connect(addr));
                }
            }
            Some(joined) = in_flight.join_next() => {
                match joined {
                    Ok(Ok(stream)) => return Ok(stream),
                    Ok(Err(err)) => last_err = Some(err),
                    Err(_) => {}
                }
            }
        }
    }

    Err(last_err.map_or_else(|| "ERROR".to_string(), |err| map_connect_error(&err)))
}

/// Connects via TLS to `hostname:port`, trusting public roots plus any PEM CAs in
/// `trusted_ca_pem`, and inspects the presented peer certificate without failing on
/// untrusted certs (`Doctor.js::defaultCertificate`).
pub async fn inspect_certificate(
    hostname: &str,
    port: u16,
    trusted_ca_pem: Option<&str>,
) -> CertificateOutcome {
    let addrs: Vec<SocketAddr> =
        match tokio::time::timeout(TLS_TIMEOUT, tokio::net::lookup_host((hostname, port))).await {
            Ok(Ok(addrs)) => addrs.collect(),
            Ok(Err(err)) => return CertificateOutcome::Failed(map_connect_error(&err)),
            Err(_) => return CertificateOutcome::Failed("ETIMEDOUT".to_string()),
        };
    if addrs.is_empty() {
        return CertificateOutcome::Failed("ENOTFOUND".to_string());
    }
    inspect_certificate_at(hostname, addrs, trusted_ca_pem).await
}

async fn inspect_certificate_at(
    hostname: &str,
    addrs: Vec<SocketAddr>,
    trusted_ca_pem: Option<&str>,
) -> CertificateOutcome {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let native = rustls_native_certs::load_native_certs();
    for cert in native.certs {
        let _ = roots.add(cert);
    }
    if let Some(pem) = trusted_ca_pem {
        for cert in CertificateDer::pem_slice_iter(pem.as_bytes()).flatten() {
            let _ = roots.add(cert);
        }
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let Ok(inner) =
        WebPkiServerVerifier::builder_with_provider(Arc::new(roots), Arc::clone(&provider)).build()
    else {
        return CertificateOutcome::Failed("ERROR".to_string());
    };
    let captured = Arc::new(Mutex::new(None));
    let verifier = Arc::new(InspectingVerifier {
        inner,
        captured: Arc::clone(&captured),
    });
    let Ok(builder) =
        ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions()
    else {
        return CertificateOutcome::Failed("ERROR".to_string());
    };
    let config = builder
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(config));
    let Ok(server_name) = ServerName::try_from(hostname.to_string()) else {
        return CertificateOutcome::Failed("EINVAL".to_string());
    };

    let stream = match connect_first_reachable(addrs, TLS_TIMEOUT).await {
        Ok(s) => s,
        Err(code) => return CertificateOutcome::Failed(code),
    };

    let handshake = tokio::time::timeout(TLS_TIMEOUT, connector.connect(server_name, stream)).await;
    match handshake {
        Ok(Ok(_tls)) => {}
        Ok(Err(err)) => return CertificateOutcome::Failed(map_connect_error(&err)),
        Err(_) => return CertificateOutcome::Failed("ETIMEDOUT".to_string()),
    }

    let Some(cert) = captured.lock().ok().and_then(|g| g.clone()) else {
        return CertificateOutcome::Failed("ERROR".to_string());
    };

    let parsed = X509Certificate::from_der(&cert.leaf_der)
        .ok()
        .map(|(_, c)| c);
    let (subject, issuer, valid_from, valid_to) = match parsed {
        Some(c) => {
            let subject = c
                .subject()
                .iter_organization()
                .next()
                .or_else(|| c.subject().iter_common_name().next())
                .and_then(|a| a.as_str().ok())
                .unwrap_or_default()
                .to_string();
            let issuer = c
                .issuer()
                .iter_organization()
                .next()
                .or_else(|| c.issuer().iter_common_name().next())
                .and_then(|a| a.as_str().ok())
                .unwrap_or_default()
                .to_string();
            let valid_from = Utc
                .timestamp_opt(c.validity().not_before.timestamp(), 0)
                .single();
            let valid_to = Utc
                .timestamp_opt(c.validity().not_after.timestamp(), 0)
                .single();
            (subject, issuer, valid_from, valid_to)
        }
        None => (String::new(), String::new(), None, None),
    };

    CertificateOutcome::Presented(CertificateInfo {
        authorized: cert.authorized,
        authorization_error: cert.reason,
        subject,
        issuer,
        valid_from,
        valid_to,
    })
}

/// Extracts up to the last 6 `CoreSSL` lines (with 2 immediate continuation lines each)
/// from app container logs (`Doctor.js::coreSslLogLinesOf`).
pub fn core_ssl_log_lines_of(output: &str, limit: usize) -> Vec<String> {
    let all = log_lines_of(output, if limit == 0 { 2000 } else { limit });
    let mut collected: Vec<String> = Vec::new();
    let mut follow_remaining = 0usize;
    for line in all {
        if line.contains("CoreSSL") {
            collected.push(line);
            follow_remaining = 2;
        } else if follow_remaining > 0 {
            collected.push(line);
            follow_remaining -= 1;
        }
    }
    let start = collected.len().saturating_sub(6);
    collected[start..].to_vec()
}

/// Extracts the reason from the last `CoreSSL` provisioning failure line (`coreSslReasonOf`).
pub fn core_ssl_reason_of(ssl_log: &[String]) -> Option<String> {
    const NEEDLE: &str = "failed to provision SSL for ";
    for line in ssl_log.iter().rev() {
        if !line.contains("CoreSSL") {
            continue;
        }
        let Some(pos) = line.find(NEEDLE) else {
            continue;
        };
        let rest = &line[pos + NEEDLE.len()..];
        let Some((_, reason)) = rest.split_once(": ") else {
            continue;
        };
        let trimmed = reason.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

/// `Doctor.js::certificateFindings`.
pub fn certificate_findings(
    hostname: &str,
    certificate: &CertificateOutcome,
    now: DateTime<Utc>,
    ssl_log: &[String],
    directory_url: &str,
    dns_provider: &str,
) -> Vec<Finding> {
    let directory_url = directory_url.trim();
    let dns_provider = dns_provider.trim();
    let dns_provider_title = match dns_provider.to_ascii_lowercase().as_str() {
        "cloudflare" => "Cloudflare",
        "route53" => "Amazon Route 53",
        _ => dns_provider,
    };
    let authority = if directory_url.is_empty() {
        "Let's Encrypt"
    } else {
        "the ACME server"
    };
    let log_fix = if core_ssl_reason_of(ssl_log).is_some() {
        format!(
            "Do what the app's last CoreSSL line above says: it gives {} own reason, and the next step.",
            if !directory_url.is_empty() || !dns_provider.is_empty() {
                "the order's"
            } else {
                "Let's Encrypt's"
            }
        )
    } else if !dns_provider.is_empty() {
        format!(
            "Check that the ACME_DNS_ settings in {CONFIG_FILE} may add TXT records to HOST's zone through {dns_provider_title}, so {authority} can check the domain over DNS."
        )
    } else {
        format!(
            "Check that HOST's DNS record points at this server and port 80 is open to {}, so {authority} can check the domain.",
            if directory_url.is_empty() {
                "the internet"
            } else {
                "the ACME server"
            }
        )
    };

    let cert = match certificate {
        CertificateOutcome::Failed(code) => {
            let mut entry = Finding::fix(
                "https-not-answering",
                format!(
                    "PROVISION_SSL=true, but {hostname} does not answer over HTTPS on port 443 ({}).",
                    answer_of(Some(&Err(code.clone())))
                ),
                log_fix,
            );
            entry.details = ssl_log.to_vec();
            return vec![entry];
        }
        CertificateOutcome::Presented(info) => info,
    };

    if !cert.authorized {
        let auth_err = cert
            .authorization_error
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("not trusted");
        let suffix = if ssl_log.is_empty() {
            ""
        } else {
            " The app's last lines about it:"
        };
        let mut entry = Finding::fix(
            "certificate-not-issued",
            format!(
                "The certificate for {hostname} is not issued yet: browsers warn about the one the ingress serves now ({auth_err}).{suffix}"
            ),
            log_fix,
        );
        entry.details = ssl_log.to_vec();
        return vec![entry];
    }

    let Some(valid_to) = cert.valid_to else {
        return Vec::new();
    };

    let ms_left = valid_to.timestamp_millis() - now.timestamp_millis();
    let days_left = ms_left.div_euclid(DAY_MS);
    let when = valid_to.format("%Y-%m-%d").to_string();

    let lifetime_ms = cert.valid_from.map_or(0, |from| {
        valid_to.timestamp_millis() - from.timestamp_millis()
    });
    let warn_ms = if lifetime_ms > 0 && lifetime_ms < 89 * DAY_MS {
        (CERTIFICATE_WARN_DAYS as f64 * DAY_MS as f64)
            * (lifetime_ms as f64 / (90.0 * DAY_MS as f64))
    } else {
        (CERTIFICATE_WARN_DAYS * DAY_MS) as f64
    };

    if days_left < 0 {
        let mut entry = Finding::fix(
            "certificate-expired",
            format!("The certificate for {hostname} expired on {when}."),
            log_fix,
        );
        entry.details = ssl_log.to_vec();
        return vec![entry];
    }

    if (ms_left as f64) < warn_ms {
        let remaining = if days_left >= 1 {
            format!("{days_left} days")
        } else {
            format!("{} hours", ms_left.div_euclid(60 * 60 * 1000))
        };
        let mut entry = Finding::warn(
            "certificate-expiring",
            format!(
                "The certificate for {hostname} expires on {when}, in {remaining}, and has not been renewed yet."
            ),
            log_fix,
        );
        entry.details = ssl_log.to_vec();
        return vec![entry];
    }

    let from_issuer = if cert.issuer.is_empty() {
        String::new()
    } else {
        format!(", from {},", cert.issuer)
    };
    vec![Finding::ok(
        "certificate-valid",
        format!("The certificate for {hostname}{from_issuer} is valid until {when}."),
    )]
}

// ============================================================================
// OtlpGrpcCheck.js (Docker Compose)
// ============================================================================

/// Target for Docker Compose OTLP over gRPC check (`otlpGrpcTargetOf`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtlpGrpcTarget {
    pub address: String,
    pub port: u16,
    pub value: String,
}

fn is_off_flag(value: &str) -> bool {
    let cleaned: String = value
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    matches!(cleaned.as_str(), "off" | "false" | "no" | "0")
}

/// Parses `ONEUPTIME_OTLP_GRPC_PORT` into a connectable `(address, port)` target.
pub fn otlp_grpc_target_of(settings: &Settings) -> Option<OtlpGrpcTarget> {
    let value = settings.trimmed(OTLP_GRPC_SETTING);
    if value.is_empty() {
        return None;
    }
    let (raw_addr, port_str) = match value.rfind(':') {
        Some(colon) => (&value[..colon], &value[colon + 1..]),
        None => ("", value.as_str()),
    };
    if !(1..=5).contains(&port_str.len()) || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u16 = port_str.parse().ok()?;
    if port == 0 {
        return None;
    }
    let bare = raw_addr
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(raw_addr);
    let address = if bare.is_empty() || bare == "0.0.0.0" || bare == "::" {
        "127.0.0.1".to_string()
    } else {
        bare.to_string()
    };
    Some(OtlpGrpcTarget {
        address,
        port,
        value,
    })
}

fn describe_otlp_target(target: &OtlpGrpcTarget) -> String {
    if target.address.contains(':') {
        format!("[{}]:{}", target.address, target.port)
    } else {
        format!("{}:{}", target.address, target.port)
    }
}

fn grpc_status_of(code: &str) -> String {
    let name = match code.trim().parse::<u32>().ok() {
        Some(0) => Some("OK"),
        Some(3) => Some("INVALID_ARGUMENT"),
        Some(7) => Some("PERMISSION_DENIED"),
        Some(8) => Some("RESOURCE_EXHAUSTED"),
        Some(12) => Some("UNIMPLEMENTED"),
        Some(13) => Some("INTERNAL"),
        Some(14) => Some("UNAVAILABLE"),
        Some(16) => Some("UNAUTHENTICATED"),
        _ => None,
    };
    match name {
        Some(label) => format!("{code} {label}"),
        None => code.to_string(),
    }
}

/// `OtlpGrpcCheck.js::otlpGrpcFindings` for Docker Compose.
pub fn otlp_grpc_findings(settings: &Settings, answer: &OtlpGrpcAnswer) -> Vec<Finding> {
    let Some(target) = otlp_grpc_target_of(settings) else {
        return Vec::new();
    };
    let where_str = describe_otlp_target(&target);
    let http2_off = is_off_flag(&settings.trimmed("NGINX_HTTP2"));

    if let Some(grpc) = answer.grpc_status.as_deref() {
        return vec![Finding::ok(
            "otlp-grpc-answers",
            format!(
                "OneUptime takes OTLP over gRPC without TLS at {where_str} ({OTLP_GRPC_SETTING}): its telemetry ingest answered a call there with grpc-status {}.",
                grpc_status_of(grpc)
            ),
        )];
    }

    if http2_off {
        return vec![Finding::warn(
            "otlp-grpc-http2-off",
            format!(
                "{OTLP_GRPC_SETTING} publishes OTLP over gRPC at {where_str}, but NGINX_HTTP2=off in {CONFIG_FILE} turns HTTP/2 off there, and gRPC runs over HTTP/2 only: exporters that send OTLP over gRPC get nothing through."
            ),
            format!(
                "Remove NGINX_HTTP2=off from {CONFIG_FILE} once you have upgraded past the nginx issue it was set for, then run npm start. Or leave {OTLP_GRPC_SETTING} empty to close the port. See {OTLP_GRPC_DOCS_URL}"
            ),
        )];
    }

    if let Some(status) = answer.http_status {
        if matches!(status, 502..=504) {
            return vec![Finding::warn(
                "otlp-grpc-ingest-down",
                format!(
                    "The ingress answers OTLP over gRPC at {where_str} ({OTLP_GRPC_SETTING}), but the telemetry ingest behind it does not (HTTP {status}): telemetry sent over gRPC is lost."
                ),
                "Check that the app is running (docker compose ps app), and read its log for the reason: docker compose logs app.",
            )];
        }
        return vec![Finding::warn(
            "otlp-grpc-port-taken",
            format!(
                "Something answers at {where_str} ({OTLP_GRPC_SETTING}) with HTTP {status} and no grpc-status, so it is not OneUptime's OTLP over gRPC port: exporters that send there get nothing through."
            ),
            format!(
                "Check what listens on port {} of this server, then run npm start. See {OTLP_GRPC_DOCS_URL}",
                target.port
            ),
        )];
    }

    let err = answer.error.as_deref().unwrap_or("no answer");
    vec![Finding::warn(
        "otlp-grpc-unreachable",
        format!(
            "Nothing answers OTLP over gRPC at {where_str}, which {OTLP_GRPC_SETTING} publishes ({err}): exporters that send OTLP over gRPC get nothing through."
        ),
        format!(
            "Run npm start, which publishes the port, then check that the ingress is running: docker compose ps ingress. To close the port instead, leave {OTLP_GRPC_SETTING} empty in {CONFIG_FILE}. See {OTLP_GRPC_DOCS_URL}"
        ),
    )]
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
    use std::sync::Arc;
    use std::time::Duration;

    use rcgen::{
        BasicConstraints, CertificateParams, DistinguishedName, DnType, IsCa, Issuer, KeyPair,
        SanType,
    };
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    use super::{
        connect_first_reachable, inspect_certificate_at, interleave_address_families,
        CertificateOutcome, TLS_TIMEOUT,
    };

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    async fn unused_loopback_v4_addr() -> Result<SocketAddr, std::io::Error> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let addr = listener.local_addr()?;
        drop(listener);
        Ok(addr)
    }

    #[test]
    fn interleave_address_families_alternates_and_deduplicates() {
        let v6_a = SocketAddr::from((Ipv6Addr::LOCALHOST, 443));
        let v6_b = SocketAddr::from((Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1), 443));
        let v4_a = SocketAddr::from((Ipv4Addr::LOCALHOST, 443));
        let v4_b = SocketAddr::from((Ipv4Addr::new(127, 0, 0, 2), 443));

        assert_eq!(
            interleave_address_families(vec![v6_a, v6_b, v4_a, v4_b, v6_a]),
            vec![v6_a, v4_a, v6_b, v4_b]
        );
        assert_eq!(
            interleave_address_families(vec![v4_a, v4_b]),
            vec![v4_a, v4_b]
        );
        assert!(interleave_address_families(Vec::new()).is_empty());
    }

    #[tokio::test]
    async fn connect_first_reachable_falls_back_past_refused_address() -> TestResult {
        let live_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let live_addr = live_listener.local_addr()?;
        let dead_v4 = unused_loopback_v4_addr().await?;
        // Include an IPv6 loopback entry on the live port (which nothing listens on) first,
        // matching dual-stack hosts where `localhost` resolves `[::1, 127.0.0.1]`.
        let dead_v6 = SocketAddr::from((Ipv6Addr::LOCALHOST, live_addr.port()));

        let accept_task = tokio::spawn(async move { live_listener.accept().await });
        let stream =
            connect_first_reachable(vec![dead_v6, dead_v4, live_addr], Duration::from_secs(5))
                .await
                .map_err(|code| format!("expected fallback connect to succeed, got {code}"))?;
        assert_eq!(stream.peer_addr()?, live_addr);
        let _ = accept_task.await??;
        Ok(())
    }

    #[tokio::test]
    async fn connect_first_reachable_reports_enotfound_and_econnrefused() -> TestResult {
        assert_eq!(
            connect_first_reachable(Vec::new(), TLS_TIMEOUT)
                .await
                .err()
                .as_deref(),
            Some("ENOTFOUND")
        );
        let dead_a = unused_loopback_v4_addr().await?;
        let dead_b = unused_loopback_v4_addr().await?;
        assert_eq!(
            connect_first_reachable(vec![dead_a, dead_b], Duration::from_secs(5))
                .await
                .err()
                .as_deref(),
            Some("ECONNREFUSED")
        );
        Ok(())
    }

    #[tokio::test]
    async fn inspect_certificate_at_falls_back_from_refused_ipv6_to_ipv4_tls_server() -> TestResult
    {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut ca_params = CertificateParams::default();
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "OneUptime Fallback Test CA");
        ca_params.distinguished_name = dn;
        let ca_key = KeyPair::generate()?;
        let ca_cert = ca_params.self_signed(&ca_key)?;
        let issuer = Issuer::from_params(&ca_params, &ca_key);

        let mut leaf_params = CertificateParams::default();
        leaf_params.subject_alt_names = vec![SanType::DnsName("localhost".try_into()?)];
        let leaf_key = KeyPair::generate()?;
        let leaf_cert = leaf_params.signed_by(&leaf_key, &issuer)?;

        let server_config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(leaf_cert.der().to_vec())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der())),
            )?;
        let acceptor = TlsAcceptor::from(Arc::new(server_config));
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let live_addr = listener.local_addr()?;
        let server_task = tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                let _ = acceptor.accept(stream).await;
            }
        });

        let addrs = vec![
            SocketAddr::from((Ipv6Addr::LOCALHOST, live_addr.port())),
            live_addr,
        ];
        let outcome = inspect_certificate_at("localhost", addrs, Some(&ca_cert.pem())).await;
        server_task.abort();
        match outcome {
            CertificateOutcome::Presented(info) => {
                assert!(info.authorized, "expected trusted cert, got {info:?}");
            }
            other => return Err(format!("expected Presented cert, got {other:?}").into()),
        }
        Ok(())
    }
}
