//! `ou_frontend_host::tls`, held to what the Nginx container it replaces does: the settings
//! as `envsubst-on-templates.sh` reads them, your own certificate as `HostCertificate.js`
//! checks it, and the listeners, PROXY protocol and certificates as nginx serves them.

use ou_frontend_host::tls::{
    parse_ssl_ecdh_curve, parse_x509_der, validate_own_cert_files, KeyExchangeGroup, TlsPolicy,
    TlsProtocolPolicy,
};

use chrono::Utc;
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
