//! Asks WHOIS about a domain (RFC 3912). IANA names the server of the registry, the registry says
//! whether anybody holds the domain, and the registrar may know an end of its own.

mod answer;
mod kept_servers;
#[cfg(test)]
mod recorded_tests;
mod wording;

pub use answer::parse_whois_text;

use super::domain_lookup::{
    normalize_domain, query_whois_raw, resolve_whois_server_with_resolver, DomainLookupFailure,
};
use super::MAX_WHOIS_REFERRALS;
use crate::monitors::network::{HostResolver, SystemResolver};
use crate::unreadable;
use crate::wire::DomainMonitorResponse;
use ou_http_kit::SsrfPolicy;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

/// How long a server may take that a lookup can do without: a registrar's, and IANA's when the
/// server of the registry is known.
const ASIDE_TIMEOUT: Duration = Duration::from_secs(5);

/// Controls which TCP ports WHOIS lookups may connect to.
/// Production code strictly permits TCP port 43 only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum WhoisPortPolicy {
    /// Strictly permit TCP port 43 only (production default).
    #[default]
    OnlyPort43,
    /// Test-only: allow an ephemeral local port on the initial configured mock WHOIS server,
    /// while still enforcing TCP port 43 on every referral returned by that server.
    #[cfg(test)]
    AllowEphemeralInitial,
    /// Test-only: allow ephemeral local ports on both initial and referral mock WHOIS servers.
    #[cfg(test)]
    AllowEphemeralAll,
}

impl WhoisPortPolicy {
    fn allows_non_standard_port(self, _hop: usize) -> bool {
        match self {
            Self::OnlyPort43 => false,
            #[cfg(test)]
            Self::AllowEphemeralInitial => _hop == 0,
            #[cfg(test)]
            Self::AllowEphemeralAll => true,
        }
    }
}

/// A server that did not answer in time.
fn timed_out(message: impl Into<String>) -> DomainLookupFailure {
    DomainLookupFailure {
        message: message.into(),
        is_timeout: true,
        is_retryable: true,
    }
}

/// A failure that may pass.
fn passing(message: impl Into<String>) -> DomainLookupFailure {
    DomainLookupFailure {
        message: message.into(),
        is_timeout: false,
        is_retryable: true,
    }
}

/// A server that answered and said nothing of the domain.
fn without_data(domain_name: &str) -> DomainLookupFailure {
    passing(format!(
        "The WHOIS server for {domain_name} answered without any registration data. The TLD's WHOIS service may be unavailable, rate limiting, or no longer supported - try the RDAP or Auto lookup method."
    ))
}

/// A failure that the network has no part in.
fn lasting(message: impl Into<String>) -> DomainLookupFailure {
    DomainLookupFailure {
        message: message.into(),
        is_timeout: false,
        is_retryable: false,
    }
}

/// Extracts a WHOIS referral server (`refer:`, `whois:`, `registrar whois server:`).
pub(super) fn extract_whois_referral(text: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('%') || trimmed.starts_with('#') {
            continue;
        }
        let Some((raw_key, raw_val)) = trimmed.split_once(':') else {
            continue;
        };
        let key = raw_key.trim().to_ascii_lowercase();
        if matches!(
            key.as_str(),
            "refer" | "whois" | "whois server" | "registrar whois server"
        ) {
            let candidate = raw_val
                .trim()
                .trim_start_matches("whois://")
                .trim_start_matches("http://")
                .trim_start_matches("https://")
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches('/');
            if !candidate.is_empty() {
                return Some(candidate.to_string());
            }
        }
    }
    None
}

/// Whether `rec` says more of the domain than its name.
pub(super) fn whois_has_registration_data(rec: &DomainMonitorResponse) -> bool {
    rec.registrar.is_some()
        || rec.created_date.is_some()
        || rec.updated_date.is_some()
        || rec.expires_date.is_some()
        || rec.name_servers.as_ref().is_some_and(|ns| !ns.is_empty())
        || rec.domain_status.as_ref().is_some_and(|st| !st.is_empty())
}

/// Whether a status of `rec` says that nobody holds the domain.
pub(super) fn whois_is_not_registered(rec: &DomainMonitorResponse) -> bool {
    let mut statuses = rec.domain_status.iter().flatten();
    statuses.any(|status| wording::is_free_status(status))
}

/// What an answer says when nobody holds the domain, in the words of the registry.
fn says_not_registered(
    domain_name: &str,
    text: &str,
    record: &DomainMonitorResponse,
) -> Option<String> {
    if whois_is_not_registered(record) {
        let statuses = record.domain_status.clone().unwrap_or_default();
        return Some(format!("status: {}", statuses.join(", ")));
    }
    if whois_has_registration_data(record) {
        return None;
    }
    wording::free_sentence(domain_name, text).map(|sentence| format!("answer: {sentence}"))
}

/// Performs a WHOIS lookup starting at `initial_server`, following up to
/// [`MAX_WHOIS_REFERRALS`] referral hops on TCP port 43 under the default strict [`SsrfPolicy`],
/// and validating that registration data was returned (`WhoisLookup.lookup`).
pub async fn query_whois_with_referrals(
    domain_name: &str,
    initial_server: &str,
    timeout: Duration,
) -> Result<DomainMonitorResponse, DomainLookupFailure> {
    let policy = SsrfPolicy::default();
    query_whois_with_referrals_with_policy(
        domain_name,
        initial_server,
        timeout,
        &policy,
        None,
        WhoisPortPolicy::OnlyPort43,
    )
    .await
}

pub(super) async fn query_whois_with_referrals_with_policy(
    domain_name: &str,
    initial_server: &str,
    timeout: Duration,
    ssrf_policy: &SsrfPolicy,
    private_network_hint: Option<&str>,
    port_policy: WhoisPortPolicy,
) -> Result<DomainMonitorResponse, DomainLookupFailure> {
    let lookup = query_whois_with_referrals_with_resolver(
        domain_name,
        initial_server,
        timeout,
        ssrf_policy,
        private_network_hint,
        port_policy,
        &SystemResolver,
    );
    unreadable::attempt("The WHOIS server", lookup).await
}

/// The questions of one lookup, and what holds for all of them.
struct Questions<'a> {
    deadline: Instant,
    ssrf_policy: &'a SsrfPolicy,
    private_network_hint: Option<&'a str>,
    port_policy: WhoisPortPolicy,
    resolver: &'a dyn HostResolver,
    /// The servers that were asked.
    asked: BTreeSet<String>,
}

impl Questions<'_> {
    /// What is left of `at_most` before the lookup has to end.
    fn time_left(&self, at_most: Duration) -> Result<Duration, DomainLookupFailure> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(timed_out("WHOIS lookup timed out"));
        }
        Ok(left.min(at_most))
    }

    /// Asks `server` and returns what it says.
    async fn ask(
        &mut self,
        server: &str,
        question: &str,
        at_most: Duration,
    ) -> Result<String, DomainLookupFailure> {
        let hop = self.asked.len();
        self.asked.insert(server.to_ascii_lowercase());
        let started = Instant::now();
        let addresses = resolve_whois_server_with_resolver(
            server,
            self.time_left(at_most)?,
            self.ssrf_policy,
            self.private_network_hint,
            self.port_policy.allows_non_standard_port(hop),
            self.resolver,
        )
        .await?;
        let left = self.time_left(at_most.saturating_sub(started.elapsed()))?;
        query_whois_raw(question, &addresses, left).await
    }

    /// The server that `text` refers to, unless it was asked already.
    fn next_server(&self, text: &str) -> Option<String> {
        extract_whois_referral(text)
            .filter(|server| !self.asked.contains(&server.to_ascii_lowercase()))
    }

    /// The server of the registry of `domain_name`. `iana` names it, and is asked once a day for
    /// each ending: its answer stays the same for years, and a check has to be made while IANA
    /// does not answer, too.
    async fn registry_of(
        &mut self,
        iana: &str,
        domain_name: &str,
        at_most: Duration,
    ) -> Result<String, DomainLookupFailure> {
        let ending = wording::ending_of(domain_name);
        let kept = kept_servers::kept(iana, ending);
        if let Some(known) = kept.as_ref().filter(|k| Instant::now() < k.ask_again_at) {
            self.asked.insert(iana.to_ascii_lowercase());
            return Ok(known.server.clone());
        }
        // The registry has to be asked as well when IANA stays silent.
        let at_most = match kept {
            Some(_) => ASIDE_TIMEOUT.min(at_most / 2),
            None => at_most,
        };
        let failure = match self.ask(iana, domain_name, at_most).await {
            Ok(text) => {
                // The name servers, the status and the dates beside the server are those of the
                // ending, never of the domain.
                if let Some(registry) = self.next_server(&text) {
                    kept_servers::keep(iana, ending, &registry, kept_servers::KEPT_FOR);
                    return Ok(registry);
                }
                if wording::is_about_an_ending(&text) {
                    return Err(lasting(format!(
                        "No WHOIS server is published for .{ending} in the IANA root zone database, so its registry cannot be asked about {domain_name}."
                    )));
                }
                without_data(domain_name)
            }
            Err(failure) => failure,
        };
        let Some(kept) = kept else {
            return Err(failure);
        };
        kept_servers::keep(iana, ending, &kept.server, kept_servers::KEPT_WITHOUT_IANA);
        Ok(kept.server)
    }

    /// Asks the registry about `domain_name`, and the registrar that it names.
    async fn look_up(
        &mut self,
        domain_name: &str,
        iana: &str,
        timeout: Duration,
    ) -> Result<DomainMonitorResponse, DomainLookupFailure> {
        let question = wording::question(domain_name);
        let registry = if wording::is_kept_by_iana(domain_name) {
            iana.to_string()
        } else {
            self.registry_of(iana, domain_name, timeout).await?
        };
        let mut text = self.ask(&registry, &question, timeout).await?;

        for hop in 1..=MAX_WHOIS_REFERRALS {
            let mut record = parse_whois_text(domain_name, &text, 0.0);
            if let Some(said) = says_not_registered(domain_name, &text, &record) {
                return Err(lasting(format!(
                    "The WHOIS server for {domain_name} reports that this domain is not registered ({said})."
                )));
            }
            let next = self.next_server(&text);
            let next = next.filter(|_| hop < MAX_WHOIS_REFERRALS);
            if whois_has_registration_data(&record) {
                if let Some(registrar) = next {
                    let asked = self.ask_registrar(&registrar, domain_name, &mut record);
                    asked.await;
                }
                return Ok(record);
            }
            // An answer without data may name the server that has them.
            let Some(server) = next else { break };
            text = self.ask(&server, &question, timeout).await?;
        }
        Err(without_data(domain_name))
    }

    /// Adds to `record` what the registrar knows and the registry leaves out, and the end that
    /// the registrar has. The server of a registrar may be gone, as many are; the record stands
    /// without it.
    async fn ask_registrar(
        &mut self,
        server: &str,
        domain_name: &str,
        record: &mut DomainMonitorResponse,
    ) {
        let Ok(text) = self.ask(server, domain_name, ASIDE_TIMEOUT).await else {
            return;
        };
        let theirs = parse_whois_text(domain_name, &text, 0.0);
        let ours = record.clone();
        *record = DomainMonitorResponse {
            registrar: ours.registrar.or(theirs.registrar),
            registrar_url: ours.registrar_url.or(theirs.registrar_url),
            created_date: ours.created_date.or(theirs.created_date),
            updated_date: ours.updated_date.or(theirs.updated_date),
            expires_date: answer::end_at_registrar(&text)
                .or(ours.expires_date)
                .or(theirs.expires_date),
            name_servers: ours.name_servers.or(theirs.name_servers),
            dnssec: ours.dnssec.or(theirs.dnssec),
            domain_status: ours.domain_status.or(theirs.domain_status),
            ..ours
        };
    }
}

pub(super) async fn query_whois_with_referrals_with_resolver(
    domain_name: &str,
    initial_server: &str,
    timeout: Duration,
    ssrf_policy: &SsrfPolicy,
    private_network_hint: Option<&str>,
    port_policy: WhoisPortPolicy,
    resolver: &dyn HostResolver,
) -> Result<DomainMonitorResponse, DomainLookupFailure> {
    let started = Instant::now();
    let domain_name = normalize_domain(domain_name);
    let domain_name = domain_name.as_str();
    let mut questions = Questions {
        deadline: started + timeout,
        ssrf_policy,
        private_network_hint,
        port_policy,
        resolver,
        asked: BTreeSet::new(),
    };
    let looked = questions.look_up(domain_name, initial_server, timeout);
    match looked.await {
        Ok(record) => Ok(DomainMonitorResponse {
            response_time_in_ms: started.elapsed().as_secs_f64() * 1000.0,
            ..record
        }),
        Err(failure) => {
            if failure.is_retryable {
                kept_servers::doubt(initial_server, wording::ending_of(domain_name));
            }
            Err(failure)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timed_out_marks_failure_as_retryable_timeout() {
        let failure = timed_out("WHOIS read timed out");
        assert_eq!(failure.message, "WHOIS read timed out");
        assert!(failure.is_timeout);
        assert!(failure.is_retryable);
    }
}
