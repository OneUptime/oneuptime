//! The mail service the server's own emails go out with: the server, its jobs and the hooks of its
//! records all make it here, so that every email reads the same settings and reaches the same
//! addresses.

use crate::email_service::{MailService, ProviderMailTransports};
use crate::email_settings::server_email_environment;
use crate::email_store::PgEmailStore;
use crate::email_templates::EmailRenderSettings;
use crate::smtp_egress::EgressPolicy;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::{should_block_private_addresses, ConfigWarning, EnvSource};
use ou_db_pg::enterprise_features::{CommunityEditionFeatures, EnterpriseFeatures};
use ou_db_pg::PgService;
use std::fmt;
use std::sync::Arc;

/// How many sign-in tokens of mail servers are kept where the server has no cache for them.
const LOCAL_SIGN_IN_TOKENS: u64 = 256;

/// What the server's mail service is made of.
pub struct ServerMail<'a> {
    /// What reads the email settings saved in the Admin Dashboard and writes the email logs: with
    /// both of the server's encryption secrets, or a password saved before the secret was replaced
    /// cannot be read.
    pub service: Arc<PgService>,
    /// The server's settings, its `GLOBAL_EMAIL_` variables among them.
    pub env: &'a EnvSource,
    pub is_billing_enabled: bool,
    /// Which Enterprise features work now: with Help and Support, an email names the server's own
    /// support address. None as on the Community Edition.
    pub enterprise_features: Option<Arc<dyn EnterpriseFeatures>>,
    /// Where the tokens a mail server is signed in to with are kept for the next email.
    pub cache: Option<Arc<dyn CacheBackend>>,
    /// Where the server is reached, without a slash at the end.
    pub home_url: &'a str,
}

impl fmt::Debug for ServerMail<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerMail")
            .field("is_billing_enabled", &self.is_billing_enabled)
            .field("enterprise_features", &self.enterprise_features)
            .field("home_url", &self.home_url)
            .finish_non_exhaustive()
    }
}

impl ServerMail<'_> {
    /// The mail service. What is wrong with the settings it is made of goes to `warnings`.
    pub fn build(self, warnings: &mut Vec<ConfigWarning>) -> MailService {
        let egress = EgressPolicy::new(should_block_private_addresses(
            self.env,
            self.is_billing_enabled,
            warnings,
        ));
        let features = self
            .enterprise_features
            .unwrap_or_else(|| Arc::new(CommunityEditionFeatures));
        let cache = self
            .cache
            .unwrap_or_else(|| Arc::new(LocalCacheBackend::new(LOCAL_SIGN_IN_TOKENS)));
        MailService::new(
            Arc::new(PgEmailStore::new(self.service).with_enterprise_features(features)),
            Arc::new(ProviderMailTransports::new(cache, egress)),
            server_email_environment(self.env),
            EmailRenderSettings {
                is_billing_enabled: self.is_billing_enabled,
                ..EmailRenderSettings::default()
            },
            format!("{}/admin", self.home_url),
        )
    }
}
