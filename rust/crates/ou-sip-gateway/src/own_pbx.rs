//! A telephone system on the gateway's own machine.
//!
//! The gateway never calls its own machine for a request, which could reach what listens only
//! there. Where whoever runs it names that machine in `SIP_PBX_HOST`, the telephone system is
//! there, and calls and their sound go to it.

use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};

static IS_ON_THIS_HOST: AtomicBool = AtomicBool::new(false);

/// Whether `host` names the machine itself.
pub(crate) fn is_this_host(host: &str) -> bool {
    let host = host.trim();
    let host = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host)
        .trim_end_matches('.');
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// `SIP_PBX_HOST` names this machine.
pub(crate) fn let_this_host_be_called() {
    IS_ON_THIS_HOST.store(true, Ordering::Relaxed);
}

/// Whether calls may go to this machine. Always in tests, whose telephone systems are on it.
pub(crate) fn may_be_called() -> bool {
    cfg!(any(test, feature = "testkit")) || IS_ON_THIS_HOST.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_names_and_addresses_of_the_machine_itself_are_it() {
        for host in [
            "localhost",
            "LocalHost.",
            "127.0.0.1",
            "127.8.8.8",
            "[::1]",
            " ::1 ",
        ] {
            assert!(is_this_host(host), "{host}");
        }
        for host in [
            "",
            "pbx.example.com",
            "10.0.0.5",
            "0.0.0.0",
            "localhost.example.com",
        ] {
            assert!(!is_this_host(host), "{host}");
        }
    }
}
