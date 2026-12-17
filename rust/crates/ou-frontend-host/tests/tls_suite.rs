//! `ou_frontend_host::tls`, held to what the Nginx container it replaces does: the settings
//! as `envsubst-on-templates.sh` reads them, your own certificate as `HostCertificate.js`
//! checks it, and the listeners, PROXY protocol and certificates as nginx serves them.

use ou_frontend_host::tls::{
    certificate_covers_host, compile_certified_key, fetch_certificates_ndjson,
    generate_self_signed_with_window, normalize_hostname, parse_certificate_ndjson,
    parse_pem_blocks, parse_proxy_protocol, parse_ssl_ecdh_curve, parse_x509_der,
    summarize_tls_policy, validate_own_cert_files, validate_own_cert_pem, AcmeChallengeStore,
    AcmeClient, AcmeConfig, AcmeOrderDecision, CertFindingLevel, CertificatePairPem,
    CertificateSource, CertificateSyncResult, CidrEntry, CloudflareDns01Provider, Dns01Provider,
    IngressReadiness, KeyExchangeGroup, ListenerRole, ListenerTopology, NdjsonCertRecord,
    OwnCertValidation, ParsedX509Info, ProxyProtocolHeader, ProxyProtocolVersion,
    Route53Dns01Provider, SniCertResolver, TlsAccessLogFields, TlsError, TlsPolicy,
    TlsProtocolPolicy, TrustedProxyAllowlist, ACME_ON_DEMAND_WINDOW, LETS_ENCRYPT_ORDER_BUDGET,
    LETS_ENCRYPT_ORDER_WINDOW, SECP384R1MLKEM1024, SECP521R1,
};

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::signature::{EcdsaKeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, TimeZone, Utc};
use ou_cache::{DistributedLock, LocalCacheBackend};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, NamedGroup, PeerMisbehaved,
    ServerConnection, SignatureScheme,
};
use sha2::{Digest, Sha256};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::tempdir;
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

// ============================================================================
// The TLS settings, as envsubst-on-templates.sh reads them
// ============================================================================

/// `NGINX_HTTP2`: on, true, yes and 1 (in any case, whatever spaces), or nothing, keep HTTP/2;
/// off, false, no and 0 turn it off; anything else keeps it on, and says so.
#[test]
fn nginx_http2_is_read_as_envsubst_on_templates_reads_it() -> TestResult {
    assert!(TlsPolicy::from_env_values(None, None, None).http2_enabled);
    for on in [
        "", "on", "ON", "On", "true", "TRUE", "True", "yes", "YES", "1", " on ", "\ttrue",
    ] {
        let policy = TlsPolicy::from_env_values(None, None, Some(on));
        assert!(policy.http2_enabled, "{on:?}");
        assert!(policy.warnings.is_empty(), "{on:?}");
    }
    for off in [
        "off", "OFF", "Off", "false", "FALSE", "False", "no", "NO", "0", " off ", "off\t",
        " FALSE", "o f f",
    ] {
        let policy = TlsPolicy::from_env_values(None, None, Some(off));
        assert!(!policy.http2_enabled, "{off:?}");
        assert!(policy.warnings.is_empty(), "{off:?}");
    }
    for unknown in [
        "disabled",
        "disable",
        "enabled",
        "of",
        "onn",
        "2",
        "-1",
        "h2",
        "http/1.1",
        "off;",
        "off; listen 1234",
        "$off",
        "\"off\"",
    ] {
        let policy = TlsPolicy::from_env_values(None, None, Some(unknown));
        assert!(policy.http2_enabled, "{unknown:?}");
        assert_eq!(
            policy.warnings,
            vec![format!(
                "NGINX_HTTP2 is \"{unknown}\", which is neither on nor off, so HTTP/2 stays on. Set NGINX_HTTP2=off to turn it off."
            )]
        );
    }
    Ok(())
}

/// `NGINX_SSL_PROTOCOLS`: "TLSv1.2 TLSv1.3" in either order, or "TLSv1.3" alone, in any case,
/// with tabs and line breaks read as spaces; anything else stays "TLSv1.2 TLSv1.3", warned.
#[test]
fn nginx_ssl_protocols_is_read_as_envsubst_on_templates_reads_it() -> TestResult {
    for (raw, policy) in [
        ("", TlsProtocolPolicy::Tls12And13),
        ("TLSv1.2 TLSv1.3", TlsProtocolPolicy::Tls12And13),
        ("TLSv1.3   TLSv1.2", TlsProtocolPolicy::Tls12And13),
        ("\tTLSv1.2\r\nTLSv1.3\n", TlsProtocolPolicy::Tls12And13),
        ("tlsv1.2 TLSV1.3", TlsProtocolPolicy::Tls12And13),
        ("TLSv1.3", TlsProtocolPolicy::Tls13Only),
        ("  tlsv1.3  ", TlsProtocolPolicy::Tls13Only),
        ("TLSV1.3", TlsProtocolPolicy::Tls13Only),
    ] {
        assert_eq!(
            TlsProtocolPolicy::parse_env(Some(raw)),
            (policy, None),
            "{raw:?}"
        );
    }
    assert_eq!(
        TlsProtocolPolicy::parse_env(None),
        (TlsProtocolPolicy::Tls12And13, None)
    );
    for bad in [
        "TLSv1.1 TLSv1.2 TLSv1.3",
        "SSLv3",
        "TLSv1.3; return 200",
        "TLSv1.2",
        "TLSv1.3 TLSv1.3",
        "TLSv1.2,TLSv1.3",
        "TLSv1.2\u{b}TLSv1.3",
    ] {
        assert_eq!(
            TlsProtocolPolicy::parse_env(Some(bad)),
            (
                TlsProtocolPolicy::Tls12And13,
                Some(format!(
                    "NGINX_SSL_PROTOCOLS is \"{bad}\", which is not supported (use \"TLSv1.2 TLSv1.3\" or \"TLSv1.3\"), so it stays \"TLSv1.2 TLSv1.3\"."
                ))
            ),
            "{bad:?}"
        );
    }
    Ok(())
}

/// `NGINX_SSL_ECDH_CURVE`: without the spaces around it; nothing or "auto" (OpenSSL's own
/// list) is the PQC-first default, and a list with whitespace or nginx syntax inside is
/// refused for it, warned.
#[test]
fn nginx_ssl_ecdh_curve_is_read_as_envsubst_on_templates_reads_it() -> TestResult {
    use KeyExchangeGroup::{SecP256r1, SecP256r1MlKem768, SecP384r1, SecP384r1MlKem1024, X25519};

    let default = KeyExchangeGroup::DEFAULT_ORDER.to_vec();
    for unset in [None, Some(""), Some("  \t"), Some("auto"), Some(" auto ")] {
        assert_eq!(
            parse_ssl_ecdh_curve(unset),
            (default.clone(), None),
            "{unset:?}"
        );
    }
    assert_eq!(
        parse_ssl_ecdh_curve(Some("  SecP256r1MLKEM768:SecP384r1MLKEM1024:P-256:P-384  ")),
        (
            vec![SecP256r1MlKem768, SecP384r1MlKem1024, SecP256r1, SecP384r1],
            None
        )
    );
    assert_eq!(
        parse_ssl_ecdh_curve(Some("X25519MLKEM768:X25519:prime256v1")),
        (
            vec![KeyExchangeGroup::X25519MlKem768, X25519, SecP256r1],
            None
        )
    );
    for invalid in [
        "X25519; worker_processes 1",
        "X25519 prime256v1",
        "X25519\"quote",
        ":::",
        "X25519::secp384r1",
        "brainpoolP256r1",
    ] {
        let (groups, warning) = parse_ssl_ecdh_curve(Some(invalid));
        assert_eq!(groups, default, "{invalid:?}");
        assert!(
            warning
                .as_deref()
                .is_some_and(|w| w.starts_with("NGINX_SSL_ECDH_CURVE contains")),
            "{invalid:?}: {warning:?}"
        );
    }
    // A group named twice is offered once, where it first stands.
    assert_eq!(
        parse_ssl_ecdh_curve(Some("X25519:secp384r1:x25519")),
        (vec![X25519, SecP384r1], None)
    );
    Ok(())
}

// ============================================================================
// Certificates built byte by byte (DER), to hand the parser what CAs never write
// ============================================================================

const OID_COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];
const OID_ORGANIZATION: &[u8] = &[0x55, 0x04, 0x0a];
const OID_ECDSA_WITH_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
const OID_EC_PUBLIC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];

/// DER: a tag, the length of its content, its content.
fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let len = content.len();
    let mut out = vec![tag];
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xff {
        out.extend([0x81, len as u8]);
    } else {
        out.extend([0x82, (len >> 8) as u8, len as u8]);
    }
    out.extend_from_slice(content);
    out
}

fn seq(parts: &[Vec<u8>]) -> Vec<u8> {
    tlv(0x30, &parts.concat())
}

fn utc(text: &str) -> Vec<u8> {
    tlv(0x17, text.as_bytes())
}

fn generalized(text: &str) -> Vec<u8> {
    tlv(0x18, text.as_bytes())
}

/// A Name: one attribute (OID, UTF8String) in each RDN.
fn name(attributes: &[(&[u8], &str)]) -> Vec<u8> {
    let rdns: Vec<Vec<u8>> = attributes
        .iter()
        .map(|(oid, value)| tlv(0x31, &seq(&[tlv(0x06, oid), tlv(0x0c, value.as_bytes())])))
        .collect();
    seq(&rdns)
}

/// A certificate's fields, well formed until a test swaps one.
#[derive(Clone)]
struct Cert {
    version: Vec<u8>,
    serial: Vec<u8>,
    signature: Vec<u8>,
    issuer: Vec<u8>,
    validity: Vec<u8>,
    subject: Vec<u8>,
    spki: Vec<u8>,
    /// issuerUniqueID, subjectUniqueID and extensions, as written.
    rest: Vec<u8>,
}

impl Cert {
    fn new() -> Self {
        Self {
            version: tlv(0xa0, &tlv(0x02, &[2])),
            serial: tlv(0x02, &[1]),
            signature: seq(&[tlv(0x06, OID_ECDSA_WITH_SHA256)]),
            issuer: name(&[
                (OID_ORGANIZATION, "Acme Corp"),
                (OID_COMMON_NAME, "Acme CA"),
            ]),
            validity: seq(&[utc("250101000000Z"), utc("350101000000Z")]),
            subject: name(&[(OID_COMMON_NAME, "oneuptime.example.com")]),
            spki: seq(&[seq(&[tlv(0x06, OID_EC_PUBLIC_KEY)]), tlv(0x03, &[0, 4])]),
            rest: Vec::new(),
        }
    }

    fn with_validity(not_before: Vec<u8>, not_after: Vec<u8>) -> Self {
        Self {
            validity: seq(&[not_before, not_after]),
            ..Self::new()
        }
    }

    fn tbs(&self) -> Vec<u8> {
        tlv(
            0x30,
            &[
                self.version.clone(),
                self.serial.clone(),
                self.signature.clone(),
                self.issuer.clone(),
                self.validity.clone(),
                self.subject.clone(),
                self.spki.clone(),
                self.rest.clone(),
            ]
            .concat(),
        )
    }

    fn der(&self) -> Vec<u8> {
        seq(&[self.tbs(), self.signature.clone(), tlv(0x03, &[0, 1])])
    }
}

/// An X.509 time is digits and a Z: any other byte, a sign or a multi-byte character among
/// them, makes the certificate unreadable, and never stops the ingress.
#[test]
fn a_certificate_time_of_anything_but_digits_is_unreadable() -> TestResult {
    for time in [
        &b"1\xc3\xa9010100000Z"[..],
        b"2\xc3\xa90101000000Z",
        b"+50101000000Z",
        b"25+101000000Z",
        b"250101 00000Z",
        b"2501010000-0Z",
    ] {
        let der = Cert::with_validity(tlv(0x17, time), utc("350101000000Z")).der();
        assert!(parse_x509_der(&der).is_err(), "{time:?}");
        let der = Cert::with_validity(utc("250101000000Z"), tlv(0x17, time)).der();
        assert!(parse_x509_der(&der).is_err(), "{time:?}");
    }
    for time in [&b"+0500101000000Z"[..], b"\xc3\xa9500101000000Z"] {
        let der = Cert::with_validity(utc("250101000000Z"), tlv(0x18, time)).der();
        assert!(parse_x509_der(&der).is_err(), "{time:?}");
    }
    let info = parse_x509_der(
        &Cert::with_validity(utc("500101000000Z"), generalized("20500101000000Z")).der(),
    )?;
    assert_eq!(info.not_before.to_rfc3339(), "1950-01-01T00:00:00+00:00");
    assert_eq!(info.not_after.to_rfc3339(), "2050-01-01T00:00:00+00:00");
    Ok(())
}

// ============================================================================
// Your own certificate for HOST, as HostCertificate.js checks it
// ============================================================================

/// HostCertificate.js reads ENOENT and ENOTDIR alike: a path through a file names nothing.
#[test]
fn a_path_through_a_file_names_a_missing_file() -> TestResult {
    let dir = tempdir()?;
    let file = dir.path().join("config.env");
    std::fs::write(&file, "HOST=oneuptime.example.com\n")?;
    let validation = validate_own_cert_files(
        &file.join("tls.crt"),
        &file.join("tls.key"),
        "oneuptime.example.com",
        Utc::now(),
    );
    let ids: Vec<&str> = validation.findings.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "own-certificate-file-missing",
            "own-certificate-file-missing"
        ]
    );
    assert!(!validation.is_servable());
    Ok(())
}

const HOST: &str = "oneuptime.example.com";

/// A self-signed pair (O=OneUptime) for `names`, the first its common name.
fn pair(
    names: &[&str],
    not_before: DateTime<Utc>,
    not_after: DateTime<Utc>,
) -> Result<CertificatePairPem, TlsError> {
    let common_name = names.first().copied().unwrap_or_default();
    generate_self_signed_with_window(common_name, names, not_before, not_after)
}

/// A pair for HOST, valid from yesterday until `days` (and an hour) from `now`.
fn pair_for_days(now: DateTime<Utc>, days: i64) -> Result<CertificatePairPem, TlsError> {
    pair(
        &[HOST],
        now - ChronoDuration::days(1),
        now + ChronoDuration::days(days) + ChronoDuration::hours(1),
    )
}

/// PEM of one block.
fn pem(label: &str, der: &[u8]) -> String {
    let body = base64::engine::general_purpose::STANDARD.encode(der);
    format!("-----BEGIN {label}-----\n{body}\n-----END {label}-----\n")
}

/// What validation found: (id, level, message) of each finding, in order.
fn findings_of(validation: &OwnCertValidation) -> Vec<(&str, CertFindingLevel, &str)> {
    validation
        .findings
        .iter()
        .map(|f| (f.id.as_str(), f.level, f.message.as_str()))
        .collect()
}

fn day(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d").to_string()
}

/// Every finding says what HostCertificate.js says of it, word for word.
#[test]
fn own_certificate_findings_say_what_host_certificate_js_says() -> TestResult {
    use CertFindingLevel::{Ok as Fine, Stop, Warn};

    let now = Utc::now();
    let check = |certificate: &str, key: &str| {
        validate_own_cert_pem(certificate, key, HOST, "cert.pem", "key.pem", now)
    };

    let good = pair_for_days(now, 90)?;
    let expires = now + ChronoDuration::days(90) + ChronoDuration::hours(1);
    let valid = format!(
        "HOST ({HOST}) is served with the certificate in cert.pem, issued by OneUptime for {HOST}; it expires on {}.",
        day(expires)
    );
    let validation = check(&good.certificate_pem, &good.private_key_pem);
    assert_eq!(
        findings_of(&validation),
        [("own-certificate-valid", Fine, valid.as_str())]
    );
    assert!(validation.is_servable());

    for (days, said) in [(0, "0 days"), (1, "1 day"), (7, "7 days")] {
        let soon = pair_for_days(now, days)?;
        let expires = now + ChronoDuration::days(days) + ChronoDuration::hours(1);
        let expiring = format!(
            "The certificate in cert.pem expires on {}, in {said}.",
            day(expires)
        );
        let valid = format!(
            "HOST ({HOST}) is served with the certificate in cert.pem, issued by OneUptime for {HOST}; it expires on {}.",
            day(expires)
        );
        let validation = check(&soon.certificate_pem, &soon.private_key_pem);
        assert_eq!(
            findings_of(&validation),
            [
                ("own-certificate-expiring", Warn, expiring.as_str()),
                ("own-certificate-valid", Fine, valid.as_str()),
            ]
        );
        assert!(validation.is_servable());
    }

    let expired_at = now - ChronoDuration::days(1);
    let expired = pair(&[HOST], now - ChronoDuration::days(30), expired_at)?;
    let said = format!(
        "The certificate in cert.pem expired on {}, so browsers refuse it.",
        day(expired_at)
    );
    assert_eq!(
        findings_of(&check(&expired.certificate_pem, &expired.private_key_pem)),
        [("own-certificate-expired", Stop, said.as_str())]
    );

    let from = now + ChronoDuration::days(2);
    let early = pair(&[HOST], from, now + ChronoDuration::days(90))?;
    let said = format!(
        "The certificate in cert.pem is valid only from {}, so browsers refuse it until then.",
        day(from)
    );
    assert_eq!(
        findings_of(&check(&early.certificate_pem, &early.private_key_pem)),
        [("own-certificate-not-yet-valid", Stop, said.as_str())]
    );

    let elsewhere = pair(
        &["status.example.org", "203.0.113.10"],
        now - ChronoDuration::days(1),
        now + ChronoDuration::days(90),
    )?;
    assert_eq!(
        findings_of(&check(&elsewhere.certificate_pem, &elsewhere.private_key_pem)),
        [(
            "own-certificate-wrong-name",
            Stop,
            "The certificate in cert.pem is for status.example.org, 203.0.113.10, which does not cover oneuptime.example.com, HOST's name, so browsers refuse it."
        )]
    );
    let nameless = Cert {
        subject: name(&[(OID_ORGANIZATION, "Acme Corp")]),
        ..Cert::new()
    };
    assert_eq!(
        findings_of(&check(&pem("CERTIFICATE", &nameless.der()), &good.private_key_pem)),
        [
            (
                "own-certificate-wrong-name",
                Stop,
                "The certificate in cert.pem is for no name, which does not cover oneuptime.example.com, HOST's name, so browsers refuse it."
            ),
            (
                "own-certificate-key-mismatch",
                Stop,
                "The private key in key.pem is not the key of the certificate in cert.pem, so nginx cannot serve them."
            ),
        ]
    );

    let unreadable = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
    assert_eq!(
        findings_of(&check(unreadable, &good.private_key_pem)),
        [(
            "own-certificate-unreadable",
            Stop,
            "cert.pem (SSL_CERTIFICATE_FILE) holds 1 block marked as a certificate that cannot be read as one."
        )]
    );
    assert_eq!(
        findings_of(&check(
            &format!("{unreadable}{}{unreadable}", good.certificate_pem),
            &good.private_key_pem
        )),
        [(
            "own-certificate-unreadable",
            Stop,
            "cert.pem (SSL_CERTIFICATE_FILE) holds 2 blocks marked as a certificate that cannot be read as one."
        )]
    );
    assert_eq!(
        findings_of(&check("MIIB binary", &good.private_key_pem)),
        [(
            "own-certificate-no-certificate",
            Stop,
            "cert.pem (SSL_CERTIFICATE_FILE) holds no certificate in PEM form (-----BEGIN CERTIFICATE-----)."
        )]
    );

    for encrypted in [
        "-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----\n",
        "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,00\n\nAAAA\n-----END RSA PRIVATE KEY-----\n",
    ] {
        assert_eq!(
            findings_of(&check(&good.certificate_pem, encrypted)),
            [(
                "own-certificate-key-passphrase",
                Stop,
                "The private key in key.pem (SSL_CERTIFICATE_KEY_FILE) needs a passphrase, which nginx cannot type."
            )]
        );
    }
    assert_eq!(
        findings_of(&check(&good.certificate_pem, "")),
        [(
            "own-certificate-no-key",
            Stop,
            "key.pem (SSL_CERTIFICATE_KEY_FILE) holds no private key in PEM form (-----BEGIN PRIVATE KEY-----)."
        )]
    );
    assert_eq!(
        findings_of(&check(
            &good.certificate_pem,
            "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n"
        )),
        [(
            "own-certificate-key-unreadable",
            Stop,
            "key.pem (SSL_CERTIFICATE_KEY_FILE) cannot be read as a private key."
        )]
    );

    let other = pair_for_days(now, 90)?;
    assert_eq!(
        findings_of(&check(
            &format!("{}{}", other.certificate_pem, good.certificate_pem),
            &good.private_key_pem
        )),
        [(
            "own-certificate-not-first",
            Stop,
            "The private key in key.pem belongs to a certificate after the first one in cert.pem, and nginx serves the first: HOST's certificate has to come first, then its chain."
        )]
    );
    assert_eq!(
        findings_of(&check(&good.certificate_pem, &other.private_key_pem)),
        [(
            "own-certificate-key-mismatch",
            Stop,
            "The private key in key.pem is not the key of the certificate in cert.pem, so nginx cannot serve them."
        )]
    );
    Ok(())
}

/// The files: each said as HostCertificate.js says it, after the setting that names it.
#[test]
fn own_certificate_files_are_said_as_host_certificate_js_says_them() -> TestResult {
    let now = Utc::now();
    let dir = tempdir()?;
    let good = pair_for_days(now, 90)?;
    let certificate = dir.path().join("tls.crt");
    let key = dir.path().join("tls.key");
    std::fs::write(&certificate, &good.certificate_pem)?;
    std::fs::write(&key, &good.private_key_pem)?;

    let missing = dir.path().join("missing.crt");
    let validation = validate_own_cert_files(&missing, &key, HOST, now);
    assert_eq!(
        findings_of(&validation),
        [(
            "own-certificate-file-missing",
            CertFindingLevel::Stop,
            format!(
                "SSL_CERTIFICATE_FILE names {}, which does not exist.",
                missing.display()
            )
            .as_str()
        )]
    );

    let large = dir.path().join("large.key");
    std::fs::write(&large, vec![b'A'; 1024 * 1024 + 1])?;
    let validation = validate_own_cert_files(dir.path(), &large, HOST, now);
    assert_eq!(
        findings_of(&validation),
        [
            (
                "own-certificate-not-a-file",
                CertFindingLevel::Stop,
                format!("SSL_CERTIFICATE_FILE names {}, which is not a file.", dir.path().display()).as_str()
            ),
            (
                "own-certificate-file-too-large",
                CertFindingLevel::Stop,
                format!(
                    "SSL_CERTIFICATE_KEY_FILE names {}, which is larger than 1 MB: no certificate or key is.",
                    large.display()
                )
                .as_str()
            ),
        ]
    );

    let validation = validate_own_cert_files(&certificate, &key, HOST, now);
    let valid = format!(
        "HOST ({HOST}) is served with the certificate in {}, issued by OneUptime for {HOST}; it expires on {}.",
        certificate.display(),
        day(now + ChronoDuration::days(90) + ChronoDuration::hours(1))
    );
    assert_eq!(
        findings_of(&validation),
        [(
            "own-certificate-valid",
            CertFindingLevel::Ok,
            valid.as_str()
        )]
    );
    Ok(())
}

/// HostCertificate.js reads the files as UTF-8 that tolerates any byte, and OpenSSL reads
/// the PEM blocks whatever text is around them: a comment in Latin-1 is no reason to refuse
/// a certificate. A file the ingress may not open or read is said as such.
#[test]
fn own_certificate_files_are_read_whatever_bytes_surround_their_pem() -> TestResult {
    use std::os::unix::fs::PermissionsExt;

    let now = Utc::now();
    let dir = tempdir()?;
    let good = pair_for_days(now, 90)?;
    let certificate = dir.path().join("tls.crt");
    let key = dir.path().join("tls.key");
    let mut latin1 = b"# Zertifikat f\xfcr oneuptime.example.com, \xa9 Acme\n".to_vec();
    latin1.extend_from_slice(good.certificate_pem.as_bytes());
    std::fs::write(&certificate, &latin1)?;
    std::fs::write(&key, &good.private_key_pem)?;
    let validation = validate_own_cert_files(&certificate, &key, HOST, now);
    assert!(
        validation.has_finding("own-certificate-valid"),
        "{:?}",
        validation.findings
    );
    assert!(validation.is_servable());

    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o000))?;
    let unreadable_key = validate_own_cert_files(&certificate, &key, HOST, now);
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600))?;
    let said = format!(
        "SSL_CERTIFICATE_KEY_FILE names {}, which cannot be read (Permission denied (os error 13)).",
        key.display()
    );
    assert_eq!(
        findings_of(&unreadable_key),
        [(
            "own-certificate-file-unreadable",
            CertFindingLevel::Stop,
            said.as_str()
        )]
    );

    let closed = dir.path().join("closed");
    std::fs::create_dir(&closed)?;
    let inside = closed.join("tls.crt");
    std::fs::write(&inside, &good.certificate_pem)?;
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000))?;
    let unreadable_folder = validate_own_cert_files(&inside, &key, HOST, now);
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o700))?;
    let said = format!(
        "SSL_CERTIFICATE_FILE names {}, which cannot be read (Permission denied (os error 13)).",
        inside.display()
    );
    assert_eq!(
        findings_of(&unreadable_folder),
        [(
            "own-certificate-file-unreadable",
            CertFindingLevel::Stop,
            said.as_str()
        )]
    );
    Ok(())
}

// ============================================================================
// The listeners, as envsubst-on-templates.sh has nginx listen
// ============================================================================

/// The addresses a role listens on.
fn listening(topology: &ListenerTopology, role: ListenerRole) -> Vec<SocketAddr> {
    topology
        .planned_listeners()
        .iter()
        .filter(|listener| listener.role == role)
        .map(|listener| listener.addr)
        .collect()
}

/// The OTLP over gRPC port listens whenever NGINX_OTLP_GRPC is on, as its nginx server
/// does: NGINX_HTTP2=off turns HTTP/2 off there, and OTLP over HTTP keeps working on it.
#[test]
fn the_otlp_port_listens_with_http2_off() -> TestResult {
    for http2_enabled in [true, false] {
        let topology = ListenerTopology {
            explicit_bind_addr: None,
            enable_ipv6: true,
            otlp_grpc_enabled: true,
            http2_enabled,
            ..ListenerTopology::default()
        };
        assert_eq!(
            listening(&topology, ListenerRole::OtlpGrpcH2c),
            ["0.0.0.0:4317".parse::<SocketAddr>()?, "[::]:4317".parse()?],
            "HTTP/2 on: {http2_enabled}"
        );
    }
    let off = ListenerTopology {
        otlp_grpc_enabled: false,
        ..ListenerTopology::default()
    };
    assert!(listening(&off, ListenerRole::OtlpGrpcH2c).is_empty());
    Ok(())
}

/// 7848, this server's own port while the PROXY protocol is on, is nginx's `listen
/// ${NGINX_LISTEN_ADDRESS}7848`: every IPv4 address (Docker Compose publishes it on the
/// host's 127.0.0.1 alone, which reaches the container on its own address), or the one
/// NGINX_LISTEN_ADDRESS names, and never an IPv6 twin.
#[test]
fn the_local_port_listens_where_nginx_listens_on_7848() -> TestResult {
    let everywhere = ListenerTopology {
        explicit_bind_addr: None,
        enable_ipv6: true,
        proxy_protocol_enabled: true,
        ..ListenerTopology::default()
    };
    assert_eq!(
        listening(&everywhere, ListenerRole::LocalBypass),
        ["0.0.0.0:7848".parse::<SocketAddr>()?]
    );
    let named = ListenerTopology {
        explicit_bind_addr: Some("10.0.0.5".parse()?),
        ..everywhere.clone()
    };
    assert_eq!(
        listening(&named, ListenerRole::LocalBypass),
        ["10.0.0.5:7848".parse::<SocketAddr>()?]
    );
    let without = ListenerTopology {
        proxy_protocol_enabled: false,
        ..everywhere
    };
    assert!(listening(&without, ListenerRole::LocalBypass).is_empty());
    Ok(())
}

// ============================================================================
// The PROXY protocol, as nginx reads it
// ============================================================================

const PROXY_V2_SIGNATURE: &[u8] = b"\r\n\r\n\x00\r\nQUIT\n";

/// A PROXY protocol v2 header: version and command, family and transport, then `payload`.
fn proxy_v2(version_command: u8, family_transport: u8, payload: &[u8]) -> Vec<u8> {
    let mut header = PROXY_V2_SIGNATURE.to_vec();
    header.extend([version_command, family_transport]);
    header.extend((payload.len() as u16).to_be_bytes());
    header.extend_from_slice(payload);
    header
}

/// nginx takes the visitor's address from a PROXY v2 header only for PROXY over TCP, on
/// IPv4 or IPv6. Any other command (LOCAL, or one the spec has yet to name), transport (UDP)
/// or family (AF_UNSPEC, AF_UNIX, or one yet to be named) makes a header it reads past, and
/// the connection keeps its own address rather than being dropped.
#[test]
fn proxy_v2_headers_without_a_tcp_address_keep_the_connections_own() -> TestResult {
    let inet = [198, 51, 100, 7, 10, 0, 0, 2, 0x30, 0x39, 0x01, 0xbb];
    let inet6 = [
        [0u8; 15].as_slice(),
        &[1],
        &[0; 15],
        &[2],
        &[0x30, 0x39, 0x01, 0xbb],
    ]
    .concat();
    let unix = vec![0u8; 216];
    for (version_command, family_transport, payload) in [
        (0x20, 0x11, inet.to_vec()),
        (0x22, 0x11, inet.to_vec()),
        (0x2f, 0x21, Vec::new()),
        (0x21, 0x12, inet.to_vec()),
        (0x21, 0x12, Vec::new()),
        (0x21, 0x22, inet6.clone()),
        (0x21, 0x00, Vec::new()),
        (0x21, 0x01, Vec::new()),
        (0x21, 0x31, unix.clone()),
        (0x21, 0x32, unix),
        (0x21, 0x41, inet.to_vec()),
    ] {
        let header = proxy_v2(version_command, family_transport, &payload);
        let case = format!("0x{version_command:02x} 0x{family_transport:02x}");
        let parsed = parse_proxy_protocol(&header).map_err(|e| format!("{case}: {e}"))?;
        assert_eq!(parsed.version, ProxyProtocolVersion::V2);
        assert_eq!(parsed.client_addr, None, "{case}");
        assert_eq!(parsed.server_addr, None, "{case}");
        assert_eq!(parsed.consumed_bytes, header.len(), "{case}");
    }
    // TCP over IPv6 still names the visitor.
    let parsed = parse_proxy_protocol(&proxy_v2(0x21, 0x21, &inet6))?;
    assert_eq!(parsed.client_addr, Some("[::1]:12345".parse()?));
    assert_eq!(parsed.server_addr, Some("[::2]:443".parse()?));
    Ok(())
}

/// A certificate block is what HostCertificate.js's PEM_CERTIFICATE finds: a BEGIN
/// CERTIFICATE line, base64 and whitespace alone, then the END CERTIFICATE line. A block with
/// anything else in it (a truncated copy pasted before the whole one, a stray character) is
/// no block at all.
#[test]
fn a_certificate_block_is_what_host_certificate_js_finds() -> TestResult {
    let now = Utc::now();
    let good = pair_for_days(now, 90)?;
    let check = |certificate: &str| {
        let validation = validate_own_cert_pem(
            certificate,
            &good.private_key_pem,
            HOST,
            "cert.pem",
            "key.pem",
            now,
        );
        validation
            .findings
            .iter()
            .map(|f| f.id.clone())
            .collect::<Vec<_>>()
    };

    let truncated = format!(
        "-----BEGIN CERTIFICATE-----\nMIIBszCCAVmgAwIBAgIQ\n{}",
        good.certificate_pem
    );
    assert_eq!(check(&truncated), ["own-certificate-valid"]);
    let stray = "-----BEGIN CERTIFICATE-----\nnot base64!\n-----END CERTIFICATE-----\n";
    assert_eq!(check(stray), ["own-certificate-no-certificate"]);
    assert_eq!(
        check(&format!("{stray}{}", good.certificate_pem)),
        ["own-certificate-valid"]
    );
    assert_eq!(
        check("-----BEGIN CERTIFICATE----------END CERTIFICATE-----"),
        ["own-certificate-no-certificate"]
    );
    // Base64 and whitespace that OpenSSL cannot decode, or no certificate when decoded, are
    // blocks marked as a certificate that cannot be read as one.
    for unreadable in [
        "-----BEGIN CERTIFICATE-----\nAAA\n-----END CERTIFICATE-----",
        "-----BEGIN CERTIFICATE-----\n\n-----END CERTIFICATE-----",
        "-----BEGIN CERTIFICATE-----\nAA\u{c}AA\n-----END CERTIFICATE-----",
        "-----BEGIN CERTIFICATE-----\nAA\u{a0}AA\n-----END CERTIFICATE-----",
    ] {
        assert_eq!(
            check(unreadable),
            ["own-certificate-unreadable"],
            "{unreadable:?}"
        );
    }
    // Overlapping markers: the BEGIN line inside the first is where the block starts.
    let overlapping = good.certificate_pem.replacen(
        "-----BEGIN CERTIFICATE-----",
        "-----BEGIN CERTIFICATE-----BEGIN CERTIFICATE-----",
        1,
    );
    assert_eq!(check(&overlapping), ["own-certificate-valid"]);
    Ok(())
}

/// HostCertificate.js finds no key only in a file without a BEGIN line naming a private
/// key in capitals (PEM_PRIVATE_KEY); a file with one holds a key, and one OpenSSL cannot
/// read (cut short before its END line, in no base64) is unreadable.
#[test]
fn a_key_file_with_a_begin_line_holds_a_key_that_may_be_unreadable() -> TestResult {
    let now = Utc::now();
    let good = pair_for_days(now, 90)?;
    let check = |key: &str| {
        let validation =
            validate_own_cert_pem(&good.certificate_pem, key, HOST, "cert.pem", "key.pem", now);
        findings_of(&validation)
            .into_iter()
            .map(|(id, _, message)| (id.to_string(), message.to_string()))
            .collect::<Vec<_>>()
    };
    let unreadable = vec![(
        "own-certificate-key-unreadable".to_string(),
        "key.pem (SSL_CERTIFICATE_KEY_FILE) cannot be read as a private key.".to_string(),
    )];
    let no_key = vec![(
        "own-certificate-no-key".to_string(),
        "key.pem (SSL_CERTIFICATE_KEY_FILE) holds no private key in PEM form (-----BEGIN PRIVATE KEY-----).".to_string(),
    )];

    let cut_short = good
        .private_key_pem
        .replace("-----END PRIVATE KEY-----\n", "");
    assert_eq!(check(&cut_short), unreadable);
    let ends_elsewhere = good
        .private_key_pem
        .replace("-----END PRIVATE KEY-----", "-----END RSA PRIVATE KEY-----");
    assert_eq!(check(&ends_elsewhere), unreadable);
    assert_eq!(
        check("-----BEGIN PRIVATE KEY-----\nnot base64!\n-----END PRIVATE KEY-----\n"),
        unreadable
    );
    assert_eq!(
        check("-----BEGIN OPENSSH PRIVATE KEY-----\nAAAA\n-----END OPENSSH PRIVATE KEY-----\n"),
        unreadable
    );
    // A BEGIN line in other letters names no private key HostCertificate.js finds.
    assert_eq!(
        check("-----BEGIN Private Key-----\nAAAA\n-----END Private Key-----\n"),
        no_key
    );
    assert_eq!(check(&good.certificate_pem), no_key);
    Ok(())
}

// ============================================================================
// The certificates served, by name
// ============================================================================

/// Once HOST's own certificate is installed, nginx's reload serves it at once to every name
/// that gets it: HOST, localhost and ingress, and names with no certificate of their own,
/// even ones asked for before.
#[test]
fn an_own_certificate_is_served_at_once_to_every_name_that_gets_it() -> TestResult {
    let now = Utc::now();
    let resolver = SniCertResolver::new(HOST)?;
    let names = [
        Some(HOST),
        None,
        Some("localhost"),
        Some("ingress"),
        Some("unknown.example.org"),
    ];
    let placeholder = resolver.resolve_for_host(None);
    for name in names {
        assert!(
            Arc::ptr_eq(&resolver.resolve_for_host(name), &placeholder),
            "{name:?}"
        );
    }

    let own = pair_for_days(now, 90)?;
    let installed = resolver.install_own_cert_pem(&own.certificate_pem, &own.private_key_pem, now);
    let own_key = installed
        .certified_key
        .ok_or("the own certificate is valid")?;
    for name in names {
        assert!(
            Arc::ptr_eq(&resolver.resolve_for_host(name), &own_key),
            "{name:?}"
        );
    }

    // A reload from files, as the 60-second check makes it.
    let dir = tempdir()?;
    let renewed = pair_for_days(now, 80)?;
    let certificate = dir.path().join("tls.crt");
    let key = dir.path().join("tls.key");
    std::fs::write(&certificate, &renewed.certificate_pem)?;
    std::fs::write(&key, &renewed.private_key_pem)?;
    let reloaded = resolver.reload_own_cert_from_files(&certificate, &key, now);
    let renewed_key = reloaded
        .certified_key
        .ok_or("the renewed certificate is valid")?;
    for name in names {
        assert!(
            Arc::ptr_eq(&resolver.resolve_for_host(name), &renewed_key),
            "{name:?}"
        );
    }
    Ok(())
}

/// Without an own certificate, HOST's certificate from the app is served to localhost and
/// ingress as to HOST, as soon as it arrives.
#[test]
fn hosts_certificate_from_the_app_is_served_at_once_to_its_other_names() -> TestResult {
    let now = Utc::now();
    let resolver = SniCertResolver::new(HOST)?;
    let placeholder = resolver.resolve_for_host(Some("localhost"));
    assert!(Arc::ptr_eq(
        &resolver.resolve_for_host(Some("ingress")),
        &placeholder
    ));

    let issued = pair_for_days(now, 90)?;
    assert!(resolver.upsert_domain_cert(
        HOST,
        CertificateSource::AcmeCertificate,
        &issued.certificate_pem,
        &issued.private_key_pem
    )?);
    let served = resolver.resolve_for_host(Some(HOST));
    assert!(!Arc::ptr_eq(&served, &placeholder));
    for name in [None, Some("localhost"), Some("ingress")] {
        assert!(
            Arc::ptr_eq(&resolver.resolve_for_host(name), &served),
            "{name:?}"
        );
    }
    Ok(())
}

/// NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES is read as envsubst-on-templates.sh reads it: split
/// at commas, spaces, tabs and line breaks, each entry what is_address_or_range takes (and
/// set_real_ip_from after it): four numbers of up to three digits from 0 to 255, leading
/// zeros read as decimal, or eight hex groups (fewer around one "::") without an IPv4
/// address in them, and a prefix of up to three digits after one slash.
#[test]
fn trusted_addresses_are_read_as_envsubst_on_templates_reads_them() -> TestResult {
    let allowlist = TrustedProxyAllowlist::parse_env(Some(
        "010.0.0.1, 172.16.0.0/012\t2001:DB8::/32\n::ffff:10.0.0.1 10.0.0.0/+8 10.0.0.0/0032 \
         10.0.0.9\r 1.2.3.4/33 ::/129 1.2.3 1.2.3.4.5 1.2.3.256 1.2.3.0012 .1.2.3 1..2.3 \
         10.0.0.0/8/9 10.0.0.0/ fe80::1%eth0 [::1] ::",
    ));
    assert_eq!(
        allowlist.entries(),
        [
            CidrEntry::V4 {
                addr: Ipv4Addr::new(10, 0, 0, 1),
                prefix: 32
            },
            CidrEntry::V4 {
                addr: Ipv4Addr::new(172, 16, 0, 0),
                prefix: 12
            },
            CidrEntry::V6 {
                addr: "2001:db8::".parse::<Ipv6Addr>()?,
                prefix: 32
            },
            CidrEntry::V6 {
                addr: Ipv6Addr::UNSPECIFIED,
                prefix: 128
            },
        ]
    );
    let left_out = [
        "::ffff:10.0.0.1",
        "10.0.0.0/+8",
        "10.0.0.0/0032",
        "10.0.0.9\r",
        "1.2.3.4/33",
        "::/129",
        "1.2.3",
        "1.2.3.4.5",
        "1.2.3.256",
        "1.2.3.0012",
        ".1.2.3",
        "1..2.3",
        "10.0.0.0/8/9",
        "10.0.0.0/",
        "fe80::1%eth0",
        "[::1]",
    ]
    .map(|entry| {
        format!(
            "NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES names \"{entry}\", which is no IP address or CIDR range, so it is left out."
        )
    });
    assert_eq!(allowlist.warnings(), left_out);
    assert!(allowlist.is_trusted(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))));
    assert!(allowlist.is_trusted(IpAddr::V4(Ipv4Addr::new(172, 31, 255, 255))));
    assert!(!allowlist.is_trusted(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2))));
    Ok(())
}

/// nginx matches a peer on an IPv4-mapped IPv6 address (::ffff:10.0.0.5, an IPv4 client of a
/// dual-stack socket) as the IPv4 address it is: against IPv4 ranges, never IPv6 ones.
#[test]
fn a_peer_on_an_ipv4_mapped_address_is_matched_as_ipv4() -> TestResult {
    let mapped = IpAddr::V6("::ffff:10.0.0.5".parse()?);
    let v4 = CidrEntry::parse("10.0.0.0/8").ok_or("an IPv4 range")?;
    assert!(v4.contains(mapped));
    for v6 in ["::/0", "::ffff:0:0/96", "::ffff:10.0.0.5"] {
        let parsed = match v6 {
            "::ffff:10.0.0.5" => CidrEntry::V6 {
                addr: "::ffff:10.0.0.5".parse()?,
                prefix: 128,
            },
            range => CidrEntry::parse(range).ok_or("an IPv6 range")?,
        };
        assert!(!parsed.contains(mapped), "{v6}");
    }
    let everyone = TrustedProxyAllowlist::parse_env(Some("::/0"));
    assert!(everyone.is_trusted(IpAddr::V6("2001:db8::1".parse()?)));
    assert!(!everyone.is_trusted(mapped));
    Ok(())
}

// ============================================================================
// Key exchange, the TLS policy, and what the access log says of a handshake
// ============================================================================

/// SecP384r1MLKEM1024 takes a client share of a P-384 point and an ML-KEM-1024 key, its
/// classical half alone when a client shares only that, and nothing of another length.
#[test]
fn secp384r1_mlkem1024_takes_shares_as_the_draft_lays_them_out() -> TestResult {
    let refused = SECP384R1MLKEM1024.start_and_complete(&[0; 10]).err();
    assert!(matches!(
        refused,
        Some(rustls::Error::PeerMisbehaved(
            PeerMisbehaved::InvalidKeyShare
        ))
    ));

    let ours = SECP384R1MLKEM1024.start()?;
    let (group, share) = ours.hybrid_component().ok_or("a classical half")?;
    assert_eq!(group, NamedGroup::secp384r1);
    assert_eq!(share.len(), 97);
    assert_eq!(&ours.pub_key()[..97], share);
    let share = share.to_vec();
    let peer = rustls::crypto::aws_lc_rs::kx_group::SECP384R1.start()?;
    let peer_share = peer.pub_key().to_vec();
    let our_secret = ours.complete_hybrid_component(&peer_share)?;
    let peer_secret = peer.complete(&share)?;
    assert_eq!(our_secret.secret_bytes(), peer_secret.secret_bytes());

    let p521 = SECP521R1.start()?;
    assert_eq!(p521.group(), NamedGroup::secp521r1);
    Ok(())
}

/// The policy without settings is the default; each setting that falls back says so; no
/// group at all is a configuration rustls refuses; HTTP/2 off offers HTTP/1.1 alone.
#[test]
fn the_tls_policy_builds_what_its_settings_say() -> TestResult {
    assert_eq!(
        TlsPolicy::default(),
        TlsPolicy::from_env_values(None, None, None)
    );
    let summary = summarize_tls_policy(&TlsPolicy::default());
    assert_eq!(
        summary.get("protocols").map(String::as_str),
        Some("TLSv1.2 TLSv1.3")
    );
    assert_eq!(
        summary.get("groups").map(String::as_str),
        Some("X25519MLKEM768:SecP256r1MLKEM768:SecP384r1MLKEM1024:X25519:secp256r1:secp384r1:secp521r1")
    );
    assert_eq!(summary.get("http2").map(String::as_str), Some("true"));

    let fallen_back = TlsPolicy::from_env_values(Some("SSLv3"), Some("bogus"), Some("maybe"));
    assert_eq!(fallen_back.warnings.len(), 3);
    assert!(fallen_back.warnings[0].starts_with("NGINX_SSL_PROTOCOLS is \"SSLv3\""));
    assert!(fallen_back.warnings[1].starts_with("NGINX_SSL_ECDH_CURVE contains"));
    assert!(fallen_back.warnings[2].starts_with("NGINX_HTTP2 is \"maybe\""));

    let resolver = Arc::new(SniCertResolver::new(HOST)?);
    let groupless = TlsPolicy {
        kx_groups: Vec::new(),
        ..TlsPolicy::default()
    };
    let refused = groupless.build_server_config(resolver.clone()).err();
    assert!(
        matches!(&refused, Some(TlsError::Rustls(message)) if message.contains("no kx groups")),
        "{refused:?}"
    );

    let http11 = TlsPolicy::from_env_values(None, None, Some("off"));
    let config = http11.build_server_config(resolver)?;
    assert_eq!(config.alpn_protocols, [b"http/1.1".to_vec()]);
    Ok(())
}

#[derive(Debug)]
struct AcceptAnyCertificate;

impl ServerCertVerifier for AcceptAnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ECDSA_NISTP256_SHA256]
    }
}

/// Moves what each side has to send to the other until both have shaken hands.
fn shake_hands(client: &mut ClientConnection, server: &mut ServerConnection) -> TestResult {
    for _ in 0..20 {
        let mut to_server = Vec::new();
        while client.wants_write() {
            client.write_tls(&mut to_server)?;
        }
        let mut reader = to_server.as_slice();
        while !reader.is_empty() {
            server.read_tls(&mut reader)?;
            server.process_new_packets()?;
        }
        let mut to_client = Vec::new();
        while server.wants_write() {
            server.write_tls(&mut to_client)?;
        }
        let mut reader = to_client.as_slice();
        while !reader.is_empty() {
            client.read_tls(&mut reader)?;
            client.process_new_packets()?;
        }
        if !client.is_handshaking() && !server.is_handshaking() {
            return Ok(());
        }
    }
    Err("the handshake did not finish".into())
}

/// The access log says "-" of a connection that has not shaken hands, and of one over TLS
/// 1.2 its version, cipher suite and group, as nginx's $ssl_protocol, $ssl_cipher and
/// $ssl_curve do.
#[test]
fn the_access_log_says_what_a_handshake_settled() -> TestResult {
    let resolver = Arc::new(SniCertResolver::new(HOST)?);
    let server_config = TlsPolicy::default().build_server_config(resolver)?;
    let fresh = ServerConnection::new(server_config.clone())?;
    let none = TlsAccessLogFields::from_server_connection(&fresh);
    assert_eq!(none, TlsAccessLogFields::plaintext());

    // The group is the client's first that the server takes, as with nginx's default
    // ssl_prefer_server_ciphers off.
    let provider = rustls::crypto::CryptoProvider {
        kx_groups: vec![rustls::crypto::aws_lc_rs::kx_group::X25519],
        ..rustls::crypto::aws_lc_rs::default_provider()
    };
    let client_config = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[&rustls::version::TLS12])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAnyCertificate))
        .with_no_client_auth();
    let mut client = ClientConnection::new(Arc::new(client_config), ServerName::try_from(HOST)?)?;
    let mut server = ServerConnection::new(server_config)?;
    shake_hands(&mut client, &mut server)?;
    let settled = TlsAccessLogFields::from_server_connection(&server);
    assert_eq!(settled.tls_proto, "TLSv1.2");
    assert!(
        settled.tls_cipher.starts_with("TLS_ECDHE_ECDSA_WITH_"),
        "{}",
        settled.tls_cipher
    );
    assert_eq!(settled.tls_group, "X25519");
    Ok(())
}

// ============================================================================
// PROXY protocol headers nginx refuses, and the rest of the listener plan
// ============================================================================

/// What nginx drops a connection for: a PROXY v1 line it cannot read, a v2 header cut short
/// or of another version, and TCP addresses cut short.
#[test]
fn proxy_headers_nginx_cannot_read_drop_the_connection() -> TestResult {
    let mut long = b"PROXY TCP4 ".to_vec();
    long.extend(vec![b'1'; 120]);
    long.extend(b"\r\n");
    let refused_v1: [&[u8]; 13] = [
        &long,
        b"PROXY TCP4 \xff\xfe 10.0.0.1 1 2\r\n",
        b"PROXY\r\n",
        b"PROXY TCP4 1.2.3.4 5.6.7.8 1\r\n",
        b"PROXY TCP4 1.2.3.4 5.6.7.8 x 443\r\n",
        b"PROXY TCP4 1.2.3.4 5.6.7.8 1 70000\r\n",
        b"PROXY TCP4 1.2.3.x 5.6.7.8 1 2\r\n",
        b"PROXY TCP4 1.2.3.4 5.6.7.x 1 2\r\n",
        b"PROXY TCP6 ::x ::1 1 2\r\n",
        b"PROXY TCP6 ::1 ::x 1 2\r\n",
        b"PROXY UDP4 1.2.3.4 5.6.7.8 1 2\r\n",
        b"PROXY TCP4 1.2.3.4 5.6.7.8 1 2",
        b"PROXY TCP4 1.2.3.4 5.6.7.8 1 2 3\r\n",
    ];
    for header in refused_v1 {
        let refused = parse_proxy_protocol(header);
        assert!(
            matches!(refused, Err(TlsError::ProxyProtocol(_))),
            "{:?}: {refused:?}",
            String::from_utf8_lossy(header)
        );
    }

    let inet = [198, 51, 100, 7, 10, 0, 0, 2, 0x30, 0x39, 0x01, 0xbb];
    let mut cut_payload = proxy_v2(0x21, 0x11, &inet);
    cut_payload.truncate(cut_payload.len() - 1);
    let refused_v2 = [
        PROXY_V2_SIGNATURE[..12]
            .iter()
            .chain(&[0x21, 0x11])
            .copied()
            .collect::<Vec<_>>(),
        proxy_v2(0x11, 0x11, &inet),
        cut_payload,
        proxy_v2(0x21, 0x11, &inet[..11]),
        proxy_v2(0x21, 0x21, &[0; 35]),
    ];
    for header in refused_v2 {
        let refused = parse_proxy_protocol(&header);
        assert!(
            matches!(refused, Err(TlsError::ProxyProtocol(_))),
            "{header:02x?}: {refused:?}"
        );
    }
    Ok(())
}

/// Ranges of every size, and the visitor named only by a trusted peer's header that names
/// one: no header, or one without an address, leaves the peer's own.
#[test]
fn trusted_ranges_name_the_visitor_only_when_a_header_does() -> TestResult {
    let everyone4 = CidrEntry::parse("0.0.0.0/0").ok_or("an IPv4 range")?;
    assert!(everyone4.contains(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 1))));
    assert!(!everyone4.contains(IpAddr::V6("2001:db8::1".parse()?)));
    let everyone6 = CidrEntry::parse("::/0").ok_or("an IPv6 range")?;
    assert!(everyone6.contains(IpAddr::V6("2001:db8::1".parse()?)));
    assert!(!everyone6.contains(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 1))));
    assert_eq!(CidrEntry::parse(""), None);
    assert_eq!(
        CidrEntry::parse(" 10.1.2.3 "),
        Some(CidrEntry::V4 {
            addr: Ipv4Addr::new(10, 1, 2, 3),
            prefix: 32
        })
    );
    assert_eq!(
        TrustedProxyAllowlist::parse_env(None),
        TrustedProxyAllowlist::default()
    );

    let allowlist = TrustedProxyAllowlist::parse_env(Some("10.0.0.0/8"));
    let peer = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5));
    assert_eq!(allowlist.resolve_client_ip(peer, None), peer);
    let unknown = ProxyProtocolHeader {
        version: ProxyProtocolVersion::V1,
        client_addr: None,
        server_addr: None,
        consumed_bytes: 15,
    };
    assert_eq!(allowlist.resolve_client_ip(peer, Some(&unknown)), peer);
    Ok(())
}

/// Without IPv6, or with NGINX_LISTEN_ADDRESS, each port listens once; HTTP/2 off leaves
/// the HTTPS port where it is.
#[test]
fn each_port_listens_once_without_ipv6_or_with_an_address() -> TestResult {
    let ipv4_only = ListenerTopology {
        explicit_bind_addr: None,
        enable_ipv6: false,
        otlp_grpc_enabled: true,
        ..ListenerTopology::default()
    };
    assert_eq!(
        listening(&ipv4_only, ListenerRole::Http),
        ["0.0.0.0:7849".parse::<SocketAddr>()?]
    );
    assert_eq!(
        listening(&ipv4_only, ListenerRole::Https),
        ["0.0.0.0:7850".parse::<SocketAddr>()?]
    );
    assert_eq!(
        listening(&ipv4_only, ListenerRole::OtlpGrpcH2c),
        ["0.0.0.0:4317".parse::<SocketAddr>()?]
    );
    let named = ListenerTopology {
        explicit_bind_addr: Some(IpAddr::V6(Ipv6Addr::LOCALHOST)),
        enable_ipv6: true,
        http2_enabled: false,
        ..ListenerTopology::default()
    };
    assert_eq!(
        listening(&named, ListenerRole::Https),
        ["[::1]:7850".parse::<SocketAddr>()?]
    );
    Ok(())
}

// ============================================================================
// Certificates as DER: what reads as one, and what does not
// ============================================================================

const OID_COUNTRY: &[u8] = &[0x55, 0x04, 0x06];
const OID_SUBJECT_ALT_NAME: &[u8] = &[0x55, 0x1d, 0x11];

fn extensions(list: &[Vec<u8>]) -> Vec<u8> {
    tlv(0xa3, &seq(list))
}

/// A subjectAltName extension: its OID, then what follows it, as written.
fn san_extension(after_oid: &[Vec<u8>]) -> Vec<u8> {
    let mut parts = vec![tlv(0x06, OID_SUBJECT_ALT_NAME)];
    parts.extend_from_slice(after_oid);
    seq(&parts)
}

fn certificate_error(der: &[u8]) -> String {
    match parse_x509_der(der) {
        Err(TlsError::Certificate(message)) => message,
        other => format!("not a certificate error: {other:?}"),
    }
}

/// DER that is no certificate, or a certificate missing a field it must have, is refused,
/// whatever the byte it goes wrong at.
#[test]
fn der_that_is_no_certificate_is_refused() -> TestResult {
    for (der, said) in [
        (vec![], "unexpected EOF in DER"),
        (vec![0x30], "unexpected EOF reading DER length"),
        (vec![0x30, 0x80], "invalid DER length"),
        (vec![0x30, 0x85, 1, 2, 3, 4, 5], "invalid DER length"),
        (vec![0x30, 0x82, 0x01], "invalid DER length"),
        (vec![0x30, 0x05, 0x01], "truncated DER value"),
        (
            tlv(0x31, &[]),
            "X.509 certificate must be a single DER SEQUENCE",
        ),
        (
            [Cert::new().der(), vec![0]].concat(),
            "X.509 certificate must be a single DER SEQUENCE",
        ),
        (
            seq(&[tlv(0x31, &[]), tlv(0x05, &[])]),
            "invalid TBSCertificate",
        ),
        (seq(&[Cert::new().tbs()]), "invalid TBSCertificate"),
    ] {
        assert_eq!(certificate_error(&der), said, "{der:02x?}");
    }

    let broken = [
        (
            Cert {
                serial: tlv(0x04, &[1]),
                ..Cert::new()
            },
            "missing serialNumber",
        ),
        (
            Cert {
                signature: tlv(0x06, OID_ECDSA_WITH_SHA256),
                ..Cert::new()
            },
            "missing signature algorithm",
        ),
        (
            Cert {
                issuer: tlv(0x31, &[]),
                ..Cert::new()
            },
            "missing issuer",
        ),
        (
            Cert {
                validity: tlv(0x31, &[]),
                ..Cert::new()
            },
            "missing validity",
        ),
        (
            Cert {
                subject: tlv(0x31, &[]),
                ..Cert::new()
            },
            "missing subject",
        ),
        (
            Cert {
                spki: tlv(0x31, &[]),
                ..Cert::new()
            },
            "missing subjectPublicKeyInfo",
        ),
        (
            Cert::with_validity(utc("251301000000Z"), utc("350101000000Z")),
            "invalid calendar date in certificate",
        ),
        (
            Cert::with_validity(tlv(0x04, b"250101000000Z"), utc("350101000000Z")),
            "invalid ASN.1 time tag 0x04 value '250101000000Z'",
        ),
        (
            Cert {
                validity: seq(&[utc("250101000000Z")]),
                ..Cert::new()
            },
            "unexpected EOF in DER",
        ),
    ];
    for (cert, said) in broken {
        assert_eq!(certificate_error(&cert.der()), said);
    }
    Ok(())
}

/// A version 1 certificate (no version field) reads; issuer and subject unique IDs are read
/// past; an extensions field that holds no list of extensions is read as none.
#[test]
fn optional_certificate_fields_are_read_past() -> TestResult {
    let v1 = parse_x509_der(
        &Cert {
            version: Vec::new(),
            ..Cert::new()
        }
        .der(),
    )?;
    assert_eq!(v1.subject_cn.as_deref(), Some("oneuptime.example.com"));
    assert_eq!(v1.issuer_display(), "Acme Corp");

    let unique_ids = Cert {
        rest: [tlv(0x81, &[0, 1]), tlv(0x82, &[0, 2])].concat(),
        ..Cert::new()
    };
    assert_eq!(parse_x509_der(&unique_ids.der())?.subject_cn, v1.subject_cn);

    let no_list = Cert {
        rest: tlv(0xa3, &tlv(0x31, &[])),
        ..Cert::new()
    };
    let read = parse_x509_der(&no_list.der())?;
    assert!(read.san_dns_names.is_empty() && read.san_ip_addrs.is_empty());
    assert_eq!(read.covered_names(), ["oneuptime.example.com"]);
    Ok(())
}

/// Subject alternative names are read from the extension whether it is marked critical or
/// not; names of other kinds, and names that are no name, are left out; an extension that
/// is not one is read past.
#[test]
fn subject_alternative_names_are_read_as_written() -> TestResult {
    let names = seq(&[
        tlv(0x82, b"a.example.com"),
        tlv(0x82, &[0xff, 0xfe]),
        tlv(0x87, &[192, 0, 2, 1]),
        tlv(0x87, &[1, 2, 3, 4, 5]),
        tlv(0x87, &Ipv6Addr::LOCALHOST.octets()),
        tlv(0x81, b"admin@example.com"),
        vec![0x82, 0x05, b'x'],
    ]);
    let cert = Cert {
        rest: extensions(&[
            tlv(0x04, &[]),
            seq(&[tlv(0x02, &[1]), tlv(0x04, &[])]),
            seq(&[tlv(0x06, &[0x55, 0x1d, 0x25]), tlv(0x04, &[])]),
            san_extension(&[tlv(0x04, &names)]),
            san_extension(&[
                tlv(0x01, &[0xff]),
                tlv(0x04, &seq(&[tlv(0x82, b"critical.example.com")])),
            ]),
            san_extension(&[tlv(0x01, &[0xff]), tlv(0x05, &[])]),
            san_extension(&[tlv(0x05, &[])]),
            san_extension(&[tlv(0x04, &tlv(0x31, &[]))]),
        ]),
        ..Cert::new()
    };
    let read = parse_x509_der(&cert.der())?;
    assert_eq!(
        read.san_dns_names,
        ["a.example.com", "critical.example.com"]
    );
    assert_eq!(
        read.san_ip_addrs,
        [
            IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)),
            IpAddr::V6(Ipv6Addr::LOCALHOST)
        ]
    );
    assert_eq!(
        read.covered_names(),
        ["a.example.com", "critical.example.com", "192.0.2.1", "::1"]
    );
    assert!(certificate_covers_host(&read, "192.0.2.1"));
    assert!(certificate_covers_host(&read, "[::1]"));
    assert!(!certificate_covers_host(&read, "192.0.2.2"));
    assert!(!certificate_covers_host(&read, "oneuptime.example.com"));
    Ok(())
}

/// An issuer's organization and common name are the first of each it names in UTF-8;
/// anything else in the name, readable or not, is read past.
#[test]
fn an_issuer_is_named_by_its_first_organization() -> TestResult {
    let set = tlv(
        0x31,
        &[
            tlv(0x04, &[]),
            seq(&[tlv(0x0c, b"no OID")]),
            seq(&[tlv(0x06, OID_ORGANIZATION)]),
            seq(&[tlv(0x06, OID_ORGANIZATION), tlv(0x0c, &[0xff])]),
            seq(&[tlv(0x06, OID_COUNTRY), tlv(0x13, b"US")]),
            seq(&[tlv(0x06, OID_ORGANIZATION), tlv(0x0c, b"First Org")]),
            seq(&[tlv(0x06, OID_ORGANIZATION), tlv(0x0c, b"Second Org")]),
            vec![0x30, 0x05],
        ]
        .concat(),
    );
    let issuer = tlv(
        0x30,
        &[tlv(0x30, &[]), set, vec![0x31, 0x05, 0x30]].concat(),
    );
    let read = parse_x509_der(
        &Cert {
            issuer,
            ..Cert::new()
        }
        .der(),
    )?;
    assert_eq!(read.issuer_org.as_deref(), Some("First Org"));
    assert_eq!(read.issuer_cn, None);
    assert_eq!(read.issuer_display(), "First Org");
    Ok(())
}

/// Names are matched as browsers match them: no name for an empty host, a wildcard of a
/// whole label above at least two, the host's leftmost label alone.
#[test]
fn hosts_are_matched_as_browsers_match_them() -> TestResult {
    let info = |dns: &[&str]| ParsedX509Info {
        not_before: Utc::now(),
        not_after: Utc::now(),
        issuer_org: None,
        issuer_cn: None,
        subject_cn: Some("cn.example.com".to_string()),
        san_dns_names: dns.iter().map(|name| name.to_string()).collect(),
        san_ip_addrs: Vec::new(),
    };
    let wildcard = info(&["*.example.com"]);
    assert!(!certificate_covers_host(&wildcard, "  "));
    assert!(certificate_covers_host(&wildcard, "status.example.com"));
    assert!(!certificate_covers_host(&wildcard, "fooexample.com"));
    assert!(!certificate_covers_host(&wildcard, "status.example.org"));
    assert!(!certificate_covers_host(&info(&["*.com"]), "example.com"));
    assert!(!certificate_covers_host(
        &info(&["*.*.example.com"]),
        "a.b.example.com"
    ));
    assert!(certificate_covers_host(&info(&[]), "CN.example.com"));

    assert_eq!(normalize_hostname("[::1"), "[::1");
    assert_eq!(normalize_hostname("2001:DB8::1"), "2001:db8::1");
    Ok(())
}

// ============================================================================
// PEM blocks, keys, and the certificates this ingress makes
// ============================================================================

/// The DER of the first PEM block in `text`.
fn first_der(text: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    match parse_pem_blocks(text).into_iter().next() {
        Some((_, Ok(der))) => Ok(der),
        Some((_, Err(error))) => Err(error.into()),
        None => Err("no PEM block".into()),
    }
}

/// A PEM block is read to its END line: a BEGIN line cut short, or no END line, ends the
/// blocks; a block whose base64 is not is unreadable.
#[test]
fn pem_blocks_are_read_to_their_end_line() -> TestResult {
    assert!(parse_pem_blocks("-----BEGIN CERTIFICATE").is_empty());
    assert!(parse_pem_blocks("-----BEGIN CERTIFICATE-----\nAAAA\n").is_empty());
    let blocks = parse_pem_blocks("-----BEGIN X-----\n!!\n-----END X-----\n");
    assert_eq!(blocks.len(), 1);
    assert!(
        matches!(&blocks[0], (label, Err(TlsError::Certificate(message)))
        if label == "X" && message.starts_with("invalid PEM base64: "))
    );
    Ok(())
}

/// The certificates this ingress makes for itself read back as made: a name for an empty
/// common name, no empty alternative names, times past 2049 and before 1950 as
/// GeneralizedTime, and lengths of every DER size.
#[test]
fn certificates_this_ingress_makes_read_back_as_made() -> TestResult {
    let start = Utc
        .with_ymd_and_hms(1949, 12, 31, 0, 0, 0)
        .single()
        .ok_or("a date")?;
    let end = Utc
        .with_ymd_and_hms(2051, 1, 1, 0, 0, 0)
        .single()
        .ok_or("a date")?;
    let nameless = generate_self_signed_with_window(" ", &["", " ", "[]"], start, end)?;
    let read = parse_x509_der(&first_der(&nameless.certificate_pem)?)?;
    assert_eq!(read.subject_cn.as_deref(), Some("localhost"));
    assert!(read.san_dns_names.is_empty() && read.san_ip_addrs.is_empty());
    assert_eq!((read.not_before, read.not_after), (start, end));
    assert_eq!(read.issuer_display(), "OneUptime");

    let long_name = format!("{}.example.com", "a".repeat(120));
    let many: Vec<String> = (0..300)
        .map(|i| format!("{i}.{}.example.com", "b".repeat(230)))
        .collect();
    let mut sans: Vec<&str> = vec!["[2001:db8::1]", long_name.as_str()];
    sans.extend(many.iter().map(String::as_str));
    let now = Utc::now();
    let large =
        generate_self_signed_with_window(&long_name, &sans, now, now + ChronoDuration::days(1))?;
    let read = parse_x509_der(&first_der(&large.certificate_pem)?)?;
    assert_eq!(read.subject_cn.as_deref(), Some(long_name.as_str()));
    assert_eq!(read.san_ip_addrs, [IpAddr::V6("2001:db8::1".parse()?)]);
    assert_eq!(read.san_dns_names.len(), 301);
    Ok(())
}

/// A key file may hold other blocks before the key, and an EC key in SEC1 form; keys of a
/// form rustls cannot sign with are unreadable.
#[test]
fn keys_are_read_in_the_forms_nginx_serves() -> TestResult {
    let now = Utc::now();
    let good = pair_for_days(now, 90)?;
    let check = |key: &str| {
        let validation =
            validate_own_cert_pem(&good.certificate_pem, key, HOST, "cert.pem", "key.pem", now);
        validation
            .findings
            .iter()
            .map(|f| f.id.clone())
            .collect::<Vec<_>>()
    };
    let bundled = format!("{}{}", good.certificate_pem, good.private_key_pem);
    assert_eq!(check(&bundled), ["own-certificate-valid"]);

    let pkcs8 = first_der(&good.private_key_pem)?;
    let key_pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &pkcs8)?;
    let sec1 = key_pair.private_key().as_der()?;
    let sec1_bytes: &[u8] = (*sec1).as_ref();
    assert_eq!(
        check(&pem("EC PRIVATE KEY", sec1_bytes)),
        ["own-certificate-valid"]
    );

    for label in ["EC PRIVATE KEY", "RSA PRIVATE KEY"] {
        assert_eq!(
            check(&pem(label, &[1, 2, 3])),
            ["own-certificate-key-unreadable"],
            "{label}"
        );
    }
    Ok(())
}

/// A certificate and key compile into what rustls serves only as a pair: other blocks among
/// the certificates are left out; a key of another certificate, or none, is refused.
#[test]
fn certificates_compile_only_with_their_own_key() -> TestResult {
    let now = Utc::now();
    let good = pair_for_days(now, 90)?;
    let other = pair_for_days(now, 90)?;
    let with_other_blocks = format!("{}{}", other.private_key_pem, good.certificate_pem);
    let compiled = compile_certified_key(&with_other_blocks, &good.private_key_pem)?;
    assert_eq!(compiled.cert.len(), 1);

    let refused = |certificate: &str, key: &str| match compile_certified_key(certificate, key) {
        Err(TlsError::Certificate(message)) => message,
        other => format!("not refused: {other:?}"),
    };
    assert_eq!(
        refused(&good.certificate_pem, &other.private_key_pem),
        "private key does not match leaf certificate"
    );
    assert_eq!(
        refused(&good.certificate_pem, ""),
        "private key invalid: own-certificate-no-key"
    );
    assert!(
        refused(&good.certificate_pem, &pem("EC PRIVATE KEY", &[1, 2, 3]))
            .starts_with("unsupported private key: ")
    );
    assert!(refused(
        "-----BEGIN CERTIFICATE-----\n!!\n-----END CERTIFICATE-----\n",
        &good.private_key_pem
    )
    .starts_with("invalid PEM base64: "));
    assert_eq!(
        refused("", &good.private_key_pem),
        "no PEM certificate blocks found"
    );
    Ok(())
}

// ============================================================================
// Certificates from the app, by name and precedence
// ============================================================================

fn record(domain: &str, source: CertificateSource, pair: &CertificatePairPem) -> NdjsonCertRecord {
    NdjsonCertRecord {
        domain: domain.to_string(),
        certificate: pair.certificate_pem.clone(),
        private_key: pair.private_key_pem.clone(),
        source,
        is_account_key: false,
    }
}

/// A customer's certificate for a domain wins over the ACME one, whichever comes first;
/// records that cannot be served are left out of a batch, which marks the first sync done.
#[test]
fn a_customers_certificate_wins_over_acmes_for_its_domain() -> TestResult {
    let now = Utc::now();
    let resolver = SniCertResolver::new("")?;
    assert_eq!(resolver.primary_host(), "localhost");
    let debug = format!("{resolver:?}");
    assert!(debug.contains("primary_host: \"localhost\""), "{debug}");
    assert!(!resolver.readiness().has_completed_first_sync());

    let customer = pair(&["status.example.com"], now, now + ChronoDuration::days(90))?;
    let acme = pair(&["status.example.com"], now, now + ChronoDuration::days(90))?;
    assert!(resolver.upsert_domain_cert(
        "Status.Example.com ",
        CertificateSource::DashboardDomain,
        &customer.certificate_pem,
        &customer.private_key_pem
    )?);
    assert!(!resolver.upsert_domain_cert(
        "status.example.com",
        CertificateSource::AcmeCertificate,
        &acme.certificate_pem,
        &acme.private_key_pem
    )?);
    let served = resolver.resolve_for_host(Some("status.example.com"));
    assert_eq!(
        served.cert[0].as_ref(),
        first_der(&customer.certificate_pem)?.as_slice()
    );

    let mut account_key = record(
        "account.example.com",
        CertificateSource::AcmeCertificate,
        &acme,
    );
    account_key.is_account_key = true;
    let mut unservable = record("broken.example.com", CertificateSource::FormDomain, &acme);
    unservable.private_key = customer.private_key_pem.clone();
    let applied = resolver.apply_ndjson_records(&[
        account_key,
        record("Not A Domain", CertificateSource::FormDomain, &acme),
        unservable,
        record("form.example.com", CertificateSource::FormDomain, &customer),
        record(
            "form.example.com",
            CertificateSource::StatusPageDomain,
            &acme,
        ),
    ]);
    assert_eq!(applied, 1);
    assert!(resolver.readiness().has_completed_first_sync());
    let served = resolver.resolve_for_host(Some("form.example.com"));
    assert_eq!(
        served.cert[0].as_ref(),
        first_der(&customer.certificate_pem)?.as_slice()
    );
    Ok(())
}

/// The feed's records: blank lines are none, and a record that names no source is an ACME
/// certificate's.
#[test]
fn feed_records_without_a_source_are_acme_certificates() -> TestResult {
    let records = parse_certificate_ndjson(
        "\n   \n{\"domain\":\"a.example.com\",\"certificate\":\"c\",\"privateKey\":\"k\"}\n",
    );
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].source, CertificateSource::AcmeCertificate);
    assert!(!records[0].is_account_key);

    let readiness = IngressReadiness::default();
    assert!(readiness.is_live());
    assert!(!readiness.has_completed_first_sync());
    Ok(())
}

// ============================================================================
// The certificate feed and ACME, against what their servers answer
// ============================================================================

const FEED_LINE: &str =
    "{\"domain\":\"a.example.com\",\"certificate\":\"c\",\"privateKey\":\"k\"}\n";

/// Serves `app` on a loopback port of its own, for as long as the test runs.
async fn serve(app: Router) -> Result<String, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok(format!("http://{address}"))
}

/// The feed is refused with the shipped cluster secret, and says so when the app cannot
/// be reached or its answer read; an answer without an ETag gets the SHA-256 of its body.
#[tokio::test]
async fn the_certificate_feed_says_why_it_failed() -> TestResult {
    let base = serve(
        Router::new()
            .route("/feed", get(|| async { FEED_LINE }))
            .route(
                "/garbled",
                get(|| async { ([(http::header::CONTENT_ENCODING, "gzip")], "not gzip") }),
            ),
    )
    .await?;
    let secret = "a-cluster-secret-of-this-install-0123456789";
    let timeout = Duration::from_secs(5);

    let shipped = fetch_certificates_ndjson(&format!("{base}/feed"), "", None, timeout).await;
    assert!(matches!(shipped, Err(TlsError::Sync(_))), "{shipped:?}");

    let fetched =
        fetch_certificates_ndjson(&format!("{base}/feed"), secret, Some(""), timeout).await?;
    let etag = format!("\"{}\"", hex::encode(Sha256::digest(FEED_LINE.as_bytes())));
    match fetched {
        CertificateSyncResult::Updated { etag: got, records } => {
            assert_eq!(got, etag);
            assert_eq!(records.len(), 1);
        }
        CertificateSyncResult::NotModified => return Err("expected records".into()),
    }

    let garbled =
        fetch_certificates_ndjson(&format!("{base}/garbled"), secret, None, timeout).await;
    assert!(matches!(garbled, Err(TlsError::Sync(_))), "{garbled:?}");

    let closed = TcpListener::bind("127.0.0.1:0").await?;
    let nobody = format!("http://{}/feed", closed.local_addr()?);
    drop(closed);
    let refused = fetch_certificates_ndjson(&nobody, secret, None, timeout).await;
    assert!(matches!(refused, Err(TlsError::Sync(_))), "{refused:?}");
    Ok(())
}

/// The DNS providers' defaults are the providers' own APIs; Cloudflare's answer without a
/// record ID is an error, not a record.
#[tokio::test]
async fn dns_providers_default_to_their_apis_and_need_a_record_id() -> TestResult {
    let cloudflare = CloudflareDns01Provider::new("zone", "token", None)?;
    assert!(
        format!("{cloudflare:?}").contains("api_base: \"https://api.cloudflare.com/client/v4\"")
    );
    let route53 = Route53Dns01Provider::new("Z1", "AKID", "SECRET", None)?;
    assert!(format!("{route53:?}").contains("endpoint_base: \"https://route53.amazonaws.com\""));

    let base = serve(Router::new().route(
        "/cf/zones/{zone}/dns_records",
        post(|| async { Json(serde_json::json!({ "result": {} })) }),
    ))
    .await?;
    let without_id = CloudflareDns01Provider::new("zone", "token", Some(format!("{base}/cf")))?;
    let created = without_id.create_txt_record("a.example.com", "txt").await;
    assert!(
        matches!(&created, Err(TlsError::Acme(message)) if message == "Cloudflare response missing result.id"),
        "{created:?}"
    );
    Ok(())
}

/// A domain is ordered again only after the 15-minute window; at Let's Encrypt, the 301st
/// order in 3 hours waits until the first is 3 hours old; elsewhere there is no budget.
#[tokio::test]
async fn acme_orders_wait_out_the_cooldown_and_lets_encrypts_budget() -> TestResult {
    let lock = Arc::new(LocalCacheBackend::new(4096));
    let acme = AcmeClient::new(
        AcmeConfig::default(),
        AcmeChallengeStore::new(),
        lock.clone(),
        None,
    )?;
    let debug = format!("{acme:?}");
    assert!(debug.contains("uses_le_budget: true"), "{debug}");
    assert!(debug.contains("has_dns_provider: false"), "{debug}");
    assert_eq!(acme.build_eab_jws("{}")?, None);
    let no_provider = acme
        .run_dns01_lifecycle("a.example.com", "key-authorization")
        .await;
    assert!(
        matches!(&no_provider, Err(TlsError::Acme(message)) if message == "no ACME DNS-01 provider configured"),
        "{no_provider:?}"
    );

    let t0 = Instant::now();
    let order = |domain: String, at: Instant| {
        let acme = &acme;
        let lock = lock.clone();
        async move {
            let (decision, lease) = acme.try_begin_order(&domain, at).await?;
            if let Some(lease) = lease {
                lock.release(&lease).await?;
            }
            Ok::<_, Box<dyn std::error::Error>>(decision)
        }
    };
    assert_eq!(
        order("a.example.com".into(), t0).await?,
        AcmeOrderDecision::Proceed
    );
    let window = ACME_ON_DEMAND_WINDOW;
    assert_eq!(
        order("a.example.com".into(), t0 + window - Duration::from_secs(1)).await?,
        AcmeOrderDecision::InCooldownWindow
    );
    let later = t0 + window;
    assert_eq!(
        order("a.example.com".into(), later).await?,
        AcmeOrderDecision::Proceed
    );
    for i in 2..LETS_ENCRYPT_ORDER_BUDGET {
        assert_eq!(
            order(format!("d{i}.example.com"), later).await?,
            AcmeOrderDecision::Proceed
        );
    }
    assert_eq!(
        order("late.example.com".into(), later).await?,
        AcmeOrderDecision::BudgetExhausted
    );
    assert_eq!(
        order("late.example.com".into(), t0 + LETS_ENCRYPT_ORDER_WINDOW).await?,
        AcmeOrderDecision::Proceed
    );

    let elsewhere = AcmeClient::new(
        AcmeConfig {
            directory_url: "https://acme.example.org/directory".to_string(),
            ..AcmeConfig::default()
        },
        AcmeChallengeStore::new(),
        Arc::new(LocalCacheBackend::new(16)),
        None,
    )?;
    assert!(!elsewhere.config().uses_lets_encrypt_budget());
    let (decision, _) = elsewhere.try_begin_order("a.example.com", t0).await?;
    assert_eq!(decision, AcmeOrderDecision::Proceed);

    Ok(())
}

/// An ACME server's settings an order could not be placed with say what to change.
#[test]
fn acme_settings_that_order_nothing_say_what_to_change() -> TestResult {
    let set = |directory_url: &str, kid: Option<&str>, hmac_key: Option<&str>| AcmeConfig {
        directory_url: directory_url.to_string(),
        contact_email: None,
        eab_kid: kid.map(ToString::to_string),
        eab_hmac_key: hmac_key.map(ToString::to_string),
    };
    let own = "https://ca.example.internal/acme/acme/directory";
    for (config, sentence) in [
        (
            set("not a url", None, None),
            "ACME_DIRECTORY_URL is \"not a url\", which is not a URL. Set it to the directory URL of your ACME server, such as https://ca.example.internal/acme/acme/directory, or leave it empty to order from Let's Encrypt.",
        ),
        (
            set("http://ca.example.internal/directory", None, None),
            "ACME_DIRECTORY_URL is \"http://ca.example.internal/directory\": an ACME server is asked over HTTPS alone. Set it to its https:// directory URL.",
        ),
        (
            set(own, Some("kid-1"), Some(" ")),
            "ACME_EAB_KID is set, and ACME_EAB_HMAC_KEY is empty: set the external account binding's HMAC key too, as your ACME server gives it, or clear ACME_EAB_KID.",
        ),
        (
            set(own, None, Some("aG1hYw")),
            "ACME_EAB_HMAC_KEY is set, and ACME_EAB_KID is empty: set the external account binding's key ID too, as your ACME server gives it, or clear ACME_EAB_HMAC_KEY.",
        ),
    ] {
        let refused = config.validate();
        assert!(
            matches!(&refused, Err(TlsError::Acme(message)) if message == sentence),
            "{refused:?}"
        );
    }
    assert_eq!(
        set(own, Some("kid-1"), Some("aG1hYw")).validate()?.as_str(),
        own
    );
    Ok(())
}

/// An own certificate that does not validate is not installed: the one served stays.
#[test]
fn an_invalid_own_certificate_never_replaces_a_valid_one() -> TestResult {
    let now = Utc::now();
    let resolver = SniCertResolver::new(HOST)?;
    let own = pair_for_days(now, 90)?;
    let installed = resolver.install_own_cert_pem(&own.certificate_pem, &own.private_key_pem, now);
    let own_key = installed
        .certified_key
        .ok_or("the own certificate is valid")?;

    let expired = pair(
        &[HOST],
        now - ChronoDuration::days(30),
        now - ChronoDuration::days(1),
    )?;
    let refused =
        resolver.install_own_cert_pem(&expired.certificate_pem, &expired.private_key_pem, now);
    assert!(refused.has_finding("own-certificate-expired"));
    assert!(refused.certified_key.is_none());
    assert!(resolver.has_own_cert());
    assert!(Arc::ptr_eq(&resolver.resolve_for_host(None), &own_key));
    Ok(())
}

/// A customer's certificate replaces the one before it from a source of the same or lower
/// precedence.
#[test]
fn a_certificate_replaces_one_of_the_same_or_lower_precedence() -> TestResult {
    let now = Utc::now();
    let resolver = SniCertResolver::new(HOST)?;
    let first = pair(&["shop.example.com"], now, now + ChronoDuration::days(90))?;
    let second = pair(&["shop.example.com"], now, now + ChronoDuration::days(90))?;
    let third = pair(&["shop.example.com"], now, now + ChronoDuration::days(90))?;
    for (source, issued) in [
        (CertificateSource::StatusPageDomain, &first),
        (CertificateSource::StatusPageDomain, &second),
        (CertificateSource::FormDomain, &third),
    ] {
        assert!(resolver.upsert_domain_cert(
            "shop.example.com",
            source,
            &issued.certificate_pem,
            &issued.private_key_pem
        )?);
        let served = resolver.resolve_for_host(Some("shop.example.com"));
        assert_eq!(
            served.cert[0].as_ref(),
            first_der(&issued.certificate_pem)?.as_slice()
        );
    }
    Ok(())
}

/// A DNS-01 provider that answers as told, and counts what it was asked to delete.
#[derive(Debug, Default)]
struct RecordingDnsProvider {
    deleted: parking_lot::Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl Dns01Provider for RecordingDnsProvider {
    async fn create_txt_record(&self, domain: &str, txt_value: &str) -> Result<String, TlsError> {
        Ok(format!("{domain}={txt_value}"))
    }

    async fn verify_txt_record(&self, _domain: &str, _txt_value: &str) -> Result<bool, TlsError> {
        Ok(true)
    }

    async fn delete_txt_record(&self, _domain: &str, record_id: &str) -> Result<(), TlsError> {
        self.deleted.lock().push(record_id.to_string());
        Ok(())
    }
}

/// An order is refused for a name that is none, and waits for a peer holding the domain's
/// lock; the DNS-01 record is created, checked and deleted again.
#[tokio::test]
async fn acme_orders_need_a_domain_and_its_lock() -> TestResult {
    let lock = Arc::new(LocalCacheBackend::new(64));
    let provider = Arc::new(RecordingDnsProvider::default());
    let acme = AcmeClient::new(
        AcmeConfig::default(),
        AcmeChallengeStore::new(),
        lock.clone(),
        Some(provider.clone()),
    )?;
    let now = Instant::now();
    assert!(matches!(
        acme.try_begin_order("not a domain!", now).await,
        Err(TlsError::Acme(message)) if message == "invalid ACME domain 'not a domain!'"
    ));
    let peer = lock
        .acquire("acme:order:held.example.com", Duration::from_secs(60))
        .await?
        .ok_or("the peer's lease")?;
    let (decision, lease) = acme.try_begin_order("held.example.com", now).await?;
    assert_eq!(decision, AcmeOrderDecision::LockedByPeer);
    assert!(lease.is_none());
    lock.release(&peer).await?;

    assert!(
        acme.run_dns01_lifecycle("a.example.com", "key-authorization")
            .await?
    );
    let txt = ou_frontend_host::tls::acme_dns01_txt_value("key-authorization");
    assert_eq!(*provider.deleted.lock(), [format!("a.example.com={txt}")]);
    Ok(())
}
