//! SSL/TLS certificate monitor (`SslMonitor`) with:
//! - Zero-unsafe pure-Rust ASN.1 DER X.509 certificate parser (subject CN/O/OU/L/ST/C,
//!   issuer, serial number, SHA-1 & SHA-256 fingerprints, SANs, NotBefore/NotAfter,
//!   public key algorithm, self-signed detection, hostname/SAN matching)
//! - Live `tokio-rustls` TLS handshake capturing peer certificate chain even on
//!   verification failure, alongside strict WebPKI chain & hostname verification.

use crate::monitors::check_budget::{cap_attempt_timeout, cap_to_time_left};
use crate::monitors::network::{
    connect_host, describe_attempts, strip_ipv6_brackets, HostConnectError, HostResolver,
    SystemResolver,
};
use crate::monitors::revocation::{
    check_certificate_revocation, describe_revocation, RevocationEgress,
    DEFAULT_REVOCATION_CHECK_TIMEOUT,
};
use crate::monitors::step_limits::{can_retry, RETRY_PAUSE};
use crate::outbound_proxy::ProbeProxy;
use crate::proxy_tunnel::{authority, open_tunnel, Tunnel};
use crate::trusted_ca::TrustedCas;
use crate::wire::{ProbeAttempt, SslMonitorResponse};
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use parking_lot::Mutex;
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

/// Formats Node's `SSLMonitor.getSslMonitorResponse` timeout message.
fn ssl_timeout_message(timeout: Duration) -> String {
    format!(
        "SSL Certificate Monitor - the connection timed out after {}ms.",
        timeout.as_millis()
    )
}

/// Maps a rustls verification error to the Node.js TLS error code the platform keys off.
#[cfg(test)]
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
/// through a tunnel the probe's proxy opens. When `resolver` is present on `Tunnel`, the
/// proxy receives `CONNECT <approved_ip>:<port>` so it cannot re-resolve a DNS-rebound
/// hostname, while TLS SNI and certificate verification still use the original `host`.
#[derive(Clone, Copy)]
enum Route<'a> {
    Direct(&'a dyn HostResolver),
    Tunnel {
        proxy: &'a Url,
        resolver: Option<&'a dyn HostResolver>,
    },
}

/// Checks the certificate `host:port` serves as the TS probe's `SSLMonitor.ping` does: a
/// server that cannot be reached, or whose certificate is not valid, is tried again a second
/// later, `retries` times, since the next connection may reach another backend or a
/// certificate just replaced. It goes through `proxy`'s tunnel unless `NO_PROXY` names it.
/// The issuer of a valid certificate is asked by `revocation`, if any, whether it has revoked
/// it.
/// Target endpoint and retry/TLS options for [`check_certificate_with_resolver`].
pub(crate) struct SslCheckRequest<'a> {
    pub(crate) host: &'a str,
    pub(crate) port: u16,
    pub(crate) timeout: Duration,
    pub(crate) retries: u32,
    pub(crate) trusted_cas: &'a TrustedCas,
    pub(crate) proxy: &'a ProbeProxy,
    pub(crate) revocation: Option<&'a RevocationEgress>,
}

pub(crate) async fn check_certificate(
    host: &str,
    port: u16,
    timeout: Duration,
    retries: u32,
    trusted_cas: &TrustedCas,
    proxy: &ProbeProxy,
    revocation: Option<&RevocationEgress>,
) -> SslCheckOutcome {
    let route = match proxy.tunnel_for(host, port) {
        Some(proxy) => Route::Tunnel {
            proxy,
            resolver: None,
        },
        None => Route::Direct(&SystemResolver),
    };
    check_certificate_with(
        route,
        host,
        port,
        timeout,
        retries,
        trusted_cas.certificates(),
        revocation,
    )
    .await
}

/// [`check_certificate`] resolving `request.host` through `resolver` (both for direct
/// connections and to pin the `CONNECT` target IP when tunneling through a proxy).
pub(crate) async fn check_certificate_with_resolver(
    resolver: &dyn HostResolver,
    request: SslCheckRequest<'_>,
) -> SslCheckOutcome {
    let SslCheckRequest {
        host,
        port,
        timeout,
        retries,
        trusted_cas,
        proxy,
        revocation,
    } = request;
    let route = match proxy.tunnel_for(host, port) {
        Some(proxy) => Route::Tunnel {
            proxy,
            resolver: Some(resolver),
        },
        None => Route::Direct(resolver),
    };
    check_certificate_with(
        route,
        host,
        port,
        timeout,
        retries,
        trusted_cas.certificates(),
        revocation,
    )
    .await
}

/// [`check_certificate`] reaching `host` by `route` and trusting `extra_roots` too.
async fn check_certificate_with(
    route: Route<'_>,
    host: &str,
    port: u16,
    timeout: Duration,
    retries: u32,
    extra_roots: &[CertificateDer<'static>],
    revocation: Option<&RevocationEgress>,
) -> SslCheckOutcome {
    let mut attempts = Vec::new();
    loop {
        let attempt_number = attempts.len() as u32 + 1;
        let attempted_at = Utc::now();
        let started = Instant::now();
        let timeout = cap_attempt_timeout(timeout, Duration::ZERO);
        let outcome =
            match check_ssl_via_opts(route, host, port, timeout, extra_roots, revocation).await {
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
/// second handshake on certificate validation failure, and returns `SslMonitorResponse`,
/// without asking whether the certificate was revoked.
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
    check_ssl_via_opts(
        Route::Direct(resolver),
        host,
        port,
        timeout,
        extra_roots,
        None,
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
        Route::Tunnel { proxy, resolver } => match resolver {
            Some(resolver) => {
                let addrs = tokio::time::timeout_at(deadline, resolver.lookup(host, port))
                    .await
                    .map_err(|_| SslCheckFailure::timed_out(ssl_timeout_message(timeout)))?
                    .map_err(|err| {
                        connect_failure(host, port, timeout, HostConnectError::Lookup(err))
                    })?;
                if addrs.is_empty() {
                    return Err(connect_failure(
                        host,
                        port,
                        timeout,
                        HostConnectError::NoAddresses,
                    ));
                }
                let mut last_error: Option<SslCheckFailure> = None;
                for addr in addrs {
                    let target = authority(&addr.ip().to_string(), addr.port());
                    match tokio::time::timeout_at(
                        deadline,
                        open_tunnel(proxy, &target, extra_roots),
                    )
                    .await
                    {
                        Ok(Ok(stream)) => return Ok(stream),
                        Ok(Err(error)) => {
                            last_error = Some(SslCheckFailure::new(format!(
                                "TCP connect to {host}:{port} failed: {error}"
                            )));
                        }
                        Err(_) => {
                            return Err(SslCheckFailure::timed_out(ssl_timeout_message(timeout)));
                        }
                    }
                }
                Err(last_error.unwrap_or_else(|| {
                    connect_failure(host, port, timeout, HostConnectError::NoAddresses)
                }))
            }
            None => tokio::time::timeout_at(
                deadline,
                open_tunnel(proxy, &authority(host, port), extra_roots),
            )
            .await
            .map_err(|_| SslCheckFailure::timed_out(ssl_timeout_message(timeout)))?
            .map_err(|error| {
                SslCheckFailure::new(format!("TCP connect to {host}:{port} failed: {error}"))
            }),
        },
    }
}

/// [`check_ssl`] reaching `host` by `route`, with two-pass strict->lenient handshaking, and
/// asking a valid certificate's issuer by `revocation`, if any, whether it has revoked it.
async fn check_ssl_via_opts(
    route: Route<'_>,
    host: &str,
    port: u16,
    timeout: Duration,
    extra_roots: &[CertificateDer<'static>],
    revocation: Option<&RevocationEgress>,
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

            // Within what is left of the check's time for its attempts (#12298): the strict
            // handshake may have used most of it.
            let timeout = cap_to_time_left(timeout);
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

    // The strict handshake checked everything but revocation. Ask the issuer about a
    // certificate that passed the rest: one that failed is already not valid.
    let revocation = match revocation.filter(|_| is_valid) {
        Some(egress) => {
            let rev = check_certificate_revocation(
                &leaf_der,
                &intermediates_der,
                &stapled_ocsp,
                egress,
                cap_to_time_left(DEFAULT_REVOCATION_CHECK_TIMEOUT),
            )
            .await;
            if rev.status == "Revoked" {
                is_valid = false;
                err_code = Some("CERT_REVOKED".to_string());
                err_msg = Some(describe_revocation(&rev));
            }
            Some(rev)
        }
        None => None,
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
    use crate::monitors::network::PinnedHostResolver;
    use crate::proxy_tunnel::tests::{FakeProxy, ProxyAnswer};
    use crate::test_support::{joined, localhost_leaf, FakeResolver, TestCa};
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
            None,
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
            None,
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
            None,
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
            None,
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
            None,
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

    #[tokio::test]
    async fn pqc_secondary_probe_covers_classical_tls13_rejection_mlkem_and_error_helpers(
    ) -> TestResult {
        // 1. pqc_group_name all arms + ssl_timeout_message + map_rustls_error_code_with_chain all arms
        assert_eq!(
            pqc_group_name(NamedGroup::X25519MLKEM768),
            Some("X25519MLKEM768")
        );
        assert_eq!(
            pqc_group_name(NamedGroup::secp256r1MLKEM768),
            Some("SecP256r1MLKEM768")
        );
        assert_eq!(
            pqc_group_name(NamedGroup::secp384r1MLKEM1024),
            Some("SecP384r1MLKEM1024")
        );
        assert_eq!(pqc_group_name(NamedGroup::X25519), None);
        assert!(ssl_timeout_message(Duration::from_millis(1500)).contains("1500ms"));

        let ca = TestCa::new()?;
        let (leaf_cert, leaf_key) = localhost_leaf(&ca)?;
        assert_eq!(
            map_rustls_error_code(
                &RustlsError::InvalidCertificate(rustls::CertificateError::Expired),
                &leaf_cert
            ),
            "CERT_HAS_EXPIRED"
        );
        assert_eq!(
            map_rustls_error_code(
                &RustlsError::InvalidCertificate(rustls::CertificateError::NotValidYet),
                &leaf_cert
            ),
            "CERT_NOT_YET_VALID"
        );
        assert_eq!(
            map_rustls_error_code(
                &RustlsError::InvalidCertificate(rustls::CertificateError::NotValidForName),
                &leaf_cert
            ),
            "ERR_TLS_CERT_ALTNAME_INVALID"
        );
        assert_eq!(
            map_rustls_error_code(
                &RustlsError::InvalidCertificate(rustls::CertificateError::UnknownIssuer),
                &leaf_cert
            ),
            "UNABLE_TO_VERIFY_LEAF_SIGNATURE"
        );

        // 2. TLS 1.3 server offering ONLY classical X25519 -> primary handshake succeeds with TLSv1.3
        //    classical group, triggering `probe_post_quantum_key_exchange` which gets a TLS alert rejection -> Some(false)!
        let mut classical_provider = aws_lc_rs::default_provider();
        classical_provider.kx_groups = vec![aws_lc_rs::kx_group::X25519];
        let server_cfg = ServerConfig::builder_with_provider(Arc::new(classical_provider))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_no_client_auth()
            .with_single_cert(vec![CertificateDer::from(leaf_cert)], leaf_key)?;
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_cfg));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let srv = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let acc = acceptor.clone();
                tokio::spawn(async move {
                    let _ = acc.accept(stream).await;
                });
            }
        });
        let out = check_certificate_with(
            Route::Direct(&SystemResolver),
            "127.0.0.1",
            port,
            Duration::from_secs(5),
            0,
            std::slice::from_ref(&ca.cert),
            None,
        )
        .await;
        srv.abort();
        assert_eq!(out.ssl_response.tls_protocol.as_deref(), Some("TLSv1.3"));
        assert_eq!(
            out.ssl_response.supports_post_quantum_key_exchange,
            Some(false)
        );
        assert_eq!(out.ssl_response.post_quantum_key_exchange_group, None);

        // 3. Direct probe_post_quantum_key_exchange against ML-KEM TLS 1.3 server + too-short timeout + bad host
        static TLS13_ONLY: &[&rustls::SupportedProtocolVersion] = &[&rustls::version::TLS13];
        let (mlkem_port, mlkem_srv) = start_tls_server(TLS13_ONLY, localhost_leaf(&ca)?).await?;
        let (pqc_ok, pqc_grp) = probe_post_quantum_key_exchange(
            &SystemResolver,
            "127.0.0.1",
            mlkem_port,
            Duration::from_secs(2),
        )
        .await;
        assert_eq!(pqc_ok, Some(true));
        assert_eq!(pqc_grp.as_deref(), Some("X25519MLKEM768"));
        mlkem_srv.abort();

        assert_eq!(
            probe_post_quantum_key_exchange(
                &SystemResolver,
                "127.0.0.1",
                1,
                Duration::from_millis(50)
            )
            .await,
            (None, None)
        );
        assert_eq!(
            probe_post_quantum_key_exchange(
                &SystemResolver,
                "not a valid host!!",
                443,
                Duration::from_secs(1)
            )
            .await,
            (None, None)
        );
        Ok(())
    }

    #[tokio::test]
    async fn pinned_resolver_pins_proxy_connect_to_approved_ip_while_keeping_sni() -> TestResult {
        let ca = TestCa::new()?;
        let (cert, key) = ca.issue(
            "rebind",
            "/CN=rebind.example.test/O=OneUptime Test",
            "basicConstraints=CA:FALSE\nkeyUsage=digitalSignature\n\
             extendedKeyUsage=serverAuth\nsubjectAltName=DNS:rebind.example.test\n",
        )?;
        let (port, server) =
            start_tls_server(rustls::DEFAULT_VERSIONS, (cert.clone(), key)).await?;
        let proxy = FakeProxy::start(
            SocketAddr::from(([127, 0, 0, 1], port)),
            ProxyAnswer::Opens,
            None,
        )
        .await?;
        let trusted = TrustedCas::from_pem(&ca.pem()).0;
        let pinned = PinnedHostResolver(vec![IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))]);

        let out = check_certificate_with_resolver(
            &pinned,
            SslCheckRequest {
                host: "rebind.example.test",
                port,
                timeout: Duration::from_secs(5),
                retries: 0,
                trusted_cas: &trusted,
                proxy: &through(&proxy, "")?,
                revocation: None,
            },
        )
        .await;

        joined(server).await??;
        assert!(out.is_online, "{}", out.failure_cause);
        assert_eq!(out.ssl_response.is_valid_certificate, Some(true));
        assert_eq!(
            out.ssl_response.common_name.as_deref(),
            Some("rebind.example.test")
        );
        let connects: Vec<String> = proxy
            .requests()
            .iter()
            .map(|head| head.lines().next().unwrap_or_default().to_string())
            .collect();
        assert_eq!(
            connects,
            [format!("CONNECT 127.0.0.1:{port} HTTP/1.1")],
            "proxy CONNECT must pin the SSRF-approved IP, never the raw hostname"
        );

        // Pass 2 (lenient handshake on untrusted certificate) must ALSO pin the CONNECT IP.
        let untrusted_leaf = ca.issue(
            "rebind-untrusted",
            "/CN=rebind.example.test/O=OneUptime Test",
            "basicConstraints=CA:FALSE\nkeyUsage=digitalSignature\n\
             extendedKeyUsage=serverAuth\nsubjectAltName=DNS:rebind.example.test\n",
        )?;
        let (u_port, u_server) = start_tls_server(rustls::DEFAULT_VERSIONS, untrusted_leaf).await?;
        let u_proxy = FakeProxy::start(
            SocketAddr::from(([127, 0, 0, 1], u_port)),
            ProxyAnswer::Opens,
            None,
        )
        .await?;
        let out_untrusted = check_certificate_with_resolver(
            &pinned,
            SslCheckRequest {
                host: "rebind.example.test",
                port: u_port,
                timeout: Duration::from_secs(5),
                retries: 0,
                trusted_cas: &TrustedCas::default(),
                proxy: &through(&u_proxy, "")?,
                revocation: None,
            },
        )
        .await;
        joined(u_server).await??;
        assert!(out_untrusted.is_online);
        assert_eq!(out_untrusted.ssl_response.is_valid_certificate, Some(false));
        let u_connects: Vec<String> = u_proxy
            .requests()
            .iter()
            .map(|head| head.lines().next().unwrap_or_default().to_string())
            .collect();
        assert_eq!(
            u_connects,
            [
                format!("CONNECT 127.0.0.1:{u_port} HTTP/1.1"),
                format!("CONNECT 127.0.0.1:{u_port} HTTP/1.1"),
            ],
            "both strict and lenient TLS passes must tunnel to the pinned IP"
        );

        // Fail closed when the pinned resolver yields no addresses (never fall back to raw hostname).
        let empty_pinned = PinnedHostResolver(Vec::new());
        let out_empty = check_certificate_with_resolver(
            &empty_pinned,
            SslCheckRequest {
                host: "rebind.example.test",
                port,
                timeout: Duration::from_secs(5),
                retries: 0,
                trusted_cas: &trusted,
                proxy: &through(&proxy, "")?,
                revocation: None,
            },
        )
        .await;
        assert!(!out_empty.is_online);
        assert_eq!(proxy.requests().len(), 1);
        Ok(())
    }
}
