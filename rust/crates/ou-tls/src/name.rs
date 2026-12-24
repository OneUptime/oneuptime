//! The names a certificate gives its server, as OpenSSL reads them.

use crate::der;
use openssl::nid::Nid;
use openssl::x509::{GeneralNameRef, X509Ref};
use ou_connect::{AltName, CertificateNames};

/// The names `certificate` gives. A DNS name that is no text counts as one as well: it is what
/// OpenSSL held against the names the authority may sign for, in place of the Common Name.
pub(crate) fn names(certificate: &X509Ref) -> CertificateNames {
    let given = certificate.subject_alt_names();
    let given: Vec<Option<AltName>> = given.iter().flatten().map(read).collect();
    let is_dns = |name: &Option<AltName>| matches!(name, Some(AltName::Dns(_)));
    // What one that OpenSSL does not tell is, only the certificate as it was sent says.
    let is_untold = given.contains(&None);
    let as_sent = || certificate.to_der().ok();
    CertificateNames {
        has_dns: given.iter().any(is_dns)
            || is_untold && as_sent().is_none_or(|sent| der::gives_a_dns_name(&sent)),
        alternative: given
            .into_iter()
            .map(|name| name.unwrap_or_else(AltName::unknown))
            .collect(),
        common: certificate
            .subject_name()
            .entries_by_nid(Nid::COMMONNAME)
            .filter_map(|entry| entry.data().to_string().ok())
            .collect(),
    }
}

/// `None` for one of another kind, or a DNS name that is no text.
fn read(name: &GeneralNameRef) -> Option<AltName> {
    if let Some(dns) = name.dnsname() {
        return Some(AltName::Dns(dns.to_string()));
    }
    if let Some(ip) = name.ipaddress() {
        return Some(AltName::of_address(ip));
    }
    match (name.uri(), name.email(), name.directory_name()) {
        (Some(uri), ..) => Some(AltName::of_text("URI", uri)),
        (_, Some(email), _) => Some(AltName::of_text("email", email)),
        (.., Some(name)) => Some(AltName::Other(format!("DirName:{name:?}"))),
        _ => None,
    }
}
