//! Why a certificate order failed, as OneUptime keeps it with the failure (Node's
//! `Types/CustomDomain/CertificateOrderFailureCause` and `CertificateOrderError.classifyDetail`,
//! #12969): what it read in the certificate authority's answer, or in what kept the order from
//! reaching it.
//!
//! One list of causes for whoever orders a certificate (the custom domains' sweeps and their
//! Check now, the installation's own host) and whoever reads a failed order: the Custom Domains
//! page, OneUptime Health, and the notices to a project's owners.

/// The prefix of an ACME problem's type (RFC 8555, 6.7).
const ACME_PROBLEM_PREFIX: &str = "urn:ietf:params:acme:error:";

/// What OneUptime read in a failed order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CertificateOrderFailureCause {
    /// The domain's DNS: no record for the name, or nameservers that fail.
    Dns,
    /// A renewal found the domain's CNAME record no longer pointing here.
    CnameRemoved,
    /// A CAA record that leaves Let's Encrypt out.
    Caa,
    /// A name Let's Encrypt does not issue for.
    RejectedName,
    /// A limit Let's Encrypt keeps per name or registered domain.
    NameRateLimit,
    /// A limit of the installation's own account or address.
    AccountRateLimit,
    /// Let's Encrypt could not connect to the domain on port 80, or timed out.
    Connection,
    /// Port 80 of the domain answered, but not with the challenge.
    IncorrectResponse,
    /// OneUptime's own fetch of the challenge failed: the CA was never asked to check. Kept for
    /// the records a Node release left: this server asks the CA straight away.
    SelfCheck,
    /// OneUptime could not reach the CA at all.
    LetsEncryptUnreachable,
    /// Anything else.
    Other,
}

impl CertificateOrderFailureCause {
    /// Every cause.
    pub const ALL: [Self; 11] = [
        Self::Dns,
        Self::CnameRemoved,
        Self::Caa,
        Self::RejectedName,
        Self::NameRateLimit,
        Self::AccountRateLimit,
        Self::Connection,
        Self::IncorrectResponse,
        Self::SelfCheck,
        Self::LetsEncryptUnreachable,
        Self::Other,
    ];

    /// The cause as it is stored.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dns => "dns",
            Self::CnameRemoved => "cname-removed",
            Self::Caa => "caa",
            Self::RejectedName => "rejected-name",
            Self::NameRateLimit => "name-rate-limit",
            Self::AccountRateLimit => "account-rate-limit",
            Self::Connection => "connection",
            Self::IncorrectResponse => "incorrect-response",
            Self::SelfCheck => "self-check",
            Self::LetsEncryptUnreachable => "lets-encrypt-unreachable",
            Self::Other => "other",
        }
    }

    /// A cause as it was stored, or `None` for one this version does not know
    /// (`CertificateOrderFailureCauseUtil.read`).
    pub fn read(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|cause| cause.as_str() == value)
    }
}

/// Why an order failed: the sentence the domain's Status column, Check now and the logs give,
/// and what OneUptime read in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertificateOrderError {
    /// What the person who placed the order is told.
    pub message: String,
    /// What it was.
    pub cause: CertificateOrderFailureCause,
}

/// Whether `text` holds one of `words`.
fn says(text: &str, words: &[&str]) -> bool {
    words.iter().any(|word| text.contains(word))
}

/// Whether a rate limit is the installation's own account's rather than one name's
/// (`CertificateOrderError.isAccountLimit`).
fn is_account_limit(detail: &str) -> bool {
    says(
        detail,
        &[
            "new orders",
            "from this account",
            "registrations",
            "this ip address",
            "temporarily prevented",
            "currently pending",
        ],
    )
}

/// What kind of failure the CA's answer is: by the problem's type when there is one, by its
/// words otherwise (`CertificateOrderError.classifyDetail`).
pub fn classify_detail(detail: &str, problem_type: Option<&str>) -> CertificateOrderFailureCause {
    use CertificateOrderFailureCause as Cause;
    let kind = problem_type
        .and_then(|kind| kind.strip_prefix(ACME_PROBLEM_PREFIX))
        .unwrap_or_default();
    let text = detail.to_lowercase();
    let rate_limit = || {
        if is_account_limit(&text) {
            Cause::AccountRateLimit
        } else {
            Cause::NameRateLimit
        }
    };
    match kind {
        "caa" => return Cause::Caa,
        "dns" => return Cause::Dns,
        "rateLimited" => return rate_limit(),
        "connection" => return Cause::Connection,
        "incorrectResponse" | "tls" => return Cause::IncorrectResponse,
        "rejectedIdentifier" => return Cause::RejectedName,
        _ => {}
    }
    // `CAA record.*prevents issuance`
    if text
        .find("caa record")
        .is_some_and(|at| text[at..].contains("prevents issuance"))
    {
        return Cause::Caa;
    }
    if says(
        &text,
        &[
            "too many certificates",
            "too many failed authorizations",
            "too many new orders",
            "too many registrations",
            "too many new registrations",
            "too many currently pending",
            "too many requests",
            "ratelimit",
            "rate limit",
            "temporarily prevented from requesting",
        ],
    ) {
        return rate_limit();
    }
    if says(
        &text,
        &[
            "dns problem",
            "nxdomain",
            "servfail",
            "no valid ip addresses found",
            "txt record",
        ],
    ) {
        return Cause::Dns;
    }
    if says(
        &text,
        &[
            "cannot issue for",
            "forbidden by policy",
            "does not end with a valid public suffix",
            "cannot issue a certificate for an ip",
            "can not issue a certificate for an ip",
            "invalid identifier requested",
            "invalid identifiers requested",
            "contains an invalid character",
        ],
    ) {
        return Cause::RejectedName;
    }
    if says(
        &text,
        &[
            "timeout during connect",
            "timeout after connect",
            "connection refused",
            "connection reset",
            "connection timed out",
            "no route to host",
            "network is unreachable",
            "error getting validation data",
        ],
    ) {
        return Cause::Connection;
    }
    if says(
        &text,
        &[
            "invalid response from",
            "key authorization file",
            "did not match",
            "invalid host in redirect",
            "too many redirects",
            "redirect to non",
        ],
    ) {
        return Cause::IncorrectResponse;
    }
    Cause::Other
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn causes_are_read_from_the_problem_type_then_the_words() {
        use CertificateOrderFailureCause as Cause;
        let cases = [
            ("", Some("urn:ietf:params:acme:error:caa"), Cause::Caa),
            (
                "Error creating new order :: too many certificates already issued for exact set of domains",
                Some("urn:ietf:params:acme:error:rateLimited"),
                Cause::NameRateLimit,
            ),
            (
                "too many new orders recently",
                Some("urn:ietf:params:acme:error:rateLimited"),
                Cause::AccountRateLimit,
            ),
            ("", Some("urn:ietf:params:acme:error:tls"), Cause::IncorrectResponse),
            (
                "CAA record for example.com prevents issuance",
                None,
                Cause::Caa,
            ),
            ("DNS problem: NXDOMAIN looking up A", None, Cause::Dns),
            // A name proved with its TXT record, as Let's Encrypt and Pebble refuse it.
            (
                "No TXT record found at _acme-challenge.example.com",
                Some("urn:ietf:params:acme:error:unauthorized"),
                Cause::Dns,
            ),
            (
                "Incorrect TXT record \"old\" found at _acme-challenge.example.com",
                Some("urn:ietf:params:acme:error:unauthorized"),
                Cause::Dns,
            ),
            (
                "Error retrieving TXT records for DNS challenge",
                Some("urn:ietf:params:acme:error:unauthorized"),
                Cause::Dns,
            ),
            (
                "Cannot issue for \"localhost\": Domain name does not end with a valid public suffix",
                None,
                Cause::RejectedName,
            ),
            (
                "1.2.3.4: Timeout during connect (likely firewall problem)",
                None,
                Cause::Connection,
            ),
            (
                "Invalid response from http://x/.well-known/acme-challenge/t: 404",
                None,
                Cause::IncorrectResponse,
            ),
            ("Something else", None, Cause::Other),
            (
                "Something else",
                Some("urn:ietf:params:acme:error:serverInternal"),
                Cause::Other,
            ),
        ];
        for (detail, kind, cause) in cases {
            assert_eq!(classify_detail(detail, kind), cause, "{detail} / {kind:?}");
        }
    }

    #[test]
    fn a_cause_reads_as_it_was_stored() {
        for cause in CertificateOrderFailureCause::ALL {
            assert_eq!(
                CertificateOrderFailureCause::read(cause.as_str()),
                Some(cause)
            );
        }
        assert_eq!(
            CertificateOrderFailureCause::read("rate-limited-domain"),
            None
        );
    }
}
