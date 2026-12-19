//! Many people at one private address (#14998, the Node release's
//! `SharedVisitorAddresses`): the check `shared-visitor-addresses`.
//!
//! OneUptime counts a visitor by the address its ingress accepted the
//! connection from: the sign-in and two-factor limits, every other
//! per-address limit, and the status page and dashboard IP allowlists all
//! read it. Where something in front of OneUptime hands the ingress every
//! visitor from an address of its own - a proxy `TRUSTED_PROXY_HOPS` does not
//! count, Docker's gateway for visitors over IPv6 on a network without IPv6,
//! a Kubernetes node under the default `externalTrafficPolicy` - all of them
//! look like one visitor: one person's failed sign-ins lock the others out,
//! and an allowlist sees that address instead of theirs.
//!
//! What gives it away is where people sign in from: each session keeps the
//! address its sign-in came from, and a private network address several
//! different people signed in from in the last 30 days is almost always one
//! of those. A public address several people share - an office, a mobile
//! carrier - is the honest case, which nothing in OneUptime's setup can
//! change, and is left out. Read from the sessions of the dashboard's users
//! and of status pages' private users: only a sign-in makes a session, so
//! nobody without an account can make an address show up here.

use chrono::{DateTime, Duration, Utc};
use ou_config::setup::InstallKind;
use ou_security::client_ip::is_private_network_address;
use sqlx::PgPool;

use crate::health_catalogue::{finding, HealthFinding};
use crate::status_health::InstallationHealthLevel;

/// The check (`InstallationHealthCheck.SharedVisitorAddresses`).
pub const SHARED_VISITOR_ADDRESSES_CHECK: &str = "shared-visitor-addresses";
/// Its finding (`InstallationHealthFindingId.SharedVisitorAddresses`).
pub const SHARED_VISITOR_ADDRESSES: &str = "shared-visitor-addresses";
/// How far back the sessions looked at go (`SHARED_VISITOR_ADDRESS_WINDOW_DAYS`).
pub const WINDOW_DAYS: i64 = 30;
/// How many different people at one private address OneUptime speaks up for
/// (`SHARED_VISITOR_ADDRESS_MINIMUM_PEOPLE`).
pub const MINIMUM_PEOPLE: i32 = 2;
/// How many such addresses are kept, the most shared first
/// (`SHARED_VISITOR_ADDRESS_LIST_LIMIT`).
pub const LIST_LIMIT: usize = 5;
/// How many shared addresses are read before the private ones are picked
/// out: a busy server has many public ones, and the private ones that matter
/// carry the most people, so they come first (`SHARED_VISITOR_ADDRESS_READ_LIMIT`).
const READ_LIMIT: i64 = 1000;

/// Each address a sign-in came from within the window, with how many
/// different people signed in from it: each person counted once however
/// many sessions they have. Sessions removed are left out; revoked ones
/// still say where somebody signed in from (`SHARED_VISITOR_ADDRESSES_QUERY`).
const SHARED_VISITOR_ADDRESSES_QUERY: &str = r#"SELECT "address", COUNT(DISTINCT "person")::int AS "people", MAX("seenAt") AS "lastSeenAt"
FROM (
  SELECT "ipAddress" AS "address", 'user:' || "userId"::text AS "person", COALESCE("lastActiveAt", "createdAt") AS "seenAt"
  FROM "UserSession"
  WHERE "deletedAt" IS NULL AND "ipAddress" IS NOT NULL AND COALESCE("lastActiveAt", "createdAt") >= $1
  UNION ALL
  SELECT "ipAddress" AS "address", 'status-page-user:' || "statusPagePrivateUserId"::text AS "person", COALESCE("lastActiveAt", "createdAt") AS "seenAt"
  FROM "StatusPagePrivateUserSession"
  WHERE "deletedAt" IS NULL AND "ipAddress" IS NOT NULL AND COALESCE("lastActiveAt", "createdAt") >= $1
) AS "signIns"
GROUP BY "address"
HAVING COUNT(DISTINCT "person") >= $2
ORDER BY "people" DESC, "address" ASC
LIMIT $3"#;

/// A private address several people signed in from (`SharedVisitorAddress`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedVisitorAddress {
    pub address: String,
    pub people: u64,
    /// When one of them was last seen there.
    pub last_seen_at: Option<DateTime<Utc>>,
}

/// One address and the people who signed in from it, as the query reads it
/// (`SignInAddressRow`).
pub type SignInAddressRow = (Option<String>, Option<i32>, Option<DateTime<Utc>>);

/// `findSharedPrivateAddresses`: the private network addresses among the
/// rows that several people signed in from, the most shared first, then the
/// most lately seen, then by address, so the order is the same every time.
pub fn find_shared_private_addresses(rows: &[SignInAddressRow]) -> Vec<SharedVisitorAddress> {
    let mut shared: Vec<SharedVisitorAddress> =
        rows.iter()
            .filter_map(|(address, people, last_seen_at)| {
                let address = address.as_deref().unwrap_or_default().trim();
                let people = u64::try_from(people.unwrap_or(0)).unwrap_or(0);
                let minimum = u64::try_from(MINIMUM_PEOPLE).unwrap_or(2);
                (!address.is_empty() && people >= minimum && is_private_network_address(address))
                    .then(|| SharedVisitorAddress {
                        address: address.to_string(),
                        people,
                        last_seen_at: *last_seen_at,
                    })
            })
            .collect();
    shared.sort_by(|a, b| {
        b.people
            .cmp(&a.people)
            .then_with(|| b.last_seen_at.cmp(&a.last_seen_at))
            .then_with(|| a.address.cmp(&b.address))
    });
    shared
}

/// `getSharedVisitorAddresses`: the private addresses several people signed
/// in from in the 30 days to `now`, at most [`LIST_LIMIT`] of them.
pub async fn read_shared_visitor_addresses(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<Vec<SharedVisitorAddress>, String> {
    let mut shared = read_all_shared_visitor_addresses(pool, now).await?;
    shared.truncate(LIST_LIMIT);
    Ok(shared)
}

/// Every private address several people signed in from in the 30 days to
/// `now`, the most shared first: the report counts them all
/// (`addressCount`) and lists [`LIST_LIMIT`].
pub async fn read_all_shared_visitor_addresses(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<Vec<SharedVisitorAddress>, String> {
    let rows: Vec<SignInAddressRow> = sqlx::query_as(SHARED_VISITOR_ADDRESSES_QUERY)
        .bind(now - Duration::days(WINDOW_DAYS))
        .bind(MINIMUM_PEOPLE)
        .bind(READ_LIMIT)
        .fetch_all(pool)
        .await
        .map_err(|err| err.to_string())?;
    Ok(find_shared_private_addresses(&rows))
}

/// What the addresses say is wrong (`runtimeConfigFindings`, its shared
/// addresses): the most shared of them, worth a look.
pub fn shared_visitor_address_findings(
    addresses: &[SharedVisitorAddress],
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    addresses
        .first()
        .map(|shared| {
            finding(
                SHARED_VISITOR_ADDRESSES,
                InstallationHealthLevel::Warn,
                install_kind,
            )
            .value("ip", shared.address.clone())
            .build()
        })
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(minute: u32) -> Option<DateTime<Utc>> {
        DateTime::parse_from_rfc3339(&format!("2026-12-17T10:{minute:02}:00Z"))
            .ok()
            .map(|at| at.with_timezone(&Utc))
    }

    fn row(address: &str, people: i32, minute: u32) -> SignInAddressRow {
        (Some(address.to_string()), Some(people), at(minute))
    }

    #[test]
    fn only_private_addresses_several_people_signed_in_from_are_kept_the_most_shared_first() {
        let shared = find_shared_private_addresses(&[
            // An office or a carrier: the honest case, left out.
            row("203.0.113.7", 40, 1),
            row("10.0.0.5", 3, 2),
            row("172.18.0.1", 12, 3),
            // As often shared: the most lately seen first, then by address.
            row("192.168.1.9", 3, 9),
            row("192.168.1.8", 3, 2),
            // One person: no one shares it.
            row("10.0.0.6", 1, 4),
            (Some("  ".to_string()), Some(5), at(5)),
            (None, Some(5), at(5)),
            row("fd00::1", 2, 6),
            row("unknown", 9, 7),
        ]);
        assert_eq!(
            shared
                .iter()
                .map(|shared| (shared.address.as_str(), shared.people))
                .collect::<Vec<_>>(),
            [
                ("172.18.0.1", 12),
                ("192.168.1.9", 3),
                ("10.0.0.5", 3),
                ("192.168.1.8", 3),
                ("fd00::1", 2),
            ]
        );
    }

    #[test]
    fn the_most_shared_address_is_worth_a_look_in_the_install_s_words() {
        let addresses = find_shared_private_addresses(&[row("172.18.0.1", 12, 3)]);
        let found = shared_visitor_address_findings(&addresses, InstallKind::DockerCompose);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "shared-visitor-addresses");
        assert_eq!(found[0].level, InstallationHealthLevel::Warn);
        assert_eq!(
            found[0].sentence,
            "Multiple users are signing in from the same private proxy address (172.18.0.1), which breaks per-client rate limits and IP allowlists."
        );
        assert!(found[0]
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.contains("TRUSTED_PROXY_HOPS=2 in config.env")));
        let on_kubernetes = shared_visitor_address_findings(&addresses, InstallKind::Kubernetes);
        assert!(on_kubernetes[0]
            .fix_sentence
            .as_deref()
            .is_some_and(|fix| fix.contains("externalTrafficPolicy")));
        assert!(shared_visitor_address_findings(&[], InstallKind::Kubernetes).is_empty());
    }
}
