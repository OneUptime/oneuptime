//! `ou_frontend_host::tls`, held to what the Nginx container it replaces does: the settings
//! as `envsubst-on-templates.sh` reads them, your own certificate as `HostCertificate.js`
//! checks it, and the listeners, PROXY protocol and certificates as nginx serves them.

use ou_frontend_host::tls::{
    generate_self_signed_with_window, parse_proxy_protocol, parse_ssl_ecdh_curve, parse_x509_der,
    validate_own_cert_files, validate_own_cert_pem, CertFindingLevel, CertificatePairPem,
    CertificateSource, CidrEntry, KeyExchangeGroup, ListenerRole, ListenerTopology,
    OwnCertValidation, ProxyProtocolVersion, SniCertResolver, TlsError, TlsPolicy,
    TlsProtocolPolicy, TrustedProxyAllowlist,
};

use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use tempfile::tempdir;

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
