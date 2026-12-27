//! What the revocation check needs from an X.509 certificate (RFC 5280, `CertificateInfo.ts`):
//! the issuer and subject names as the DER they were signed as, the raw serial number, the
//! public key's bits, and the OCSP responders and CRLs the certificate names.

use super::der::{self, tag, DerParseError, Element};
use super::signature::{self, oid};
use aws_lc_rs::digest;
use chrono::{DateTime, Utc};
use rustls::pki_types::SignatureVerificationAlgorithm;

/// More than any real certificate names; the rest are ignored.
const MAX_URLS: usize = 4;
const MAX_URL_LENGTH: usize = 2048;

/// GeneralName uniformResourceIdentifier: `[6] IMPLICIT IA5String`.
const GENERAL_NAME_URI_TAG: u8 = 0x86;

/// A public key: a certificate's SubjectPublicKeyInfo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PublicKey {
    /// Its kind: an algorithm's OID.
    pub(super) algorithm: String,
    /// The curve an elliptic-curve key is on, by its OID.
    pub(super) curve: Option<String>,
    /// The subjectPublicKey BIT STRING's bits: what an OCSP issuerKeyHash hashes.
    pub(super) bits: Vec<u8>,
    /// Its AlgorithmIdentifier's content, as the certificate holds it.
    algorithm_der: Vec<u8>,
}

impl PublicKey {
    #[cfg(test)]
    pub(super) fn for_test(algorithm: &str, curve: Option<&str>, bits: Vec<u8>) -> Self {
        Self {
            algorithm: algorithm.to_string(),
            curve: curve.map(ToString::to_string),
            bits,
            algorithm_der: Vec::new(),
        }
    }

    /// Reads `SEQUENCE { algorithm AlgorithmIdentifier, subjectPublicKey BIT STRING }`.
    fn read(info: &Element<'_>) -> Result<Self, DerParseError> {
        let parts = info.children()?;
        let bits = der::expect_at(&parts, 1, tag::BIT_STRING, "Subject public key")?
            .bit_string()?
            .to_vec();
        let identifier = der::expect_at(&parts, 0, tag::SEQUENCE, "Algorithm identifier")?;
        let curve = identifier
            .children()?
            .get(1)
            .filter(|parameters| parameters.tag == tag::OBJECT_IDENTIFIER)
            .map(Element::object_identifier)
            .transpose()?;
        Ok(Self {
            algorithm: signature::algorithm_oid(identifier)?,
            curve,
            bits,
            algorithm_der: identifier.value.to_vec(),
        })
    }
}

/// A certificate, as the revocation check reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CertificateInfo {
    /// The serial number, in its shortest two's-complement form.
    pub(super) serial_number: Vec<u8>,
    /// The serial number INTEGER exactly as the certificate encodes it.
    pub(super) serial_number_der: Vec<u8>,
    /// The issuer and subject Name, each exactly as the certificate encodes it.
    pub(super) issuer_name_der: Vec<u8>,
    pub(super) subject_name_der: Vec<u8>,
    pub(super) not_before: DateTime<Utc>,
    pub(super) not_after: DateTime<Utc>,
    pub(super) public_key: PublicKey,
    /// `http(s)` URLs of the issuer's OCSP responders (Authority Information Access).
    pub(super) ocsp_urls: Vec<String>,
    /// `http(s)` URLs of complete CRLs covering this certificate (CRL Distribution Points).
    pub(super) crl_urls: Vec<String>,
    pub(super) extended_key_usages: Vec<String>,
    signed: Signed,
}

/// What a certificate's issuer signed, and its signature.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Signed {
    /// The TBSCertificate, whole.
    bytes: Vec<u8>,
    signature: Vec<u8>,
    /// The AlgorithmIdentifier's content, when the certificate names the same one in both
    /// places; a certificate that names two is not signed by anyone.
    algorithm_der: Option<Vec<u8>>,
    algorithm_oid: String,
}

impl CertificateInfo {
    pub(super) fn parse(certificate_der: &[u8]) -> Result<Self, DerParseError> {
        let certificate = der::parse(certificate_der)?
            .expect(tag::SEQUENCE, "Certificate")?
            .children()?;
        let tbs = der::expect_at(&certificate, 0, tag::SEQUENCE, "TBSCertificate")?;
        let algorithm = der::expect_at(&certificate, 1, tag::SEQUENCE, "Algorithm identifier")?;
        let signature = der::expect_at(&certificate, 2, tag::BIT_STRING, "Certificate signature")?
            .bit_string()?;

        let fields = tbs.children()?;
        // version [0] EXPLICIT Version DEFAULT v1
        let first = usize::from(fields.first().is_some_and(|field| field.is_context(0)));
        let field = |index: usize, expected: u8, what: &str| {
            der::expect_at(&fields, first + index, expected, what)
        };
        let serial_number = field(0, tag::INTEGER, "Certificate serial number")?;
        let inner_algorithm = field(1, tag::SEQUENCE, "Certificate signature")?;
        let issuer = field(2, tag::SEQUENCE, "Certificate issuer")?;
        let validity = field(3, tag::SEQUENCE, "Certificate validity")?.children()?;
        let subject = field(4, tag::SEQUENCE, "Certificate subject")?;
        let public_key = field(5, tag::SEQUENCE, "Certificate subject public key info")?;

        let mut read = Self {
            serial_number: serial_number.integer()?.to_vec(),
            serial_number_der: serial_number.encoded.to_vec(),
            issuer_name_der: issuer.encoded.to_vec(),
            subject_name_der: subject.encoded.to_vec(),
            not_before: der::at(&validity, 0, "Certificate validity")?.time()?,
            not_after: der::at(&validity, 1, "Certificate validity")?.time()?,
            public_key: PublicKey::read(&public_key)?,
            ocsp_urls: Vec::new(),
            crl_urls: Vec::new(),
            extended_key_usages: Vec::new(),
            signed: Signed {
                bytes: tbs.encoded.to_vec(),
                signature: signature.to_vec(),
                algorithm_der: (algorithm == inner_algorithm).then(|| algorithm.value.to_vec()),
                algorithm_oid: signature::algorithm_oid(algorithm)?,
            },
        };
        // issuerUniqueID [1], subjectUniqueID [2], extensions [3] EXPLICIT.
        for field in fields.iter().skip(first + 6) {
            if field.is_context(3) && field.is_constructed() {
                let extensions = field.children()?;
                let extensions =
                    der::expect_at(&extensions, 0, tag::SEQUENCE, "Certificate extensions")?;
                for extension in extensions.children()? {
                    read.read_extension(&extension)?;
                }
            }
        }
        Ok(read)
    }

    fn read_extension(&mut self, extension: &Element<'_>) -> Result<(), DerParseError> {
        let parts = extension.children()?;
        let oid = der::expect_at(&parts, 0, tag::OBJECT_IDENTIFIER, "Extension id")?
            .object_identifier()?;
        // extnValue is last: critical BOOLEAN DEFAULT FALSE may sit between.
        let value = der::expect_at(
            &parts,
            parts.len().saturating_sub(1),
            tag::OCTET_STRING,
            "Extension value",
        )?
        .value;
        match oid.as_str() {
            oid::AUTHORITY_INFO_ACCESS => self.ocsp_urls = read_ocsp_urls(value)?,
            oid::CRL_DISTRIBUTION_POINTS => self.crl_urls = read_crl_urls(value)?,
            oid::EXTENDED_KEY_USAGE => {
                // ExtKeyUsageSyntax ::= SEQUENCE OF KeyPurposeId (OID)
                self.extended_key_usages = der::parse(value)?
                    .expect(tag::SEQUENCE, "Extended key usage")?
                    .children()?
                    .iter()
                    .map(Element::object_identifier)
                    .collect::<Result<_, _>>()?;
            }
            _ => {}
        }
        Ok(())
    }

    /// The serial number as upper-case hex, the way people print it.
    pub(super) fn serial_number_hex(&self) -> String {
        hex::encode_upper(&self.serial_number)
    }

    /// Whether `key`'s owner signed this certificate (`X509Certificate.verify`).
    ///
    /// By the algorithms revocation data is signed with, and by those a TLS handshake
    /// verifies certificates with: a certificate the probe just verified is signed by one of
    /// them, such as RSASSA-PSS.
    pub(super) fn is_signed_by(&self, key: &PublicKey) -> bool {
        let Some(algorithm_der) = &self.signed.algorithm_der else {
            return false;
        };
        signature::is_signed_by(
            key,
            &self.signed.algorithm_oid,
            &self.signed.bytes,
            &self.signed.signature,
        )
        .unwrap_or_else(|_unsupported| {
            tls_algorithms()
                .iter()
                .filter(|algorithm| {
                    algorithm.signature_alg_id().as_ref() == algorithm_der.as_slice()
                        && algorithm.public_key_alg_id().as_ref() == key.algorithm_der.as_slice()
                })
                .any(|algorithm| {
                    algorithm
                        .verify_signature(&key.bits, &self.signed.bytes, &self.signed.signature)
                        .is_ok()
                })
        })
    }
}

/// The signatures a TLS handshake of the probe verifies certificates by.
fn tls_algorithms() -> &'static [&'static dyn SignatureVerificationAlgorithm] {
    rustls::crypto::aws_lc_rs::default_provider()
        .signature_verification_algorithms
        .all
}

/// The certificate authority that issued the server's certificate: the key every answer about
/// it is checked against. Its name is the one the certificate gives as its issuer's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Issuer {
    pub(super) key: PublicKey,
    /// What a CRL checked against this issuer is kept by: the SHA-256 of its certificate.
    pub(super) fingerprint: String,
}

impl Issuer {
    /// The issuer of `certificate`: among the certificates its server sent, or else among
    /// those the probe trusts, as Node linked a chain it verified (`issuerCertificate`). One
    /// whose key signed the certificate comes first, then one of the name alone. `None` when
    /// none is at hand, and for a certificate that issued itself.
    pub(super) fn of(
        certificate: &CertificateInfo,
        certificate_der: &[u8],
        sent: &[Vec<u8>],
        trusted: &[Vec<u8>],
    ) -> Option<Self> {
        let candidates = sent
            .iter()
            .chain(trusted)
            .filter(|der| der.as_slice() != certificate_der)
            .filter_map(|der| {
                let issuer = CertificateInfo::parse(der).ok()?;
                (issuer.subject_name_der == certificate.issuer_name_der).then(|| Self {
                    key: issuer.public_key,
                    fingerprint: sha256_hex(&[der]),
                })
            });
        let mut of_the_name = None;
        for candidate in candidates {
            if certificate.is_signed_by(&candidate.key) {
                return Some(candidate);
            }
            of_the_name.get_or_insert(candidate);
        }
        of_the_name
    }
}

pub(super) fn sha256_hex(parts: &[&[u8]]) -> String {
    let mut context = digest::Context::new(&digest::SHA256);
    for part in parts {
        context.update(part);
    }
    hex::encode(context.finish())
}

/// ```text
/// AuthorityInfoAccessSyntax ::= SEQUENCE OF AccessDescription
/// AccessDescription ::= SEQUENCE { accessMethod OID, accessLocation GeneralName }
/// ```
fn read_ocsp_urls(extension_value: &[u8]) -> Result<Vec<String>, DerParseError> {
    let mut urls = Vec::new();
    for description in der::parse(extension_value)?
        .expect(tag::SEQUENCE, "Authority information access")?
        .children()?
    {
        let parts = description.children()?;
        if let [method, location, ..] = parts.as_slice() {
            if location.tag == GENERAL_NAME_URI_TAG
                && method.object_identifier()? == oid::ACCESS_METHOD_OCSP
            {
                add_url(&mut urls, &location.text());
            }
        }
    }
    Ok(urls)
}

/// ```text
/// CRLDistributionPoints ::= SEQUENCE OF DistributionPoint
/// DistributionPoint ::= SEQUENCE {
///   distributionPoint [0] DistributionPointName OPTIONAL,
///   reasons [1] ReasonFlags OPTIONAL,
///   cRLIssuer [2] GeneralNames OPTIONAL }
/// DistributionPointName ::= CHOICE { fullName [0] GeneralNames, ... }
/// ```
///
/// Only points that list a complete CRL from the certificate's own issuer are kept: one
/// limited to some reasons, or published by another issuer, could not say that a certificate
/// is NOT revoked.
fn read_crl_urls(extension_value: &[u8]) -> Result<Vec<String>, DerParseError> {
    let mut urls = Vec::new();
    for point in der::parse(extension_value)?
        .expect(tag::SEQUENCE, "CRL distribution points")?
        .children()?
    {
        let mut full_name = None;
        let mut is_partial = false;
        for part in point.children()? {
            if part.is_context(0) && part.is_constructed() {
                full_name = part
                    .children()?
                    .first()
                    .copied()
                    .filter(|name| name.is_context(0) && name.is_constructed())
                    .or(full_name);
            } else if part.is_context(1) || part.is_context(2) {
                is_partial = true;
            }
        }
        let Some(full_name) = full_name.filter(|_| !is_partial) else {
            continue;
        };
        for name in full_name.children()? {
            if name.tag == GENERAL_NAME_URI_TAG {
                add_url(&mut urls, &name.text());
            }
        }
    }
    Ok(urls)
}

/// Keeps `http(s)` URLs only: an `ldap://` or `file://` location is skipped.
fn add_url(urls: &mut Vec<String>, candidate: &str) {
    let url = candidate.trim();
    let is_http = url.split_once("://").is_some_and(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    });
    if is_http
        && urls.len() < MAX_URLS
        && url.len() <= MAX_URL_LENGTH
        && !urls.iter().any(|known| known == url)
    {
        urls.push(url.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::openssl;
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::CertificateDer;

    #[test]
    fn is_signed_by_verifies_rsassa_pss_certificates_via_tls_algorithms(
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let dir = tempfile::tempdir()?;
        let key_path = dir.path().join("pss.key");
        let cert_path = dir.path().join("pss.crt");
        let key_str = key_path.to_str().ok_or("non-utf8 key path")?;
        let cert_str = cert_path.to_str().ok_or("non-utf8 cert path")?;
        openssl(&[
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-sha256",
            "-sigopt",
            "rsa_padding_mode:pss",
            "-sigopt",
            "rsa_pss_saltlen:digest",
            "-days",
            "1",
            "-subj",
            "/CN=pss-fallback-test",
            "-keyout",
            key_str,
            "-out",
            cert_str,
        ])?;

        let der = CertificateDer::from_pem_file(&cert_path)?.to_vec();
        let mut parsed = CertificateInfo::parse(&der)?;
        assert!(parsed.is_signed_by(&parsed.public_key));

        // Flip a signature bit and confirm the fallback rejects it.
        if let Some(first) = parsed.signed.signature.first_mut() {
            *first ^= 0xff;
        }
        assert!(!parsed.is_signed_by(&parsed.public_key));
        Ok(())
    }
}
