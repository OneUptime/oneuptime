//! The informs taken lately. A device sends an inform again when the acknowledgement got lost:
//! the copy is acknowledged too and not recorded a second time (Node:
//! `packages/Probe/Utils/Snmp/V3/RecentInforms.ts`).

use crate::wire::SnmpTrapVarbind;
use chrono::{DateTime, TimeDelta, Utc};
use sha2::{Digest, Sha256};
use std::collections::{HashSet, VecDeque};

/// How long an inform is known (`INFORM_RETRY_WINDOW_MS`).
const KNOWN_FOR: TimeDelta = TimeDelta::minutes(2);
/// The most that are known: past it, the first of them is forgotten (`MAX_INFORMS`).
const MAX_KNOWN: usize = 10_000;

/// The informs of the last two minutes, by a hash of what they say.
#[derive(Debug, Default)]
pub(super) struct RecentInforms {
    known: HashSet<[u8; 32]>,
    in_order: VecDeque<(DateTime<Utc>, [u8; 32])>,
}

impl RecentInforms {
    /// True for an inform that is not known: it is to be forwarded. `sender` is the device, the
    /// version, and the user or the community that it sends as.
    pub(super) fn is_new(
        &mut self,
        sender: [&str; 3],
        request_id: i64,
        varbinds: &[SnmpTrapVarbind],
        now: DateTime<Utc>,
    ) -> bool {
        while let Some((taken_at, inform)) = self.in_order.front() {
            if now - *taken_at < KNOWN_FOR && self.in_order.len() < MAX_KNOWN {
                break;
            }
            self.known.remove(inform);
            self.in_order.pop_front();
        }
        let mut inform = Sha256::new();
        let texts = varbinds
            .iter()
            .flat_map(|varbind| [&varbind.oid, &varbind.value]);
        for text in sender.into_iter().chain(texts.map(String::as_str)) {
            inform.update((text.len() as u64).to_be_bytes());
            inform.update(text);
        }
        inform.update(request_id.to_be_bytes());
        let inform = inform.finalize().into();
        let is_new = self.known.insert(inform);
        if is_new {
            self.in_order.push_back((now, inform));
        }
        is_new
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_inform_sent_again_is_known_for_two_minutes() {
        let mut informs = RecentInforms::default();
        let at = |seconds: i64| DateTime::from_timestamp(seconds, 0).unwrap_or_default();
        let port = |number: &str| {
            [SnmpTrapVarbind {
                oid: "1.3.6.1.2.1.2.2.1.1".to_string(),
                value: number.to_string(),
            }]
        };
        let device = ["192.0.2.10", "3", "netops"];
        assert!(informs.is_new(device, 7, &port("1"), at(0)));
        assert!(!informs.is_new(device, 7, &port("1"), at(119)));
        // Another request, another port, another sender.
        assert!(informs.is_new(device, 8, &port("1"), at(119)));
        assert!(informs.is_new(device, 7, &port("2"), at(119)));
        assert!(informs.is_new(["192.0.2.10", "2c", "netops"], 7, &port("1"), at(119)));
        assert!(informs.is_new(device, 7, &port("1"), at(120)));

        for request_id in 0..MAX_KNOWN as i64 + 5 {
            informs.is_new(device, 100 + request_id, &[], at(121));
        }
        assert_eq!(informs.in_order.len(), MAX_KNOWN);
        assert_eq!(informs.known.len(), MAX_KNOWN);
    }
}
