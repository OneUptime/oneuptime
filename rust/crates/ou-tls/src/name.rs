//! The host a connection is for, and whether a certificate names it, by the rules Node had
//! (`tls.checkServerIdentity`). OpenSSL's own are others: it does not take `*.example.com` for
//! `my_app.example.com`.

use crate::der;
use crate::error::TlsError;
use openssl::nid::Nid;
use openssl::x509::{GeneralNameRef, X509Ref};
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use thiserror::Error;

/// The longest name a TLS client can ask for.
const LONGEST: usize = 255;

/// The host a server's certificate has to name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Host {
    /// A DNS name, without the dot at its end.
    Dns(String),
    Ip(IpAddr),
}

impl Host {
    /// `text` as a host: an address (also in brackets, also with a zone) or a DNS name, whose
    /// letters beyond ASCII are encoded (`xn--`), as they are in every URL.
    pub(crate) fn read(text: &str) -> Result<Self, TlsError> {
        let bare = text
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
            .unwrap_or(text);
        let address = bare.split_once('%').map_or(bare, |(address, _)| address);
        if let Ok(ip) = address.parse() {
            return Ok(Self::Ip(ip));
        }
        let name = text.strip_suffix('.').unwrap_or(text);
        // What ends a host in a URL is no part of one.
        let is_foreign = |c: char| !c.is_ascii_graphic() || "#%*/:<>?@[\\]^|".contains(c);
        // One that ends in a number is an address, written as only some would read it (`127.1`).
        let is_number = |label: &str| label.chars().all(|c| c.is_ascii_digit());
        let is_name = name.len() <= LONGEST
            && !name.contains(is_foreign)
            && name.split('.').all(|label| !label.is_empty())
            && !name.rsplit('.').next().is_some_and(is_number);
        match is_name {
            true => Ok(Self::Dns(name.to_string())),
            false => Err(TlsError::NoName(text.to_string())),
        }
    }
}

impl fmt::Display for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Dns(name) => f.write_str(name),
            Self::Ip(ip) => ip.fmt(f),
        }
    }
}

/// A certificate that does not name the host it was asked for, in the words of Node's
/// `tls.checkServerIdentity`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("Hostname/IP does not match certificate's altnames: {reason}")]
pub struct NameMismatch {
    reason: String,
}

impl NameMismatch {
    /// Node's code for it.
    pub const CODE: &'static str = "ERR_TLS_CERT_ALTNAME_INVALID";

    /// Why `certificate` does not name `host`, if it does not.
    pub(crate) fn between(host: &Host, certificate: Option<&X509Ref>) -> Option<Self> {
        let names = certificate.map(names).unwrap_or_default();
        let reason = match host {
            Host::Ip(ip) => {
                let address = |name: &Name| match name {
                    Name::Ip(ip) => Some(*ip),
                    _ => None,
                };
                let ips: Vec<IpAddr> = names.iter().filter_map(address).collect();
                if ips.contains(ip) {
                    return None;
                }
                format!("IP: {ip} is not in the cert's list: {}", listed(&ips))
            }
            Host::Dns(host) if gives_a_dns_name(certificate, &names) => {
                let is_it = |name: &Name| matches!(name, Name::Dns(name) if is_for(name, host));
                if names.iter().any(is_it) {
                    return None;
                }
                let names = listed(&names);
                format!("Host: {host}. is not in the cert's altnames: {names}")
            }
            // The Common Name counts only where no DNS name is given.
            Host::Dns(host) => {
                let common = certificate.map(common_names).unwrap_or_default();
                if common.iter().any(|name| is_for(name, host)) {
                    return None;
                }
                let common: Vec<String> = common.iter().map(|name| plain(name)).collect();
                match common.is_empty() {
                    true => "Cert does not contain a DNS name".to_string(),
                    false => format!("Host: {host}. is not cert's CN: {}", common.join(",")),
                }
            }
        };
        Some(Self { reason })
    }
}

/// Whether `name`, one of a certificate's, stands for the DNS name `host`. A `*` stands for any
/// part of the first label, but not in a name of two labels (`*.com`).
pub(crate) fn is_for(name: &str, host: &str) -> bool {
    let (name, host) = (name.to_ascii_lowercase(), host.to_ascii_lowercase());
    if name == host {
        return true;
    }
    let (Some((pattern, zone)), Some((label, rest))) = (name.split_once('.'), host.split_once('.'))
    else {
        return false;
    };
    let Some((before, after)) = pattern.split_once('*') else {
        return false;
    };
    // A label of another alphabet is encoded (`xn--`), and part of a code stands for nothing.
    let may_stand_for_more =
        zone.contains('.') && !after.contains('*') && !pattern.contains("xn--");
    may_stand_for_more
        && zone == rest
        && (label.strip_prefix(before)).is_some_and(|left| left.ends_with(after))
}

/// A name of a certificate's `subjectAltName`.
#[derive(Debug)]
enum Name {
    /// As the certificate has it.
    Dns(String),
    Ip(IpAddr),
    /// Another kind, as OpenSSL lists it.
    Other(String),
    /// Another kind, or a DNS name that is no text.
    Unknown,
}

impl Name {
    fn read(name: &GeneralNameRef) -> Self {
        if let Some(dns) = name.dnsname() {
            return Self::Dns(dns.to_string());
        }
        if let Some(ip) = name.ipaddress() {
            let invalid = || Self::Other("IP Address:<invalid>".to_string());
            return address(ip).map_or_else(invalid, Self::Ip);
        }
        match (name.uri(), name.email(), name.directory_name()) {
            (Some(uri), ..) => Self::Other(format!("URI:{}", plain(uri))),
            (_, Some(email), _) => Self::Other(format!("email:{}", plain(email))),
            (.., Some(name)) => Self::Other(format!("DirName:{name:?}")),
            _ => Self::Unknown,
        }
    }
}

impl fmt::Display for Name {
    /// As OpenSSL lists it, which writes an IPv6 address in full.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Dns(name) => write!(f, "DNS:{}", plain(name)),
            Self::Ip(IpAddr::V4(ip)) => write!(f, "IP Address:{ip}"),
            Self::Ip(IpAddr::V6(ip)) => {
                let groups: Vec<String> = ip.segments().iter().map(|g| format!("{g:X}")).collect();
                write!(f, "IP Address:{}", groups.join(":"))
            }
            Self::Other(words) => f.write_str(words),
            Self::Unknown => f.write_str("othername:<unsupported>"),
        }
    }
}

fn names(certificate: &X509Ref) -> Vec<Name> {
    certificate
        .subject_alt_names()
        .map(|names| names.iter().map(Name::read).collect())
        .unwrap_or_default()
}

/// Whether there is a DNS name among `names`, those of `certificate`. One that is no text counts
/// as well: it is what OpenSSL held against the names the authority may sign for, in place of
/// the Common Name.
fn gives_a_dns_name(certificate: Option<&X509Ref>, names: &[Name]) -> bool {
    if names.iter().any(|name| matches!(name, Name::Dns(_))) {
        return true;
    }
    // What an unknown one is, only the certificate as it was sent says.
    names.iter().any(|name| matches!(name, Name::Unknown))
        && certificate
            .and_then(|certificate| certificate.to_der().ok())
            .is_none_or(|certificate| der::gives_a_dns_name(&certificate))
}

fn common_names(certificate: &X509Ref) -> Vec<String> {
    certificate
        .subject_name()
        .entries_by_nid(Nid::COMMONNAME)
        .filter_map(|entry| entry.data().to_string().ok())
        .collect()
}

fn listed(names: &[impl ToString]) -> String {
    let names: Vec<String> = names.iter().map(ToString::to_string).collect();
    names.join(", ")
}

/// `name` as people are shown it: in quotes, as Node put it, where it holds what reads as the
/// end of a name.
fn plain(name: &str) -> String {
    let ends = |c: char| c.is_control() || c == ',' || c == '"';
    match name.contains(ends) {
        true => format!("{name:?}"),
        false => name.to_string(),
    }
}

/// The address a certificate holds as 4 or 16 bytes.
fn address(bytes: &[u8]) -> Option<IpAddr> {
    let v4 = <[u8; 4]>::try_from(bytes).map(|octets| IpAddr::V4(Ipv4Addr::from(octets)));
    let v6 = <[u8; 16]>::try_from(bytes).map(|octets| IpAddr::V6(Ipv6Addr::from(octets)));
    v4.or(v6).ok()
}

#[cfg(test)]
mod tests {
    use super::{is_for, Host};

    /// Node's verdicts. It was asked about 290,000 pairs, and took none that is refused here but
    /// those said below.
    #[test]
    fn names_are_compared_as_node_compared_them() {
        for (name, host) in [
            ("tls.example.com", "tls.example.com"),
            ("TLS.example.COM", "tls.Example.com"),
            ("db", "db"),
            ("*.example.com", "tls.example.com"),
            ("*.example.com", "my_app.example.com"),
            ("*.example.com", "-a.example.com"),
            ("*.example.com", "xn--a.example.com"),
            ("*.xn--a.com", "tls.xn--a.com"),
            ("t*.example.com", "tls.example.com"),
            ("*S.example.com", "tls.example.com"),
            ("t*s.example.com", "tls.example.com"),
            ("t*s.example.com", "ts.example.com"),
            ("xn--a.example.com", "XN--A.example.com"),
        ] {
            assert!(is_for(name, host), "{name} for {host}");
        }
        for (name, host) in [
            ("", "db"),
            ("*", "db"),
            ("example.com", "tls.example.com"),
            ("tls.example.com", "example.com"),
            ("tls.example.com", "tls.example.org"),
            ("*.example.com", "example.com"),
            ("*.example.com", "a.tls.example.com"),
            ("*.com", "example.com"),
            ("t*t.example.com", "t.example.com"),
            ("**.example.com", "tls.example.com"),
            ("*l*.example.com", "tls.example.com"),
            ("xn--*.example.com", "xn--a.example.com"),
            ("tls.*.com", "tls.example.com"),
            ("*.*.com", "tls.example.com"),
            // Node took a name with a dot at its end. OpenSSL does not hold such a one against
            // the names its authority may sign for.
            ("tls.example.com.", "tls.example.com"),
            ("*.example.com.", "tls.example.com"),
        ] {
            assert!(!is_for(name, host), "{name} for {host}");
        }
    }

    #[test]
    fn a_host_is_a_name_or_an_address() {
        for (text, expected) in [
            ("tls.example.com.", "tls.example.com"),
            ("My_App-1.example.com", "My_App-1.example.com"),
            ("1.example.com", "1.example.com"),
            ("db", "db"),
            ("127.0.0.1", "127.0.0.1"),
            ("::1", "::1"),
            ("[::1]", "::1"),
            ("fe80::1%eth0", "fe80::1"),
        ] {
            let host = Host::read(text).map(|host| host.to_string());
            assert_eq!(host.unwrap_or_default(), expected, "{text}");
        }
        let long = format!("{}.example.com", "a".repeat(255));
        for text in [
            "",
            ".",
            ".example.com",
            "a..example.com",
            "a b.example.com",
            "a\0b.example.com",
            "a/b.example.com",
            "[tls.example.com]",
            "tls.example.com:443",
            "*.example.com",
            "m\u{fc}nchen.example.com",
            "127.1",
            &long,
        ] {
            assert!(Host::read(text).is_err(), "{text:?}");
        }
    }
}
