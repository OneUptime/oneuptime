//! What a log line or a panic message carries of a configured verifier is safe to
//! read: printing one never shows the secret it checks requests with.

use ou_security::*;
use std::sync::Arc;

/// A secret no output should contain.
const SECRET: &str = "never-print-this-secret-4f7d1c";

#[test]
fn no_verifier_prints_its_secret() {
    let store = Arc::new(InMemoryRateLimitStore::new());
    let printed = [
        format!(
            "{:?}",
            ClusterKeyAuthorization::new(
                Some(SECRET.to_string()),
                SECRET,
                Arc::new(WrongClusterKeyLimit::new(store.clone())),
                ClientIpResolver::new(0),
            )
        ),
        format!(
            "{:?}",
            SlackAuthorization::new(Some(SECRET.to_string()), store)
        ),
        format!("{:?}", CaptchaVerifier::new(true, Some(SECRET.to_string()))),
    ];
    for line in &printed {
        assert!(!line.contains(SECRET), "{line}");
    }
    assert_eq!(
        printed,
        [
            "ClusterKeyAuthorization { ip_resolver: ClientIpResolver { trusted_proxy_hops: 0 }, .. }",
            "SlackAuthorization { has_signing_secret: true, .. }",
            "CaptchaVerifier { enabled: true, has_secret_key: true, verify_url: \"https://hcaptcha.com/siteverify\", timeout: 5s }",
        ]
    );
}
