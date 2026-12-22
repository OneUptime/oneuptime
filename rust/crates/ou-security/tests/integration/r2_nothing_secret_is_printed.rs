//! What a log line or a panic message carries of a configured verifier is safe to
//! read: printing one never shows the secret it checks requests with.

use ou_security::*;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A secret no output should contain.
const SECRET: &str = "never-print-this-secret-4f7d1c";

#[derive(Debug)]
struct NoBlocks;

#[async_trait::async_trait]
impl McpDelegationPolicyCheck for NoBlocks {
    async fn is_user_blocked(&self, _user_id: &str) -> bool {
        false
    }
    async fn is_project_blocked(&self, _project_id: &str) -> bool {
        false
    }
    async fn is_project_member(&self, _user_id: &str, _project_id: &str) -> bool {
        true
    }
}

#[test]
fn no_verifier_prints_its_secret() -> TestResult {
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
            McpDelegationAuthorization::new(true, SECRET, Arc::new(NoBlocks))
        ),
        format!(
            "{:?}",
            SlackAuthorization::new(Some(SECRET.to_string()), store)
        ),
        format!("{:?}", WhatsAppAuthorization::new(Some(SECRET.to_string()))),
        format!("{:?}", CaptchaVerifier::new(true, Some(SECRET.to_string()))),
    ];
    for line in &printed {
        assert!(!line.contains(SECRET), "{line}");
    }
    assert_eq!(
        printed,
        [
            "ClusterKeyAuthorization { has_configured_secret: true, ip_resolver: ClientIpResolver { trusted_proxy_hops: 0 }, .. }",
            "McpDelegationAuthorization { enabled: true, .. }",
            "SlackAuthorization { has_signing_secret: true, .. }",
            "WhatsAppAuthorization { has_app_secret: true }",
            "CaptchaVerifier { enabled: true, has_secret_key: true, verify_url: \"https://hcaptcha.com/siteverify\", timeout: 5s }",
        ]
    );
    Ok(())
}
