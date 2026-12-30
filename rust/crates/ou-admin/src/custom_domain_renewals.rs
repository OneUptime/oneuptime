//! Whose move it is when a custom domain's certificate does not renew (#13225), and what
//! OneUptime Health says of those this server keeps from renewing: port 80 closed to all of
//! them, the certificate authority out of reach, or this server's own account refused.
//!
//! A cause of a domain's own is its project's to fix, and the daily notice tells the project's
//! owners (`ou_domain_core::custom_domain_certificates::notices`). Both read
//! [`read_failing_renewals`], so what one leaves out the other says. A domain is its project's:
//! the finding counts them and names none.

use chrono::{DateTime, Duration, Utc};
use ou_cache::CacheBackend;
use ou_config::setup::InstallKind;
use sqlx::PgPool;

use crate::certificate_order_failures::CertificateOrderFailureCause;
use crate::health_catalogue::{catalogue, finding, HealthFinding};
use crate::status_health::InstallationHealthLevel;
use crate::tls_certificates::{
    parse_certificate_order_failure, TlsCertificateSettings, ORDER_FAILURE_KEY_PREFIX,
    TLS_CERTIFICATE_EXPIRY,
};

/// The catalogue's finding of the custom domains this server keeps from renewing.
pub const CUSTOM_DOMAIN_CERTIFICATES_NOT_RENEWED: &str = "custom-domain-certificates-not-renewed";
/// The most days before it expires that a certificate is renewed.
pub const RENEW_LEAD_TIME_MAX_IN_DAYS: i64 = 40;
/// How long a renewal must have failed in a row before anybody hears of it
/// (`CERTIFICATE_RENEWAL_FAILING_FOR_IN_HOURS`)...
pub const CERTIFICATE_RENEWAL_FAILING_FOR_IN_HOURS: i64 = 24;
/// ...and under how many days its certificate must have left
/// (`CERTIFICATE_RENEWAL_FAILING_DAYS_LEFT`).
pub const CERTIFICATE_RENEWAL_FAILING_DAYS_LEFT: i64 = 21;

/// Whose move a failed order is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureSide {
    /// The server's admin fixes it: port 80, the way out, the account.
    Server,
    /// The domain's owner fixes it, or nobody needs to.
    DomainOwner,
}

/// A custom domain whose certificate is due for renewal, and whose last order failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailingRenewal {
    /// The domain.
    pub domain: String,
    /// When its certificate expires, or expired.
    pub expires_at: DateTime<Utc>,
    /// What OneUptime read in the failure.
    pub cause: CertificateOrderFailureCause,
    /// When the first of its failures in a row happened.
    pub since: DateTime<Utc>,
    /// Whose move it is; `None` where nobody can tell.
    pub side: Option<FailureSide>,
}

/// What a name's last order failed on, and when the first of its failures in a row happened.
type Failure = (CertificateOrderFailureCause, DateTime<Utc>);

/// Says whose move each of the `failing` renewals is.
///
/// The certificate authority out of reach and the limits of this server's account are the
/// server's. So is port 80, or a failure OneUptime could not read, when it hits HOST or two
/// domains and nobody got a certificate since (`last_issued_at`). Port 80 that fails one domain
/// alone, or while others get theirs, is that domain's own trouble, as every other cause is.
fn judge(
    failing: &mut [FailingRenewal],
    host: Option<Failure>,
    last_issued_at: Option<DateTime<Utc>>,
) {
    use CertificateOrderFailureCause as Cause;
    let nobody_got_one = |since| last_issued_at.is_none_or(|issued_at| issued_at < since);
    let stops_everybody = |causes: &[Cause]| {
        let is_hit = |(cause, since)| causes.contains(&cause) && nobody_got_one(since);
        let domains = failing
            .iter()
            .filter(|renewal| is_hit((renewal.cause, renewal.since)));
        host.is_some_and(is_hit) || domains.count() >= 2
    };
    let is_port_80_closed = stops_everybody(&[
        Cause::Connection,
        Cause::IncorrectResponse,
        Cause::SelfCheck,
    ]);
    let is_every_order_refused = stops_everybody(&[Cause::Other]);
    for renewal in failing {
        let nobody_got_one = nobody_got_one(renewal.since);
        renewal.side = match renewal.cause {
            Cause::AccountRateLimit | Cause::LetsEncryptUnreachable => Some(FailureSide::Server),
            Cause::Connection | Cause::IncorrectResponse | Cause::SelfCheck
                if is_port_80_closed && nobody_got_one =>
            {
                Some(FailureSide::Server)
            }
            Cause::Other if is_every_order_refused && nobody_got_one => Some(FailureSide::Server),
            Cause::Other => None,
            _ => Some(FailureSide::DomainOwner),
        };
    }
}

/// The custom domains whose renewals fail, and whose move each is. `cache` holds the failed
/// orders; without it, nothing is known to fail.
///
/// # Errors
///
/// The certificates could not be read.
pub async fn read_failing_renewals(
    pool: &PgPool,
    cache: Option<&dyn CacheBackend>,
    settings: &TlsCertificateSettings,
    now: DateTime<Utc>,
) -> Result<Vec<FailingRenewal>, sqlx::Error> {
    let Some(cache) = cache else {
        return Ok(Vec::new());
    };
    let host = settings.host_domain();
    let due: Vec<(String, DateTime<Utc>)> = sqlx::query_as(
        r#"SELECT LOWER("domain"), MAX("expiresAt")
           FROM "AcmeCertificate"
           WHERE "deletedAt" IS NULL AND LOWER("domain") <> $1
             AND NOT starts_with("domain", '__oneuptime_')
           GROUP BY 1
           HAVING MAX("expiresAt") < $2"#,
    )
    .bind(&host)
    .bind(now + Duration::days(RENEW_LEAD_TIME_MAX_IN_DAYS))
    .fetch_all(pool)
    .await?;
    if due.is_empty() {
        return Ok(Vec::new());
    }
    let last_issued_at: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT MAX("issuedAt")
           FROM "AcmeCertificate"
           WHERE "deletedAt" IS NULL AND NOT starts_with("domain", '__oneuptime_')
             AND (LOWER("domain") <> $1 OR $2)"#,
    )
    .bind(&host)
    // HOST's says nothing of port 80 where its name is proved in the DNS.
    .bind(!settings.proves_host_over_dns)
    .fetch_one(pool)
    .await?;
    let keys: Vec<String> = [&host]
        .into_iter()
        .chain(due.iter().map(|(domain, _)| domain))
        .map(|name| format!("{ORDER_FAILURE_KEY_PREFIX}{name}"))
        .collect();
    let mut failures = cache
        .get_many(&keys)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|record| -> Option<Failure> {
            let failure = parse_certificate_order_failure(&record?)?;
            let cause = CertificateOrderFailureCause::read(failure.cause.as_deref()?)?;
            Some((cause, failure.first_failed_at.unwrap_or(failure.failed_at)))
        });
    let host_failure = failures.next().flatten();
    let mut failing: Vec<FailingRenewal> = due
        .into_iter()
        .zip(failures)
        .filter_map(|((domain, expires_at), failure)| {
            let (cause, since) = failure?;
            Some(FailingRenewal {
                domain,
                expires_at,
                cause,
                since,
                side: None,
            })
        })
        .collect();
    judge(&mut failing, host_failure, last_issued_at);
    Ok(failing)
}

/// The custom domains this server has kept from renewing for a day, with under three weeks left
/// or expired, as a finding to fix: how many, from when on browsers refuse the first, and what
/// to do about what that one's last order failed on.
pub fn custom_domain_certificate_finding(
    failing: &[FailingRenewal],
    now: DateTime<Utc>,
    install_kind: InstallKind,
) -> Option<HealthFinding> {
    let held_up: Vec<&FailingRenewal> = failing
        .iter()
        .filter(|renewal| {
            renewal.side == Some(FailureSide::Server)
                && now - renewal.since >= Duration::hours(CERTIFICATE_RENEWAL_FAILING_FOR_IN_HOURS)
                && renewal.expires_at - now < Duration::days(CERTIFICATE_RENEWAL_FAILING_DAYS_LEFT)
        })
        .collect();
    let first = held_up.iter().min_by_key(|renewal| renewal.expires_at)?;
    let catalogue = catalogue();
    let domains = u64::try_from(held_up.len()).unwrap_or(u64::MAX);
    let built = finding(
        CUSTOM_DOMAIN_CERTIFICATES_NOT_RENEWED,
        InstallationHealthLevel::Fix,
        install_kind,
    )
    .plural("customDomains", catalogue.plural("customDomains", domains))
    .time("expiresAt", first.expires_at);
    // The finding's own fix is port 80's; the others are the same as HOST's.
    let fix = match first.cause {
        CertificateOrderFailureCause::Other => {
            Some(catalogue.fix_of(TLS_CERTIFICATE_EXPIRY, InstallKind::Unknown))
        }
        CertificateOrderFailureCause::AccountRateLimit
        | CertificateOrderFailureCause::LetsEncryptUnreachable => catalogue
            .tls_fix_by_cause
            .get(first.cause.as_str())
            .cloned(),
        _ => None,
    };
    Some(
        match fix {
            Some(fix) => built.fix(&fix),
            None => built,
        }
        .build(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::health_catalogue::PluralCount;
    use crate::tls_certificates::iso_time;
    use CertificateOrderFailureCause as Cause;
    use FailureSide::{DomainOwner, Server};

    /// `hours` after the first of January 2027.
    fn at(hours: i64) -> DateTime<Utc> {
        DateTime::<Utc>::UNIX_EPOCH + Duration::days(20_819) + Duration::hours(hours)
    }

    /// A renewal that has failed for `cause` since `since`, with `left` hours left after now.
    fn failing(cause: Cause, since: i64, left: i64) -> FailingRenewal {
        FailingRenewal {
            domain: format!("{since}.example.com"),
            expires_at: at(left),
            cause,
            since: at(since),
            side: None,
        }
    }

    /// Whose move each of the failures is, HOST failing with `host`, the last certificate
    /// issued at `last_issued_at`.
    fn sides(
        failures: &[(Cause, i64)],
        host: Option<(Cause, i64)>,
        last_issued_at: Option<i64>,
    ) -> Vec<Option<FailureSide>> {
        let mut renewals: Vec<FailingRenewal> = failures
            .iter()
            .map(|(cause, since)| failing(*cause, *since, 0))
            .collect();
        let host = host.map(|(cause, since)| (cause, at(since)));
        judge(&mut renewals, host, last_issued_at.map(at));
        renewals.iter().map(|renewal| renewal.side).collect()
    }

    #[test]
    fn port_80_is_the_servers_when_it_fails_for_several_and_nobody_got_a_certificate_since() {
        let a = (Cause::Connection, 10);
        let b = (Cause::IncorrectResponse, 20);
        let c = (Cause::SelfCheck, 30);
        let host = Some((Cause::Connection, 25));
        // (what, who fails, HOST, when the last certificate was issued, whose move each is)
        let cases = [
            ("one alone", vec![a], None, None, vec![DomainOwner]),
            (
                "two, and nobody ever got one",
                vec![a, b],
                None,
                None,
                vec![Server; 2],
            ),
            (
                "the last before both",
                vec![a, b],
                None,
                Some(9),
                vec![Server; 2],
            ),
            // Somebody got one since: each fails for a reason of its own.
            (
                "two unrelated ones",
                vec![a, b],
                None,
                Some(21),
                vec![DomainOwner; 2],
            ),
            (
                "three of them",
                vec![a, b, c],
                None,
                Some(31),
                vec![DomainOwner; 3],
            ),
            (
                "just as the second began",
                vec![a, b],
                None,
                Some(20),
                vec![DomainOwner; 2],
            ),
            (
                "between the two",
                vec![a, b],
                None,
                Some(15),
                vec![DomainOwner; 2],
            ),
            (
                "before two of three",
                vec![a, b, c],
                None,
                Some(15),
                vec![DomainOwner, Server, Server],
            ),
            // HOST fails: port 80 is closed to every name, unless others get through it.
            ("HOST and one", vec![a], host, Some(5), vec![Server]),
            (
                "HOST after the last",
                vec![a],
                host,
                Some(24),
                vec![DomainOwner],
            ),
            (
                "HOST's own trouble",
                vec![a, b],
                host,
                Some(26),
                vec![DomainOwner; 2],
            ),
            (
                "HOST's DNS",
                vec![a],
                Some((Cause::Dns, 25)),
                None,
                vec![DomainOwner],
            ),
        ];
        for (what, failures, host, last_issued_at, expected) in cases {
            let expected: Vec<Option<FailureSide>> = expected.into_iter().map(Some).collect();
            assert_eq!(sides(&failures, host, last_issued_at), expected, "{what}");
        }
    }

    #[test]
    fn a_failure_nobody_could_read_is_the_servers_when_it_stops_everybody() {
        let (a, b) = ((Cause::Other, 10), (Cause::Other, 20));
        let port_80 = (Cause::Connection, 10);
        for (what, failures, host, last_issued_at, expected) in [
            ("one alone", vec![a], None, None, vec![None]),
            ("two", vec![a, b], None, Some(9), vec![Some(Server); 2]),
            (
                "two, while others get theirs",
                vec![a, b],
                None,
                Some(21),
                vec![None; 2],
            ),
            ("one and HOST", vec![a], Some(b), None, vec![Some(Server)]),
            // Two different failures are no sign of one cause.
            (
                "one, and port 80",
                vec![a, port_80],
                None,
                None,
                vec![None, Some(DomainOwner)],
            ),
            (
                "one, and HOST's port 80",
                vec![a],
                Some(port_80),
                None,
                vec![None],
            ),
        ] {
            assert_eq!(sides(&failures, host, last_issued_at), expected, "{what}");
        }
    }

    #[test]
    fn every_other_cause_has_one_side_whoever_else_fails_or_gets_a_certificate() {
        for (cause, side) in [
            (Cause::Dns, DomainOwner),
            (Cause::CnameRemoved, DomainOwner),
            (Cause::Caa, DomainOwner),
            (Cause::RejectedName, DomainOwner),
            (Cause::NameRateLimit, DomainOwner),
            (Cause::AccountRateLimit, Server),
            (Cause::LetsEncryptUnreachable, Server),
        ] {
            for host in [None, Some((cause, 10)), Some((Cause::Connection, 10))] {
                for last_issued_at in [None, Some(1), Some(100)] {
                    let two = [(cause, 10), (cause, 10)];
                    let said = sides(&two, host, last_issued_at);
                    assert_eq!(
                        said,
                        [Some(side); 2],
                        "{cause:?}, {host:?}, {last_issued_at:?}"
                    );
                    assert_eq!(sides(&two[..1], host, last_issued_at), [Some(side)]);
                }
            }
        }
    }

    /// The finding made of `renewals` now, by how many domains it counts and when the first
    /// certificate expires.
    fn said(renewals: &[FailingRenewal]) -> Option<(PluralCount, String)> {
        let found = custom_domain_certificate_finding(renewals, at(0), InstallKind::Unknown)?;
        let count = found.plurals?.get("customDomains")?.count;
        Some((count, found.times?.get("expiresAt")?.clone()))
    }

    #[test]
    fn the_admin_hears_after_a_day_of_failures_with_under_three_weeks_left() {
        let day = 24;
        // (what, since when both fail, how long each certificate has left, what is said)
        let cases = [
            (
                "a day, 20 days left",
                -day,
                [20 * day, 30 * day],
                Some((1, 20 * day)),
            ),
            (
                "both under three weeks",
                -day,
                [20 * day, 5 * day],
                Some((2, 5 * day)),
            ),
            ("under a day", 1 - day, [20 * day, 5 * day], None),
            ("three weeks left", -day, [21 * day, 21 * day], None),
            (
                "an hour under it",
                -day,
                [21 * day - 1, 21 * day],
                Some((1, 21 * day - 1)),
            ),
            ("expired", -100 * day, [-day, 3 * day], Some((2, -day))),
        ];
        for (what, since, left, expected) in cases {
            let with = |side| {
                left.map(|left| FailingRenewal {
                    side,
                    ..failing(Cause::Connection, since, left)
                })
            };
            let expected =
                expected.map(|(domains, first)| (PluralCount::whole(domains), iso_time(at(first))));
            assert_eq!(said(&with(Some(Server))), expected, "{what}");
            // The owners hear of theirs, and of one nobody can place Setup health says it.
            assert_eq!(said(&with(Some(DomainOwner))), None, "{what}");
            assert_eq!(said(&with(None)), None, "{what}");
        }
        assert_eq!(said(&[]), None);
    }

    #[test]
    fn the_first_certificate_to_expire_says_what_to_do() -> Result<(), String> {
        let catalogue = catalogue();
        let own = catalogue.fix_of(CUSTOM_DOMAIN_CERTIFICATES_NOT_RENEWED, InstallKind::Unknown);
        assert!(own.contains("port 80"), "{own}");
        let any = catalogue.fix_of(TLS_CERTIFICATE_EXPIRY, InstallKind::Unknown);
        let by_cause = |cause: &str| catalogue.tls_fix_by_cause.get(cause).cloned();
        for (cause, fix) in [
            (Cause::Connection, Some(own.clone())),
            (Cause::IncorrectResponse, Some(own.clone())),
            (Cause::SelfCheck, Some(own.clone())),
            (Cause::AccountRateLimit, by_cause("account-rate-limit")),
            (
                Cause::LetsEncryptUnreachable,
                by_cause("lets-encrypt-unreachable"),
            ),
            (Cause::Other, Some(any)),
        ] {
            let renewals =
                [(Cause::Connection, 48), (cause, 24), (Cause::Other, 72)].map(|(cause, left)| {
                    FailingRenewal {
                        side: Some(Server),
                        ..failing(cause, -24, left)
                    }
                });
            let found =
                custom_domain_certificate_finding(&renewals, at(0), InstallKind::DockerCompose)
                    .ok_or("no finding")?;
            assert_eq!(found.level, InstallationHealthLevel::Fix);
            assert_eq!(found.fix, Some(fix.ok_or("no such fix")?), "{cause:?}");
            assert!(
                found.sentence.contains("3 custom domains"),
                "{}",
                found.sentence
            );
            // Every placeholder is filled in, and no domain is named.
            let text = format!(
                "{} {}",
                found.sentence,
                found.fix_sentence.unwrap_or_default()
            );
            assert!(
                !text.contains("{{") && !text.contains("example.com"),
                "{text}"
            );
        }
        Ok(())
    }
}
