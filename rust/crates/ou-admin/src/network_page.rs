//! Admin > Health > Network & domains (#12982, #14868): the Node release's
//! `NetworkPageUtil.build`, the findings each part shows, the readers of the
//! custom domains, and the Network check's findings
//! (`InstallationHealthUtil.networkFindings`).
//!
//! Whether the network around OneUptime is right, on one page of every
//! edition, in four parts:
//!
//! - Your address: `HTTP_PROTOCOL://HOST` opened from the server the way
//!   visitors open it (the address check), and the certificate people get
//!   there.
//! - Visitor addresses: how many proxies OneUptime trusts
//!   (`TRUSTED_PROXY_HOPS`), and whether several people sign in from one
//!   private address.
//! - Custom domains: every project's, counted by state, with how many of their
//!   certificates fail to renew or expire and why the free ones fail. Counts
//!   only: a domain is its project's, whose Setup health says what is wrong
//!   with it (#13012). Those this server itself keeps from renewing are one
//!   finding of OneUptime Health's ([`crate::custom_domain_renewals`]).
//! - Outbound: each host the server's settings use, reached the way
//!   OneUptime's own requests reach it, directly or through the outbound proxy
//!   (the Network check).
//!
//! The server reads the facts and builds the findings, with the catalogue's
//! words and fixes, so a row says what `npm run doctor`, diagnose.sh and
//! OneUptime Health say of the same failure. The page reads them back
//! (`NetworkPageUtil.parse`) and lays them out in rows.

use std::collections::{BTreeMap, HashSet};

use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use ou_config::setup::InstallKind;
use serde::Serialize;
use sqlx::PgPool;

use crate::address_check::AddressCheckResult;
use crate::address_check_findings::address_check_findings;
use crate::certificate_order_failures::CertificateOrderFailureCause;
use crate::certificates::is_internal_record_domain;
use crate::health_catalogue::{catalogue, finding, install_kind_name, HealthFinding};
use crate::network_check::{
    is_failure, NetworkCheckHostResult, NetworkCheckOutcome, NetworkCheckResult,
};
use crate::shared_visitor_addresses::{shared_visitor_address_findings, SharedVisitorAddress};
use crate::status_health::InstallationHealthLevel;
use crate::tls_certificates::{
    certificate_lead_time_ms, read_certificate_order_failure, served_certificate_findings,
    tls_certificate_findings, ServedCertificateFact, TlsCertificateIssue, TlsCertificateSettings,
    TLS_EXPIRY_WARNING_DAYS,
};

/// The catalogue's findings of the Network check.
pub const NETWORK_DNS_FAILED: &str = "network-dns-failed";
pub const NETWORK_UNREACHABLE: &str = "network-unreachable";
pub const NETWORK_TLS_FAILED: &str = "network-tls-failed";
pub const NETWORK_PROXY_FAILED: &str = "network-proxy-failed";

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// A private address several people signed in from, as the page shows it
/// (`InstallationHealthSharedVisitorAddress`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VisitorAddress {
    pub address: String,
    pub people: u64,
}

/// What the server reads of the visitors' addresses (`NetworkPageVisitors`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkPageVisitors {
    /// `TRUSTED_PROXY_HOPS`, as the server reads it.
    pub trusted_proxy_hops: u32,
    /// How many days of sign-ins the shared addresses are read from.
    pub window_days: i64,
    /// Private addresses several people signed in from; `None` when they
    /// could not be read.
    pub shared_addresses: Option<Vec<VisitorAddress>>,
}

/// Every project's custom domains, counted (`NetworkPageCustomDomainCounts`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct NetworkPageCustomDomainCounts {
    pub total: u64,
    /// Whose CNAME record was found pointing here.
    pub verified: u64,
    /// Served with a free certificate OneUptime got.
    pub issued: u64,
    /// Served with a certificate their owner uploaded.
    pub uploaded: u64,
}

/// Why the free certificates' last orders failed: how many domains for each
/// cause (`NetworkPageFailureReason`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NetworkPageFailureReason {
    pub cause: String,
    pub domains: u64,
}

/// Every project's custom domains' certificates, counted
/// (`NetworkPageCustomDomainCertificates`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkPageCustomDomainCertificates {
    /// Free certificates whose renewal keeps failing.
    pub failing: u64,
    /// Free certificates expired, or about to.
    pub expiring: u64,
    /// Uploaded certificates that expire soon, or have.
    pub uploaded_expiring: u64,
    /// Most domains first.
    pub reasons: Vec<NetworkPageFailureReason>,
}

/// The custom domains, counted: by state, and their certificates
/// (`NetworkPageCustomDomains`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NetworkPageCustomDomains {
    #[serde(flatten)]
    pub counts: NetworkPageCustomDomainCounts,
    #[serde(flatten)]
    pub certificates: NetworkPageCustomDomainCertificates,
}

/// A free certificate the renewals found something wrong with: expired or
/// about to, or failing to renew (`NetworkPageCertificateFact`). The page
/// counts it; it never names it.
#[derive(Debug, Clone, PartialEq)]
pub struct NetworkPageCertificateFact {
    pub domain: String,
    /// HOST's own certificate, which Your address shows: never counted here.
    pub is_primary_host: bool,
    /// "expired", "expiring_soon" or "healthy".
    pub status: String,
    pub recent_order_failures: f64,
    pub last_order_cause: Option<String>,
}

/// What the server reads for the page; each `None` when it could not be read
/// (`NetworkPageFacts`).
#[derive(Debug, Clone, Default)]
pub struct NetworkPageFacts {
    pub install_kind: Option<InstallKind>,
    /// `HTTP_PROTOCOL://HOST`, as the server is set up: the address people open.
    pub public_address: Option<String>,
    /// The address check this request ran, else the last one, while it is fresh.
    pub address: Option<AddressCheckResult>,
    pub served_certificate: Option<ServedCertificateFact>,
    pub visitors: Option<NetworkPageVisitors>,
    pub custom_domain_counts: Option<NetworkPageCustomDomainCounts>,
    /// Every custom domain's certificates, counted from all the certificates
    /// OneUptime keeps, never from HOST's alone.
    pub custom_domain_certificates: Option<NetworkPageCustomDomainCertificates>,
    /// HOST's own certificate, as OneUptime Health reads it: Your address's.
    pub tls_certificate_issues: Option<Vec<TlsCertificateIssue>>,
    /// The last Network check, while it is fresh.
    pub network: Option<NetworkCheckResult>,
}

/// The findings each part of the page shows (`NetworkPageFindings`).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct NetworkPageFindings {
    pub address: Vec<HealthFinding>,
    pub visitors: Vec<HealthFinding>,
    pub outbound: Vec<HealthFinding>,
}

/// `GET /api/admin/health/network`'s `page` (`NetworkPageAnswer`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkPageAnswer {
    pub read_at: String,
    pub install_kind: Option<String>,
    pub public_address: Option<String>,
    pub address: Option<AddressCheckResult>,
    pub served_certificate: Option<ServedCertificateFact>,
    pub visitors: Option<NetworkPageVisitors>,
    pub custom_domains: Option<NetworkPageCustomDomains>,
    pub network: Option<NetworkCheckResult>,
    pub findings: NetworkPageFindings,
}

/// What the last Network check found (`networkFindings`): the names that do
/// not resolve, in one finding with the resolvers asked, then each host that
/// could not be connected to, whose certificate is not trusted, or that the
/// proxy did not open the way to - titled by the feature it is for.
pub fn network_findings(
    result: Option<&NetworkCheckResult>,
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let Some(result) = result else {
        return Vec::new();
    };
    let catalogue = catalogue();
    let mut findings = Vec::new();
    let mut unresolved: Vec<&str> = Vec::new();
    for host in result
        .hosts
        .iter()
        .filter(|host| host.outcome == NetworkCheckOutcome::DnsFailed)
    {
        if !unresolved.contains(&host.target.host.as_str()) {
            unresolved.push(&host.target.host);
        }
    }
    if !unresolved.is_empty() {
        let mut builder = finding(
            NETWORK_DNS_FAILED,
            InstallationHealthLevel::Warn,
            install_kind,
        );
        if result.resolvers.is_empty() {
            builder = builder
                .words(catalogue.word("network.dnsWithoutResolvers"))
                .fix(catalogue.word("network.dnsWithoutResolversFix"));
        }
        findings.push(
            builder
                .value("hosts", unresolved.join(", "))
                .value("resolvers", result.resolvers.join(", "))
                .guide_path(catalogue.guide("network"))
                .build(),
        );
    }
    for host in &result.hosts {
        if !is_failure(host.outcome) || host.outcome == NetworkCheckOutcome::DnsFailed {
            continue;
        }
        let id = match host.outcome {
            NetworkCheckOutcome::TlsFailed => NETWORK_TLS_FAILED,
            NetworkCheckOutcome::ProxyFailed => NETWORK_PROXY_FAILED,
            _ => NETWORK_UNREACHABLE,
        };
        findings.push(host_finding(id, host, install_kind));
    }
    findings
}

/// One host's finding: its words by what happened, titled by its feature.
fn host_finding(
    id: &str,
    host: &NetworkCheckHostResult,
    install_kind: InstallKind,
) -> HealthFinding {
    let catalogue = catalogue();
    let entry = catalogue.finding(id).cloned().unwrap_or_default();
    let mut words = entry.words.clone();
    // In the words of this install where it has its own.
    let mut fix = catalogue.fix_of(id, install_kind);
    if id == NETWORK_UNREACHABLE {
        let case = match host.outcome {
            NetworkCheckOutcome::Refused => Some("network.refused"),
            NetworkCheckOutcome::TimedOut => Some("network.timedOut"),
            NetworkCheckOutcome::NoRoute => Some("network.noRoute"),
            _ => None,
        };
        if let Some(case) = case {
            words = catalogue.word(case).to_string();
        }
        if !host.target.uses_proxy {
            fix = catalogue.word("network.directFix").to_string();
        }
    } else if id == NETWORK_TLS_FAILED && host.issuer.is_none() {
        words = catalogue.word("network.tlsHandshake").to_string();
        fix = catalogue.word("network.tlsHandshakeFix").to_string();
    }
    let service = host.target.service.as_str();
    let mut builder = finding(
        &format!("{id}-{service}-{}-{}", host.target.host, host.target.port),
        InstallationHealthLevel::Warn,
        install_kind,
    )
    .title(catalogue.word(&format!("networkServices.{service}")))
    .words(&words)
    .fix(&fix)
    .value("host", host.target.host.clone())
    .value("port", host.target.port.to_string())
    .guide_path(catalogue.guide("network"));
    if words.contains("{{error}}") {
        builder = builder.value(
            "error",
            host.error.clone().unwrap_or_else(|| "-".to_string()),
        );
    }
    if words.contains("{{issuer}}") {
        builder = builder.value(
            "issuer",
            host.issuer.clone().unwrap_or_else(|| "-".to_string()),
        );
    }
    builder.build()
}

/// Each part's findings, as OneUptime Health builds them from the same facts
/// (`getFindings`): what the address check found and HOST's certificate in
/// Your address. The custom domains are counted, never a finding: each is its
/// project's (#13012).
pub fn findings(facts: &NetworkPageFacts) -> NetworkPageFindings {
    let install_kind = facts.install_kind.unwrap_or(InstallKind::Unknown);
    let issues = facts.tls_certificate_issues.as_deref().unwrap_or_default();
    let mut address = address_check_findings(facts.address.as_ref(), install_kind);
    address.extend(tls_certificate_findings(issues, install_kind));
    address.extend(served_certificate_findings(
        facts.served_certificate.as_ref(),
        issues,
        install_kind,
    ));
    let shared: Option<Vec<SharedVisitorAddress>> = facts.visitors.as_ref().and_then(|visitors| {
        visitors.shared_addresses.as_ref().map(|addresses| {
            addresses
                .iter()
                .map(|entry| SharedVisitorAddress {
                    address: entry.address.clone(),
                    people: entry.people,
                    last_seen_at: None,
                })
                .collect()
        })
    });
    NetworkPageFindings {
        address,
        visitors: shared
            .as_deref()
            .map(|addresses| shared_visitor_address_findings(addresses, install_kind))
            .unwrap_or_default(),
        outbound: network_findings(facts.network.as_ref(), install_kind),
    }
}

/// The custom domains, counted: `None` when either half could not be read, so
/// the card says so rather than show none failing (`getCustomDomains`).
pub fn custom_domains(facts: &NetworkPageFacts) -> Option<NetworkPageCustomDomains> {
    Some(NetworkPageCustomDomains {
        counts: facts.custom_domain_counts?,
        certificates: facts.custom_domain_certificates.clone()?,
    })
}

/// The page, from what the server read (`build`).
pub fn build(facts: NetworkPageFacts, read_at: DateTime<Utc>) -> NetworkPageAnswer {
    let findings = findings(&facts);
    let custom_domains = custom_domains(&facts);
    NetworkPageAnswer {
        read_at: crate::health_history::iso(read_at),
        install_kind: facts
            .install_kind
            .map(|kind| install_kind_name(kind).to_string()),
        public_address: facts.public_address,
        address: facts.address,
        served_certificate: facts.served_certificate,
        visitors: facts.visitors,
        custom_domains,
        network: facts.network,
        findings,
    }
}

/// `HTTP_PROTOCOL://HOST`: the address people open (`AddressCheck.targetOf`),
/// or `None` for a HOST that is no host name: empty, or holding a space, "/",
/// "?", "#" or "@", or a port that is none.
pub fn public_address_of(host: &str, is_https: bool) -> Option<String> {
    let host = host.trim().to_lowercase();
    if host
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@'))
    {
        return None;
    }
    // The name without its port: an IPv6 address keeps its brackets.
    let (bare, port) = match host.rsplit_once(':') {
        Some((name, port))
            if !port.is_empty()
                && port.len() <= 5
                && port.bytes().all(|b| b.is_ascii_digit())
                && (!name.contains(':') || name.ends_with(']')) =>
        {
            (name, Some(port))
        }
        _ => (host.as_str(), None),
    };
    let hostname = bare
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(bare)
        .trim();
    if hostname.is_empty() {
        return None;
    }
    if let Some(port) = port {
        if !(1..=65535).contains(&port.parse::<u32>().ok()?) {
            return None;
        }
    }
    Some(format!(
        "{}://{host}",
        if is_https { "https" } else { "http" }
    ))
}

/// Every custom domain's certificates, counted (`countCustomDomainCertificates`):
/// the free ones the renewals found something wrong with, each once, and why
/// their last orders failed, most domains first; and the uploaded ones that
/// expire soon, or have. HOST's own certificate is Your address's, and is
/// never counted here.
pub fn count_custom_domain_certificates(
    certificates: &[NetworkPageCertificateFact],
    uploaded_expiring: u64,
) -> NetworkPageCustomDomainCertificates {
    // A certificate listed twice, expired and failing to renew, is one domain.
    let mut seen: HashSet<String> = HashSet::new();
    let mut kept: Vec<&NetworkPageCertificateFact> = Vec::new();
    for certificate in certificates {
        let domain = certificate.domain.trim().to_lowercase();
        if !domain.is_empty() && !certificate.is_primary_host && seen.insert(domain) {
            kept.push(certificate);
        }
    }
    let mut by_cause: Vec<(String, u64)> = Vec::new();
    for certificate in &kept {
        let cause = certificate
            .last_order_cause
            .as_deref()
            .and_then(CertificateOrderFailureCause::read);
        if let (Some(cause), true) = (cause, certificate.recent_order_failures > 0.0) {
            match by_cause
                .iter_mut()
                .find(|(known, _)| known == cause.as_str())
            {
                Some((_, domains)) => *domains += 1,
                None => by_cause.push((cause.as_str().to_string(), 1)),
            }
        }
    }
    // Most domains first; a stable sort keeps the order they were met in for a tie.
    by_cause.sort_by_key(|(_, domains)| std::cmp::Reverse(*domains));
    NetworkPageCustomDomainCertificates {
        failing: kept
            .iter()
            .filter(|certificate| certificate.recent_order_failures > 0.0)
            .count() as u64,
        expiring: kept
            .iter()
            .filter(|certificate| {
                matches!(certificate.status.as_str(), "expired" | "expiring_soon")
            })
            .count() as u64,
        uploaded_expiring,
        reasons: by_cause
            .into_iter()
            .map(|(cause, domains)| NetworkPageFailureReason { cause, domains })
            .collect(),
    }
}

/// A row of `AcmeCertificate` as the certificates are counted: its domain, when
/// it expires and when it was issued.
type AcmeCertificateRow = (Option<String>, Option<DateTime<Utc>>, Option<DateTime<Utc>>);

/// The kinds of page a custom domain serves, by their tables.
const DOMAIN_TABLES: [&str; 3] = ["StatusPageDomain", "DashboardDomain", "FormDomain"];

/// Every project's custom domains, counted (`CustomDomainCounts.read`): all of
/// them, those whose CNAME record was found pointing here, those served with
/// a free certificate OneUptime got, and those served with one their owner
/// uploaded.
pub async fn read_custom_domain_counts(
    pool: &PgPool,
) -> Result<NetworkPageCustomDomainCounts, sqlx::Error> {
    let mut counts = NetworkPageCustomDomainCounts::default();
    for table in DOMAIN_TABLES {
        let (total, verified, issued, uploaded): (i64, i64, i64, i64) =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"SELECT COUNT(*),
                          COUNT(*) FILTER (WHERE "isCnameVerified" = TRUE),
                          COUNT(*) FILTER (WHERE "isSslProvisioned" = TRUE AND "isCustomCertificate" = FALSE),
                          COUNT(*) FILTER (WHERE "isCustomCertificate" = TRUE)
                   FROM "{table}"
                   WHERE "deletedAt" IS NULL"#
            )))
            .fetch_one(pool)
            .await?;
        let count = |value: i64| u64::try_from(value).unwrap_or(0);
        counts.total += count(total);
        counts.verified += count(verified);
        counts.issued += count(issued);
        counts.uploaded += count(uploaded);
    }
    Ok(counts)
}

/// Every project's custom domains' certificates, counted
/// (`readCustomDomainCertificateCounts`): read from every certificate OneUptime
/// got (`getTlsCertificateExpirySummary`), never from HOST's alone, with the
/// uploaded ones that expire within the same days. `cache` holds the failed
/// orders; without it, none.
pub async fn read_custom_domain_certificate_counts(
    pool: &PgPool,
    cache: Option<&dyn CacheBackend>,
    settings: &TlsCertificateSettings,
    now: DateTime<Utc>,
) -> Result<NetworkPageCustomDomainCertificates, sqlx::Error> {
    let rows: Vec<AcmeCertificateRow> = sqlx::query_as(
        r#"SELECT "domain", "expiresAt", "issuedAt"
           FROM "AcmeCertificate"
           WHERE "deletedAt" IS NULL
           ORDER BY "expiresAt" ASC NULLS LAST"#,
    )
    .fetch_all(pool)
    .await?;
    // Each domain once, its certificate that expires latest, with when it was issued.
    let mut latest: BTreeMap<String, (DateTime<Utc>, Option<DateTime<Utc>>)> = BTreeMap::new();
    for (domain, expires_at, issued_at) in rows {
        let domain = domain.unwrap_or_default().trim().to_lowercase();
        let Some(expires_at) = expires_at else {
            continue;
        };
        if domain.is_empty() || is_internal_record_domain(&domain) {
            continue;
        }
        let keeps = latest
            .get(&domain)
            .is_none_or(|(kept, _)| expires_at > *kept);
        if keeps {
            latest.insert(domain, (expires_at, issued_at));
        }
    }
    let primary = settings.host_domain();
    let repeated = catalogue().limits.tls_cert_repeated_failure_fix_count as f64;
    let mut facts: Vec<NetworkPageCertificateFact> = Vec::new();
    for (domain, (expires_at, issued_at)) in latest {
        let failure = match cache {
            Some(cache) => read_certificate_order_failure(cache, &domain).await,
            None => None,
        };
        let ms_left = (expires_at - now).num_milliseconds();
        let warning_ms = certificate_lead_time_ms(
            (TLS_EXPIRY_WARNING_DAYS * DAY_MS) as f64,
            issued_at,
            expires_at,
        );
        let status = if ms_left <= 0 {
            "expired"
        } else if (ms_left as f64) <= warning_ms {
            "expiring_soon"
        } else {
            "healthy"
        };
        let recent_order_failures = failure.as_ref().map_or(0.0, |failure| failure.failures);
        // Listed in the summary: expired, expiring soon, or failing to renew.
        if status == "healthy" && recent_order_failures < repeated {
            continue;
        }
        facts.push(NetworkPageCertificateFact {
            is_primary_host: domain == primary,
            domain,
            status: status.to_string(),
            recent_order_failures,
            last_order_cause: failure.and_then(|failure| failure.cause),
        });
    }
    let before = now + chrono::Duration::milliseconds(TLS_EXPIRY_WARNING_DAYS * DAY_MS);
    let mut uploaded_expiring = 0u64;
    for table in DOMAIN_TABLES {
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*)
               FROM "{table}"
               WHERE "deletedAt" IS NULL
                 AND "isCustomCertificate" = TRUE
                 AND "customCertificateExpiresAt" <= $1
                 AND COALESCE(TRIM("fullDomain"), '') <> ''"#
        )))
        .bind(before)
        .fetch_one(pool)
        .await?;
        uploaded_expiring += u64::try_from(count).unwrap_or(0);
    }
    Ok(count_custom_domain_certificates(&facts, uploaded_expiring))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network_check::{NetworkCheckService, NetworkCheckTarget};
    use serde_json::Value;

    fn host(
        service: NetworkCheckService,
        name: &str,
        outcome: NetworkCheckOutcome,
    ) -> NetworkCheckHostResult {
        NetworkCheckHostResult {
            target: NetworkCheckTarget {
                service,
                host: name.to_string(),
                port: 443,
                is_tls: true,
                uses_proxy: true,
            },
            outcome,
            via: None,
            latency_ms: None,
            addresses: Vec::new(),
            issuer: None,
            error: Some("ECONNREFUSED".to_string()),
        }
    }

    fn result(hosts: Vec<NetworkCheckHostResult>, resolvers: &[&str]) -> NetworkCheckResult {
        NetworkCheckResult {
            checked_at: "2026-12-18T10:00:00.000Z".to_string(),
            resolvers: resolvers.iter().map(|r| r.to_string()).collect(),
            hosts,
        }
    }

    #[test]
    fn names_that_do_not_resolve_are_one_finding_with_the_resolvers_asked() {
        let found = network_findings(
            Some(&result(
                vec![
                    host(
                        NetworkCheckService::Slack,
                        "slack.com",
                        NetworkCheckOutcome::DnsFailed,
                    ),
                    host(
                        NetworkCheckService::Telegram,
                        "api.telegram.org",
                        NetworkCheckOutcome::DnsFailed,
                    ),
                    host(
                        NetworkCheckService::Ai,
                        "api.openai.com",
                        NetworkCheckOutcome::Reachable,
                    ),
                ],
                &["10.0.0.2"],
            )),
            InstallKind::DockerCompose,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "network-dns-failed");
        assert_eq!(found[0].level, InstallationHealthLevel::Warn);
        assert_eq!(found[0].title, "DNS");
        assert_eq!(
            found[0].sentence,
            "The DNS servers this server uses (10.0.0.2) gave no address for slack.com, api.telegram.org, so OneUptime cannot connect there."
        );
        let without = network_findings(
            Some(&result(
                vec![host(
                    NetworkCheckService::Slack,
                    "slack.com",
                    NetworkCheckOutcome::DnsFailed,
                )],
                &[],
            )),
            InstallKind::DockerCompose,
        );
        assert_eq!(
            without[0].sentence,
            "The DNS servers this server uses gave no address for slack.com, so OneUptime cannot connect there."
        );
    }

    #[test]
    fn each_host_that_fails_is_titled_by_its_feature_and_worded_by_what_happened() {
        let mut smtp = host(
            NetworkCheckService::Email,
            "smtp.example.com",
            NetworkCheckOutcome::TimedOut,
        );
        smtp.target.port = 587;
        smtp.target.uses_proxy = false;
        let mut tls = host(
            NetworkCheckService::SmsAndCalls,
            "api.twilio.com",
            NetworkCheckOutcome::TlsFailed,
        );
        tls.issuer = Some("Corp Inspection CA (Corp Ltd)".to_string());
        tls.error = Some("UNABLE_TO_GET_ISSUER_CERT_LOCALLY".to_string());
        let mut proxy = host(
            NetworkCheckService::Slack,
            "slack.com",
            NetworkCheckOutcome::ProxyFailed,
        );
        proxy.error = Some("HTTP/1.1 403 Forbidden".to_string());
        let found = network_findings(
            Some(&result(
                vec![
                    host(
                        NetworkCheckService::Ai,
                        "api.openai.com",
                        NetworkCheckOutcome::Refused,
                    ),
                    smtp,
                    tls,
                    proxy,
                    host(
                        NetworkCheckService::Push,
                        "exp.host",
                        NetworkCheckOutcome::NotChecked,
                    ),
                ],
                &["10.0.0.2"],
            )),
            InstallKind::Kubernetes,
        );
        let ids: Vec<&str> = found.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "network-unreachable-ai-api.openai.com-443",
                "network-unreachable-email-smtp.example.com-587",
                "network-tls-failed-sms-and-calls-api.twilio.com-443",
                "network-proxy-failed-slack-slack.com-443",
            ]
        );
        assert_eq!(found[0].title, "LLM provider");
        assert_eq!(
            found[0].sentence,
            "OneUptime could not connect to api.openai.com on port 443: the connection was refused."
        );
        assert_eq!(found[1].title, "Email");
        assert_eq!(
            found[1].fix_sentence.as_deref(),
            Some("Allow OneUptime's server to connect to smtp.example.com on port 587 in the firewall, the security group or the Kubernetes NetworkPolicy: email over SMTP never goes through an outbound proxy.")
        );
        assert_eq!(found[2].title, "SMS and calls");
        assert!(
            found[2]
                .sentence
                .contains("issued by Corp Inspection CA (Corp Ltd)"),
            "{}",
            found[2].sentence
        );
        // In this install's words.
        assert!(
            found[2]
                .fix_sentence
                .as_deref()
                .unwrap_or_default()
                .contains("ssl.trustedCaBundle"),
            "{:?}",
            found[2].fix_sentence
        );
        assert_eq!(
            found[3].sentence,
            "The outbound proxy did not connect OneUptime to slack.com on port 443 (HTTP/1.1 403 Forbidden)."
        );
        assert!(network_findings(None, InstallKind::Kubernetes).is_empty());
    }

    #[test]
    fn a_tls_failure_with_no_certificate_says_the_handshake_failed() {
        let mut tls = host(
            NetworkCheckService::Updates,
            "oneuptime.com",
            NetworkCheckOutcome::TlsFailed,
        );
        tls.error = Some("ECONNRESET".to_string());
        let found = network_findings(Some(&result(vec![tls], &[])), InstallKind::DockerCompose);
        assert_eq!(
            found[0].sentence,
            "OneUptime reached oneuptime.com on port 443, but the TLS handshake failed (ECONNRESET)."
        );
        assert_eq!(found[0].title, "Update check");
    }

    fn certificate(
        domain: &str,
        status: &str,
        failures: f64,
        cause: Option<&str>,
    ) -> NetworkPageCertificateFact {
        NetworkPageCertificateFact {
            domain: domain.to_string(),
            is_primary_host: false,
            status: status.to_string(),
            recent_order_failures: failures,
            last_order_cause: cause.map(str::to_string),
        }
    }

    #[test]
    fn the_custom_domains_certificates_are_counted_each_once_never_host_s() {
        let mut host_certificate = certificate("status.example.com", "expired", 4.0, Some("dns"));
        host_certificate.is_primary_host = true;
        let counted = count_custom_domain_certificates(
            &[
                certificate("a.example.com", "expired", 0.0, None),
                certificate("A.example.com", "expiring_soon", 3.0, Some("dns")),
                certificate("b.example.com", "healthy", 3.0, Some("caa")),
                certificate("c.example.com", "expiring_soon", 5.0, Some("caa")),
                certificate("d.example.com", "healthy", 3.0, Some("caa")),
                certificate("e.example.com", "healthy", 3.0, Some("unknown-cause")),
                host_certificate,
            ],
            2,
        );
        assert_eq!(counted.failing, 4);
        assert_eq!(counted.expiring, 2);
        assert_eq!(counted.uploaded_expiring, 2);
        assert_eq!(
            counted.reasons,
            vec![NetworkPageFailureReason {
                cause: "caa".to_string(),
                domains: 3
            }]
        );
    }

    #[test]
    fn the_public_address_is_host_with_its_scheme() {
        assert_eq!(
            public_address_of(" OneUptime.example.com ", true).as_deref(),
            Some("https://oneuptime.example.com")
        );
        assert_eq!(
            public_address_of("oneuptime.example.com:8080", false).as_deref(),
            Some("http://oneuptime.example.com:8080")
        );
        assert_eq!(
            public_address_of("[2001:db8::1]:8443", true).as_deref(),
            Some("https://[2001:db8::1]:8443")
        );
        assert_eq!(public_address_of("", true), None);
        assert_eq!(public_address_of("example.com/path", true), None);
        assert_eq!(public_address_of("user@example.com", true), None);
        assert_eq!(public_address_of("example.com:0", true), None);
    }

    #[test]
    fn the_page_is_written_in_the_keys_the_page_reads() -> Result<(), serde_json::Error> {
        let at = DateTime::parse_from_rfc3339("2026-12-18T10:00:00Z")
            .map(|t| t.with_timezone(&Utc))
            .unwrap_or_default();
        let page = build(
            NetworkPageFacts {
                install_kind: Some(InstallKind::DockerCompose),
                public_address: Some("https://oneuptime.example.com".to_string()),
                visitors: Some(NetworkPageVisitors {
                    trusted_proxy_hops: 1,
                    window_days: 30,
                    shared_addresses: Some(Vec::new()),
                }),
                custom_domain_counts: Some(NetworkPageCustomDomainCounts {
                    total: 3,
                    verified: 2,
                    issued: 1,
                    uploaded: 1,
                }),
                custom_domain_certificates: Some(NetworkPageCustomDomainCertificates::default()),
                network: Some(result(
                    vec![host(
                        NetworkCheckService::Ai,
                        "api.openai.com",
                        NetworkCheckOutcome::Refused,
                    )],
                    &["10.0.0.2"],
                )),
                ..NetworkPageFacts::default()
            },
            at,
        );
        let json = serde_json::to_value(&page)?;
        assert_eq!(json["readAt"], "2026-12-18T10:00:00.000Z");
        assert_eq!(json["installKind"], "docker-compose");
        assert_eq!(json["publicAddress"], "https://oneuptime.example.com");
        assert_eq!(json["address"], Value::Null);
        assert_eq!(json["visitors"]["trustedProxyHops"], 1);
        assert_eq!(json["visitors"]["windowDays"], 30);
        assert_eq!(json["customDomains"]["total"], 3);
        assert_eq!(json["customDomains"]["uploadedExpiring"], 0);
        assert_eq!(json["customDomains"]["reasons"], serde_json::json!([]));
        assert_eq!(json["network"]["hosts"][0]["outcome"], "refused");
        assert_eq!(
            json["findings"]["outbound"][0]["id"],
            "network-unreachable-ai-api.openai.com-443"
        );
        assert_eq!(json["findings"]["address"], serde_json::json!([]));
        // Either half of the custom domains unread: the card says they could not be read.
        let unread = build(NetworkPageFacts::default(), at);
        assert_eq!(unread.custom_domains, None);
        Ok(())
    }
}
