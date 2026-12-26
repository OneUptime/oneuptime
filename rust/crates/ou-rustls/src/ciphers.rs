//! The ciphers of a connection, by the names OpenSSL has for them.

use rustls::SupportedCipherSuite;

/// Filters rustls cipher suites using an OpenSSL or IANA cipher list string.
pub(crate) fn chosen(
    available: &[SupportedCipherSuite],
    spec: &str,
) -> Result<Vec<SupportedCipherSuite>, String> {
    let tokens: Vec<&str> = spec
        .split([':', ',', ' '])
        .map(str::trim)
        .filter(|tok| !tok.is_empty())
        .collect();
    if tokens.is_empty() {
        return Err("no cipher match".to_string());
    }

    let has_positive = tokens
        .iter()
        .any(|tok| !tok.starts_with('!') && !tok.starts_with('-') && !tok.starts_with('+'));
    let mut selected: Vec<SupportedCipherSuite> = if has_positive {
        Vec::new()
    } else {
        available.to_vec()
    };
    let mut banned: Vec<rustls::CipherSuite> = Vec::new();

    for token in tokens {
        if let Some(rest) = token.strip_prefix('!') {
            for suite in available {
                if cipher_matches(*suite, rest) {
                    if !banned.contains(&suite.suite()) {
                        banned.push(suite.suite());
                    }
                    selected.retain(|s| s.suite() != suite.suite());
                }
            }
        } else if let Some(rest) = token.strip_prefix('-') {
            selected.retain(|s| !cipher_matches(*s, rest));
        } else if let Some(rest) = token.strip_prefix('+') {
            let mut moved = Vec::new();
            selected.retain(|s| {
                if cipher_matches(*s, rest) {
                    moved.push(*s);
                    false
                } else {
                    true
                }
            });
            selected.extend(moved);
        } else {
            for suite in available {
                if !banned.contains(&suite.suite())
                    && cipher_matches(*suite, token)
                    && !selected.iter().any(|s| s.suite() == suite.suite())
                {
                    selected.push(*suite);
                }
            }
        }
    }

    if selected.is_empty() {
        return Err("no cipher match".to_string());
    }
    Ok(selected)
}

/// Returns whether a rustls cipher suite matches an OpenSSL/IANA cipher token.
fn cipher_matches(suite: SupportedCipherSuite, token: &str) -> bool {
    let upper = token.to_ascii_uppercase();
    let iana = format!("{:?}", suite.suite()).to_ascii_uppercase();
    let openssl = openssl_cipher_name(suite.suite());
    let is_tls13 = iana.starts_with("TLS13_");

    if upper == iana || upper == openssl {
        return true;
    }
    // Accept standard TLS 1.3 IANA name `TLS_AES_*` / `TLS_CHACHA20_*` for `TLS13_*`.
    if is_tls13
        && iana
            .strip_prefix("TLS13_")
            .is_some_and(|rest| format!("TLS_{rest}") == upper)
    {
        return true;
    }
    match upper.as_str() {
        "ALL" | "DEFAULT" | "HIGH" | "COMPLEMENTOFDEFAULT" => true,
        "TLSV1.3" | "TLS13" => is_tls13,
        "TLSV1.2" | "TLS12" => !is_tls13,
        "ECDHE" | "KECDHE" => !is_tls13 && iana.contains("ECDHE"),
        "RSA" | "ARSA" => iana.contains("_RSA_"),
        "ECDSA" | "AECDSA" => iana.contains("_ECDSA_"),
        "AES" | "AESGCM" => iana.contains("AES_") && iana.contains("GCM"),
        "AES128" => iana.contains("AES_128"),
        "AES256" => iana.contains("AES_256"),
        "CHACHA20" => iana.contains("CHACHA20"),
        "SHA256" => iana.ends_with("SHA256"),
        "SHA384" => iana.ends_with("SHA384"),
        _ => false,
    }
}

/// Maps rustls's `CipherSuite` variants to OpenSSL's cipher suite names.
fn openssl_cipher_name(suite: rustls::CipherSuite) -> &'static str {
    match suite {
        rustls::CipherSuite::TLS13_AES_256_GCM_SHA384 => "TLS_AES_256_GCM_SHA384",
        rustls::CipherSuite::TLS13_AES_128_GCM_SHA256 => "TLS_AES_128_GCM_SHA256",
        rustls::CipherSuite::TLS13_CHACHA20_POLY1305_SHA256 => "TLS_CHACHA20_POLY1305_SHA256",
        rustls::CipherSuite::TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384 => {
            "ECDHE-ECDSA-AES256-GCM-SHA384"
        }
        rustls::CipherSuite::TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256 => {
            "ECDHE-ECDSA-AES128-GCM-SHA256"
        }
        rustls::CipherSuite::TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256 => {
            "ECDHE-ECDSA-CHACHA20-POLY1305"
        }
        rustls::CipherSuite::TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384 => "ECDHE-RSA-AES256-GCM-SHA384",
        rustls::CipherSuite::TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256 => "ECDHE-RSA-AES128-GCM-SHA256",
        rustls::CipherSuite::TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256 => {
            "ECDHE-RSA-CHACHA20-POLY1305"
        }
        _ => "",
    }
}
