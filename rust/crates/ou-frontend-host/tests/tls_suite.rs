//! `ou_frontend_host::tls`, held to what the Nginx container it replaces does: the settings
//! as `envsubst-on-templates.sh` reads them, your own certificate as `HostCertificate.js`
//! checks it, and the listeners, PROXY protocol and certificates as nginx serves them.

use ou_frontend_host::tls::{TlsPolicy, TlsProtocolPolicy};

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
