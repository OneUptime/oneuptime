//! X.509/PEM certificate parsing, key compilation, hostname normalization,
//! and ACME v2 configuration / HTTP-01 challenge store used by the ACME client
//! and custom-domain certificate management (`#13756`, `#14410`).

#[cfg(feature = "testing")]
use aws_lc_rs::rand::SystemRandom;
#[cfg(feature = "testing")]
use aws_lc_rs::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{DateTime, TimeZone, Utc};
#[cfg(feature = "testing")]
use chrono::{Datelike, Timelike};
use parking_lot::RwLock;
use rustls::crypto::aws_lc_rs as rustls_aws_lc;
use rustls::sign::CertifiedKey;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, PrivateSec1KeyDer};
use std::collections::HashMap;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use thiserror::Error;
use url::Url;

/// Default ACME v2 directory URL (Let's Encrypt production).
pub const DEFAULT_ACME_DIRECTORY_URL: &str = "https://acme-v02.api.letsencrypt.org/directory";

/// Certificate and ACME errors.
#[derive(Debug, Error)]
pub enum TlsError {
    /// Certificate or key parsing error.
    #[error("certificate error: {0}")]
    Certificate(String),
    /// Invalid ACME configuration or protocol failure.
    #[error("ACME error: {0}")]
    Acme(String),
}

fn failed<E: fmt::Display, F>(what: &'static str, wrap: fn(String) -> F) -> impl FnOnce(E) -> F {
    move |error| wrap(format!("{what}: {error}"))
}

// ============================================================================
// Pure-Rust ASN.1 DER X.509 Parser & Hostname Coverage Matching
// ============================================================================

/// A PEM-encoded certificate chain and matching private key (test helper).
#[cfg(feature = "testing")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertificatePairPem {
    /// PEM certificate chain (leaf first).
    pub certificate_pem: String,
    /// PEM private key (unencrypted).
    pub private_key_pem: String,
}

/// Extracted X.509 leaf metadata used for certificate validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedX509Info {
    /// Certificate validity start (`notBefore`).
    pub not_before: DateTime<Utc>,
    /// Certificate validity end (`notAfter`).
    pub not_after: DateTime<Utc>,
    /// Issuer organization (`O`), if present.
    pub issuer_org: Option<String>,
    /// Issuer common name (`CN`), if present.
    pub issuer_cn: Option<String>,
    /// Subject common name (`CN`), if present.
    pub subject_cn: Option<String>,
    /// DNS names from Subject Alternative Name extension.
    pub san_dns_names: Vec<String>,
    /// IP addresses from Subject Alternative Name extension.
    pub san_ip_addrs: Vec<IpAddr>,
}

#[cfg(any(test, feature = "testing"))]
impl ParsedX509Info {
    /// Human-readable issuer label (`O`, else `CN`, else `"an unnamed issuer"`).
    pub fn issuer_display(&self) -> &str {
        self.issuer_org
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| self.issuer_cn.as_deref().filter(|s| !s.is_empty()))
            .unwrap_or("an unnamed issuer")
    }

    /// Names covered by this certificate (SANs if any, else CN).
    pub fn covered_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        for dns in &self.san_dns_names {
            names.push(dns.clone());
        }
        for ip in &self.san_ip_addrs {
            names.push(ip.to_string());
        }
        if names.is_empty() {
            if let Some(cn) = self.subject_cn.as_deref().filter(|s| !s.is_empty()) {
                names.push(cn.to_string());
            }
        }
        names
    }
}

/// `der` as PEM (RFC 7468), under `label`.
pub(crate) fn encode_pem(label: &str, der: &[u8]) -> String {
    let b64 = BASE64_STD.encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for chunk in b64.as_bytes().chunks(64) {
        out.push_str(&String::from_utf8_lossy(chunk));
        out.push('\n');
    }
    out.push_str(&format!("-----END {label}-----\n"));
    out
}

/// Parses PEM blocks `(label, decoded_der)` from `pem_text`.
pub fn parse_pem_blocks(pem_text: &str) -> Vec<(String, Result<Vec<u8>, TlsError>)> {
    let mut blocks = Vec::new();
    let mut rest = pem_text;
    while let Some(begin_pos) = rest.find("-----BEGIN ") {
        let after_begin = &rest[begin_pos + 11..];
        let Some(label_end) = after_begin.find("-----") else {
            break;
        };
        let label = after_begin[..label_end].trim().to_string();
        let body_start = &after_begin[label_end + 5..];
        let end_marker = format!("-----END {label}-----");
        let Some(end_pos) = body_start.find(&end_marker) else {
            break;
        };
        let body = &body_start[..end_pos];
        let b64: String = body.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        let decoded = BASE64_STD
            .decode(b64.as_bytes())
            .map_err(failed("invalid PEM base64", TlsError::Certificate));
        blocks.push((label, decoded));
        rest = &body_start[end_pos + end_marker.len()..];
    }
    blocks
}

/// The first DER element of `input`: its tag, its value, and the bytes after it.
pub(crate) fn read_der_tlv(input: &[u8]) -> Result<(u8, &[u8], &[u8]), TlsError> {
    let (&tag, after_tag) = input
        .split_first()
        .ok_or_else(|| TlsError::Certificate("unexpected EOF in DER".to_string()))?;
    let (&len_byte, after_len0) = after_tag
        .split_first()
        .ok_or_else(|| TlsError::Certificate("unexpected EOF reading DER length".to_string()))?;
    let (len, rest) = if len_byte & 0x80 == 0 {
        (usize::from(len_byte), after_len0)
    } else {
        let num_bytes = usize::from(len_byte & 0x7f);
        if num_bytes == 0 || num_bytes > 4 || after_len0.len() < num_bytes {
            return Err(TlsError::Certificate("invalid DER length".to_string()));
        }
        let mut len = 0usize;
        for &b in &after_len0[..num_bytes] {
            len = (len << 8) | usize::from(b);
        }
        (len, &after_len0[num_bytes..])
    };
    if rest.len() < len {
        return Err(TlsError::Certificate("truncated DER value".to_string()));
    }
    Ok((tag, &rest[..len], &rest[len..]))
}

/// Reads an X.509 validity time as RFC 5280 (4.1.2.5) has them written: a UTCTime
/// (`YYMMDDHHMMSSZ`, YY from 50 meaning 1950 to 49 meaning 2049) or a GeneralizedTime
/// (`YYYYMMDDHHMMSSZ`), in digits alone, in UTC.
fn parse_asn1_time(tag: u8, bytes: &[u8]) -> Result<DateTime<Utc>, TlsError> {
    let year_digits = match tag {
        0x17 => 2,
        0x18 => 4,
        _ => 0,
    };
    let digits = match bytes.split_last() {
        Some((b'Z', digits))
            if year_digits > 0
                && digits.len() == year_digits + 10
                && digits.iter().all(u8::is_ascii_digit) =>
        {
            digits
        }
        _ => {
            return Err(TlsError::Certificate(format!(
                "invalid ASN.1 time tag 0x{tag:02x} value '{}'",
                String::from_utf8_lossy(bytes)
            )));
        }
    };
    let (year, rest) = digits.split_at(year_digits);
    let number = |pair: &[u8]| {
        pair.iter()
            .fold(0u32, |value, digit| value * 10 + u32::from(digit - b'0'))
    };
    let year = match (year_digits, number(year)) {
        (2, yy) if yy >= 50 => 1900 + yy,
        (2, yy) => 2000 + yy,
        (_, yyyy) => yyyy,
    };
    Utc.with_ymd_and_hms(
        year as i32,
        number(&rest[0..2]),
        number(&rest[2..4]),
        number(&rest[4..6]),
        number(&rest[6..8]),
        number(&rest[8..10]),
    )
    .single()
    .ok_or_else(|| TlsError::Certificate("invalid calendar date in certificate".to_string()))
}

const OID_COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];
const OID_ORGANIZATION: &[u8] = &[0x55, 0x04, 0x0a];
const OID_SUBJECT_ALT_NAME: &[u8] = &[0x55, 0x1d, 0x11];

fn parse_rdn_name(mut name_body: &[u8]) -> (Option<String>, Option<String>) {
    let mut org = None;
    let mut cn = None;
    while !name_body.is_empty() {
        let Ok((tag, mut set_body, rest)) = read_der_tlv(name_body) else {
            break;
        };
        name_body = rest;
        if tag != 0x31 {
            continue;
        }
        while !set_body.is_empty() {
            let Ok((seq_tag, seq_body, set_rest)) = read_der_tlv(set_body) else {
                break;
            };
            set_body = set_rest;
            if seq_tag != 0x30 {
                continue;
            }
            if let Ok((0x06, oid, after_oid)) = read_der_tlv(seq_body) {
                if let Ok((_, val_bytes, _)) = read_der_tlv(after_oid) {
                    if let Ok(text) = std::str::from_utf8(val_bytes) {
                        if oid == OID_ORGANIZATION && org.is_none() {
                            org = Some(text.to_string());
                        } else if oid == OID_COMMON_NAME && cn.is_none() {
                            cn = Some(text.to_string());
                        }
                    }
                }
            }
        }
    }
    (org, cn)
}

fn parse_san_extension(extn_value: &[u8], dns: &mut Vec<String>, ips: &mut Vec<IpAddr>) {
    let Ok((0x30, mut body, _)) = read_der_tlv(extn_value) else {
        return;
    };
    while !body.is_empty() {
        let Ok((tag, val, rest)) = read_der_tlv(body) else {
            break;
        };
        body = rest;
        match tag {
            // [2] IMPLICIT IA5String (dNSName)
            0x82 => {
                if let Ok(name) = std::str::from_utf8(val) {
                    dns.push(name.to_string());
                }
            }
            // [7] IMPLICIT OCTET STRING (iPAddress)
            0x87 => {
                if val.len() == 4 {
                    let octets: [u8; 4] = [val[0], val[1], val[2], val[3]];
                    ips.push(IpAddr::V4(Ipv4Addr::from(octets)));
                } else if val.len() == 16 {
                    let mut octets = [0u8; 16];
                    octets.copy_from_slice(val);
                    ips.push(IpAddr::V6(Ipv6Addr::from(octets)));
                }
            }
            _ => {}
        }
    }
}

/// Parses an X.509 DER certificate into `ParsedX509Info`.
pub fn parse_x509_der(der: &[u8]) -> Result<ParsedX509Info, TlsError> {
    let (cert_tag, cert_body, trailing) = read_der_tlv(der)?;
    if cert_tag != 0x30 || !trailing.is_empty() {
        return Err(TlsError::Certificate(
            "X.509 certificate must be a single DER SEQUENCE".to_string(),
        ));
    }
    let (tbs_tag, mut tbs, after_tbs) = read_der_tlv(cert_body)?;
    if tbs_tag != 0x30 || after_tbs.is_empty() {
        return Err(TlsError::Certificate("invalid TBSCertificate".to_string()));
    }
    // Optional [0] EXPLICIT version
    if tbs.first() == Some(&0xa0) {
        let (_, _, next) = read_der_tlv(tbs)?;
        tbs = next;
    }
    // serialNumber
    let (serial_tag, _, tbs) = read_der_tlv(tbs)?;
    if serial_tag != 0x02 {
        return Err(TlsError::Certificate("missing serialNumber".to_string()));
    }
    // signature algorithm
    let (sig_tag, _, tbs) = read_der_tlv(tbs)?;
    if sig_tag != 0x30 {
        return Err(TlsError::Certificate(
            "missing signature algorithm".to_string(),
        ));
    }
    // issuer
    let (issuer_tag, issuer_body, tbs) = read_der_tlv(tbs)?;
    if issuer_tag != 0x30 {
        return Err(TlsError::Certificate("missing issuer".to_string()));
    }
    let (issuer_org, issuer_cn) = parse_rdn_name(issuer_body);

    // validity
    let (val_tag, val_body, tbs) = read_der_tlv(tbs)?;
    if val_tag != 0x30 {
        return Err(TlsError::Certificate("missing validity".to_string()));
    }
    let (nb_tag, nb_bytes, after_nb) = read_der_tlv(val_body)?;
    let (na_tag, na_bytes, _) = read_der_tlv(after_nb)?;
    let not_before = parse_asn1_time(nb_tag, nb_bytes)?;
    let not_after = parse_asn1_time(na_tag, na_bytes)?;

    // subject
    let (subj_tag, subj_body, tbs) = read_der_tlv(tbs)?;
    if subj_tag != 0x30 {
        return Err(TlsError::Certificate("missing subject".to_string()));
    }
    let (_, subject_cn) = parse_rdn_name(subj_body);

    // subjectPublicKeyInfo
    let (spki_tag, _, mut tbs) = read_der_tlv(tbs)?;
    if spki_tag != 0x30 {
        return Err(TlsError::Certificate(
            "missing subjectPublicKeyInfo".to_string(),
        ));
    }

    let mut san_dns_names = Vec::new();
    let mut san_ip_addrs = Vec::new();

    // Optional issuerUniqueID [1], subjectUniqueID [2], extensions [3]
    while !tbs.is_empty() {
        let (tag, body, rest) = read_der_tlv(tbs)?;
        tbs = rest;
        if tag == 0xa3 {
            let (ext_seq_tag, mut ext_list, _) = read_der_tlv(body)?;
            if ext_seq_tag != 0x30 {
                break;
            }
            while !ext_list.is_empty() {
                let (e_tag, e_body, e_rest) = read_der_tlv(ext_list)?;
                ext_list = e_rest;
                if e_tag != 0x30 {
                    continue;
                }
                let (oid_tag, oid, after_oid) = read_der_tlv(e_body)?;
                if oid_tag != 0x06 || oid != OID_SUBJECT_ALT_NAME {
                    continue;
                }
                let (next_tag, next_val, after_next) = read_der_tlv(after_oid)?;
                let octet_val = if next_tag == 0x01 {
                    let (o_tag, o_val, _) = read_der_tlv(after_next)?;
                    if o_tag != 0x04 {
                        continue;
                    }
                    o_val
                } else if next_tag == 0x04 {
                    next_val
                } else {
                    continue;
                };
                parse_san_extension(octet_val, &mut san_dns_names, &mut san_ip_addrs);
            }
        }
    }

    Ok(ParsedX509Info {
        not_before,
        not_after,
        issuer_org,
        issuer_cn,
        subject_cn,
        san_dns_names,
        san_ip_addrs,
    })
}

/// Checks whether a parsed certificate covers `hostname` (supports single-label wildcards
/// like `*.example.com` and exact IPv4/IPv6 SAN matching).
pub fn certificate_covers_host(info: &ParsedX509Info, hostname: &str) -> bool {
    let bare = hostname
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if bare.is_empty() {
        return false;
    }
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return info.san_ip_addrs.contains(&ip);
    }
    if !info.san_dns_names.is_empty() {
        return info
            .san_dns_names
            .iter()
            .any(|pattern| dns_pattern_matches(pattern, &bare));
    }
    info.subject_cn
        .as_deref()
        .is_some_and(|cn| dns_pattern_matches(cn, &bare))
}

fn dns_pattern_matches(pattern: &str, host: &str) -> bool {
    let p = pattern.trim().to_ascii_lowercase();
    if p == host {
        return true;
    }
    if let Some(suffix) = p.strip_prefix("*.") {
        if !suffix.contains('.') || suffix.contains('*') {
            return false;
        }
        if let Some(prefix) = host.strip_suffix(suffix) {
            if let Some(label) = prefix.strip_suffix('.') {
                return !label.is_empty() && !label.contains('.');
            }
        }
    }
    false
}

/// Normalizes a `HOST` or `Host` header value: lower-case, port stripped, bracketed IPv6 preserved.
pub fn normalize_hostname(host: &str) -> String {
    let trimmed = host.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with('[') {
        return match trimmed.find(']') {
            Some(end) => trimmed[..=end].to_string(),
            None => trimmed,
        };
    }
    if trimmed.matches(':').count() > 1 {
        return trimmed;
    }
    match trimmed.rfind(':') {
        Some(colon) => trimmed[..colon].to_string(),
        None => trimmed,
    }
}

fn has_private_key_begin_line(text: &str) -> bool {
    text.match_indices("-----BEGIN ").any(|(at, begin)| {
        let after = &text[at + begin.len()..];
        let name = after
            .find(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == ' '))
            .unwrap_or(after.len());
        after[..name].ends_with("PRIVATE KEY") && after[name..].starts_with("-----")
    })
}

fn parse_private_key_pem(key_pem: &str) -> Result<PrivateKeyDer<'static>, &'static str> {
    if key_pem.contains("-----BEGIN ENCRYPTED PRIVATE KEY-----")
        || key_pem.contains("Proc-Type: 4,ENCRYPTED")
    {
        return Err("own-certificate-key-passphrase");
    }
    if !has_private_key_begin_line(key_pem) {
        return Err("own-certificate-no-key");
    }
    let blocks = parse_pem_blocks(key_pem);
    for (label, decoded) in blocks {
        if !label.ends_with("PRIVATE KEY") {
            continue;
        }
        let Ok(der) = decoded else {
            return Err("own-certificate-key-unreadable");
        };
        return match label.as_str() {
            "PRIVATE KEY" => Ok(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(der))),
            "EC PRIVATE KEY" => Ok(PrivateKeyDer::Sec1(PrivateSec1KeyDer::from(der))),
            "RSA PRIVATE KEY" => Ok(PrivateKeyDer::Pkcs1(der.into())),
            _ => Err("own-certificate-key-unreadable"),
        };
    }
    Err("own-certificate-key-unreadable")
}

/// Compiles a PEM certificate chain and private key into a verified `Arc<CertifiedKey>`.
pub fn compile_certified_key(cert_pem: &str, key_pem: &str) -> Result<Arc<CertifiedKey>, TlsError> {
    let mut certs = Vec::new();
    for (label, decoded) in parse_pem_blocks(cert_pem) {
        if label == "CERTIFICATE" {
            let der = decoded?;
            certs.push(CertificateDer::from(der));
        }
    }
    if certs.is_empty() {
        return Err(TlsError::Certificate(
            "no PEM certificate blocks found".to_string(),
        ));
    }
    let key_der = parse_private_key_pem(key_pem)
        .map_err(failed("private key invalid", TlsError::Certificate))?;
    let signing_key = rustls_aws_lc::sign::any_supported_type(&key_der)
        .map_err(failed("unsupported private key", TlsError::Certificate))?;
    let certified = CertifiedKey::new(certs, signing_key);
    certified.keys_match().map_err(|_| {
        TlsError::Certificate("private key does not match leaf certificate".to_string())
    })?;
    Ok(Arc::new(certified))
}

// ============================================================================
// Self-Signed Certificate Test Helper (`testing` feature)
// ============================================================================

#[cfg(feature = "testing")]
fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(content.len() + 5);
    out.push(tag);
    let len = content.len();
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xff {
        out.push(0x81);
        out.push(len as u8);
    } else if len <= 0xffff {
        out.push(0x82);
        out.push((len >> 8) as u8);
        out.push((len & 0xff) as u8);
    } else {
        out.push(0x83);
        out.push((len >> 16) as u8);
        out.push(((len >> 8) & 0xff) as u8);
        out.push((len & 0xff) as u8);
    }
    out.extend_from_slice(content);
    out
}

#[cfg(feature = "testing")]
fn der_sequence(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut body = Vec::new();
    for p in parts {
        body.extend_from_slice(p);
    }
    der_tlv(0x30, &body)
}

#[cfg(feature = "testing")]
fn der_bit_string(bytes: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(bytes.len() + 1);
    body.push(0x00);
    body.extend_from_slice(bytes);
    der_tlv(0x03, &body)
}

#[cfg(feature = "testing")]
fn der_time(dt: DateTime<Utc>) -> Vec<u8> {
    if (1950..=2049).contains(&dt.year()) {
        let s = format!(
            "{:02}{:02}{:02}{:02}{:02}{:02}Z",
            dt.year() % 100,
            dt.month(),
            dt.day(),
            dt.hour(),
            dt.minute(),
            dt.second()
        );
        der_tlv(0x17, s.as_bytes())
    } else {
        let s = format!(
            "{:04}{:02}{:02}{:02}{:02}{:02}Z",
            dt.year(),
            dt.month(),
            dt.day(),
            dt.hour(),
            dt.minute(),
            dt.second()
        );
        der_tlv(0x18, s.as_bytes())
    }
}

#[cfg(feature = "testing")]
fn der_rdn(oid: &[u8], value: &str) -> Vec<u8> {
    let attr = der_sequence(&[der_tlv(0x06, oid), der_tlv(0x0c, value.as_bytes())]);
    der_tlv(0x31, &attr)
}

/// Generates a self-signed ECDSA P-256 X.509v3 certificate with explicit SANs and validity window.
#[cfg(feature = "testing")]
pub fn generate_self_signed_with_window(
    common_name: &str,
    san_entries: &[&str],
    not_before: DateTime<Utc>,
    not_after: DateTime<Utc>,
) -> Result<CertificatePairPem, TlsError> {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).map_err(
        failed("ECDSA P-256 key generation failed", TlsError::Certificate),
    )?;
    let private_key_pem = encode_pem("PRIVATE KEY", pkcs8.as_ref());
    self_sign_with_window(
        &private_key_pem,
        common_name,
        san_entries,
        not_before,
        not_after,
    )
}

/// As [`generate_self_signed_with_window`], for a key there is already: a renewed certificate.
#[cfg(feature = "testing")]
pub fn self_sign_with_window(
    private_key_pem: &str,
    common_name: &str,
    san_entries: &[&str],
    not_before: DateTime<Utc>,
    not_after: DateTime<Utc>,
) -> Result<CertificatePairPem, TlsError> {
    let rng = SystemRandom::new();
    let (_, pkcs8) = parse_pem_blocks(private_key_pem)
        .into_iter()
        .next()
        .ok_or_else(|| TlsError::Certificate("no private key".to_string()))?;
    let key_pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &pkcs8?)
        .map_err(failed("ECDSA P-256 key load failed", TlsError::Certificate))?;

    let mut serial = [0u8; 16];
    aws_lc_rs::rand::SecureRandom::fill(&rng, &mut serial)
        .map_err(failed("CSPRNG failure", TlsError::Certificate))?;
    serial[0] = (serial[0] & 0x7f).max(1);

    // ecdsa-with-SHA256: 1.2.840.10045.4.3.2
    let ecdsa_sha256_alg = der_sequence(&[der_tlv(
        0x06,
        &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02],
    )]);

    // id-ecPublicKey (1.2.840.10045.2.1) + prime256v1 (1.2.840.10045.3.1.7)
    let spki_alg = der_sequence(&[
        der_tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01]),
        der_tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07]),
    ]);
    let spki = der_sequence(&[spki_alg, der_bit_string(key_pair.public_key().as_ref())]);

    let clean_cn = common_name
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']');
    let dn = der_sequence(&[
        der_rdn(OID_ORGANIZATION, "OneUptime"),
        der_rdn(
            OID_COMMON_NAME,
            if clean_cn.is_empty() {
                "localhost"
            } else {
                clean_cn
            },
        ),
    ]);

    let validity = der_sequence(&[der_time(not_before), der_time(not_after)]);

    let mut san_items = Vec::new();
    for entry in san_entries {
        let clean = entry.trim().trim_start_matches('[').trim_end_matches(']');
        if clean.is_empty() {
            continue;
        }
        match clean.parse::<IpAddr>() {
            Ok(IpAddr::V4(v4)) => san_items.push(der_tlv(0x87, &v4.octets())),
            Ok(IpAddr::V6(v6)) => san_items.push(der_tlv(0x87, &v6.octets())),
            Err(_) => san_items.push(der_tlv(0x82, clean.as_bytes())),
        }
    }
    let mut extensions = Vec::new();
    if !san_items.is_empty() {
        let san_seq = der_sequence(&san_items);
        let san_ext = der_sequence(&[der_tlv(0x06, OID_SUBJECT_ALT_NAME), der_tlv(0x04, &san_seq)]);
        extensions.push(san_ext);
    }
    // ExtendedKeyUsage: id-kp-serverAuth (1.3.6.1.5.5.7.3.1)
    let eku_seq = der_sequence(&[der_tlv(
        0x06,
        &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01],
    )]);
    let eku_ext = der_sequence(&[der_tlv(0x06, &[0x55, 0x1d, 0x25]), der_tlv(0x04, &eku_seq)]);
    extensions.push(eku_ext);

    let ext_block = der_tlv(0xa3, &der_sequence(&extensions));
    let version_v3 = der_tlv(0xa0, &der_tlv(0x02, &[0x02]));

    let tbs = der_sequence(&[
        version_v3,
        der_tlv(0x02, &serial),
        ecdsa_sha256_alg.clone(),
        dn.clone(),
        validity,
        dn,
        spki,
        ext_block,
    ]);

    let sig = key_pair.sign(&rng, &tbs).map_err(failed(
        "self-signed certificate signing failed",
        TlsError::Certificate,
    ))?;

    let cert_der = der_sequence(&[tbs, ecdsa_sha256_alg, der_bit_string(sig.as_ref())]);

    Ok(CertificatePairPem {
        certificate_pem: encode_pem("CERTIFICATE", &cert_der),
        private_key_pem: private_key_pem.to_string(),
    })
}

// ============================================================================
// ACME v2 (RFC 8555) Configuration & HTTP-01 Challenge Store
// ============================================================================

/// ACME v2 client configuration.
#[derive(Clone, PartialEq, Eq)]
pub struct AcmeConfig {
    /// HTTPS-only ACME directory URL.
    pub directory_url: String,
    /// Optional contact email (`mailto:...`).
    pub contact_email: Option<String>,
    /// Optional External Account Binding Key ID (`ACME_EAB_KID`).
    pub eab_kid: Option<String>,
    /// Optional External Account Binding base64url HMAC key (`ACME_EAB_HMAC_KEY`).
    pub eab_hmac_key: Option<String>,
}

/// The binding's HMAC key is a secret: it is said to be set, never printed.
impl fmt::Debug for AcmeConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AcmeConfig")
            .field("directory_url", &self.directory_url)
            .field("contact_email", &self.contact_email)
            .field("eab_kid", &self.eab_kid)
            .field("has_eab_hmac_key", &self.eab_hmac_key.is_some())
            .finish()
    }
}

impl Default for AcmeConfig {
    fn default() -> Self {
        Self {
            directory_url: DEFAULT_ACME_DIRECTORY_URL.to_string(),
            contact_email: None,
            eab_kid: None,
            eab_hmac_key: None,
        }
    }
}

impl AcmeConfig {
    /// The directory's URL, or what to change (Node's `AcmeServer.read`): one that is no URL or
    /// not https://, or only one half of the external account binding set. An order would only
    /// fail, later and in other words.
    pub fn validate(&self) -> Result<Url, TlsError> {
        let configured = self.directory_url.trim();
        let parsed = Url::parse(configured)
            .ok()
            .filter(|url| url.host_str().is_some())
            .ok_or_else(|| {
                TlsError::Acme(format!(
                    "ACME_DIRECTORY_URL is \"{configured}\", which is not a URL. Set it to the directory URL of your ACME server, such as https://ca.example.internal/acme/acme/directory, or leave it empty to order from Let's Encrypt."
                ))
            })?;
        if parsed.scheme() != "https" {
            return Err(TlsError::Acme(format!(
                "ACME_DIRECTORY_URL is \"{configured}\": an ACME server is asked over HTTPS alone. Set it to its https:// directory URL."
            )));
        }
        let is_set = |value: &Option<String>| {
            value
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty())
        };
        match (is_set(&self.eab_kid), is_set(&self.eab_hmac_key)) {
            (true, false) => Err(TlsError::Acme(
                "ACME_EAB_KID is set, and ACME_EAB_HMAC_KEY is empty: set the external account binding's HMAC key too, as your ACME server gives it, or clear ACME_EAB_KID.".to_string(),
            )),
            (false, true) => Err(TlsError::Acme(
                "ACME_EAB_HMAC_KEY is set, and ACME_EAB_KID is empty: set the external account binding's key ID too, as your ACME server gives it, or clear ACME_EAB_HMAC_KEY.".to_string(),
            )),
            _ => Ok(parsed),
        }
    }

    /// Returns `true` iff the Let's Encrypt 300/3h order budget applies (`*.api.letsencrypt.org`).
    pub fn uses_lets_encrypt_budget(&self) -> bool {
        Url::parse(self.directory_url.trim())
            .ok()
            .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
            .is_some_and(|h| h.ends_with(".api.letsencrypt.org"))
    }
}

/// Thread-safe store backing `GET /.well-known/acme-challenge/:token`.
#[derive(Debug, Default, Clone)]
pub struct AcmeChallengeStore {
    tokens: Arc<RwLock<HashMap<String, String>>>,
}

impl AcmeChallengeStore {
    /// Creates an empty HTTP-01 challenge store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a challenge `token` -> `key_authorization` pair.
    pub fn set(&self, token: impl Into<String>, key_authorization: impl Into<String>) {
        self.tokens
            .write()
            .insert(token.into(), key_authorization.into());
    }

    /// Looks up the `key_authorization` for `token`.
    pub fn get(&self, token: &str) -> Option<String> {
        self.tokens.read().get(token).cloned()
    }

    /// Removes `token` after verification completes.
    pub fn remove(&self, token: &str) {
        self.tokens.write().remove(token);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_hostname_lowercases_and_strips_ports() {
        assert_eq!(normalize_hostname("Example.COM:8443"), "example.com");
        assert_eq!(normalize_hostname("[::1]:443"), "[::1]");
        assert_eq!(normalize_hostname("2001:db8::1"), "2001:db8::1");
        assert_eq!(normalize_hostname("  "), "");
    }

    #[test]
    fn acme_config_validates_https_and_eab_pairs_and_hides_hmac_secret() {
        let mut cfg = AcmeConfig {
            eab_kid: Some("kid-1".to_string()),
            eab_hmac_key: Some("top-secret-hmac".to_string()),
            ..AcmeConfig::default()
        };
        assert!(cfg.validate().is_ok());
        assert!(cfg.uses_lets_encrypt_budget());
        assert!(!format!("{cfg:?}").contains("top-secret-hmac"));

        cfg.directory_url = "http://acme.example.com/dir".to_string();
        assert!(matches!(cfg.validate(), Err(TlsError::Acme(_))));

        cfg.directory_url = "https://ca.internal/dir".to_string();
        assert!(!cfg.uses_lets_encrypt_budget());
        cfg.eab_hmac_key = None;
        assert!(matches!(cfg.validate(), Err(TlsError::Acme(_))));
    }

    #[test]
    fn acme_challenge_store_round_trips_tokens() {
        let store = AcmeChallengeStore::new();
        assert_eq!(store.get("tok-1"), None);
        store.set("tok-1", "tok-1.thumbprint");
        assert_eq!(store.get("tok-1").as_deref(), Some("tok-1.thumbprint"));
        store.remove("tok-1");
        assert_eq!(store.get("tok-1"), None);
    }

    #[cfg(feature = "testing")]
    #[test]
    fn self_signed_cert_parses_covers_wildcard_and_compiles() -> Result<(), TlsError> {
        let now = Utc::now();
        let pair = generate_self_signed_with_window(
            "status.example.com",
            &["*.example.com", "127.0.0.1"],
            now - chrono::Duration::hours(1),
            now + chrono::Duration::days(30),
        )?;
        let blocks = parse_pem_blocks(&pair.certificate_pem);
        assert_eq!(blocks.len(), 1);
        let der = blocks[0]
            .1
            .as_ref()
            .map_err(|e| TlsError::Certificate(e.to_string()))?;
        let info = parse_x509_der(der)?;
        assert_eq!(info.issuer_display(), "OneUptime");
        assert!(certificate_covers_host(&info, "status.example.com"));
        assert!(!certificate_covers_host(&info, "a.b.example.com"));
        assert!(certificate_covers_host(&info, "127.0.0.1"));
        let compiled = compile_certified_key(&pair.certificate_pem, &pair.private_key_pem)?;
        assert_eq!(compiled.cert.len(), 1);

        // Unreadable/missing/unterminated private key blocks & malformed DER name/SAN paths.
        assert!(parse_private_key_pem("no pem blocks here").is_err());
        assert!(parse_private_key_pem(
            "-----BEGIN CERTIFICATE-----\nAA==\n-----END CERTIFICATE-----\n"
        )
        .is_err());
        assert!(parse_private_key_pem("-----BEGIN PRIVATE KEY-----\nno-end-line").is_err());
        assert!(parse_private_key_pem(
            "-----BEGIN UNKNOWN PRIVATE KEY-----\nAA==\n-----END UNKNOWN PRIVATE KEY-----\n"
        )
        .is_err());
        let (org, cn) = parse_rdn_name(&[0x31, 0x05, 0x30, 0x09, 0x00, 0x00, 0x00]);
        assert!(org.is_none() && cn.is_none());
        let mut bad_dns = Vec::new();
        let mut bad_ips = Vec::new();
        parse_san_extension(&[0x01, 0x00], &mut bad_dns, &mut bad_ips);
        parse_san_extension(&[0x30, 0x03, 0x82, 0x05, 0x61], &mut bad_dns, &mut bad_ips);
        assert!(bad_dns.is_empty() && bad_ips.is_empty());

        // `der_tlv` covers 1-byte (`0x81`) and 3-byte (`0x83`) long length encodings.
        let med = der_tlv(0x04, &[1u8; 200]);
        assert_eq!(med[1], 0x81);
        assert_eq!(med[2], 200);
        let big = der_tlv(0x04, &vec![2u8; 70_000]);
        assert_eq!(big[1], 0x83);

        // Empty common name defaults to "localhost" and blank SAN entries are skipped.
        let fallback_pair = generate_self_signed_with_window(
            "   ",
            &["  ", "::1"],
            now - chrono::Duration::hours(1),
            now + chrono::Duration::days(1),
        )?;
        let fb_blocks = parse_pem_blocks(&fallback_pair.certificate_pem);
        let fb_der = fb_blocks[0]
            .1
            .as_ref()
            .map_err(|e| TlsError::Certificate(e.to_string()))?;
        let fb_info = parse_x509_der(fb_der)?;
        assert!(certificate_covers_host(&fb_info, "::1"));
        Ok(())
    }
}
