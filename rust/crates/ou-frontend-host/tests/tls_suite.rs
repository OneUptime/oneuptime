//! `ou_frontend_host::tls`, held to what the Nginx container it replaces does: the settings
//! as `envsubst-on-templates.sh` reads them, your own certificate as `HostCertificate.js`
//! checks it, and the listeners, PROXY protocol and certificates as nginx serves them.

use ou_frontend_host::tls::TlsPolicy;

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
