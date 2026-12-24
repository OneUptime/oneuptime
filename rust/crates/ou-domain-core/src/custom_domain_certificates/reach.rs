//! Whether a custom domain points at this installation, and serves its certificate (Node's
//! `CustomDomainDnsCheck.checkCname` and `Domain.getForDomainVerification`).
//!
//! A domain counts as pointed here when either a request to its verification address reaches
//! this OneUptime (the address answers only here, only for the domain's token: also how a name
//! whose DNS provider hides the CNAME is verified), or its CNAME chain, followed hop by hop,
//! reaches the installation's target. Nothing here writes: the sweeps record the answer.
//!
//! The requests go to names the domains' owners typed, unattended, every 15 minutes, so each is
//! checked by the egress guard on every call, pinned to the address that was checked, never
//! redirected, and bounded in time and size.

use crate::custom_domains::{
    normalize_dns_name, DnsLookupAnswer, DnsLookupFailure, DnsRecordCheck, DnsRecordCheckOutcome,
    DnsRecordType, LiveDnsResolver, MAX_ADDRESSES_SHOWN, MAX_CNAME_HOPS,
};
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_http_kit::egress::{check_address, ip_literal};
use ou_http_kit::{CertificateCheck, PinnedRequest, RetryConfig, SsrfPolicy, TlsOptions};
use reqwest::header::HeaderMap;
use reqwest::{Method, Url};
use std::fmt;
use std::net::IpAddr;
use std::time::Duration;

/// A domain that is up answers its verification address well inside this: a ceiling on how
/// long one unreachable domain may hold up a run (`DOMAIN_VERIFICATION_TIMEOUT_IN_MS`).
pub const DOMAIN_VERIFICATION_TIMEOUT: Duration = Duration::from_secs(10);
/// The most of an answer a verification request reads (`DOMAIN_VERIFICATION_MAX_RESPONSE_BYTES`):
/// a larger one is not OneUptime's, and fails unread.
pub const DOMAIN_VERIFICATION_MAX_RESPONSE_BYTES: usize = 1024 * 1024;

/// A GET of a domain's verification address (`Domain.getForDomainVerification`).
#[async_trait]
pub trait DomainReach: Send + Sync + fmt::Debug {
    /// The status `url` answered with, or why it gave no answer (or was not asked: the egress
    /// guard refused its address). `target_label` names it to the guard.
    async fn get(&self, url: &str, target_label: &str) -> Result<u16, String>;
}

/// Where a domain's CNAME records and addresses are looked up (Node's `DnsLookup`).
#[async_trait]
pub trait DnsLookup: Send + Sync + fmt::Debug {
    /// The name's CNAME records.
    async fn resolve_cname(&self, name: &str) -> DnsLookupAnswer;
    /// The name's A and AAAA addresses.
    async fn resolve_addresses(&self, name: &str) -> DnsLookupAnswer;
}

#[async_trait]
impl DnsLookup for LiveDnsResolver {
    async fn resolve_cname(&self, name: &str) -> DnsLookupAnswer {
        LiveDnsResolver::resolve_cname(self, name).await
    }

    async fn resolve_addresses(&self, name: &str) -> DnsLookupAnswer {
        LiveDnsResolver::resolve_addresses(self, name).await
    }
}

/// The server's own requests to a domain: through the egress guard, which keeps loopback,
/// link-local and metadata addresses out always, and private networks out where
/// `block_private_addresses` says (OneUptime Cloud, `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`): on
/// a self-hosted install a domain may well resolve inside the corporate network.
#[derive(Debug, Clone, Copy)]
pub struct LiveDomainReach {
    block_private_addresses: bool,
}

impl LiveDomainReach {
    /// The requests, keeping private networks out when `block_private_addresses`.
    pub const fn new(block_private_addresses: bool) -> Self {
        Self {
            block_private_addresses,
        }
    }

    /// The addresses `url`'s host may be reached at, or why it may not be.
    async fn allowed_addresses(&self, url: &Url, label: &str) -> Result<Vec<IpAddr>, String> {
        let raw = url.host_str().unwrap_or_default();
        let bare = raw.trim_start_matches('[').trim_end_matches(']');
        if bare.is_empty() {
            return Err(format!("{label} host is required."));
        }
        let block = self.block_private_addresses;
        if let Some(ip) = ip_literal(bare) {
            return match check_address(ip, block) {
                Some(blocked) => Err(format!(
                    "{label} host {bare} is not allowed: {}.",
                    blocked.reason
                )),
                None => Ok(vec![ip]),
            };
        }
        let port = url.port_or_known_default().unwrap_or(80);
        let found = tokio::net::lookup_host((bare, port))
            .await
            .map_err(|_| format!("{label} host {bare} could not be reached."))?;
        let mut addresses: Vec<IpAddr> = Vec::new();
        for address in found {
            if !addresses.contains(&address.ip()) {
                addresses.push(address.ip());
            }
        }
        if addresses.is_empty() {
            return Err(format!("{label} host {bare} could not be reached."));
        }
        if let Some(blocked) = addresses.iter().find_map(|ip| check_address(*ip, block)) {
            tracing::debug!(
                "EgressGuard: {bare} resolved to a blocked address - {}.",
                blocked.reason
            );
            return Err(format!("{label} host {bare} could not be reached."));
        }
        Ok(addresses)
    }
}

#[async_trait]
impl DomainReach for LiveDomainReach {
    async fn get(&self, url: &str, target_label: &str) -> Result<u16, String> {
        let parsed = Url::parse(url).map_err(|err| format!("{target_label} address: {err}"))?;
        let addresses = self.allowed_addresses(&parsed, target_label).await?;
        let policy = SsrfPolicy {
            allowed_protocols: vec!["http".to_string(), "https".to_string()],
            allow_private_networks: !self.block_private_addresses,
            allowlist: Vec::new(),
            opaque_errors: true,
        };
        let retry = RetryConfig {
            max_attempts: 1,
            request_timeout: DOMAIN_VERIFICATION_TIMEOUT,
            max_response_bytes: DOMAIN_VERIFICATION_MAX_RESPONSE_BYTES,
            ..RetryConfig::default()
        };
        let request = PinnedRequest {
            method: Method::GET,
            url,
            resolved_ips: addresses,
            headers: HeaderMap::new(),
            body: None,
            certificate_check: CertificateCheck::Required,
            tls_options: TlsOptions::default(),
        };
        // The whole request, held to its time: the client's own limit counts each address it
        // dials apart.
        match tokio::time::timeout(DOMAIN_VERIFICATION_TIMEOUT, request.send(&policy, &retry)).await
        {
            Err(_) => Err(format!(
                "timeout of {}ms exceeded",
                DOMAIN_VERIFICATION_TIMEOUT.as_millis()
            )),
            Ok(Err(err)) => Err(err.to_string()),
            Ok(Ok(answer)) => Ok(answer.status.as_u16()),
        }
    }
}

/// Whether an answer of `status` is a success (`HTTPResponse` rather than `HTTPErrorResponse`).
pub fn is_success(status: u16) -> bool {
    (200..300).contains(&status)
}

/// What a CNAME check is asked (`CnameCheckRequest`).
#[derive(Debug, Clone, Copy)]
pub struct CnameCheckRequest<'a> {
    /// The domain.
    pub full_domain: &'a str,
    /// What its CNAME must point at here; empty when unset.
    pub expected_target: &'a str,
    /// Its verification address over http (`getVerificationUrl("http")`).
    pub http_url: &'a str,
    /// Its verification address over https.
    pub https_url: &'a str,
    /// How the requests are named to the egress guard.
    pub target_label: &'a str,
    /// Look the CNAME chain up even when a request reached OneUptime (Check now).
    pub look_up_dns_even_when_reached: bool,
}

/// Whether a request reached this OneUptime, and the status of the first answer that was not
/// its (`ReachAnswer`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReachAnswer {
    /// Whether one did.
    pub reached: bool,
    /// The status of the first answer that was not OneUptime's.
    pub http_status: Option<u16>,
}

/// Whether a request to the domain reaches this OneUptime: its verification address over http,
/// then over https (`reachesOneUptime`).
pub async fn reaches_oneuptime(
    reach: &dyn DomainReach,
    request: &CnameCheckRequest<'_>,
) -> ReachAnswer {
    let mut http_status = None;
    for (protocol, url) in [("http", request.http_url), ("https", request.https_url)] {
        match reach.get(url, request.target_label).await {
            Ok(status) if is_success(status) => {
                return ReachAnswer {
                    reached: true,
                    http_status: None,
                };
            }
            Ok(status) => {
                if http_status.is_none() && status > 0 {
                    http_status = Some(status);
                }
            }
            Err(err) => {
                tracing::debug!(
                    full_domain = %request.full_domain,
                    "The {protocol} verification request to {} got no answer: {err}",
                    request.full_domain
                );
            }
        }
    }
    ReachAnswer {
        reached: false,
        http_status,
    }
}

/// The name's CNAME chain, hop by hop, until it reaches the target, ends or loops; the first
/// hop's failure is the name's (`followCnameChain`).
pub async fn follow_cname_chain(
    dns: &dyn DnsLookup,
    name: &str,
    target: &str,
) -> (Vec<String>, bool, Option<DnsLookupAnswer>) {
    let mut chain: Vec<String> = Vec::new();
    let mut current = name.to_string();
    for hop in 0..MAX_CNAME_HOPS {
        let answer = dns.resolve_cname(&current).await;
        let Some(first) = answer.values.first() else {
            let failure = (hop == 0).then_some(answer);
            return (chain, false, failure);
        };
        let next = normalize_dns_name(first);
        if next.is_empty() || next == current || chain.contains(&next) {
            break;
        }
        chain.push(next.clone());
        if !target.is_empty() && next == target {
            return (chain, true, None);
        }
        current = next;
    }
    (chain, false, None)
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A CNAME check that looked nothing up: the domain is not in the table (`NotFound`), or the
/// check itself failed (`LookupFailed`) (`CustomDomainDnsCheck.unchecked`).
pub fn unchecked(
    full_domain: &str,
    expected_target: &str,
    outcome: DnsRecordCheckOutcome,
    now: DateTime<Utc>,
) -> DnsRecordCheck {
    DnsRecordCheck {
        record_type: DnsRecordType::CNAME,
        name: normalize_dns_name(full_domain),
        expected_value: normalize_dns_name(expected_target),
        found_values: Vec::new(),
        outcome,
        addresses: None,
        reached_oneuptime: None,
        http_status: None,
        lookup_error: None,
        checked_at: Some(iso(now)),
    }
}

/// Whether the domain's CNAME record points at this installation, as a `DnsRecordCheck`: what
/// was looked up, and what came back (`CustomDomainDnsCheck.checkCname`).
pub async fn check_cname(
    reach: &dyn DomainReach,
    dns: &dyn DnsLookup,
    request: &CnameCheckRequest<'_>,
    now: DateTime<Utc>,
) -> DnsRecordCheck {
    let name = normalize_dns_name(request.full_domain);
    let target = normalize_dns_name(request.expected_target);
    let mut check = unchecked(&name, &target, DnsRecordCheckOutcome::NotFound, now);

    let reached = reaches_oneuptime(reach, request).await;
    check.reached_oneuptime = Some(reached.reached);
    check.http_status = reached.http_status;
    if reached.reached && !request.look_up_dns_even_when_reached {
        check.outcome = DnsRecordCheckOutcome::Found;
        return check;
    }

    // Without a target there is no record to compare: only a request that reached OneUptime
    // counts.
    if target.is_empty() {
        check.outcome = if reached.reached {
            DnsRecordCheckOutcome::Found
        } else {
            DnsRecordCheckOutcome::NotFound
        };
        return check;
    }

    let (chain, reaches_target, first_hop_failure) = follow_cname_chain(dns, &name, &target).await;
    let has_chain = !chain.is_empty();
    check.found_values = chain;
    if reaches_target || reached.reached {
        check.outcome = DnsRecordCheckOutcome::Found;
        return check;
    }
    if has_chain {
        check.outcome = DnsRecordCheckOutcome::WrongValue;
        return check;
    }
    match first_hop_failure.as_ref().and_then(|answer| answer.failure) {
        Some(DnsLookupFailure::NameNotFound) => {
            check.outcome = DnsRecordCheckOutcome::NameNotFound;
            return check;
        }
        Some(DnsLookupFailure::NoAnswer) => {
            check.outcome = DnsRecordCheckOutcome::LookupFailed;
            check.lookup_error = first_hop_failure.and_then(|answer| answer.error_code);
            return check;
        }
        None => {}
    }
    // No CNAME: a name that answers with addresses anyway has an A record, or a DNS provider
    // that proxies or flattens it.
    let addresses = dns.resolve_addresses(&name).await;
    if !addresses.values.is_empty() {
        check.addresses = Some(
            addresses
                .values
                .into_iter()
                .take(MAX_ADDRESSES_SHOWN)
                .collect(),
        );
    }
    check.outcome = DnsRecordCheckOutcome::NotFound;
    check
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_http_kit::testing::{is_behind_a_proxy, run_behind_a_proxy, TestError};
    use parking_lot::Mutex;
    use std::collections::HashMap;

    #[derive(Debug, Default)]
    struct Answers {
        statuses: HashMap<String, Result<u16, String>>,
        asked: Mutex<Vec<String>>,
        cnames: HashMap<String, DnsLookupAnswer>,
        addresses: HashMap<String, Vec<String>>,
    }

    #[async_trait]
    impl DomainReach for Answers {
        async fn get(&self, url: &str, _label: &str) -> Result<u16, String> {
            self.asked.lock().push(url.to_string());
            self.statuses
                .get(url)
                .cloned()
                .unwrap_or_else(|| Err("connect ECONNREFUSED".to_string()))
        }
    }

    #[async_trait]
    impl DnsLookup for Answers {
        async fn resolve_cname(&self, name: &str) -> DnsLookupAnswer {
            self.cnames.get(name).cloned().unwrap_or(DnsLookupAnswer {
                values: Vec::new(),
                failure: None,
                error_code: None,
            })
        }

        async fn resolve_addresses(&self, name: &str) -> DnsLookupAnswer {
            DnsLookupAnswer {
                values: self.addresses.get(name).cloned().unwrap_or_default(),
                failure: None,
                error_code: None,
            }
        }
    }

    fn cname(value: &str) -> DnsLookupAnswer {
        DnsLookupAnswer {
            values: vec![value.to_string()],
            failure: None,
            error_code: None,
        }
    }

    fn request<'a>(target: &'a str) -> CnameCheckRequest<'a> {
        CnameCheckRequest {
            full_domain: "status.acme.test",
            expected_target: target,
            http_url: "http://status.acme.test/v/t",
            https_url: "https://status.acme.test/v/t",
            target_label: "Status page domain",
            look_up_dns_even_when_reached: false,
        }
    }

    #[tokio::test]
    async fn a_domain_that_answers_its_verification_address_is_found_without_a_lookup() {
        let mut answers = Answers::default();
        answers
            .statuses
            .insert("http://status.acme.test/v/t".to_string(), Ok(301));
        answers
            .statuses
            .insert("https://status.acme.test/v/t".to_string(), Ok(200));
        let check = check_cname(&answers, &answers, &request("oneuptime.test"), Utc::now()).await;
        assert_eq!(check.outcome, DnsRecordCheckOutcome::Found);
        assert_eq!(check.reached_oneuptime, Some(true));
        assert!(check.found_values.is_empty());
        assert_eq!(answers.asked.lock().len(), 2);
    }

    #[tokio::test]
    async fn a_chain_through_the_owners_own_name_reaches_the_target_with_its_trailing_dot() {
        let mut answers = Answers::default();
        answers
            .cnames
            .insert("status.acme.test".to_string(), cname("alias.acme.test."));
        answers
            .cnames
            .insert("alias.acme.test".to_string(), cname("OneUptime.Test."));
        let check = check_cname(&answers, &answers, &request("oneuptime.test"), Utc::now()).await;
        assert_eq!(check.outcome, DnsRecordCheckOutcome::Found);
        assert_eq!(
            check.found_values,
            vec!["alias.acme.test", "oneuptime.test"]
        );
        assert_eq!(check.reached_oneuptime, Some(false));
    }

    #[tokio::test]
    async fn a_record_pointing_elsewhere_a_missing_name_and_an_a_record_are_told_apart() {
        let mut answers = Answers::default();
        answers
            .cnames
            .insert("status.acme.test".to_string(), cname("elsewhere.test"));
        answers
            .statuses
            .insert("http://status.acme.test/v/t".to_string(), Ok(404));
        let wrong = check_cname(&answers, &answers, &request("oneuptime.test"), Utc::now()).await;
        assert_eq!(wrong.outcome, DnsRecordCheckOutcome::WrongValue);
        assert_eq!(wrong.http_status, Some(404));

        let mut missing = Answers::default();
        missing.cnames.insert(
            "status.acme.test".to_string(),
            DnsLookupAnswer {
                values: Vec::new(),
                failure: Some(DnsLookupFailure::NameNotFound),
                error_code: Some("NXDOMAIN".to_string()),
            },
        );
        let gone = check_cname(&missing, &missing, &request("oneuptime.test"), Utc::now()).await;
        assert_eq!(gone.outcome, DnsRecordCheckOutcome::NameNotFound);

        let mut proxied = Answers::default();
        proxied.addresses.insert(
            "status.acme.test".to_string(),
            vec!["1.1.1.1".to_string(), "1.0.0.1".to_string()],
        );
        let flattened =
            check_cname(&proxied, &proxied, &request("oneuptime.test"), Utc::now()).await;
        assert_eq!(flattened.outcome, DnsRecordCheckOutcome::NotFound);
        assert_eq!(
            flattened.addresses,
            Some(vec!["1.1.1.1".to_string(), "1.0.0.1".to_string()])
        );

        // Custom domains of the kind are off (no target): only a request that reached counts.
        let off = check_cname(&answers, &answers, &request(""), Utc::now()).await;
        assert_eq!(off.outcome, DnsRecordCheckOutcome::NotFound);
    }

    #[tokio::test]
    async fn the_live_requests_never_reach_loopback_or_metadata_addresses() {
        let reach = LiveDomainReach::new(false);
        for url in [
            "http://127.0.0.1/status-page-api/cname-verification/t",
            "http://169.254.169.254/latest/meta-data/",
            "http://[::1]/x",
        ] {
            let refused = reach.get(url, "Status page domain").await;
            assert!(
                refused
                    .as_ref()
                    .is_err_and(|why| why.contains("is not allowed")),
                "{url}: {refused:?}"
            );
        }
    }

    /// The test runs itself again as a child process behind an outbound proxy, which answers what
    /// goes over http and opens no connection to a server over https (#17203).
    #[tokio::test]
    async fn a_domain_is_asked_through_the_outbound_proxy() -> Result<(), TestError> {
        let http = "http://93.184.216.34/status-page-api/cname-verification/t";
        let https = "https://93.184.216.34/status-page-api/cname-verification/t";
        if is_behind_a_proxy() {
            let reach = LiveDomainReach::new(true);
            assert_eq!(reach.get(http, "Status page domain").await, Ok(200));
            assert!(reach.get(https, "Status page domain").await.is_err());
            return Ok(());
        }
        let test = "custom_domain_certificates::reach::tests::a_domain_is_asked_through_the_outbound_proxy";
        let asked = run_behind_a_proxy(test, "").await?;
        assert_eq!(
            asked,
            [
                format!("GET {http}"),
                "CONNECT 93.184.216.34:443".to_string()
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn reach_and_check_cname_edge_cases_cover_live_reach_loops_and_dns_failures(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // LiveDomainReach error branches: bad URL, private IP blocked vs allowed, empty/unresolvable host
        let strict = LiveDomainReach::new(true);
        assert!(strict.get("not-a-url", "Domain").await.is_err());
        let priv_err = strict.get("http://10.0.0.1/v", "Domain").await;
        assert!(priv_err.is_err_and(|m| m.contains("is not allowed")));

        let no_host = Url::parse("mailto:a@b.test")?;
        assert!(strict.allowed_addresses(&no_host, "Domain").await.is_err());
        assert!(strict
            .allowed_addresses(&Url::parse("http://93.184.216.34/")?, "Domain")
            .await
            .is_ok());
        assert!(LiveDomainReach::new(false)
            .allowed_addresses(&Url::parse("http://10.0.0.1/")?, "Domain")
            .await
            .is_ok());
        assert!(strict
            .allowed_addresses(
                &Url::parse("http://nonexistent-host.invalid.example/")?,
                "Domain"
            )
            .await
            .is_err());
        // Localhost resolves to loopback -> blocked by egress guard
        assert!(strict
            .allowed_addresses(&Url::parse("http://localhost/")?, "Domain")
            .await
            .is_err());

        // LiveDnsResolver trait wrapper
        let live_dns = LiveDnsResolver::from_system_resolv_conf();
        let _ = DnsLookup::resolve_cname(&live_dns, "nonexistent.invalid").await;
        let _ = DnsLookup::resolve_addresses(&live_dns, "nonexistent.invalid").await;

        // check_cname: reached with empty target -> Found; reached with look_up_dns_even_when_reached -> checks DNS too
        let mut reached = Answers::default();
        reached
            .statuses
            .insert("https://status.acme.test/v/t".to_string(), Ok(200));
        reached
            .statuses
            .insert("http://status.acme.test/v/t".to_string(), Ok(502));
        let empty_target = check_cname(&reached, &reached, &request(""), Utc::now()).await;
        assert_eq!(empty_target.outcome, DnsRecordCheckOutcome::Found);
        assert_eq!(empty_target.reached_oneuptime, Some(true));

        let mut req_also_dns = request("oneuptime.test");
        req_also_dns.look_up_dns_even_when_reached = true;
        reached
            .cnames
            .insert("status.acme.test".to_string(), cname("other.test"));
        let also = check_cname(&reached, &reached, &req_also_dns, Utc::now()).await;
        assert_eq!(also.outcome, DnsRecordCheckOutcome::Found);
        assert_eq!(also.found_values, vec!["other.test"]);

        // CNAME loop terminates without spinning
        let mut loopy = Answers::default();
        loopy
            .cnames
            .insert("status.acme.test".to_string(), cname("a.test"));
        loopy
            .cnames
            .insert("a.test".to_string(), cname("status.acme.test"));
        let (chain, hit, fail) =
            follow_cname_chain(&loopy, "status.acme.test", "target.test").await;
        assert!(!hit);
        assert!(fail.is_none());
        assert_eq!(chain, vec!["a.test", "status.acme.test"]);

        // First-hop NoAnswer -> LookupFailed with lookup_error preserved
        let mut timeout_dns = Answers::default();
        timeout_dns.cnames.insert(
            "status.acme.test".to_string(),
            DnsLookupAnswer {
                values: Vec::new(),
                failure: Some(DnsLookupFailure::NoAnswer),
                error_code: Some("SERVFAIL".to_string()),
            },
        );
        let failed = check_cname(
            &timeout_dns,
            &timeout_dns,
            &request("oneuptime.test"),
            Utc::now(),
        )
        .await;
        assert_eq!(failed.outcome, DnsRecordCheckOutcome::LookupFailed);
        assert_eq!(failed.lookup_error.as_deref(), Some("SERVFAIL"));
        Ok(())
    }
}
