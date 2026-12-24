//! Whose sound a call takes: that of the other end, which names its address in its description
//! (SDP).

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use tokio::time::Instant;

/// How long the named address may be silent before sound from another one of the gateway's own
/// network can be the other end's, or sound from where the other end was before.
const MAY_BE_SILENT_FOR: Duration = Duration::from_secs(1);

/// Where the sound of a call comes from, and where it goes.
#[derive(Debug, Default)]
pub(crate) struct OtherEnd {
    /// The telephone system's address, from which it signals.
    system: Option<IpAddr>,
    /// The address its description names, and since when.
    named: Option<(SocketAddr, Instant)>,
    /// The one its sound really has, when an address translation is on the way. It is learned
    /// once for each address that is named.
    learned: Option<SocketAddr>,
    is_heard: bool,
    /// Those it had before, whose last sound may still be on the way.
    before: Vec<SocketAddr>,
}

/// Whether `ip` is one of a private network, or of this machine.
fn is_private(ip: IpAddr) -> bool {
    let IpAddr::V4(ip) = ip else {
        return false;
    };
    let [first, second, ..] = ip.octets();
    ip.is_private() || ip.is_loopback() || ip.is_link_local() || (first, second & 0xc0) == (100, 64)
}

impl OtherEnd {
    pub(crate) fn signals_from(&mut self, system: Option<IpAddr>) {
        self.system = system;
    }

    /// Its description says that it is at `address`.
    pub(crate) fn is_at(&mut self, address: SocketAddr, now: Instant) {
        if self.named().is_some_and(|named| named == address) {
            return;
        }
        self.before = self.named().into_iter().chain(self.learned).collect();
        self.named = Some((address, now));
        self.learned = None;
        self.is_heard = false;
    }

    pub(crate) fn named(&self) -> Option<SocketAddr> {
        self.named.map(|(address, _)| address)
    }

    /// Whether what came from `from` is its sound. `is_proven` when it is encrypted with its key.
    pub(crate) fn is_from(&mut self, from: SocketAddr, is_proven: bool, now: Instant) -> bool {
        let Some((named, since)) = self.named else {
            return false;
        };
        let is_learned_now = || {
            let is_near = from.ip() == named.ip() || self.system == Some(from.ip());
            !self.is_heard
                && if now.duration_since(since) < MAY_BE_SILENT_FOR {
                    is_near && !self.before.contains(&from)
                } else {
                    is_near || is_private(from.ip())
                }
        };
        if from == named {
            self.learned = None;
        } else if self.learned != Some(from) {
            if !is_proven && !is_learned_now() {
                return false;
            }
            self.learned = Some(from);
        }
        self.is_heard = true;
        true
    }

    /// Whether it is at `address`, or was before it named another one.
    pub(crate) fn knows(&self, address: SocketAddr) -> bool {
        self.named() == Some(address)
            || self.learned == Some(address)
            || self.before.contains(&address)
    }

    /// Where its sound goes: to the address it named, unless that is one of a private network
    /// which it is heard from outside of.
    pub(crate) fn hears_at(&self) -> Option<SocketAddr> {
        let named = self.named()?;
        let outside = self
            .learned
            .filter(|learned| is_private(named.ip()) && !is_private(learned.ip()));
        Some(outside.unwrap_or(named))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const LATER: Duration = Duration::from_secs(2);

    /// One whose telephone system signals from 192.0.2.10, at `named` since `now`.
    fn at(named: &str, now: Instant) -> Result<OtherEnd, Box<dyn std::error::Error>> {
        let mut end = OtherEnd::default();
        end.signals_from(Some("192.0.2.10".parse()?));
        end.is_at(named.parse()?, now);
        Ok(end)
    }

    #[test]
    fn its_sound_is_what_comes_from_the_address_it_named() -> TestResult {
        let now = Instant::now();
        assert!(!OtherEnd::default().is_from("198.51.100.7:4000".parse()?, true, now));

        let mut end = at("198.51.100.7:4000", now)?;
        assert!(end.is_from("198.51.100.7:4000".parse()?, false, now));
        for other in ["198.51.100.7:4002", "192.0.2.10:4000", "10.0.0.8:4000"] {
            assert!(!end.is_from(other.parse()?, false, now + LATER), "{other}");
        }
        assert_eq!(end.hears_at(), Some("198.51.100.7:4000".parse()?));
        Ok(())
    }

    #[test]
    fn behind_an_address_translation_its_address_is_learned_once() -> TestResult {
        let now = Instant::now();
        // The telephone system is behind one: it is heard from where it signals.
        let mut end = at("10.1.1.5:4000", now)?;
        assert!(!end.is_from("203.0.113.9:7000".parse()?, false, now + LATER));
        assert!(end.is_from("192.0.2.10:61000".parse()?, false, now));
        assert!(end.is_from("192.0.2.10:61000".parse()?, false, now));
        assert!(!end.is_from("192.0.2.10:61002".parse()?, false, now));
        assert_eq!(end.hears_at(), Some("192.0.2.10:61000".parse()?));
        // The address it named is its address in any case.
        assert!(end.is_from("10.1.1.5:4000".parse()?, false, now));
        assert!(!end.is_from("192.0.2.10:61000".parse()?, false, now));

        // The gateway is behind one: everything comes from an address of its own network.
        let mut end = at("198.51.100.7:4000", now)?;
        assert!(!end.is_from("172.17.0.1:50000".parse()?, false, now));
        assert!(end.is_from("172.17.0.1:50000".parse()?, false, now + LATER));
        assert!(!end.is_from("172.17.0.1:50002".parse()?, false, now + LATER));
        assert_eq!(end.hears_at(), Some("198.51.100.7:4000".parse()?));
        Ok(())
    }

    #[test]
    fn an_address_it_names_anew_replaces_the_one_before() -> TestResult {
        let now = Instant::now();
        let mut end = at("10.1.1.5:4000", now)?;
        assert!(end.is_from("192.0.2.10:61000".parse()?, false, now));
        // Named again, it is the same one.
        end.is_at("10.1.1.5:4000".parse()?, now);
        assert!(!end.is_from("192.0.2.10:61002".parse()?, false, now));
        assert!(end.is_from("192.0.2.10:61000".parse()?, false, now));

        // The last sound of the one before is not that of the new one.
        end.is_at("198.51.100.7:4000".parse()?, now);
        assert!(!end.is_from("192.0.2.10:61000".parse()?, false, now));
        assert!(end.is_from("198.51.100.7:4000".parse()?, false, now));
        assert!(!end.is_from("192.0.2.10:61000".parse()?, false, now));
        assert!(end.knows("192.0.2.10:61000".parse()?));
        assert!(end.knows("198.51.100.7:4000".parse()?));
        assert!(!end.knows("192.0.2.10:61002".parse()?));
        assert_eq!(end.hears_at(), Some("198.51.100.7:4000".parse()?));

        // It named itself differently, and speaks from where it did.
        end.is_at("198.51.100.7:4002".parse()?, now);
        assert!(!end.is_from("198.51.100.7:4000".parse()?, false, now));
        assert!(end.is_from("198.51.100.7:4000".parse()?, false, now + LATER));
        Ok(())
    }

    #[test]
    fn what_is_encrypted_with_its_key_is_its_sound() -> TestResult {
        let now = Instant::now();
        let mut end = at("198.51.100.7:4000", now)?;
        assert!(end.is_from("198.51.100.7:4000".parse()?, true, now));
        assert!(end.is_from("203.0.113.9:7000".parse()?, true, now));
        assert!(!end.is_from("203.0.113.9:7002".parse()?, false, now));
        Ok(())
    }
}
