//! The names an authority may sign for (`nameConstraints`), held against the host a connection is
//! for.
//!
//! OpenSSL holds the names a certificate gives against them, but not a Common Name with a `*` or
//! of one label, and it takes a `*` for a letter like any other. Mozilla trusts some authorities
//! for a few names alone, which only its list says. Here an authority signs for a host it may sign
//! for, whatever way the certificate names it.

use crate::der;
use crate::error::ChainProblem;
use crate::name::is_for;
use openssl::stack::StackRef;
use openssl::x509::{X509Ref, X509};

/// The DNS names an authority may sign for, all where none is given, and those it may not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Limits {
    permitted: Vec<String>,
    excluded: Vec<String>,
}

impl Limits {
    /// What `constraints`, those inside a `nameConstraints`, say of DNS names. `None` where they
    /// cannot be read.
    pub(crate) fn read(constraints: &[u8]) -> Option<Self> {
        const PERMITTED: u8 = 0xa0;
        const EXCLUDED: u8 = 0xa1;
        /// How many labels under the name the limit begins, which is always 0.
        const MINIMUM: u8 = 0x80;
        /// A DNS name in pieces, which DER has none of.
        const IN_PIECES: u8 = 0xa2;
        let mut limits = Self::default();
        for (kind, trees) in der::parts(constraints)? {
            let names = match kind {
                PERMITTED => &mut limits.permitted,
                EXCLUDED => &mut limits.excluded,
                _ => return None,
            };
            for (tag, tree) in der::parts(trees)? {
                let tree = der::parts(tree).filter(|_| tag == der::LIST)?;
                match tree.as_slice() {
                    [(der::DNS_NAME, name)] | [(der::DNS_NAME, name), (MINIMUM, [0])] => {
                        names.push(String::from_utf8(name.to_vec()).ok()?);
                    }
                    [] | [(der::DNS_NAME | IN_PIECES, _), ..] => return None,
                    // Of another kind of name.
                    _ => {}
                }
            }
        }
        Some(limits)
    }

    /// Those `authority` states itself. `None` where they cannot be read.
    fn of(authority: &X509Ref) -> Option<Vec<Self>> {
        /// The name of the extension (OID), and as it stands in a certificate that has it.
        const NAME_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 30];
        const STATED: &[u8] = &[der::NAME, 3, 0x55, 0x1d, 30];
        let authority = authority.to_der().ok()?;
        if !authority.windows(STATED.len()).any(|part| part == STATED) {
            return Some(Vec::new());
        }
        let said = der::said_in(&authority, NAME_CONSTRAINTS)?;
        let read = said.into_iter().map(|said| match der::parts(said)?[..] {
            [(der::LIST, constraints)] => Self::read(constraints),
            _ => None,
        });
        read.collect()
    }

    /// What is wrong with a certificate for `host`, a DNS name, of an authority with these limits.
    fn problem(&self, host: &str) -> Option<ChainProblem> {
        let holds = |names: &[String]| names.iter().any(|name| holds(name, host));
        if holds(&self.excluded) {
            return Some(ChainProblem::EXCLUDED_NAME);
        }
        let is_left = self.permitted.is_empty() || holds(&self.permitted);
        (!is_left).then_some(ChainProblem::NOT_PERMITTED_NAME)
    }
}

/// Whether `host` is one of the names `limit` stands for: itself and all below it, or only those
/// where it begins with a dot. An empty one stands for all, and some write `*.example.com`.
fn holds(limit: &str, host: &str) -> bool {
    let (limit, host) = (limit.to_ascii_lowercase(), host.to_ascii_lowercase());
    let is_whole = |left: &str| left.is_empty() || left.ends_with('.') || limit.starts_with('.');
    limit.is_empty() || host.strip_suffix(&limit).is_some_and(is_whole) || is_for(&limit, &host)
}

/// What is wrong with a certificate for `host`, a DNS name, by the limits of the authorities in
/// `chain`, which begins with the certificate itself: those they state, and those of `imposed`.
pub(crate) fn problem(
    host: &str,
    chain: &StackRef<X509>,
    imposed: &[(X509, Limits)],
) -> Option<ChainProblem> {
    chain.iter().skip(1).find_map(|authority| {
        let Some(stated) = Limits::of(authority) else {
            return Some(ChainProblem::NOT_PERMITTED_NAME);
        };
        let imposed = imposed.iter().filter(|(root, _)| **root == *authority);
        let mut limits = stated.iter().chain(imposed.map(|(_, limits)| limits));
        limits.find_map(|limits| limits.problem(host))
    })
}

/// The limits Mozilla sets some of the authorities it trusts, `public`.
pub(crate) fn of_public(public: &[X509]) -> Vec<(X509, Limits)> {
    let limited = webpki_roots::TLS_SERVER_ROOTS.iter().filter_map(|anchor| {
        let limits = Limits::read(anchor.name_constraints.as_ref()?)?;
        let is_it = |root: &&X509| {
            let subject = root.subject_name().to_der();
            let key = || root.public_key().and_then(|key| key.public_key_to_der());
            subject.is_ok_and(|subject| subject.ends_with(&anchor.subject))
                && key().is_ok_and(|key| key.ends_with(&anchor.subject_public_key_info))
        };
        Some((public.iter().find(is_it)?.clone(), limits))
    });
    limited.collect()
}

#[cfg(test)]
mod tests {
    use super::{holds, Limits};
    use crate::Roots;

    #[test]
    fn a_name_an_authority_may_sign_for_stands_for_all_below_it() {
        for (limit, host) in [
            ("", "tls.example.com"),
            ("example.com", "example.com"),
            ("Example.com", "a.tls.example.COM"),
            (".example.com", "a.tls.example.com"),
            ("*.example.com", "tls.example.com"),
        ] {
            assert!(holds(limit, host), "{limit} for {host}");
        }
        for (limit, host) in [
            ("example.com", "anexample.com"),
            ("tls.example.com", "example.com"),
            ("example.com.", "tls.example.com"),
            (".example.com", "example.com"),
            ("*.example.com", "example.com"),
            ("*.example.com", "a.tls.example.com"),
        ] {
            assert!(!holds(limit, host), "{limit} for {host}");
        }
    }

    #[test]
    fn what_an_authority_may_sign_for_is_read_or_said_to_be_unreadable() {
        let of = |permitted: &[&str], excluded: &[&str]| {
            let all = |names: &[&str]| names.iter().map(ToString::to_string).collect();
            Some(Limits {
                permitted: all(permitted),
                excluded: all(excluded),
            })
        };
        for (constraints, expected) in [
            (&b""[..], of(&[], &[])),
            (b"\xa0\x07\x30\x05\x82\x03a.b", of(&["a.b"], &[])),
            (b"\xa1\x07\x30\x05\x82\x03a.b", of(&[], &["a.b"])),
            (
                b"\xa0\x0e\x30\x05\x82\x03a.b\x30\x05\x82\x03c.d\xa1\x07\x30\x05\x82\x03e.f",
                of(&["a.b", "c.d"], &["e.f"]),
            ),
            // An address, and a name with its lowest number of labels written out.
            (
                b"\xa0\x0c\x30\x0a\x87\x08\x0a\0\0\0\xff\0\0\0",
                of(&[], &[]),
            ),
            (b"\xa0\x0a\x30\x08\x82\x03a.b\x80\x01\0", of(&["a.b"], &[])),
            // Another number, and one for the most labels.
            (b"\xa0\x0a\x30\x08\x82\x03a.b\x80\x01\x01", None),
            (b"\xa0\x0a\x30\x08\x82\x03a.b\x81\x01\x05", None),
            // A name in pieces, one that is no text, and what is no list of names.
            (b"\xa0\x09\x30\x07\xa2\x05\x16\x03a.b", None),
            (b"\xa0\x05\x30\x03\x82\x01\xff", None),
            (b"\xa0\x02\x30\0", None),
            (b"\xa0\x05\x31\x03\x82\x01a", None),
            (b"\xa2\0", None),
            (b"\xa0\x07\x30", None),
        ] {
            assert_eq!(Limits::read(constraints), expected, "{constraints:x?}");
        }
    }

    /// Mozilla trusts one for names under `.tr` alone.
    #[test]
    fn every_limit_mozilla_sets_an_authority_is_known() {
        let set = (webpki_roots::TLS_SERVER_ROOTS.iter())
            .filter(|authority| authority.name_constraints.is_some())
            .count();
        assert_eq!(Roots::public().limited().len(), set);
    }
}
