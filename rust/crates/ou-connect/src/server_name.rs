//! The host a connection is for, and whether a certificate names it, by the rules Node had
//! (`tls.checkServerIdentity`), whichever library makes the connection. The libraries' own are
//! others: OpenSSL does not take `*.example.com` for `my_app.example.com`, and rustls reads no
//! Common Name.

use std::error::Error;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// The longest name a TLS client can ask for.
const LONGEST: usize = 255;

/// The host a server's certificate has to name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Host {
    /// A DNS name, without the dot at its end.
    Dns(String),
    Ip(IpAddr),
}

impl Host {
    /// `text` as a host: an address (also in brackets, also with a zone) or a DNS name, whose
    /// letters beyond ASCII are encoded (`xn--`), as they are in every URL. `None` where it is
    /// neither, so that no certificate can name it.
    pub fn read(text: &str) -> Option<Self> {
        let bare = text
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
            .unwrap_or(text);
        let address = bare.split_once('%').map_or(bare, |(address, _)| address);
        if let Ok(ip) = address.parse() {
            return Some(Self::Ip(ip));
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
        is_name.then(|| Self::Dns(name.to_string()))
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

/// A name of a certificate's `subjectAltName`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AltName {
    /// As the certificate has it.
    Dns(String),
    Ip(IpAddr),
    /// Another kind, as OpenSSL lists it.
    Other(String),
}

impl AltName {
    /// The address a certificate holds as 4 or 16 bytes.
    pub fn of_address(bytes: &[u8]) -> Self {
        let v4 = <[u8; 4]>::try_from(bytes).map(|octets| IpAddr::V4(Ipv4Addr::from(octets)));
        let v6 = <[u8; 16]>::try_from(bytes).map(|octets| IpAddr::V6(Ipv6Addr::from(octets)));
        let invalid = |_| Self::Other("IP Address:<invalid>".to_string());
        v4.or(v6).map_or_else(invalid, Self::Ip)
    }

    /// One of a kind that has text, `kind` being OpenSSL's word for it.
    pub fn of_text(kind: &str, text: &str) -> Self {
        Self::Other(format!("{kind}:{}", plain(text)))
    }

    /// One that nothing is known of.
    pub fn unknown() -> Self {
        Self::Other("othername:<unsupported>".to_string())
    }
}

impl fmt::Display for AltName {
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
        }
    }
}

/// The names a certificate gives its server.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CertificateNames {
    /// Those of its `subjectAltName`.
    pub alternative: Vec<AltName>,
    /// Whether there is a DNS name among them, be it text or not.
    pub has_dns: bool,
    /// The Common Names of its subject.
    pub common: Vec<String>,
}

/// A certificate that does not name the host it was asked for, in the words of Node's
/// `tls.checkServerIdentity`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameMismatch {
    host: Host,
    reason: String,
    lists_no_names: bool,
}

impl fmt::Display for NameMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let reason = &self.reason;
        write!(
            f,
            "Hostname/IP does not match certificate's altnames: {reason}"
        )
    }
}

impl Error for NameMismatch {}

impl NameMismatch {
    /// Node's code for it.
    pub const CODE: &'static str = "ERR_TLS_CERT_ALTNAME_INVALID";

    /// Why a certificate with `names` does not name `host`, if it does not. The Common Name
    /// counts only where no DNS name is given, and never for an address.
    pub fn between(host: &Host, names: &CertificateNames) -> Option<Self> {
        let listed = names.alternative.iter();
        let reason = match host {
            Host::Ip(ip) => {
                let address = |name: &AltName| match name {
                    AltName::Ip(ip) => Some(*ip),
                    _ => None,
                };
                let ips: Vec<IpAddr> = listed.filter_map(address).collect();
                if ips.contains(ip) {
                    return None;
                }
                format!("IP: {ip} is not in the cert's list: {}", joined(&ips))
            }
            Host::Dns(host) if names.has_dns => {
                let is_it =
                    |name: &AltName| matches!(name, AltName::Dns(name) if is_for(name, host));
                if names.alternative.iter().any(is_it) {
                    return None;
                }
                let names = joined(&names.alternative);
                format!("Host: {host}. is not in the cert's altnames: {names}")
            }
            Host::Dns(host) => {
                if names.common.iter().any(|name| is_for(name, host)) {
                    return None;
                }
                let common: Vec<String> = names.common.iter().map(|name| plain(name)).collect();
                match common.is_empty() {
                    true => "Cert does not contain a DNS name".to_string(),
                    false => format!("Host: {host}. is not cert's CN: {}", common.join(",")),
                }
            }
        };
        Some(Self {
            host: host.clone(),
            reason,
            lists_no_names: names.alternative.is_empty() && !names.has_dns,
        })
    }

    /// What the certificate's `subjectAltName` would have to hold, as the command `openssl`
    /// takes it.
    pub fn wanted(&self) -> String {
        match &self.host {
            Host::Dns(name) => format!("DNS:{name}"),
            Host::Ip(ip) => format!("IP:{ip}"),
        }
    }

    /// Whether the certificate has no `subjectAltName`, where the names of its hosts belong.
    pub fn lists_no_names(&self) -> bool {
        self.lists_no_names
    }
}

/// Whether `name`, one of a certificate's, stands for the DNS name `host`. A `*` stands for any
/// part of the first label, but not in a name of two labels (`*.com`).
pub fn is_for(name: &str, host: &str) -> bool {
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

fn joined(names: &[impl ToString]) -> String {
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

#[cfg(test)]
mod tests {
    use super::{is_for, AltName, CertificateNames, Host, NameMismatch};
    use std::slice::from_ref;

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
            assert_eq!(Host::read(text), None, "{text:?}");
        }
    }

    /// Which names count, and Node's words where none is the host's.
    #[test]
    fn a_certificate_names_its_host_as_node_read_it() -> Result<(), &'static str> {
        let dns = |name: &str| AltName::Dns(name.to_string());
        let address = AltName::of_address(&[10, 0, 0, 7]);
        let names = |alternative: &[AltName], common: &[&str]| CertificateNames {
            alternative: alternative.to_vec(),
            has_dns: (alternative.iter()).any(|name| matches!(name, AltName::Dns(_))),
            common: common.iter().map(ToString::to_string).collect(),
        };
        let told = |host: &str, names: &CertificateNames| {
            let mismatch = NameMismatch::between(&Host::read(host)?, names);
            Some(mismatch.map_or_else(String::new, |mismatch| mismatch.reason))
        };
        for (host, names, expected) in [
            ("db.example.com", names(&[dns("*.example.com")], &[]), ""),
            ("db.example.com", names(&[], &["db.example.com"]), ""),
            // An address among the names leaves the Common Name its place.
            (
                "db.example.com",
                names(from_ref(&address), &["db.example.com"]),
                "",
            ),
            ("10.0.0.7", names(from_ref(&address), &[]), ""),
            (
                "db.example.com",
                names(&[dns("other"), address.clone()], &["db.example.com"]),
                "Host: db.example.com. is not in the cert's altnames: DNS:other, IP Address:10.0.0.7",
            ),
            (
                "db.example.com",
                names(&[], &["MySQL_Server_8.0.36_Auto_Generated_Server_Certificate"]),
                "Host: db.example.com. is not cert's CN: \
                 MySQL_Server_8.0.36_Auto_Generated_Server_Certificate",
            ),
            (
                "db.example.com",
                names(&[], &[]),
                "Cert does not contain a DNS name",
            ),
            // A Common Name is no address.
            (
                "10.0.0.7",
                names(&[], &["10.0.0.7"]),
                "IP: 10.0.0.7 is not in the cert's list: ",
            ),
        ] {
            assert_eq!(told(host, &names).as_deref(), Some(expected), "{host}");
        }
        for (names, lists_none) in [
            (names(&[], &[]), true),
            (names(&[], &["other"]), true),
            (names(&[dns("other")], &[]), false),
            (names(from_ref(&address), &["other"]), false),
        ] {
            let host = Host::read("db.example.com").ok_or("it is a host")?;
            let mismatch = NameMismatch::between(&host, &names).ok_or("it is another")?;
            assert_eq!(mismatch.lists_no_names(), lists_none, "{names:?}");
            assert_eq!(mismatch.wanted(), "DNS:db.example.com");
        }
        let host = Host::read("[2001:db8::1]").ok_or("it is a host")?;
        let mismatch = NameMismatch::between(&host, &names(&[], &["2001:db8::1"]));
        let wanted = mismatch.map(|mismatch| mismatch.wanted());
        assert_eq!(wanted.as_deref(), Some("IP:2001:db8::1"));
        let v6 = AltName::of_address(&[0x20, 1, 0xd, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
        assert_eq!(v6.to_string(), "IP Address:2001:DB8:0:0:0:0:0:1");
        assert_eq!(
            AltName::of_address(&[1, 2]).to_string(),
            "IP Address:<invalid>"
        );
        assert_eq!(AltName::of_text("URI", "a,b").to_string(), "URI:\"a,b\"");
        Ok(())
    }
}
