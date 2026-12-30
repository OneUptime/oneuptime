//! What a custom domain's checks and certificates answer on the wire, the words of a DNS
//! record's check, and the RFC 1035 DNS client they look records up with (#13944, #14163,
//! #13889). The steps themselves are [`crate::custom_domain_certificates`]'.

use crate::state::DomainVerifier;
use crate::DomainError;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_model_hooks::resource_defaults::is_test_domain;
use ou_model_hooks::{DomainTxtRecord, DomainTxtRecords};
use ou_runtime::job_places::WaitsOutside;
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};

/// Maximum CNAME hops followed during chain resolution (Node's `MAX_CNAME_HOPS`).
pub const MAX_CNAME_HOPS: usize = 8;
/// Maximum A/AAAA addresses shown when a CNAME is missing (Node's `MAX_ADDRESSES_SHOWN`).
pub const MAX_ADDRESSES_SHOWN: usize = 4;
/// Interval mentioned in Node's `verify-cname` refusal message.
pub const CNAME_CHECK_RUN_INTERVAL_IN_MINUTES: u64 = 15;

const DNS_TYPE_A: u16 = 1;
const DNS_TYPE_CNAME: u16 = 5;
const DNS_TYPE_TXT: u16 = 16;
const DNS_TYPE_AAAA: u16 = 28;
const DNS_CLASS_IN: u16 = 1;

// ============================================================================
// Wire Types (Exact Node JSON Contracts)
// ============================================================================

/// DNS record type reported by `DnsRecordCheck`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DnsRecordType {
    /// CNAME record.
    CNAME,
    /// TXT record.
    TXT,
}

/// Outcome of a single DNS record check (Node's `DnsRecordCheckOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DnsRecordCheckOutcome {
    /// Expected record was found.
    Found,
    /// Records of the expected type exist, none matching the expected value.
    WrongValue,
    /// Name exists but has no records of the expected type.
    NotFound,
    /// Name does not exist in DNS (NXDOMAIN).
    NameNotFound,
    /// Lookup failed (timeout, SERVFAIL, network error).
    LookupFailed,
    /// Record has not been checked yet.
    NotCheckedYet,
}

/// Result of checking a single DNS record (Node's `DnsRecordCheckJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DnsRecordCheck {
    /// Record type (`CNAME` or `TXT`).
    #[serde(rename = "type")]
    pub record_type: DnsRecordType,
    /// Normalized DNS name queried.
    pub name: String,
    /// Expected CNAME target or TXT verification text.
    pub expected_value: String,
    /// Values observed in DNS.
    pub found_values: Vec<String>,
    /// Outcome enum.
    pub outcome: DnsRecordCheckOutcome,
    /// A/AAAA addresses observed when a CNAME was not found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub addresses: Option<Vec<String>>,
    /// Whether an HTTP/HTTPS verification probe reached OneUptime.
    #[serde(rename = "reachedOneUptime", skip_serializing_if = "Option::is_none")]
    pub reached_oneuptime: Option<bool>,
    /// HTTP status observed when probing the domain directly.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    /// Error code/description when `outcome == LookupFailed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lookup_error: Option<String>,
    /// ISO-8601 timestamp when the check ran.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<String>,
}

impl DnsRecordCheck {
    /// Whether this check found the expected record (Node's `isDnsRecordFound`).
    pub const fn is_found(&self) -> bool {
        matches!(self.outcome, DnsRecordCheckOutcome::Found)
    }
}

/// Certificate status reported once CNAME is verified (Node's `CustomDomainCertificateStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CustomDomainCertificateStatus {
    /// Free certificate is being ordered or was ordered just now.
    Issuing,
    /// Free certificate is already issued and unexpired.
    Issued,
    /// Domain uses an owner-uploaded custom certificate.
    Uploaded,
    /// Certificate order failed (`certificateError` explains why).
    Failed,
}

/// Certificate step answer (Node's `CustomDomainVerification.toJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomDomainVerificationResult {
    /// Certificate status.
    pub certificate_status: CustomDomainCertificateStatus,
    /// Error reason when `certificate_status == Failed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub certificate_error: Option<String>,
}

/// Full `check-dns` and `check-txt` answer (Node's `CustomDomainDnsCheckResultJSON`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomDomainDnsCheckResult {
    /// Whether the domain's DNS record is verified.
    pub is_verified: bool,
    /// Every DNS record checked.
    pub records: Vec<DnsRecordCheck>,
    /// Certificate step result (present on `check-dns` when `is_verified == true`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub certificate: Option<CustomDomainVerificationResult>,
}

/// Per-domain entry returned by `GET /{kind}-domain/certificates/:parentId`
/// (Node's `CustomDomainCertificates.toJSON`, #14163).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomDomainCertificateRow {
    /// Custom domain UUID.
    pub domain_id: String,
    /// ISO-8601 expiry timestamp from `AcmeCertificate.expiresAt`, when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// Error from the last failed certificate order while no subsequent order succeeded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_order_error: Option<String>,
    /// ISO-8601 timestamp of the last failed certificate order.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_order_failed_at: Option<String>,
}

/// Cached failed certificate order record (Node's `CertificateOrderFailure`), as
/// [`crate::custom_domain_certificates::orders::parse_failure`] reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CertificateOrderFailure {
    /// Human-readable error message.
    pub error: String,
    /// What OneUptime read in the failure
    /// ([`crate::custom_domain_certificates::orders::CertificateOrderFailureCause`]); `None` for
    /// a failure recorded without one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
    /// ISO-8601 timestamp of the latest failure.
    pub failed_at: String,
    /// ISO-8601 timestamp of the first failure in the streak.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_failed_at: Option<String>,
    /// Number of consecutive failures.
    pub failures: u32,
}

// ============================================================================
// Normalization & English Descriptions (Node's DnsRecordCheckWords)
// ============================================================================

/// Normalizes a DNS host name: trimmed, lowercased, trailing dots stripped
/// (Node's `normalizeDnsName`).
pub fn normalize_dns_name(name: &str) -> String {
    let mut normalized = name.trim().to_ascii_lowercase();
    while normalized.ends_with('.') {
        normalized.pop();
    }
    normalized
}

/// Formats a Unix millisecond timestamp as an ISO-8601 UTC string with milliseconds.
fn iso_now_from_ms(ms: i64) -> String {
    DateTime::from_timestamp_millis(ms)
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// What was looked up, what came back and what to change, in English
/// (`describeDnsRecordCheckInEnglish`). The Dashboard says the same in the reader's language, from
/// `packages/Common/Types/CustomDomain/DnsRecordCheckWords.ts`; a file that both sides' tests read
/// holds the two to each other.
pub fn describe_dns_record_check_in_english(check: &DnsRecordCheck) -> String {
    const SHOWS_UP: &str =
        "A new record usually shows up within minutes, and at most within 48 hours.";
    let name = &check.name;
    let expected = &check.expected_value;
    let is_cname = check.record_type == DnsRecordType::CNAME;
    // A CNAME chain hop by hop, or the TXT values one after the other.
    let found = if is_cname {
        check.found_values.join(" → ")
    } else {
        let quoted: Vec<String> = check
            .found_values
            .iter()
            .map(|value| format!("\"{value}\""))
            .collect();
        quoted.join(", ")
    };
    let addresses = check.addresses.as_deref().unwrap_or_default().join(", ");
    let add_cname = format!(
        "Add a CNAME record with the name {name} and the value {expected} at your DNS provider. {SHOWS_UP}"
    );

    match (check.outcome, is_cname) {
        (DnsRecordCheckOutcome::Found, true) => {
            let looked_up = if found.is_empty() {
                format!("Requests to {name} reach OneUptime.")
            } else {
                format!("We looked up the CNAME record of {name} and found {found}.")
            };
            match (check.reached_oneuptime, check.http_status) {
                (Some(false), Some(status)) => format!(
                    "{looked_up} But a request to {name} did not reach OneUptime: it answered with HTTP {status}. If a proxy or load balancer is in front of OneUptime, it must pass requests for {name} on to OneUptime."
                ),
                (Some(false), None) => format!(
                    "{looked_up} But a request to {name} got no answer. {name} must reach OneUptime on port 80 for its certificate to be issued."
                ),
                _ => looked_up,
            }
        }
        (DnsRecordCheckOutcome::Found, false) => {
            format!("We looked up the TXT records of {name} and found {expected}.")
        }
        (DnsRecordCheckOutcome::WrongValue, true) => format!(
            "We looked up the CNAME record of {name} and got {found}, but expected {expected}. Change the record's value to {expected}."
        ),
        (DnsRecordCheckOutcome::WrongValue, false) => format!(
            "We looked up the TXT records of {name} and got {found}, but none of them is {expected}. Add a TXT record with the value {expected}. The TXT records already there can stay."
        ),
        (DnsRecordCheckOutcome::NotFound, true) if addresses.is_empty() => format!(
            "We looked up the CNAME record of {name} and got nothing. {add_cname}"
        ),
        (DnsRecordCheckOutcome::NotFound, true) => format!(
            "We looked up the CNAME record of {name} and got nothing, but the name answers with the address {addresses}. Either {name} has an A record, or your DNS provider proxies or flattens it (Cloudflare's orange cloud does), which hides the CNAME record. Replace the A record with a CNAME record whose value is {expected}, or set the name to DNS only."
        ),
        (DnsRecordCheckOutcome::NotFound, false) => format!(
            "We looked up the TXT records of {name} and got nothing. Add a TXT record with the name {name} and the value {expected} at your DNS provider. {SHOWS_UP}"
        ),
        (DnsRecordCheckOutcome::NameNotFound, true) => format!(
            "We looked up {name}, and it does not exist in DNS yet. {add_cname}"
        ),
        (DnsRecordCheckOutcome::NameNotFound, false) => format!(
            "We looked up {name}, and it does not exist in DNS yet. Check that {name} is your domain, and add a TXT record with the value {expected} at its DNS provider."
        ),
        (DnsRecordCheckOutcome::LookupFailed, _) => {
            let record_type = if is_cname { "CNAME" } else { "TXT" };
            format!(
                "We could not look up the {record_type} record of {name}: the DNS server did not answer. Try again in a few minutes."
            )
        }
        (DnsRecordCheckOutcome::NotCheckedYet, _) => {
            "Not checked yet: we check it once the TXT record is found.".to_string()
        }
    }
}

/// What `verify-cname` says of a domain whose CNAME record is not verified
/// (`CustomDomainRoutes.getNotVerifiedMessage`), and what the name answered with when something
/// else than OneUptime did.
pub fn not_verified_cname_message(check: &DnsRecordCheck) -> String {
    let answered = check.http_status.map_or_else(String::new, |status| {
        format!(
            " A request to {} did not reach OneUptime: it answered with HTTP {status}.",
            check.name
        )
    });
    format!(
        "{}{answered} We keep checking every {CNAME_CHECK_RUN_INTERVAL_IN_MINUTES} minutes for the next hour, and less often after that.",
        describe_dns_record_check_in_english(check)
    )
}

// ============================================================================
// Pure-Rust RFC 1035 DNS Wire Client (UDP + TCP Fallback)
// ============================================================================

/// Low-level DNS lookup failure category (Node's `DnsLookupFailure`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DnsLookupFailure {
    /// NXDOMAIN (RCODE 3).
    NameNotFound,
    /// No server answered, or each said that it failed or refuses.
    NoAnswer,
}

/// Result of a single DNS record query (Node's `DnsLookupAnswer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsLookupAnswer {
    /// Parsed record values.
    pub values: Vec<String>,
    /// Failure category when lookup did not cleanly succeed.
    pub failure: Option<DnsLookupFailure>,
    /// The resolver's own code when it failed (e.g. `ESERVFAIL`, `ETIMEOUT`, `EREFUSED`).
    pub error_code: Option<String>,
}

/// What a TXT lookup of `domain` says of the record it has to have, as its owner reads it
/// (`CustomDomainDnsCheck.checkTxt`).
pub fn txt_check(
    domain: &str,
    expected_value: &str,
    answer: DnsLookupAnswer,
    checked_at_ms: i64,
) -> DnsRecordCheck {
    let expected = expected_value.trim().to_string();
    let outcome = if answer.values.iter().any(|value| value.trim() == expected) {
        DnsRecordCheckOutcome::Found
    } else if !answer.values.is_empty() {
        DnsRecordCheckOutcome::WrongValue
    } else {
        match answer.failure {
            Some(DnsLookupFailure::NameNotFound) => DnsRecordCheckOutcome::NameNotFound,
            Some(DnsLookupFailure::NoAnswer) => DnsRecordCheckOutcome::LookupFailed,
            None => DnsRecordCheckOutcome::NotFound,
        }
    };
    DnsRecordCheck {
        record_type: DnsRecordType::TXT,
        name: normalize_dns_name(domain),
        expected_value: expected,
        found_values: answer.values,
        outcome,
        addresses: None,
        reached_oneuptime: None,
        http_status: None,
        lookup_error: answer
            .error_code
            .filter(|_| outcome == DnsRecordCheckOutcome::LookupFailed),
        checked_at: Some(iso_now_from_ms(checked_at_ms)),
    }
}

/// Pure-Rust RFC 1035 DNS resolver with UDP transport and automatic TCP
/// fallback on truncated responses.
#[derive(Debug, Clone)]
pub struct LiveDnsResolver {
    nameservers: Vec<SocketAddr>,
    timeout: Duration,
    retries: usize,
}

impl Default for LiveDnsResolver {
    fn default() -> Self {
        Self::from_system_resolv_conf()
    }
}

impl LiveDnsResolver {
    /// Reads nameservers from `/etc/resolv.conf`, falling back to `1.1.1.1:53`
    /// and `8.8.8.8:53` if none are configured.
    pub fn from_system_resolv_conf() -> Self {
        let mut servers = Vec::new();
        if let Ok(contents) = std::fs::read_to_string("/etc/resolv.conf") {
            for line in contents.lines() {
                let trimmed = line.trim();
                if let Some(rest) = trimmed.strip_prefix("nameserver") {
                    if let Some(ip_str) = rest.split_whitespace().next() {
                        if let Ok(ip) = ip_str.parse::<IpAddr>() {
                            let addr = SocketAddr::new(ip, 53);
                            if !servers.contains(&addr) {
                                servers.push(addr);
                            }
                        }
                    }
                }
            }
        }
        if servers.is_empty() {
            servers.push(SocketAddr::new(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)), 53));
            servers.push(SocketAddr::new(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)), 53));
        }
        Self {
            nameservers: servers,
            timeout: Duration::from_millis(2500),
            retries: 2,
        }
    }

    /// Creates a resolver pinned to specific nameservers (for deterministic tests).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_nameservers(nameservers: Vec<SocketAddr>) -> Self {
        Self {
            nameservers,
            timeout: Duration::from_millis(1500),
            retries: 1,
        }
    }

    /// Queries CNAME records for `name`.
    pub async fn resolve_cname(&self, name: &str) -> DnsLookupAnswer {
        self.query(name, DNS_TYPE_CNAME).await
    }

    /// Queries TXT records for `name`.
    pub async fn resolve_txt(&self, name: &str) -> DnsLookupAnswer {
        self.query(name, DNS_TYPE_TXT).await
    }

    /// Queries A and AAAA addresses for `name`.
    pub async fn resolve_addresses(&self, name: &str) -> DnsLookupAnswer {
        let a = self.query(name, DNS_TYPE_A).await;
        let aaaa = self.query(name, DNS_TYPE_AAAA).await;
        let mut values = Vec::new();
        for addr in a.values.into_iter().chain(aaaa.values) {
            if !values.contains(&addr) {
                values.push(addr);
            }
        }
        if !values.is_empty() {
            return DnsLookupAnswer {
                values,
                failure: None,
                error_code: None,
            };
        }
        if a.failure == Some(DnsLookupFailure::NameNotFound)
            && aaaa.failure == Some(DnsLookupFailure::NameNotFound)
        {
            return DnsLookupAnswer {
                values,
                failure: Some(DnsLookupFailure::NameNotFound),
                error_code: Some("ENOTFOUND".to_string()),
            };
        }
        DnsLookupAnswer {
            values,
            failure: a.failure.or(aaaa.failure),
            error_code: a.error_code.or(aaaa.error_code),
        }
    }

    /// Looks the TXT records of `domain` up for the one it has to have.
    pub async fn check_txt(
        &self,
        domain: &str,
        expected_value: &str,
        checked_at_ms: i64,
    ) -> DnsRecordCheck {
        let answer = self.resolve_txt(domain).await;
        txt_check(domain, expected_value, answer, checked_at_ms)
    }

    async fn query(&self, name: &str, qtype: u16) -> DnsLookupAnswer {
        let clean = normalize_dns_name(name);
        if clean.is_empty() {
            return DnsLookupAnswer {
                values: Vec::new(),
                failure: Some(DnsLookupFailure::NameNotFound),
                error_code: Some("EBADNAME".to_string()),
            };
        }

        let tx_id: u16 = rand::random();
        let Ok(packet) = encode_dns_query(tx_id, &clean, qtype) else {
            return DnsLookupAnswer {
                values: Vec::new(),
                failure: Some(DnsLookupFailure::NameNotFound),
                error_code: Some("EBADNAME".to_string()),
            };
        };

        // A server that fails, refuses or stays silent is followed by the next one, and all are
        // asked once more when none answered.
        let mut last_error = "ECONNREFUSED".to_string();
        for _attempt in 0..self.retries.max(1) {
            for server in &self.nameservers {
                match self.exchange(*server, &packet, tx_id, qtype).await {
                    Ok(answer) => return answer,
                    Err(code) => last_error = code,
                }
            }
        }

        DnsLookupAnswer {
            values: Vec::new(),
            failure: Some(DnsLookupFailure::NoAnswer),
            error_code: Some(last_error),
        }
    }

    async fn exchange(
        &self,
        server: SocketAddr,
        packet: &[u8],
        tx_id: u16,
        qtype: u16,
    ) -> Result<DnsLookupAnswer, String> {
        let bind_addr: SocketAddr = if server.is_ipv6() {
            SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0)
        } else {
            SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)
        };
        let socket = UdpSocket::bind(bind_addr)
            .await
            .map_err(|_| "ECONNREFUSED".to_string())?;
        socket
            .connect(server)
            .await
            .map_err(|_| "ECONNREFUSED".to_string())?;
        socket
            .send(packet)
            .await
            .map_err(|_| "ECONNREFUSED".to_string())?;

        let mut buf = vec![0u8; 4096];
        let received = tokio::time::timeout(self.timeout, socket.recv(&mut buf))
            .await
            .map_err(|_| "ETIMEOUT".to_string())?
            .map_err(|_| "ECONNREFUSED".to_string())?;
        buf.truncate(received);

        let (parsed, truncated) = parse_dns_response(&buf, tx_id, qtype)?;
        if truncated {
            return self.exchange_tcp(server, packet, tx_id, qtype).await;
        }
        Ok(parsed)
    }

    async fn exchange_tcp(
        &self,
        server: SocketAddr,
        packet: &[u8],
        tx_id: u16,
        qtype: u16,
    ) -> Result<DnsLookupAnswer, String> {
        let mut stream = tokio::time::timeout(self.timeout, TcpStream::connect(server))
            .await
            .map_err(|_| "ETIMEOUT".to_string())?
            .map_err(|_| "ECONNREFUSED".to_string())?;
        let len = u16::try_from(packet.len()).map_err(|_| "PACKET_TOO_LARGE".to_string())?;
        let mut framed = Vec::with_capacity(2 + packet.len());
        framed.extend_from_slice(&len.to_be_bytes());
        framed.extend_from_slice(packet);
        tokio::time::timeout(self.timeout, stream.write_all(&framed))
            .await
            .map_err(|_| "ETIMEOUT".to_string())?
            .map_err(|_| "ECONNREFUSED".to_string())?;

        let mut len_buf = [0u8; 2];
        tokio::time::timeout(self.timeout, stream.read_exact(&mut len_buf))
            .await
            .map_err(|_| "ETIMEOUT".to_string())?
            .map_err(|_| "ECONNREFUSED".to_string())?;
        let resp_len = usize::from(u16::from_be_bytes(len_buf));
        if resp_len == 0 || resp_len > 65_535 {
            return Err("TCP_INVALID_LENGTH".to_string());
        }
        let mut resp = vec![0u8; resp_len];
        tokio::time::timeout(self.timeout, stream.read_exact(&mut resp))
            .await
            .map_err(|_| "ETIMEOUT".to_string())?
            .map_err(|_| "ECONNREFUSED".to_string())?;

        let (parsed, _) = parse_dns_response(&resp, tx_id, qtype)?;
        Ok(parsed)
    }
}

/// Encodes an RFC 1035 standard query packet (RD = 1, QDCOUNT = 1).
pub fn encode_dns_query(tx_id: u16, name: &str, qtype: u16) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(&tx_id.to_be_bytes());
    out.extend_from_slice(&0x0100u16.to_be_bytes()); // Standard query, RD=1
    out.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT=1
    out.extend_from_slice(&0u16.to_be_bytes()); // ANCOUNT=0
    out.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT=0
    out.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT=0

    for label in name.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err("INVALID_LABEL".to_string());
        }
        let len_byte = u8::try_from(label.len()).map_err(|_| "INVALID_LABEL".to_string())?;
        out.push(len_byte);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0); // root terminator
    out.extend_from_slice(&qtype.to_be_bytes());
    out.extend_from_slice(&DNS_CLASS_IN.to_be_bytes());
    Ok(out)
}

fn read_u16_be(buf: &[u8], pos: usize) -> Option<u16> {
    let hi = *buf.get(pos)?;
    let lo = *buf.get(pos.checked_add(1)?)?;
    Some(u16::from_be_bytes([hi, lo]))
}

/// Reads an RFC 1035 domain name with safe bounded compression-pointer jumps.
fn decode_dns_name(buf: &[u8], start: usize) -> Result<(String, usize), String> {
    let mut labels = Vec::new();
    let mut pos = start;
    let mut jumped = false;
    let mut next_after_name = start;
    let mut hops = 0usize;

    loop {
        if hops > 64 {
            return Err("DNS_POINTER_LOOP".to_string());
        }
        hops += 1;
        let len = *buf.get(pos).ok_or_else(|| "DNS_TRUNCATED".to_string())?;
        if len == 0 {
            if !jumped {
                next_after_name = pos + 1;
            }
            break;
        }
        if (len & 0xC0) == 0xC0 {
            let b2 = *buf
                .get(pos + 1)
                .ok_or_else(|| "DNS_TRUNCATED".to_string())?;
            let offset = usize::from(u16::from_be_bytes([len & 0x3F, b2]));
            if offset >= buf.len() {
                return Err("DNS_BAD_POINTER".to_string());
            }
            if !jumped {
                next_after_name = pos + 2;
                jumped = true;
            }
            pos = offset;
            continue;
        }
        if (len & 0xC0) != 0 {
            return Err("DNS_BAD_LABEL".to_string());
        }
        let label_len = usize::from(len);
        let label_start = pos + 1;
        let label_end = label_start
            .checked_add(label_len)
            .ok_or_else(|| "DNS_TRUNCATED".to_string())?;
        let slice = buf
            .get(label_start..label_end)
            .ok_or_else(|| "DNS_TRUNCATED".to_string())?;
        labels.push(String::from_utf8_lossy(slice).into_owned());
        pos = label_end;
    }

    Ok((labels.join("."), next_after_name))
}

/// Parses an RFC 1035 response packet, returning `(answer, truncated_flag)`. "No such name" and
/// "no such record" are answers; a server that says that it failed, or that it refuses, has given
/// none, and its code is the error.
pub fn parse_dns_response(
    buf: &[u8],
    expected_tx_id: u16,
    qtype: u16,
) -> Result<(DnsLookupAnswer, bool), String> {
    if buf.len() < 12 {
        return Err("DNS_SHORT_HEADER".to_string());
    }
    let id = read_u16_be(buf, 0).ok_or_else(|| "DNS_SHORT_HEADER".to_string())?;
    if id != expected_tx_id {
        return Err("DNS_TXID_MISMATCH".to_string());
    }
    let flags = read_u16_be(buf, 2).ok_or_else(|| "DNS_SHORT_HEADER".to_string())?;
    let is_response = (flags & 0x8000) != 0;
    if !is_response {
        return Err("DNS_NOT_RESPONSE".to_string());
    }
    let truncated = (flags & 0x0200) != 0;
    let rcode = flags & 0x000F;

    if truncated {
        return Ok((
            DnsLookupAnswer {
                values: Vec::new(),
                failure: None,
                error_code: None,
            },
            true,
        ));
    }

    if rcode == 3 {
        return Ok((
            DnsLookupAnswer {
                values: Vec::new(),
                failure: Some(DnsLookupFailure::NameNotFound),
                error_code: Some("ENOTFOUND".to_string()),
            },
            false,
        ));
    }
    if rcode != 0 {
        let code = match rcode {
            1 => "EFORMERR",
            2 => "ESERVFAIL",
            4 => "ENOTIMP",
            5 => "EREFUSED",
            _ => "EBADRESP",
        };
        return Err(code.to_string());
    }

    let qdcount = read_u16_be(buf, 4).unwrap_or(0);
    let ancount = read_u16_be(buf, 6).unwrap_or(0);
    let mut pos = 12usize;

    for _ in 0..qdcount {
        let (_, next) = decode_dns_name(buf, pos)?;
        pos = next
            .checked_add(4)
            .ok_or_else(|| "DNS_TRUNCATED".to_string())?;
        if pos > buf.len() {
            return Err("DNS_TRUNCATED".to_string());
        }
    }

    let mut values = Vec::new();
    for _ in 0..ancount {
        let (_, next) = decode_dns_name(buf, pos)?;
        let rtype = read_u16_be(buf, next).ok_or_else(|| "DNS_TRUNCATED".to_string())?;
        let rclass = read_u16_be(buf, next + 2).ok_or_else(|| "DNS_TRUNCATED".to_string())?;
        let rdlength =
            usize::from(read_u16_be(buf, next + 8).ok_or_else(|| "DNS_TRUNCATED".to_string())?);
        let rdata_start = next + 10;
        let rdata_end = rdata_start
            .checked_add(rdlength)
            .ok_or_else(|| "DNS_TRUNCATED".to_string())?;
        let rdata = buf
            .get(rdata_start..rdata_end)
            .ok_or_else(|| "DNS_TRUNCATED".to_string())?;

        if rclass == DNS_CLASS_IN && rtype == qtype {
            match rtype {
                DNS_TYPE_CNAME => {
                    let (target, _) = decode_dns_name(buf, rdata_start)?;
                    let clean = normalize_dns_name(&target);
                    if !clean.is_empty() && !values.contains(&clean) {
                        values.push(clean);
                    }
                }
                DNS_TYPE_TXT => {
                    let mut combined = String::new();
                    let mut idx = 0usize;
                    while idx < rdata.len() {
                        let chunk_len = usize::from(rdata[idx]);
                        idx += 1;
                        let end = idx.saturating_add(chunk_len).min(rdata.len());
                        combined.push_str(&String::from_utf8_lossy(&rdata[idx..end]));
                        idx = end;
                    }
                    values.push(combined);
                }
                DNS_TYPE_A if rdata.len() == 4 => {
                    let ip = Ipv4Addr::new(rdata[0], rdata[1], rdata[2], rdata[3]).to_string();
                    if !values.contains(&ip) {
                        values.push(ip);
                    }
                }
                DNS_TYPE_AAAA if rdata.len() == 16 => {
                    let mut octets = [0u8; 16];
                    octets.copy_from_slice(rdata);
                    let ip = Ipv6Addr::from(octets).to_string();
                    if !values.contains(&ip) {
                        values.push(ip);
                    }
                }
                _ => {}
            }
        }
        pos = rdata_end;
    }

    Ok((
        DnsLookupAnswer {
            values,
            failure: None,
            error_code: None,
        },
        false,
    ))
}

/// Live `DomainVerifier` backed by [`LiveDnsResolver`].
#[derive(Debug, Clone, Default)]
pub struct LiveDomainVerifier {
    resolver: LiveDnsResolver,
}

impl LiveDomainVerifier {
    /// Creates a live domain verifier using `/etc/resolv.conf`.
    pub fn new() -> Self {
        Self {
            resolver: LiveDnsResolver::from_system_resolv_conf(),
        }
    }

    /// Creates a live domain verifier pinned to explicit nameservers.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_nameservers(nameservers: Vec<SocketAddr>) -> Self {
        Self {
            resolver: LiveDnsResolver::with_nameservers(nameservers),
        }
    }
}

#[async_trait]
impl DomainVerifier for LiveDomainVerifier {
    async fn check_txt(
        &self,
        domain: &str,
        expected_value: &str,
        now_ms: i64,
    ) -> Result<DnsRecordCheck, DomainError> {
        if is_test_domain(domain) {
            // Nobody can add a record to a name that is reserved for tests.
            let there = DnsLookupAnswer {
                values: vec![expected_value.trim().to_string()],
                failure: None,
                error_code: None,
            };
            return Ok(txt_check(domain, expected_value, there, now_ms));
        }
        Ok(self
            .resolver
            .check_txt(domain, expected_value, now_ms)
            .await)
    }
}

/// The lookup before an update marks a domain as verified, through the API, Terraform or a
/// workflow.
#[async_trait]
impl DomainTxtRecords for LiveDomainVerifier {
    async fn look_up(&self, domain: &str, text: &str) -> DomainTxtRecord {
        let now_ms = Utc::now().timestamp_millis();
        let looked_up = self.resolver.check_txt(domain, text, now_ms);
        let check = looked_up.outside().await;
        match check.outcome {
            DnsRecordCheckOutcome::Found => DomainTxtRecord::Found,
            DnsRecordCheckOutcome::WrongValue | DnsRecordCheckOutcome::NotFound => {
                DomainTxtRecord::Missing
            }
            DnsRecordCheckOutcome::NameNotFound
            | DnsRecordCheckOutcome::LookupFailed
            | DnsRecordCheckOutcome::NotCheckedYet => {
                DomainTxtRecord::Unread(describe_dns_record_check_in_english(&check))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custom_domain_certificates::reach::{check_cname, CnameCheckRequest, DomainReach};

    /// Domains that answer no request: only their DNS tells where they point.
    #[derive(Debug)]
    struct NothingAnswers;

    #[async_trait]
    impl DomainReach for NothingAnswers {
        async fn get(&self, _url: &str, _target_label: &str) -> Result<u16, String> {
            Err("connect ECONNREFUSED".to_string())
        }
    }

    /// The CNAME check of `domain`, looked up with `resolver`.
    async fn cname_of(resolver: &LiveDnsResolver, domain: &str) -> DnsRecordCheck {
        let request = CnameCheckRequest {
            full_domain: domain,
            expected_target: "statuspage.oneuptime.com.",
            http_url: "http://domain/v",
            https_url: "https://domain/v",
            target_label: "Status page domain",
            look_up_dns_even_when_reached: true,
        };
        check_cname(&NothingAnswers, resolver, &request, Utc::now()).await
    }

    fn encode_name_wire(name: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for label in name.split('.').filter(|l| !l.is_empty()) {
            out.push(u8::try_from(label.len()).unwrap_or(0));
            out.extend_from_slice(label.as_bytes());
        }
        out.push(0);
        out
    }

    /// Builds a minimal RFC 1035 DNS response packet for loopback testing.
    fn build_dns_response(req: &[u8], rcode: u16, answers: Vec<(u16, Vec<u8>)>) -> Vec<u8> {
        let tx_id = read_u16_be(req, 0).unwrap_or(0);
        let (_, q_end) = decode_dns_name(req, 12).unwrap_or_else(|_| (String::new(), 12));
        let question_slice = req.get(12..q_end + 4).unwrap_or(&[]);

        let mut resp = Vec::new();
        resp.extend_from_slice(&tx_id.to_be_bytes());
        let flags: u16 = 0x8180 | (rcode & 0x000F); // QR=1, RD=1, RA=1
        resp.extend_from_slice(&flags.to_be_bytes());
        resp.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT=1
        let ancount = u16::try_from(answers.len()).unwrap_or(0);
        resp.extend_from_slice(&ancount.to_be_bytes());
        resp.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
        resp.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT
        resp.extend_from_slice(question_slice);

        for (rtype, rdata) in answers {
            resp.extend_from_slice(&[0xC0, 0x0C]); // pointer to QNAME at offset 12
            resp.extend_from_slice(&rtype.to_be_bytes());
            resp.extend_from_slice(&DNS_CLASS_IN.to_be_bytes());
            resp.extend_from_slice(&60u32.to_be_bytes()); // TTL
            let rdlen = u16::try_from(rdata.len()).unwrap_or(0);
            resp.extend_from_slice(&rdlen.to_be_bytes());
            resp.extend_from_slice(&rdata);
        }
        resp
    }

    #[tokio::test]
    async fn live_dns_resolver_handles_cname_chains_txt_a_records_and_nxdomain(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let server = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = server.local_addr()?;

        let handle = tokio::spawn(async move {
            let mut buf = [0u8; 512];
            while let Ok((n, peer)) = server.recv_from(&mut buf).await {
                let req = &buf[..n];
                let Ok((qname, next)) = decode_dns_name(req, 12) else {
                    continue;
                };
                let qtype = read_u16_be(req, next).unwrap_or(0);
                let clean = normalize_dns_name(&qname);
                let resp = match (clean.as_str(), qtype) {
                    ("status.example.io", DNS_TYPE_CNAME) => build_dns_response(
                        req,
                        0,
                        vec![(DNS_TYPE_CNAME, encode_name_wire("alias.example.io"))],
                    ),
                    ("alias.example.io", DNS_TYPE_CNAME) => build_dns_response(
                        req,
                        0,
                        vec![(DNS_TYPE_CNAME, encode_name_wire("statuspage.oneuptime.com"))],
                    ),
                    ("wrong.example.io", DNS_TYPE_CNAME) => build_dns_response(
                        req,
                        0,
                        vec![(DNS_TYPE_CNAME, encode_name_wire("other.cdn.net"))],
                    ),
                    ("apex.example.io", DNS_TYPE_CNAME) => build_dns_response(req, 0, vec![]),
                    ("apex.example.io", DNS_TYPE_A) => {
                        build_dns_response(req, 0, vec![(DNS_TYPE_A, vec![203, 0, 113, 10])])
                    }
                    ("apex.example.io", DNS_TYPE_AAAA) => build_dns_response(req, 0, vec![]),
                    ("missing.example.io", _) => build_dns_response(req, 3, vec![]),
                    ("verify.example.io", DNS_TYPE_TXT) => {
                        let mut rdata = Vec::new();
                        let part1 = b"oneuptime-";
                        let part2 = b"verification-abc123";
                        rdata.push(u8::try_from(part1.len()).unwrap_or(0));
                        rdata.extend_from_slice(part1);
                        rdata.push(u8::try_from(part2.len()).unwrap_or(0));
                        rdata.extend_from_slice(part2);
                        build_dns_response(req, 0, vec![(DNS_TYPE_TXT, rdata)])
                    }
                    _ => build_dns_response(req, 2, vec![]),
                };
                let _ = server.send_to(&resp, peer).await;
            }
        });

        let resolver = LiveDnsResolver::with_nameservers(vec![addr]);

        // 1. Multi-hop CNAME chain reaches target.
        let check = cname_of(&resolver, "status.example.io.").await;
        assert!(check.is_found());
        assert_eq!(check.outcome, DnsRecordCheckOutcome::Found);
        assert_eq!(
            check.found_values,
            vec!["alias.example.io", "statuspage.oneuptime.com"]
        );

        // 2. Wrong CNAME value.
        let wrong = cname_of(&resolver, "wrong.example.io").await;
        assert!(!wrong.is_found());
        assert_eq!(wrong.outcome, DnsRecordCheckOutcome::WrongValue);
        assert_eq!(wrong.found_values, vec!["other.cdn.net"]);

        // 3. No CNAME, falls back to A record addresses.
        let apex = cname_of(&resolver, "apex.example.io").await;
        assert_eq!(apex.outcome, DnsRecordCheckOutcome::NotFound);
        assert_eq!(apex.addresses, Some(vec!["203.0.113.10".to_string()]));

        // 4. NXDOMAIN -> NameNotFound.
        let missing = cname_of(&resolver, "missing.example.io").await;
        assert_eq!(missing.outcome, DnsRecordCheckOutcome::NameNotFound);

        // 5. Multi-chunk TXT record matches concatenated value.
        let txt_ok = resolver
            .check_txt(
                "verify.example.io",
                "oneuptime-verification-abc123",
                1_767_225_600_000,
            )
            .await;
        assert!(txt_ok.is_found());
        assert_eq!(txt_ok.found_values, vec!["oneuptime-verification-abc123"]);

        // 6. Wrong TXT value.
        let txt_wrong = resolver
            .check_txt("verify.example.io", "other-token", 1_767_225_600_000)
            .await;
        assert_eq!(txt_wrong.outcome, DnsRecordCheckOutcome::WrongValue);

        handle.abort();
        Ok(())
    }

    #[test]
    fn dns_parser_rejects_pointer_loops_without_panicking() {
        // Self-referential pointer at offset 12 pointing back to offset 12.
        let malformed = vec![
            0x12, 0x34, 0x81, 0x80, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x0C,
        ];
        assert!(parse_dns_response(&malformed, 0x1234, DNS_TYPE_CNAME).is_err());
    }

    /// The sentences are the Dashboard's, which
    /// `packages/Common/Tests/Types/CustomDomain/RustDnsRecordCheckWordsGuard.test.ts` holds to
    /// the same file.
    #[test]
    fn a_check_is_said_in_the_dashboards_words() -> Result<(), serde_json::Error> {
        #[derive(Deserialize)]
        struct Said {
            check: DnsRecordCheck,
            english: String,
        }
        let words = include_str!("../tests/fixtures/dns_record_check_words.json");
        let said: Vec<Said> = serde_json::from_str(words)?;
        assert!(!said.is_empty());
        for Said { check, english } in said {
            assert_eq!(describe_dns_record_check_in_english(&check), english);
        }
        Ok(())
    }

    #[test]
    fn verify_cname_refuses_with_what_was_found_and_what_answered() {
        let mut check = DnsRecordCheck {
            record_type: DnsRecordType::CNAME,
            name: "status.acme.test".to_string(),
            expected_value: "statuspage.oneuptime.test".to_string(),
            found_values: vec!["elsewhere.test".to_string()],
            outcome: DnsRecordCheckOutcome::WrongValue,
            addresses: None,
            reached_oneuptime: Some(false),
            http_status: None,
            lookup_error: None,
            checked_at: None,
        };
        assert_eq!(
            not_verified_cname_message(&check),
            "We looked up the CNAME record of status.acme.test and got elsewhere.test, but expected statuspage.oneuptime.test. Change the record's value to statuspage.oneuptime.test. We keep checking every 15 minutes for the next hour, and less often after that."
        );
        check.http_status = Some(404);
        assert_eq!(
            not_verified_cname_message(&check),
            "We looked up the CNAME record of status.acme.test and got elsewhere.test, but expected statuspage.oneuptime.test. Change the record's value to statuspage.oneuptime.test. A request to status.acme.test did not reach OneUptime: it answered with HTTP 404. We keep checking every 15 minutes for the next hour, and less often after that."
        );
    }

    /// A DNS server that answers every question with this code, and with this TXT record.
    async fn server_saying(rcode: u16, txt: Option<&str>) -> std::io::Result<SocketAddr> {
        let socket = UdpSocket::bind("127.0.0.1:0").await?;
        let address = socket.local_addr()?;
        let mut records = Vec::new();
        if let Some(text) = txt {
            let mut data = vec![u8::try_from(text.len()).unwrap_or(0)];
            data.extend_from_slice(text.as_bytes());
            records.push((DNS_TYPE_TXT, data));
        }
        tokio::spawn(async move {
            let mut question = [0u8; 512];
            while let Ok((length, peer)) = socket.recv_from(&mut question).await {
                let answer = build_dns_response(&question[..length], rcode, records.clone());
                let _ = socket.send_to(&answer, peer).await;
            }
        });
        Ok(address)
    }

    /// What the TXT lookup of a domain finds that asks these servers.
    async fn looked_up_at(servers: [SocketAddr; 2]) -> (DnsRecordCheckOutcome, Option<String>) {
        let check = LiveDnsResolver::with_nameservers(servers.to_vec())
            .check_txt("Acme.IO.", " verification-1 ", 1_767_225_600_000)
            .await;
        assert_eq!(check.name, "acme.io");
        assert_eq!(check.expected_value, "verification-1");
        (check.outcome, check.lookup_error)
    }

    #[tokio::test]
    async fn a_server_that_fails_or_refuses_is_followed_by_the_next_one(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let has_it = server_saying(0, Some("verification-1")).await?;
        let found = (DnsRecordCheckOutcome::Found, None);
        for code in [1, 2, 4, 5, 9] {
            let fails = server_saying(code, None).await?;
            assert_eq!(looked_up_at([fails, has_it]).await, found, "code {code}");
        }
        let gone = UdpSocket::bind("127.0.0.1:0").await?.local_addr()?;
        assert_eq!(looked_up_at([gone, has_it]).await, found);

        // "No such name" and "no such record" are answers, and nobody else is asked.
        let no_such_name = server_saying(3, None).await?;
        let no_such_record = server_saying(0, None).await?;
        assert_eq!(
            looked_up_at([no_such_name, has_it]).await,
            (DnsRecordCheckOutcome::NameNotFound, None)
        );
        assert_eq!(
            looked_up_at([no_such_record, has_it]).await,
            (DnsRecordCheckOutcome::NotFound, None)
        );

        let fails = server_saying(2, None).await?;
        let refuses = server_saying(5, None).await?;
        assert_eq!(
            looked_up_at([fails, refuses]).await,
            (
                DnsRecordCheckOutcome::LookupFailed,
                Some("EREFUSED".to_string())
            )
        );
        Ok(())
    }

    /// What an update that marks a domain as verified is told of its TXT record.
    #[tokio::test]
    async fn a_missing_record_is_told_from_one_that_could_not_be_looked_up() -> std::io::Result<()>
    {
        let unread = |why: &str| DomainTxtRecord::Unread(why.to_string());
        for (code, record, expected) in [
            (0, Some("verification-1"), DomainTxtRecord::Found),
            (0, Some("verification-of-another"), DomainTxtRecord::Missing),
            (0, None, DomainTxtRecord::Missing),
            (3, None, unread("We looked up acme.io, and it does not exist in DNS yet. Check that acme.io is your domain, and add a TXT record with the value verification-1 at its DNS provider.")),
            (2, None, unread("We could not look up the TXT record of acme.io: the DNS server did not answer. Try again in a few minutes.")),
        ] {
            let server = server_saying(code, record).await?;
            let verifier = LiveDomainVerifier::with_nameservers(vec![server]);
            let found = verifier.look_up("acme.io", "verification-1").await;
            assert_eq!(found, expected, "code {code}, record {record:?}");
        }
        Ok(())
    }

    #[test]
    fn dns_wire_codec_handles_errors_rcodes_and_aaaa_records() -> Result<(), String> {
        assert!(encode_dns_query(1, "bad..label", DNS_TYPE_A).is_err());
        let long_label = format!("{}.io", "a".repeat(64));
        assert!(encode_dns_query(1, &long_label, DNS_TYPE_A).is_err());

        // Header validation errors
        assert_eq!(
            parse_dns_response(&[0u8; 4], 1, DNS_TYPE_A)
                .err()
                .as_deref(),
            Some("DNS_SHORT_HEADER")
        );
        let mut wrong_tx = [0u8; 12];
        wrong_tx[2] = 0x80;
        assert_eq!(
            parse_dns_response(&wrong_tx, 0x1234, DNS_TYPE_A)
                .err()
                .as_deref(),
            Some("DNS_TXID_MISMATCH")
        );
        let query_not_resp = [0x12, 0x34, 0x01, 0x00, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(
            parse_dns_response(&query_not_resp, 0x1234, DNS_TYPE_A)
                .err()
                .as_deref(),
            Some("DNS_NOT_RESPONSE")
        );

        // Truncated flag (TC = 0x0200)
        let truncated = [0x12, 0x34, 0x83, 0x80, 0, 0, 0, 0, 0, 0, 0, 0];
        let (ans, is_tc) = parse_dns_response(&truncated, 0x1234, DNS_TYPE_A)?;
        assert!(is_tc);
        assert!(ans.values.is_empty());

        // A server that says that it failed or refuses has given no answer.
        for (rcode, expected) in [
            (1u8, "EFORMERR"),
            (2, "ESERVFAIL"),
            (4, "ENOTIMP"),
            (5, "EREFUSED"),
            (9, "EBADRESP"),
        ] {
            let pkt = [0x12, 0x34, 0x81, 0x80 | rcode, 0, 0, 0, 0, 0, 0, 0, 0];
            assert_eq!(
                parse_dns_response(&pkt, 0x1234, DNS_TYPE_A)
                    .err()
                    .as_deref(),
                Some(expected)
            );
        }

        // Bad pointer (offset out of bounds), bad label bits (0x40), truncated question/answer
        let bad_ptr = [0x12, 0x34, 0x81, 0x80, 0, 1, 0, 0, 0, 0, 0, 0, 0xC0, 0xFF];
        assert_eq!(
            parse_dns_response(&bad_ptr, 0x1234, DNS_TYPE_A)
                .err()
                .as_deref(),
            Some("DNS_BAD_POINTER")
        );
        let bad_label = [0x12, 0x34, 0x81, 0x80, 0, 1, 0, 0, 0, 0, 0, 0, 0x40, 0x00];
        assert_eq!(
            parse_dns_response(&bad_label, 0x1234, DNS_TYPE_A)
                .err()
                .as_deref(),
            Some("DNS_BAD_LABEL")
        );
        let short_q = [0x12, 0x34, 0x81, 0x80, 0, 1, 0, 0, 0, 0, 0, 0, 0x00, 0x00];
        assert_eq!(
            parse_dns_response(&short_q, 0x1234, DNS_TYPE_A)
                .err()
                .as_deref(),
            Some("DNS_TRUNCATED")
        );

        // Valid AAAA record parsing + duplicate suppression
        let req = encode_dns_query(0x4321, "v6.example.io", DNS_TYPE_AAAA)?;
        let v6_bytes = Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1)
            .octets()
            .to_vec();
        let resp = build_dns_response(
            &req,
            0,
            vec![(DNS_TYPE_AAAA, v6_bytes.clone()), (DNS_TYPE_AAAA, v6_bytes)],
        );
        let (parsed, tc) = parse_dns_response(&resp, 0x4321, DNS_TYPE_AAAA)?;
        assert!(!tc);
        assert_eq!(parsed.values, vec!["2001:db8::1"]);
        Ok(())
    }

    #[tokio::test]
    async fn live_dns_resolver_handles_tcp_fallback_invalid_names_and_live_verifier(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Default constructors & resolv.conf reader
        let _default_resolver = LiveDnsResolver::default();
        let _default_verifier = LiveDomainVerifier::new();

        // UDP and TCP on the same loopback port, to test TC -> TCP fallback. A port that is free
        // over UDP can be taken over TCP: then the next one.
        let mut on_one_port = None;
        for _ in 0..64 {
            let udp = UdpSocket::bind("127.0.0.1:0").await?;
            if let Ok(tcp) = tokio::net::TcpListener::bind(udp.local_addr()?).await {
                on_one_port = Some((udp, tcp));
                break;
            }
        }
        let (udp, tcp) = on_one_port.ok_or("no loopback port is free for both UDP and TCP")?;
        let addr = udp.local_addr()?;

        let udp_task = tokio::spawn(async move {
            let mut buf = [0u8; 512];
            while let Ok((n, peer)) = udp.recv_from(&mut buf).await {
                let req = &buf[..n];
                let Ok((qname, next)) = decode_dns_name(req, 12) else {
                    continue;
                };
                let qtype = read_u16_be(req, next).unwrap_or(0);
                let clean = normalize_dns_name(&qname);
                let resp = match (clean.as_str(), qtype) {
                    ("tcp.example.io", DNS_TYPE_TXT) => {
                        let tx = read_u16_be(req, 0).unwrap_or(0);
                        let mut tc_pkt = Vec::new();
                        tc_pkt.extend_from_slice(&tx.to_be_bytes());
                        tc_pkt.extend_from_slice(&0x8380u16.to_be_bytes()); // QR=1, TC=1
                        tc_pkt.extend_from_slice(&[0u8; 8]);
                        tc_pkt
                    }
                    ("empty.example.io", DNS_TYPE_TXT) => build_dns_response(req, 0, vec![]),
                    ("nx.example.io", _) => build_dns_response(req, 3, vec![]),
                    ("servfail.example.io", _) => build_dns_response(req, 2, vec![]),
                    ("dual.example.io", DNS_TYPE_A) => {
                        build_dns_response(req, 0, vec![(DNS_TYPE_A, vec![203, 0, 113, 2])])
                    }
                    ("dual.example.io", DNS_TYPE_AAAA) => build_dns_response(
                        req,
                        0,
                        vec![(
                            DNS_TYPE_AAAA,
                            Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 2)
                                .octets()
                                .to_vec(),
                        )],
                    ),
                    _ => build_dns_response(req, 0, vec![]),
                };
                let _ = udp.send_to(&resp, peer).await;
            }
        });

        let tcp_task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = tcp.accept().await {
                let mut len_buf = [0u8; 2];
                if stream.read_exact(&mut len_buf).await.is_err() {
                    continue;
                }
                let qlen = usize::from(u16::from_be_bytes(len_buf));
                let mut qbuf = vec![0u8; qlen];
                if stream.read_exact(&mut qbuf).await.is_err() {
                    continue;
                }
                let mut rdata = Vec::new();
                let tok = b"tcp-verified-token";
                rdata.push(u8::try_from(tok.len()).unwrap_or(0));
                rdata.extend_from_slice(tok);
                let resp = build_dns_response(&qbuf, 0, vec![(DNS_TYPE_TXT, rdata)]);
                let rlen = u16::try_from(resp.len()).unwrap_or(0);
                let mut framed = Vec::with_capacity(2 + resp.len());
                framed.extend_from_slice(&rlen.to_be_bytes());
                framed.extend_from_slice(&resp);
                let _ = stream.write_all(&framed).await;
            }
        });

        let resolver = LiveDnsResolver::with_nameservers(vec![addr]);

        // Truncated UDP triggers TCP fallback and resolves TXT cleanly.
        let tcp_txt = resolver
            .check_txt("tcp.example.io", "tcp-verified-token", 1_767_225_600_000)
            .await;
        assert_eq!(tcp_txt.outcome, DnsRecordCheckOutcome::Found);
        assert_eq!(tcp_txt.found_values, vec!["tcp-verified-token"]);

        // Empty TXT -> NotFound, NXDOMAIN -> NameNotFound, SERVFAIL -> LookupFailed
        assert_eq!(
            resolver
                .check_txt("empty.example.io", "tok", 1_767_225_600_000)
                .await
                .outcome,
            DnsRecordCheckOutcome::NotFound
        );
        assert_eq!(
            resolver
                .check_txt("nx.example.io", "tok", 1_767_225_600_000)
                .await
                .outcome,
            DnsRecordCheckOutcome::NameNotFound
        );
        let sf = resolver
            .check_txt("servfail.example.io", "tok", 1_767_225_600_000)
            .await;
        assert_eq!(sf.outcome, DnsRecordCheckOutcome::LookupFailed);
        assert_eq!(sf.lookup_error.as_deref(), Some("ESERVFAIL"));

        // resolve_addresses merges A + AAAA, handles both NXDOMAIN, and handles SERVFAIL.
        let dual = resolver.resolve_addresses("dual.example.io").await;
        assert_eq!(dual.values, vec!["203.0.113.2", "2001:db8::2"]);
        let nx_addr = resolver.resolve_addresses("nx.example.io").await;
        assert_eq!(nx_addr.failure, Some(DnsLookupFailure::NameNotFound));
        let sf_addr = resolver.resolve_addresses("servfail.example.io").await;
        assert_eq!(sf_addr.failure, Some(DnsLookupFailure::NoAnswer));

        // Empty / invalid name and empty nameservers list
        let empty_name = resolver.resolve_txt("   ").await;
        assert_eq!(empty_name.error_code.as_deref(), Some("EBADNAME"));
        let bad_label = resolver.resolve_txt("bad..host.io").await;
        assert_eq!(bad_label.error_code.as_deref(), Some("EBADNAME"));
        let no_ns = LiveDnsResolver::with_nameservers(vec![]);
        let no_ns_res = no_ns.resolve_txt("valid.io").await;
        assert_eq!(no_ns_res.error_code.as_deref(), Some("ECONNREFUSED"));

        // LiveDomainVerifier: test domain short-circuit + real TXT via mock nameserver
        let verifier = LiveDomainVerifier::with_nameservers(vec![addr]);
        let now_ms = 1_767_225_600_000;
        let test_dom = verifier
            .check_txt("status.example.com", "any-tok", now_ms)
            .await?;
        assert!(test_dom.is_found());
        let live_dom = verifier
            .check_txt("tcp.example.io", "tcp-verified-token", now_ms)
            .await?;
        assert!(live_dom.is_found());

        udp_task.abort();
        tcp_task.abort();
        Ok(())
    }
}
