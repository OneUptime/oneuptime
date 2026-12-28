//! `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`: the hosts and addresses of its own network an
//! administrator lets webhooks reach, read as Node read it (`PrivateNetworkWebhookConfig`).

use crate::ssrf::AllowlistEntry;

/// What the setting allows, and what of it could not be read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WebhookAllowlist {
    /// The hosts and addresses webhooks may reach.
    pub entries: Vec<AllowlistEntry>,
    /// The entries that are neither a host nor an address, without their scheme, user, port and
    /// path. They allow nothing.
    pub not_understood: Vec<String>,
}

impl WebhookAllowlist {
    /// Reads the setting. Entries stand apart by commas, semicolons or white space, and each may
    /// be a pasted webhook address: only its host counts.
    pub fn read(raw: &str) -> Self {
        let mut read = Self::default();
        let written = raw
            .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';'))
            .filter(|entry| !entry.is_empty());
        for entry in written {
            let host = host_of(entry);
            match entry_of(&host) {
                Some(entry) => read.entries.push(entry),
                None => read.not_understood.push(host),
            }
        }
        read
    }
}

/// The host, address or range an entry names: without a scheme, a user, a port, a path and the
/// dot that ends a full name.
fn host_of(entry: &str) -> String {
    let entry = entry.to_ascii_lowercase();
    let entry = match entry.split_once("://") {
        Some((scheme, rest)) if is_scheme(scheme) => rest,
        _ => &entry,
    };
    let entry = match entry.find(['/', '?', '#']) {
        Some(end) if !is_range(entry) => &entry[..end],
        _ => entry,
    };
    let entry = entry.rsplit_once('@').map_or(entry, |(_, host)| host);
    let host = match entry.strip_prefix('[').and_then(|e| e.split_once(']')) {
        // What follows the bracket is a port, or the length of a range: `[fd00::]/8`.
        Some((address, rest)) => match rest.strip_prefix('/') {
            Some(length) if is_prefix_length(length) => format!("{address}/{length}"),
            _ => address.to_string(),
        },
        None => match entry.split_once(':') {
            Some((host, rest)) if !entry.contains('/') && !rest.contains(':') => host.to_string(),
            _ => entry.to_string(),
        },
    };
    host.trim_end_matches('.').to_string()
}

/// `http`, `https` and the like, before `://`.
fn is_scheme(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_lowercase())
        && text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '+' | '.' | '-'))
}

/// Whether `/` in the entry starts the length of a range, and not a path.
fn is_range(entry: &str) -> bool {
    entry.split_once('/').is_some_and(|(address, length)| {
        !address.is_empty() && !address.contains(['?', '#']) && is_prefix_length(length)
    })
}

fn is_prefix_length(text: &str) -> bool {
    (1..=3).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

/// The entry `host` is, or `None` for one that names no host and no address.
fn entry_of(host: &str) -> Option<AllowlistEntry> {
    let entry = AllowlistEntry::parse(&without_zone(host))?;
    let is_host = match &entry {
        AllowlistEntry::Ipv4Cidr(..) | AllowlistEntry::Ipv6Cidr(..) => true,
        AllowlistEntry::SuffixHost(suffix) => suffix.strip_prefix('.').is_some_and(is_host_name),
        // Digits and dots alone were meant to be an IPv4 address: `10.0.0.256`.
        AllowlistEntry::ExactHost(name) => {
            is_host_name(name) && !name.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        }
    };
    is_host.then_some(entry)
}

/// An IPv6 address without the interface it was written with: `fe80::1%eth0`.
fn without_zone(host: &str) -> String {
    match host.split_once('%') {
        Some((address, zone)) if address.contains(':') => match zone.split_once('/') {
            Some((_, length)) => format!("{address}/{length}"),
            None => address.to_string(),
        },
        _ => host.to_string(),
    }
}

fn is_host_name(name: &str) -> bool {
    name.len() <= 253
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && label.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-')
                })
                && label.bytes().any(|b| b.is_ascii_alphanumeric())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;

    fn allows_host(setting: &str, host: &str) -> bool {
        let list = WebhookAllowlist::read(setting);
        list.entries.iter().any(|entry| entry.matches_host(host))
    }

    fn allows_address(setting: &str, address: &str) -> bool {
        let Ok(address) = address.parse::<IpAddr>() else {
            return false;
        };
        let list = WebhookAllowlist::read(setting);
        list.entries.iter().any(|entry| entry.matches_ip(address))
    }

    /// The cases of Node's own tests of `PrivateNetworkWebhookConfig`.
    #[test]
    fn entries_stand_apart_by_commas_and_white_space() {
        let read =
            WebhookAllowlist::read("a.internal, b.internal\nc.internal   d.internal\t;e.internal");
        assert_eq!(
            read.entries,
            [
                "a.internal",
                "b.internal",
                "c.internal",
                "d.internal",
                "e.internal"
            ]
            .map(|host| AllowlistEntry::ExactHost(host.to_string()))
        );
        assert_eq!(read.not_understood, Vec::<String>::new());
        for nothing in ["", "  ,  , "] {
            assert_eq!(WebhookAllowlist::read(nothing), WebhookAllowlist::default());
        }
    }

    #[test]
    fn what_cannot_be_read_allows_nothing_and_is_kept_to_be_named() {
        let read = WebhookAllowlist::read("good.internal, 10.0.0.0/99, !!! , 999.1.1.1/8");
        assert_eq!(read.entries.len(), 1);
        assert_eq!(read.not_understood, ["10.0.0.0/99", "!!!", "999.1.1.1/8"]);
        for entry in [
            "10.0.0.0/33",
            "fd00::/129",
            "999.999.999.999",
            "10.0.0.256",
            "10.0.0.0.0",
            "host..name",
            "-",
            "___",
            "!!!",
            "???",
            "*.",
            "*..internal",
            "*",
            "a%b.internal",
            "mattermost.internal/24",
        ] {
            let read = WebhookAllowlist::read(entry);
            assert_eq!(read.entries, [], "{entry}");
            assert_eq!(read.not_understood.len(), 1, "{entry}");
        }
        // A pasted address may carry a password or a token: only its host is named.
        let pasted = "https://user:password@10.0.0.256:8065/hooks/token?key=secret";
        assert_eq!(
            WebhookAllowlist::read(pasted).not_understood,
            ["10.0.0.256"]
        );
    }

    #[test]
    fn a_host_is_that_host_and_no_name_near_it() {
        let setting = "mattermost.internal, JIRA.Internal";
        for host in [
            "mattermost.internal",
            "MATTERMOST.INTERNAL",
            "mattermost.internal.",
            "jira.internal",
        ] {
            assert!(allows_host(setting, host), "{host}");
        }
        for host in [
            "notmattermost.internal",
            "evil-mattermost.internal",
            "mattermost.internal.example.com",
            "mattermost-internal",
            "sub.mattermost.internal",
            "internal",
            "",
        ] {
            assert!(!allows_host(setting, host), "{host}");
        }
        assert!(!allows_address(setting, "10.0.0.1"));

        let wildcard = "*.svc.cluster.local";
        for host in ["mattermost.svc.cluster.local", "a.b.svc.cluster.local"] {
            assert!(allows_host(wildcard, host), "{host}");
        }
        for host in [
            "svc.cluster.local",
            "evilsvc.cluster.local",
            "svc.cluster.local.example.com",
        ] {
            assert!(!allows_host(wildcard, host), "{host}");
        }
    }

    #[test]
    fn a_pasted_address_is_its_host() {
        for entry in [
            "https://mattermost.internal/hooks/abc",
            "https://user:password@mattermost.internal:8065/",
            "mattermost.internal:8065",
            "mattermost.internal.",
            "  MatterMost.Internal.  ",
            "mattermost.internal?channel=alerts",
        ] {
            assert!(allows_host(entry, "mattermost.internal"), "{entry}");
            for near in [
                "evil-mattermost.internal",
                "mattermost.internal.example.com",
            ] {
                assert!(!allows_host(entry, near), "{entry}: {near}");
            }
        }
        for entry in [
            "10.20.30.40",
            "10.20.30.40:8065",
            "http://10.20.30.40/hooks/abc",
        ] {
            assert!(allows_address(entry, "10.20.30.40"), "{entry}");
            assert!(!allows_address(entry, "10.20.30.41"), "{entry}");
        }
    }

    #[test]
    fn a_range_is_its_addresses_however_they_are_written() {
        for (setting, inside, outside) in [
            (
                "10.20.0.0/16",
                &["10.20.0.0", "10.20.255.255"][..],
                &["10.19.255.255", "10.21.0.0"][..],
            ),
            ("10.0.0.0/12", &["10.15.255.255"], &["10.16.0.0"]),
            (
                "10.0.0.0/8 192.168.0.0/16",
                &["10.1.2.3", "192.168.1.1"],
                &["172.16.0.1"],
            ),
            // An IPv4 address, as a dual-stack resolver gives it.
            (
                "10.20.0.0/16",
                &["::ffff:10.20.1.1"],
                &["::ffff:10.21.1.1", "fd00::1"],
            ),
            (
                "fd00::1",
                &["fd00::1", "fd00:0:0:0:0:0:0:1"],
                &["fd00::2", "10.0.0.1"],
            ),
            (
                "fd12:3456::/32",
                &["fd12:3456::1", "fd12:3456:ffff::9"],
                &["fd12:3457::1"],
            ),
            ("[fd00::1]:8065", &["fd00::1"], &["fd00::2"]),
            ("[fd12:3456::]/32", &["fd12:3456::9"], &["fd12:3457::9"]),
            ("[fd00::]/8", &["fd00::1"], &["fe80::1"]),
            ("fe80::1%eth0", &["fe80::1"], &["fe80::2"]),
            ("https://10.0.0.0/8", &["10.1.2.3"], &["11.0.0.1"]),
        ] {
            for address in inside {
                assert!(allows_address(setting, address), "{setting}: {address}");
            }
            for address in outside {
                assert!(!allows_address(setting, address), "{setting}: {address}");
            }
            assert!(!allows_host(setting, "mattermost.internal"), "{setting}");
        }
    }
}
