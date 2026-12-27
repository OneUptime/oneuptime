//! OneUptime Health's TLS certificate check (`tls-certificates`), as the
//! Node release made it (#14399): HOST's certificate OneUptime orders
//! (`InstallationHealthUtil.tlsCertificateFindings`, read by
//! `readPrimaryHostTlsCertificateIssues`) and the certificate people get at
//! HOST, read from the server itself (`servedCertificateFindings`, read by
//! `ServedCertificate.check()`, #12970).
//!
//! The certificate people get is read as a browser reads it: when
//! HTTP_PROTOCOL=https, the server opens HOST - its name and port, 443
//! unless HOST names one - with the name as SNI, takes whatever is served,
//! trusted or not, and says what it is ([`classify`]): the ingress's
//! temporary certificate (issuer O=OneUptime, OU=Ingress), expired, not yet
//! valid, for another name, not trusted (with OpenSSL's reason), expiring
//! soon, or fine. Nothing outside the network is asked: a server that cannot
//! open its own address - hairpin NAT, split DNS - says it could not check,
//! never that the certificate is wrong. What was read is kept ten minutes:
//! OneUptime Health and the job that emails the master admins
//! (`InstanceHealth:EvaluateServedCertificate`) share it.
//!
//! HOST's own certificate is read from `AcmeCertificate`, and its last
//! failed order from the record Node's `CertificateOrderFailures` keeps in
//! Valkey (`CustomDomainCertificateOrderFailure-<name>`), with Let's
//! Encrypt's reason and what OneUptime read in it, which picks HOST's fix.

use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, TimeZone, Utc};
use ou_cache::CacheBackend;
use ou_config::setup::InstallKind;
use ou_config::EnvSource;
use ou_http_kit::{
    connect_to_one_of, node_tls_config_with, tls_failure_code, CertificateCheck,
    PresentedCertificate, TrustRoots,
};
use ou_log_redaction::scrub_secrets_from_message;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use tokio::net::TcpStream;
use x509_parser::extensions::GeneralName;
use x509_parser::x509::AttributeTypeAndValue;

use crate::certificate_order_failures::CertificateOrderFailureCause;
use crate::certificates::is_internal_record_domain;
use crate::health_catalogue::{catalogue, finding, HealthFinding};
use crate::ingress_certificates::strip_port;
use crate::network_check::{io_code, lookup_code};
use crate::status_health::InstallationHealthLevel;
use crate::text::js_trim;

/// The check (`InstallationHealthCheck.TlsCertificates`).
pub const TLS_CERTIFICATES_CHECK: &str = "tls-certificates";
/// HOST's certificate OneUptime orders, as a finding
/// (`InstallationHealthFindingId.TlsCertificateExpiry`): `-<domain>` follows.
pub const TLS_CERTIFICATE_EXPIRY: &str = "tls-certificate-expiry";
/// The certificate people get at HOST, as a finding
/// (`InstallationHealthFindingId.TlsServedCertificate`).
pub const TLS_SERVED_CERTIFICATE: &str = "tls-served-certificate";
/// How long what was read at HOST is kept (`CACHE_TTL_IN_MS`).
pub const SERVED_CERTIFICATE_KEPT_FOR: Duration = Duration::from_secs(10 * 60);
/// How long opening HOST may take (`TIMEOUT_IN_MS`).
pub const SERVED_CERTIFICATE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long before it expires HOST's own certificate is said to expire soon
/// (`GreenlockUtil.DEFAULT_EXPIRY_WARNING_DAYS`).
pub const TLS_EXPIRY_WARNING_DAYS: i64 = 14;
/// Where a failed certificate order is kept, by name
/// (`GlobalCache("CustomDomainCertificateOrderFailure", name)`): the record
/// `ou_domain_core::custom_domains` writes and reads too.
pub const ORDER_FAILURE_KEY_PREFIX: &str = "CustomDomainCertificateOrderFailure-";
/// The lifetime lead times are made for: Let's Encrypt's
/// (`LEAD_TIME_LIFETIME_IN_DAYS`).
pub const LEAD_TIME_LIFETIME_DAYS: i64 = 90;

const DAY_IN_MS: i64 = 24 * 60 * 60 * 1000;
/// Node's reasons for a certificate that is fine but for its dates or name
/// (`DATE_OR_NAME_ERRORS`).
const DATE_OR_NAME_ERRORS: [&str; 2] = ["CERT_HAS_EXPIRED", "ERR_TLS_CERT_ALTNAME_INVALID"];
/// Why a certificate that is not valid yet is not trusted.
const NOT_YET_VALID: &str = "CERT_NOT_YET_VALID";

// ============================================================================
// What this server's settings say
// ============================================================================

/// What the check reads of this server's settings, as the Node release read
/// them as it started (`EnvironmentConfig`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TlsCertificateSettings {
    /// `HOST`, as it is set.
    pub host: String,
    /// `HTTP_PROTOCOL=https`.
    pub is_https: bool,
    /// `PROVISION_SSL=true`: OneUptime orders HOST's certificate.
    pub is_provisioning_ssl: bool,
    /// `SSL_CERTIFICATE_FILE` is set: the ingress serves your own
    /// certificate for HOST (`ServesOwnHostCertificate`, #12971).
    pub serves_own_host_certificate: bool,
    /// `ACME_DNS_PROVIDER` is set: HOST's name is proved in the DNS, so its
    /// certificate says nothing of port 80.
    pub proves_host_over_dns: bool,
    /// The file of certificate authorities of your own it trusts
    /// (`NODE_EXTRA_CA_CERTS`).
    pub trusted_ca_file: Option<String>,
}

impl TlsCertificateSettings {
    /// The settings as `env` has them.
    pub fn from_env(env: &EnvSource) -> Self {
        let mut warnings = Vec::new();
        Self {
            host: env.get("HOST").unwrap_or_default().to_string(),
            is_https: env.parse_exact_choice("HTTP_PROTOCOL", &["http", "https"], &mut warnings)
                == "https",
            is_provisioning_ssl: env.parse_switch("PROVISION_SSL", false, true, &mut warnings),
            serves_own_host_certificate: env
                .get("SSL_CERTIFICATE_FILE")
                .is_some_and(|file| !js_trim(file).is_empty()),
            proves_host_over_dns: env.get_non_empty("ACME_DNS_PROVIDER").is_some(),
            trusted_ca_file: env.get_non_empty("NODE_EXTRA_CA_CERTS"),
        }
    }

    /// HOST without its port, as OneUptime orders its certificate and keeps
    /// its failed orders: trimmed and in lower case, or `""` for none.
    pub fn host_domain(&self) -> String {
        js_trim(strip_port(&js_trim(&self.host).to_lowercase())).to_string()
    }

    /// What a client of this server trusts, as Node's `tls.connect` trusts
    /// it without a `ca`: the web PKI's roots and the certificates of the
    /// file `NODE_EXTRA_CA_CERTS` names.
    pub fn trust_roots(&self) -> TrustRoots {
        TrustRoots::web_pki_and(self.trusted_ca_file.as_deref().map(Path::new)).0
    }
}

// ============================================================================
// The certificate people get at HOST (`ServedCertificate`)
// ============================================================================

/// What the certificate people get at HOST is (`ServedCertificateState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ServedCertificateState {
    /// The ingress's temporary self-signed certificate (O=OneUptime,
    /// OU=Ingress): Let's Encrypt has not issued HOST's yet.
    Placeholder,
    /// One browsers do not trust: self-signed, an unknown authority, a
    /// broken chain, or not valid yet.
    Untrusted,
    /// Trusted, but for another name.
    WrongName,
    /// Fine today, but it expires soon.
    ExpiringSoon,
    /// Expired.
    Expired,
    /// Fine.
    Ok,
    /// The server could not open HOST from inside its own network: nothing
    /// is known about the certificate, which is never a failure.
    Unreachable,
}

impl ServedCertificateState {
    /// How the catalogue names it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Placeholder => "placeholder",
            Self::Untrusted => "untrusted",
            Self::WrongName => "wrong-name",
            Self::ExpiringSoon => "expiring-soon",
            Self::Expired => "expired",
            Self::Ok => "ok",
            Self::Unreachable => "unreachable",
        }
    }
}

/// The certificate people get at HOST, as read (`ServedCertificateFact`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServedCertificateFact {
    /// What it is.
    pub state: ServedCertificateState,
    /// What was opened: HOST's name, and its port when it is not 443.
    pub address: String,
    /// Who issued it, as its issuer names itself: "Let's Encrypt".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer: Option<String>,
    /// When it expires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    /// Whole days left, rounded down.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub days_until_expiry: Option<i64>,
    /// Why it is not trusted (OpenSSL's code, such as
    /// `DEPTH_ZERO_SELF_SIGNED_CERT`), or why it could not be opened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// When it was read.
    pub checked_at: DateTime<Utc>,
    /// The ingress serves your own certificate for HOST: it is renewed
    /// where its files or Secret are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_own_certificate: Option<bool>,
}

impl ServedCertificateFact {
    /// Whether it is your own certificate for HOST.
    pub fn is_own(&self) -> bool {
        self.is_own_certificate == Some(true)
    }
}

/// A time as JavaScript's `toISOString` writes it.
pub fn iso_time(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// What a browser opens for https://HOST: its name and port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServedCertificateTarget {
    /// The name, or the address without brackets.
    pub hostname: String,
    /// The port: 443 unless HOST names one.
    pub port: u16,
}

/// What a browser opens for https://HOST, or `None` when there is nothing to
/// check: HTTP_PROTOCOL is not https, or HOST is empty (`targetOf`).
pub fn target_of(host: &str, is_https: bool) -> Option<ServedCertificateTarget> {
    if !is_https {
        return None;
    }
    let host = js_trim(host).to_lowercase();
    let stripped = strip_port(&host);
    let hostname = js_trim(stripped);
    let hostname = hostname
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(hostname);
    if hostname.is_empty() {
        return None;
    }
    let port = host[stripped.len()..]
        .strip_prefix(':')
        .filter(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|digits| digits.parse::<u64>().ok())
        .filter(|port| (1..65536).contains(port))
        .and_then(|port| u16::try_from(port).ok())
        .unwrap_or(443);
    Some(ServedCertificateTarget {
        hostname: hostname.to_string(),
        port,
    })
}

/// "oneuptime.example.com", or "oneuptime.example.com:8443" off 443; an
/// IPv6 address in brackets (`addressOf`).
pub fn address_of(target: &ServedCertificateTarget) -> String {
    let name = match target.hostname.parse::<IpAddr>() {
        Ok(IpAddr::V6(_)) => format!("[{}]", target.hostname),
        _ => target.hostname.clone(),
    };
    if target.port == 443 {
        name
    } else {
        format!("{name}:{}", target.port)
    }
}

/// What [`classify`] reads of a certificate a server presents (what Node
/// reads of `tls.PeerCertificate`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PeerCertificate {
    /// Its subject's common names.
    pub subject_common_names: Vec<String>,
    /// Its issuer's first organization (`issuer.O`).
    pub issuer_organization: Option<String>,
    /// Its issuer's first organizational unit (`issuer.OU`).
    pub issuer_organizational_unit: Option<String>,
    /// Its issuer's first common name (`issuer.CN`).
    pub issuer_common_name: Option<String>,
    /// The DNS names of its subject alternative names.
    pub dns_names: Vec<String>,
    /// The IP addresses of its subject alternative names.
    pub ip_addresses: Vec<IpAddr>,
    /// When it starts to be valid (`valid_from`).
    pub valid_from: Option<DateTime<Utc>>,
    /// When it expires (`valid_to`).
    pub valid_to: Option<DateTime<Utc>>,
}

impl PeerCertificate {
    /// The certificate `der` is, or `None` when it cannot be read.
    pub fn from_der(der: &[u8]) -> Option<Self> {
        let (_, certificate) = x509_parser::parse_x509_certificate(der).ok()?;
        let first = |values: Vec<String>| values.into_iter().next();
        let issuer = certificate.issuer();
        let mut dns_names = Vec::new();
        let mut ip_addresses = Vec::new();
        if let Ok(Some(names)) = certificate.subject_alternative_name() {
            for name in &names.value.general_names {
                match name {
                    GeneralName::DNSName(dns) => dns_names.push((*dns).to_string()),
                    GeneralName::IPAddress(bytes) => {
                        if let Some(ip) = ip_of(bytes) {
                            ip_addresses.push(ip);
                        }
                    }
                    _ => {}
                }
            }
        }
        let time = |seconds: i64| Utc.timestamp_opt(seconds, 0).single();
        Some(Self {
            subject_common_names: texts(certificate.subject().iter_common_name()),
            issuer_organization: first(texts(issuer.iter_organization())),
            issuer_organizational_unit: first(texts(issuer.iter_organizational_unit())),
            issuer_common_name: first(texts(issuer.iter_common_name())),
            dns_names,
            ip_addresses,
            valid_from: time(certificate.validity().not_before.timestamp()),
            valid_to: time(certificate.validity().not_after.timestamp()),
        })
    }
}

/// The values of a name's attributes, trimmed, in their order: what Node
/// reads as one, or as an array of them.
fn texts<'b, 'a: 'b>(
    attributes: impl Iterator<Item = &'b AttributeTypeAndValue<'a>>,
) -> Vec<String> {
    attributes
        .filter_map(|attribute| attribute.as_str().ok())
        .map(|value| js_trim(value).to_string())
        .collect()
}

/// The address a subject alternative name's octets hold.
fn ip_of(bytes: &[u8]) -> Option<IpAddr> {
    match bytes.len() {
        4 => <[u8; 4]>::try_from(bytes).ok().map(IpAddr::from),
        16 => <[u8; 16]>::try_from(bytes).ok().map(IpAddr::from),
        _ => None,
    }
}

/// A name without its trailing dot (`unfqdn`).
fn unfqdn(name: &str) -> &str {
    name.strip_suffix('.').unwrap_or(name)
}

/// A name's labels, in lower case (`splitHost`).
fn split_host(name: &str) -> Vec<String> {
    unfqdn(name)
        .to_lowercase()
        .split('.')
        .map(str::to_string)
        .collect()
}

/// Whether `pattern`, a name of a certificate, names the host of
/// `host_parts`, wildcards taken as Node's `tls.checkServerIdentity` takes
/// them (`check`).
fn name_matches(host_parts: &[String], pattern: &str) -> bool {
    if pattern.is_empty() {
        return false;
    }
    let pattern_parts = split_host(pattern);
    if host_parts.len() != pattern_parts.len() || pattern_parts.iter().any(String::is_empty) {
        return false;
    }
    // Names in Unicode, blanks and control characters never match.
    if pattern_parts
        .iter()
        .any(|part| part.chars().any(|c| !('\u{21}'..='\u{7f}').contains(&c)))
    {
        return false;
    }
    if (1..host_parts.len()).any(|at| host_parts[at] != pattern_parts[at]) {
        return false;
    }
    let (Some(host_subdomain), Some(pattern_subdomain)) =
        (host_parts.first(), pattern_parts.first())
    else {
        return false;
    };
    let wildcard_parts: Vec<&str> = pattern_subdomain.split('*').collect();
    if wildcard_parts.len() == 1 || pattern_subdomain.contains("xn--") {
        return host_subdomain == pattern_subdomain;
    }
    if wildcard_parts.len() > 2 || pattern_parts.len() <= 2 {
        return false;
    }
    let (prefix, suffix) = (wildcard_parts[0], wildcard_parts[1]);
    prefix.len() + suffix.len() <= host_subdomain.len()
        && host_subdomain.starts_with(prefix)
        && host_subdomain.ends_with(suffix)
}

/// Whether `certificate` is for `hostname`, as Node's
/// `tls.checkServerIdentity` says: an address among its IP addresses; a name
/// among its DNS names, wildcards included, or its common name when it has
/// none.
pub fn names_host(hostname: &str, certificate: &PeerCertificate) -> bool {
    let hostname = unfqdn(hostname);
    if let Ok(ip) = hostname.parse::<IpAddr>() {
        return certificate.ip_addresses.contains(&ip);
    }
    let host_parts = split_host(hostname);
    if !certificate.dns_names.is_empty() {
        return certificate
            .dns_names
            .iter()
            .any(|name| name_matches(&host_parts, name));
    }
    certificate
        .subject_common_names
        .iter()
        .any(|name| name_matches(&host_parts, name))
}

/// The lead time of a certificate that lives less than 90 days: the same
/// share of its life (`CertificateLifetime.leadTimeInMs`, #12984). A
/// certificate that lives about 90 days or more, or whose issue date is not
/// known, has `lead_time_ms` itself.
pub fn certificate_lead_time_ms(
    lead_time_ms: f64,
    issued_at: Option<DateTime<Utc>>,
    expires_at: DateTime<Utc>,
) -> f64 {
    let Some(issued_at) = issued_at else {
        return lead_time_ms;
    };
    let lifetime_ms = (expires_at - issued_at).num_milliseconds() as f64;
    let full_lifetime_ms = (LEAD_TIME_LIFETIME_DAYS * DAY_IN_MS) as f64;
    if lifetime_ms <= 0.0 || lifetime_ms >= full_lifetime_ms - DAY_IN_MS as f64 {
        return lead_time_ms;
    }
    lead_time_ms * (lifetime_ms / full_lifetime_ms)
}

/// How long before it expires the certificate people get is said to expire
/// soon: the catalogue's warning days, or the same share of its life for one
/// that lives less than 90 days (`ServedCertificate.warningLeadInMs`).
pub fn served_warning_lead_ms(valid_from: Option<DateTime<Utc>>, valid_to: DateTime<Utc>) -> f64 {
    let days = catalogue().limits.served_certificate_warning_days;
    certificate_lead_time_ms((days * DAY_IN_MS) as f64, valid_from, valid_to)
}

/// What a certificate served at `hostname` means, worst first: the ingress's
/// temporary one, expired, not valid yet, for another name, not trusted,
/// expiring soon, or fine (`ServedCertificate.classify`). Pure:
/// `authorization_error` is Node's reason it would not trust it
/// (`TLSSocket.authorizationError`), or `None`.
pub fn classify(
    hostname: &str,
    address: &str,
    certificate: &PeerCertificate,
    authorization_error: Option<&str>,
    now: DateTime<Utc>,
) -> ServedCertificateFact {
    let named = |value: &Option<String>| value.clone().filter(|value| !value.is_empty());
    let issuer =
        named(&certificate.issuer_organization).or_else(|| named(&certificate.issuer_common_name));
    let ms_left = certificate
        .valid_to
        .map(|valid_to| (valid_to - now).num_milliseconds());
    let fact = ServedCertificateFact {
        state: ServedCertificateState::Ok,
        address: address.to_string(),
        issuer,
        expires_at: certificate.valid_to,
        days_until_expiry: ms_left.map(|ms| ms.div_euclid(DAY_IN_MS)),
        reason: None,
        checked_at: now,
        is_own_certificate: None,
    };
    let with = |state: ServedCertificateState, reason: Option<&str>| ServedCertificateFact {
        state,
        reason: reason.map(str::to_string),
        ..fact.clone()
    };
    if certificate.issuer_organization.as_deref() == Some("OneUptime")
        && certificate.issuer_organizational_unit.as_deref() == Some("Ingress")
    {
        return with(ServedCertificateState::Placeholder, None);
    }
    if ms_left.is_some_and(|ms| ms <= 0) {
        return with(ServedCertificateState::Expired, None);
    }
    if certificate.valid_from.is_some_and(|from| from > now) {
        return with(ServedCertificateState::Untrusted, Some(NOT_YET_VALID));
    }
    if !names_host(hostname, certificate) {
        return with(ServedCertificateState::WrongName, None);
    }
    if let Some(error) = authorization_error.filter(|error| !DATE_OR_NAME_ERRORS.contains(error)) {
        return with(ServedCertificateState::Untrusted, Some(error));
    }
    if let (Some(ms), Some(valid_to)) = (ms_left, certificate.valid_to) {
        if (ms as f64) <= served_warning_lead_ms(certificate.valid_from, valid_to) {
            return with(ServedCertificateState::ExpiringSoon, None);
        }
    }
    fact
}

/// Node's code for why a connection failed (`error.code`), or its own words where it has none.
fn connection_error(error: &std::io::Error) -> String {
    tls_failure_code(error).unwrap_or_else(|| match io_code(error).as_str() {
        "Error" => error.to_string(),
        code => code.to_string(),
    })
}

/// A connection to the first of `target`'s addresses that takes one, or why
/// none did: `ENOTFOUND` for a name that does not exist.
async fn connect(target: &ServedCertificateTarget) -> Result<TcpStream, String> {
    let found = tokio::net::lookup_host((target.hostname.as_str(), target.port)).await;
    let addresses: Vec<SocketAddr> = found.map_err(|error| lookup_code(&error))?.collect();
    if addresses.is_empty() {
        return Err("ENOTFOUND".to_string());
    }
    connect_to_one_of(&addresses)
        .await
        .map_err(|error| connection_error(&error))
}

/// What the server at `target` presented, opened as a browser opens it: the
/// name as SNI (never an address), whatever it presents taken.
async fn presented_at(
    target: &ServedCertificateTarget,
    roots: &TrustRoots,
) -> Result<PresentedCertificate, String> {
    let tls = node_tls_config_with(CertificateCheck::Skipped, roots)?.offering(&[])?;
    let stream = connect(target).await?;
    let secured = tls
        .connect(&target.hostname, stream)
        .await
        .map_err(|error| connection_error(&error))?;
    Some(secured.presented())
        .filter(|presented| !presented.chain.is_empty())
        .ok_or_else(|| "it presented no certificate".to_string())
}

/// Opens `target` as a browser does, within `timeout`, and says what it is
/// served (`ServedCertificate.read`), trusting `roots`. Never fails: a
/// server that cannot be opened, or presents nothing, is unreachable, with
/// why.
pub async fn read_served_certificate(
    target: &ServedCertificateTarget,
    now: DateTime<Utc>,
    timeout: Duration,
    roots: &TrustRoots,
) -> ServedCertificateFact {
    let address = address_of(target);
    let unreachable = |reason: String| ServedCertificateFact {
        state: ServedCertificateState::Unreachable,
        address: address.clone(),
        issuer: None,
        expires_at: None,
        days_until_expiry: None,
        reason: Some(reason),
        checked_at: now,
        is_own_certificate: None,
    };
    let presented = match tokio::time::timeout(timeout, presented_at(target, roots)).await {
        Err(_) => return unreachable("the connection timed out".to_string()),
        Ok(Err(reason)) => return unreachable(reason),
        Ok(Ok(presented)) => presented,
    };
    let Some(certificate) = presented
        .chain
        .first()
        .and_then(|der| PeerCertificate::from_der(der))
    else {
        return unreachable("it presented no certificate".to_string());
    };
    classify(
        &target.hostname,
        &address,
        &certificate,
        presented.authorization_error.as_deref(),
        now,
    )
}

/// What was last read, and of which `name:port`, at when.
struct Kept {
    key: String,
    fact: ServedCertificateFact,
    read_at: DateTime<Utc>,
}

fn kept() -> &'static Mutex<Option<Kept>> {
    static KEPT: OnceLock<Mutex<Option<Kept>>> = OnceLock::new();
    KEPT.get_or_init(|| Mutex::new(None))
}

/// The certificate people get at HOST, read at most every
/// [`SERVED_CERTIFICATE_KEPT_FOR`] (unless `force`), or `None` when there is
/// nothing to check (`ServedCertificate.check`): this process's OneUptime
/// Health and its Workers share what was read.
pub async fn check_served_certificate(
    settings: &TlsCertificateSettings,
    now: DateTime<Utc>,
    force: bool,
) -> Option<ServedCertificateFact> {
    let target = target_of(&settings.host, settings.is_https)?;
    let key = format!("{}:{}", target.hostname, target.port);
    let kept_for = ChronoDuration::from_std(SERVED_CERTIFICATE_KEPT_FOR).ok()?;
    if !force {
        let kept = kept().lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(kept) = kept
            .as_ref()
            .filter(|kept| kept.key == key && now - kept.read_at < kept_for)
        {
            return Some(kept.fact.clone());
        }
    }
    let read = read_served_certificate(
        &target,
        now,
        SERVED_CERTIFICATE_TIMEOUT,
        &settings.trust_roots(),
    )
    .await;
    // Your own certificate for HOST (#12971): its fix is yours, not a renewal's.
    let fact = ServedCertificateFact {
        is_own_certificate: settings.serves_own_host_certificate.then_some(true),
        ..read
    };
    *kept().lock().unwrap_or_else(PoisonError::into_inner) = Some(Kept {
        key,
        fact: fact.clone(),
        read_at: now,
    });
    Some(fact)
}

// ============================================================================
// HOST's certificate OneUptime orders (`readPrimaryHostTlsCertificateIssues`)
// ============================================================================

/// The last failed certificate order of a name (`CertificateOrderFailure`).
#[derive(Debug, Clone, PartialEq)]
pub struct CertificateOrderFailure {
    /// What the order threw, as the person who placed it was told.
    pub error: String,
    /// What OneUptime read in the failure (`CertificateOrderFailureCause`),
    /// when the record says.
    pub cause: Option<String>,
    /// When it failed.
    pub failed_at: DateTime<Utc>,
    /// When the first of the failures in a row happened.
    pub first_failed_at: Option<DateTime<Utc>>,
    /// How many orders for the name failed in a row.
    pub failures: f64,
}

impl CertificateOrderFailure {
    /// Why it failed, its secrets hidden (`scrubSecretsFromMessage`), never empty.
    pub(crate) fn reason(&self) -> Option<String> {
        (!self.error.is_empty()).then(|| scrub_secrets_from_message(&self.error))
    }
}

/// A date as JavaScript's `new Date(String(value))` reads an ISO one.
fn date_of(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = match value? {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    DateTime::parse_from_rfc3339(js_trim(&text))
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

/// A failed order as it was kept, or `None` for a record that is not one
/// (`CertificateOrderFailures.parse`).
pub fn parse_certificate_order_failure(raw: &str) -> Option<CertificateOrderFailure> {
    let json: Value = serde_json::from_str(raw).ok()?;
    let error = json.get("error")?.as_str()?.to_string();
    let failed_at = date_of(json.get("failedAt"))?;
    let failures = match json.get("failures") {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) => js_trim(text).parse::<f64>().ok(),
        _ => None,
    }
    .filter(|failures| failures.is_finite() && *failures > 0.0)
    .unwrap_or(1.0);
    // A record naming a cause this version does not know is read as naming none.
    let cause = json
        .get("cause")
        .and_then(Value::as_str)
        .and_then(CertificateOrderFailureCause::read)
        .map(|cause| cause.as_str().to_string());
    Some(CertificateOrderFailure {
        error,
        cause,
        failed_at,
        first_failed_at: date_of(json.get("firstFailedAt")),
        failures,
    })
}

/// The recorded failed order of `domain`, or `None` when it has none or the
/// record cannot be read (`CertificateOrderFailures.get`, which never fails).
pub async fn read_certificate_order_failure(
    cache: &dyn CacheBackend,
    domain: &str,
) -> Option<CertificateOrderFailure> {
    let name = js_trim(domain).to_lowercase();
    if name.is_empty() {
        return None;
    }
    let raw = cache
        .get(&format!("{ORDER_FAILURE_KEY_PREFIX}{name}"))
        .await
        .ok()
        .flatten()?;
    parse_certificate_order_failure(&raw)
}

/// What HOST's certificate OneUptime orders is
/// (`InstallationHealthTlsCertificateIssue.status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TlsCertificateStatus {
    /// It has expired.
    Expired,
    /// It expires within the warning days.
    ExpiringSoon,
    /// Fine, but for its orders failing.
    Healthy,
    /// HOST's first certificate, never issued: an order of it failed (#12970).
    NotIssued,
}

/// HOST's certificate when it needs a look: expired, expiring soon, failing
/// renewal, or never issued (`InstallationHealthTlsCertificateIssue`).
#[derive(Debug, Clone, PartialEq)]
pub struct TlsCertificateIssue {
    /// The name.
    pub domain: String,
    /// What it is.
    pub status: TlsCertificateStatus,
    /// Whole days left, rounded down.
    pub days_until_expiry: i64,
    /// How many of its orders failed in a row.
    pub recent_order_failures: f64,
    /// Why its last order failed, its secrets hidden.
    pub last_order_error: Option<String>,
    /// HOST's own (`true`); one that says it is a project's custom domain
    /// (`false`) is left out of every finding (#13012).
    pub is_primary_host: Option<bool>,
    /// What OneUptime read in its last failed order, which picks HOST's fix.
    pub last_order_cause: Option<String>,
}

/// A name's certificate that OneUptime ordered, the one that expires last, and how its orders go.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OrderedCertificate {
    pub(crate) domain: String,
    pub(crate) expires_at: DateTime<Utc>,
    pub(crate) status: TlsCertificateStatus,
    /// Whole days left, rounded down.
    pub(crate) days_until_expiry: i64,
    /// Its last failed order.
    pub(crate) failure: Option<CertificateOrderFailure>,
}

impl OrderedCertificate {
    /// How many of its orders failed in a row.
    pub(crate) fn failed_orders(&self) -> f64 {
        self.failure
            .as_ref()
            .map_or(0.0, |failure| failure.failures)
    }

    /// Whether it fails to renew: its orders failed again and again.
    pub(crate) fn fails_to_renew(&self) -> bool {
        self.failed_orders() >= catalogue().limits.tls_cert_repeated_failure_fix_count as f64
    }

    /// Whether it has expired, expires soon or fails to renew.
    pub(crate) fn needs_a_look(&self) -> bool {
        self.status != TlsCertificateStatus::Healthy || self.fails_to_renew()
    }
}

/// The certificate of every name that OneUptime ordered one for, or of `domain` alone, the first
/// to expire first (`getTlsCertificateExpirySummary`): expired, expiring within
/// [`TLS_EXPIRY_WARNING_DAYS`] (the same share of a shorter life), or fine. `cache` holds the
/// failed orders; without it, none.
pub(crate) async fn read_ordered_certificates(
    pool: &PgPool,
    cache: Option<&dyn CacheBackend>,
    domain: Option<&str>,
    now: DateTime<Utc>,
) -> Result<Vec<OrderedCertificate>, sqlx::Error> {
    let mut rows: Vec<(String, DateTime<Utc>, Option<DateTime<Utc>>)> = sqlx::query_as(
        r#"SELECT DISTINCT ON ("name") "name", "expiresAt", "issuedAt"
           FROM (SELECT LOWER(TRIM("domain")) AS "name", "expiresAt", "issuedAt"
                 FROM "AcmeCertificate"
                 WHERE "deletedAt" IS NULL AND "expiresAt" IS NOT NULL) AS "certificates"
           WHERE "name" <> '' AND ($1::text IS NULL OR "name" = $1)
           ORDER BY "name", "expiresAt" DESC"#,
    )
    .bind(domain)
    .fetch_all(pool)
    .await?;
    rows.retain(|(domain, ..)| !is_internal_record_domain(domain));
    let keys: Vec<String> = rows
        .iter()
        .map(|(domain, ..)| format!("{ORDER_FAILURE_KEY_PREFIX}{domain}"))
        .collect();
    let failures = match cache {
        Some(cache) => cache.get_many(&keys).await.unwrap_or_default(),
        None => Vec::new(),
    };
    let mut failures = failures
        .into_iter()
        .map(|record| parse_certificate_order_failure(&record?));
    let mut certificates: Vec<OrderedCertificate> = rows
        .into_iter()
        .map(|(domain, expires_at, issued_at)| {
            let ms_left = (expires_at - now).num_milliseconds();
            let warning_ms = certificate_lead_time_ms(
                (TLS_EXPIRY_WARNING_DAYS * DAY_IN_MS) as f64,
                issued_at,
                expires_at,
            );
            OrderedCertificate {
                domain,
                expires_at,
                status: if ms_left <= 0 {
                    TlsCertificateStatus::Expired
                } else if (ms_left as f64) <= warning_ms {
                    TlsCertificateStatus::ExpiringSoon
                } else {
                    TlsCertificateStatus::Healthy
                },
                days_until_expiry: ms_left.div_euclid(DAY_IN_MS),
                failure: failures.next().flatten(),
            }
        })
        .collect();
    // Those of one moment stay in the order of their names.
    certificates.sort_by_key(|certificate| certificate.expires_at);
    Ok(certificates)
}

/// The failed order of a HOST that has no certificate yet, while OneUptime orders one
/// (`PROVISION_SSL=true`, #12970).
pub(crate) async fn read_failed_first_order(
    cache: Option<&dyn CacheBackend>,
    settings: &TlsCertificateSettings,
) -> Option<CertificateOrderFailure> {
    let host = settings.host_domain();
    if !settings.is_provisioning_ssl || is_internal_record_domain(&host) {
        return None;
    }
    read_certificate_order_failure(cache?, &host).await
}

/// HOST's certificate OneUptime orders, when it needs a look
/// (`readPrimaryHostTlsCertificateIssues`): expired, expiring within
/// [`TLS_EXPIRY_WARNING_DAYS`] (the same share of a shorter life), failing
/// its orders, or - while PROVISION_SSL=true - never issued after an order
/// failed. Tenant custom domains belong to their projects (#13012): only
/// HOST's is read. `cache` holds the failed orders; without it, none.
pub async fn read_primary_host_tls_certificate_issues(
    pool: &PgPool,
    cache: Option<&dyn CacheBackend>,
    settings: &TlsCertificateSettings,
    now: DateTime<Utc>,
) -> Result<Vec<TlsCertificateIssue>, sqlx::Error> {
    let domain = settings.host_domain();
    if domain.is_empty() || is_internal_record_domain(&domain) {
        return Ok(Vec::new());
    }
    let certificates = read_ordered_certificates(pool, cache, Some(&domain), now).await?;
    let (status, days_until_expiry, failure) = match certificates.into_iter().next() {
        Some(certificate) if certificate.needs_a_look() => (
            certificate.status,
            certificate.days_until_expiry,
            certificate.failure,
        ),
        Some(_) => return Ok(Vec::new()),
        None => match read_failed_first_order(cache, settings).await {
            Some(failure) => (TlsCertificateStatus::NotIssued, 0, Some(failure)),
            None => return Ok(Vec::new()),
        },
    };
    let failure = failure.as_ref();
    Ok(vec![TlsCertificateIssue {
        domain,
        status,
        days_until_expiry,
        recent_order_failures: failure.map_or(0.0, |failure| failure.failures),
        last_order_error: failure.and_then(CertificateOrderFailure::reason),
        is_primary_host: Some(true),
        // The fix of "dns" is an address record's. HOST proved with a TXT record has the reason,
        // which says what to do.
        last_order_cause: failure
            .and_then(|failure| failure.cause.clone())
            .filter(|cause| !settings.proves_host_over_dns || cause != "dns"),
    }])
}

// ============================================================================
// The findings
// ============================================================================

/// An order's reason, as a TLS finding shows it: trimmed and cut, and never
/// empty (`tlsReasonOf`).
fn tls_reason_of(issue: &TlsCertificateIssue) -> Option<String> {
    let reason = js_trim(issue.last_order_error.as_deref().unwrap_or_default());
    if reason.is_empty() {
        return None;
    }
    let limit = catalogue().limits.tls_reason_length;
    // The reason's UTF-16 length, as JavaScript counts it.
    if reason.encode_utf16().count() <= limit {
        return Some(reason.to_string());
    }
    let units: Vec<u16> = reason
        .encode_utf16()
        .take(limit.saturating_sub(3))
        .collect();
    let cut = String::from_utf16_lossy(&units);
    Some(format!("{}...", js_trim(&cut)))
}

/// HOST's certificate OneUptime orders, as findings
/// (`tlsCertificateFindings`): never issued, expired and failing renewal are
/// to fix, expiring soon worth a look; each with Let's Encrypt's reason
/// where its last order recorded one, and HOST's fix by what OneUptime read
/// in it. A project's custom domain is never one (#13012).
pub fn tls_certificate_findings(
    issues: &[TlsCertificateIssue],
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let catalogue = catalogue();
    let repeated = catalogue.limits.tls_cert_repeated_failure_fix_count as f64;
    let mut findings = Vec::new();
    for issue in issues {
        if issue.is_primary_host == Some(false) {
            continue;
        }
        let domain = js_trim(&issue.domain);
        if domain.is_empty() {
            continue;
        }
        let reason = tls_reason_of(issue);
        let fix = issue
            .last_order_cause
            .as_ref()
            .filter(|_| issue.is_primary_host == Some(true))
            .and_then(|cause| catalogue.tls_fix_by_cause.get(cause))
            .cloned()
            .unwrap_or_else(|| catalogue.fix_of(TLS_CERTIFICATE_EXPIRY, InstallKind::Unknown));
        let catalogue_words = catalogue
            .finding(TLS_CERTIFICATE_EXPIRY)
            .map(|entry| entry.words.clone())
            .unwrap_or_default();
        let with_reason = |with: &str, without: &str| {
            if reason.is_some() {
                catalogue.sentence(with).to_string()
            } else {
                catalogue.sentence(without).to_string()
            }
        };
        let (level, words, expires_in) = match issue.status {
            TlsCertificateStatus::NotIssued => (
                InstallationHealthLevel::Fix,
                with_reason("tlsNotIssuedReason", "tlsNotIssued"),
                None,
            ),
            TlsCertificateStatus::Expired => (
                InstallationHealthLevel::Fix,
                if reason.is_some() {
                    catalogue.sentence("tlsExpiredReason").to_string()
                } else {
                    catalogue_words
                },
                None,
            ),
            _ if issue.recent_order_failures >= repeated => (
                InstallationHealthLevel::Fix,
                with_reason("tlsRenewalFailingReason", "tlsRenewalFailing"),
                None,
            ),
            TlsCertificateStatus::ExpiringSoon => (
                InstallationHealthLevel::Warn,
                with_reason("tlsExpiringReason", "tlsExpiring"),
                Some(u64::try_from(issue.days_until_expiry.max(1)).unwrap_or(1)),
            ),
            TlsCertificateStatus::Healthy => continue,
        };
        let mut built = finding(
            &format!("{TLS_CERTIFICATE_EXPIRY}-{domain}"),
            level,
            install_kind,
        )
        .words(&words)
        .fix(&fix)
        .value("domain", domain);
        if let Some(reason) = &reason {
            built = built.value("reason", reason.clone());
        }
        if let Some(days) = expires_in {
            built = built.plural("expiresIn", catalogue.plural("days", days));
        }
        findings.push(built.build());
    }
    findings
}

/// The certificate people get at HOST, as a finding
/// (`servedCertificateFindings`): when browsers refuse it, it expires soon,
/// or it could not be read from here - never to fix then. One HOST's own
/// certificate already speaks for (a TLS finding for HOST) is not said
/// twice: the ingress's temporary one, or the same certificate expiring.
/// Where it is your own certificate, its words and fix are those of your
/// own, in the words of `install_kind` where they differ.
pub fn served_certificate_findings(
    served: Option<&ServedCertificateFact>,
    issues: &[TlsCertificateIssue],
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let catalogue = catalogue();
    let Some(served) = served else {
        return Vec::new();
    };
    let Some(variant) = catalogue.served_certificate.get(served.state.as_str()) else {
        return Vec::new();
    };
    let own = served
        .is_own()
        .then(|| catalogue.served_own_certificate.get(served.state.as_str()))
        .flatten();
    let has_host_finding = issues
        .iter()
        .any(|issue| issue.is_primary_host == Some(true));
    if has_host_finding
        && matches!(
            served.state,
            ServedCertificateState::Placeholder
                | ServedCertificateState::Expired
                | ServedCertificateState::ExpiringSoon
        )
    {
        return Vec::new();
    }
    let words = own
        .and_then(|own| own.words.clone())
        .filter(|words| !words.is_empty())
        .unwrap_or_else(|| variant.words.clone());
    let fix = own.map_or_else(|| variant.fix.clone(), |own| own.fix_of(install_kind));
    let mut built = finding(TLS_SERVED_CERTIFICATE, variant.level, install_kind)
        .words(&words)
        .fix(&fix)
        // Which of these it is: no words name it.
        .value("state", served.state.as_str())
        .value("address", served.address.clone())
        .value(
            "issuer",
            served
                .issuer
                .clone()
                .filter(|issuer| !issuer.is_empty())
                .unwrap_or_else(|| {
                    catalogue
                        .word("servedCertificate.unnamedIssuer")
                        .to_string()
                }),
        )
        .value("reason", served.reason.clone().unwrap_or_default())
        .guide_path(catalogue.guide("tlsCertificates"));
    built = match served.expires_at {
        Some(expires_at) => built.time("expiresAt", expires_at),
        None => built.value("expiresAt", ""),
    };
    if served.state == ServedCertificateState::ExpiringSoon {
        let days = u64::try_from(served.days_until_expiry.unwrap_or(0).max(1)).unwrap_or(1);
        built = built.plural("expiresIn", catalogue.plural("days", days));
    }
    vec![built.build()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_is_opened_as_a_browser_opens_it() {
        let host = "oneuptime.example.com";
        let target = |host: &str, port: u16| ServedCertificateTarget {
            hostname: host.to_string(),
            port,
        };
        assert_eq!(target_of(host, true), Some(target(host, 443)));
        assert_eq!(
            target_of(" OneUptime.Example.com:8443 ", true),
            Some(target(host, 8443))
        );
        assert_eq!(target_of("[::1]:8443", true), Some(target("::1", 8443)));
        assert_eq!(target_of("[::1]", true), Some(target("::1", 443)));
        // A port that is no port is 443's.
        assert_eq!(
            target_of("example.com:99999", true),
            Some(target("example.com", 443))
        );
        assert_eq!(
            target_of("example.com:", true),
            Some(target("example.com", 443))
        );
        assert_eq!(target_of(host, false), None);
        assert_eq!(target_of(" ", true), None);
        assert_eq!(address_of(&target(host, 443)), host);
        assert_eq!(address_of(&target(host, 8443)), format!("{host}:8443"));
        assert_eq!(address_of(&target("::1", 8443)), "[::1]:8443");
        assert_eq!(address_of(&target("127.0.0.1", 443)), "127.0.0.1");
    }

    #[test]
    fn names_are_matched_as_node_matches_them() {
        let with = |dns: &[&str], common: &[&str], ips: &[&str]| PeerCertificate {
            dns_names: dns.iter().map(|name| (*name).to_string()).collect(),
            subject_common_names: common.iter().map(|name| (*name).to_string()).collect(),
            ip_addresses: ips.iter().filter_map(|ip| ip.parse().ok()).collect(),
            ..PeerCertificate::default()
        };
        let host = "oneuptime.example.com";
        assert!(names_host(
            host,
            &with(&["OneUptime.Example.com."], &[], &[])
        ));
        assert!(names_host(
            "oneuptime.example.com.",
            &with(&[host], &[], &[])
        ));
        assert!(names_host(host, &with(&["*.example.com"], &[], &[])));
        assert!(names_host(host, &with(&["one*.example.com"], &[], &[])));
        assert!(!names_host(
            host,
            &with(&["*.oneuptime.example.com"], &[], &[])
        ));
        assert!(!names_host(
            "a.b.example.com",
            &with(&["*.example.com"], &[], &[])
        ));
        // *.tld, two wildcards and punycode never stand for a name.
        assert!(!names_host("example.com", &with(&["*.com"], &[], &[])));
        assert!(!names_host(host, &with(&["*one*.example.com"], &[], &[])));
        assert!(!names_host(
            "xn--a.example.com",
            &with(&["xn--*.example.com"], &[], &[])
        ));
        assert!(!names_host(
            host,
            &with(&["oneuptime..example.com"], &[], &[])
        ));
        assert!(!names_host(
            host,
            &with(&["onéuptime.example.com"], &[], &[])
        ));
        // The common name stands for the name only when no DNS name does.
        assert!(names_host(host, &with(&[], &[host], &[])));
        assert!(!names_host(
            host,
            &with(&["other.example.com"], &[host], &[])
        ));
        assert!(!names_host(host, &with(&[], &[], &[])));
        // An address is matched against the addresses alone.
        assert!(names_host("127.0.0.1", &with(&[], &[], &["127.0.0.1"])));
        assert!(names_host("::1", &with(&[], &[], &["0:0:0:0:0:0:0:1"])));
        assert!(!names_host(
            "127.0.0.1",
            &with(&["127.0.0.1"], &["127.0.0.1"], &[])
        ));
    }

    #[test]
    fn a_shorter_life_has_the_same_share_of_its_lead_time() {
        let issued = Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).single();
        let lead = 30.0 * DAY_IN_MS as f64;
        let day = |days: i64| issued.map(|issued| issued + ChronoDuration::days(days));
        let (Some(issued_at), Some(in_a_day), Some(in_90_days)) = (issued, day(1), day(90)) else {
            return;
        };
        assert_eq!(certificate_lead_time_ms(lead, None, in_a_day), lead);
        assert_eq!(
            certificate_lead_time_ms(lead, Some(issued_at), in_90_days),
            lead
        );
        assert_eq!(
            certificate_lead_time_ms(lead, Some(issued_at), in_a_day),
            8.0 * 60.0 * 60.0 * 1000.0
        );
        assert_eq!(
            certificate_lead_time_ms(lead, Some(in_a_day), issued_at),
            lead
        );
    }

    #[test]
    fn a_failed_order_is_read_as_node_kept_it() {
        let failure = parse_certificate_order_failure(
            r#"{"error":"CAA record prevents issuance","cause":"caa","failedAt":"2026-12-04T10:00:00.000Z","firstFailedAt":"2026-12-03T10:00:00.000Z","failures":4}"#,
        );
        let at = |day: u32| Utc.with_ymd_and_hms(2026, 12, day, 10, 0, 0).single();
        assert_eq!(
            failure,
            at(4).map(|failed_at| CertificateOrderFailure {
                error: "CAA record prevents issuance".to_string(),
                cause: Some("caa".to_string()),
                failed_at,
                first_failed_at: at(3),
                failures: 4.0,
            })
        );
        // A record from before the cause was kept, or one naming a cause this
        // release does not know, names none; a count that is none is one.
        let older = parse_certificate_order_failure(
            r#"{"error":"","cause":"cosmic-rays","failedAt":"2026-12-04T10:00:00.000Z","failures":"x"}"#,
        );
        assert_eq!(older.as_ref().map(|f| f.cause.clone()), Some(None));
        assert_eq!(older.as_ref().map(|f| f.failures), Some(1.0));
        assert_eq!(older.and_then(|f| f.first_failed_at), None);
        for record in [
            "not json",
            r#"{"failedAt":"2026-12-04T10:00:00.000Z"}"#,
            r#"{"error":"x","failedAt":"yesterday"}"#,
            r#"{"error":7,"failedAt":"2026-12-04T10:00:00.000Z"}"#,
        ] {
            assert_eq!(parse_certificate_order_failure(record), None, "{record}");
        }
    }

    #[test]
    fn the_settings_are_read_as_node_read_them() {
        let env = EnvSource::from_pairs([
            ("HOST", " OneUptime.example.com:8443 "),
            ("HTTP_PROTOCOL", "https"),
            ("PROVISION_SSL", "true"),
            ("SSL_CERTIFICATE_FILE", " /certs/host.pem "),
            ("ACME_DNS_PROVIDER", "cloudflare"),
            ("NODE_EXTRA_CA_CERTS", "/certs/ca.pem"),
        ]);
        let settings = TlsCertificateSettings::from_env(&env);
        assert_eq!(
            settings,
            TlsCertificateSettings {
                host: " OneUptime.example.com:8443 ".to_string(),
                is_https: true,
                is_provisioning_ssl: true,
                serves_own_host_certificate: true,
                proves_host_over_dns: true,
                trusted_ca_file: Some("/certs/ca.pem".to_string()),
            }
        );
        assert_eq!(settings.host_domain(), "oneuptime.example.com");
        // Exactly as written, as Node's `isExact` reads them.
        let loose = TlsCertificateSettings::from_env(&EnvSource::from_pairs([
            ("HTTP_PROTOCOL", "HTTPS"),
            ("PROVISION_SSL", "TRUE"),
            ("SSL_CERTIFICATE_FILE", "  "),
            ("ACME_DNS_PROVIDER", " "),
        ]));
        assert!(!loose.is_https && !loose.is_provisioning_ssl);
        assert!(!loose.serves_own_host_certificate && !loose.proves_host_over_dns);
        assert_eq!(loose.host_domain(), "");
    }
}
