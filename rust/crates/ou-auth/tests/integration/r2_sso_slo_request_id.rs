//! The ID of a LogoutRequest OneUptime sends, as Node's `SamlSingleLogout`
//! makes and checks it: a server of either kind that shares the signing key
//! knows the other's request as its own, so the identity provider's answer
//! is taken whichever server it reaches.

use chrono::{DateTime, Duration, Utc};
use ou_auth::saml::{SamlSigningKey, SamlSingleLogout};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The key's PEM text: the MAC hashes it as it is, so a short stand-in
/// serves (a real key is no fixture to keep in the repository).
const KEY_PEM: &str = "-----BEGIN PRIVATE KEY-----\nTUFDLWtleS10ZXh0\n-----END PRIVATE KEY-----\n";

/// IDs Node's `SamlSingleLogout.createRequestId` made with `KEY_PEM` at
/// 2026-12-12T10:00:00.250Z (run under ts-node), for a project's provider
/// named in upper case and a global one.
const NODE_PROJECT_REQUEST_ID: &str =
    "_904d5745bf5589326e822ec800006b1d1d78bc0a5a418d2fa5e078eaa237aa2c8f5b";
const PROJECT_PROVIDER: &str = "0A1B2C3D-4E5F-4A6B-8C7D-9E0F1A2B3C4D";
const NODE_GLOBAL_REQUEST_ID: &str =
    "_9669426b9ace0dd3060b6dfb00006b1d1d78c13619bef82863d9e9eedcfa9cbb7a6b";
const GLOBAL_PROVIDER: &str = "5f0c1d2e-3a4b-4c5d-8e6f-7a8b9c0d1e2f";

fn key(pem: &str) -> SamlSigningKey {
    SamlSigningKey {
        private_key_pem: pem.to_string(),
        private_key_pkcs8_der: Vec::new(),
        certificate_pem: String::new(),
    }
}

fn minted_at() -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
    Ok(DateTime::parse_from_rfc3339("2026-12-12T10:00:00.250Z")?.with_timezone(&Utc))
}

#[test]
fn a_request_id_node_made_is_known_as_our_own() -> TestResult {
    let now = minted_at()?;
    let own = |id: &str, provider_type: &str, provider_id: &str, pem: &str, at| {
        SamlSingleLogout::is_own_request_id(Some(id), provider_type, provider_id, &key(pem), at)
    };
    // The provider's ID is taken in lower case, as Node takes it.
    for provider_id in [PROJECT_PROVIDER, &PROJECT_PROVIDER.to_lowercase()] {
        assert!(own(
            NODE_PROJECT_REQUEST_ID,
            "ProjectSSO",
            provider_id,
            KEY_PEM,
            now
        ));
    }
    assert!(own(
        NODE_GLOBAL_REQUEST_ID,
        "GlobalSSO",
        GLOBAL_PROVIDER,
        KEY_PEM,
        now
    ));

    // Not another provider's, another kind's, or another key's: the key is
    // the PEM text itself, down to its last line break.
    assert!(!own(
        NODE_PROJECT_REQUEST_ID,
        "ProjectSSO",
        GLOBAL_PROVIDER,
        KEY_PEM,
        now
    ));
    assert!(!own(
        NODE_GLOBAL_REQUEST_ID,
        "ProjectSSO",
        GLOBAL_PROVIDER,
        KEY_PEM,
        now
    ));
    assert!(!own(
        NODE_GLOBAL_REQUEST_ID,
        "GlobalSSO",
        GLOBAL_PROVIDER,
        KEY_PEM.trim_end(),
        now
    ));

    // Ten minutes it is waited for, and three more for the clocks.
    let last = now + Duration::seconds(600 + 180) - Duration::milliseconds(251);
    assert!(own(
        NODE_GLOBAL_REQUEST_ID,
        "GlobalSSO",
        GLOBAL_PROVIDER,
        KEY_PEM,
        last
    ));
    let late = last + Duration::milliseconds(1);
    assert!(!own(
        NODE_GLOBAL_REQUEST_ID,
        "GlobalSSO",
        GLOBAL_PROVIDER,
        KEY_PEM,
        late
    ));
    Ok(())
}

#[test]
fn a_request_id_we_make_has_nodes_shape() -> TestResult {
    let now = minted_at()?;
    let signing_key = key(KEY_PEM);
    let id = SamlSingleLogout::create_request_id("ProjectSSO", PROJECT_PROVIDER, &signing_key, now);
    assert_eq!(id.len(), 69);
    // The same end as Node's, made at the same time.
    assert_eq!(id.get(25..37), NODE_PROJECT_REQUEST_ID.get(25..37));
    let lower = PROJECT_PROVIDER.to_lowercase();
    assert!(SamlSingleLogout::is_own_request_id(
        Some(&id),
        "ProjectSSO",
        &lower,
        &signing_key,
        now
    ));
    Ok(())
}

#[test]
fn the_signing_key_is_kept_as_nodes_pem() -> TestResult {
    let generated = SamlSigningKey::generate("oneuptime.example.com")?;
    let pem = &generated.private_key_pem;
    let lines: Vec<&str> = pem.lines().collect();
    assert_eq!(lines.first(), Some(&"-----BEGIN PRIVATE KEY-----"));
    assert_eq!(lines.last(), Some(&"-----END PRIVATE KEY-----"));
    assert!(pem.ends_with("-----\n"));
    let body = lines.get(1..lines.len() - 1).ok_or("body")?;
    assert!(body.iter().rev().skip(1).all(|line| line.len() == 64));
    assert!(body
        .last()
        .is_some_and(|line| !line.is_empty() && line.len() <= 64));

    // Node's key, read back: the same key, and its text kept as given.
    let read = SamlSigningKey::from_pem(pem, &generated.certificate_pem)?;
    assert_eq!(read.private_key_pkcs8_der, generated.private_key_pkcs8_der);
    assert_eq!(&read.private_key_pem, pem);
    assert_eq!(read.certificate_pem, generated.certificate_pem);
    let windows_lines = pem.replace('\n', "\r\n");
    let read = SamlSigningKey::from_pem(&windows_lines, "")?;
    assert_eq!(read.private_key_pem, windows_lines);
    assert_eq!(read.private_key_pkcs8_der, generated.private_key_pkcs8_der);

    // Not a PKCS#8 PEM, not base64, not an RSA key.
    let not_a_key = [
        "",
        pem.trim_start_matches("-----BEGIN PRIVATE KEY-----"),
        pem.trim_end().trim_end_matches("-----END PRIVATE KEY-----"),
        "-----BEGIN PRIVATE KEY-----\n%%%%\n-----END PRIVATE KEY-----\n",
        "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n",
    ];
    for text in not_a_key {
        assert!(SamlSigningKey::from_pem(text, "").is_err());
    }
    Ok(())
}
