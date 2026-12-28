//! YOUR OWN CERTIFICATE FOR HOST (#12971), as `packages/Nginx/HostCertificate.js`
//! reads, checks and copies it.
//!
//! A certificate you already have for the name people open OneUptime at, and
//! its private key: `SSL_CERTIFICATE_FILE` and `SSL_CERTIFICATE_KEY_FILE`. The
//! ingress serves HOST over HTTPS with them.
//!
//! WHERE THE FILES ARE
//!
//!   - Docker Compose mounts the certs folder beside config.env, read-only,
//!     at [`CERTS_FOLDER`]. A path that does not start with "/" is read from
//!     the folder config.env is in ([`CONFIG_FOLDER`]), as Docker Compose
//!     reads it.
//!   - The Helm chart mounts `ssl.certificate.existingSecret` at
//!     [`HELM_SECRET_FOLDER`], and names its `tls.crt` and `tls.key` by paths
//!     that start with "/".
//!
//! WHAT IS CHECKED ([`findings_of_pair`])
//!
//!   - both are set, are files, can be read, and are no larger than 1 MB;
//!   - the first holds certificates in PEM form, HOST's first;
//!   - it is valid now, and one of its names covers HOST's name: a wildcard
//!     as browsers read it, an IP address only by an IP address name;
//!   - the second holds a private key in PEM form without a passphrase, which
//!     nginx cannot type, and it is the key of the first certificate. The key
//!     of a later one means the chain is in the wrong order.
//!
//! Each finding that stops the pair from being served says so with
//! [`Level::Stop`]; one that expires within [`EXPIRY_WARN_DAYS`] is a
//! [`Level::Warn`]; a pair that passes, [`Level::Ok`].
//!
//! WHAT THE INGRESS DOES WITH IT ([`install`])
//!
//! A pair that passes is copied into `ServerCerts` as `<HOST's name>.crt` and
//! `.key`, whenever their bytes changed. One that does not pass is not
//! copied, so nginx keeps serving what it has. `oneuptime-ingress
//! host-certificate --install` copies it once before nginx starts; the
//! certificate copies every minute after that. `--check` prints a line for
//! each finding, `LEVEL|ID|MESSAGE|FIX`, which diagnose.sh reports. It never
//! logs what either file holds.
//!
//! One departure: a private key that the ingress's TLS library cannot sign
//! with (DSA, or RSA shorter than 2048 bits) is "cannot be read as a private
//! key", where Node reads it.

use std::fs;
use std::io::{self, Write};
use std::net::IpAddr;
use std::path::Path;
use std::sync::Arc;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use ou_admin::text::js_trim;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::sign::{CertifiedKey, SigningKey};
use x509_parser::extensions::GeneralName;
use x509_parser::prelude::{FromDer, X509Certificate};

use crate::files::{error_code, write_if_changed, NoOwner};
use crate::Env;

/// The setting naming the certificate file.
pub const CERTIFICATE_SETTING: &str = "SSL_CERTIFICATE_FILE";
/// The setting naming the key file.
pub const KEY_SETTING: &str = "SSL_CERTIFICATE_KEY_FILE";
/// The folder a path the settings name without a leading "/" is read from.
pub const CONFIG_FOLDER: &str = "/etc/oneuptime";
/// The certs folder Docker Compose mounts in [`CONFIG_FOLDER`].
pub const CERTS_FOLDER: &str = "/etc/oneuptime/certs";
/// Where the Helm chart mounts `ssl.certificate.existingSecret`.
pub const HELM_SECRET_FOLDER: &str = "/etc/oneuptime/host-certificate";
/// The folder of HOST's certificate under nginx's, as
/// `default.conf.template` names it.
pub const SERVER_CERTS_FOLDER: &str = "ServerCerts";
/// A certificate, its chain and its key are a few kilobytes.
pub const MAXIMUM_FILE_BYTES: u64 = 1024 * 1024;
/// A certificate that expires within this many days is a warning, as Admin
/// Health warns of the certificate people get.
pub const EXPIRY_WARN_DAYS: i64 = 14;

const MILLISECONDS_IN_A_DAY: i64 = 24 * 60 * 60 * 1000;
const BEGIN_CERTIFICATE: &str = "-----BEGIN CERTIFICATE-----";
const END_CERTIFICATE: &str = "-----END CERTIFICATE-----";

/// A key in PEM that only a passphrase opens, as `UploadedCertificate` reads it.
const ENCRYPTED_KEY_MARKERS: [&str; 2] = [
    "-----BEGIN ENCRYPTED PRIVATE KEY-----",
    "Proc-Type: 4,ENCRYPTED",
];

/// How much a finding stands in the way of serving the pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// The pair cannot be served.
    Stop,
    /// It can, but something needs doing soon.
    Warn,
    /// It can.
    Ok,
}

impl Level {
    /// The level as `--check` prints it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::Warn => "warn",
            Self::Ok => "ok",
        }
    }
}

/// One thing the check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// What it is, in kebab-case.
    pub id: &'static str,
    /// How much it stands in the way.
    pub level: Level,
    /// What was found, in Node's words.
    pub message: String,
}

fn finding(id: &'static str, level: Level, message: String) -> Finding {
    Finding { id, level, message }
}

/// The two settings as written, trimmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// `SSL_CERTIFICATE_FILE`.
    pub certificate_file: String,
    /// `SSL_CERTIFICATE_KEY_FILE`.
    pub key_file: String,
}

/// The two settings as written, trimmed, or `None` when neither is set.
pub fn settings_of(env: &Env) -> Option<Settings> {
    let setting = |key: &str| js_trim(env.get(key).map_or("", String::as_str)).to_string();
    let certificate_file = setting(CERTIFICATE_SETTING);
    let key_file = setting(KEY_SETTING);
    if certificate_file.is_empty() && key_file.is_empty() {
        return None;
    }
    Some(Settings {
        certificate_file,
        key_file,
    })
}

/// HOST without its port, in lower case: the name run.sh's `PRIMARY_DOMAIN`
/// gives HOST's certificate files. An IPv6 address in brackets keeps them,
/// one without has no port, and a name or an IPv4 address loses what
/// follows its ":".
pub fn hostname_of(host: &str) -> String {
    let value = js_trim(host).to_lowercase();
    if value.starts_with('[') {
        return match value.find(']') {
            Some(end) => value[..=end].to_string(),
            None => value,
        };
    }
    if value.split(':').count() > 2 {
        return value;
    }
    match value.rfind(':') {
        Some(colon) => value[..colon].to_string(),
        None => value,
    }
}

/// `path.posix.normalize`.
fn normalize(path: &str) -> String {
    let absolute = path.starts_with('/');
    let trailing = path.ends_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|last| *last != "..") => {
                parts.pop();
            }
            ".." if absolute => {}
            _ => parts.push(part),
        }
    }
    let joined = parts.join("/");
    match (absolute, joined.is_empty(), trailing) {
        (true, true, _) => "/".to_string(),
        (false, true, true) => "./".to_string(),
        (false, true, false) => ".".to_string(),
        (true, false, true) => format!("/{joined}/"),
        (true, false, false) => format!("/{joined}"),
        (false, false, true) => format!("{joined}/"),
        (false, false, false) => joined,
    }
}

/// Where the ingress reads a path a setting names: as it is when it starts
/// with "/", and from [`CONFIG_FOLDER`] otherwise.
pub fn path_in_ingress(value: &str) -> String {
    if value.starts_with('/') {
        normalize(value)
    } else {
        normalize(&format!("{CONFIG_FOLDER}/{value}"))
    }
}

/// Whether `file` is inside `folder`, and not the folder itself (both
/// absolute).
pub fn is_inside(folder: &str, file: &str) -> bool {
    let parts = |path: &str| -> Vec<String> {
        normalize(path)
            .split('/')
            .filter(|part| !part.is_empty())
            .map(str::to_string)
            .collect()
    };
    let folder = parts(folder);
    let file = parts(file);
    file.len() > folder.len() && file.starts_with(&folder)
}

/// A date as `toISOString().slice(0, 10)` writes it.
fn day_of(date: DateTime<Utc>) -> String {
    date.format("%Y-%m-%d").to_string()
}

fn plural(count: i64, singular: &str, several: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { several })
}

/// A PEM certificate block located in a file, along with whether its
/// `-----BEGIN CERTIFICATE-----` and `-----END CERTIFICATE-----` lines begin
/// at column 0 as OpenSSL's `PEM_read_bio_X509_AUX` requires.
struct CertificateBlock<'a> {
    body: &'a str,
    begin_at_line_start: bool,
    end_at_line_start: bool,
}

/// Whether `offset` is at the start of a line (index 0, after a leading UTF-8
/// BOM at index 0, or immediately after `\n`).
fn is_line_start(text: &str, offset: usize) -> bool {
    if offset == 0 {
        return true;
    }
    let before = &text[..offset];
    before.ends_with('\n') || before == "\u{feff}"
}

/// The bodies of the certificate blocks a PEM text holds, as the regular
/// expression `/-----BEGIN CERTIFICATE-----[A-Za-z0-9+/=\s]+?-----END
/// CERTIFICATE-----/g` finds them, keeping whether the BEGIN/END lines start
/// at column 0 so OpenSSL-unreadable indentation is reported as
/// `own-certificate-unreadable` rather than silently accepted.
fn certificate_blocks(text: &str) -> Vec<CertificateBlock<'_>> {
    let mut blocks = Vec::new();
    let mut at = 0;
    while let Some(found) = text[at..].find(BEGIN_CERTIFICATE) {
        let begin = at + found;
        let body_start = begin + BEGIN_CERTIFICATE.len();
        let body = text[body_start..]
            .find(END_CERTIFICATE)
            .map(|length| &text[body_start..body_start + length])
            .filter(|body| {
                !body.is_empty()
                    && body.chars().all(|c| {
                        c.is_ascii_alphanumeric()
                            || "+/=".contains(c)
                            || ou_config::js::is_whitespace(c)
                    })
            });
        match body {
            Some(body) => {
                let end_offset = body_start + body.len();
                blocks.push(CertificateBlock {
                    body,
                    begin_at_line_start: is_line_start(text, begin),
                    end_at_line_start: is_line_start(text, end_offset),
                });
                at = end_offset + END_CERTIFICATE.len();
            }
            None => at = begin + 1,
        }
    }
    blocks
}

/// A certificate as the checks read it.
#[derive(Debug, Clone)]
struct Certificate {
    der: Vec<u8>,
    valid_from: DateTime<Utc>,
    valid_to: DateTime<Utc>,
    dns_names: Vec<String>,
    ip_names: Vec<Vec<u8>>,
    /// Its names as `subjectAltName` lists them, DNS and IP addresses.
    shown_names: Vec<String>,
    common_names: Vec<String>,
    issuer_organization: Option<String>,
    issuer_common_name: Option<String>,
}

/// An IP address name as Node writes it in `subjectAltName`.
fn shown_address(bytes: &[u8]) -> String {
    match bytes.len() {
        4 => bytes
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join("."),
        16 => bytes
            .chunks(2)
            .map(|pair| format!("{:X}", u16::from_be_bytes([pair[0], pair[1]])))
            .collect::<Vec<_>>()
            .join(":"),
        length => format!("<invalid length={length}>"),
    }
}

fn time_of(seconds: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(seconds, 0).unwrap_or(DateTime::<Utc>::MIN_UTC)
}

/// One certificate block, read as OpenSSL (`PEM_read_bio_X509_AUX` / Node's
/// `new crypto.X509Certificate(block)`) reads it, or `None` when nginx cannot
/// load it (indented BEGIN/END lines or blank lines inside the base64 body).
fn read_certificate(block: &CertificateBlock<'_>) -> Option<Certificate> {
    if !block.begin_at_line_start || !block.end_at_line_start {
        return None;
    }
    // The remainder of the BEGIN line must hold only horizontal whitespace / CR
    // before the first newline.
    let (begin_tail, inner) = block.body.split_once('\n')?;
    if !begin_tail.trim().is_empty() {
        return None;
    }
    // The inner base64 payload ends at the final `\n` before `-----END CERTIFICATE-----`
    // (since `end_at_line_start` is true, `inner` ends with `\n`). OpenSSL rejects any
    // blank or whitespace-only line inside the base64 body.
    let inner_body = inner.strip_suffix('\n')?;
    if inner_body.is_empty() {
        return None;
    }
    for line in inner_body.split('\n') {
        if line.trim().is_empty() {
            return None;
        }
    }
    let base64: String = inner_body
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let der = STANDARD.decode(base64).ok()?;
    let (_, parsed) = X509Certificate::from_der(&der).ok()?;
    let mut dns_names = Vec::new();
    let mut ip_names = Vec::new();
    let mut shown_names = Vec::new();
    if let Ok(Some(names)) = parsed.subject_alternative_name() {
        for name in &names.value.general_names {
            match name {
                GeneralName::DNSName(dns) => {
                    dns_names.push((*dns).to_string());
                    shown_names.push((*dns).to_string());
                }
                GeneralName::IPAddress(bytes) => {
                    ip_names.push(bytes.to_vec());
                    shown_names.push(shown_address(bytes));
                }
                _ => {}
            }
        }
    }
    let texts = |values: Vec<Option<&str>>| -> Vec<String> {
        values.into_iter().flatten().map(str::to_string).collect()
    };
    let common_names = texts(
        parsed
            .subject()
            .iter_common_name()
            .map(|value| value.as_str().ok())
            .collect(),
    );
    let first = |values: Vec<String>| values.into_iter().next();
    let issuer_organization = first(texts(
        parsed
            .issuer()
            .iter_organization()
            .map(|value| value.as_str().ok())
            .collect(),
    ));
    let issuer_common_name = first(texts(
        parsed
            .issuer()
            .iter_common_name()
            .map(|value| value.as_str().ok())
            .collect(),
    ));
    let valid_from = time_of(parsed.validity().not_before.timestamp());
    let valid_to = time_of(parsed.validity().not_after.timestamp());
    Some(Certificate {
        der,
        valid_from,
        valid_to,
        dns_names,
        ip_names,
        shown_names,
        common_names,
        issuer_organization,
        issuer_common_name,
    })
}

impl Certificate {
    /// The names it covers: its subject alternative names, else its common
    /// name.
    fn names(&self) -> Vec<String> {
        if !self.shown_names.is_empty() {
            return self.shown_names.clone();
        }
        self.common_names
            .first()
            .map(|name| js_trim(name).to_string())
            .filter(|name| !name.is_empty())
            .into_iter()
            .collect()
    }

    /// Who issued it: its issuer's organization, else its common name.
    fn issuer(&self) -> String {
        [&self.issuer_organization, &self.issuer_common_name]
            .into_iter()
            .flatten()
            .map(|name| js_trim(name).to_string())
            .find(|name| !name.is_empty())
            .unwrap_or_else(|| "an unnamed issuer".to_string())
    }

    /// Whether it covers HOST's name, as a browser checks it (Node's
    /// `checkHost` and `checkIP`, OpenSSL's `X509_check_host` and
    /// `X509_check_ip_asc`): a name against its DNS names, wildcards
    /// included, or against its common name when it has none, and an IP
    /// address against its IP address names alone.
    fn covers(&self, hostname: &str) -> bool {
        let bare = hostname
            .strip_prefix('[')
            .and_then(|inner| inner.strip_suffix(']'))
            .unwrap_or(hostname);
        if let Ok(address) = bare.parse::<IpAddr>() {
            let bytes = match address {
                IpAddr::V4(v4) => v4.octets().to_vec(),
                IpAddr::V6(v6) => v6.octets().to_vec(),
            };
            return self.ip_names.contains(&bytes);
        }
        let patterns = if self.dns_names.is_empty() {
            &self.common_names
        } else {
            &self.dns_names
        };
        patterns
            .iter()
            .any(|pattern| matches_host(pattern.as_bytes(), bare.as_bytes()))
    }
}

/// OpenSSL's `equal_nocase`.
fn equal_nocase(pattern: &[u8], subject: &[u8]) -> bool {
    pattern.len() == subject.len()
        && pattern
            .iter()
            .zip(subject)
            .all(|(l, r)| *l != 0 && l.eq_ignore_ascii_case(r))
}

/// OpenSSL's `valid_star`: where the one wildcard a pattern may hold is,
/// when it may be used.
fn valid_star(pattern: &[u8]) -> Option<usize> {
    let mut star = None;
    let mut label_start = true;
    let mut hyphen = false;
    let mut idna = false;
    let mut dots = 0;
    for (i, byte) in pattern.iter().enumerate() {
        match byte {
            b'*' => {
                let at_end = i == pattern.len() - 1 || pattern[i + 1] == b'.';
                if star.is_some() || idna || dots > 0 || (!label_start && !at_end) {
                    return None;
                }
                star = Some(i);
                label_start = false;
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => {
                if label_start
                    && pattern[i..].len() >= 4
                    && pattern[i..i + 4].eq_ignore_ascii_case(b"xn--")
                {
                    idna = true;
                }
                hyphen = false;
                label_start = false;
            }
            b'.' => {
                if hyphen || label_start {
                    return None;
                }
                label_start = true;
                idna = false;
                dots += 1;
            }
            b'-' => {
                if label_start {
                    return None;
                }
                hyphen = true;
            }
            _ => return None,
        }
    }
    if label_start || hyphen || dots < 2 {
        return None;
    }
    star
}

/// OpenSSL's `equal_wildcard` with Node's `checkHost` defaults: a wildcard
/// matches part or all of the first label, never a dot.
fn matches_host(pattern: &[u8], subject: &[u8]) -> bool {
    let star = if subject.len() > 1 && subject[0] == b'.' {
        None
    } else {
        valid_star(pattern)
    };
    let Some(star) = star else {
        return equal_nocase(pattern, subject);
    };
    let (prefix, suffix) = (&pattern[..star], &pattern[star + 1..]);
    if subject.len() < prefix.len() + suffix.len()
        || !equal_nocase(prefix, &subject[..prefix.len()])
        || !equal_nocase(&subject[subject.len() - suffix.len()..], suffix)
    {
        return false;
    }
    let matched = &subject[prefix.len()..subject.len() - suffix.len()];
    // OpenSSL also refuses a whole first label that the wildcard matches
    // empty. Here that cannot happen: the subject would then be the suffix,
    // which starts with "." and has two dots, and such a subject is compared
    // without the wildcard above.
    let whole_label = prefix.is_empty() && suffix.first() == Some(&b'.');
    if !whole_label && subject.len() >= 4 && subject[..4].eq_ignore_ascii_case(b"xn--") {
        return false;
    }
    if matched == b"*" {
        return true;
    }
    matched
        .iter()
        .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
}

/// Why a key could not be read.
enum KeyProblem {
    Passphrase,
    NoKey,
    Unreadable,
}

/// The key a PEM text holds, as `crypto.createPrivateKey` reads it.
fn read_key(text: &str) -> Result<Arc<dyn SigningKey>, KeyProblem> {
    if ENCRYPTED_KEY_MARKERS
        .iter()
        .any(|marker| text.contains(marker))
    {
        return Err(KeyProblem::Passphrase);
    }
    if !has_private_key_marker(text) {
        return Err(KeyProblem::NoKey);
    }
    let der = PrivateKeyDer::from_pem_slice(text.as_bytes()).map_err(|_| KeyProblem::Unreadable)?;
    rustls::crypto::aws_lc_rs::sign::any_supported_type(&der).map_err(|_| KeyProblem::Unreadable)
}

/// Whether `/-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----/` finds a key's start.
fn has_private_key_marker(text: &str) -> bool {
    let mut at = 0;
    while let Some(found) = text[at..].find("-----BEGIN ") {
        let start = at + found + "-----BEGIN ".len();
        let label: String = text[start..]
            .chars()
            .take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == ' ')
            .collect();
        // The pattern's `[A-Z0-9 ]*` could stop at an earlier "PRIVATE KEY"
        // in the label only if "-----" came right after it, and "-" ends the
        // label: the label's end is the only place the match can end.
        let rest = &text[start + label.len()..];
        if label.ends_with("PRIVATE KEY") && rest.starts_with("-----") {
            return true;
        }
        at = start;
    }
    false
}

/// Whether `key` is the key of `certificate` (`checkPrivateKey`).
fn is_pair(certificate: &Certificate, key: &Arc<dyn SigningKey>) -> bool {
    CertifiedKey::new(
        vec![CertificateDer::from(certificate.der.clone())],
        Arc::clone(key),
    )
    .keys_match()
    .is_ok()
}

/// The files the findings name, as their reader knows them.
#[derive(Debug, Clone, Copy)]
pub struct Files<'a> {
    /// The certificate's file.
    pub certificate: &'a str,
    /// The key's file.
    pub key: &'a str,
}

/// What the certificate and key texts hold, for HOST's name (`findingsOfPair`).
pub fn findings_of_pair(
    certificate_pem: &str,
    key_pem: &str,
    hostname: &str,
    now: DateTime<Utc>,
    files: Files<'_>,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    let blocks = certificate_blocks(certificate_pem);
    let certificates: Vec<Option<Certificate>> = blocks.iter().map(read_certificate).collect();
    let unreadable = certificates.iter().filter(|read| read.is_none()).count();
    let certificates: Vec<Certificate> = certificates.into_iter().flatten().collect();
    let certificate = certificates.first().filter(|_| unreadable == 0);

    if blocks.is_empty() {
        findings.push(finding(
            "own-certificate-no-certificate",
            Level::Stop,
            format!(
                "{} ({CERTIFICATE_SETTING}) holds no certificate in PEM form (-----BEGIN CERTIFICATE-----).",
                files.certificate
            ),
        ));
    } else if unreadable > 0 {
        findings.push(finding(
            "own-certificate-unreadable",
            Level::Stop,
            format!(
                "{} ({CERTIFICATE_SETTING}) holds {} marked as a certificate that cannot be read as one.",
                files.certificate,
                plural(i64::try_from(unreadable).unwrap_or(i64::MAX), "block", "blocks")
            ),
        ));
    }

    if let Some(certificate) = certificate {
        if certificate.valid_to <= now {
            findings.push(finding(
                "own-certificate-expired",
                Level::Stop,
                format!(
                    "The certificate in {} expired on {}, so browsers refuse it.",
                    files.certificate,
                    day_of(certificate.valid_to)
                ),
            ));
        } else if certificate.valid_from > now {
            findings.push(finding(
                "own-certificate-not-yet-valid",
                Level::Stop,
                format!(
                    "The certificate in {} is valid only from {}, so browsers refuse it until then.",
                    files.certificate,
                    day_of(certificate.valid_from)
                ),
            ));
        }
        if !hostname.is_empty() && !certificate.covers(hostname) {
            let names = certificate.names();
            findings.push(finding(
                "own-certificate-wrong-name",
                Level::Stop,
                format!(
                    "The certificate in {} is for {}, which does not cover {hostname}, HOST's name, so browsers refuse it.",
                    files.certificate,
                    if names.is_empty() { "no name".to_string() } else { names.join(", ") }
                ),
            ));
        }
    }

    let key = match read_key(key_pem) {
        Ok(key) => Some(key),
        Err(problem) => {
            findings.push(match problem {
                KeyProblem::Passphrase => finding(
                    "own-certificate-key-passphrase",
                    Level::Stop,
                    format!(
                        "The private key in {} ({KEY_SETTING}) needs a passphrase, which nginx cannot type.",
                        files.key
                    ),
                ),
                KeyProblem::NoKey => finding(
                    "own-certificate-no-key",
                    Level::Stop,
                    format!(
                        "{} ({KEY_SETTING}) holds no private key in PEM form (-----BEGIN PRIVATE KEY-----).",
                        files.key
                    ),
                ),
                KeyProblem::Unreadable => finding(
                    "own-certificate-key-unreadable",
                    Level::Stop,
                    format!("{} ({KEY_SETTING}) cannot be read as a private key.", files.key),
                ),
            });
            None
        }
    };

    if let (Some(certificate), Some(key)) = (certificate, &key) {
        if !is_pair(certificate, key) {
            findings.push(if certificates[1..].iter().any(|later| is_pair(later, key)) {
                finding(
                    "own-certificate-not-first",
                    Level::Stop,
                    format!(
                        "The private key in {} belongs to a certificate after the first one in {}, and nginx serves the first: HOST's certificate has to come first, then its chain.",
                        files.key, files.certificate
                    ),
                )
            } else {
                finding(
                    "own-certificate-key-mismatch",
                    Level::Stop,
                    format!(
                        "The private key in {} is not the key of the certificate in {}, so nginx cannot serve them.",
                        files.key, files.certificate
                    ),
                )
            });
        }
    }

    if let Some(certificate) =
        certificate.filter(|_| !findings.iter().any(|f| f.level == Level::Stop))
    {
        let expires_at = certificate.valid_to;
        let days = (expires_at - now)
            .num_milliseconds()
            .div_euclid(MILLISECONDS_IN_A_DAY);
        if days <= EXPIRY_WARN_DAYS {
            findings.push(finding(
                "own-certificate-expiring",
                Level::Warn,
                format!(
                    "The certificate in {} expires on {}, in {}.",
                    files.certificate,
                    day_of(expires_at),
                    plural(days.max(0), "day", "days")
                ),
            ));
        }
        let names = certificate.names();
        findings.push(finding(
            "own-certificate-valid",
            Level::Ok,
            format!(
                "HOST ({hostname}) is served with the certificate in {}, issued by {} for {}; it expires on {}.",
                files.certificate,
                certificate.issuer(),
                if names.is_empty() { "no name".to_string() } else { names.join(", ") },
                day_of(expires_at)
            ),
        ));
    }

    findings
}

/// A file a setting names, read, or the finding that says why it could not
/// be (`readSettingFile`).
fn read_setting_file(setting: &str, file: &str) -> Result<String, Finding> {
    let named = format!("{setting} names {file}");
    let unreadable = |error: &io::Error| {
        finding(
            "own-certificate-file-unreadable",
            Level::Stop,
            format!("{named}, which cannot be read ({}).", error_code(error)),
        )
    };
    let stats = fs::metadata(file).map_err(|error| match error_code(&error).as_str() {
        "ENOENT" | "ENOTDIR" => finding(
            "own-certificate-file-missing",
            Level::Stop,
            format!("{named}, which does not exist."),
        ),
        _ => unreadable(&error),
    })?;
    if !stats.is_file() {
        return Err(finding(
            "own-certificate-not-a-file",
            Level::Stop,
            format!("{named}, which is not a file."),
        ));
    }
    if stats.len() > MAXIMUM_FILE_BYTES {
        return Err(finding(
            "own-certificate-file-too-large",
            Level::Stop,
            format!("{named}, which is larger than 1 MB: no certificate or key is."),
        ));
    }
    fs::read(file)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .map_err(|error| unreadable(&error))
}

/// The pair the settings name, read and checked as the ingress finds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostCertificateRead {
    /// HOST's name, which names the files nginx serves.
    pub hostname: String,
    /// Where the ingress reads the certificate.
    pub certificate_file: String,
    /// Where the ingress reads the key.
    pub key_file: String,
    /// What was found.
    pub findings: Vec<Finding>,
    /// The certificate, when nothing stops the pair from being served.
    pub certificate_pem: Option<String>,
    /// The key, when nothing stops the pair from being served.
    pub key_pem: Option<String>,
    /// When the certificate expires, when it is served.
    pub expires_at: Option<DateTime<Utc>>,
}

/// HOST's name can name the files: a domain name, or an IP address, an IPv6
/// one with or without its brackets; never a path.
fn can_name_files(hostname: &str) -> bool {
    let domain = |text: &str| {
        !text.is_empty()
            && text.split('.').all(|label| {
                !label.is_empty()
                    && label.bytes().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-'
                    })
            })
    };
    let address = |text: &str| {
        !text.is_empty()
            && text
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b) || b == b':' || b == b'.')
    };
    domain(hostname)
        || address(hostname)
        || hostname
            .strip_prefix('[')
            .and_then(|inner| inner.strip_suffix(']'))
            .is_some_and(address)
}

/// The pair the settings name, read and checked as the ingress finds it, or
/// `None` when neither setting is set (`readInIngress`).
pub fn read_in_ingress(env: &Env, now: DateTime<Utc>) -> Option<HostCertificateRead> {
    let settings = settings_of(env)?;
    let hostname = hostname_of(env.get("HOST").map_or("", String::as_str));
    let mut read = HostCertificateRead {
        hostname: hostname.clone(),
        certificate_file: if settings.certificate_file.is_empty() {
            String::new()
        } else {
            path_in_ingress(&settings.certificate_file)
        },
        key_file: if settings.key_file.is_empty() {
            String::new()
        } else {
            path_in_ingress(&settings.key_file)
        },
        findings: Vec::new(),
        certificate_pem: None,
        key_pem: None,
        expires_at: None,
    };

    if settings.certificate_file.is_empty() || settings.key_file.is_empty() {
        let (set, unset) = if settings.certificate_file.is_empty() {
            (KEY_SETTING, CERTIFICATE_SETTING)
        } else {
            (CERTIFICATE_SETTING, KEY_SETTING)
        };
        read.findings.push(finding(
            "own-certificate-incomplete",
            Level::Stop,
            format!("{set} is set and {unset} is not: the ingress needs both the certificate and its private key."),
        ));
        return Some(read);
    }

    if hostname.is_empty() || !can_name_files(&hostname) {
        read.findings.push(finding(
            "own-certificate-no-host",
            Level::Stop,
            if hostname.is_empty() {
                "HOST is empty, so there is no name to serve your own certificate for.".to_string()
            } else {
                format!("HOST's name, {hostname}, cannot name the files nginx serves your own certificate from.")
            },
        ));
        return Some(read);
    }

    let entries = [
        (
            CERTIFICATE_SETTING,
            &settings.certificate_file,
            &read.certificate_file,
        ),
        (KEY_SETTING, &settings.key_file, &read.key_file),
    ];
    let mut texts = Vec::new();
    let mut findings = Vec::new();
    for (setting, value, file) in entries {
        if !value.starts_with('/') && !is_inside(CERTS_FOLDER, file) {
            findings.push(finding(
                "own-certificate-outside-certs-folder",
                Level::Stop,
                format!("{setting}={value} names a file outside the certs folder beside config.env, the only folder Docker Compose mounts in the ingress."),
            ));
            continue;
        }
        match read_setting_file(setting, file) {
            Ok(text) => texts.push(text),
            Err(found) => findings.push(found),
        }
    }
    read.findings = findings;
    let [certificate_pem, key_pem] = texts.as_slice() else {
        return Some(read);
    };

    read.findings = findings_of_pair(
        certificate_pem,
        key_pem,
        &hostname,
        now,
        Files {
            certificate: &read.certificate_file,
            key: &read.key_file,
        },
    );
    if !read.findings.iter().any(|entry| entry.level == Level::Stop) {
        read.expires_at = certificate_blocks(certificate_pem)
            .first()
            .and_then(|body| read_certificate(body))
            .map(|certificate| certificate.valid_to);
        read.certificate_pem = Some(certificate_pem.clone());
        read.key_pem = Some(key_pem.clone());
    }
    Some(read)
}

/// Where a finding is fixed, said for the settings as they are given
/// (`whereOf`): the Secret the chart mounts, or the files the settings name.
pub fn where_of(env: &Env) -> String {
    let in_secret = settings_of(env).is_some_and(|settings| {
        settings
            .certificate_file
            .starts_with(&format!("{HELM_SECRET_FOLDER}/"))
    });
    if in_secret {
        "the Secret ssl.certificate.existingSecret names (kubectl create secret tls <name> --cert=cert.pem --key=key.pem --dry-run=client -o yaml | kubectl apply -f -)".to_string()
    } else {
        format!("the files {CERTIFICATE_SETTING} and {KEY_SETTING} name")
    }
}

/// What to do about a finding, for the reader of `files` (`fixOf`).
pub fn fix_of(id: &str, files: &str) -> String {
    match id {
        "own-certificate-incomplete" => format!("Set both {CERTIFICATE_SETTING} and {KEY_SETTING}, or neither."),
        "own-certificate-no-host" => "Set HOST to the name people open OneUptime at, which the certificate covers.".to_string(),
        "own-certificate-outside-certs-folder" => "Copy the file into the certs folder beside config.env, and name it as ./certs/<file name>.".to_string(),
        "own-certificate-file-missing"
        | "own-certificate-not-a-file"
        | "own-certificate-file-unreadable"
        | "own-certificate-file-too-large" => format!("Put HOST's certificate, followed by its chain, and its private key in {files}, each in PEM form."),
        "own-certificate-no-certificate" | "own-certificate-unreadable" => format!("Put HOST's certificate in PEM form, followed by its chain, in {files}. One in DER form converts with openssl x509 -inform der -in cert.der -out cert.pem; a .pfx file with openssl pkcs12 -in cert.pfx -nokeys -out cert.pem."),
        "own-certificate-no-key" | "own-certificate-key-unreadable" => format!("Put the certificate's private key in PEM form in {files}. A .pfx file gives it with openssl pkcs12 -in cert.pfx -nocerts -nodes -out key.pem."),
        "own-certificate-key-passphrase" => format!("Write the key without its passphrase, with openssl pkey -in key.pem -out key-without-passphrase.pem, and put that in {files}."),
        "own-certificate-key-mismatch" => format!("Put the key the certificate was issued with in {files}: for a pair, openssl x509 -noout -pubkey -in cert.pem and openssl pkey -pubout -in key.pem print the same public key."),
        "own-certificate-not-first" => format!("Put HOST's certificate first in {files}, then the certificates of the authorities that issued it."),
        "own-certificate-wrong-name" => format!("Put a certificate whose names cover HOST in {files}, or set HOST to one of its names. A wildcard covers one level: *.example.com covers oneuptime.example.com."),
        "own-certificate-expired" | "own-certificate-not-yet-valid" | "own-certificate-expiring" => format!("Put the renewed certificate and its key in {files}: the ingress serves them within a minute or two, with no restart."),
        _ => String::new(),
    }
}

/// What `--install` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    /// Whether the pair is set and passed, and was copied.
    pub installed: bool,
    /// Whether a file's bytes changed.
    pub changed: bool,
    /// The pair as it was read, `None` when it is not set.
    pub read: Option<HostCertificateRead>,
}

/// `--install`: the pair copied into `ServerCerts` under nginx's
/// certificates' folder when it passes (`install`).
pub fn install(
    env: &Env,
    certificates_directory: &Path,
    now: DateTime<Utc>,
) -> io::Result<Installed> {
    let read = read_in_ingress(env, now);
    let Some((hostname, certificate_pem, key_pem)) = read.as_ref().and_then(|read| {
        Some((
            read.hostname.clone(),
            read.certificate_pem.clone()?,
            read.key_pem.clone()?,
        ))
    }) else {
        return Ok(Installed {
            installed: false,
            changed: false,
            read,
        });
    };
    let folder = certificates_directory.join(SERVER_CERTS_FOLDER);
    fs::create_dir_all(&folder)?;
    let wrote_certificate = write_if_changed(
        &folder.join(format!("{hostname}.crt")),
        &certificate_pem,
        false,
        &NoOwner,
    )?;
    let wrote_key = write_if_changed(
        &folder.join(format!("{hostname}.key")),
        &key_pem,
        true,
        &NoOwner,
    )?;
    Ok(Installed {
        installed: true,
        changed: wrote_certificate || wrote_key,
        read,
    })
}

/// One line of `--check`: `LEVEL|ID|MESSAGE|FIX`, with no "|" inside (`checkLine`).
pub fn check_line(entry: &Finding, files: &str) -> String {
    let clean = |text: &str| -> String {
        let mut cleaned = String::new();
        let mut in_gap = false;
        for c in text.chars() {
            if c == '|' || ou_config::js::is_whitespace(c) {
                in_gap = true;
                continue;
            }
            if in_gap && !cleaned.is_empty() {
                cleaned.push(' ');
            }
            in_gap = false;
            cleaned.push(c);
        }
        cleaned
    };
    let fix = if entry.level == Level::Ok {
        String::new()
    } else {
        fix_of(entry.id, files)
    };
    [
        entry.level.as_str().to_string(),
        entry.id.to_string(),
        clean(&entry.message),
        clean(&fix),
    ]
    .join("|")
}

/// `oneuptime-ingress host-certificate --check | --install [folder]`, as
/// `node HostCertificate.js` runs: its exit status.
pub fn run(
    args: &[String],
    env: &Env,
    now: DateTime<Utc>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let said = |sink: &mut dyn Write, line: String| {
        // As process.stdout.write, a line that cannot be written is lost.
        let _ = sink.write_all(line.as_bytes());
    };
    if args.iter().any(|arg| arg == "--check") {
        let Some(read) = read_in_ingress(env, now) else {
            said(out, format!("none|own-certificate-not-set|{CERTIFICATE_SETTING} and {KEY_SETTING} are not set: HOST is served with no certificate of your own.|\n"));
            return 0;
        };
        let files = where_of(env);
        for entry in &read.findings {
            said(out, format!("{}\n", check_line(entry, &files)));
        }
        return 0;
    }
    if let Some(at) = args.iter().position(|arg| arg == "--install") {
        let directory = args
            .get(at + 1)
            .filter(|folder| !folder.is_empty())
            .map_or("/etc/nginx/certs", String::as_str);
        let installed = match install(env, Path::new(directory), now) {
            Ok(installed) => installed,
            Err(error) => {
                said(err, format!("[ingress] Could not copy your own certificate for HOST to disk: {error}.\n"));
                return 0;
            }
        };
        let Some(read) = installed.read else {
            return 0;
        };
        if installed.installed {
            for entry in &read.findings {
                said(out, format!("[ingress] {}\n", entry.message));
            }
            return 0;
        }
        let files = where_of(env);
        for entry in &read.findings {
            said(
                err,
                format!(
                    "[ingress] Not serving your own certificate for HOST: {} {}\n",
                    entry.message,
                    fix_of(entry.id, &files)
                ),
            );
        }
        return 0;
    }
    said(
        err,
        "Usage: oneuptime-ingress host-certificate --check | --install [certificates folder]\n"
            .to_string(),
    );
    2
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn paths_normalize_as_node_normalizes_them() {
        assert_eq!(normalize(""), ".");
        assert_eq!(normalize("a/./b/../c/"), "a/c/");
        assert_eq!(normalize("../a"), "../a");
        assert_eq!(normalize("a/.."), ".");
        assert_eq!(normalize("a/../"), "./");
        assert_eq!(normalize("/../a//b"), "/a/b");
        assert_eq!(normalize("/"), "/");
        assert_eq!(normalize("/a/b/"), "/a/b/");
        assert_eq!(normalize("a/b"), "a/b");
        assert_eq!(normalize("../../a/.."), "../..");
    }

    #[test]
    fn a_wildcard_matches_as_openssl_matches_it() {
        let matches = |pattern: &str, host: &str| matches_host(pattern.as_bytes(), host.as_bytes());
        assert!(matches("*.acme.com", "oneuptime.acme.com"));
        assert!(matches("*.ACME.com", "OneUptime.acme.com"));
        assert!(!matches("*.acme.com", "acme.com"));
        assert!(!matches("*.acme.com", "a.oneuptime.acme.com"));
        assert!(!matches("*.com", "acme.com"));
        assert!(matches("one*.acme.com", "oneuptime.acme.com"));
        assert!(matches("*time.acme.com", "oneuptime.acme.com"));
        assert!(!matches("o*e.acme.com", "one.acme.com"));
        assert!(!matches("*.*.acme.com", "a.b.acme.com"));
        assert!(!matches("a.*.acme.com", "a.b.acme.com"));
        assert!(!matches("xn--*.acme.com", "xn--a.acme.com"));
        assert!(!matches("one*.acme.com", "xn--one.acme.com"));
        assert!(!matches("x*.acme.com", "xn--bcher-kva.acme.com"));
        assert!(matches("x*.acme.com", "x.acme.com"));
        assert!(matches("*.acme.com", "xn--a.acme.com"));
        assert!(matches("*.acme.com", "*.acme.com"));
        assert!(!matches("*.acme.com", ".x.acme.com"));
        assert!(!matches("*.acme.com", "a_b.acme.com"));
        assert!(!matches("*.acme.com-", "a.acme.com-"));
        assert!(!matches("*.-acme.com", "a.-acme.com"));
        assert!(!matches("*.acme..com", "a.acme..com"));
        assert!(!matches("*.acme.com.", "a.acme.com."));
        assert!(!matches("*.ac_me.com", "a.ac_me.com"));
        assert!(!matches("acme.com", "acme.co"));
        assert!(!matches("acme\0com", "acme\0com"));
        assert!(matches("one-uptime.acme.com", "ONE-UPTIME.acme.com"));
        assert!(!matches("*", "a"));
        assert!(!matches("*one.acme.com", "one.acme.co"));
        assert!(!matches("*.acme.com", "a.acme.co"));
        assert!(matches("*.acme.com", "a-b.acme.com"));
    }

    #[test]
    fn a_key_marker_is_found_as_node_finds_it() {
        assert!(has_private_key_marker("-----BEGIN PRIVATE KEY-----"));
        assert!(has_private_key_marker("x -----BEGIN RSA PRIVATE KEY-----"));
        assert!(has_private_key_marker("-----BEGIN EC PRIVATE KEY-----"));
        assert!(!has_private_key_marker("-----BEGIN PUBLIC KEY-----"));
        assert!(!has_private_key_marker("-----BEGIN private key-----"));
        assert!(!has_private_key_marker("-----BEGIN PRIVATE KEY"));
        assert!(has_private_key_marker(
            "-----BEGIN PRIVATE KEY PRIVATE KEY-----"
        ));
        assert!(!has_private_key_marker("-----BEGIN X-----"));
    }

    #[test]
    fn addresses_are_written_as_node_writes_them() {
        assert_eq!(
            shown_address(&Ipv4Addr::new(203, 0, 113, 10).octets()),
            "203.0.113.10"
        );
        assert_eq!(
            shown_address(&Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1).octets()),
            "2001:DB8:0:0:0:0:0:1"
        );
        assert_eq!(shown_address(&[1, 2, 3]), "<invalid length=3>");
    }

    /// Regression for #21814: PEM blocks that nginx/OpenSSL cannot load (indented BEGIN/END
    /// lines or blank lines inside the base64 body) must be refused as `own-certificate-unreadable`
    /// while valid OpenSSL variants (long single line, trailing spaces, 1-space inner indent,
    /// CRLF, UTF-8 BOM, surrounding text) remain accepted.
    #[test]
    fn host_certificate_pem_check_matches_openssl_and_nginx() {
        let mut params = rcgen::CertificateParams::new(vec!["app.example.test".to_string()])
            .unwrap_or_else(|_| rcgen::CertificateParams::default());
        params.not_before = rcgen::date_time_ymd(2025, 1, 1);
        params.not_after = rcgen::date_time_ymd(2030, 1, 1);
        let Ok(key_pair) = rcgen::KeyPair::generate() else {
            return;
        };
        let Ok(cert) = params.self_signed(&key_pair) else {
            return;
        };
        let pem = cert.pem();
        let key_pem = key_pair.serialize_pem();
        let lines: Vec<&str> = pem.trim().lines().collect();
        let now = DateTime::parse_from_rfc3339("2026-06-01T00:00:00Z")
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        let files = Files {
            certificate: "certs/host.crt",
            key: "certs/host.key",
        };
        let finding_ids = |cert_text: &str| -> Vec<&'static str> {
            findings_of_pair(cert_text, &key_pem, "app.example.test", now, files)
                .into_iter()
                .map(|f| f.id)
                .collect()
        };

        // Valid OpenSSL/nginx formats pass as own-certificate-valid.
        let one_sp_inner = std::iter::once(lines[0].to_string())
            .chain(lines[1..lines.len() - 1].iter().map(|l| format!(" {l}")))
            .chain(std::iter::once(lines[lines.len() - 1].to_string()))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let long_line = format!(
            "{}\n{}\n{}\n",
            lines[0],
            lines[1..lines.len() - 1].concat(),
            lines[lines.len() - 1]
        );
        let trailing_sp = lines
            .iter()
            .map(|l| format!("{l}   "))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let crlf = lines.join("\r\n") + "\r\n";
        let bom = format!("\u{feff}{pem}");
        let text_around = format!("Subject: app.example.test\n{pem}trailing comment\n");
        for (name, valid) in [
            ("plain", pem.as_str()),
            ("1sp_inner", one_sp_inner.as_str()),
            ("long_line", long_line.as_str()),
            ("trailing_sp", trailing_sp.as_str()),
            ("crlf", crlf.as_str()),
            ("bom", bom.as_str()),
            ("text_around", text_around.as_str()),
        ] {
            assert_eq!(
                finding_ids(valid),
                vec!["own-certificate-valid"],
                "expected {name} to pass"
            );
        }

        // OpenSSL/nginx-unreadable formats fail as own-certificate-unreadable.
        let indented_all = lines
            .iter()
            .map(|l| format!("    {l}"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let indented_begin = format!(" {pem}");
        let indented_end = lines[..lines.len() - 1]
            .iter()
            .map(|l| (*l).to_string())
            .chain(std::iter::once(format!(" {}", lines[lines.len() - 1])))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let blank_inner = std::iter::once(lines[0])
            .chain(std::iter::once(lines[1]))
            .chain(std::iter::once(""))
            .chain(lines[2..].iter().copied())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let spaces_inner = std::iter::once(lines[0])
            .chain(std::iter::once(lines[1]))
            .chain(std::iter::once("   "))
            .chain(lines[2..].iter().copied())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        for (name, bad) in [
            ("indented_all", indented_all.as_str()),
            ("indented_begin", indented_begin.as_str()),
            ("indented_end", indented_end.as_str()),
            ("blank_inner", blank_inner.as_str()),
            ("spaces_inner", spaces_inner.as_str()),
        ] {
            assert_eq!(
                finding_ids(bad),
                vec!["own-certificate-unreadable"],
                "expected {name} to fail as own-certificate-unreadable"
            );
        }
    }
}
