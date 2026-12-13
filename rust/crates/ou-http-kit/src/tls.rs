//! How a pinned request checks the certificate an HTTPS server presents, and
//! the words Node (OpenSSL) gives a certificate it refuses.

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, OtherError, RootCertStore,
    SignatureScheme,
};
use std::fmt::Display;
use std::sync::Arc;
use thiserror::Error;

/// Whether a pinned request checks the certificate an HTTPS server presents.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CertificateCheck {
    /// It must chain to a web PKI root and name the URL's host, as Node's
    /// `https` agents require unless told otherwise.
    #[default]
    Required,
    /// Any certificate is taken, as Node takes one with `rejectUnauthorized:
    /// false`; the server must still prove it holds the certificate's key.
    /// It is the one request's: the SSRF checks and the pinned addresses
    /// apply all the same.
    Skipped,
}

/// A certificate a pinned request refused, as Node words the refusal: the
/// text of the OpenSSL error it reports, which is the last one its check of
/// the chain found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum CertificateProblem {
    /// The server presented one certificate, and it signs itself
    /// (`DEPTH_ZERO_SELF_SIGNED_CERT`).
    #[error("self-signed certificate; if the root CA is installed locally, try running Node.js with --use-system-ca")]
    SelfSigned,
    /// The server presented one certificate, and nothing trusted signed it
    /// (`UNABLE_TO_VERIFY_LEAF_SIGNATURE`).
    #[error("unable to verify the first certificate; if the root CA is installed locally, try running Node.js with --use-system-ca")]
    FirstUnverified,
    /// The chain the server presented ends in a certificate that signs itself
    /// and is not trusted (`SELF_SIGNED_CERT_IN_CHAIN`).
    #[error("self-signed certificate in certificate chain")]
    SelfSignedInChain,
    /// The chain the server presented ends in a certificate nothing trusted
    /// signed (`UNABLE_TO_GET_ISSUER_CERT_LOCALLY`).
    #[error("unable to get local issuer certificate")]
    IssuerUnknown,
    /// A certificate's validity ended (`CERT_HAS_EXPIRED`).
    #[error("certificate has expired")]
    Expired,
    /// A certificate's validity has not begun (`CERT_NOT_YET_VALID`).
    #[error("certificate is not yet valid")]
    NotYetValid,
}

impl CertificateProblem {
    /// The problem `error` stands for, if the check below made it one.
    pub(crate) fn of(error: &rustls::Error) -> Option<Self> {
        match error {
            rustls::Error::InvalidCertificate(CertificateError::Other(OtherError(problem))) => {
                problem.downcast_ref::<Self>().copied()
            }
            _ => None,
        }
    }
}

/// The roots reqwest's own rustls check trusts.
pub(crate) fn web_pki_roots() -> Arc<RootCertStore> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    Arc::new(roots)
}

/// The TLS config of one pinned request: reqwest's own (every TLS version
/// rustls has, ALPN `http/1.1`) on aws-lc-rs, the workspace's crypto provider,
/// checking certificates against `roots` as `check` says.
pub(crate) fn client_config(
    check: CertificateCheck,
    roots: Arc<RootCertStore>,
) -> Result<ClientConfig, String> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let web_pki = WebPkiServerVerifier::builder_with_provider(roots, Arc::clone(&provider))
        .build()
        .map_err(setup_error)?;
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(rustls::ALL_VERSIONS)
        .map_err(setup_error)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(NodeCertificateCheck { web_pki, check }))
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

/// Why a TLS config could not be made.
fn setup_error(error: impl Display) -> String {
    format!("TLS could not be set up: {error}")
}

/// reqwest's web PKI check, keeping what OpenSSL would say of a chain it
/// refuses; or, for [`CertificateCheck::Skipped`], no check of the chain.
#[derive(Debug)]
struct NodeCertificateCheck {
    web_pki: Arc<WebPkiServerVerifier>,
    check: CertificateCheck,
}

impl ServerCertVerifier for NodeCertificateCheck {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if self.check == CertificateCheck::Skipped {
            return Ok(ServerCertVerified::assertion());
        }
        self.web_pki
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
            .map_err(|error| match problem(&error, end_entity, intermediates) {
                Some(problem) => rustls::Error::InvalidCertificate(CertificateError::Other(
                    OtherError(Arc::new(problem)),
                )),
                None => error,
            })
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.web_pki.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.web_pki.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.web_pki.supported_verify_schemes()
    }
}

/// What OpenSSL would report for `error`, where Node's words are not rustls's.
/// webpki, like OpenSSL's last word, puts a certificate's validity dates
/// before whether anything trusted signed it.
fn problem(
    error: &rustls::Error,
    end_entity: &CertificateDer<'_>,
    intermediates: &[CertificateDer<'_>],
) -> Option<CertificateProblem> {
    match error {
        rustls::Error::InvalidCertificate(
            CertificateError::Expired | CertificateError::ExpiredContext { .. },
        ) => Some(CertificateProblem::Expired),
        rustls::Error::InvalidCertificate(
            CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. },
        ) => Some(CertificateProblem::NotYetValid),
        rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer) => {
            Some(untrusted_chain(end_entity, intermediates))
        }
        _ => None,
    }
}

/// Why OpenSSL refuses a chain nothing trusted signed: it follows the
/// certificates presented up from the server's own, each to the one named as
/// its issuer, and words the refusal by where that stops.
fn untrusted_chain(
    end_entity: &CertificateDer<'_>,
    intermediates: &[CertificateDer<'_>],
) -> CertificateProblem {
    let mut unused: Vec<Names<'_>> = intermediates
        .iter()
        .filter_map(|cert| Names::of(cert))
        .collect();
    let mut top = Names::of(end_entity);
    let mut length = 1;
    while let Some(issuer) = top
        .filter(|names| !names.self_issued())
        .and_then(|names| take_issuer(&mut unused, names.issuer))
    {
        top = Some(issuer);
        length += 1;
    }
    match (length, top.is_some_and(Names::self_issued)) {
        (1, true) => CertificateProblem::SelfSigned,
        (1, false) => CertificateProblem::FirstUnverified,
        (_, true) => CertificateProblem::SelfSignedInChain,
        (_, false) => CertificateProblem::IssuerUnknown,
    }
}

/// Takes from `unused` the certificate whose subject is `issuer`, if any.
fn take_issuer<'a>(unused: &mut Vec<Names<'a>>, issuer: &[u8]) -> Option<Names<'a>> {
    let at = unused.iter().position(|names| names.subject == issuer)?;
    Some(unused.swap_remove(at))
}

/// A certificate's issuer and subject, each as the DER of the name.
#[derive(Debug, Clone, Copy)]
struct Names<'a> {
    issuer: &'a [u8],
    subject: &'a [u8],
}

impl<'a> Names<'a> {
    /// Read from a certificate's DER, `Certificate ::= SEQUENCE {
    /// tbsCertificate SEQUENCE { version [0] OPTIONAL, serialNumber,
    /// signature, issuer, validity, subject, ... }, ... }`.
    fn of(der: &'a [u8]) -> Option<Self> {
        let (certificate, _) = der_contents(der)?;
        let (tbs, _) = der_contents(certificate)?;
        // Every version but the first says which it is, first.
        let serial = match tbs.first() {
            Some(0xa0) => der_split(tbs)?.1,
            _ => tbs,
        };
        let (_, signature) = der_split(serial)?;
        let (_, issuer) = der_split(signature)?;
        let (issuer, validity) = der_split(issuer)?;
        let (_, subject) = der_split(validity)?;
        let (subject, _) = der_split(subject)?;
        Some(Self { issuer, subject })
    }

    fn self_issued(self) -> bool {
        self.issuer == self.subject
    }
}

/// The first DER element of `input`, whole, and what follows it.
fn der_split(input: &[u8]) -> Option<(&[u8], &[u8])> {
    let (header, length) = der_header(input)?;
    let end = header.checked_add(length)?;
    (end <= input.len()).then(|| input.split_at(end))
}

/// The contents of the first DER element of `input`, and what follows it.
fn der_contents(input: &[u8]) -> Option<(&[u8], &[u8])> {
    let (header, _) = der_header(input)?;
    let (element, rest) = der_split(input)?;
    Some((&element[header..], rest))
}

/// The length of the first DER element's tag and length octets, and of its
/// contents.
fn der_header(input: &[u8]) -> Option<(usize, usize)> {
    let first = *input.get(1)?;
    if first < 0x80 {
        return Some((2, usize::from(first)));
    }
    let count = usize::from(first & 0x7f);
    let length = input
        .get(2..2 + count)?
        .iter()
        .try_fold(0usize, |length, &octet| {
            length.checked_mul(256)?.checked_add(usize::from(octet))
        })?;
    Some((2 + count, length))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A DER element: `tag`, the length of `contents`, then `contents`.
    fn der(tag: u8, contents: &[u8]) -> Vec<u8> {
        let length = contents.len().to_be_bytes();
        let significant = length.iter().skip_while(|&&octet| octet == 0).count();
        let mut element = vec![tag];
        match contents.len() {
            0..=0x7f => element.extend_from_slice(&length[length.len() - 1..]),
            _ => {
                element.push(0x80 | significant as u8);
                element.extend_from_slice(&length[length.len() - significant..]);
            }
        }
        element.extend_from_slice(contents);
        element
    }

    /// A name holding only a common name.
    fn name(common_name: &str) -> Vec<u8> {
        let attribute = [
            der(0x06, &[0x55, 0x04, 0x03]),
            der(0x0c, common_name.as_bytes()),
        ];
        der(0x30, &der(0x31, &der(0x30, &attribute.concat())))
    }

    /// A certificate's DER, as much of it as the chain's words need: version 3,
    /// or 1 if `first_version`.
    fn certificate(issuer: &str, subject: &str, first_version: bool) -> CertificateDer<'static> {
        let mut tbs = Vec::new();
        if !first_version {
            tbs.extend(der(0xa0, &der(0x02, &[2])));
        }
        tbs.extend(der(0x02, &[1]));
        tbs.extend(der(
            0x30,
            &der(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02]),
        ));
        tbs.extend(name(issuer));
        tbs.extend(der(0x30, &[]));
        tbs.extend(name(subject));
        let signed = [der(0x30, &tbs), der(0x30, &[]), der(0x03, &[0])];
        CertificateDer::from(der(0x30, &signed.concat()))
    }

    #[test]
    fn a_chain_is_followed_by_its_names_as_openssl_follows_it() {
        let long = "a name long enough for its element to need a long-form length".repeat(3);
        let leaf = certificate("Intermediate", &long, false);
        let intermediate = certificate("Root", "Intermediate", false);
        let first_version_root = certificate("Root", "Root", true);
        let garbage = CertificateDer::from(vec![0x30, 0x05, 0x01]);
        // A length no machine word holds.
        let overflowing = CertificateDer::from([vec![0x30, 0x89], vec![0xff; 9]].concat());
        let cases = [
            (
                certificate(&long, &long, false),
                vec![],
                CertificateProblem::SelfSigned,
            ),
            (leaf.clone(), vec![], CertificateProblem::FirstUnverified),
            (
                leaf.clone(),
                vec![garbage.clone()],
                CertificateProblem::FirstUnverified,
            ),
            (
                leaf.clone(),
                vec![intermediate.clone()],
                CertificateProblem::IssuerUnknown,
            ),
            (
                leaf.clone(),
                vec![
                    garbage,
                    overflowing,
                    first_version_root,
                    intermediate.clone(),
                ],
                CertificateProblem::SelfSignedInChain,
            ),
            (
                // Two that name each other as issuer: each is followed once.
                leaf,
                vec![intermediate, certificate("Intermediate", "Root", false)],
                CertificateProblem::IssuerUnknown,
            ),
        ];
        for (end_entity, intermediates, expected) in cases {
            assert_eq!(untrusted_chain(&end_entity, &intermediates), expected);
        }
    }
}
