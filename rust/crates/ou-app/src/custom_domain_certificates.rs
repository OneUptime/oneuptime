//! The certificates this server orders (#14509): the domain crate's steps
//! ([`ou_domain_core::custom_domain_certificates`]), behind the certificate jobs, the Custom
//! Domains pages' routes and the installation's own host's job alike, ordering from the ACME
//! server the installation is set up for (Let's Encrypt, or `ACME_DIRECTORY_URL`) with this
//! server's ACME client, and keeping each certificate in `AcmeCertificate`, where the ingress
//! reads it.
//!
//! A custom domain is proved over HTTP-01, since its zone is its owner's; `HOST` too, or over
//! DNS-01 with the provider `ACME_DNS_PROVIDER` names.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ou_admin::tls_certificates::TlsCertificateSettings;
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{AtomicCacheBackend, CacheBackend};
use ou_config::EnvSource;
use ou_db_pg::PgService;
use ou_domain_core::custom_domain_certificates::domains::{CnameTargets, CustomDomainCertificates};
use ou_domain_core::custom_domain_certificates::jobs;
use ou_domain_core::custom_domain_certificates::orders::{
    CertificateAuthority, CertificateOrderError, CertificateOrderFailureCause, CertificateOrders,
    OrderLimit,
};
use ou_domain_core::custom_domain_certificates::reach::LiveDomainReach;
use ou_domain_core::custom_domain_certificates::readiness::{
    CreateProof, CustomDomainServerReadiness, LivePorts,
};
use ou_domain_core::custom_domain_certificates::CustomDomainServices;
use ou_domain_core::LiveDnsResolver;
use ou_domain_platform::custom_domain_readiness::create_proof;
use ou_frontend_host::acme::{AcmeOrderExecutor, AcmeOrderOptions};
use ou_frontend_host::acme_order_error::{describe, unexpected, OrderErrorFacts};
use ou_http_kit::ProxyConfig;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::ExecutorDeps;
use sqlx::PgPool;

use crate::core_domain::{
    acme_config_from_env, acme_storage, build_acme_executor, free_certificates_refusal,
};

/// How long an order of `HOST` proved over DNS may take (`DNS_ORDER_TIMEOUT_IN_MS`): its
/// provider must serve the TXT record before the ACME server can check it.
const DNS_ORDER_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// The settings that name the outbound proxy a request goes through, and what goes past it.
const PROXY_SETTINGS: [&str; 8] = [
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
    "ALL_PROXY",
    "all_proxy",
    "NO_PROXY",
    "no_proxy",
];

/// How an order's ACME client is made: from the installation's settings, its second argument
/// whether the name may be proved over DNS (`HOST`'s), or a test's.
pub type ExecutorOf =
    Arc<dyn Fn(&EnvSource, bool) -> Result<AcmeOrderExecutor, String> + Send + Sync>;

/// The ACME server certificates are ordered from, and the certificate table they are kept in.
#[derive(Clone)]
pub struct AcmeAuthority {
    env: EnvSource,
    pool: PgPool,
    /// `HOST`'s name, whose records are the admin's.
    primary_host: String,
    executor_of: ExecutorOf,
}

impl fmt::Debug for AcmeAuthority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AcmeAuthority")
            .field("primary_host", &self.primary_host)
            .finish_non_exhaustive()
    }
}

impl AcmeAuthority {
    /// Orders as `env` sets the ACME client up (`ACME_DIRECTORY_URL`, its binding, the
    /// account key), and keeps the certificates in `pool`.
    pub fn new(env: EnvSource, pool: PgPool) -> Self {
        Self::with_executor(env, pool, Arc::new(build_acme_executor))
    }

    /// Orders with the client `executor_of` makes for each order.
    pub fn with_executor(env: EnvSource, pool: PgPool, executor_of: ExecutorOf) -> Self {
        Self {
            primary_host: TlsCertificateSettings::from_env(&env).host_domain(),
            env,
            pool,
            executor_of,
        }
    }

    fn is_primary_host(&self, domain: &str) -> bool {
        !self.primary_host.is_empty() && domain == self.primary_host
    }

    /// The DNS provider `domain` is proved through: `HOST`'s, when `ACME_DNS_PROVIDER` names
    /// one (`AcmeDnsChallenge.providerTitle`).
    fn dns_provider_of(&self, domain: &str) -> Option<&'static str> {
        let provider = self.env.get_non_empty("ACME_DNS_PROVIDER")?;
        match provider.trim().to_ascii_lowercase().as_str() {
            "cloudflare" => Some("Cloudflare"),
            "route53" => Some("Amazon Route 53"),
            _ => None,
        }
        .filter(|_| self.is_primary_host(domain))
    }

    /// The outbound proxy this server's requests go through.
    fn proxy(&self) -> ProxyConfig {
        let set: BTreeMap<String, String> = PROXY_SETTINGS
            .into_iter()
            .filter_map(|name| Some((name.to_string(), self.env.get(name)?.to_string())))
            .collect();
        ProxyConfig::from_map(&set)
    }
}

#[async_trait]
impl CertificateAuthority for AcmeAuthority {
    fn is_lets_encrypt(&self) -> bool {
        let config = acme_config_from_env(&self.env);
        // Settings no order can be placed with spend nothing: the order says what to change.
        config.validate().is_ok() && config.uses_lets_encrypt_budget()
    }

    fn refusal(&self) -> Option<String> {
        free_certificates_refusal(&self.env)
    }

    fn order_limit(&self, domain: &str) -> OrderLimit {
        match self.dns_provider_of(domain) {
            Some(provider) => OrderLimit {
                timeout: DNS_ORDER_TIMEOUT,
                what_to_check: format!(
                    "Check that {provider} serves the TXT record _acme-challenge.{domain} for DNS-01 validation."
                ),
            },
            None => OrderLimit::default(),
        }
    }

    async fn order_and_store(&self, domain: &str) -> Result<(), CertificateOrderError> {
        let is_primary_host = self.is_primary_host(domain);
        // A setting no order can be placed with says what to change.
        let executor = (self.executor_of)(&self.env, is_primary_host).map_err(|message| {
            CertificateOrderError {
                message,
                cause: CertificateOrderFailureCause::Other,
            }
        })?;
        // Its private key kept encrypted with ENCRYPTION_SECRET, as Node kept it.
        let storage = acme_storage(self.pool.clone(), &self.env);
        let name = domain.to_string();
        // An order the caller's time limit stops waiting for carries on, as Node's did, and
        // cleans up its challenge when it ends.
        let order = tokio::spawn(async move {
            executor
                .issue_certificate(&name, &storage, &AcmeOrderOptions::default())
                .await
                .map(|_| ())
        });
        let config = acme_config_from_env(&self.env);
        let proxy = self.proxy();
        let facts = OrderErrorFacts {
            domain,
            is_primary_host,
            is_billing_enabled: crate::billing_enabled(&self.env),
            config: &config,
            proxy: &proxy,
            dns_challenge_provider: self.dns_provider_of(domain),
        };
        match order.await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => {
                tracing::debug!(full_domain = %domain, "The certificate order of {domain} failed: {error:?}");
                Err(describe(&error, &facts))
            }
            Err(error) => Err(unexpected(
                &facts,
                &format!("the order stopped before it ended: {error}"),
            )),
        }
    }
}

/// What the certificate steps are built on: the same for the certificate jobs and for the
/// routes, so an order placed by either is seen by the other.
pub struct CertificateParts<'a> {
    /// The server's settings.
    pub env: &'a EnvSource,
    /// The database.
    pub pool: PgPool,
    /// The rows, written as Node writes them.
    pub service: Arc<PgService>,
    /// Where the failures are kept.
    pub cache: Arc<dyn CacheBackend>,
    /// The allowance, the shares and the on-demand windows: Valkey, or the process's own on a
    /// server without one.
    pub counters: Arc<dyn AtomicCacheBackend>,
}

impl fmt::Debug for CertificateParts<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CertificateParts").finish_non_exhaustive()
    }
}

impl CertificateParts<'_> {
    /// The server's own requests to customers' domains: private networks kept out on OneUptime
    /// Cloud, and wherever `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` says so
    /// (`DataSourceEgressGuard`).
    fn reach(&self) -> LiveDomainReach {
        let mut warnings = Vec::new();
        LiveDomainReach::new(
            crate::billing_enabled(self.env)
                || self.env.parse_switch(
                    "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
                    false,
                    false,
                    &mut warnings,
                ),
        )
    }

    /// The certificate steps of every kind of custom domain, and the orders `HOST`'s job places.
    pub fn certificates(self) -> CustomDomainCertificates {
        let reach = Arc::new(self.reach());
        let locks = Semaphore::from_backend(self.cache.as_valkey());
        let authority = Arc::new(AcmeAuthority::new(self.env.clone(), self.pool.clone()));
        let orders =
            CertificateOrders::new(self.pool, self.cache, Some(self.counters), locks, authority);
        CustomDomainCertificates::new(
            orders,
            self.service,
            reach,
            Arc::new(LiveDnsResolver::from_system_resolv_conf()),
            CnameTargets::from_env(self.env),
        )
    }

    /// What the Custom Domains routes work with: the steps, and the check of this server's
    /// readiness, whose request to itself carries a proof signed with `token_signing_key`.
    pub fn services(self, token_signing_key: &str) -> CustomDomainServices {
        let key = token_signing_key.to_string();
        let create_proof: CreateProof = Arc::new(move |at| create_proof(&key, at));
        let readiness = CustomDomainServerReadiness::new(
            Arc::new(self.reach()),
            Arc::new(LiveDnsResolver::from_system_resolv_conf()),
            Arc::new(LivePorts),
            create_proof,
            free_certificates_refusal(self.env).is_none(),
        );
        CustomDomainServices {
            certificates: Arc::new(self.certificates()),
            readiness: Arc::new(readiness),
        }
    }
}

/// Puts the fifteen `StatusPageCerts:*`, `DashboardCerts:*` and `FormCerts:*` jobs, the daily
/// `Certificates:NotifyCustomDomainOwners` and `CoreSSL:EnsurePrimaryHostCertificate` on the
/// worker's executors.
pub fn register_executors(
    executors: &mut DomainExecutorRegistry,
    deps: &ExecutorDeps,
    counters: Arc<dyn AtomicCacheBackend>,
) {
    let parts = CertificateParts {
        env: &deps.env,
        pool: deps.pool.clone(),
        service: Arc::clone(&deps.service),
        cache: Arc::clone(&deps.cache),
        counters,
    };
    let certs = Arc::new(parts.certificates());
    jobs::register_executors(executors, &certs);
    jobs::register_notify_executor(
        executors,
        &certs,
        Arc::clone(&deps.service),
        Some(deps.effective_mail_service()),
        jobs::NoticeSettings::from_env(&deps.env),
    );
    jobs::register_primary_host_executor(
        executors,
        &certs,
        TlsCertificateSettings::from_env(&deps.env),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn authority(settings: &[(&str, &str)]) -> Result<AcmeAuthority, sqlx::Error> {
        let pool = PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none")?;
        Ok(AcmeAuthority::new(
            EnvSource::from_pairs(settings.iter().copied()),
            pool,
        ))
    }

    #[tokio::test]
    async fn only_hosts_name_is_proved_over_dns_and_has_longer() -> Result<(), sqlx::Error> {
        let own = authority(&[
            ("HOST", "OneUptime.Acme.com:443"),
            ("ACME_DNS_PROVIDER", " Route53 "),
        ])?;
        let host = own.order_limit("oneuptime.acme.com");
        assert_eq!(host.timeout, DNS_ORDER_TIMEOUT);
        assert_eq!(
            host.what_to_check,
            "Check that Amazon Route 53 serves the TXT record _acme-challenge.oneuptime.acme.com for DNS-01 validation."
        );
        assert_eq!(own.order_limit("status.acme.com"), OrderLimit::default());
        let over_http = authority(&[("HOST", "oneuptime.acme.com")])?;
        assert_eq!(
            over_http.order_limit("oneuptime.acme.com"),
            OrderLimit::default()
        );
        Ok(())
    }

    #[tokio::test]
    async fn only_an_order_lets_encrypt_would_count_takes_its_allowance() -> Result<(), sqlx::Error>
    {
        for (settings, takes) in [
            (&[][..], true),
            (
                &[(
                    "ACME_DIRECTORY_URL",
                    "https://acme-staging-v02.api.letsencrypt.org/directory",
                )],
                true,
            ),
            (
                &[(
                    "ACME_DIRECTORY_URL",
                    "https://ca.example.internal/directory",
                )],
                false,
            ),
            // One no order can be placed with: it spends nothing, and says what to change.
            (&[("ACME_EAB_KID", "kid-1")], false),
        ] {
            assert_eq!(
                authority(settings)?.is_lets_encrypt(),
                takes,
                "{settings:?}"
            );
        }
        let half_set = authority(&[
            ("ACME_EAB_KID", "kid-1"),
            ("PROVISION_SSL", "true"),
            ("HOST", "oneuptime.acme.com"),
        ])?;
        let refused = half_set.order_and_store("oneuptime.acme.com").await;
        assert!(
            matches!(&refused, Err(failure) if failure.message.starts_with(
                "ACME_EAB_KID is set, and ACME_EAB_HMAC_KEY is empty"
            )),
            "{refused:?}"
        );
        Ok(())
    }
}
