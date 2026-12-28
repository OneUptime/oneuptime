//! The SNMPv3 traps and informs that the probe refused, for its page in OneUptime: which device
//! sent them, as which user and what was wrong (Node:
//! `packages/Probe/Utils/Snmp/V3/SnmpTrapRefusals.ts`). They are counted together by sender,
//! reason and user, so a scan of the port neither fills the memory nor the page.

use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use serde_json::{json, Value};
use std::collections::HashMap;

/// The most refusals counted apart: past it, the one seen longest ago is forgotten
/// (`MAX_TRACKED_REFUSALS`).
const MAX_COUNTED: usize = 500;
/// The most that a report names, the latest first (`MAX_REPORTED_SNMP_TRAP_REFUSALS`).
const MAX_REPORTED: usize = 50;
/// How long after its last trap a refusal is still reported (`SNMP_TRAP_REFUSAL_RETENTION_MS`).
const REPORTED_FOR: TimeDelta = TimeDelta::days(1);

/// What was wrong with a message: the errors of the User-based Security Model, in the order of
/// their `usmStats` counters (RFC 3414 section 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum RefusalReason {
    UnsupportedSecurityLevel = 1,
    NotInTimeWindow,
    UnknownUser,
    UnknownEngineId,
    WrongDigest,
    DecryptionError,
}

impl RefusalReason {
    /// Its name in the report (`SnmpTrapRefusalReason`).
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::UnsupportedSecurityLevel => "unsupportedSecurityLevel",
            Self::NotInTimeWindow => "notInTimeWindow",
            Self::UnknownUser => "unknownUser",
            Self::UnknownEngineId => "unknownEngineId",
            Self::WrongDigest => "wrongDigest",
            Self::DecryptionError => "decryptionError",
        }
    }

    /// The counter that a Report names it with.
    pub(super) fn counter_oid(self) -> String {
        format!("1.3.6.1.6.3.15.1.1.{}.0", self as u8)
    }
}

#[derive(Debug)]
struct Refusal {
    count: u64,
    first_seen_at: DateTime<Utc>,
    last_seen_at: DateTime<Utc>,
}

/// The refusals of the last day.
#[derive(Debug, Default)]
pub(crate) struct Refusals {
    /// By the sender's address, the reason and the user it named.
    counted: HashMap<(String, RefusalReason, String), Refusal>,
}

impl Refusals {
    /// Counts one. True for the first of its sender, reason and user.
    pub(super) fn count(
        &mut self,
        sender: &str,
        reason: RefusalReason,
        user_name: &str,
        at: DateTime<Utc>,
    ) -> bool {
        let of = (sender.to_string(), reason, user_name.to_string());
        if let Some(known) = self.counted.get_mut(&of) {
            known.count = known.count.saturating_add(1);
            known.last_seen_at = at;
            return false;
        }
        if self.counted.len() >= MAX_COUNTED {
            let oldest = self
                .counted
                .iter()
                .min_by_key(|(_, refusal)| refusal.last_seen_at);
            if let Some(oldest) = oldest.map(|(of, _)| of.clone()) {
                self.counted.remove(&oldest);
            }
        }
        self.counted.insert(
            of,
            Refusal {
                count: 1,
                first_seen_at: at,
                last_seen_at: at,
            },
        );
        true
    }

    /// A message of this sender and this user was taken: what was wrong before is put right.
    pub(super) fn put_right(&mut self, sender: &str, user_name: &str) {
        self.counted
            .retain(|(address, _, user), _| address != sender || user != user_name);
    }

    /// The refusals as a report names them, the latest first.
    pub(crate) fn reported(&mut self, now: DateTime<Utc>) -> Vec<Value> {
        self.counted
            .retain(|_, refusal| now - refusal.last_seen_at <= REPORTED_FOR);
        let mut refusals: Vec<_> = self.counted.iter().collect();
        refusals.sort_by(|(of, a), (of_other, b)| {
            let latest_first = b.last_seen_at.cmp(&a.last_seen_at);
            latest_first.then_with(|| (&of.0, &of.2).cmp(&(&of_other.0, &of_other.2)))
        });
        refusals
            .into_iter()
            .take(MAX_REPORTED)
            .map(|((sender, reason, user_name), refusal)| {
                json!({
                    "sourceAddress": sender,
                    "reason": reason.name(),
                    "userName": user_name,
                    "count": refusal.count,
                    "firstSeenAt": written(refusal.first_seen_at),
                    "lastSeenAt": written(refusal.last_seen_at),
                })
            })
            .collect()
    }
}

/// A time as JavaScript's `toISOString` writes it.
pub(crate) fn written(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_790_000_000 + seconds, 0).unwrap_or_default()
    }

    #[test]
    fn refusals_are_counted_by_sender_reason_and_user_until_they_are_put_right() {
        let mut refusals = Refusals::default();
        let wrong_key = RefusalReason::WrongDigest;
        assert!(refusals.count("192.0.2.10", wrong_key, "netops", at(0)));
        assert!(!refusals.count("192.0.2.10", wrong_key, "netops", at(5)));
        assert!(refusals.count("192.0.2.10", RefusalReason::UnknownUser, "guest", at(3)));
        assert!(refusals.count("192.0.2.11", wrong_key, "netops", at(4)));

        let reported = refusals.reported(at(10));
        assert_eq!(
            reported.first(),
            Some(&json!({
                "sourceAddress": "192.0.2.10",
                "reason": "wrongDigest",
                "userName": "netops",
                "count": 2,
                "firstSeenAt": "2026-09-21T14:13:20.000Z",
                "lastSeenAt": "2026-09-21T14:13:25.000Z",
            }))
        );
        assert_eq!(reported.len(), 3);

        refusals.put_right("192.0.2.10", "netops");
        let left: Vec<Value> = refusals.reported(at(10));
        let left: Vec<_> = left
            .iter()
            .map(|one| (&one["sourceAddress"], &one["userName"]))
            .collect();
        assert_eq!(
            left,
            [
                (&json!("192.0.2.11"), &json!("netops")),
                (&json!("192.0.2.10"), &json!("guest"))
            ]
        );
    }

    #[test]
    fn the_latest_refusals_of_a_day_are_kept_and_reported() {
        let mut refusals = Refusals::default();
        for number in 0..=MAX_COUNTED as i64 {
            let sender = format!("host-{number}");
            refusals.count(&sender, RefusalReason::UnknownUser, "guest", at(number));
        }
        assert_eq!(refusals.counted.len(), MAX_COUNTED);
        let reported = refusals.reported(at(500));
        assert_eq!(reported.len(), MAX_REPORTED);
        assert_eq!(reported[0]["sourceAddress"], "host-500");
        let of_the_first = (
            "host-0".to_string(),
            RefusalReason::UnknownUser,
            "guest".to_string(),
        );
        assert!(!refusals.counted.contains_key(&of_the_first));

        let a_day = REPORTED_FOR.num_seconds();
        assert_eq!(refusals.reported(at(500 + a_day)).len(), 1);
        assert!(refusals.reported(at(501 + a_day)).is_empty());
        assert!(refusals.counted.is_empty());
    }
}
