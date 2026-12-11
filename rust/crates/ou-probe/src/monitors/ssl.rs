//! SSL/TLS certificate monitor (`SslMonitor`) with:
//! - Zero-unsafe pure-Rust ASN.1 DER X.509 certificate parser (subject CN/O/OU/L/ST/C,
//!   issuer, serial number, SHA-1 & SHA-256 fingerprints, SANs, NotBefore/NotAfter,
//!   public key algorithm, self-signed detection, hostname/SAN matching)
//! - Live `tokio-rustls` TLS handshake capturing peer certificate chain even on
//!   verification failure, alongside strict WebPKI chain & hostname verification.

use crate::wire::SslMonitorResponse;
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use parking_lot::Mutex;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, DigitallySignedStruct, Error as RustlsError, RootCertStore, SignatureScheme,
};
use sha1::{Digest as Sha1Digest, Sha1};
use sha2::Sha256;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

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

fn decode_oid(bytes: &[u8]) -> Result<String, X509Error> {
    if bytes.is_empty() {
        return Err(X509Error::MalformedDer("empty OID".to_string()));
    }
    let first = bytes[0];
    let mut arcs = vec![u64::from(first / 40), u64::from(first % 40)];
    let mut acc = 0u64;
    let mut in_arc = false;
    for &b in &bytes[1..] {
        acc = acc
            .checked_shl(7)
            .ok_or_else(|| X509Error::MalformedDer("OID arc overflow".to_string()))?
            | u64::from(b & 0x7f);
        in_arc = true;
        if (b & 0x80) == 0 {
            arcs.push(acc);
            acc = 0;
            in_arc = false;
        }
    }
    if in_arc {
        return Err(X509Error::MalformedDer("truncated OID arc".to_string()));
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
    let mut cur = name_value;
    while !cur.is_empty() {
        let Ok(rdn_set) = read_tlv(cur) else {
            break;
        };
        cur = rdn_set.rest;
        let mut set_cur = rdn_set.value;
        while !set_cur.is_empty() {
            let Ok(atv_seq) = read_tlv(set_cur) else {
                break;
            };
            set_cur = atv_seq.rest;
            let Ok(oid_tlv) = read_tlv(atv_seq.value) else {
                continue;
            };
            if oid_tlv.tag != 0x06 {
                continue;
            }
            let Ok(val_tlv) = read_tlv(oid_tlv.rest) else {
                continue;
            };
            let Ok(oid) = decode_oid(oid_tlv.value) else {
                continue;
            };
            let text = String::from_utf8_lossy(val_tlv.value).trim().to_string();
            if text.is_empty() {
                continue;
            }
            match oid.as_str() {
                "2.5.4.3" => fields.cn = Some(text),
                "2.5.4.10" => fields.o = Some(text),
                "2.5.4.11" => fields.ou = Some(text),
                "2.5.4.7" => fields.l = Some(text),
                "2.5.4.8" => fields.st = Some(text),
                "2.5.4.6" => fields.c = Some(text),
                _ => {}
            }
        }
    }
    fields
}

fn parse_x509_time(tlv: &DerTlv<'_>) -> Result<DateTime<Utc>, X509Error> {
    let s = std::str::from_utf8(tlv.value)
        .map_err(|_| X509Error::InvalidTime("non-UTF8 time".to_string()))?
        .trim_end_matches('Z');
    let (year, rest) = match tlv.tag {
        0x17 => {
            // UTCTime: YYMMDDHHMMSS
            if s.len() < 12 {
                return Err(X509Error::InvalidTime(s.to_string()));
            }
            let yy: i32 = s[0..2]
                .parse()
                .map_err(|_| X509Error::InvalidTime(s.to_string()))?;
            let full_year = if yy >= 50 { 1900 + yy } else { 2000 + yy };
            (full_year, &s[2..])
        }
        0x18 => {
            // GeneralizedTime: YYYYMMDDHHMMSS
            if s.len() < 14 {
                return Err(X509Error::InvalidTime(s.to_string()));
            }
            let yyyy: i32 = s[0..4]
                .parse()
                .map_err(|_| X509Error::InvalidTime(s.to_string()))?;
            (yyyy, &s[4..])
        }
        other => {
            return Err(X509Error::InvalidTime(format!(
                "unexpected tag 0x{other:02x}"
            )));
        }
    };
    let month: u32 = rest[0..2]
        .parse()
        .map_err(|_| X509Error::InvalidTime(s.to_string()))?;
    let day: u32 = rest[2..4]
        .parse()
        .map_err(|_| X509Error::InvalidTime(s.to_string()))?;
    let hour: u32 = rest[4..6]
        .parse()
        .map_err(|_| X509Error::InvalidTime(s.to_string()))?;
    let min: u32 = rest[6..8]
        .parse()
        .map_err(|_| X509Error::InvalidTime(s.to_string()))?;
    let sec: u32 = rest[8..10]
        .parse()
        .map_err(|_| X509Error::InvalidTime(s.to_string()))?;

    let date = NaiveDate::from_ymd_opt(year, month, day)
        .ok_or_else(|| X509Error::InvalidTime(s.to_string()))?;
    let time = NaiveTime::from_hms_opt(hour, min, sec)
        .ok_or_else(|| X509Error::InvalidTime(s.to_string()))?;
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
    let mut sans = Vec::new();
    let Ok(seq) = read_tlv(extn_val_bytes) else {
        return sans;
    };
    let mut cur = seq.value;
    while !cur.is_empty() {
        let Ok(item) = read_tlv(cur) else {
            break;
        };
        cur = item.rest;
        match item.tag {
            0x82 => {
                // dNSName [2] IMPLICIT IA5String
                let dns = String::from_utf8_lossy(item.value).trim().to_string();
                if !dns.is_empty() {
                    sans.push(dns);
                }
            }
            0x87 => {
                // iPAddress [7] IMPLICIT OCTET STRING
                if item.value.len() == 4 {
                    let ip =
                        Ipv4Addr::new(item.value[0], item.value[1], item.value[2], item.value[3]);
                    sans.push(ip.to_string());
                } else if item.value.len() == 16 {
                    let mut octs = [0u8; 16];
                    octs.copy_from_slice(item.value);
                    sans.push(Ipv6Addr::from(octs).to_string());
                }
            }
            _ => {}
        }
    }
    sans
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

    // Optional extensions [3]
    let mut subject_alt_names = Vec::new();
    let mut ext_cur = spki_tlv.rest;
    while !ext_cur.is_empty() {
        let Ok(opt_tlv) = read_tlv(ext_cur) else {
            break;
        };
        ext_cur = opt_tlv.rest;
        if opt_tlv.tag == 0xa3 {
            if let Ok(exts_seq) = read_tlv(opt_tlv.value) {
                let mut e_cur = exts_seq.value;
                while !e_cur.is_empty() {
                    let Ok(ext_seq) = read_tlv(e_cur) else {
                        break;
                    };
                    e_cur = ext_seq.rest;
                    let Ok(oid_tlv) = read_tlv(ext_seq.value) else {
                        continue;
                    };
                    let Ok(oid) = decode_oid(oid_tlv.value) else {
                        continue;
                    };
                    if oid != "2.5.29.17" {
                        continue;
                    }
                    // Skip optional critical BOOLEAN (0x01)
                    let Ok(next_tlv) = read_tlv(oid_tlv.rest) else {
                        continue;
                    };
                    let octets = if next_tlv.tag == 0x01 {
                        read_tlv(next_tlv.rest).ok()
                    } else {
                        Some(next_tlv)
                    };
                    if let Some(oct) = octets {
                        if oct.tag == 0x04 {
                            subject_alt_names = parse_san_extension(oct.value);
                        }
                    }
                }
            }
        }
    }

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
// Live TLS inspection handshake using tokio-rustls
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct CapturedTlsState {
    leaf_der: Option<Vec<u8>>,
    validation_error: Option<(String, String)>,
}

struct InspectingCertVerifier {
    strict: Arc<WebPkiServerVerifier>,
    captured: Arc<Mutex<CapturedTlsState>>,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl std::fmt::Debug for InspectingCertVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InspectingCertVerifier").finish()
    }
}

impl ServerCertVerifier for InspectingCertVerifier {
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
        if let Err(err) = strict_res {
            let code = map_rustls_error_code(&err, end_entity.as_ref());
            guard.validation_error = Some((code, err.to_string()));
        }
        // Always complete the handshake so we can inspect certificate details & TLS cipher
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

fn map_rustls_error_code(err: &RustlsError, leaf_der: &[u8]) -> String {
    let msg = err.to_string();
    if msg.contains("Expired") {
        return "CERT_HAS_EXPIRED".to_string();
    }
    if msg.contains("NotValidYet") {
        return "CERT_NOT_YET_VALID".to_string();
    }
    if msg.contains("NotValidForName") {
        return "ERR_TLS_CERT_ALTNAME_INVALID".to_string();
    }
    if parse_x509_der(leaf_der).is_ok_and(|c| c.is_self_signed) {
        return "DEPTH_ZERO_SELF_SIGNED_CERT".to_string();
    }
    "UNABLE_TO_VERIFY_LEAF_SIGNATURE".to_string()
}

/// Connects to `host:port` over TLS, parses the leaf X.509 certificate, validates
/// chain + hostname against WebPKI roots (plus optional `extra_roots`), and returns `SslMonitorResponse`.
pub async fn check_ssl(
    host: &str,
    port: u16,
    timeout: Duration,
    extra_roots: &[CertificateDer<'static>],
) -> Result<SslMonitorResponse, String> {
    let start = Instant::now();
    let provider = Arc::new(aws_lc_rs::default_provider());
    let mut root_store = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    for root in extra_roots {
        let _ = root_store.add(root.clone());
    }
    let strict =
        WebPkiServerVerifier::builder_with_provider(Arc::new(root_store), Arc::clone(&provider))
            .build()
            .map_err(|e| format!("failed to build WebPKI verifier: {e}"))?;

    let captured = Arc::new(Mutex::new(CapturedTlsState::default()));
    let verifier = Arc::new(InspectingCertVerifier {
        strict,
        captured: Arc::clone(&captured),
        provider: Arc::clone(&provider),
    });

    let tls_config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS config error: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();

    let server_name = if let Ok(ip) = host.parse::<IpAddr>() {
        ServerName::IpAddress(ip.into())
    } else {
        ServerName::try_from(host.to_string())
            .map_err(|e| format!("invalid TLS server name '{host}': {e}"))?
    };

    let tcp = tokio::time::timeout(timeout, TcpStream::connect((host, port)))
        .await
        .map_err(|_| format!("TCP connect to {host}:{port} timed out"))?
        .map_err(|e| format!("TCP connect to {host}:{port} failed: {e}"))?;

    let connector = TlsConnector::from(Arc::new(tls_config));
    let tls_stream = tokio::time::timeout(timeout, connector.connect(server_name, tcp))
        .await
        .map_err(|_| format!("TLS handshake with {host}:{port} timed out"))?
        .map_err(|e| format!("TLS handshake with {host}:{port} failed: {e}"))?;

    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    let (_, conn) = tls_stream.get_ref();
    let tls_protocol = conn.protocol_version().map(|v| match v {
        rustls::ProtocolVersion::TLSv1_3 => "TLSv1.3".to_string(),
        rustls::ProtocolVersion::TLSv1_2 => "TLSv1.2".to_string(),
        other => format!("{other:?}"),
    });
    let tls_cipher = conn
        .negotiated_cipher_suite()
        .map(|cs| format!("{:?}", cs.suite()));

    let state = captured.lock();
    let leaf_der = state
        .leaf_der
        .as_deref()
        .ok_or_else(|| "TLS peer presented no certificate".to_string())?;
    let parsed = parse_x509_der(leaf_der).map_err(|e| e.to_string())?;
    let (is_valid, err_code, err_msg) = match &state.validation_error {
        None => (true, None, None),
        Some((code, msg)) => (false, Some(code.clone()), Some(msg.clone())),
    };

    Ok(SslMonitorResponse {
        is_valid_certificate: Some(is_valid),
        certificate_validation_error: err_msg,
        certificate_validation_error_code: err_code,
        is_self_signed: Some(parsed.is_self_signed),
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
        response_time_in_ms: Some(elapsed_ms),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
    use rustls::ServerConfig;
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        let len = content.len();
        if len < 128 {
            out.push(len as u8);
        } else if len < 256 {
            out.push(0x81);
            out.push(len as u8);
        } else {
            out.push(0x82);
            out.push((len >> 8) as u8);
            out.push((len & 0xff) as u8);
        }
        out.extend_from_slice(content);
        out
    }

    fn build_synthetic_x509_der(cn: &str, san_dns: &str, san_ip: [u8; 4]) -> Vec<u8> {
        let mut name_items = Vec::new();
        for (oid_bytes, val) in [
            (&[0x55u8, 0x04, 0x03][..], cn),
            (&[0x55, 0x04, 0x0a][..], "OneUptime Org"),
            (&[0x55, 0x04, 0x0b][..], "Platform"),
            (&[0x55, 0x04, 0x07][..], "San Francisco"),
            (&[0x55, 0x04, 0x08][..], "CA"),
            (&[0x55, 0x04, 0x06][..], "US"),
        ] {
            let atv = der_tlv(
                0x30,
                &[der_tlv(0x06, oid_bytes), der_tlv(0x0c, val.as_bytes())].concat(),
            );
            name_items.extend_from_slice(&der_tlv(0x31, &atv));
        }
        let name = der_tlv(0x30, &name_items);
        let version = der_tlv(0xa0, &der_tlv(0x02, &[2]));
        let serial = der_tlv(0x02, &[0x01, 0x23, 0x45]);
        let sig_alg = der_tlv(0x30, &der_tlv(0x06, &[0x2b, 0x65, 0x70])); // Ed25519
        let validity = der_tlv(
            0x30,
            &[
                der_tlv(0x17, b"250101000000Z"),
                der_tlv(0x18, b"20300101000000Z"),
            ]
            .concat(),
        );
        let spki = der_tlv(
            0x30,
            &[
                der_tlv(0x30, &der_tlv(0x06, &[0x2b, 0x65, 0x70])),
                der_tlv(0x03, &[0x00, 0xaa, 0xbb]),
            ]
            .concat(),
        );
        // SAN extension (OID 2.5.29.17 -> 55 1d 11)
        let san_seq = der_tlv(
            0x30,
            &[der_tlv(0x82, san_dns.as_bytes()), der_tlv(0x87, &san_ip)].concat(),
        );
        let san_ext = der_tlv(
            0x30,
            &[
                der_tlv(0x06, &[0x55, 0x1d, 0x11]),
                der_tlv(0x01, &[0x00]),
                der_tlv(0x04, &san_seq),
            ]
            .concat(),
        );
        let exts = der_tlv(0xa3, &der_tlv(0x30, &san_ext));

        let tbs = der_tlv(
            0x30,
            &[
                version,
                serial,
                sig_alg.clone(),
                name.clone(),
                validity,
                name,
                spki,
                exts,
            ]
            .concat(),
        );
        der_tlv(0x30, &[tbs, sig_alg, der_tlv(0x03, &[0x00, 0x01])].concat())
    }

    #[test]
    fn parses_x509_der_fields_sans_fingerprints_and_host_matching(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let der = build_synthetic_x509_der("status.example.com", "*.example.com", [127, 0, 0, 1]);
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
        assert!(parsed.created_at.is_some());
        assert!(parsed.expires_at.is_some());
        assert_eq!(parsed.fingerprint.len(), 20 * 3 - 1);
        assert_eq!(parsed.fingerprint256.len(), 32 * 3 - 1);
        assert_eq!(
            parsed.subject_alt_names,
            vec!["*.example.com".to_string(), "127.0.0.1".to_string()]
        );

        assert!(parsed.matches_host("api.example.com"));
        assert!(parsed.matches_host("127.0.0.1"));
        assert!(!parsed.matches_host("a.b.example.com"));
        assert!(!parsed.matches_host("evil.org"));

        // Malformed DER rejected cleanly
        assert!(parse_x509_der(&[]).is_err());
        assert!(parse_x509_der(&[0x04, 0x01, 0x00]).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn live_tls_handshake_captures_cert_and_validation_state(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Generate an ephemeral CA + signed leaf cert for real WebPKI validation tests
        let tmp = tempfile::tempdir()?;
        let ca_key_path = tmp.path().join("ca.key");
        let ca_cert_path = tmp.path().join("ca.der");
        let ca_pem_path = tmp.path().join("ca.pem");
        let leaf_key_path = tmp.path().join("leaf.key");
        let leaf_csr_path = tmp.path().join("leaf.csr");
        let leaf_cert_path = tmp.path().join("leaf.der");
        let ext_path = tmp.path().join("ext.cnf");
        std::fs::write(
            &ext_path,
            "basicConstraints=CA:FALSE\nkeyUsage=digitalSignature\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:localhost,IP:127.0.0.1\n",
        )?;

        let run_ssl = |args: &[&str]| -> Result<(), Box<dyn std::error::Error>> {
            let out = std::process::Command::new("openssl").args(args).output()?;
            if !out.status.success() {
                return Err(
                    format!("openssl failed: {}", String::from_utf8_lossy(&out.stderr)).into(),
                );
            }
            Ok(())
        };
        let ca_key_s = ca_key_path.to_str().ok_or("path")?;
        let ca_pem_s = ca_pem_path.to_str().ok_or("path")?;
        let ca_der_s = ca_cert_path.to_str().ok_or("path")?;
        let leaf_key_s = leaf_key_path.to_str().ok_or("path")?;
        let leaf_csr_s = leaf_csr_path.to_str().ok_or("path")?;
        let leaf_der_s = leaf_cert_path.to_str().ok_or("path")?;
        let ext_s = ext_path.to_str().ok_or("path")?;

        run_ssl(&[
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-keyout",
            ca_key_s,
            "-out",
            ca_pem_s,
            "-days",
            "30",
            "-nodes",
            "-subj",
            "/CN=OneUptime Test CA/O=OneUptime Test",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-addext",
            "keyUsage=critical,keyCertSign,cRLSign",
        ])?;
        run_ssl(&["x509", "-in", ca_pem_s, "-outform", "DER", "-out", ca_der_s])?;
        run_ssl(&[
            "req",
            "-new",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-keyout",
            leaf_key_s,
            "-out",
            leaf_csr_s,
            "-nodes",
            "-subj",
            "/CN=localhost/O=OneUptime Test/OU=Probe/L=SF/ST=CA/C=US",
        ])?;
        run_ssl(&[
            "x509",
            "-req",
            "-in",
            leaf_csr_s,
            "-CA",
            ca_pem_s,
            "-CAkey",
            ca_key_s,
            "-CAcreateserial",
            "-outform",
            "DER",
            "-out",
            leaf_der_s,
            "-days",
            "30",
            "-extfile",
            ext_s,
        ])?;

        let ca_cert_der = CertificateDer::from(std::fs::read(&ca_cert_path)?);
        let cert_der = CertificateDer::from(std::fs::read(&leaf_cert_path)?);
        let key_pem = std::fs::read_to_string(&leaf_key_path)?;
        let key_b64: String = key_pem
            .lines()
            .filter(|l| !l.starts_with("-----"))
            .collect();
        let key_bytes =
            base64::Engine::decode(&base64::engine::general_purpose::STANDARD, key_b64)?;
        let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_bytes));

        let provider = Arc::new(aws_lc_rs::default_provider());
        let srv_cfg = ServerConfig::builder_with_provider(Arc::clone(&provider))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![cert_der.clone()], key_der.clone_key())?;
        let acceptor = TlsAcceptor::from(Arc::new(srv_cfg));

        // Second TLS 1.2-only server to exercise verify_tls12_signature & TLSv1.2 reporting
        let srv12_cfg = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS12])?
            .with_no_client_auth()
            .with_single_cert(vec![cert_der], key_der)?;
        let acceptor12 = TlsAcceptor::from(Arc::new(srv12_cfg));
        let listener12 = TcpListener::bind("127.0.0.1:0").await?;
        let port12 = listener12.local_addr()?.port();
        tokio::spawn(async move {
            if let Ok((stream, _)) = listener12.accept().await {
                let _ = acceptor12.accept(stream).await;
            }
        });

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        tokio::spawn(async move {
            for _ in 0..2 {
                if let Ok((stream, _)) = listener.accept().await {
                    let acc = acceptor.clone();
                    tokio::spawn(async move {
                        let _ = acc.accept(stream).await;
                    });
                }
            }
        });

        // 1. Without trusting test CA: is_valid_certificate = false
        let untrusted = check_ssl("127.0.0.1", port, Duration::from_secs(3), &[]).await?;
        assert_eq!(untrusted.is_valid_certificate, Some(false));
        assert_eq!(untrusted.is_self_signed, Some(false));
        assert_eq!(
            untrusted.certificate_validation_error_code.as_deref(),
            Some("UNABLE_TO_VERIFY_LEAF_SIGNATURE")
        );
        assert_eq!(untrusted.common_name.as_deref(), Some("localhost"));
        assert_eq!(untrusted.organization.as_deref(), Some("OneUptime Test"));
        assert_eq!(
            untrusted.public_key_algorithm.as_deref(),
            Some("ECDSA (P-256)")
        );
        assert!(untrusted.tls_protocol.is_some());
        assert!(untrusted.tls_cipher.is_some());

        // 2. Trusting the test CA: is_valid_certificate = true
        let trusted = check_ssl(
            "127.0.0.1",
            port,
            Duration::from_secs(3),
            std::slice::from_ref(&ca_cert_der),
        )
        .await?;
        assert_eq!(trusted.is_valid_certificate, Some(true));
        assert!(trusted.certificate_validation_error.is_none());

        // 3. TLS 1.2 server using hostname "localhost"
        let tls12_res =
            check_ssl("localhost", port12, Duration::from_secs(3), &[ca_cert_der]).await?;
        assert_eq!(tls12_res.tls_protocol.as_deref(), Some("TLSv1.2"));
        assert_eq!(tls12_res.is_valid_certificate, Some(true));
        Ok(())
    }

    #[tokio::test]
    async fn ssl_x509_algorithms_times_errors_and_hostname_edge_cases(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // DER reader & OID decoder edge cases
        assert!(read_tlv(&[0x30]).is_err());
        assert!(read_tlv(&[0x30, 0x80]).is_err());
        assert!(read_tlv(&[0x30, 0x05, 0x01]).is_err());
        assert!(decode_oid(&[]).is_err());
        assert!(decode_oid(&[0x2b, 0x81]).is_err());
        assert_eq!(
            decode_oid(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01])?,
            "1.2.840.113549.1.1.1"
        );

        // parse_x509_time edge cases (1999 UTCTime yy>=50, bad lengths, bad tag, bad digits, bad date/time)
        let t99 = DerTlv {
            tag: 0x17,
            raw: &[],
            value: b"991231235959Z",
            rest: &[],
        };
        assert_eq!(parse_x509_time(&t99)?.format("%Y").to_string(), "1999");
        assert!(parse_x509_time(&DerTlv {
            tag: 0x17,
            raw: &[],
            value: b"short",
            rest: &[]
        })
        .is_err());
        assert!(parse_x509_time(&DerTlv {
            tag: 0x18,
            raw: &[],
            value: b"short",
            rest: &[]
        })
        .is_err());
        assert!(parse_x509_time(&DerTlv {
            tag: 0x04,
            raw: &[],
            value: b"250101000000Z",
            rest: &[]
        })
        .is_err());
        assert!(parse_x509_time(&DerTlv {
            tag: 0x17,
            raw: &[],
            value: b"251399000000Z",
            rest: &[]
        })
        .is_err());
        assert!(parse_x509_time(&DerTlv {
            tag: 0x17,
            raw: &[],
            value: b"250101259999Z",
            rest: &[]
        })
        .is_err());

        // parse_spki_algorithm for RSA, ECDSA P-384, P-521, unknown curve, Ed448, unknown alg
        let rsa_spki = der_tlv(
            0x30,
            &der_tlv(
                0x06,
                &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01],
            ),
        );
        assert_eq!(parse_spki_algorithm(&rsa_spki).as_deref(), Some("RSA"));
        let p384 = der_tlv(
            0x30,
            &[
                der_tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01]),
                der_tlv(0x06, &[0x2b, 0x81, 0x04, 0x00, 0x22]),
            ]
            .concat(),
        );
        assert_eq!(
            parse_spki_algorithm(&p384).as_deref(),
            Some("ECDSA (P-384)")
        );
        let p521 = der_tlv(
            0x30,
            &[
                der_tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01]),
                der_tlv(0x06, &[0x2b, 0x81, 0x04, 0x00, 0x23]),
            ]
            .concat(),
        );
        assert_eq!(
            parse_spki_algorithm(&p521).as_deref(),
            Some("ECDSA (P-521)")
        );
        let ec_unk = der_tlv(
            0x30,
            &der_tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01]),
        );
        assert_eq!(parse_spki_algorithm(&ec_unk).as_deref(), Some("ECDSA"));
        let ed448 = der_tlv(0x30, &der_tlv(0x06, &[0x2b, 0x65, 0x71]));
        assert_eq!(parse_spki_algorithm(&ed448).as_deref(), Some("Ed448"));
        let other_alg = der_tlv(0x30, &der_tlv(0x06, &[0x55, 0x04, 0x03]));
        assert_eq!(parse_spki_algorithm(&other_alg).as_deref(), Some("2.5.4.3"));

        // SAN with IPv6 (16 bytes), unknown GeneralName tag (0x81), and truncated SAN seq
        let mut v6 = [0u8; 16];
        v6[15] = 1;
        let san_seq_v6 = der_tlv(
            0x30,
            &[der_tlv(0x87, &v6), der_tlv(0x81, b"a@b.c")].concat(),
        );
        let parsed_sans = parse_san_extension(&san_seq_v6);
        assert_eq!(parsed_sans, vec!["::1".to_string()]);
        assert!(parse_san_extension(&[]).is_empty());
        assert!(!hostname_matches_pattern(".example.com", "*.example.com"));

        // parse_name_fields malformed/unknown OID/empty value resilience
        let weird_name = [
            der_tlv(0x31, &der_tlv(0x30, &der_tlv(0x04, b"not-oid"))), // non-OID tag
            der_tlv(
                0x31,
                &der_tlv(
                    0x30,
                    &[
                        der_tlv(0x06, &[0x55, 0x04, 0x99]),
                        der_tlv(0x0c, b"ignored"),
                    ]
                    .concat(),
                ),
            ),
            der_tlv(
                0x31,
                &der_tlv(
                    0x30,
                    &[der_tlv(0x06, &[0x55, 0x04, 0x03]), der_tlv(0x0c, b"   ")].concat(),
                ),
            ),
        ]
        .concat();
        let nf = parse_name_fields(&weird_name);
        assert!(nf.cn.is_none());

        // v1 X.509 cert (no [0] version tag, non-SAN extension, bad TBS outer tag)
        assert!(parse_x509_der(&der_tlv(0x30, &der_tlv(0x04, b"not-tbs"))).is_err());
        let name_v1 = der_tlv(
            0x30,
            &der_tlv(
                0x31,
                &der_tlv(
                    0x30,
                    &[
                        der_tlv(0x06, &[0x55, 0x04, 0x03]),
                        der_tlv(0x0c, b"v1.test"),
                    ]
                    .concat(),
                ),
            ),
        );
        let sig_alg = der_tlv(0x30, &der_tlv(0x06, &[0x2b, 0x65, 0x70]));
        let val_v1 = der_tlv(
            0x30,
            &[
                der_tlv(0x17, b"250101000000Z"),
                der_tlv(0x17, b"260101000000Z"),
            ]
            .concat(),
        );
        let spki_v1 = der_tlv(
            0x30,
            &[sig_alg.clone(), der_tlv(0x03, &[0x00, 0x01])].concat(),
        );
        let non_san_ext = der_tlv(
            0x30,
            &[
                der_tlv(0x06, &[0x55, 0x1d, 0x13]),
                der_tlv(0x04, &[0x30, 0x00]),
            ]
            .concat(),
        );
        let tbs_v1 = der_tlv(
            0x30,
            &[
                der_tlv(0x02, &[0x07]),
                sig_alg.clone(),
                name_v1.clone(),
                val_v1,
                name_v1,
                spki_v1,
                der_tlv(0xa3, &der_tlv(0x30, &non_san_ext)),
            ]
            .concat(),
        );
        let v1_der = der_tlv(
            0x30,
            &[tbs_v1, sig_alg, der_tlv(0x03, &[0x00, 0x01])].concat(),
        );
        let v1_parsed = parse_x509_der(&v1_der)?;
        assert_eq!(v1_parsed.common_name.as_deref(), Some("v1.test"));
        assert!(v1_parsed.subject_alt_names.is_empty());

        // Certificate without SANs falls back to commonName in matches_host
        let no_san_cert = ParsedX509Certificate {
            common_name: Some("only-cn.example.com".to_string()),
            organization: None,
            organizational_unit: None,
            locality: None,
            state: None,
            country: None,
            issuer: None,
            serial_number: None,
            fingerprint: String::new(),
            fingerprint256: String::new(),
            subject_alt_names: Vec::new(),
            created_at: None,
            expires_at: None,
            is_self_signed: true,
            public_key_algorithm: None,
        };
        assert!(no_san_cert.matches_host("only-cn.example.com"));
        assert!(!no_san_cert.matches_host("other.example.com"));

        // map_rustls_error_code variants
        let self_signed_der = build_synthetic_x509_der("ss.example", "ss.example", [127, 0, 0, 1]);
        assert_eq!(
            map_rustls_error_code(
                &RustlsError::InvalidCertificate(rustls::CertificateError::Expired),
                &self_signed_der
            ),
            "CERT_HAS_EXPIRED"
        );
        assert_eq!(
            map_rustls_error_code(
                &RustlsError::InvalidCertificate(rustls::CertificateError::NotValidYet),
                &self_signed_der
            ),
            "CERT_NOT_YET_VALID"
        );
        assert_eq!(
            map_rustls_error_code(
                &RustlsError::InvalidCertificate(rustls::CertificateError::NotValidForName),
                &self_signed_der
            ),
            "ERR_TLS_CERT_ALTNAME_INVALID"
        );
        assert_eq!(
            map_rustls_error_code(
                &RustlsError::InvalidCertificate(rustls::CertificateError::UnknownIssuer),
                &self_signed_der
            ),
            "DEPTH_ZERO_SELF_SIGNED_CERT"
        );

        // check_ssl error branches: invalid server name, closed port, non-TLS plain TCP peer
        assert!(
            check_ssl("bad host name!", 443, Duration::from_millis(100), &[])
                .await
                .is_err()
        );
        assert!(check_ssl("127.0.0.1", 1, Duration::from_millis(200), &[])
            .await
            .is_err());
        let plain_tcp = TcpListener::bind("127.0.0.1:0").await?;
        let plain_port = plain_tcp.local_addr()?.port();
        tokio::spawn(async move {
            if let Ok((mut s, _)) = plain_tcp.accept().await {
                use tokio::io::AsyncWriteExt;
                let _ = s.write_all(b"NOT TLS\r\n").await;
            }
        });
        assert!(
            check_ssl("127.0.0.1", plain_port, Duration::from_secs(1), &[])
                .await
                .is_err()
        );
        Ok(())
    }
}
