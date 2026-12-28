//! The addresses a person types in a form, held when the form is saved to what the server may
//! reach (`DataSourceEgressGuard.assertUrlAllowed`), so an address the server may not call is
//! said on the form rather than on every poll or send. The server's policy is read each time, as
//! Node's `shouldBlockPrivateAddresses` reads it: private networks are kept off where
//! `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` says so, and on a server that bills its projects.

use ou_config::EnvSource;
use ou_notifications::smtp_egress::{
    allowed_addresses, EgressPolicy, HostResolver, SystemResolver,
};
use std::fmt;
use std::sync::Arc;
use url::Url;

/// What a typed address is held to.
#[derive(Clone)]
pub struct Egress {
    /// The policy: the server's, read when a form is saved, unless a test gives its own.
    policy: Option<EgressPolicy>,
    /// What looks a typed address's host up.
    resolver: Arc<dyn HostResolver>,
}

impl Default for Egress {
    fn default() -> Self {
        Self {
            policy: None,
            resolver: Arc::new(SystemResolver),
        }
    }
}

impl fmt::Debug for Egress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Egress")
            .field(
                "block_private_addresses",
                &self.policy.map(|policy| policy.block_private_addresses),
            )
            .finish_non_exhaustive()
    }
}

/// The server's policy (`shouldBlockPrivateAddresses`): `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`, or
/// `BILLING_ENABLED` exactly `true`.
fn policy_of_the_server() -> EgressPolicy {
    let env = EnvSource::from_process_env().unwrap_or_default();
    let mut warnings = Vec::new();
    let block_private = env.parse_switch(
        "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
        false,
        false,
        &mut warnings,
    ) || env.parse_switch("BILLING_ENABLED", false, true, &mut warnings);
    EgressPolicy::new(block_private)
}

impl Egress {
    /// Addresses held to `policy`, their hosts looked up by `resolver`: a test's.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_policy(policy: EgressPolicy, resolver: Arc<dyn HostResolver>) -> Self {
        Self {
            policy: Some(policy),
            resolver,
        }
    }

    /// Whether the server may call `url` (`assertUrlAllowed`), named `label` in the refusal.
    ///
    /// # Errors
    ///
    /// Why it may not, in Node's words.
    pub async fn assert_url_allowed(&self, url: &str, label: &str) -> Result<(), String> {
        if url.is_empty() {
            return Err(format!("{label} URL is required."));
        }
        let parsed =
            Url::parse(url).map_err(|_| format!("Invalid {} URL: {url}", label.to_lowercase()))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(format!(
                "{label} URL must use http or https (got {}).",
                parsed.scheme()
            ));
        }
        let policy = self.policy.unwrap_or_else(policy_of_the_server);
        allowed_addresses(
            parsed.host_str().unwrap_or_default(),
            label,
            policy,
            self.resolver.as_ref(),
        )
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::net::IpAddr;

    /// Looks every host up as one public address.
    #[derive(Debug)]
    struct Public;

    #[async_trait]
    impl HostResolver for Public {
        async fn resolve(&self, _host: &str) -> Result<Vec<IpAddr>, String> {
            Ok(vec![IpAddr::from([93, 184, 216, 34])])
        }
    }

    #[tokio::test]
    async fn an_address_is_held_to_what_the_server_may_reach() {
        let open = Egress::with_policy(EgressPolicy::new(false), Arc::new(Public));
        let closed = Egress::with_policy(EgressPolicy::new(true), Arc::new(Public));
        assert_eq!(
            open.assert_url_allowed("https://siem.example.com:8088", "HEC URL")
                .await,
            Ok(())
        );
        assert_eq!(
            open.assert_url_allowed("https://127.0.0.1:8088", "HEC URL")
                .await,
            Err("HEC URL host 127.0.0.1 is not allowed: loopback address.".to_string())
        );
        assert_eq!(
            open.assert_url_allowed("https://10.0.0.5", "Elasticsearch URL")
                .await,
            Ok(())
        );
        assert_eq!(
            closed
                .assert_url_allowed("https://10.0.0.5", "Elasticsearch URL")
                .await,
            Err(
                "Elasticsearch URL host 10.0.0.5 is not allowed: private network address."
                    .to_string()
            )
        );
        assert_eq!(
            open.assert_url_allowed("ftp://siem.example.com", "HEC URL")
                .await,
            Err("HEC URL URL must use http or https (got ftp).".to_string())
        );
        assert_eq!(
            open.assert_url_allowed("siem", "Threat intel list").await,
            Err("Invalid threat intel list URL: siem".to_string())
        );
    }
}
