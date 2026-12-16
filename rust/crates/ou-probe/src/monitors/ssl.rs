//! SSL/TLS certificate monitor (`SslMonitor`) with:
//! - Zero-unsafe pure-Rust ASN.1 DER X.509 certificate parser (subject CN/O/OU/L/ST/C,
//!   issuer, serial number, SHA-1 & SHA-256 fingerprints, SANs, NotBefore/NotAfter,
//!   public key algorithm, self-signed detection, hostname/SAN matching)
//! - Live `tokio-rustls` TLS handshake capturing peer certificate chain even on
//!   verification failure, alongside strict WebPKI chain & hostname verification.

use crate::monitors::check_budget::cap_attempt_timeout;
use crate::monitors::network::{
    connect_host, describe_attempts, strip_ipv6_brackets, HostConnectError, HostResolver,
    SystemResolver,
};
use crate::monitors::revocation_cache::{
    self, CrlDownload, KeptCrl, OcspAnswer, RevocationCaches, Validators,
};
use crate::monitors::step_limits::{can_retry, RETRY_PAUSE};
use crate::outbound_proxy::ProbeProxy;
use crate::proxy_tunnel::{authority, open_tunnel, Tunnel};
use crate::trusted_ca::TrustedCas;
use crate::wire::{ProbeAttempt, SslMonitorResponse};
use base64::Engine as _;
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use parking_lot::Mutex;
use reqwest::Client;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, DigitallySignedStruct, Error as RustlsError, NamedGroup, RootCertStore,
    SignatureScheme,
};
use sha1::{Digest as Sha1Digest, Sha1};
use sha2::Sha256;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio_rustls::TlsConnector;
use url::Url;
use x509_parser::extensions::{DistributionPointName, GeneralName, ParsedExtension};
use x509_parser::prelude::{FromDer, X509Certificate};

/// Errors returned by ASN.1 DER / X.509 parsing.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum X509Error {
    /// Truncated or malformed DER TLV structure.
    #[error("malformed ASN.1 DER structure: {0}")]
    MalformedDer(String),
    /// Invalid UTCTime or GeneralizedTime timestamp.
    #[error("invalid X.509 validity timestamp: {0}")]
    InvalidTime(String),
}

/// Parsed fields of an X.509 leaf certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedX509Certificate {
    /// Subject Common Name (`CN`).
    pub common_name: Option<String>,
    /// Subject Organization (`O`).
    pub organization: Option<String>,
    /// Subject Organizational Unit (`OU`).
    pub organizational_unit: Option<String>,
    /// Subject Locality (`L`).
    pub locality: Option<String>,
    /// Subject State/Province (`ST`).
    pub state: Option<String>,
    /// Subject Country (`C`).
    pub country: Option<String>,
    /// Issuer summary string (`O` or `CN` or formatted DN).
    pub issuer: Option<String>,
    /// Uppercase hexadecimal serial number.
    pub serial_number: Option<String>,
    /// SHA-1 colon-separated uppercase fingerprint.
    pub fingerprint: String,
    /// SHA-256 colon-separated uppercase fingerprint.
    pub fingerprint256: String,
    /// Subject Alternative Names (DNS names and IP addresses).
    pub subject_alt_names: Vec<String>,
    /// Certificate NotBefore UTC timestamp.
    pub created_at: Option<DateTime<Utc>>,
    /// Certificate NotAfter UTC timestamp.
    pub expires_at: Option<DateTime<Utc>>,
    /// Public key algorithm summary (e.g. `"RSA"`, `"ECDSA (P-256)"`, `"Ed25519"`).
    pub public_key_algorithm: Option<String>,
    /// True iff leaf subject DER equals issuer DER.
    pub is_self_signed: bool,
}

impl ParsedX509Certificate {
    /// Returns `true` if `host` matches any SAN entry (or subject CN when SANs are absent).
    pub fn matches_host(&self, host: &str) -> bool {
        let lower_host = host.trim_end_matches('.').to_ascii_lowercase();
        if !self.subject_alt_names.is_empty() {
            return self
                .subject_alt_names
                .iter()
                .any(|san| hostname_matches_pattern(&lower_host, san));
        }
        self.common_name
            .as_deref()
            .is_some_and(|cn| hostname_matches_pattern(&lower_host, cn))
    }
}

/// Matches a lowercase hostname/IP against a certificate pattern (supporting single-label `*.example.com`).
pub fn hostname_matches_pattern(host: &str, pattern: &str) -> bool {
    let pat = pattern.trim_end_matches('.').to_ascii_lowercase();
    if host == pat {
        return true;
    }
    if let Some(suffix) = pat.strip_prefix("*.") {
        if let Some(prefix) = host.strip_suffix(suffix) {
            if let Some(label) = prefix.strip_suffix('.') {
                return !label.is_empty() && !label.contains('.');
            }
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Minimal zero-unsafe ASN.1 DER reader for X.509 certificates
// ---------------------------------------------------------------------------

struct DerTlv<'a> {
    tag: u8,
    raw: &'a [u8],
    value: &'a [u8],
    rest: &'a [u8],
}

fn read_tlv(input: &[u8]) -> Result<DerTlv<'_>, X509Error> {
    let (&tag, after_tag) = input
        .split_first()
        .ok_or_else(|| X509Error::MalformedDer("unexpected EOF reading tag".to_string()))?;
    let (&len_byte, after_len) = after_tag
        .split_first()
        .ok_or_else(|| X509Error::MalformedDer("unexpected EOF reading length".to_string()))?;

    let (val_len, header_len) = if (len_byte & 0x80) == 0 {
        (usize::from(len_byte), 2usize)
    } else {
        let num_octets = usize::from(len_byte & 0x7f);
        if num_octets == 0 || num_octets > 4 || after_len.len() < num_octets {
            return Err(X509Error::MalformedDer("invalid DER length".to_string()));
        }
        let mut len = 0usize;
        for &b in &after_len[..num_octets] {
            len = (len << 8) | usize::from(b);
        }
        (len, 2 + num_octets)
    };

    let total = header_len.saturating_add(val_len);
    if input.len() < total {
        return Err(X509Error::MalformedDer(
            "DER element extends past buffer".to_string(),
        ));
    }
    Ok(DerTlv {
        tag,
        raw: &input[..total],
        value: &input[header_len..total],
        rest: &input[total..],
    })
}

/// Iterates over the consecutive DER elements of `input`, stopping at the first malformed one.
fn tlv_iter(mut input: &[u8]) -> impl Iterator<Item = DerTlv<'_>> {
    std::iter::from_fn(move || {
        let tlv = read_tlv(input).ok()?;
        input = tlv.rest;
        Some(tlv)
    })
}

fn decode_oid(bytes: &[u8]) -> Result<String, X509Error> {
    let Some(&last) = bytes.last() else {
        return Err(X509Error::MalformedDer("empty OID".to_string()));
    };
    if last & 0x80 != 0 {
        return Err(X509Error::MalformedDer("truncated OID arc".to_string()));
    }
    let mut arcs = Vec::new();
    // Each subidentifier is base-128, high bit set on all but its last byte (X.690 §8.19.2).
    for subidentifier in bytes.split_inclusive(|b| b & 0x80 == 0) {
        let mut value = 0u64;
        for &b in subidentifier {
            if value > u64::MAX >> 7 {
                return Err(X509Error::MalformedDer("OID arc overflow".to_string()));
            }
            value = (value << 7) | u64::from(b & 0x7f);
        }
        if arcs.is_empty() {
            // The first subidentifier packs the first two arcs as 40 * X + Y (X.690 §8.19.4).
            let x = (value / 40).min(2);
            arcs.extend([x, value - 40 * x]);
        } else {
            arcs.push(value);
        }
    }
    Ok(arcs
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("."))
}

#[derive(Default)]
struct NameFields {
    cn: Option<String>,
    o: Option<String>,
    ou: Option<String>,
    l: Option<String>,
    st: Option<String>,
    c: Option<String>,
}

fn parse_name_fields(name_value: &[u8]) -> NameFields {
    let mut fields = NameFields::default();
    // Name ::= SEQUENCE OF RelativeDistinguishedName ::= SET OF AttributeTypeAndValue
    for atv in tlv_iter(name_value).flat_map(|rdn| tlv_iter(rdn.value)) {
        let Some((oid, text)) = parse_attribute(atv.value) else {
            continue;
        };
        let field = match oid.as_str() {
            "2.5.4.3" => &mut fields.cn,
            "2.5.4.10" => &mut fields.o,
            "2.5.4.11" => &mut fields.ou,
            "2.5.4.7" => &mut fields.l,
            "2.5.4.8" => &mut fields.st,
            "2.5.4.6" => &mut fields.c,
            _ => continue,
        };
        *field = Some(text);
    }
    fields
}

/// The OID and trimmed, non-empty text of an `AttributeTypeAndValue` SEQUENCE body.
fn parse_attribute(atv: &[u8]) -> Option<(String, String)> {
    let oid_tlv = read_tlv(atv).ok().filter(|t| t.tag == 0x06)?;
    let value = read_tlv(oid_tlv.rest).ok()?;
    let oid = decode_oid(oid_tlv.value).ok()?;
    let text = String::from_utf8_lossy(value.value).trim().to_string();
    (!text.is_empty()).then_some((oid, text))
}

/// Splits `width` leading ASCII digits off `digits`, returning their value and the rest.
fn take_digits(digits: &[u8], width: usize) -> Option<(u32, &[u8])> {
    let (field, rest) = digits.split_at_checked(width)?;
    let value = field.iter().try_fold(0u32, |acc, &d| {
        d.is_ascii_digit().then(|| acc * 10 + u32::from(d - b'0'))
    })?;
    Some((value, rest))
}

/// Parses a UTCTime (`YYMMDDHHMMSSZ`) or GeneralizedTime (`YYYYMMDDHHMMSSZ`) validity time.
fn parse_x509_time(tlv: &DerTlv<'_>) -> Result<DateTime<Utc>, X509Error> {
    let invalid = || X509Error::InvalidTime(String::from_utf8_lossy(tlv.value).into_owned());
    let (year, rest) = match tlv.tag {
        0x17 => {
            let (yy, rest) = take_digits(tlv.value, 2).ok_or_else(invalid)?;
            // RFC 5280 §4.1.2.5.1: YY >= 50 is 19YY, otherwise 20YY.
            (if yy >= 50 { 1900 + yy } else { 2000 + yy }, rest)
        }
        0x18 => take_digits(tlv.value, 4).ok_or_else(invalid)?,
        other => {
            return Err(X509Error::InvalidTime(format!(
                "unexpected tag 0x{other:02x}"
            )));
        }
    };
    let (month, rest) = take_digits(rest, 2).ok_or_else(invalid)?;
    let (day, rest) = take_digits(rest, 2).ok_or_else(invalid)?;
    let (hour, rest) = take_digits(rest, 2).ok_or_else(invalid)?;
    let (min, rest) = take_digits(rest, 2).ok_or_else(invalid)?;
    let (sec, _) = take_digits(rest, 2).ok_or_else(invalid)?;

    let date = i32::try_from(year)
        .ok()
        .and_then(|year| NaiveDate::from_ymd_opt(year, month, day))
        .ok_or_else(invalid)?;
    let time = NaiveTime::from_hms_opt(hour, min, sec).ok_or_else(invalid)?;
    Ok(DateTime::<Utc>::from_naive_utc_and_offset(
        NaiveDateTime::new(date, time),
        Utc,
    ))
}

fn parse_spki_algorithm(spki_value: &[u8]) -> Option<String> {
    let alg_seq = read_tlv(spki_value).ok()?;
    let alg_oid_tlv = read_tlv(alg_seq.value).ok()?;
    let alg_oid = decode_oid(alg_oid_tlv.value).ok()?;
    match alg_oid.as_str() {
        "1.2.840.113549.1.1.1" => Some("RSA".to_string()),
        "1.2.840.10045.2.1" => {
            let curve = read_tlv(alg_oid_tlv.rest)
                .ok()
                .and_then(|t| decode_oid(t.value).ok());
            match curve.as_deref() {
                Some("1.2.840.10045.3.1.7") => Some("ECDSA (P-256)".to_string()),
                Some("1.3.132.0.34") => Some("ECDSA (P-384)".to_string()),
                Some("1.3.132.0.35") => Some("ECDSA (P-521)".to_string()),
                _ => Some("ECDSA".to_string()),
            }
        }
        "1.3.101.112" => Some("Ed25519".to_string()),
        "1.3.101.113" => Some("Ed448".to_string()),
        other => Some(other.to_string()),
    }
}

fn parse_san_extension(extn_val_bytes: &[u8]) -> Vec<String> {
    let Ok(seq) = read_tlv(extn_val_bytes) else {
        return Vec::new();
    };
    tlv_iter(seq.value)
        .filter_map(|name| match name.tag {
            // dNSName [2] IMPLICIT IA5String
            0x82 => Some(String::from_utf8_lossy(name.value).trim().to_string())
                .filter(|dns| !dns.is_empty()),
            // iPAddress [7] IMPLICIT OCTET STRING (4 or 16 octets)
            0x87 => <[u8; 4]>::try_from(name.value)
                .map(IpAddr::from)
                .or_else(|_| <[u8; 16]>::try_from(name.value).map(IpAddr::from))
                .ok()
                .map(|ip| ip.to_string()),
            _ => None,
        })
        .collect()
}

/// The `extnValue` contents of an `Extension` SEQUENCE body, if it is a subjectAltName.
fn subject_alt_name_value(extension: &[u8]) -> Option<&[u8]> {
    let oid = read_tlv(extension).ok()?;
    decode_oid(oid.value)
        .ok()
        .filter(|oid| oid == "2.5.29.17")?;
    let next = read_tlv(oid.rest).ok()?;
    // Skip the optional `critical` BOOLEAN.
    let octets = match next.tag {
        0x01 => read_tlv(next.rest).ok()?,
        _ => next,
    };
    (octets.tag == 0x04).then_some(octets.value)
}

fn format_colon_hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// Parses a DER-encoded X.509 certificate into structured metadata and fingerprints.
pub fn parse_x509_der(der: &[u8]) -> Result<ParsedX509Certificate, X509Error> {
    let cert_seq = read_tlv(der)?;
    if cert_seq.tag != 0x30 {
        return Err(X509Error::MalformedDer(
            "expected outer Certificate SEQUENCE".to_string(),
        ));
    }
    let tbs = read_tlv(cert_seq.value)?;
    if tbs.tag != 0x30 {
        return Err(X509Error::MalformedDer(
            "expected TBSCertificate SEQUENCE".to_string(),
        ));
    }

    let mut cur = tbs.value;
    let first = read_tlv(cur)?;
    // Optional explicit [0] version
    let serial_tlv = if first.tag == 0xa0 {
        cur = first.rest;
        read_tlv(cur)?
    } else {
        first
    };
    let serial_number = Some(hex::encode_upper(serial_tlv.value));

    // signature AlgorithmIdentifier
    let sig_alg = read_tlv(serial_tlv.rest)?;
    // issuer Name
    let issuer_tlv = read_tlv(sig_alg.rest)?;
    let issuer_fields = parse_name_fields(issuer_tlv.value);
    let issuer = issuer_fields.o.clone().or_else(|| issuer_fields.cn.clone());

    // validity SEQUENCE { notBefore, notAfter }
    let validity_tlv = read_tlv(issuer_tlv.rest)?;
    let not_before_tlv = read_tlv(validity_tlv.value)?;
    let not_after_tlv = read_tlv(not_before_tlv.rest)?;
    let created_at = parse_x509_time(&not_before_tlv).ok();
    let expires_at = parse_x509_time(&not_after_tlv).ok();

    // subject Name
    let subject_tlv = read_tlv(validity_tlv.rest)?;
    let subject_fields = parse_name_fields(subject_tlv.value);
    let is_self_signed = subject_tlv.raw == issuer_tlv.raw;

    // subjectPublicKeyInfo
    let spki_tlv = read_tlv(subject_tlv.rest)?;
    let public_key_algorithm = parse_spki_algorithm(spki_tlv.value);

    // Optional issuerUniqueID [1], subjectUniqueID [2] and extensions [3]; the last
    // subjectAltName extension wins.
    let subject_alt_names = tlv_iter(spki_tlv.rest)
        .filter(|field| field.tag == 0xa3)
        .filter_map(|extensions| read_tlv(extensions.value).ok())
        .flat_map(|extensions| tlv_iter(extensions.value))
        .filter_map(|extension| subject_alt_name_value(extension.value))
        .last()
        .map(parse_san_extension)
        .unwrap_or_default();

    let sha1_hash = Sha1::digest(der);
    let sha256_hash = Sha256::digest(der);

    Ok(ParsedX509Certificate {
        common_name: subject_fields.cn,
        organization: subject_fields.o,
        organizational_unit: subject_fields.ou,
        locality: subject_fields.l,
        state: subject_fields.st,
        country: subject_fields.c,
        issuer,
        serial_number,
        fingerprint: format_colon_hex(&sha1_hash),
        fingerprint256: format_colon_hex(&sha256_hash),
        subject_alt_names,
        created_at,
        expires_at,
        public_key_algorithm,
        is_self_signed,
    })
}

// ---------------------------------------------------------------------------
// Live TLS inspection handshake using tokio-rustls (strict pass + lenient second pass)
// ---------------------------------------------------------------------------

/// Default timeout for live OCSP/CRL revocation checks (`DEFAULT_REVOCATION_CHECK_TIMEOUT_IN_MS`).
pub(crate) const DEFAULT_REVOCATION_CHECK_TIMEOUT: Duration = Duration::from_secs(3);
/// Maximum CRL response size read (16 MiB).
const MAX_CRL_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
/// Maximum OCSP response size read (1 MiB).
const MAX_OCSP_RESPONSE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Default)]
struct CapturedTlsState {
    leaf_der: Option<Vec<u8>>,
    intermediates_der: Vec<Vec<u8>>,
    stapled_ocsp: Vec<u8>,
    validation_error: Option<(String, String)>,
}

/// Pass-1 strict certificate verifier: validates against WebPKI + extra CAs, records the
/// peer chain, stapled OCSP response, and classified validation error, and genuinely aborts
/// the strict TLS handshake on validation failure (`SSLMonitor.getSslMonitorResponse` Pass 1).
#[derive(Debug)]
struct StrictCapturingVerifier {
    strict: Arc<WebPkiServerVerifier>,
    captured: Arc<Mutex<CapturedTlsState>>,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for StrictCapturingVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        let strict_res = self.strict.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        );
        let mut guard = self.captured.lock();
        guard.leaf_der = Some(end_entity.as_ref().to_vec());
        guard.intermediates_der = intermediates.iter().map(|c| c.as_ref().to_vec()).collect();
        guard.stapled_ocsp = ocsp_response.to_vec();
        match strict_res {
            Ok(verified) => Ok(verified),
            Err(err) => {
                let code =
                    map_rustls_error_code_with_chain(&err, end_entity.as_ref(), intermediates);
                guard.validation_error = Some((code, err.to_string()));
                Err(err)
            }
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Pass-2 lenient verifier (`rejectUnauthorized: false`): completes the handshake solely to
/// inspect the certificate's metadata, protocol version, and cipher after Pass 1 failed
/// certificate validation.
#[derive(Debug)]
struct LenientCapturingVerifier {
    captured: Arc<Mutex<CapturedTlsState>>,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for LenientCapturingVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        let mut guard = self.captured.lock();
        guard.leaf_der = Some(end_entity.as_ref().to_vec());
        guard.intermediates_der = intermediates.iter().map(|c| c.as_ref().to_vec()).collect();
        guard.stapled_ocsp = ocsp_response.to_vec();
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Outcome of an OCSP/CRL revocation check (`CertificateRevocationCheckResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RevocationCheckOutcome {
    /// `"Not Revoked"`, `"Revoked"`, or `"Unknown"`.
    pub(crate) status: String,
    /// `"Stapled OCSP"`, `"OCSP"`, or `"CRL"`.
    pub(crate) method: Option<String>,
    /// When the certificate was revoked (when `status == "Revoked"`).
    pub(crate) revoked_at: Option<DateTime<Utc>>,
    /// Human-readable revocation reason (e.g. `"Key Compromise"`).
    pub(crate) reason: Option<String>,
    /// Diagnostic error when `status == "Unknown"`.
    pub(crate) error: Option<String>,
}

/// Builds Node's `CertificateRevocationChecker.describeRevocation` sentence.
pub(crate) fn describe_revocation(result: &RevocationCheckOutcome) -> String {
    let mut sentence = "certificate has been revoked by its issuer".to_string();
    if let Some(at) = result.revoked_at {
        sentence.push_str(&format!(" on {} UTC", at.format("%Y-%m-%d %H:%M:%S")));
    }
    if let Some(ref reason) = result.reason {
        sentence.push_str(&format!(" (reason: {reason})"));
    }
    match result.method.as_deref() {
        Some("Stapled OCSP") => {
            sentence.push_str(", according to the OCSP response the server sent");
        }
        Some("OCSP") => {
            sentence.push_str(", according to the issuer's OCSP responder");
        }
        Some("CRL") => {
            sentence.push_str(", according to the issuer's certificate revocation list");
        }
        _ => {}
    }
    sentence
}

fn strip_leading_zero_bytes(bytes: &[u8]) -> &[u8] {
    let first_nonzero = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len());
    &bytes[first_nonzero..]
}

pub(crate) fn crl_reason_label(code: u8) -> Option<&'static str> {
    match code {
        0 => Some("Unspecified"),
        1 => Some("Key Compromise"),
        2 => Some("CA Compromise"),
        3 => Some("Affiliation Changed"),
        4 => Some("Superseded"),
        5 => Some("Cessation of Operation"),
        6 => Some("Certificate Hold"),
        8 => Some("Remove From CRL"),
        9 => Some("Privilege Withdrawn"),
        10 => Some("AA Compromise"),
        _ => None,
    }
}

fn der_encode_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(content.len() + 6);
    out.push(tag);
    if content.len() < 0x80 {
        out.push(content.len() as u8);
    } else {
        let len_bytes = content.len().to_be_bytes();
        let start = len_bytes
            .iter()
            .position(|&b| b != 0)
            .unwrap_or(len_bytes.len() - 1);
        let sig = &len_bytes[start..];
        out.push(0x80 | sig.len() as u8);
        out.extend_from_slice(sig);
    }
    out.extend_from_slice(content);
    out
}

fn der_encode_integer(raw_unsigned: &[u8]) -> Vec<u8> {
    let stripped = strip_leading_zero_bytes(raw_unsigned);
    if stripped.is_empty() {
        return der_encode_tlv(0x02, &[0x00]);
    }
    if stripped[0] & 0x80 != 0 {
        let mut padded = Vec::with_capacity(stripped.len() + 1);
        padded.push(0x00);
        padded.extend_from_slice(stripped);
        der_encode_tlv(0x02, &padded)
    } else {
        der_encode_tlv(0x02, stripped)
    }
}

/// Encodes a minimal RFC 6960 DER `OCSPRequest` for `leaf_serial` issued by `issuer_der`.
pub(crate) fn build_ocsp_request_der(
    issuer_der: &[u8],
    leaf_serial: &[u8],
) -> Result<Vec<u8>, String> {
    let (_, issuer) = X509Certificate::from_der(issuer_der)
        .map_err(|e| format!("failed to parse issuer certificate: {e}"))?;
    let issuer_name_hash = Sha1::digest(issuer.tbs_certificate.subject.as_raw());
    let issuer_key_hash = Sha1::digest(
        issuer
            .tbs_certificate
            .subject_pki
            .subject_public_key
            .data
            .as_ref(),
    );

    // SHA-1 AlgorithmIdentifier: SEQUENCE { OID 1.3.14.3.2.26, NULL }
    let sha1_oid = der_encode_tlv(0x06, &[0x2b, 0x0e, 0x03, 0x02, 0x1a]);
    let sha1_alg = der_encode_tlv(0x30, &[sha1_oid, vec![0x05, 0x00]].concat());
    let cert_id_body = [
        sha1_alg,
        der_encode_tlv(0x04, &issuer_name_hash),
        der_encode_tlv(0x04, &issuer_key_hash),
        der_encode_integer(leaf_serial),
    ]
    .concat();
    let cert_id = der_encode_tlv(0x30, &cert_id_body);
    let single_req = der_encode_tlv(0x30, &cert_id);
    let req_list = der_encode_tlv(0x30, &single_req);
    let tbs_req = der_encode_tlv(0x30, &req_list);
    Ok(der_encode_tlv(0x30, &tbs_req))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ParsedOcspCertStatus {
    Good,
    Revoked {
        revoked_at: Option<DateTime<Utc>>,
        reason: Option<String>,
    },
    Unknown,
}

/// Parses an RFC 6960 DER `OCSPResponse` and extracts the `CertStatus` for `expected_serial`.
fn parse_ocsp_response_status(
    der: &[u8],
    expected_serial: &[u8],
) -> Result<ParsedOcspCertStatus, String> {
    parse_ocsp_response(der, expected_serial).map(|(status, _)| status)
}

/// A `SingleResponse`'s `nextUpdate`, read after its `certStatus`: `thisUpdate
/// GeneralizedTime, nextUpdate [0] EXPLICIT GeneralizedTime OPTIONAL`.
fn ocsp_next_update(after_status: &[u8]) -> Option<DateTime<Utc>> {
    let this_update = read_tlv(after_status).ok()?;
    let next_update = read_tlv(this_update.rest).ok()?;
    if next_update.tag != 0xa0 {
        return None;
    }
    parse_x509_time(&read_tlv(next_update.value).ok()?).ok()
}

/// Parses an RFC 6960 DER `OCSPResponse` and extracts the `CertStatus` for `expected_serial`,
/// with when the issuer publishes its next answer.
fn parse_ocsp_response(
    der: &[u8],
    expected_serial: &[u8],
) -> Result<(ParsedOcspCertStatus, Option<DateTime<Utc>>), String> {
    let root = read_tlv(der).map_err(|e| format!("invalid OCSP response DER: {e}"))?;
    if root.tag != 0x30 {
        return Err("OCSPResponse is not a SEQUENCE".to_string());
    }
    let status_tlv = read_tlv(root.value).map_err(|e| format!("missing responseStatus: {e}"))?;
    if status_tlv.tag != 0x0a || status_tlv.value.is_empty() {
        return Err("invalid OCSP responseStatus".to_string());
    }
    if status_tlv.value[0] != 0 {
        return Err(format!(
            "OCSP responder returned non-successful status {}",
            status_tlv.value[0]
        ));
    }
    // responseBytes [0] EXPLICIT SEQUENCE { responseType OID, response OCTET STRING }
    let resp_bytes_ctx =
        read_tlv(status_tlv.rest).map_err(|e| format!("missing OCSP responseBytes: {e}"))?;
    if resp_bytes_ctx.tag != 0xa0 {
        return Err("expected [0] responseBytes in OCSPResponse".to_string());
    }
    let resp_bytes_seq = read_tlv(resp_bytes_ctx.value)
        .map_err(|e| format!("invalid responseBytes SEQUENCE: {e}"))?;
    let resp_type =
        read_tlv(resp_bytes_seq.value).map_err(|e| format!("missing responseType OID: {e}"))?;
    let resp_octet =
        read_tlv(resp_type.rest).map_err(|e| format!("missing response OCTET STRING: {e}"))?;
    if resp_octet.tag != 0x04 {
        return Err("OCSP response is not an OCTET STRING".to_string());
    }

    // BasicOCSPResponse ::= SEQUENCE { tbsResponseData SEQUENCE, ... }
    let basic =
        read_tlv(resp_octet.value).map_err(|e| format!("invalid BasicOCSPResponse: {e}"))?;
    if basic.tag != 0x30 {
        return Err("BasicOCSPResponse is not a SEQUENCE".to_string());
    }
    let tbs = read_tlv(basic.value).map_err(|e| format!("missing tbsResponseData: {e}"))?;
    if tbs.tag != 0x30 {
        return Err("tbsResponseData is not a SEQUENCE".to_string());
    }

    let mut cur = tbs.value;
    let first = read_tlv(cur).map_err(|e| format!("empty tbsResponseData: {e}"))?;
    if first.tag == 0xa0 {
        // optional [0] EXPLICIT version
        cur = first.rest;
    }
    // responderID (CHOICE [1] or [2])
    let responder_id = read_tlv(cur).map_err(|e| format!("missing responderID: {e}"))?;
    // producedAt GeneralizedTime
    let produced_at =
        read_tlv(responder_id.rest).map_err(|e| format!("missing producedAt: {e}"))?;
    // responses SEQUENCE OF SingleResponse
    let responses = read_tlv(produced_at.rest).map_err(|e| format!("missing responses: {e}"))?;
    if responses.tag != 0x30 {
        return Err("OCSP responses is not a SEQUENCE".to_string());
    }

    let target_serial = strip_leading_zero_bytes(expected_serial);
    for single in tlv_iter(responses.value) {
        if single.tag != 0x30 {
            continue;
        }
        let Ok(cert_id) = read_tlv(single.value) else {
            continue;
        };
        if cert_id.tag != 0x30 {
            continue;
        }
        // CertID ::= SEQUENCE { hashAlgorithm, issuerNameHash, issuerKeyHash, serialNumber }
        let Ok(hash_alg) = read_tlv(cert_id.value) else {
            continue;
        };
        let Ok(name_hash) = read_tlv(hash_alg.rest) else {
            continue;
        };
        let Ok(key_hash) = read_tlv(name_hash.rest) else {
            continue;
        };
        let Ok(serial_tlv) = read_tlv(key_hash.rest) else {
            continue;
        };
        if serial_tlv.tag != 0x02 || strip_leading_zero_bytes(serial_tlv.value) != target_serial {
            continue;
        }
        let Ok(cert_status) = read_tlv(cert_id.rest) else {
            continue;
        };
        let next_update = ocsp_next_update(cert_status.rest);
        match cert_status.tag {
            0x80 => return Ok((ParsedOcspCertStatus::Good, next_update)),
            0xa1 => {
                // RevokedInfo ::= SEQUENCE { revocationTime GeneralizedTime, revocationReason [0] EXPLICIT CRLReason OPT }
                let mut revoked_at = None;
                let mut reason = None;
                if let Ok(rev_time) = read_tlv(cert_status.value) {
                    if let Ok(dt) = parse_x509_time(&rev_time) {
                        revoked_at = Some(dt);
                    }
                    if let Ok(reason_ctx) = read_tlv(rev_time.rest) {
                        if reason_ctx.tag == 0xa0 {
                            if let Ok(reason_enum) = read_tlv(reason_ctx.value) {
                                if reason_enum.tag == 0x0a && !reason_enum.value.is_empty() {
                                    reason = crl_reason_label(reason_enum.value[0])
                                        .map(ToString::to_string);
                                }
                            }
                        }
                    }
                }
                return Ok((
                    ParsedOcspCertStatus::Revoked { revoked_at, reason },
                    next_update,
                ));
            }
            0x82 => return Ok((ParsedOcspCertStatus::Unknown, next_update)),
            _ => {}
        }
    }
    Err("OCSP response did not contain a matching SingleResponse for this certificate".to_string())
}

fn extract_revocation_urls(leaf_der: &[u8]) -> (Vec<String>, Vec<String>, Vec<u8>) {
    let Ok((_, cert)) = X509Certificate::from_der(leaf_der) else {
        return (Vec::new(), Vec::new(), Vec::new());
    };
    let mut ocsp_urls = Vec::new();
    let mut crl_urls = Vec::new();
    for ext in cert.extensions() {
        match ext.parsed_extension() {
            ParsedExtension::AuthorityInfoAccess(aia) => {
                for desc in &aia.accessdescs {
                    // id-ad-ocsp = 1.3.6.1.5.5.7.48.1
                    if desc.access_method.to_id_string() == "1.3.6.1.5.5.7.48.1" {
                        if let GeneralName::URI(uri) = desc.access_location {
                            if uri.starts_with("http://") || uri.starts_with("https://") {
                                ocsp_urls.push(uri.to_string());
                            }
                        }
                    }
                }
            }
            ParsedExtension::CRLDistributionPoints(dps) => {
                for dp in &dps.points {
                    if let Some(DistributionPointName::FullName(names)) = &dp.distribution_point {
                        for name in names {
                            if let GeneralName::URI(uri) = name {
                                if uri.starts_with("http://") || uri.starts_with("https://") {
                                    crl_urls.push(uri.to_string());
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    (ocsp_urls, crl_urls, cert.raw_serial().to_vec())
}

pub(crate) fn decode_crl_bytes(body: &[u8]) -> Option<Vec<u8>> {
    if let Ok(text) = std::str::from_utf8(body) {
        if let Some(start) = text.find("-----BEGIN X509 CRL-----") {
            let after = &text[start + "-----BEGIN X509 CRL-----".len()..];
            if let Some(end) = after.find("-----END X509 CRL-----") {
                let b64: String = after[..end]
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect();
                if let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(b64) {
                    return Some(decoded);
                }
            }
        }
    }
    Some(body.to_vec())
}

/// How long an OCSP request may take (`OCSP_REQUEST_TIMEOUT_IN_MS`). One its check stops
/// waiting for runs on, and fills the cache for the next check.
const OCSP_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a CRL download may take (`CRL_DOWNLOAD_TIMEOUT_IN_MS`).
const CRL_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10);
/// How many of the OCSP responders, and of the CRLs, a certificate names are asked
/// (`MAX_SOURCES_PER_KIND`).
const MAX_SOURCES_PER_KIND: usize = 2;

/// A revocation answer, by `method`.
fn revocation_answer(
    status: &str,
    method: &str,
    revoked_at: Option<DateTime<Utc>>,
    reason: Option<String>,
) -> RevocationCheckOutcome {
    RevocationCheckOutcome {
        status: status.to_string(),
        method: Some(method.to_string()),
        revoked_at,
        reason,
        error: None,
    }
}

/// Asks the OCSP responder at `url` about the certificate of `serial`, with the issuer's next
/// update.
async fn ask_ocsp_responder(
    client: Client,
    url: String,
    request: Vec<u8>,
    serial: Vec<u8>,
) -> (OcspAnswer, Option<DateTime<Utc>>) {
    let response = match client
        .post(&url)
        .timeout(OCSP_REQUEST_TIMEOUT)
        .header(http::header::CONTENT_TYPE, "application/ocsp-request")
        .header(http::header::ACCEPT, "application/ocsp-response")
        .body(request)
        .send()
        .await
    {
        Ok(response) => response,
        Err(e) => {
            return (
                OcspAnswer::NoAnswer(format!("OCSP request failed: {e}")),
                None,
            )
        }
    };
    if !response.status().is_success() {
        return (
            OcspAnswer::NoAnswer(format!(
                "OCSP responder returned HTTP {}",
                response.status().as_u16()
            )),
            None,
        );
    }
    let body = match response.bytes().await {
        Ok(body) if body.len() <= MAX_OCSP_RESPONSE_BYTES => body,
        Ok(_) => {
            return (
                OcspAnswer::NoAnswer(format!(
                    "OCSP response is larger than {MAX_OCSP_RESPONSE_BYTES} bytes"
                )),
                None,
            )
        }
        Err(e) => {
            return (
                OcspAnswer::NoAnswer(format!("OCSP request failed: {e}")),
                None,
            )
        }
    };
    match parse_ocsp_response(&body, &serial) {
        Ok((ParsedOcspCertStatus::Good, next_update)) => (OcspAnswer::Good, next_update),
        Ok((ParsedOcspCertStatus::Revoked { revoked_at, reason }, next_update)) => {
            (OcspAnswer::Revoked { revoked_at, reason }, next_update)
        }
        Ok((ParsedOcspCertStatus::Unknown, _)) => (OcspAnswer::Unknown, None),
        Err(e) => (OcspAnswer::NoAnswer(e), None),
    }
}

/// Downloads the CRL at `url`. Given what its server named the copy kept, asks only whether
/// it has changed (`If-None-Match`, `If-Modified-Since`).
async fn download_crl(client: Client, url: String, kept: Option<Validators>) -> CrlDownload {
    let mut request = client.get(&url).timeout(CRL_DOWNLOAD_TIMEOUT).header(
        http::header::ACCEPT,
        "application/pkix-crl, application/x-pkcs7-crl, */*",
    );
    let kept = kept.filter(|named| !named.is_empty());
    if let Some(named) = &kept {
        if let Some(etag) = &named.etag {
            request = request.header(http::header::IF_NONE_MATCH, etag);
        }
        if let Some(last_modified) = &named.last_modified {
            request = request.header(http::header::IF_MODIFIED_SINCE, last_modified);
        }
    }
    let response = match request.send().await {
        Ok(response) => response,
        Err(e) => return CrlDownload::Failed(format!("CRL download failed: {e}")),
    };
    if response.status() == http::StatusCode::NOT_MODIFIED && kept.is_some() {
        return CrlDownload::NotModified;
    }
    if !response.status().is_success() {
        return CrlDownload::Failed(format!(
            "CRL server returned HTTP {}",
            response.status().as_u16()
        ));
    }
    let named = |header: http::header::HeaderName| {
        response
            .headers()
            .get(header)
            .and_then(|value| value.to_str().ok())
            .map(ToString::to_string)
    };
    let validators = Validators {
        etag: named(http::header::ETAG),
        last_modified: named(http::header::LAST_MODIFIED),
    };
    match response.bytes().await {
        Ok(body) if body.len() <= MAX_CRL_RESPONSE_BYTES => {
            CrlDownload::Body(body.to_vec(), validators)
        }
        Ok(_) => CrlDownload::Failed(format!(
            "CRL is larger than {} MB",
            MAX_CRL_RESPONSE_BYTES / (1024 * 1024)
        )),
        Err(e) => CrlDownload::Failed(format!("CRL download failed: {e}")),
    }
}

/// What an OCSP answer is kept by besides its responder: the SHA-256 of the issuer's key.
fn issuer_key_sha256(issuer_der: &[u8]) -> String {
    X509Certificate::from_der(issuer_der).map_or_else(
        |_| hex::encode(Sha256::digest(issuer_der)),
        |(_, issuer)| {
            hex::encode(Sha256::digest(
                issuer
                    .tbs_certificate
                    .subject_pki
                    .subject_public_key
                    .data
                    .as_ref(),
            ))
        },
    )
}

/// Checks certificate revocation via stapled OCSP, AIA OCSP HTTP responder, and CRL DP HTTP
/// fallback (`CertificateRevocationChecker.check`), with the answers and CRLs the probe keeps
/// between checks (`revocation_cache`). Never fails the check on transport/parse error
/// (reports `Unknown` like a browser and Node).
pub(crate) async fn check_certificate_revocation(
    leaf_der: &[u8],
    intermediates_der: &[Vec<u8>],
    extra_roots: &[CertificateDer<'static>],
    stapled_ocsp: &[u8],
    proxy: &ProbeProxy,
    timeout: Duration,
) -> RevocationCheckOutcome {
    check_certificate_revocation_with(
        revocation_cache::caches(),
        leaf_der,
        intermediates_der,
        extra_roots,
        stapled_ocsp,
        proxy,
        timeout,
    )
    .await
}

/// [`check_certificate_revocation`] with the answers and CRLs kept in `caches`. Each lookup
/// is waited for until `timeout` is up; one still under way then finishes on its own, and
/// fills the cache for the next check.
pub(crate) async fn check_certificate_revocation_with(
    caches: &Arc<RevocationCaches>,
    leaf_der: &[u8],
    intermediates_der: &[Vec<u8>],
    extra_roots: &[CertificateDer<'static>],
    stapled_ocsp: &[u8],
    proxy: &ProbeProxy,
    timeout: Duration,
) -> RevocationCheckOutcome {
    caches.observe_gauges();
    let (ocsp_urls, crl_urls, serial_bytes) = extract_revocation_urls(leaf_der);
    if serial_bytes.is_empty() {
        return RevocationCheckOutcome {
            status: "Unknown".to_string(),
            method: None,
            revoked_at: None,
            reason: None,
            error: Some("The certificate could not be read for revocation checking.".to_string()),
        };
    }

    // 1. Stapled OCSP from the TLS handshake.
    if !stapled_ocsp.is_empty() {
        if let Ok(status) = parse_ocsp_response_status(stapled_ocsp, &serial_bytes) {
            match status {
                ParsedOcspCertStatus::Good => {
                    return RevocationCheckOutcome {
                        status: "Not Revoked".to_string(),
                        method: Some("Stapled OCSP".to_string()),
                        revoked_at: None,
                        reason: None,
                        error: None,
                    };
                }
                ParsedOcspCertStatus::Revoked { revoked_at, reason } => {
                    return RevocationCheckOutcome {
                        status: "Revoked".to_string(),
                        method: Some("Stapled OCSP".to_string()),
                        revoked_at,
                        reason,
                        error: None,
                    };
                }
                ParsedOcspCertStatus::Unknown => {}
            }
        }
    }

    if ocsp_urls.is_empty() && crl_urls.is_empty() {
        return RevocationCheckOutcome {
            status: "Unknown".to_string(),
            method: None,
            revoked_at: None,
            reason: None,
            error: Some("The certificate names no OCSP responder and no CRL.".to_string()),
        };
    }

    let deadline = Instant::now() + timeout;
    let client = match proxy
        .for_checks(Client::builder())
        .timeout(CRL_DOWNLOAD_TIMEOUT)
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            return RevocationCheckOutcome {
                status: "Unknown".to_string(),
                method: None,
                revoked_at: None,
                reason: None,
                error: Some(format!("Failed to build revocation HTTP client: {e}")),
            };
        }
    };

    let issuer_der: Option<&[u8]> = intermediates_der.first().map(Vec::as_slice).or_else(|| {
        let (_, leaf) = X509Certificate::from_der(leaf_der).ok()?;
        let issuer_raw = leaf.tbs_certificate.issuer.as_raw();
        extra_roots
            .iter()
            .map(CertificateDer::as_ref)
            .find(|root_der| {
                X509Certificate::from_der(root_der)
                    .is_ok_and(|(_, c)| c.tbs_certificate.subject.as_raw() == issuer_raw)
            })
    });

    let mut last_error: Option<String> = None;

    // 2. Live OCSP responder from Authority Information Access.
    if !ocsp_urls.is_empty() {
        if let Some(issuer_bytes) = issuer_der {
            match build_ocsp_request_der(issuer_bytes, &serial_bytes) {
                Ok(req_der) => {
                    let issuer_key = issuer_key_sha256(issuer_bytes);
                    let serial_hex = hex::encode(strip_leading_zero_bytes(&serial_bytes));
                    for url in ocsp_urls.iter().take(MAX_SOURCES_PER_KIND) {
                        let remaining = deadline.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            last_error = Some("OCSP lookup timed out.".to_string());
                            break;
                        }
                        let ask = {
                            let (client, url) = (client.clone(), url.clone());
                            let (request, serial) = (req_der.clone(), serial_bytes.clone());
                            move || ask_ocsp_responder(client, url, request, serial)
                        };
                        let key = format!("{url} {issuer_key} {serial_hex}");
                        match caches.ocsp_answer(key, ask, remaining).await {
                            OcspAnswer::Good => {
                                return revocation_answer("Not Revoked", "OCSP", None, None);
                            }
                            OcspAnswer::Revoked { revoked_at, reason } => {
                                return revocation_answer("Revoked", "OCSP", revoked_at, reason);
                            }
                            OcspAnswer::Unknown => {
                                last_error = Some("OCSP responder answered unknown.".to_string());
                            }
                            OcspAnswer::NoAnswer(problem) => last_error = Some(problem),
                        }
                    }
                }
                Err(e) => last_error = Some(e),
            }
        }
    }

    // 3. CRL Distribution Points fallback.
    let issuer_fingerprint = issuer_der
        .map(|der| hex::encode(Sha256::digest(der)))
        .unwrap_or_default();
    for url in crl_urls.iter().take(MAX_SOURCES_PER_KIND) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            last_error = Some("CRL download timed out.".to_string());
            break;
        }
        let download = {
            let (client, url) = (client.clone(), url.clone());
            move |kept| download_crl(client, url, kept)
        };
        let key = format!("{url} {issuer_fingerprint}");
        match caches.crl(key, download, remaining).await {
            KeptCrl::Read { crl, .. } => {
                return match crl.revocation_of(&serial_bytes) {
                    Some((revoked_at, reason)) => {
                        revocation_answer("Revoked", "CRL", revoked_at, reason)
                    }
                    None => revocation_answer("Not Revoked", "CRL", None, None),
                };
            }
            KeptCrl::Unusable(problem) => last_error = Some(problem),
        }
    }

    RevocationCheckOutcome {
        status: "Unknown".to_string(),
        method: None,
        revoked_at: None,
        reason: None,
        error: last_error
            .or_else(|| Some("Could not determine certificate revocation status.".to_string())),
    }
}

/// Formats Node's `SSLMonitor.getSslMonitorResponse` timeout message.
fn ssl_timeout_message(timeout: Duration) -> String {
    format!(
        "SSL Certificate Monitor - the connection timed out after {}ms.",
        timeout.as_millis()
    )
}

/// Maps a rustls verification error to the Node.js TLS error code the platform keys off.
#[cfg_attr(not(test), allow(dead_code))]
fn map_rustls_error_code(err: &RustlsError, leaf_der: &[u8]) -> String {
    map_rustls_error_code_with_chain(err, leaf_der, &[])
}

/// Maps a rustls verification error to Node/OpenSSL's error code, distinguishing a self-signed
/// leaf (`DEPTH_ZERO_SELF_SIGNED_CERT`) from an untrusted self-signed CA root presented in the
/// certificate chain (`SELF_SIGNED_CERT_IN_CHAIN`).
fn map_rustls_error_code_with_chain(
    err: &RustlsError,
    leaf_der: &[u8],
    intermediates: &[CertificateDer<'_>],
) -> String {
    use rustls::CertificateError as Cert;
    // WebPKI failures arrive as the `*Context` variants, whose messages differ from the
    // variant names.
    let code = match err {
        RustlsError::InvalidCertificate(Cert::Expired | Cert::ExpiredContext { .. }) => {
            "CERT_HAS_EXPIRED"
        }
        RustlsError::InvalidCertificate(Cert::NotValidYet | Cert::NotValidYetContext { .. }) => {
            "CERT_NOT_YET_VALID"
        }
        RustlsError::InvalidCertificate(
            Cert::NotValidForName | Cert::NotValidForNameContext { .. },
        ) => "ERR_TLS_CERT_ALTNAME_INVALID",
        _ if parse_x509_der(leaf_der).is_ok_and(|c| c.is_self_signed) => {
            "DEPTH_ZERO_SELF_SIGNED_CERT"
        }
        _ if intermediates
            .iter()
            .any(|cert| parse_x509_der(cert.as_ref()).is_ok_and(|c| c.is_self_signed)) =>
        {
            "SELF_SIGNED_CERT_IN_CHAIN"
        }
        _ => "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
    };
    code.to_string()
}

/// Maps a negotiated rustls `NamedGroup` to Node's post-quantum hybrid group label
/// (`PQC_HYBRID_GROUPS` in `SslMonitor.ts`).
fn pqc_group_name(group: NamedGroup) -> Option<&'static str> {
    match group {
        NamedGroup::X25519MLKEM768 => Some("X25519MLKEM768"),
        NamedGroup::secp256r1MLKEM768 => Some("SecP256r1MLKEM768"),
        NamedGroup::secp384r1MLKEM1024 => Some("SecP384r1MLKEM1024"),
        _ => None,
    }
}

/// Maximum duration each post-quantum probe handshake may wait (`DEFAULT_PQC_PROBE_TIMEOUT_IN_MS`).
const DEFAULT_PQC_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// Minimum remaining budget to attempt a PQC probe handshake (`MIN_PQC_PROBE_TIMEOUT_IN_MS`).
const MIN_PQC_PROBE_TIMEOUT: Duration = Duration::from_millis(200);

/// Probes whether a TLS 1.3 server accepts any post-quantum hybrid ML-KEM key exchange group
/// (`X25519MLKEM768`, `SecP256r1MLKEM768`, `SecP384r1MLKEM1024`), returning
/// `(supports_post_quantum_key_exchange, post_quantum_key_exchange_group)`.
/// Returns `(None, None)` when the probe is indeterminate (timeout / connection error).
async fn probe_post_quantum_key_exchange(
    resolver: &dyn HostResolver,
    host: &str,
    port: u16,
    timeout: Duration,
) -> (Option<bool>, Option<String>) {
    let clean_host = strip_ipv6_brackets(host);
    let probe_timeout = cap_attempt_timeout(timeout.min(DEFAULT_PQC_PROBE_TIMEOUT), Duration::ZERO);
    if probe_timeout < MIN_PQC_PROBE_TIMEOUT {
        return (None, None);
    }
    let server_name = if let Ok(ip) = clean_host.parse::<IpAddr>() {
        ServerName::IpAddress(ip.into())
    } else if let Ok(sn) = ServerName::try_from(clean_host.to_string()) {
        sn
    } else {
        return (None, None);
    };

    let mut provider = aws_lc_rs::default_provider();
    provider.kx_groups = vec![
        aws_lc_rs::kx_group::X25519MLKEM768,
        aws_lc_rs::kx_group::SECP256R1MLKEM768,
        aws_lc_rs::kx_group::SECP384R1MLKEM1024,
    ];
    let provider = Arc::new(provider);
    let captured = Arc::new(Mutex::new(CapturedTlsState::default()));
    let verifier = Arc::new(LenientCapturingVerifier {
        captured,
        provider: Arc::clone(&provider),
    });
    let Ok(cfg_builder) = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
    else {
        return (None, None);
    };
    let tls_config = cfg_builder
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();

    let deadline = tokio::time::Instant::now() + probe_timeout;
    let Ok(conn) = connect_host(resolver, clean_host, port, deadline).await else {
        return (None, None);
    };
    let connector = TlsConnector::from(Arc::new(tls_config));
    match tokio::time::timeout_at(deadline, connector.connect(server_name, conn.stream)).await {
        Ok(Ok(stream)) => {
            let (_, tls_conn) = stream.get_ref();
            let group = tls_conn
                .negotiated_key_exchange_group()
                .and_then(|g| pqc_group_name(g.name()))
                .map(ToString::to_string);
            (Some(group.is_some()), group)
        }
        Ok(Err(io_err)) => {
            // A TLS alert/handshake rejection means the peer refused all ML-KEM groups.
            let is_tls_rejection = io_err.kind() == std::io::ErrorKind::InvalidData
                || io_err
                    .get_ref()
                    .and_then(|e| e.downcast_ref::<RustlsError>())
                    .is_some();
            if is_tls_rejection {
                (Some(false), None)
            } else {
                (None, None)
            }
        }
        Err(_) => (None, None),
    }
}

/// Why a check read no certificate: what it says, and whether it ran out of time.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message}")]
pub struct SslCheckFailure {
    /// The failure cause.
    pub message: String,
    /// Whether the connection or the handshake ran out of time.
    pub is_timeout: bool,
}

impl SslCheckFailure {
    /// A failure that took no longer than it was given.
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            is_timeout: false,
        }
    }

    /// A connection or handshake that ran out of time.
    fn timed_out(message: String) -> Self {
        Self {
            message,
            is_timeout: true,
        }
    }
}

/// What an SSL Certificate check found once its attempts were done (`SSLMonitor.ping`).
#[derive(Debug, Clone)]
pub(crate) struct SslCheckOutcome {
    /// Whether a TLS handshake completed and a certificate was read.
    pub(crate) is_online: bool,
    /// Whether the last attempt ran out of time; `None` when it read a certificate.
    pub(crate) is_timeout: Option<bool>,
    /// Why the server could not be reached, or why its certificate is not valid.
    pub(crate) failure_cause: String,
    /// How long the handshake took, when one completed.
    pub(crate) response_time_in_ms: Option<f64>,
    /// The certificate, or (reaching none) that no valid certificate was seen.
    pub(crate) ssl_response: SslMonitorResponse,
    /// Every attempt.
    pub(crate) probe_attempts: Vec<ProbeAttempt>,
}

/// How an SSL check reaches the server: directly, its name looked up by the resolver, or
/// through a tunnel the probe's proxy opens, as the Node probe's `SSLMonitor` went through it.
#[derive(Clone, Copy)]
enum Route<'a> {
    Direct(&'a dyn HostResolver),
    Tunnel(&'a Url),
}

/// Checks the certificate `host:port` serves as the TS probe's `SSLMonitor.ping` does: a
/// server that cannot be reached, or whose certificate is not valid, is tried again a second
/// later, `retries` times, since the next connection may reach another backend or a
/// certificate just replaced. It goes through `proxy`'s tunnel unless `NO_PROXY` names it.
pub(crate) async fn check_certificate(
    host: &str,
    port: u16,
    timeout: Duration,
    retries: u32,
    trusted_cas: &TrustedCas,
    proxy: &ProbeProxy,
    check_revocation: bool,
) -> SslCheckOutcome {
    let route = match proxy.tunnel_for(host, port) {
        Some(proxy) => Route::Tunnel(proxy),
        None => Route::Direct(&SystemResolver),
    };
    check_certificate_with(
        route,
        host,
        port,
        timeout,
        retries,
        trusted_cas.certificates(),
        proxy,
        check_revocation,
    )
    .await
}

/// [`check_certificate`] reaching `host` by `route` and trusting `extra_roots` too.
#[allow(clippy::too_many_arguments)]
async fn check_certificate_with(
    route: Route<'_>,
    host: &str,
    port: u16,
    timeout: Duration,
    retries: u32,
    extra_roots: &[CertificateDer<'static>],
    proxy: &ProbeProxy,
    check_revocation: bool,
) -> SslCheckOutcome {
    let mut attempts = Vec::new();
    loop {
        let attempt_number = attempts.len() as u32 + 1;
        let attempted_at = Utc::now();
        let started = Instant::now();
        let timeout = cap_attempt_timeout(timeout, Duration::ZERO);
        let outcome = match check_ssl_via_opts(
            route,
            host,
            port,
            timeout,
            extra_roots,
            proxy,
            check_revocation,
        )
        .await
        {
            Ok(certificate) => SslCheckOutcome {
                is_online: true,
                is_timeout: None,
                // The validation problem, for whoever gets paged.
                failure_cause: certificate
                    .certificate_validation_error
                    .clone()
                    .unwrap_or_default(),
                response_time_in_ms: certificate.response_time_in_ms,
                ssl_response: certificate,
                probe_attempts: Vec::new(),
            },
            Err(failure) => SslCheckOutcome {
                is_online: false,
                is_timeout: Some(failure.is_timeout),
                failure_cause: failure.message,
                response_time_in_ms: None,
                // No certificate was seen: not one signed by a CA either, and the validation
                // fields stay empty, as no certificate failed them.
                ssl_response: SslMonitorResponse {
                    is_valid_certificate: Some(false),
                    is_self_signed: Some(false),
                    certificate_validation_error: Some(String::new()),
                    certificate_validation_error_code: Some(String::new()),
                    ..SslMonitorResponse::default()
                },
                probe_attempts: Vec::new(),
            },
        };
        let is_valid = outcome.ssl_response.is_valid_certificate != Some(false);
        attempts.push(ProbeAttempt {
            attempt_number,
            attempted_at,
            response_received_at: Utc::now(),
            response_time_in_ms: Some(started.elapsed().as_millis() as f64),
            response_code: None,
            is_online: outcome.is_online,
            failure_cause: (!(outcome.is_online && is_valid))
                .then(|| outcome.failure_cause.clone()),
        });
        if (!outcome.is_online || !is_valid) && can_retry(attempt_number, retries) {
            tokio::time::sleep(RETRY_PAUSE).await;
            continue;
        }
        let mut final_outcome = SslCheckOutcome {
            probe_attempts: attempts,
            ..outcome
        };
        // If TLS 1.3 succeeded with a classical group (primary handshake didn't already confirm
        // PQC), probe once for ML-KEM support after retries settle (`SslMonitor.ts:297`), never
        // bypassing a configured HTTP/HTTPS proxy.
        if final_outcome.is_online
            && final_outcome
                .ssl_response
                .supports_post_quantum_key_exchange
                .is_none()
            && final_outcome.ssl_response.tls_protocol.as_deref() == Some("TLSv1.3")
        {
            if let Route::Direct(resolver) = route {
                let (supports_pqc, pqc_group) =
                    probe_post_quantum_key_exchange(resolver, host, port, timeout).await;
                final_outcome
                    .ssl_response
                    .supports_post_quantum_key_exchange = supports_pqc;
                final_outcome.ssl_response.post_quantum_key_exchange_group = pqc_group;
            }
        }
        return final_outcome;
    }
}

/// Connects to `host:port` over TLS, parses the leaf X.509 certificate, validates
/// chain + hostname against WebPKI roots (plus optional `extra_roots`), performs a lenient
/// second handshake on certificate validation failure, runs OCSP/CRL revocation checks on
/// valid certificates, and returns `SslMonitorResponse`.
pub async fn check_ssl(
    host: &str,
    port: u16,
    timeout: Duration,
    extra_roots: &[CertificateDer<'static>],
) -> Result<SslMonitorResponse, SslCheckFailure> {
    check_ssl_with(&SystemResolver, host, port, timeout, extra_roots).await
}

/// The failure for connecting to `host:port` failing with `error`.
fn connect_failure(
    host: &str,
    port: u16,
    timeout: Duration,
    error: HostConnectError,
) -> SslCheckFailure {
    let why = match error {
        HostConnectError::LookupTimedOut | HostConnectError::TimedOut { .. } => {
            return SslCheckFailure::timed_out(ssl_timeout_message(timeout));
        }
        HostConnectError::Lookup(e) => e.to_string(),
        HostConnectError::NoAddresses => "could not resolve to any address".to_string(),
        HostConnectError::Refused(errors) => match errors.as_slice() {
            [only] => only.error.to_string(),
            _ => describe_attempts(&errors),
        },
    };
    SslCheckFailure::new(format!("TCP connect to {host}:{port} failed: {why}"))
}

/// [`check_ssl`] resolving `host` through `resolver`. The connect tries the host's addresses as
/// Node's `net.connect` does, as the TS probe's `https.request` did.
async fn check_ssl_with(
    resolver: &dyn HostResolver,
    host: &str,
    port: u16,
    timeout: Duration,
    extra_roots: &[CertificateDer<'static>],
) -> Result<SslMonitorResponse, SslCheckFailure> {
    let proxy = ProbeProxy::default();
    check_ssl_via_opts(
        Route::Direct(resolver),
        host,
        port,
        timeout,
        extra_roots,
        &proxy,
        true,
    )
    .await
}

async fn open_ssl_transport(
    route: Route<'_>,
    host: &str,
    port: u16,
    timeout: Duration,
    deadline: tokio::time::Instant,
    extra_roots: &[CertificateDer<'static>],
) -> Result<Box<dyn Tunnel>, SslCheckFailure> {
    match route {
        Route::Direct(resolver) => Ok(Box::new(
            connect_host(resolver, host, port, deadline)
                .await
                .map_err(|error| connect_failure(host, port, timeout, error))?
                .stream,
        )),
        Route::Tunnel(proxy) => tokio::time::timeout_at(
            deadline,
            open_tunnel(proxy, &authority(host, port), extra_roots),
        )
        .await
        .map_err(|_| SslCheckFailure::timed_out(ssl_timeout_message(timeout)))?
        .map_err(|error| {
            SslCheckFailure::new(format!("TCP connect to {host}:{port} failed: {error}"))
        }),
    }
}

/// [`check_ssl`] reaching `host` by `route`, with two-pass strict->lenient handshaking and
/// optional OCSP/CRL revocation checking.
async fn check_ssl_via_opts(
    route: Route<'_>,
    host: &str,
    port: u16,
    timeout: Duration,
    extra_roots: &[CertificateDer<'static>],
    proxy: &ProbeProxy,
    check_revocation: bool,
) -> Result<SslMonitorResponse, SslCheckFailure> {
    let start = Instant::now();
    let provider = Arc::new(aws_lc_rs::default_provider());
    let mut root_store = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    for root in extra_roots {
        let _ = root_store.add(root.clone());
    }
    let strict =
        WebPkiServerVerifier::builder_with_provider(Arc::new(root_store), Arc::clone(&provider))
            .build()
            .ok()
            .ok_or(SslCheckFailure::new("failed to build WebPKI verifier"))?;

    let clean_host = strip_ipv6_brackets(host);
    let server_name = if let Ok(ip) = clean_host.parse::<IpAddr>() {
        ServerName::IpAddress(ip.into())
    } else {
        ServerName::try_from(clean_host.to_string())
            .map_err(|e| SslCheckFailure::new(format!("invalid TLS server name '{host}': {e}")))?
    };

    // Pass 1: Strict handshake (`rejectUnauthorized: true`).
    let strict_captured = Arc::new(Mutex::new(CapturedTlsState::default()));
    let strict_verifier = Arc::new(StrictCapturingVerifier {
        strict,
        captured: Arc::clone(&strict_captured),
        provider: Arc::clone(&provider),
    });
    let strict_tls_config = ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .ok()
        .ok_or(SslCheckFailure::new("TLS config error"))?
        .dangerous()
        .with_custom_certificate_verifier(strict_verifier)
        .with_no_client_auth();

    let deadline = tokio::time::Instant::now() + timeout;
    let tcp = open_ssl_transport(route, clean_host, port, timeout, deadline, extra_roots).await?;
    let strict_connector = TlsConnector::from(Arc::new(strict_tls_config));
    let strict_handshake =
        tokio::time::timeout(timeout, strict_connector.connect(server_name.clone(), tcp))
            .await
            .map_err(|_| SslCheckFailure::timed_out(ssl_timeout_message(timeout)))?;

    let (
        tls_protocol,
        tls_cipher,
        negotiated_pqc_group,
        leaf_der,
        intermediates_der,
        stapled_ocsp,
        validation_error,
    ) = match strict_handshake {
        Ok(tls_stream) => {
            let (_, conn) = tls_stream.get_ref();
            let suite = conn.negotiated_cipher_suite();
            let tls_protocol = suite.map(|cs| {
                match cs {
                    rustls::SupportedCipherSuite::Tls12(_) => "TLSv1.2",
                    rustls::SupportedCipherSuite::Tls13(_) => "TLSv1.3",
                }
                .to_string()
            });
            let tls_cipher = suite.map(|cs| format!("{:?}", cs.suite()));
            let negotiated_pqc_group = conn
                .negotiated_key_exchange_group()
                .and_then(|g| pqc_group_name(g.name()))
                .map(ToString::to_string);
            let state = strict_captured.lock();
            let leaf = state
                .leaf_der
                .clone()
                .ok_or(SslCheckFailure::new("TLS peer presented no certificate"))?;
            (
                tls_protocol,
                tls_cipher,
                negotiated_pqc_group,
                leaf,
                state.intermediates_der.clone(),
                state.stapled_ocsp.clone(),
                None,
            )
        }
        Err(strict_err) => {
            let captured_err = strict_captured.lock().validation_error.clone();
            let Some((code, msg)) = captured_err else {
                // Non-certificate handshake failure (e.g. plaintext server, EOF, protocol error):
                // do NOT perform a lenient second pass.
                return Err(SslCheckFailure::new(format!(
                    "TLS handshake with {clean_host}:{port} failed: {strict_err}"
                )));
            };

            // Pass 2: Lenient handshake (`rejectUnauthorized: false`) to inspect cert details,
            // negotiated protocol, and cipher after Pass 1 rejected the certificate.
            let lenient_captured = Arc::new(Mutex::new(CapturedTlsState::default()));
            let lenient_verifier = Arc::new(LenientCapturingVerifier {
                captured: Arc::clone(&lenient_captured),
                provider: Arc::clone(&provider),
            });
            let lenient_tls_config = ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .ok()
                .ok_or(SslCheckFailure::new("TLS config error"))?
                .dangerous()
                .with_custom_certificate_verifier(lenient_verifier)
                .with_no_client_auth();

            let lenient_deadline = tokio::time::Instant::now() + timeout;
            let lenient_tcp = open_ssl_transport(
                route,
                clean_host,
                port,
                timeout,
                lenient_deadline,
                extra_roots,
            )
            .await?;
            let lenient_connector = TlsConnector::from(Arc::new(lenient_tls_config));
            let lenient_stream =
                tokio::time::timeout(timeout, lenient_connector.connect(server_name, lenient_tcp))
                    .await
                    .map_err(|_| SslCheckFailure::timed_out(ssl_timeout_message(timeout)))?
                    .map_err(|e| {
                        SslCheckFailure::new(format!(
                            "TLS handshake with {clean_host}:{port} failed: {e}"
                        ))
                    })?;

            let (_, conn) = lenient_stream.get_ref();
            let suite = conn.negotiated_cipher_suite();
            let tls_protocol = suite.map(|cs| {
                match cs {
                    rustls::SupportedCipherSuite::Tls12(_) => "TLSv1.2",
                    rustls::SupportedCipherSuite::Tls13(_) => "TLSv1.3",
                }
                .to_string()
            });
            let tls_cipher = suite.map(|cs| format!("{:?}", cs.suite()));
            let negotiated_pqc_group = conn
                .negotiated_key_exchange_group()
                .and_then(|g| pqc_group_name(g.name()))
                .map(ToString::to_string);
            let state = lenient_captured.lock();
            let leaf = state
                .leaf_der
                .clone()
                .ok_or(SslCheckFailure::new("TLS peer presented no certificate"))?;
            (
                tls_protocol,
                tls_cipher,
                negotiated_pqc_group,
                leaf,
                state.intermediates_der.clone(),
                state.stapled_ocsp.clone(),
                Some((code, msg)),
            )
        }
    };

    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    let parsed = parse_x509_der(&leaf_der).map_err(|e| SslCheckFailure::new(e.to_string()))?;

    let (mut is_valid, mut err_code, mut err_msg) = match validation_error {
        None => (true, None, None),
        Some((code, msg)) => (false, Some(code), Some(msg)),
    };

    // Matches `SslMonitor.ts`: self-signed covers both DEPTH_ZERO_SELF_SIGNED_CERT and
    // SELF_SIGNED_CERT_IN_CHAIN (private CA root presented in the chain).
    let is_self_signed = parsed.is_self_signed
        || matches!(
            err_code.as_deref(),
            Some("DEPTH_ZERO_SELF_SIGNED_CERT" | "SELF_SIGNED_CERT_IN_CHAIN")
        );

    let (supports_post_quantum_key_exchange, post_quantum_key_exchange_group) =
        if let Some(group) = negotiated_pqc_group {
            (Some(true), Some(group))
        } else if tls_protocol.as_deref().is_some_and(|p| p != "TLSv1.3") {
            (Some(false), None)
        } else {
            (None, None)
        };

    // Revocation check runs only when strict validation passed and revocation checking is enabled.
    let revocation = if check_revocation && is_valid {
        let rev = check_certificate_revocation(
            &leaf_der,
            &intermediates_der,
            extra_roots,
            &stapled_ocsp,
            proxy,
            DEFAULT_REVOCATION_CHECK_TIMEOUT,
        )
        .await;
        if rev.status == "Revoked" {
            is_valid = false;
            err_code = Some("CERT_REVOKED".to_string());
            err_msg = Some(describe_revocation(&rev));
        }
        Some(rev)
    } else {
        None
    };

    Ok(SslMonitorResponse {
        is_valid_certificate: Some(is_valid),
        certificate_validation_error: err_msg,
        certificate_validation_error_code: err_code,
        is_self_signed: Some(is_self_signed),
        revocation_status: revocation.as_ref().map(|r| r.status.clone()),
        revocation_check_method: revocation.as_ref().and_then(|r| r.method.clone()),
        revoked_at: revocation.as_ref().and_then(|r| r.revoked_at),
        revocation_reason: revocation.as_ref().and_then(|r| r.reason.clone()),
        revocation_check_error: revocation.as_ref().and_then(|r| r.error.clone()),
        created_at: parsed.created_at,
        expires_at: parsed.expires_at,
        common_name: parsed.common_name,
        organizational_unit: parsed.organizational_unit,
        organization: parsed.organization,
        locality: parsed.locality,
        state: parsed.state,
        country: parsed.country,
        issuer: parsed.issuer,
        serial_number: parsed.serial_number,
        fingerprint: Some(parsed.fingerprint),
        fingerprint256: Some(parsed.fingerprint256),
        subject_alt_names: if parsed.subject_alt_names.is_empty() {
            None
        } else {
            Some(parsed.subject_alt_names)
        },
        tls_protocol,
        tls_cipher,
        public_key_algorithm: parsed.public_key_algorithm,
        supports_post_quantum_key_exchange,
        post_quantum_key_exchange_group,
        response_time_in_ms: Some(elapsed_ms),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy_tunnel::tests::{FakeProxy, ProxyAnswer};
    use crate::test_support::{joined, localhost_leaf, serve, FakeResolver, TestCa};
    use axum::{routing::get, routing::post, Router};
    use rustls::pki_types::PrivateKeyDer;
    use rustls::ServerConfig;
    use std::error::Error;
    use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::AsyncWriteExt;
    use tokio::net::{TcpListener, TcpSocket, TcpStream};
    use tokio::task::JoinHandle;
    use tokio_rustls::server::TlsStream;
    use tokio_rustls::TlsAcceptor;

    type BoxError = Box<dyn Error + Send + Sync>;
    type TestResult<T = ()> = Result<T, BoxError>;

    const CN_OID: &[u8] = &[0x55, 0x04, 0x03];
    const ORG_OID: &[u8] = &[0x55, 0x04, 0x0a];
    const SAN_OID: &[u8] = &[0x55, 0x1d, 0x11];
    const ED25519_OID: &[u8] = &[0x2b, 0x65, 0x70];

    /// DER-encodes `content` under `tag`, using the long length form from 128 bytes on.
    fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        match u8::try_from(content.len()) {
            Ok(short) if short < 0x80 => out.push(short),
            _ => {
                let len = content.len().to_be_bytes();
                let significant = &len[len.iter().take_while(|&&b| b == 0).count()..];
                out.push(0x80 | significant.len() as u8);
                out.extend_from_slice(significant);
            }
        }
        out.extend_from_slice(content);
        out
    }

    /// A `Name` with one single-attribute RDN per `(oid, value)`.
    fn der_name(attributes: &[(&[u8], &str)]) -> Vec<u8> {
        let rdns: Vec<u8> = attributes
            .iter()
            .flat_map(|(oid, value)| {
                let atv = [der_tlv(0x06, oid), der_tlv(0x0c, value.as_bytes())].concat();
                der_tlv(0x31, &der_tlv(0x30, &atv))
            })
            .collect();
        der_tlv(0x30, &rdns)
    }

    /// A self-signed, Ed25519-keyed certificate whose TBS ends with `after_spki`.
    fn synthetic_certificate(subject: &[u8], after_spki: &[u8]) -> Vec<u8> {
        let sig_alg = der_tlv(0x30, &der_tlv(0x06, ED25519_OID));
        let validity = [
            der_tlv(0x17, b"250101000000Z"),
            der_tlv(0x18, b"20300101000000Z"),
        ]
        .concat();
        let spki = [sig_alg.clone(), der_tlv(0x03, &[0x00, 0xaa, 0xbb])].concat();
        let tbs = [
            der_tlv(0xa0, &der_tlv(0x02, &[2])),
            der_tlv(0x02, &[0x01, 0x23, 0x45]),
            sig_alg.clone(),
            subject.to_vec(),
            der_tlv(0x30, &validity),
            subject.to_vec(),
            der_tlv(0x30, &spki),
            after_spki.to_vec(),
        ]
        .concat();
        der_tlv(
            0x30,
            &[der_tlv(0x30, &tbs), sig_alg, der_tlv(0x03, &[0x00, 0x01])].concat(),
        )
    }

    /// An `Extension` SEQUENCE for `oid` with `rest` (critical flag and/or extnValue).
    fn extension(oid: &[u8], rest: &[u8]) -> Vec<u8> {
        der_tlv(0x30, &[der_tlv(0x06, oid), rest.to_vec()].concat())
    }

    /// The `[3]` extensions field holding `extensions`.
    fn extensions_field(extensions: &[Vec<u8>]) -> Vec<u8> {
        der_tlv(0xa3, &der_tlv(0x30, &extensions.concat()))
    }

    fn time(tag: u8, value: &[u8]) -> DerTlv<'_> {
        DerTlv {
            tag,
            raw: &[],
            value,
            rest: &[],
        }
    }

    fn certificate_with_sans(common_name: Option<&str>, sans: &[&str]) -> ParsedX509Certificate {
        ParsedX509Certificate {
            common_name: common_name.map(str::to_string),
            organization: None,
            organizational_unit: None,
            locality: None,
            state: None,
            country: None,
            issuer: None,
            serial_number: None,
            fingerprint: String::new(),
            fingerprint256: String::new(),
            subject_alt_names: sans.iter().map(|san| san.to_string()).collect(),
            created_at: None,
            expires_at: None,
            public_key_algorithm: None,
            is_self_signed: false,
        }
    }

    // -- Hostname matching -------------------------------------------------------------------

    #[test]
    fn hostname_patterns_match_exact_names_and_single_label_wildcards() {
        assert!(hostname_matches_pattern(
            "status.example.com",
            "Status.Example.COM."
        ));
        assert!(hostname_matches_pattern("api.example.com", "*.example.com"));
        assert!(!hostname_matches_pattern(
            "a.b.example.com",
            "*.example.com"
        ));
        assert!(!hostname_matches_pattern(".example.com", "*.example.com"));
        assert!(!hostname_matches_pattern("example.com", "*.example.com"));
        // The wildcard must stand for a whole label, not a name suffix.
        assert!(!hostname_matches_pattern("badexample.com", "*.example.com"));
        assert!(!hostname_matches_pattern("evil.org", "*.example.com"));
    }

    #[test]
    fn certificates_match_hosts_by_san_before_common_name() {
        let with_sans =
            certificate_with_sans(Some("cn.example.com"), &["*.example.com", "10.0.0.1"]);
        assert!(with_sans.matches_host("API.example.com."));
        assert!(with_sans.matches_host("10.0.0.1"));
        // The common name is ignored once SANs are present.
        assert!(!with_sans.matches_host("cn.example.org"));

        let cn_only = certificate_with_sans(Some("only-cn.example.com"), &[]);
        assert!(cn_only.matches_host("only-cn.example.com"));
        assert!(!cn_only.matches_host("other.example.com"));
        assert!(!certificate_with_sans(None, &[]).matches_host("any.example.com"));
    }

    // -- DER primitives ----------------------------------------------------------------------

    #[test]
    fn der_reader_handles_long_form_lengths_and_rejects_truncation() -> TestResult {
        let long = der_tlv(0x04, &[7u8; 300]);
        assert_eq!(long[..4], [0x04, 0x82, 0x01, 0x2c]);
        let input = [long, vec![0x05, 0x00]].concat();
        let tlv = read_tlv(&input)?;
        assert_eq!((tlv.tag, tlv.value.len(), tlv.raw.len()), (0x04, 300, 304));
        assert_eq!(tlv.rest, [0x05, 0x00]);
        let four_octets = read_tlv(&[0x04, 0x84, 0, 0, 0, 1, 0xff])?;
        assert_eq!(four_octets.value, [0xff]);

        for malformed in [
            &[][..],
            &[0x30],                         // no length
            &[0x30, 0x80],                   // indefinite length
            &[0x30, 0x85, 0, 0, 0, 0, 1, 0], // more than 4 length octets
            &[0x30, 0x82, 0x01],             // truncated length
            &[0x30, 0x05, 0x01],             // value past the buffer
        ] {
            assert!(read_tlv(malformed).is_err(), "{malformed:02x?}");
        }
        Ok(())
    }

    #[test]
    fn oids_decode_into_dotted_arcs() -> TestResult {
        assert_eq!(decode_oid(&[0x55, 0x04, 0x03])?, "2.5.4.3");
        assert_eq!(
            decode_oid(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01])?,
            "1.2.840.113549.1.1.1"
        );
        assert_eq!(decode_oid(&[0x06])?, "0.6");
        // Regression: a first subidentifier >= 80 always belongs to arc 2, even when it
        // needs several bytes (2.999.1 is 88 37 01).
        assert_eq!(decode_oid(&[0x88, 0x37, 0x01])?, "2.999.1");
        assert_eq!(decode_oid(&[0x78])?, "2.40");
        assert!(decode_oid(&[]).is_err());
        assert!(decode_oid(&[0x2b, 0x81]).is_err());
        Ok(())
    }

    #[test]
    fn oid_arcs_beyond_64_bits_are_rejected() {
        // Regression: 2.5.4.(2^64 + 3) used to wrap around to 2.5.4.3 (commonName).
        assert_eq!(
            decode_oid(&[0x55, 0x04, 0x82, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x03]),
            Err(X509Error::MalformedDer("OID arc overflow".to_string()))
        );
        // u64::MAX itself still fits.
        assert_eq!(
            decode_oid(&[0x55, 0x81, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f]),
            Ok(format!("2.5.{}", u64::MAX))
        );
    }

    // -- Validity times ----------------------------------------------------------------------

    #[test]
    fn validity_times_parse_utc_and_generalized_time() -> TestResult {
        let rfc3339 = |tlv: DerTlv<'_>| parse_x509_time(&tlv).map(|t| t.to_rfc3339());
        assert_eq!(
            rfc3339(time(0x17, b"991231235959Z"))?,
            "1999-12-31T23:59:59+00:00"
        );
        assert_eq!(
            rfc3339(time(0x17, b"490101000000Z"))?,
            "2049-01-01T00:00:00+00:00"
        );
        assert_eq!(
            rfc3339(time(0x18, b"20300615123456Z"))?,
            "2030-06-15T12:34:56+00:00"
        );
        Ok(())
    }

    #[test]
    fn malformed_validity_times_are_rejected() {
        for (tag, value) in [
            (0x17, &b"25010100000"[..]), // too short
            (0x18, b"203001010000"),     // too short
            (0x17, b"2501010000+0Z"),    // non-digit
            (0x17, b"251399000000Z"),    // month 13
            (0x17, b"250101259999Z"),    // hour 25
            (0x17, &[0xff; 13]),         // not text
            // Regression: multi-byte UTF-8 used to panic when sliced mid-character.
            (0x17, "2\u{e9}0101000000Z".as_bytes()),
        ] {
            assert!(parse_x509_time(&time(tag, value)).is_err(), "{value:02x?}");
        }
        assert_eq!(
            parse_x509_time(&time(0x04, b"250101000000Z")),
            Err(X509Error::InvalidTime("unexpected tag 0x04".to_string()))
        );
    }

    // -- Certificate fields ------------------------------------------------------------------

    #[test]
    fn spki_algorithms_are_named_by_key_type_and_curve() {
        let ec_public_key = der_tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01]);
        let spki = |algorithm: &[u8]| parse_spki_algorithm(&der_tlv(0x30, algorithm));
        let rsa = der_tlv(
            0x06,
            &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01],
        );
        assert_eq!(spki(&rsa).as_deref(), Some("RSA"));
        for (curve, name) in [
            (
                &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07][..],
                "ECDSA (P-256)",
            ),
            (&[0x2b, 0x81, 0x04, 0x00, 0x22], "ECDSA (P-384)"),
            (&[0x2b, 0x81, 0x04, 0x00, 0x23], "ECDSA (P-521)"),
            (&[0x2b, 0x81, 0x04, 0x00, 0x0a], "ECDSA"),
        ] {
            let algorithm = [ec_public_key.clone(), der_tlv(0x06, curve)].concat();
            assert_eq!(spki(&algorithm).as_deref(), Some(name));
        }
        assert_eq!(spki(&ec_public_key).as_deref(), Some("ECDSA"));
        assert_eq!(
            spki(&der_tlv(0x06, ED25519_OID)).as_deref(),
            Some("Ed25519")
        );
        assert_eq!(
            spki(&der_tlv(0x06, &[0x2b, 0x65, 0x71])).as_deref(),
            Some("Ed448")
        );
        assert_eq!(spki(&der_tlv(0x06, CN_OID)).as_deref(), Some("2.5.4.3"));
        assert_eq!(parse_spki_algorithm(&[]), None);
    }

    #[test]
    fn subject_alt_names_keep_dns_names_and_ip_addresses() {
        let mut v6 = [0u8; 16];
        v6[15] = 1;
        let names = [
            der_tlv(0x82, b" www.example.com "),
            der_tlv(0x82, b"  "),                        // blank dNSName
            der_tlv(0x87, &[192, 0, 2, 1]),              // IPv4
            der_tlv(0x87, &v6),                          // IPv6
            der_tlv(0x87, &[10, 0, 0, 0, 255, 0, 0, 0]), // address + mask: not a host
            der_tlv(0x81, b"admin@example.com"),         // rfc822Name: ignored
            vec![0x82, 0x7f, b'x'],                      // truncated: ends the list
            der_tlv(0x82, b"after.truncation.example"),
        ]
        .concat();
        assert_eq!(
            parse_san_extension(&der_tlv(0x30, &names)),
            ["www.example.com", "192.0.2.1", "::1"]
        );
        assert!(parse_san_extension(&[]).is_empty());
    }

    #[test]
    fn names_skip_malformed_and_unknown_attributes() {
        let rdn = |atv: Vec<u8>| der_tlv(0x31, &der_tlv(0x30, &atv));
        let name = [
            rdn(der_tlv(0x04, b"not-an-oid")),
            rdn(Vec::new()),            // empty attribute
            rdn(der_tlv(0x06, CN_OID)), // no value
            rdn([der_tlv(0x06, &[0x55, 0x04, 0x83]), der_tlv(0x0c, b"x")].concat()), // bad OID
            rdn([der_tlv(0x06, CN_OID), der_tlv(0x0c, b"   ")].concat()), // blank value
            rdn([der_tlv(0x06, &[0x55, 0x04, 0x05]), der_tlv(0x13, b"SN-1")].concat()), // serialNumber
            rdn([der_tlv(0x06, ORG_OID), der_tlv(0x0c, b" Acme ")].concat()),
            der_tlv(0x31, &[0x30, 0x09]), // truncated attribute
            rdn([der_tlv(0x06, &[0x55, 0x04, 0x06]), der_tlv(0x13, b"US")].concat()),
            vec![0x31, 0x7f], // truncated RDN: stops
            rdn([der_tlv(0x06, &[0x55, 0x04, 0x07]), der_tlv(0x0c, b"Lost")].concat()),
        ]
        .concat();
        let fields = parse_name_fields(&name);
        assert_eq!(fields.cn, None);
        assert_eq!(fields.o.as_deref(), Some("Acme"));
        assert_eq!(fields.c.as_deref(), Some("US"));
        assert_eq!(fields.l, None);
    }

    #[test]
    fn parses_certificate_fields_fingerprints_and_sans() -> TestResult {
        let subject = der_name(&[
            (CN_OID, "status.example.com"),
            (ORG_OID, "OneUptime Org"),
            (&[0x55, 0x04, 0x0b], "Platform"),
            (&[0x55, 0x04, 0x07], "San Francisco"),
            (&[0x55, 0x04, 0x08], "CA"),
            (&[0x55, 0x04, 0x06], "US"),
        ]);
        let sans = der_tlv(
            0x30,
            &[
                der_tlv(0x82, b"*.example.com"),
                der_tlv(0x87, &[127, 0, 0, 1]),
            ]
            .concat(),
        );
        let critical_san = extension(
            SAN_OID,
            &[der_tlv(0x01, &[0xff]), der_tlv(0x04, &sans)].concat(),
        );
        let der = synthetic_certificate(&subject, &extensions_field(&[critical_san]));

        let parsed = parse_x509_der(&der)?;

        assert_eq!(parsed.common_name.as_deref(), Some("status.example.com"));
        assert_eq!(parsed.organization.as_deref(), Some("OneUptime Org"));
        assert_eq!(parsed.organizational_unit.as_deref(), Some("Platform"));
        assert_eq!(parsed.locality.as_deref(), Some("San Francisco"));
        assert_eq!(parsed.state.as_deref(), Some("CA"));
        assert_eq!(parsed.country.as_deref(), Some("US"));
        assert_eq!(parsed.issuer.as_deref(), Some("OneUptime Org"));
        assert_eq!(parsed.serial_number.as_deref(), Some("012345"));
        assert_eq!(parsed.public_key_algorithm.as_deref(), Some("Ed25519"));
        assert!(parsed.is_self_signed);
        assert_eq!(
            parsed.created_at.map(|t| t.to_rfc3339()).as_deref(),
            Some("2025-01-01T00:00:00+00:00")
        );
        assert_eq!(
            parsed.expires_at.map(|t| t.to_rfc3339()).as_deref(),
            Some("2030-01-01T00:00:00+00:00")
        );
        assert_eq!(parsed.fingerprint, format_colon_hex(&Sha1::digest(&der)));
        assert_eq!(parsed.fingerprint.len(), 20 * 3 - 1);
        assert_eq!(
            parsed.fingerprint256,
            format_colon_hex(&Sha256::digest(&der))
        );
        assert_eq!(parsed.subject_alt_names, ["*.example.com", "127.0.0.1"]);
        assert!(parsed.matches_host("api.example.com"));
        Ok(())
    }

    #[test]
    fn subject_alt_names_are_found_among_malformed_extensions() -> TestResult {
        let subject = der_name(&[(CN_OID, "ext.example")]);
        let good_sans = der_tlv(0x30, &der_tlv(0x82, b"good.example"));
        let extensions = extensions_field(&[
            der_tlv(0x30, &[]),                                            // empty extension
            der_tlv(0x30, &der_tlv(0x06, &[0x81])),                        // malformed OID
            extension(&[0x55, 0x1d, 0x13], &der_tlv(0x04, &[0x30, 0x00])), // basicConstraints
            extension(SAN_OID, &[]),                                       // SAN without a value
            extension(SAN_OID, &der_tlv(0x01, &[0xff])),                   // critical, then nothing
            extension(SAN_OID, &der_tlv(0x0c, b"not-octets")), // value not an OCTET STRING
            extension(SAN_OID, &der_tlv(0x04, &good_sans)),    // non-critical SAN
            vec![0x30, 0x7f],                                  // truncated: ends the list
        ]);
        let after_spki = [
            der_tlv(0x81, &[0x00, 0x01]), // issuerUniqueID: skipped
            der_tlv(0xa3, &[]),           // empty [3]: skipped
            extensions,
        ]
        .concat();

        let parsed = parse_x509_der(&synthetic_certificate(&subject, &after_spki))?;

        assert_eq!(parsed.common_name.as_deref(), Some("ext.example"));
        assert_eq!(parsed.subject_alt_names, ["good.example"]);
        Ok(())
    }

    #[test]
    fn version_1_certificates_parse_without_version_or_extensions() -> TestResult {
        let sig_alg = der_tlv(0x30, &der_tlv(0x06, ED25519_OID));
        let issuer = der_name(&[(CN_OID, "v1 issuer")]);
        let subject = der_name(&[(CN_OID, "v1.test")]);
        let validity = [
            der_tlv(0x17, b"250101000000Z"),
            der_tlv(0x17, b"260101000000Z"),
        ]
        .concat();
        let tbs = [
            der_tlv(0x02, &[0x07]),
            sig_alg.clone(),
            issuer,
            der_tlv(0x30, &validity),
            subject,
            der_tlv(
                0x30,
                &[sig_alg.clone(), der_tlv(0x03, &[0x00, 0x01])].concat(),
            ),
        ]
        .concat();
        let der = der_tlv(
            0x30,
            &[der_tlv(0x30, &tbs), sig_alg, der_tlv(0x03, &[0x00, 0x01])].concat(),
        );

        let parsed = parse_x509_der(&der)?;

        assert_eq!(parsed.serial_number.as_deref(), Some("07"));
        assert_eq!(parsed.common_name.as_deref(), Some("v1.test"));
        assert_eq!(parsed.issuer.as_deref(), Some("v1 issuer"));
        assert!(!parsed.is_self_signed);
        assert!(parsed.subject_alt_names.is_empty());
        Ok(())
    }

    #[test]
    fn structurally_invalid_certificates_are_rejected() {
        assert!(parse_x509_der(&[]).is_err());
        assert_eq!(
            parse_x509_der(&der_tlv(0x04, &[0x00])),
            Err(X509Error::MalformedDer(
                "expected outer Certificate SEQUENCE".to_string()
            ))
        );
        assert_eq!(
            parse_x509_der(&der_tlv(0x30, &der_tlv(0x04, b"not-tbs"))),
            Err(X509Error::MalformedDer(
                "expected TBSCertificate SEQUENCE".to_string()
            ))
        );
        // A TBS that ends after the serial number.
        let truncated = der_tlv(0x30, &der_tlv(0x30, &der_tlv(0x02, &[0x01])));
        assert!(parse_x509_der(&truncated).is_err());
    }

    #[test]
    fn rustls_errors_map_to_node_style_codes() -> TestResult {
        use rustls::CertificateError as Cert;
        let self_signed = synthetic_certificate(&der_name(&[(CN_OID, "ss.example")]), &[]);
        let at = |secs| UnixTime::since_unix_epoch(Duration::from_secs(secs));
        // Regression: rustls reports WebPKI failures with the `*Context` variants, which
        // used to fall through to the generic code.
        for (err, expected) in [
            (Cert::Expired, "CERT_HAS_EXPIRED"),
            (
                Cert::ExpiredContext {
                    time: at(2),
                    not_after: at(1),
                },
                "CERT_HAS_EXPIRED",
            ),
            (Cert::NotValidYet, "CERT_NOT_YET_VALID"),
            (
                Cert::NotValidYetContext {
                    time: at(1),
                    not_before: at(2),
                },
                "CERT_NOT_YET_VALID",
            ),
            (Cert::NotValidForName, "ERR_TLS_CERT_ALTNAME_INVALID"),
            (
                Cert::NotValidForNameContext {
                    expected: ServerName::try_from("a.example")?.to_owned(),
                    presented: vec!["DnsName(\"b.example\")".to_string()],
                },
                "ERR_TLS_CERT_ALTNAME_INVALID",
            ),
            (Cert::UnknownIssuer, "DEPTH_ZERO_SELF_SIGNED_CERT"),
        ] {
            let error = RustlsError::InvalidCertificate(err);
            assert_eq!(
                map_rustls_error_code(&error, &self_signed),
                expected,
                "{error}"
            );
        }
        let unknown_issuer = RustlsError::InvalidCertificate(Cert::UnknownIssuer);
        assert_eq!(
            map_rustls_error_code(&unknown_issuer, &[]),
            "UNABLE_TO_VERIFY_LEAF_SIGNATURE"
        );
        Ok(())
    }

    // -- Live TLS handshakes ------------------------------------------------------------------

    static TLS12_ONLY: &[&rustls::SupportedProtocolVersion] = &[&rustls::version::TLS12];

    /// Byte offset of the notBefore UTCTime element (`17 0d YYMMDDHHMMSSZ`) in `cert`.
    fn not_before_offset(cert: &[u8]) -> TestResult<usize> {
        Ok(cert
            .windows(15)
            .position(|w| {
                w[..2] == [0x17, 0x0d] && w[2..14].iter().all(u8::is_ascii_digit) && w[14] == b'Z'
            })
            .ok_or("certificate has no UTCTime notBefore")?)
    }

    /// Rewrites the two-digit years of the UTCTime notBefore and notAfter of `cert` in place.
    /// The issuer signature breaks, but WebPKI checks validity before looking for an issuer.
    fn with_validity_years(
        mut cert: Vec<u8>,
        not_before: &[u8; 2],
        not_after: &[u8; 2],
    ) -> TestResult<Vec<u8>> {
        let at = not_before_offset(&cert)?;
        (cert.get(at + 15..at + 17) == Some(&[0x17, 0x0d][..]))
            .then_some(())
            .ok_or("notAfter is not a UTCTime")?;
        cert[at + 2..at + 4].copy_from_slice(not_before);
        cert[at + 17..at + 19].copy_from_slice(not_after);
        Ok(cert)
    }

    /// Completes one TLS handshake (or a strict-rejected first pass followed by a lenient
    /// second pass) as a server presenting `cert`, limited to `versions`, and hands back the
    /// open connection.
    async fn serve_tls_handshake(
        listener: TcpListener,
        versions: &'static [&'static rustls::SupportedProtocolVersion],
        cert: Vec<u8>,
        key: PrivateKeyDer<'static>,
    ) -> TestResult<TlsStream<TcpStream>> {
        let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_protocol_versions(versions)?
            .with_no_client_auth()
            .with_single_cert(vec![CertificateDer::from(cert)], key)?;
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let (stream, _) = listener.accept().await?;
        match acceptor.accept(stream).await {
            Ok(tls) => Ok(tls),
            Err(_) => {
                // Pass 1 aborted by client alert during strict verification: accept Pass 2.
                let (stream2, _) = listener.accept().await?;
                Ok(acceptor.accept(stream2).await?)
            }
        }
    }

    type TlsServer = JoinHandle<TestResult<TlsStream<TcpStream>>>;

    /// Starts a one-handshake TLS server on 127.0.0.1, returning its port.
    async fn start_tls_server(
        versions: &'static [&'static rustls::SupportedProtocolVersion],
        leaf: (Vec<u8>, PrivateKeyDer<'static>),
    ) -> std::io::Result<(u16, TlsServer)> {
        start_tls_server_on(SocketAddr::from(([127, 0, 0, 1], 0)), versions, leaf).await
    }

    /// Starts a one-handshake TLS server on `addr`, returning its port.
    async fn start_tls_server_on(
        addr: SocketAddr,
        versions: &'static [&'static rustls::SupportedProtocolVersion],
        (cert, key): (Vec<u8>, PrivateKeyDer<'static>),
    ) -> std::io::Result<(u16, TlsServer)> {
        let listener = TcpListener::bind(addr).await?;
        let port = listener.local_addr()?.port();
        Ok((
            port,
            tokio::spawn(serve_tls_handshake(listener, versions, cert, key)),
        ))
    }

    /// A probe whose requests go through `proxy`, apart from the hosts `no_proxy` names.
    fn through(proxy: &FakeProxy, no_proxy: &str) -> TestResult<ProbeProxy> {
        let mut warnings = Vec::new();
        Ok(ProbeProxy::from_env(
            &ou_config::EnvSource::from_pairs(vec![
                ("HTTPS_PROXY_URL", proxy.url.as_str()),
                ("NO_PROXY", no_proxy),
            ]),
            &mut warnings,
        )?)
    }

    #[tokio::test]
    async fn certificates_are_checked_through_the_proxy_s_tunnel() -> TestResult {
        let ca = TestCa::new()?;
        let (port, server) =
            start_tls_server(rustls::DEFAULT_VERSIONS, localhost_leaf(&ca)?).await?;
        let proxy = FakeProxy::start(
            SocketAddr::from(([127, 0, 0, 1], port)),
            ProxyAnswer::Opens,
            None,
        )
        .await?;
        let trusted = TrustedCas::from_pem(&ca.pem()).0;

        let out = check_certificate(
            "localhost",
            port,
            Duration::from_secs(5),
            0,
            &trusted,
            &through(&proxy, "")?,
            false,
        )
        .await;

        joined(server).await??;
        assert!(out.is_online, "{}", out.failure_cause);
        assert_eq!(out.ssl_response.is_valid_certificate, Some(true));
        assert_eq!(out.ssl_response.common_name.as_deref(), Some("localhost"));
        // As the Node probe's, the tunnel is to the name: the proxy looks it up.
        let connects: Vec<String> = proxy
            .requests()
            .iter()
            .map(|head| head.lines().next().unwrap_or_default().to_string())
            .collect();
        assert_eq!(connects, [format!("CONNECT localhost:{port} HTTP/1.1")]);
        Ok(())
    }

    #[tokio::test]
    async fn a_tunnel_the_proxy_refuses_or_never_opens_is_the_check_s_failure() -> TestResult {
        let unused = SocketAddr::from(([127, 0, 0, 1], 9));
        let refusing = FakeProxy::start(
            unused,
            ProxyAnswer::Answers("HTTP/1.1 403 Forbidden\r\n\r\n"),
            None,
        )
        .await?;
        let proxy_port = refusing.url.port().ok_or("no port")?;

        let out = check_certificate(
            "example.com",
            443,
            Duration::from_secs(5),
            0,
            &TrustedCas::default(),
            &through(&refusing, "")?,
            false,
        )
        .await;

        assert!(!out.is_online);
        assert_eq!(out.is_timeout, Some(false));
        assert_eq!(
            out.failure_cause,
            format!(
                "TCP connect to example.com:443 failed: the proxy localhost:{proxy_port} did not open a tunnel to example.com:443: it answered \"HTTP/1.1 403 Forbidden\""
            )
        );

        // A proxy that takes the connection and never answers.
        let silent = TcpListener::bind("127.0.0.1:0").await?;
        let never_answering = format!("http://localhost:{}", silent.local_addr()?.port());
        let mut warnings = Vec::new();
        let proxy = ProbeProxy::from_env(
            &ou_config::EnvSource::from_pairs(vec![("HTTPS_PROXY_URL", never_answering)]),
            &mut warnings,
        )?;
        let out = check_certificate(
            "example.com",
            443,
            Duration::from_millis(200),
            0,
            &TrustedCas::default(),
            &proxy,
            false,
        )
        .await;
        assert_eq!(out.is_timeout, Some(true));
        assert_eq!(
            out.failure_cause,
            "SSL Certificate Monitor - the connection timed out after 200ms."
        );
        drop(silent);
        Ok(())
    }

    #[tokio::test]
    async fn untrusted_certificates_are_inspected_and_reported_invalid() -> TestResult {
        let ca = TestCa::new()?;
        let (port, server) =
            start_tls_server(rustls::DEFAULT_VERSIONS, localhost_leaf(&ca)?).await?;

        let res = check_ssl("127.0.0.1", port, Duration::from_secs(5), &[]).await?;

        joined(server).await??;
        assert_eq!(res.is_valid_certificate, Some(false));
        assert_eq!(
            res.certificate_validation_error_code.as_deref(),
            Some("UNABLE_TO_VERIFY_LEAF_SIGNATURE")
        );
        assert!(res.certificate_validation_error.is_some());
        assert_eq!(res.is_self_signed, Some(false));
        assert_eq!(res.common_name.as_deref(), Some("localhost"));
        assert_eq!(res.organization.as_deref(), Some("OneUptime Test"));
        assert_eq!(res.organizational_unit.as_deref(), Some("Probe"));
        assert_eq!(res.issuer.as_deref(), Some("OneUptime Test"));
        assert_eq!(res.public_key_algorithm.as_deref(), Some("ECDSA (P-256)"));
        assert_eq!(
            res.subject_alt_names,
            Some(vec!["localhost".to_string(), "127.0.0.1".to_string()])
        );
        assert_eq!(res.tls_protocol.as_deref(), Some("TLSv1.3"));
        assert!(res.tls_cipher.is_some_and(|c| c.starts_with("TLS13_")));
        assert!(res.created_at.is_some() && res.expires_at.is_some());
        assert!(res.response_time_in_ms.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn certificates_from_trusted_roots_validate() -> TestResult {
        let ca = TestCa::new()?;
        let (port, server) =
            start_tls_server(rustls::DEFAULT_VERSIONS, localhost_leaf(&ca)?).await?;

        let res = check_ssl(
            "127.0.0.1",
            port,
            Duration::from_secs(5),
            std::slice::from_ref(&ca.cert),
        )
        .await?;

        joined(server).await??;
        assert_eq!(res.is_valid_certificate, Some(true));
        assert_eq!(res.certificate_validation_error, None);
        assert_eq!(res.certificate_validation_error_code, None);
        Ok(())
    }

    /// Completes `count` successful TLS handshakes on `listener`, accepting strict-pass aborts
    /// followed by lenient second handshakes.
    async fn serve_tls_handshakes(
        listener: TcpListener,
        (cert, key): (Vec<u8>, PrivateKeyDer<'static>),
        count: usize,
    ) -> TestResult {
        let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![CertificateDer::from(cert)], key)?;
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let mut completed = 0usize;
        while completed < count {
            let (stream, _) = listener.accept().await?;
            if let Ok(tls) = acceptor.accept(stream).await {
                drop(tls);
                completed += 1;
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_invalid_certificate_is_checked_again_a_second_later() -> TestResult {
        let ca = TestCa::new()?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let server = tokio::spawn(serve_tls_handshakes(listener, localhost_leaf(&ca)?, 2));
        let started = Instant::now();

        let out = check_certificate_with(
            Route::Direct(&SystemResolver),
            "127.0.0.1",
            port,
            Duration::from_secs(5),
            1,
            &[],
            &ProbeProxy::default(),
            false,
        )
        .await;

        joined(server).await??;
        assert!(started.elapsed() >= RETRY_PAUSE);
        assert!(out.is_online);
        assert_eq!(out.is_timeout, None);
        let cause = out
            .ssl_response
            .certificate_validation_error
            .clone()
            .ok_or("no validation error")?;
        assert_eq!(out.failure_cause, cause);
        assert_eq!(
            out.response_time_in_ms,
            out.ssl_response.response_time_in_ms
        );
        let attempts: Vec<(u32, bool, Option<String>)> = out
            .probe_attempts
            .iter()
            .map(|a| (a.attempt_number, a.is_online, a.failure_cause.clone()))
            .collect();
        assert_eq!(
            attempts,
            [(1, true, Some(cause.clone())), (2, true, Some(cause))]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_valid_certificate_is_checked_once() -> TestResult {
        let ca = TestCa::new()?;
        let (port, server) =
            start_tls_server(rustls::DEFAULT_VERSIONS, localhost_leaf(&ca)?).await?;

        let out = check_certificate_with(
            Route::Direct(&SystemResolver),
            "127.0.0.1",
            port,
            Duration::from_secs(5),
            3,
            std::slice::from_ref(&ca.cert),
            &ProbeProxy::default(),
            false,
        )
        .await;

        joined(server).await??;
        assert!(out.is_online);
        assert_eq!(out.failure_cause, "");
        assert_eq!(out.ssl_response.is_valid_certificate, Some(true));
        assert_eq!(out.probe_attempts.len(), 1);
        assert_eq!(out.probe_attempts[0].failure_cause, None);
        Ok(())
    }

    #[tokio::test]
    async fn tls12_servers_report_their_protocol_version() -> TestResult {
        let ca = TestCa::new()?;
        let (port, server) = start_tls_server(TLS12_ONLY, localhost_leaf(&ca)?).await?;

        let res = check_ssl_with(
            &FakeResolver::answering(&[IpAddr::V4(Ipv4Addr::LOCALHOST)]),
            "localhost",
            port,
            Duration::from_secs(5),
            std::slice::from_ref(&ca.cert),
        )
        .await?;

        joined(server).await??;
        assert_eq!(res.tls_protocol.as_deref(), Some("TLSv1.2"));
        assert!(res
            .tls_cipher
            .is_some_and(|c| c.starts_with("TLS_ECDHE_ECDSA_")));
        assert_eq!(res.is_valid_certificate, Some(true));
        Ok(())
    }

    #[tokio::test]
    async fn certificates_without_a_matching_san_fail_hostname_validation() -> TestResult {
        let ca = TestCa::new()?;
        let leaf = ca.issue("nosan", "/CN=127.0.0.1", "basicConstraints=CA:FALSE\n")?;
        let (port, server) = start_tls_server(rustls::DEFAULT_VERSIONS, leaf).await?;

        let res = check_ssl(
            "127.0.0.1",
            port,
            Duration::from_secs(5),
            std::slice::from_ref(&ca.cert),
        )
        .await?;

        joined(server).await??;
        assert_eq!(res.is_valid_certificate, Some(false));
        assert_eq!(
            res.certificate_validation_error_code.as_deref(),
            Some("ERR_TLS_CERT_ALTNAME_INVALID")
        );
        assert_eq!(res.common_name.as_deref(), Some("127.0.0.1"));
        assert_eq!(res.subject_alt_names, None);
        Ok(())
    }

    #[tokio::test]
    async fn expired_certificates_are_reported_as_expired() -> TestResult {
        let ca = TestCa::new()?;
        let (cert, key) = localhost_leaf(&ca)?;
        let cert = with_validity_years(cert, b"00", b"01")?;
        let (port, server) = start_tls_server(rustls::DEFAULT_VERSIONS, (cert, key)).await?;

        let res = check_ssl(
            "127.0.0.1",
            port,
            Duration::from_secs(5),
            std::slice::from_ref(&ca.cert),
        )
        .await?;

        joined(server).await??;
        assert_eq!(res.is_valid_certificate, Some(false));
        // Regression: real expiry errors used to be reported as UNABLE_TO_VERIFY_LEAF_SIGNATURE.
        assert_eq!(
            res.certificate_validation_error_code.as_deref(),
            Some("CERT_HAS_EXPIRED")
        );
        assert!(res
            .expires_at
            .is_some_and(|t| t.to_rfc3339().starts_with("2001-")));
        Ok(())
    }

    #[tokio::test]
    async fn certificates_that_are_not_yet_valid_are_reported() -> TestResult {
        let ca = TestCa::new()?;
        let (cert, key) = localhost_leaf(&ca)?;
        let cert = with_validity_years(cert, b"48", b"49")?;
        let (port, server) = start_tls_server(rustls::DEFAULT_VERSIONS, (cert, key)).await?;

        let res = check_ssl(
            "127.0.0.1",
            port,
            Duration::from_secs(5),
            std::slice::from_ref(&ca.cert),
        )
        .await?;

        joined(server).await??;
        assert_eq!(res.is_valid_certificate, Some(false));
        assert_eq!(
            res.certificate_validation_error_code.as_deref(),
            Some("CERT_NOT_YET_VALID")
        );
        assert!(res
            .created_at
            .is_some_and(|t| t.to_rfc3339().starts_with("2048-")));
        Ok(())
    }

    #[tokio::test]
    async fn certificates_with_garbled_validity_times_do_not_crash_the_check() -> TestResult {
        let ca = TestCa::new()?;
        let (mut cert, key) = localhost_leaf(&ca)?;
        // "YYMMDD..." becomes "Yé..." with the same length: valid UTF-8, invalid time.
        let at = not_before_offset(&cert)?;
        cert[at + 3..at + 5].copy_from_slice("\u{e9}".as_bytes());
        let (port, server) = start_tls_server(rustls::DEFAULT_VERSIONS, (cert, key)).await?;

        // Regression: parsing this certificate panicked (aborting release builds).
        let res = check_ssl("127.0.0.1", port, Duration::from_secs(5), &[]).await?;

        joined(server).await??;
        assert_eq!(res.created_at, None);
        assert!(res.expires_at.is_some());
        assert_eq!(res.common_name.as_deref(), Some("localhost"));
        assert_eq!(res.is_valid_certificate, Some(false));
        Ok(())
    }

    #[tokio::test]
    async fn unparsable_certificates_are_reported_as_errors() -> TestResult {
        let ca = TestCa::new()?;
        let (mut cert, key) = localhost_leaf(&ca)?;
        // Make notBefore claim more bytes than its validity SEQUENCE holds.
        let at = not_before_offset(&cert)?;
        cert[at + 1] = 0x7f;
        let (port, server) = start_tls_server(rustls::DEFAULT_VERSIONS, (cert, key)).await?;

        let res = check_ssl("127.0.0.1", port, Duration::from_secs(5), &[]).await;

        joined(server).await??;
        assert_eq!(
            res.err().map(|f| f.message).as_deref(),
            Some("malformed ASN.1 DER structure: DER element extends past buffer")
        );
        Ok(())
    }

    #[tokio::test]
    async fn invalid_server_names_are_rejected_before_connecting() {
        let res = check_ssl("bad host name!", 443, Duration::from_secs(5), &[]).await;
        assert!(
            res.as_ref().is_err_and(|e| e
                .message
                .starts_with("invalid TLS server name 'bad host name!'")),
            "{res:?}"
        );
    }

    #[tokio::test]
    async fn a_dual_stack_host_whose_ipv6_refuses_is_checked_over_ipv4() -> TestResult {
        let ca = TestCa::new()?;
        let (port, server) =
            start_tls_server(rustls::DEFAULT_VERSIONS, localhost_leaf(&ca)?).await?;

        let res = check_ssl_with(
            &FakeResolver::answering(&[
                IpAddr::V6(Ipv6Addr::LOCALHOST),
                IpAddr::V4(Ipv4Addr::LOCALHOST),
            ]),
            "localhost",
            port,
            Duration::from_secs(5),
            std::slice::from_ref(&ca.cert),
        )
        .await?;

        joined(server).await??;
        assert_eq!(res.is_valid_certificate, Some(true));
        Ok(())
    }

    #[tokio::test]
    async fn an_address_that_does_not_answer_is_left_for_the_next() -> TestResult {
        // With a backlog of 0 and one connection already queued, Linux drops further SYNs.
        let socket = TcpSocket::new_v4()?;
        socket.bind(SocketAddr::from(([127, 0, 0, 1], 0)))?;
        let silent = socket.listen(0)?;
        let port = silent.local_addr()?.port();
        let _queued = TcpStream::connect(silent.local_addr()?).await?;
        let ca = TestCa::new()?;
        let (_, server) = start_tls_server_on(
            SocketAddr::from(([127, 0, 0, 2], port)),
            rustls::DEFAULT_VERSIONS,
            localhost_leaf(&ca)?,
        )
        .await?;

        let res = check_ssl_with(
            &FakeResolver::answering(&[IpAddr::V4(Ipv4Addr::LOCALHOST), "127.0.0.2".parse()?]),
            "localhost",
            port,
            Duration::from_secs(5),
            std::slice::from_ref(&ca.cert),
        )
        .await?;

        joined(server).await??;
        assert_eq!(res.is_valid_certificate, Some(true));
        // Half a second on the silent address, then the handshake with the next one.
        assert!(res
            .response_time_in_ms
            .is_some_and(|ms| (500.0..5000.0).contains(&ms)));
        Ok(())
    }

    #[tokio::test]
    async fn connect_failures_name_the_host_and_say_why() -> TestResult {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        drop(listener);
        let both_closed =
            FakeResolver::answering(&[IpAddr::V4(Ipv4Addr::LOCALHOST), "127.0.0.2".parse()?]);
        for (resolver, timeout, cause) in [
            (
                FakeResolver::failing("Name or service not known"),
                Duration::from_secs(5),
                format!("TCP connect to tls.example:{port} failed: Name or service not known"),
            ),
            (
                FakeResolver::answering(&[]),
                Duration::from_secs(5),
                format!(
                    "TCP connect to tls.example:{port} failed: could not resolve to any address"
                ),
            ),
            (
                FakeResolver::hanging(),
                Duration::from_millis(50),
                "SSL Certificate Monitor - the connection timed out after 50ms.".to_string(),
            ),
            (
                both_closed,
                Duration::from_secs(5),
                format!(
                    "TCP connect to tls.example:{port} failed: \
                     127.0.0.1:{port}: Connection refused (os error 111); \
                     127.0.0.2:{port}: Connection refused (os error 111)"
                ),
            ),
        ] {
            let res = check_ssl_with(&resolver, "tls.example", port, timeout, &[]).await;
            assert_eq!(res.err().map(|f| f.message), Some(cause));
        }
        Ok(())
    }

    #[tokio::test]
    async fn refused_connections_are_reported() {
        let res = check_ssl("127.0.0.1", 1, Duration::from_secs(5), &[]).await;
        assert!(
            res.as_ref()
                .is_err_and(|e| e.message.starts_with("TCP connect to 127.0.0.1:1 failed: ")),
            "{res:?}"
        );
    }

    #[tokio::test]
    async fn unresponsive_tcp_servers_time_out() -> TestResult {
        // With a backlog of 0 and one connection already queued, Linux drops further SYNs.
        let socket = TcpSocket::new_v4()?;
        socket.bind(SocketAddr::from(([127, 0, 0, 1], 0)))?;
        let listener = socket.listen(0)?;
        let port = listener.local_addr()?.port();
        let _queued = TcpStream::connect(listener.local_addr()?).await?;

        let res = check_ssl("127.0.0.1", port, Duration::from_millis(100), &[]).await;

        assert_eq!(
            res.err(),
            Some(SslCheckFailure {
                message: "SSL Certificate Monitor - the connection timed out after 100ms."
                    .to_string(),
                is_timeout: true,
            })
        );
        Ok(())
    }

    #[tokio::test]
    async fn silent_servers_time_out_during_the_handshake() -> TestResult {
        // The kernel completes the TCP handshake, but nobody ever answers the ClientHello.
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();

        let res = check_ssl("127.0.0.1", port, Duration::from_millis(200), &[]).await;

        assert_eq!(
            res.err(),
            Some(SslCheckFailure {
                message: "SSL Certificate Monitor - the connection timed out after 200ms."
                    .to_string(),
                is_timeout: true,
            })
        );
        Ok(())
    }

    /// Answers one connection with plain text and hands back the open socket.
    async fn serve_plain_text(listener: TcpListener) -> std::io::Result<TcpStream> {
        let (mut stream, _) = listener.accept().await?;
        stream.write_all(b"NOT TLS\r\n").await?;
        Ok(stream)
    }

    #[tokio::test]
    async fn non_tls_servers_fail_the_handshake() -> TestResult {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let server = tokio::spawn(serve_plain_text(listener));

        let res = check_ssl("127.0.0.1", port, Duration::from_secs(5), &[]).await;

        joined(server).await??;
        let prefix = format!("TLS handshake with 127.0.0.1:{port} failed: ");
        assert!(
            res.as_ref().is_err_and(|e| e.message.starts_with(&prefix)),
            "{res:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn strict_pass_aborts_and_lenient_second_handshake_inspects_invalid_cert() -> TestResult {
        let ca = TestCa::new()?;
        let (cert, key) = localhost_leaf(&ca)?;
        let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![CertificateDer::from(cert)], key)?;
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let accepted = Arc::new(AtomicUsize::new(0));
        let accepted_c = Arc::clone(&accepted);
        let strict_aborts = Arc::new(AtomicUsize::new(0));
        let aborts_c = Arc::clone(&strict_aborts);

        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                accepted_c.fetch_add(1, Ordering::SeqCst);
                if acceptor.accept(stream).await.is_err() {
                    aborts_c.fetch_add(1, Ordering::SeqCst);
                }
            }
        });

        // Empty extra_roots -> strict Pass 1 rejects untrusted CA with alert, Pass 2 inspects.
        let res = check_ssl("127.0.0.1", port, Duration::from_secs(5), &[]).await?;
        let _ = server.await;
        assert_eq!(accepted.load(Ordering::SeqCst), 2);
        assert_eq!(strict_aborts.load(Ordering::SeqCst), 1);
        assert_eq!(res.is_valid_certificate, Some(false));
        assert_eq!(res.common_name.as_deref(), Some("localhost"));
        assert!(res.tls_protocol.is_some());
        Ok(())
    }

    fn build_mock_ocsp_response(serial: &[u8], revoked: bool) -> Vec<u8> {
        build_mock_ocsp_response_until(serial, revoked, None)
    }

    /// An OCSP response whose issuer publishes its next answer at `next_update`
    /// (GeneralizedTime), if given.
    fn build_mock_ocsp_response_until(
        serial: &[u8],
        revoked: bool,
        next_update: Option<&[u8]>,
    ) -> Vec<u8> {
        let sha1_oid = der_tlv(0x06, &[0x2b, 0x0e, 0x03, 0x02, 0x1a]);
        let sha1_alg = der_tlv(0x30, &[sha1_oid, vec![0x05, 0x00]].concat());
        let cert_id = der_tlv(
            0x30,
            &[
                sha1_alg,
                der_tlv(0x04, &[0x11; 20]),
                der_tlv(0x04, &[0x22; 20]),
                der_encode_integer(serial),
            ]
            .concat(),
        );
        let cert_status = if revoked {
            let rev_time = der_tlv(0x18, b"20261201120000Z");
            let reason_ctx = der_tlv(0xa0, &der_tlv(0x0a, &[1])); // Key Compromise
            der_tlv(0xa1, &[rev_time, reason_ctx].concat())
        } else {
            vec![0x80, 0x00] // [0] IMPLICIT NULL (good)
        };
        let this_update = der_tlv(0x18, b"20261215000000Z");
        let next_update = next_update
            .map(|at| der_tlv(0xa0, &der_tlv(0x18, at)))
            .unwrap_or_default();
        let single_resp = der_tlv(
            0x30,
            &[cert_id, cert_status, this_update, next_update].concat(),
        );
        let responses = der_tlv(0x30, &single_resp);
        let responder_id = der_tlv(0xa2, &der_tlv(0x04, &[0x33; 20]));
        let produced_at = der_tlv(0x18, b"20261215000000Z");
        let tbs = der_tlv(0x30, &[responder_id, produced_at, responses].concat());
        let sig_alg = der_tlv(0x30, &der_tlv(0x06, ED25519_OID));
        let sig = der_tlv(0x03, &[0x00, 0xaa]);
        let basic = der_tlv(0x30, &[tbs, sig_alg, sig].concat());
        // id-pkix-ocsp-basic: 1.3.6.1.5.5.7.48.1.1
        let basic_oid = der_tlv(
            0x06,
            &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x01, 0x01],
        );
        let resp_bytes = der_tlv(
            0xa0,
            &der_tlv(0x30, &[basic_oid, der_tlv(0x04, &basic)].concat()),
        );
        let status_ok = der_tlv(0x0a, &[0]);
        der_tlv(0x30, &[status_ok, resp_bytes].concat())
    }

    fn build_mock_crl_der(revoked_serial: Option<&[u8]>) -> Vec<u8> {
        build_mock_crl_der_until(revoked_serial, b"271201000000Z")
    }

    /// A CRL whose issuer publishes the next one at `next_update` (UTCTime).
    fn build_mock_crl_der_until(revoked_serial: Option<&[u8]>, next_update: &[u8]) -> Vec<u8> {
        let sig_alg = der_tlv(0x30, &der_tlv(0x06, ED25519_OID));
        let issuer = der_name(&[(CN_OID, "Test CA")]);
        let this_update = der_tlv(0x17, b"261201000000Z");
        let next_update = der_tlv(0x17, next_update);
        let mut tbs_parts = vec![
            der_tlv(0x02, &[1]),
            sig_alg.clone(),
            issuer,
            this_update,
            next_update,
        ];
        if let Some(serial) = revoked_serial {
            let reason_ext = der_tlv(
                0x30,
                &[
                    der_tlv(0x06, &[0x55, 0x1d, 0x15]),  // id-ce-cRLReasons
                    der_tlv(0x04, &der_tlv(0x0a, &[1])), // Key Compromise
                ]
                .concat(),
            );
            let entry = der_tlv(
                0x30,
                &[
                    der_encode_integer(serial),
                    der_tlv(0x17, b"261210120000Z"),
                    der_tlv(0x30, &reason_ext),
                ]
                .concat(),
            );
            tbs_parts.push(der_tlv(0x30, &entry));
        }
        let tbs = der_tlv(0x30, &tbs_parts.concat());
        let sig = der_tlv(0x03, &[0x00, 0xbb]);
        der_tlv(0x30, &[tbs, sig_alg, sig].concat())
    }

    fn synthetic_cert_with_revocation_urls(
        serial: &[u8],
        ocsp_url: Option<&str>,
        crl_url: Option<&str>,
    ) -> Vec<u8> {
        let mut exts = Vec::new();
        if let Some(url) = ocsp_url {
            // id-pe-authorityInfoAccess = 1.3.6.1.5.5.7.1.1, id-ad-ocsp = 1.3.6.1.5.5.7.48.1
            let access_desc = der_tlv(
                0x30,
                &[
                    der_tlv(0x06, &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x01]),
                    der_tlv(0x86, url.as_bytes()),
                ]
                .concat(),
            );
            let aia_val = der_tlv(0x30, &access_desc);
            exts.push(der_tlv(
                0x30,
                &[
                    der_tlv(0x06, &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x01, 0x01]),
                    der_tlv(0x04, &aia_val),
                ]
                .concat(),
            ));
        }
        if let Some(url) = crl_url {
            // id-ce-cRLDistributionPoints = 2.5.29.31
            let dp_name = der_tlv(0xa0, &der_tlv(0xa0, &der_tlv(0x86, url.as_bytes())));
            let dp = der_tlv(0x30, &dp_name);
            let crl_val = der_tlv(0x30, &dp);
            exts.push(der_tlv(
                0x30,
                &[der_tlv(0x06, &[0x55, 0x1d, 0x1f]), der_tlv(0x04, &crl_val)].concat(),
            ));
        }
        let exts_block = der_tlv(0xa3, &der_tlv(0x30, &exts.concat()));
        let sig_alg = der_tlv(0x30, &der_tlv(0x06, ED25519_OID));
        let issuer = der_name(&[(CN_OID, "Test CA")]);
        let subject = der_name(&[(CN_OID, "leaf.example")]);
        let validity = [
            der_tlv(0x17, b"250101000000Z"),
            der_tlv(0x18, b"20300101000000Z"),
        ]
        .concat();
        let spki = [sig_alg.clone(), der_tlv(0x03, &[0x00, 0xaa, 0xbb])].concat();
        let tbs = [
            der_tlv(0xa0, &der_tlv(0x02, &[2])),
            der_encode_integer(serial),
            sig_alg.clone(),
            issuer,
            der_tlv(0x30, &validity),
            subject,
            der_tlv(0x30, &spki),
            exts_block,
        ]
        .concat();
        der_tlv(
            0x30,
            &[der_tlv(0x30, &tbs), sig_alg, der_tlv(0x03, &[0x00, 0x00])].concat(),
        )
    }

    #[tokio::test]
    async fn ocsp_and_crl_revocation_checks_detect_revoked_and_good_certificates() -> TestResult {
        let serial: &[u8] = &[0x01, 0x23, 0x45, 0x67];
        let issuer_der = synthetic_certificate(&der_name(&[(CN_OID, "Test CA")]), &[]);
        let ocsp_revoked_bytes = build_mock_ocsp_response(serial, true);
        let ocsp_good_bytes = build_mock_ocsp_response(serial, false);
        let crl_revoked_bytes = build_mock_crl_der(Some(serial));
        let crl_good_bytes = build_mock_crl_der(None);

        let app = Router::new()
            .route(
                "/ocsp-revoked",
                post({
                    let body = ocsp_revoked_bytes.clone();
                    move || {
                        let b = body.clone();
                        async move { b }
                    }
                }),
            )
            .route(
                "/ocsp-good",
                post({
                    let body = ocsp_good_bytes.clone();
                    move || {
                        let b = body.clone();
                        async move { b }
                    }
                }),
            )
            .route(
                "/crl-revoked",
                get({
                    let body = crl_revoked_bytes.clone();
                    move || {
                        let b = body.clone();
                        async move { b }
                    }
                }),
            )
            .route(
                "/crl-good",
                get({
                    let body = crl_good_bytes.clone();
                    move || {
                        let b = body.clone();
                        async move { b }
                    }
                }),
            );
        let addr = serve(app).await?;
        let proxy = ProbeProxy::default();

        // 1. Stapled OCSP revoked
        let stapled = check_certificate_revocation(
            &synthetic_cert_with_revocation_urls(serial, None, None),
            &[],
            &[],
            &ocsp_revoked_bytes,
            &proxy,
            Duration::from_secs(2),
        )
        .await;
        assert_eq!(stapled.status, "Revoked");
        assert_eq!(stapled.method.as_deref(), Some("Stapled OCSP"));
        assert_eq!(stapled.reason.as_deref(), Some("Key Compromise"));
        assert!(describe_revocation(&stapled).contains("Key Compromise"));
        assert!(describe_revocation(&stapled).contains("OCSP response the server sent"));

        // 2. Live HTTP OCSP revoked & good
        let leaf_ocsp_rev = synthetic_cert_with_revocation_urls(
            serial,
            Some(&format!("http://{addr}/ocsp-revoked")),
            None,
        );
        let ocsp_rev = check_certificate_revocation(
            &leaf_ocsp_rev,
            std::slice::from_ref(&issuer_der),
            &[],
            &[],
            &proxy,
            Duration::from_secs(2),
        )
        .await;
        assert_eq!(ocsp_rev.status, "Revoked");
        assert_eq!(ocsp_rev.method.as_deref(), Some("OCSP"));

        let leaf_ocsp_good = synthetic_cert_with_revocation_urls(
            serial,
            Some(&format!("http://{addr}/ocsp-good")),
            None,
        );
        let ocsp_good = check_certificate_revocation(
            &leaf_ocsp_good,
            std::slice::from_ref(&issuer_der),
            &[],
            &[],
            &proxy,
            Duration::from_secs(2),
        )
        .await;
        assert_eq!(ocsp_good.status, "Not Revoked");
        assert_eq!(ocsp_good.method.as_deref(), Some("OCSP"));

        // 3. Live HTTP CRL revoked & good
        let leaf_crl_rev = synthetic_cert_with_revocation_urls(
            serial,
            None,
            Some(&format!("http://{addr}/crl-revoked")),
        );
        let crl_rev = check_certificate_revocation(
            &leaf_crl_rev,
            &[],
            &[],
            &[],
            &proxy,
            Duration::from_secs(2),
        )
        .await;
        assert_eq!(crl_rev.status, "Revoked");
        assert_eq!(crl_rev.method.as_deref(), Some("CRL"));
        assert_eq!(crl_rev.reason.as_deref(), Some("Key Compromise"));

        let leaf_crl_good = synthetic_cert_with_revocation_urls(
            serial,
            None,
            Some(&format!("http://{addr}/crl-good")),
        );
        let crl_good = check_certificate_revocation(
            &leaf_crl_good,
            &[],
            &[],
            &[],
            &proxy,
            Duration::from_secs(2),
        )
        .await;
        assert_eq!(crl_good.status, "Not Revoked");
        assert_eq!(crl_good.method.as_deref(), Some("CRL"));
        Ok(())
    }

    /// The certificate the cache tests check: serial 01234567.
    const CACHED_SERIAL: [u8; 4] = [0x01, 0x23, 0x45, 0x67];

    /// A CRL server whose CRL a test changes. It names each CRL by an `ETag`, answers `304`
    /// to a request that names the one it serves, and keeps the `If-None-Match` each request
    /// was sent with.
    #[derive(Debug, Default)]
    struct ChangingCrl {
        crl: Mutex<(Vec<u8>, String)>,
        asked_with: Mutex<Vec<Option<String>>>,
        delay: Mutex<Duration>,
        failing_with: Mutex<Option<http::StatusCode>>,
    }

    type CrlAnswer = (
        http::StatusCode,
        [(http::header::HeaderName, String); 1],
        Vec<u8>,
    );

    impl ChangingCrl {
        fn serving(crl: Vec<u8>, etag: &str) -> Arc<Self> {
            let server = Self::default();
            server.change_to(crl, etag);
            Arc::new(server)
        }

        fn change_to(&self, crl: Vec<u8>, etag: &str) {
            *self.crl.lock() = (crl, etag.to_string());
        }

        fn asked_with(&self) -> Vec<Option<String>> {
            self.asked_with.lock().clone()
        }

        /// Serves it, and answers the address of its CRL.
        async fn listen(self: &Arc<Self>) -> TestResult<String> {
            let server = Arc::clone(self);
            let app = Router::new().route(
                "/crl",
                get(move |headers: http::HeaderMap| {
                    let server = Arc::clone(&server);
                    async move { server.answer(&headers).await }
                }),
            );
            Ok(format!("http://{}/crl", serve(app).await?))
        }

        async fn answer(&self, headers: &http::HeaderMap) -> CrlAnswer {
            let named = headers
                .get(http::header::IF_NONE_MATCH)
                .and_then(|value| value.to_str().ok())
                .map(ToString::to_string);
            self.asked_with.lock().push(named.clone());
            let delay = *self.delay.lock();
            tokio::time::sleep(delay).await;
            let (crl, etag) = self.crl.lock().clone();
            if let Some(status) = *self.failing_with.lock() {
                return (status, [(http::header::ETAG, etag)], Vec::new());
            }
            if named.as_deref() == Some(etag.as_str()) {
                return (
                    http::StatusCode::NOT_MODIFIED,
                    [(http::header::ETAG, etag)],
                    Vec::new(),
                );
            }
            (http::StatusCode::OK, [(http::header::ETAG, etag)], crl)
        }
    }

    /// Checks the certificate that names `crl_url` its CRL, waiting at most `wait`.
    async fn checked_with_crl(
        caches: &Arc<RevocationCaches>,
        crl_url: &str,
        wait: Duration,
    ) -> RevocationCheckOutcome {
        let leaf = synthetic_cert_with_revocation_urls(&CACHED_SERIAL, None, Some(crl_url));
        check_certificate_revocation_with(
            caches,
            &leaf,
            &[],
            &[],
            &[],
            &ProbeProxy::default(),
            wait,
        )
        .await
    }

    fn lookups(cache: &str, result: &str) -> f64 {
        ou_runtime::app_metrics::probe::CERTIFICATE_REVOCATION_CACHE_LOOKUP_COUNT
            .sum_of(&[("cache", cache), ("result", result)])
    }

    /// #14534: a CRL is kept until it is due, an hour at most; then it is asked for by what
    /// its server named it, downloaded again only if it changed, and kept for another while
    /// if it did not. The cache is read as the probe's own metrics.
    #[tokio::test]
    async fn a_crl_is_kept_until_it_is_due_then_downloaded_again_only_if_it_changed() -> TestResult
    {
        let server = ChangingCrl::serving(build_mock_crl_der(None), "\"v1\"");
        let url = server.listen().await?;
        let caches = RevocationCaches::new(64);
        let wait = Duration::from_secs(5);

        // Downloaded once, then read from the cache.
        let first = checked_with_crl(&caches, &url, wait).await;
        assert_eq!(first.status, "Not Revoked", "{first:?}");
        assert_eq!(first.method.as_deref(), Some("CRL"));
        assert_eq!(
            checked_with_crl(&caches, &url, wait).await.status,
            "Not Revoked"
        );
        assert_eq!(server.asked_with(), vec![None]);
        assert_eq!((lookups("crl", "miss"), lookups("crl", "hit")), (1.0, 1.0));

        // The issuer revokes the certificate. The probe goes on with the CRL it keeps until
        // that is due: the issuer's next update is a year away, so an hour.
        server.change_to(build_mock_crl_der(Some(&CACHED_SERIAL)), "\"v2\"");
        caches.skip(Duration::from_secs(59 * 60));
        assert_eq!(
            checked_with_crl(&caches, &url, wait).await.status,
            "Not Revoked"
        );
        assert_eq!(server.asked_with().len(), 1);

        // Past its time, it is asked for by its ETag, and as it changed, downloaded again.
        caches.skip(Duration::from_secs(2 * 60));
        let revoked = checked_with_crl(&caches, &url, wait).await;
        assert_eq!(revoked.status, "Revoked", "{revoked:?}");
        assert_eq!(revoked.method.as_deref(), Some("CRL"));
        assert_eq!(revoked.reason.as_deref(), Some("Key Compromise"));
        assert_eq!(server.asked_with(), vec![None, Some("\"v1\"".to_string())]);
        assert_eq!(lookups("crl", "miss"), 2.0);

        // Unchanged, it is kept for another while, and not downloaded again.
        caches.skip(Duration::from_secs(61 * 60));
        assert_eq!(
            checked_with_crl(&caches, &url, wait).await.status,
            "Revoked"
        );
        assert_eq!(
            server.asked_with().last().cloned(),
            Some(Some("\"v2\"".to_string()))
        );
        assert_eq!(lookups("crl", "not_modified"), 1.0);
        assert_eq!(
            checked_with_crl(&caches, &url, wait).await.status,
            "Revoked"
        );
        assert_eq!(server.asked_with().len(), 3);
        assert_eq!(lookups("crl", "hit"), 3.0);

        let (kept, bytes) = caches.crl_cache_use();
        assert_eq!(kept, 1);
        assert_eq!(
            ou_runtime::app_metrics::probe::CERTIFICATE_REVOCATION_CRL_CACHE_SIZE.read_now(),
            vec![(1.0, Vec::new())]
        );
        assert_eq!(
            ou_runtime::app_metrics::probe::CERTIFICATE_REVOCATION_CRL_CACHE_BYTES.read_now(),
            vec![(bytes as f64, Vec::new())]
        );
        Ok(())
    }

    /// #14534: a CRL whose issuer publishes the next one sooner than in an hour is asked for
    /// again when that one is due.
    #[tokio::test]
    async fn a_crl_due_within_the_hour_is_asked_for_again_when_it_is_due() -> TestResult {
        let due = (Utc::now() + chrono::Duration::minutes(10))
            .format("%y%m%d%H%M%SZ")
            .to_string();
        let server = ChangingCrl::serving(build_mock_crl_der_until(None, due.as_bytes()), "\"v1\"");
        let url = server.listen().await?;
        let caches = RevocationCaches::new(64);
        let wait = Duration::from_secs(5);

        assert_eq!(
            checked_with_crl(&caches, &url, wait).await.status,
            "Not Revoked"
        );
        caches.skip(Duration::from_secs(8 * 60));
        assert_eq!(
            checked_with_crl(&caches, &url, wait).await.status,
            "Not Revoked"
        );
        assert_eq!(server.asked_with().len(), 1);
        caches.skip(Duration::from_secs(3 * 60));
        assert_eq!(
            checked_with_crl(&caches, &url, wait).await.status,
            "Not Revoked"
        );
        assert_eq!(server.asked_with(), vec![None, Some("\"v1\"".to_string())]);
        Ok(())
    }

    /// #14534: a CRL download the check stops waiting for runs on, and the next check reads
    /// the CRL it kept.
    #[tokio::test]
    async fn a_crl_the_check_stopped_waiting_for_is_kept_for_the_next_check() -> TestResult {
        let server = ChangingCrl::serving(build_mock_crl_der(Some(&CACHED_SERIAL)), "\"v1\"");
        *server.delay.lock() = Duration::from_millis(500);
        let url = server.listen().await?;
        let caches = RevocationCaches::new(64);

        let first = checked_with_crl(&caches, &url, Duration::from_millis(100)).await;
        assert_eq!(first.status, "Unknown");
        assert_eq!(first.error.as_deref(), Some("CRL download timed out."));
        let kept = tokio::time::timeout(Duration::from_secs(10), async {
            while caches.crl_cache_use().0 == 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        assert!(kept.is_ok(), "the download did not finish");

        let second = checked_with_crl(&caches, &url, Duration::from_secs(5)).await;
        assert_eq!(second.status, "Revoked", "{second:?}");
        assert_eq!(server.asked_with().len(), 1);
        assert_eq!(lookups("crl", "hit"), 1.0);
        Ok(())
    }

    /// #14534: a CRL that could not be downloaded is asked for again after 5 minutes, not by
    /// every check before then.
    #[tokio::test]
    async fn a_crl_that_could_not_be_downloaded_is_asked_for_again_after_five_minutes() -> TestResult
    {
        let server = ChangingCrl::serving(Vec::new(), "\"v1\"");
        *server.failing_with.lock() = Some(http::StatusCode::SERVICE_UNAVAILABLE);
        let url = server.listen().await?;
        let caches = RevocationCaches::new(64);
        let wait = Duration::from_secs(5);

        let failed = checked_with_crl(&caches, &url, wait).await;
        assert_eq!(failed.status, "Unknown");
        assert_eq!(
            failed.error.as_deref(),
            Some("CRL server returned HTTP 503")
        );
        caches.skip(Duration::from_secs(4 * 60));
        let still = checked_with_crl(&caches, &url, wait).await;
        assert_eq!(still.error.as_deref(), Some("CRL server returned HTTP 503"));
        assert_eq!(server.asked_with().len(), 1);

        *server.failing_with.lock() = None;
        server.change_to(build_mock_crl_der(None), "\"v1\"");
        caches.skip(Duration::from_secs(2 * 60));
        assert_eq!(
            checked_with_crl(&caches, &url, wait).await.status,
            "Not Revoked"
        );
        // A CRL that could not be used is not asked for by name.
        assert_eq!(server.asked_with(), vec![None, None]);
        Ok(())
    }

    /// #14534: an OCSP answer is kept until the issuer's next update, and checks that need
    /// one at once share a single request to the responder.
    #[tokio::test]
    async fn an_ocsp_answer_is_kept_until_it_is_due_and_shared_by_checks_asking_at_once(
    ) -> TestResult {
        let due = (Utc::now() + chrono::Duration::minutes(2))
            .format("%Y%m%d%H%M%SZ")
            .to_string();
        let response = build_mock_ocsp_response_until(&CACHED_SERIAL, false, Some(due.as_bytes()));
        let asked = Arc::new(AtomicUsize::new(0));
        let app = Router::new().route(
            "/ocsp",
            post({
                let asked = Arc::clone(&asked);
                move || {
                    let (asked, response) = (Arc::clone(&asked), response.clone());
                    async move {
                        asked.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        response
                    }
                }
            }),
        );
        let addr = serve(app).await?;
        let issuer_der = synthetic_certificate(&der_name(&[(CN_OID, "Test CA")]), &[]);
        let leaf = synthetic_cert_with_revocation_urls(
            &CACHED_SERIAL,
            Some(&format!("http://{addr}/ocsp")),
            None,
        );
        let caches = RevocationCaches::new(64);
        let proxy = ProbeProxy::default();
        let check = || {
            check_certificate_revocation_with(
                &caches,
                &leaf,
                std::slice::from_ref(&issuer_der),
                &[],
                &[],
                &proxy,
                Duration::from_secs(5),
            )
        };

        let (first, second) = tokio::join!(check(), check());
        assert_eq!(first.status, "Not Revoked", "{first:?}");
        assert_eq!(second.status, "Not Revoked", "{second:?}");
        assert_eq!(first.method.as_deref(), Some("OCSP"));
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        assert_eq!(
            (lookups("ocsp", "miss"), lookups("ocsp", "joined")),
            (1.0, 1.0)
        );

        caches.skip(Duration::from_secs(60));
        assert_eq!(check().await.status, "Not Revoked");
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        assert_eq!(lookups("ocsp", "hit"), 1.0);

        caches.skip(Duration::from_secs(2 * 60));
        assert_eq!(check().await.status, "Not Revoked");
        assert_eq!(asked.load(Ordering::SeqCst), 2);
        Ok(())
    }

    #[tokio::test]
    async fn ssl_reports_self_signed_cert_in_chain_and_post_quantum_key_exchange() -> TestResult {
        let ca = TestCa::new()?;
        let (leaf_cert, leaf_key) = localhost_leaf(&ca)?;
        // Present [leaf, private_ca_root] so the untrusted self-signed root is in the chain.
        let chain = vec![CertificateDer::from(leaf_cert), ca.cert.clone()];
        let tls_cfg = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(chain, leaf_key)?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let acceptor = TlsAcceptor::from(Arc::new(tls_cfg));
        let server = tokio::spawn(async move {
            // Strict pass fails certificate verification; lenient pass completes.
            for _ in 0..2 {
                let (stream, _) = listener.accept().await?;
                let _ = acceptor.accept(stream).await;
            }
            Ok::<(), std::io::Error>(())
        });

        let res = check_ssl("127.0.0.1", port, Duration::from_secs(5), &[]).await?;
        joined(server).await??;

        assert_eq!(res.is_valid_certificate, Some(false));
        assert_eq!(
            res.certificate_validation_error_code.as_deref(),
            Some("SELF_SIGNED_CERT_IN_CHAIN")
        );
        assert_eq!(res.is_self_signed, Some(true));
        // aws-lc-rs TLS 1.3 default provider negotiates X25519MLKEM768.
        assert_eq!(res.supports_post_quantum_key_exchange, Some(true));
        assert_eq!(
            res.post_quantum_key_exchange_group.as_deref(),
            Some("X25519MLKEM768")
        );

        // TLS 1.2 cannot use post-quantum hybrid ML-KEM key exchange -> Some(false).
        static TLS12_ONLY: &[&rustls::SupportedProtocolVersion] = &[&rustls::version::TLS12];
        let (tls12_port, tls12_server) = start_tls_server(TLS12_ONLY, localhost_leaf(&ca)?).await?;
        let tls12_res = check_ssl(
            "127.0.0.1",
            tls12_port,
            Duration::from_secs(5),
            std::slice::from_ref(&ca.cert),
        )
        .await?;
        joined(tls12_server).await??;
        assert_eq!(tls12_res.tls_protocol.as_deref(), Some("TLSv1.2"));
        assert_eq!(tls12_res.supports_post_quantum_key_exchange, Some(false));
        assert_eq!(tls12_res.post_quantum_key_exchange_group, None);
        Ok(())
    }
}
