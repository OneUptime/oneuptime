//! Behaviour pinned to the Node code each middleware ports, and the edges the
//! broad suite in `security_suite.rs` does not reach.

use ou_security::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// `normalizeIpCandidate` (`ClientIp.ts`) answers `null` for anything that is not
/// an IP literal; it never throws, whatever the candidate holds.
#[test]
fn a_candidate_with_text_after_an_ffff_prefix_is_refused_not_a_panic() -> TestResult {
    // "é" is two bytes, so byte 7 falls inside it.
    for candidate in ["::ffffé1", "::fffféé", "\"::ffffé\""] {
        let outcome = std::panic::catch_unwind(|| normalize_ip_candidate(Some(candidate)));
        assert_eq!(outcome.ok(), Some(None), "{candidate:?}");
    }
    // The prefix is still taken off a mapped IPv4 address, in any case.
    assert_eq!(
        normalize_ip_candidate(Some("::FFFF:203.0.113.7")).as_deref(),
        Some("203.0.113.7")
    );
    // An `::ffff:` address that is not a dotted quad stays the IPv6 address it is.
    assert_eq!(
        normalize_ip_candidate(Some("::ffff:abcd")).as_deref(),
        Some("::ffff:abcd")
    );
    Ok(())
}
