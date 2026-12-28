//! What sends the emails of hooks.

use super::*;
use ou_notifications::server_mail::ServerMail;

/// What sends the emails of hooks: a mail service they were given, else the server's own, made of
/// what the database service they run on knows and of what is named here.
#[derive(Clone, Default)]
pub(crate) struct HookMail {
    given: Option<Arc<MailService>>,
    enterprise_features: Option<Arc<dyn EnterpriseFeatures>>,
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for HookMail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HookMail")
            .field("is_given", &self.given.is_some())
            .field("enterprise_features", &self.enterprise_features)
            .field("has_cache", &self.cache.is_some())
            .finish()
    }
}

impl HookMail {
    /// The hooks send with `mail`.
    pub(crate) fn given(mail: Arc<MailService>) -> Self {
        Self {
            given: Some(mail),
            ..Self::default()
        }
    }

    /// The hooks send as the rest of the server does, where `enterprise_features` say which
    /// Enterprise features work now, and `cache` is the server's.
    pub(super) fn of_the_server(
        enterprise_features: Option<Arc<dyn EnterpriseFeatures>>,
        cache: Option<Arc<dyn CacheBackend>>,
    ) -> Self {
        Self {
            given: None,
            enterprise_features,
            cache,
        }
    }

    /// The mail service, for hooks that run on `service`: none where that has no database.
    pub(crate) fn service(
        &self,
        service: &PgService,
        is_billing_enabled: bool,
        env: &EnvSource,
        home_url: &str,
    ) -> Option<Arc<MailService>> {
        if let Some(mail) = &self.given {
            return Some(Arc::clone(mail));
        }
        let pool = service.primary_pool()?;
        let (secret, previous_secret) = service.encryption_secrets();
        let settings = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: secret.to_string(),
                previous_encryption_secret: previous_secret.map(str::to_string),
                ..PgServiceConfig::without_key()
            },
        );
        let mail = ServerMail {
            service: Arc::new(settings),
            env,
            is_billing_enabled,
            enterprise_features: self.enterprise_features.clone(),
            cache: self.cache.clone(),
            home_url,
        };
        Some(Arc::new(mail.build(&mut Vec::new())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server that may reach its private network does so for every email alike: the mail
    /// server's sign-in can be there.
    #[tokio::test]
    async fn emails_of_hooks_reach_what_the_servers_other_emails_reach(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pool = PgPool::connect_lazy("postgres://localhost/unused")?;
        let executor = Arc::new(SqlxPgExecutor::new(pool, None));
        let service = PgService::new(executor, PgServiceConfig::without_key());
        for (blocks, is_billing_enabled, keeps_off) in [
            ("false", false, false),
            ("true", false, true),
            ("false", true, true),
        ] {
            let env = EnvSource::from_pairs([("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", blocks)]);
            let home_url = "https://oneuptime.example.com";
            let mail = HookMail::default()
                .service(&service, is_billing_enabled, &env, home_url)
                .ok_or("there is a database")?;
            let policy = format!("block_private_addresses: {keeps_off}");
            assert!(format!("{mail:?}").contains(&policy), "{blocks} {mail:?}");
        }
        Ok(())
    }
}
