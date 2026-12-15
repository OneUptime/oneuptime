//! Custom-domain DNS verification, RFC 1035 DNS wire client, `check-dns`
//! verify-and-order workflow, per-domain / per-project / installation
//! certificate order throttling, `CertificateOrderFailures` cache, and
//! `CustomDomainCertificates` (#13944, #14163, #13889).

use crate::shown_image_access::{build_pg_service, enrich_props_for_project};
use crate::state::{
    CoreDomainState, CustomDomainKind, CustomDomainRecord, DnsChecker, DnsVerificationOutcome,
    DomainVerifier,
};
use crate::DomainError;
use async_trait::async_trait;
use chrono::{DateTime, TimeZone, Utc};
use ou_db_pg::{find_table, DbError, InteractionProps};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use uuid::Uuid;

// ============================================================================
// Constants (matching Node's CertificateOrder, Budget, Failures & DnsCheck)
// ============================================================================

/// How often a person may trigger an on-demand certificate order per domain.
pub const ON_DEMAND_ORDER_WINDOW_IN_MINUTES: u64 = 15;
/// How many on-demand certificate orders one project may place per 15-minute window.
pub const ON_DEMAND_ORDERS_PER_PROJECT_PER_WINDOW: u64 = 5;
/// How many new-certificate orders the installation may place per 15-minute window.
pub const INSTALLATION_NEW_CERT_ORDERS_PER_WINDOW: u64 = 12;
/// How many days failed order records are retained in Valkey/cache.
pub const FAILURE_KEEP_FOR_IN_DAYS: u64 = 7;
/// Maximum CNAME hops followed during chain resolution (Node's `MAX_CNAME_HOPS`).
pub const MAX_CNAME_HOPS: usize = 8;
/// Maximum A/AAAA addresses shown when a CNAME is missing (Node's `MAX_ADDRESSES_SHOWN`).
pub const MAX_ADDRESSES_SHOWN: usize = 4;
/// Interval mentioned in Node's `verify-cname` refusal message.
pub const CNAME_CHECK_RUN_INTERVAL_IN_MINUTES: u64 = 15;

/// Cache key prefix matching Node's `GlobalCache("CustomDomainOnDemandCertificateOrder", domain)`.
pub const ON_DEMAND_ORDER_KEY_PREFIX: &str = "CustomDomainOnDemandCertificateOrder-";
/// Cache key prefix matching Node's `GlobalCache("CustomDomainCertificateOrderBudget", ...)`.
pub const ORDER_BUDGET_KEY_PREFIX: &str = "CustomDomainCertificateOrderBudget-";
/// On-demand budget name matching Node's `CertificateOrder.ON_DEMAND_ORDER_BUDGET`.
pub const ON_DEMAND_ORDER_BUDGET: &str = "CustomDomainOnDemandOrders";
/// Cache key prefix matching Node's `GlobalCache("LetsEncryptAccountOrderBudget", ...)`.
pub const LETS_ENCRYPT_BUDGET_KEY_PREFIX: &str = "LetsEncryptAccountOrderBudget-";
/// Cache key prefix matching Node's `GlobalCache("CustomDomainCertificateOrderFailure", domain)`.
pub const ORDER_FAILURE_KEY_PREFIX: &str = "CustomDomainCertificateOrderFailure-";

const ON_DEMAND_ORDERING_SENTINEL: &str = "ordering";

/// Message returned when a project or installation exhausts its 15-minute certificate order budget.
pub const ORDER_BUDGET_LIMIT_REACHED_MESSAGE: &str = "This installation has used up its new certificates from Let's Encrypt for the moment. Nothing was ordered: the certificate is ordered automatically shortly, or you can try again in 15 minutes.";

/// Reserved IANA test domain suffixes matching Node's `Domain.TEST_DOMAIN_SUFFIXES`.
const TEST_DOMAIN_SUFFIXES: &[&str] = &[".example.com", ".example.org", ".example.net", ".test"];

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

/// Cached failed certificate order record (Node's `CertificateOrderFailure`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CertificateOrderFailure {
    /// Human-readable error message.
    pub error: String,
    /// ISO-8601 timestamp of the latest failure.
    pub failed_at: String,
    /// ISO-8601 timestamp of the first failure in the streak.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_failed_at: Option<String>,
    /// Number of consecutive failures.
    pub failures: u32,
}

/// Outcome of claiming the 15-minute per-domain on-demand order window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnDemandOrderClaim {
    /// Whether this caller won the slot to place an order now.
    pub may_order: bool,
    /// Last order's failure message within this window, if any.
    pub last_error: Option<String>,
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

/// Returns `true` for IANA reserved test domains (Node's `Domain.isTestDomain`).
pub fn is_test_domain(domain: &str) -> bool {
    let normalized = normalize_dns_name(domain);
    TEST_DOMAIN_SUFFIXES
        .iter()
        .any(|suffix| normalized.ends_with(suffix))
}

/// Formats a Unix millisecond timestamp as an ISO-8601 UTC string with milliseconds.
fn iso_now_from_ms(ms: i64) -> String {
    Utc.timestamp_millis_opt(ms)
        .single()
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Formats `check` in English matching Node's `describeDnsRecordCheckInEnglish`.
pub fn describe_dns_record_check_in_english(check: &DnsRecordCheck) -> String {
    let is_cname = matches!(check.record_type, DnsRecordType::CNAME);
    let name = &check.name;
    let expected = &check.expected_value;
    let found = if is_cname {
        check.found_values.join(" → ")
    } else {
        check
            .found_values
            .iter()
            .map(|v| format!("\"{v}\""))
            .collect::<Vec<_>>()
            .join(", ")
    };

    match check.outcome {
        DnsRecordCheckOutcome::Found => {
            if is_cname {
                if check.found_values.is_empty() {
                    format!("{name} reaches OneUptime.")
                } else {
                    format!("{name} points to {expected}.")
                }
            } else {
                format!("{name} has the TXT record \"{expected}\".")
            }
        }
        DnsRecordCheckOutcome::WrongValue => {
            if is_cname {
                format!(
                    "{name} points to {found} instead of {expected}. Change the CNAME record for {name} to point to {expected}."
                )
            } else {
                format!(
                    "{name} has TXT records ({found}), but none of them match \"{expected}\". Add a TXT record on {name} with the value \"{expected}\"."
                )
            }
        }
        DnsRecordCheckOutcome::NotFound => {
            if !is_cname {
                return format!(
                    "No TXT record was found for {name}. Add a TXT record on {name} with the value \"{expected}\"."
                );
            }
            if let Some(addresses) = check.addresses.as_ref().filter(|a| !a.is_empty()) {
                let addrs = addresses.join(", ");
                format!(
                    "{name} has no CNAME record and resolves to {addrs} instead. Replace the A or AAAA record for {name} with a CNAME pointing to {expected}."
                )
            } else {
                format!(
                    "No CNAME record was found for {name}. Add a CNAME record for {name} pointing to {expected}."
                )
            }
        }
        DnsRecordCheckOutcome::NameNotFound => {
            if is_cname {
                format!(
                    "{name} was not found in DNS. Add a CNAME record for {name} pointing to {expected}."
                )
            } else {
                format!(
                    "{name} was not found in DNS. Add a TXT record on {name} with the value \"{expected}\"."
                )
            }
        }
        DnsRecordCheckOutcome::LookupFailed => {
            format!("Could not look up DNS records for {name}. Please try again in a few moments.")
        }
        DnsRecordCheckOutcome::NotCheckedYet => {
            format!("{name} has not been checked yet.")
        }
    }
}

/// Refusal message for `verify-cname` when the CNAME record is not verified
/// (Node's `CustomDomainRoutes.getNotVerifiedMessage`).
pub fn not_verified_cname_message(check: &DnsRecordCheck) -> String {
    format!(
        "{} We keep checking every {CNAME_CHECK_RUN_INTERVAL_IN_MINUTES} minutes for the next hour, and less often after that.",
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
    /// Timeout, SERVFAIL, REFUSED, or transport error.
    NoAnswer,
}

/// Result of a single DNS record query (Node's `DnsLookupAnswer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsLookupAnswer {
    /// Parsed record values.
    pub values: Vec<String>,
    /// Failure category when lookup did not cleanly succeed.
    pub failure: Option<DnsLookupFailure>,
    /// Short error code (e.g. `SERVFAIL`, `TIMEOUT`, `REFUSED`).
    pub error_code: Option<String>,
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
                error_code: Some("NXDOMAIN".to_string()),
            };
        }
        DnsLookupAnswer {
            values,
            failure: a.failure.or(aaaa.failure),
            error_code: a.error_code.or(aaaa.error_code),
        }
    }

    /// Follows the CNAME chain of `name` up to `MAX_CNAME_HOPS`, matching
    /// Node's `CustomDomainDnsCheck.followCnameChain`.
    pub async fn follow_cname_chain(
        &self,
        name: &str,
        expected_target: &str,
    ) -> (Vec<String>, bool, Option<DnsLookupAnswer>) {
        let target = normalize_dns_name(expected_target);
        let mut chain = Vec::new();
        let mut seen = HashSet::new();
        let mut current = normalize_dns_name(name);
        seen.insert(current.clone());
        let mut first_hop_failure = None;

        for hop in 0..MAX_CNAME_HOPS {
            let answer = self.resolve_cname(&current).await;
            if let Some(next_raw) = answer.values.first() {
                let next = normalize_dns_name(next_raw);
                if next.is_empty() {
                    break;
                }
                chain.push(next.clone());
                if !target.is_empty() && next == target {
                    return (chain, true, None);
                }
                if !seen.insert(next.clone()) {
                    // CNAME loop detected; stop cleanly.
                    break;
                }
                current = next;
            } else {
                if hop == 0 {
                    first_hop_failure = Some(answer);
                }
                break;
            }
        }

        (chain, false, first_hop_failure)
    }

    /// Performs a full CNAME check returning Node's `DnsRecordCheck`.
    pub async fn check_cname(
        &self,
        full_domain: &str,
        expected_target: &str,
        checked_at_ms: i64,
    ) -> DnsRecordCheck {
        let name = normalize_dns_name(full_domain);
        let expected = normalize_dns_name(expected_target);
        let checked_at = Some(iso_now_from_ms(checked_at_ms));

        let (chain, reaches_target, first_hop_failure) =
            self.follow_cname_chain(&name, &expected).await;

        if reaches_target {
            return DnsRecordCheck {
                record_type: DnsRecordType::CNAME,
                name,
                expected_value: expected,
                found_values: chain,
                outcome: DnsRecordCheckOutcome::Found,
                addresses: None,
                reached_oneuptime: None,
                http_status: None,
                lookup_error: None,
                checked_at,
            };
        }

        if !chain.is_empty() {
            return DnsRecordCheck {
                record_type: DnsRecordType::CNAME,
                name,
                expected_value: expected,
                found_values: chain,
                outcome: DnsRecordCheckOutcome::WrongValue,
                addresses: None,
                reached_oneuptime: None,
                http_status: None,
                lookup_error: None,
                checked_at,
            };
        }

        if let Some(fail) = first_hop_failure {
            match fail.failure {
                Some(DnsLookupFailure::NameNotFound) => {
                    return DnsRecordCheck {
                        record_type: DnsRecordType::CNAME,
                        name,
                        expected_value: expected,
                        found_values: Vec::new(),
                        outcome: DnsRecordCheckOutcome::NameNotFound,
                        addresses: None,
                        reached_oneuptime: None,
                        http_status: None,
                        lookup_error: None,
                        checked_at,
                    };
                }
                Some(DnsLookupFailure::NoAnswer) => {
                    return DnsRecordCheck {
                        record_type: DnsRecordType::CNAME,
                        name,
                        expected_value: expected,
                        found_values: Vec::new(),
                        outcome: DnsRecordCheckOutcome::LookupFailed,
                        addresses: None,
                        reached_oneuptime: None,
                        http_status: None,
                        lookup_error: fail.error_code,
                        checked_at,
                    };
                }
                None => {}
            }
        }

        let addrs = self.resolve_addresses(&name).await;
        let shown: Vec<String> = addrs.values.into_iter().take(MAX_ADDRESSES_SHOWN).collect();
        DnsRecordCheck {
            record_type: DnsRecordType::CNAME,
            name,
            expected_value: expected,
            found_values: Vec::new(),
            outcome: DnsRecordCheckOutcome::NotFound,
            addresses: (!shown.is_empty()).then_some(shown),
            reached_oneuptime: None,
            http_status: None,
            lookup_error: None,
            checked_at,
        }
    }

    /// Performs a full TXT check returning Node's `DnsRecordCheck`.
    pub async fn check_txt(
        &self,
        domain: &str,
        expected_value: &str,
        checked_at_ms: i64,
    ) -> DnsRecordCheck {
        let name = normalize_dns_name(domain);
        let expected = expected_value.trim().to_string();
        let checked_at = Some(iso_now_from_ms(checked_at_ms));

        let answer = self.resolve_txt(&name).await;
        if answer.values.iter().any(|v| v.trim() == expected) {
            return DnsRecordCheck {
                record_type: DnsRecordType::TXT,
                name,
                expected_value: expected,
                found_values: answer.values,
                outcome: DnsRecordCheckOutcome::Found,
                addresses: None,
                reached_oneuptime: None,
                http_status: None,
                lookup_error: None,
                checked_at,
            };
        }
        if !answer.values.is_empty() {
            return DnsRecordCheck {
                record_type: DnsRecordType::TXT,
                name,
                expected_value: expected,
                found_values: answer.values,
                outcome: DnsRecordCheckOutcome::WrongValue,
                addresses: None,
                reached_oneuptime: None,
                http_status: None,
                lookup_error: None,
                checked_at,
            };
        }
        let (outcome, lookup_error) = match answer.failure {
            Some(DnsLookupFailure::NameNotFound) => (DnsRecordCheckOutcome::NameNotFound, None),
            Some(DnsLookupFailure::NoAnswer) => {
                (DnsRecordCheckOutcome::LookupFailed, answer.error_code)
            }
            None => (DnsRecordCheckOutcome::NotFound, None),
        };
        DnsRecordCheck {
            record_type: DnsRecordType::TXT,
            name,
            expected_value: expected,
            found_values: Vec::new(),
            outcome,
            addresses: None,
            reached_oneuptime: None,
            http_status: None,
            lookup_error,
            checked_at,
        }
    }

    async fn query(&self, name: &str, qtype: u16) -> DnsLookupAnswer {
        let clean = normalize_dns_name(name);
        if clean.is_empty() {
            return DnsLookupAnswer {
                values: Vec::new(),
                failure: Some(DnsLookupFailure::NameNotFound),
                error_code: Some("INVALID_NAME".to_string()),
            };
        }

        let tx_id: u16 = rand::random();
        let Ok(packet) = encode_dns_query(tx_id, &clean, qtype) else {
            return DnsLookupAnswer {
                values: Vec::new(),
                failure: Some(DnsLookupFailure::NameNotFound),
                error_code: Some("INVALID_NAME".to_string()),
            };
        };

        let mut last_error = "NO_NAMESERVER".to_string();
        for server in &self.nameservers {
            for _attempt in 0..self.retries.max(1) {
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
            .map_err(|_| "UDP_BIND_ERROR".to_string())?;
        socket
            .connect(server)
            .await
            .map_err(|_| "UDP_CONNECT_ERROR".to_string())?;
        socket
            .send(packet)
            .await
            .map_err(|_| "UDP_SEND_ERROR".to_string())?;

        let mut buf = vec![0u8; 4096];
        let received = tokio::time::timeout(self.timeout, socket.recv(&mut buf))
            .await
            .map_err(|_| "TIMEOUT".to_string())?
            .map_err(|_| "UDP_RECV_ERROR".to_string())?;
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
            .map_err(|_| "TCP_TIMEOUT".to_string())?
            .map_err(|_| "TCP_CONNECT_ERROR".to_string())?;
        let len = u16::try_from(packet.len()).map_err(|_| "PACKET_TOO_LARGE".to_string())?;
        let mut framed = Vec::with_capacity(2 + packet.len());
        framed.extend_from_slice(&len.to_be_bytes());
        framed.extend_from_slice(packet);
        tokio::time::timeout(self.timeout, stream.write_all(&framed))
            .await
            .map_err(|_| "TCP_TIMEOUT".to_string())?
            .map_err(|_| "TCP_WRITE_ERROR".to_string())?;

        let mut len_buf = [0u8; 2];
        tokio::time::timeout(self.timeout, stream.read_exact(&mut len_buf))
            .await
            .map_err(|_| "TCP_TIMEOUT".to_string())?
            .map_err(|_| "TCP_READ_ERROR".to_string())?;
        let resp_len = usize::from(u16::from_be_bytes(len_buf));
        if resp_len == 0 || resp_len > 65_535 {
            return Err("TCP_INVALID_LENGTH".to_string());
        }
        let mut resp = vec![0u8; resp_len];
        tokio::time::timeout(self.timeout, stream.read_exact(&mut resp))
            .await
            .map_err(|_| "TCP_TIMEOUT".to_string())?
            .map_err(|_| "TCP_READ_ERROR".to_string())?;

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

/// Parses an RFC 1035 response packet, returning `(answer, truncated_flag)`.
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
                error_code: Some("NXDOMAIN".to_string()),
            },
            false,
        ));
    }
    if rcode != 0 {
        let code = match rcode {
            1 => "FORMERR",
            2 => "SERVFAIL",
            4 => "NOTIMP",
            5 => "REFUSED",
            _ => "RCODE_ERROR",
        };
        return Ok((
            DnsLookupAnswer {
                values: Vec::new(),
                failure: Some(DnsLookupFailure::NoAnswer),
                error_code: Some(code.to_string()),
            },
            false,
        ));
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
    pub fn with_nameservers(nameservers: Vec<SocketAddr>) -> Self {
        Self {
            resolver: LiveDnsResolver::with_nameservers(nameservers),
        }
    }
}

#[async_trait]
impl DomainVerifier for LiveDomainVerifier {
    async fn verify_cname(
        &self,
        full_domain: &str,
        expected_cname: &str,
    ) -> Result<DnsVerificationOutcome, DomainError> {
        let now_ms = Utc::now().timestamp_millis();
        let check = self
            .resolver
            .check_cname(full_domain, expected_cname, now_ms)
            .await;
        Ok(DnsVerificationOutcome {
            verified: check.is_found(),
            observed_records: check.found_values.clone(),
            message: describe_dns_record_check_in_english(&check),
        })
    }

    async fn verify_txt(
        &self,
        domain: &str,
        expected_txt: &str,
    ) -> Result<DnsVerificationOutcome, DomainError> {
        let now_ms = Utc::now().timestamp_millis();
        if is_test_domain(domain) {
            return Ok(DnsVerificationOutcome {
                verified: true,
                observed_records: vec![expected_txt.trim().to_string()],
                message: format!("{domain} has the TXT record \"{expected_txt}\"."),
            });
        }
        let check = self.resolver.check_txt(domain, expected_txt, now_ms).await;
        Ok(DnsVerificationOutcome {
            verified: check.is_found(),
            observed_records: check.found_values.clone(),
            message: describe_dns_record_check_in_english(&check),
        })
    }
}

/// Live `DnsChecker` backed by [`LiveDnsResolver`], returning Node's exact
/// `DnsRecordCheck` JSON object.
#[derive(Debug, Clone, Default)]
pub struct LiveDnsChecker {
    resolver: LiveDnsResolver,
}

impl LiveDnsChecker {
    /// Creates a live DNS checker using `/etc/resolv.conf`.
    pub fn new() -> Self {
        Self {
            resolver: LiveDnsResolver::from_system_resolv_conf(),
        }
    }

    /// Creates a live DNS checker pinned to explicit nameservers.
    pub fn with_nameservers(nameservers: Vec<SocketAddr>) -> Self {
        Self {
            resolver: LiveDnsResolver::with_nameservers(nameservers),
        }
    }
}

#[async_trait]
impl DnsChecker for LiveDnsChecker {
    async fn check_dns(
        &self,
        full_domain: &str,
        expected_cname: &str,
    ) -> Result<Value, DomainError> {
        let now_ms = Utc::now().timestamp_millis();
        let check = self
            .resolver
            .check_cname(full_domain, expected_cname, now_ms)
            .await;
        serde_json::to_value(check)
            .map_err(|err| DomainError::Internal(format!("serializing DnsRecordCheck: {err}")))
    }
}

// ============================================================================
// Certificate Order Throttling & Failure Store (Valkey / CacheBackend)
// ============================================================================

fn window_index(now_ms: i64) -> u64 {
    let non_neg = u64::try_from(now_ms).unwrap_or(0);
    non_neg / (ON_DEMAND_ORDER_WINDOW_IN_MINUTES * 60 * 1000)
}

/// Claims the 15-minute on-demand order window for `domain` (`SET NX EX 900`).
pub async fn claim_on_demand_order(state: &CoreDomainState, domain: &str) -> OnDemandOrderClaim {
    let key = format!("{ON_DEMAND_ORDER_KEY_PREFIX}{}", normalize_dns_name(domain));
    let ttl = Duration::from_secs(ON_DEMAND_ORDER_WINDOW_IN_MINUTES * 60);
    let Some(atomic) = state.atomic_cache.as_ref() else {
        return OnDemandOrderClaim {
            may_order: false,
            last_error: None,
        };
    };

    match atomic
        .set_if_absent(&key, ON_DEMAND_ORDERING_SENTINEL.to_string(), ttl)
        .await
    {
        Ok(true) => OnDemandOrderClaim {
            may_order: true,
            last_error: None,
        },
        Ok(false) => {
            let last = match state.cache.as_ref() {
                Some(cache) => cache.get(&key).await.ok().flatten(),
                None => None,
            };
            let last_error =
                last.filter(|val| !val.is_empty() && val != ON_DEMAND_ORDERING_SENTINEL);
            OnDemandOrderClaim {
                may_order: false,
                last_error,
            }
        }
        Err(_) => OnDemandOrderClaim {
            may_order: false,
            last_error: None,
        },
    }
}

/// Releases the 15-minute on-demand order claim only if it is still `"ordering"`.
pub async fn release_on_demand_order(state: &CoreDomainState, domain: &str) {
    let Some(atomic) = state.atomic_cache.as_ref() else {
        return;
    };
    let key = format!("{ON_DEMAND_ORDER_KEY_PREFIX}{}", normalize_dns_name(domain));
    let _ = atomic
        .delete_if_value(&key, ON_DEMAND_ORDERING_SENTINEL)
        .await;
}

/// Stores the failure error in the 15-minute per-domain on-demand window.
pub async fn record_on_demand_order_failure(state: &CoreDomainState, domain: &str, error: &str) {
    let Some(cache) = state.cache.as_ref() else {
        return;
    };
    let key = format!("{ON_DEMAND_ORDER_KEY_PREFIX}{}", normalize_dns_name(domain));
    let msg = if error.trim().is_empty() {
        "We could not order an SSL certificate for this domain.".to_string()
    } else {
        error.trim().to_string()
    };
    let _ = cache
        .set(
            &key,
            msg,
            Duration::from_secs(ON_DEMAND_ORDER_WINDOW_IN_MINUTES * 60),
        )
        .await;
}

/// Consumes one slot from the project's 15-minute on-demand certificate budget
/// (max `ON_DEMAND_ORDERS_PER_PROJECT_PER_WINDOW = 5`, Node's `takeOnDemandOrderSlot`).
pub async fn take_project_on_demand_slot(state: &CoreDomainState, project_id: &str) -> bool {
    let Some(atomic) = state.atomic_cache.as_ref() else {
        return false;
    };
    let pid = if project_id.trim().is_empty() {
        "unknown-project".to_string()
    } else {
        project_id.trim().to_ascii_lowercase()
    };
    let idx = window_index(state.now_ms());
    let key = format!("{ORDER_BUDGET_KEY_PREFIX}{ON_DEMAND_ORDER_BUDGET}-{pid}-{idx}");
    let ttl = Duration::from_secs(ON_DEMAND_ORDER_WINDOW_IN_MINUTES * 2 * 60);
    match atomic.increment_with_expiry(&key, ttl).await {
        Ok(taken) => taken <= ON_DEMAND_ORDERS_PER_PROJECT_PER_WINDOW,
        Err(_) => false,
    }
}

/// Consumes one slot from the installation's 15-minute new-certificate budget
/// (max `INSTALLATION_NEW_CERT_ORDERS_PER_WINDOW = 12`).
pub async fn take_installation_order_slot(state: &CoreDomainState) -> bool {
    let Some(atomic) = state.atomic_cache.as_ref() else {
        return false;
    };
    let idx = window_index(state.now_ms());
    let key = format!("{LETS_ENCRYPT_BUDGET_KEY_PREFIX}window-{idx}");
    let ttl = Duration::from_secs(ON_DEMAND_ORDER_WINDOW_IN_MINUTES * 2 * 60);
    match atomic.increment_with_expiry(&key, ttl).await {
        Ok(taken) => taken <= INSTALLATION_NEW_CERT_ORDERS_PER_WINDOW,
        Err(_) => false,
    }
}

/// Records a failed certificate order in Valkey/cache (`CertificateOrderFailures.record`).
pub async fn record_certificate_order_failure(state: &CoreDomainState, domain: &str, error: &str) {
    let Some(cache) = state.cache.as_ref() else {
        return;
    };
    let name = normalize_dns_name(domain);
    if name.is_empty() {
        return;
    }
    let key = format!("{ORDER_FAILURE_KEY_PREFIX}{name}");
    let now_iso = iso_now_from_ms(state.now_ms());
    let prior: Option<CertificateOrderFailure> = cache
        .get(&key)
        .await
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str(&raw).ok());

    let entry = CertificateOrderFailure {
        error: if error.trim().is_empty() {
            "We could not order an SSL certificate for this domain.".to_string()
        } else {
            error.trim().to_string()
        },
        failed_at: now_iso.clone(),
        first_failed_at: prior
            .as_ref()
            .and_then(|p| {
                p.first_failed_at
                    .clone()
                    .or_else(|| Some(p.failed_at.clone()))
            })
            .or(Some(now_iso)),
        failures: prior.map_or(1, |p| p.failures.saturating_add(1)),
    };
    if let Ok(serialized) = serde_json::to_string(&entry) {
        let _ = cache
            .set(
                &key,
                serialized,
                Duration::from_secs(FAILURE_KEEP_FOR_IN_DAYS * 24 * 3600),
            )
            .await;
    }
}

/// Clears any stored failed certificate order after an order succeeds.
pub async fn clear_certificate_order_failure(state: &CoreDomainState, domain: &str) {
    let Some(cache) = state.cache.as_ref() else {
        return;
    };
    let name = normalize_dns_name(domain);
    if name.is_empty() {
        return;
    }
    let key = format!("{ORDER_FAILURE_KEY_PREFIX}{name}");
    let _ = cache.delete(&key).await;
}

/// Reads recorded failed certificate orders for `domains` (by normalized name).
pub async fn get_certificate_order_failures(
    state: &CoreDomainState,
    domains: &[String],
) -> HashMap<String, CertificateOrderFailure> {
    let mut out = HashMap::new();
    let Some(cache) = state.cache.as_ref() else {
        return out;
    };
    let mut seen = HashSet::new();
    for raw in domains {
        let name = normalize_dns_name(raw);
        if name.is_empty() || !seen.insert(name.clone()) {
            continue;
        }
        let key = format!("{ORDER_FAILURE_KEY_PREFIX}{name}");
        if let Ok(Some(val)) = cache.get(&key).await {
            if let Ok(failure) = serde_json::from_str::<CertificateOrderFailure>(&val) {
                if !failure.error.trim().is_empty() {
                    out.insert(name, failure);
                }
            }
        }
    }
    out
}

// ============================================================================
// High-Level Workflows (`check-dns`, `verify-cname`, `order-ssl`, `certificates`)
// ============================================================================

/// Builds a `DnsRecordCheck` from a `DnsChecker::check_dns` value (accepting
/// both Node's `DnsRecordCheck` JSON produced by `LiveDnsChecker` and the
/// compact `{ domain, expectedCname, found, records }` shape from
/// `InMemoryDnsChecker`).
pub fn dns_check_from_provider_value(
    value: &Value,
    full_domain: &str,
    expected_cname: &str,
    now_ms: i64,
) -> DnsRecordCheck {
    if let Ok(mut parsed) = serde_json::from_value::<DnsRecordCheck>(value.clone()) {
        if parsed.checked_at.is_none() {
            parsed.checked_at = Some(iso_now_from_ms(now_ms));
        }
        return parsed;
    }
    let found = value.get("found").and_then(Value::as_bool).unwrap_or(false);
    let found_values: Vec<String> = value
        .get("records")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(normalize_dns_name)
                .collect()
        })
        .unwrap_or_default();
    let outcome = if found {
        DnsRecordCheckOutcome::Found
    } else if !found_values.is_empty() {
        DnsRecordCheckOutcome::WrongValue
    } else {
        DnsRecordCheckOutcome::NotFound
    };
    DnsRecordCheck {
        record_type: DnsRecordType::CNAME,
        name: normalize_dns_name(full_domain),
        expected_value: normalize_dns_name(expected_cname),
        found_values,
        outcome,
        addresses: None,
        reached_oneuptime: None,
        http_status: None,
        lookup_error: None,
        checked_at: Some(iso_now_from_ms(now_ms)),
    }
}

/// Builds a `DnsRecordCheck` from a `DomainVerifier` outcome.
pub fn dns_check_from_outcome(
    record_type: DnsRecordType,
    name: &str,
    expected_value: &str,
    outcome: &DnsVerificationOutcome,
    now_ms: i64,
) -> DnsRecordCheck {
    let check_outcome = if outcome.verified {
        DnsRecordCheckOutcome::Found
    } else if !outcome.observed_records.is_empty() {
        DnsRecordCheckOutcome::WrongValue
    } else {
        DnsRecordCheckOutcome::NotFound
    };
    DnsRecordCheck {
        record_type,
        name: normalize_dns_name(name),
        expected_value: match record_type {
            DnsRecordType::CNAME => normalize_dns_name(expected_value),
            DnsRecordType::TXT => expected_value.trim().to_string(),
        },
        found_values: outcome.observed_records.clone(),
        outcome: check_outcome,
        addresses: None,
        reached_oneuptime: None,
        http_status: None,
        lookup_error: None,
        checked_at: Some(iso_now_from_ms(now_ms)),
    }
}

/// Runs Node's `CustomDomainOrders.orderOnceCnameIsVerified` after a domain's
/// CNAME record is verified (called by both `check-dns` and `verify-cname`).
///
/// Never returns an HTTP error for certificate-order or throttling failures:
/// reports `{ certificateStatus: "Issued" | "Issuing" | "Uploaded" | "Failed", certificateError? }`.
pub async fn order_cert_once_cname_is_verified(
    state: &CoreDomainState,
    domain: &mut CustomDomainRecord,
) -> Result<CustomDomainVerificationResult, DomainError> {
    if domain.is_custom_certificate {
        return Ok(CustomDomainVerificationResult {
            certificate_status: CustomDomainCertificateStatus::Uploaded,
            certificate_error: None,
        });
    }

    let normalized = normalize_dns_name(&domain.full_domain);
    let now_dt = Utc
        .timestamp_millis_opt(state.now_ms())
        .single()
        .unwrap_or_else(Utc::now);

    if let Ok(expiries) = state
        .store
        .get_acme_certificate_expiries(std::slice::from_ref(&normalized))
        .await
    {
        if let Some(expires_at) = expiries.get(&normalized) {
            if *expires_at > now_dt {
                if !domain.is_ssl_provisioned {
                    domain.is_ssl_provisioned = true;
                    domain.certificate_status = "Active".to_string();
                    let _ = state.store.upsert_custom_domain(domain.clone()).await;
                }
                return Ok(CustomDomainVerificationResult {
                    certificate_status: CustomDomainCertificateStatus::Issued,
                    certificate_error: None,
                });
            }
        }
    }

    let claim = claim_on_demand_order(state, &normalized).await;
    if !claim.may_order {
        return Ok(match claim.last_error {
            Some(err) => CustomDomainVerificationResult {
                certificate_status: CustomDomainCertificateStatus::Failed,
                certificate_error: Some(err),
            },
            None => CustomDomainVerificationResult {
                certificate_status: CustomDomainCertificateStatus::Issuing,
                certificate_error: None,
            },
        });
    }

    if !take_project_on_demand_slot(state, &domain.project_id).await
        || !take_installation_order_slot(state).await
    {
        release_on_demand_order(state, &normalized).await;
        return Ok(CustomDomainVerificationResult {
            certificate_status: CustomDomainCertificateStatus::Issuing,
            certificate_error: None,
        });
    }

    match state
        .ssl_orderer
        .order_certificate(&domain.id, &domain.full_domain, true)
        .await
    {
        Ok(ordered) => {
            clear_certificate_order_failure(state, &normalized).await;
            domain.is_ssl_provisioned = true;
            domain.certificate_status = "Active".to_string();
            let _ = state.store.upsert_custom_domain(domain.clone()).await;
            let already_issued = ordered
                .get("status")
                .and_then(Value::as_str)
                .is_some_and(|s| s.eq_ignore_ascii_case("issued"));
            Ok(CustomDomainVerificationResult {
                certificate_status: if already_issued {
                    CustomDomainCertificateStatus::Issued
                } else {
                    CustomDomainCertificateStatus::Issuing
                },
                certificate_error: None,
            })
        }
        Err(err) => {
            let msg = err.to_string();
            record_on_demand_order_failure(state, &normalized, &msg).await;
            record_certificate_order_failure(state, &normalized, &msg).await;
            Ok(CustomDomainVerificationResult {
                certificate_status: CustomDomainCertificateStatus::Failed,
                certificate_error: Some(msg),
            })
        }
    }
}

/// Runs Node's `CertificateOrder.orderOnDemand` for `GET /{kind}-domain/order-ssl/:id`.
/// Enforces per-domain 15m window + per-project (5/15m) + installation (12/15m)
/// budgets with HTTP 429 (`TooManyRequests`).
pub async fn order_ssl_on_demand(
    state: &CoreDomainState,
    domain: &mut CustomDomainRecord,
) -> Result<Value, DomainError> {
    if domain.is_custom_certificate {
        return Err(DomainError::BadData(
            "This domain uses a custom uploaded certificate.".to_string(),
        ));
    }
    if !domain.is_cname_verified {
        return Err(DomainError::BadData(
            "Verify the domain's CNAME record before ordering an SSL certificate.".to_string(),
        ));
    }

    let normalized = normalize_dns_name(&domain.full_domain);
    let claim = claim_on_demand_order(state, &normalized).await;
    if !claim.may_order {
        let msg = match claim.last_error {
            Some(err) => format!(
                "A certificate was ordered for this domain less than {ON_DEMAND_ORDER_WINDOW_IN_MINUTES} minutes ago, and the order failed: {err} Please try again later."
            ),
            None => format!(
                "A certificate was ordered for this domain less than {ON_DEMAND_ORDER_WINDOW_IN_MINUTES} minutes ago. Please try again later."
            ),
        };
        return Err(DomainError::TooManyRequests(msg));
    }

    if !take_project_on_demand_slot(state, &domain.project_id).await
        || !take_installation_order_slot(state).await
    {
        release_on_demand_order(state, &normalized).await;
        return Err(DomainError::TooManyRequests(
            ORDER_BUDGET_LIMIT_REACHED_MESSAGE.to_string(),
        ));
    }

    match state
        .ssl_orderer
        .order_certificate(&domain.id, &domain.full_domain, true)
        .await
    {
        Ok(cert) => {
            clear_certificate_order_failure(state, &normalized).await;
            domain.is_ssl_provisioned = true;
            domain.certificate_status = "Active".to_string();
            state.store.upsert_custom_domain(domain.clone()).await?;
            Ok(cert)
        }
        Err(err) => {
            let msg = err.to_string();
            record_on_demand_order_failure(state, &normalized, &msg).await;
            record_certificate_order_failure(state, &normalized, &msg).await;
            Err(err)
        }
    }
}

/// Builds Node's `CustomDomainCertificates.toJSON` payload (`{ domains: [...] }`)
/// combining `AcmeCertificate.expiresAt` and Valkey `CertificateOrderFailures`.
pub async fn build_certificates_response(
    state: &CoreDomainState,
    domains: &[CustomDomainRecord],
) -> Result<Value, DomainError> {
    let names: Vec<String> = domains
        .iter()
        .map(|d| normalize_dns_name(&d.full_domain))
        .filter(|n| !n.is_empty())
        .collect();

    let expiries = state.store.get_acme_certificate_expiries(&names).await?;
    let failures = get_certificate_order_failures(state, &names).await;

    let rows: Vec<CustomDomainCertificateRow> = domains
        .iter()
        .filter(|d| !d.id.trim().is_empty() && !d.full_domain.trim().is_empty())
        .map(|d| {
            let norm = normalize_dns_name(&d.full_domain);
            let expires_at = expiries
                .get(&norm)
                .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
            let failure = failures.get(&norm);
            CustomDomainCertificateRow {
                domain_id: d.id.clone(),
                expires_at,
                last_order_error: failure.map(|f| f.error.clone()),
                last_order_failed_at: failure.map(|f| f.failed_at.clone()),
            }
        })
        .collect();

    Ok(json!({ "domains": rows }))
}

// ============================================================================
// PostgreSQL Helpers (Caller-Scoped RBAC + AcmeCertificate Batch Query)
// ============================================================================

const fn custom_domain_table_name(kind: CustomDomainKind) -> &'static str {
    match kind {
        CustomDomainKind::StatusPage => "StatusPageDomain",
        CustomDomainKind::Dashboard => "DashboardDomain",
        CustomDomainKind::Form => "FormDomain",
    }
}

fn map_db_error(err: DbError) -> DomainError {
    match err {
        DbError::NotAuthenticated(m) => DomainError::NotAuthenticated(m),
        DbError::NotAuthorized(m) | DbError::Forbidden(m) => DomainError::NotAuthorized(m),
        DbError::PaymentRequired(m) => DomainError::PaymentRequired(m),
        DbError::NotFound(m) | DbError::TenantNotFound(m) => DomainError::NotFound(m),
        DbError::TooManyRequests(m) => DomainError::TooManyRequests(m),
        DbError::ReauthenticationRequired { message, purpose } => DomainError::Refused {
            message,
            details: serde_json::Map::from_iter([
                (
                    crate::REFUSAL_CODE_FIELD.to_string(),
                    Value::from("reauthentication_required"),
                ),
                ("reauthenticationPurpose".to_string(), Value::from(purpose)),
            ]),
        },
        DbError::BadData(m)
        | DbError::SsoRequired(m)
        | DbError::Conflict(m)
        | DbError::NameTaken { message: m, .. }
        | DbError::ValueTaken { message: m, .. } => DomainError::BadData(m),
        DbError::Database(m) | DbError::ServiceUnavailable(m) | DbError::QueryTimeout(m) => {
            DomainError::Internal(m)
        }
    }
}

fn extract_uuid_value(val: Option<&Value>) -> Option<String> {
    let raw = match val? {
        Value::String(s) => s.as_str(),
        Value::Object(obj) => obj.get("value").and_then(Value::as_str)?,
        _ => return None,
    };
    Uuid::parse_str(raw.trim()).ok().map(|u| u.to_string())
}

/// Lists custom domains for `parent_id` through `PgService::find_by` under the
/// caller's `InteractionProps`, enforcing table, parent, label, owned, and
/// team-block RBAC (Node's `CustomDomainRoutes` `/certificates/:parentId`, #14163).
pub async fn list_custom_domains_for_parent_pg(
    pool: &PgPool,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
    billing_enabled: bool,
    kind: CustomDomainKind,
    parent_id: &str,
    props: &InteractionProps,
) -> Result<Vec<CustomDomainRecord>, DomainError> {
    let table_name = custom_domain_table_name(kind);
    let Some(table) = find_table(table_name) else {
        return Ok(Vec::new());
    };
    let Ok(parent_uuid) = Uuid::parse_str(parent_id.trim()) else {
        return Ok(Vec::new());
    };
    let parent_norm = parent_uuid.to_string();
    let enriched = if let Some(tid) = props.tenant_id.as_deref() {
        enrich_props_for_project(pool, props, tid).await?
    } else {
        props.clone()
    };

    let service = build_pg_service(
        pool,
        encryption_secret,
        previous_encryption_secret,
        billing_enabled,
    );

    let mut query = Map::new();
    query.insert(
        kind.parent_column().to_string(),
        Value::String(parent_norm.clone()),
    );

    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("fullDomain".to_string(), Value::Bool(true));

    let found = service
        .find_by(table, query, Some(&select), None, 0, 1000, &enriched, false)
        .await
        .map_err(map_db_error)?;

    let authorized_ids: Vec<Uuid> = found
        .rows
        .iter()
        .filter_map(|row| extract_uuid_value(row.get("_id")))
        .filter_map(|id| Uuid::parse_str(&id).ok())
        .collect();
    if authorized_ids.is_empty() {
        return Ok(Vec::new());
    }

    // Hydrate the already-authorized domain rows so parent-label-scoped callers
    // (where `StatusPageDomain`/`DashboardDomain`/`FormDomain` inherits labels
    // from its parent rather than carrying its own `labels` column) still get
    // their `fullDomain` for `AcmeCertificate` & `CertificateOrderFailures` lookup.
    let parent_col = kind.parent_column();
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "projectId", "{parent_col}" AS "parentId", "fullDomain",
           "cnameVerificationToken", "isCnameVerified", "isSslProvisioned",
           "isCustomCertificate"
           FROM "{table_name}"
           WHERE "_id" = ANY($1) AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id""#
    )))
    .bind(&authorized_ids)
    .fetch_all(pool)
    .await
    .map_err(|err| DomainError::Internal(format!("loading authorized {table_name} rows: {err}")))?;

    let mut domains = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row
            .try_get("_id")
            .map_err(|err| DomainError::Internal(format!("reading {table_name}._id: {err}")))?;
        let project_id: Option<Uuid> = row.try_get("projectId").map_err(|err| {
            DomainError::Internal(format!("reading {table_name}.projectId: {err}"))
        })?;
        let full_domain: Option<String> = row.try_get("fullDomain").map_err(|err| {
            DomainError::Internal(format!("reading {table_name}.fullDomain: {err}"))
        })?;
        domains.push(CustomDomainRecord {
            id: id.to_string(),
            kind,
            project_id: project_id.map(|u| u.to_string()).unwrap_or_default(),
            parent_id: parent_norm.clone(),
            full_domain: full_domain.unwrap_or_default(),
            cname_verification_token: row
                .try_get::<Option<String>, _>("cnameVerificationToken")
                .unwrap_or(None)
                .unwrap_or_default(),
            is_cname_verified: row
                .try_get::<Option<bool>, _>("isCnameVerified")
                .unwrap_or(None)
                .unwrap_or(false),
            is_ssl_provisioned: row
                .try_get::<Option<bool>, _>("isSslProvisioned")
                .unwrap_or(None)
                .unwrap_or(false),
            is_custom_certificate: row
                .try_get::<Option<bool>, _>("isCustomCertificate")
                .unwrap_or(None)
                .unwrap_or(false),
            label_ids: Vec::new(),
            certificate_status: String::new(),
        });
    }
    Ok(domains)
}

/// Batch-loads `AcmeCertificate.expiresAt` keyed by normalized lowercase domain name.
pub async fn get_acme_certificate_expiries_pg(
    pool: &PgPool,
    domains: &[String],
) -> Result<HashMap<String, DateTime<Utc>>, DomainError> {
    let names: Vec<String> = domains
        .iter()
        .map(|d| normalize_dns_name(d))
        .filter(|d| !d.is_empty())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if names.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query(
        r#"SELECT LOWER("domain") AS "domain", "expiresAt"
           FROM "AcmeCertificate"
           WHERE LOWER("domain") = ANY($1)
             AND "deletedAt" IS NULL
             AND "expiresAt" IS NOT NULL"#,
    )
    .bind(&names)
    .fetch_all(pool)
    .await
    .map_err(|err| DomainError::Internal(format!("querying AcmeCertificate: {err}")))?;

    let mut map = HashMap::new();
    for row in rows {
        let domain: String = row.try_get("domain").map_err(|err| {
            DomainError::Internal(format!("reading AcmeCertificate.domain: {err}"))
        })?;
        let expires_at: DateTime<Utc> = row.try_get("expiresAt").map_err(|err| {
            DomainError::Internal(format!("reading AcmeCertificate.expiresAt: {err}"))
        })?;
        map.insert(normalize_dns_name(&domain), expires_at);
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let check = resolver
            .check_cname(
                "status.example.io.",
                "statuspage.oneuptime.com.",
                1_767_225_600_000,
            )
            .await;
        assert!(check.is_found());
        assert_eq!(check.outcome, DnsRecordCheckOutcome::Found);
        assert_eq!(
            check.found_values,
            vec!["alias.example.io", "statuspage.oneuptime.com"]
        );

        // 2. Wrong CNAME value.
        let wrong = resolver
            .check_cname(
                "wrong.example.io",
                "statuspage.oneuptime.com",
                1_767_225_600_000,
            )
            .await;
        assert!(!wrong.is_found());
        assert_eq!(wrong.outcome, DnsRecordCheckOutcome::WrongValue);
        assert_eq!(wrong.found_values, vec!["other.cdn.net"]);

        // 3. No CNAME, falls back to A record addresses.
        let apex = resolver
            .check_cname(
                "apex.example.io",
                "statuspage.oneuptime.com",
                1_767_225_600_000,
            )
            .await;
        assert_eq!(apex.outcome, DnsRecordCheckOutcome::NotFound);
        assert_eq!(apex.addresses, Some(vec!["203.0.113.10".to_string()]));

        // 4. NXDOMAIN -> NameNotFound.
        let missing = resolver
            .check_cname(
                "missing.example.io",
                "statuspage.oneuptime.com",
                1_767_225_600_000,
            )
            .await;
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
}
