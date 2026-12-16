//! The custom domains' certificate jobs on this server (#14509): the domain crate's steps
//! ([`ou_domain_core::custom_domain_certificates`]), ordering from the ACME server the
//! installation is set up for (Let's Encrypt, or `ACME_DIRECTORY_URL`) with this server's ACME
//! client, over HTTP-01 (a custom domain's zone is its owner's), and keeping each certificate in
//! `AcmeCertificate`, where the ingress reads it.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::AtomicCacheBackend;
use ou_config::EnvSource;
use ou_domain_core::custom_domain_certificates::domains::{CnameTargets, CustomDomainCertificates};
use ou_domain_core::custom_domain_certificates::jobs;
use ou_domain_core::custom_domain_certificates::orders::{
    classify_detail, CertificateAuthority, CertificateOrderError, CertificateOrderFailureCause,
    CertificateOrders,
};
use ou_domain_core::custom_domain_certificates::reach::LiveDomainReach;
use ou_domain_core::LiveDnsResolver;
use ou_frontend_host::acme::{
    AcmeOrderError, AcmeOrderExecutor, AcmeOrderOptions, CertificateOrderFailureCause as AcmeCause,
    PgAcmeStorage,
};
use ou_frontend_host::spa::issues_free_custom_domain_certificates;
use ou_frontend_host::tls::TlsError;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::ExecutorDeps;
use sqlx::PgPool;

use crate::core_domain::{acme_config_from_env, build_acme_executor};

/// Why OneUptime orders no free certificate at all: no Let's Encrypt account key to order with
/// (`GreenlockUtil.getOrCreateAcmeAccountKeyInBase64`).
const NO_ACCOUNT_KEY: &str = "No Let's Encrypt account key found in environment variables. Set CUSTOM_DOMAIN_CERTIFICATES=letsencrypt (letsEncrypt.enabled: true in the Helm chart) to have OneUptime create one, or set LETS_ENCRYPT_ACCOUNT_KEY.";

/// Why no free certificate is ordered on this installation, if none is
/// (`issuesFreeCustomDomainCertificates`): no `LETS_ENCRYPT_ACCOUNT_KEY`, and neither
/// `PROVISION_SSL` nor `CUSTOM_DOMAIN_CERTIFICATES=letsencrypt` to have OneUptime make one.
fn free_certificates_refusal(env: &EnvSource) -> Option<String> {
    (!issues_free_custom_domain_certificates(env)).then(|| NO_ACCOUNT_KEY.to_string())
}

/// How an order's ACME client is made: from the installation's settings, or a test's.
pub type ExecutorOf = Arc<dyn Fn(&EnvSource) -> Result<AcmeOrderExecutor, String> + Send + Sync>;

/// The ACME server the custom domains' certificates are ordered from, and the certificate
/// table they are kept in.
#[derive(Clone)]
pub struct AcmeAuthority {
    env: EnvSource,
    pool: PgPool,
    executor_of: ExecutorOf,
}

impl fmt::Debug for AcmeAuthority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AcmeAuthority").finish_non_exhaustive()
    }
}

impl AcmeAuthority {
    /// Orders as `env` sets the ACME client up (`ACME_DIRECTORY_URL`, its binding, the
    /// account key), over HTTP-01, and keeps the certificates in `pool`.
    pub fn new(env: EnvSource, pool: PgPool) -> Self {
        Self::with_executor(
            env,
            pool,
            Arc::new(|env: &EnvSource| build_acme_executor(env, false)),
        )
    }

    /// Orders with the client `executor_of` makes for each order.
    pub fn with_executor(env: EnvSource, pool: PgPool, executor_of: ExecutorOf) -> Self {
        Self {
            env,
            pool,
            executor_of,
        }
    }
}

/// What OneUptime read in a failed order of this server's ACME client, in the causes Node
/// stores (`CertificateOrderError`): the CA's problem by its type, then by its words; a request
/// that never reached the CA is the CA out of reach.
pub fn order_error(error: &AcmeOrderError) -> CertificateOrderError {
    let message = error.real_reason();
    let cause = match error.classified() {
        Some(classified) => match classified.cause {
            AcmeCause::Dns => CertificateOrderFailureCause::Dns,
            AcmeCause::Caa => CertificateOrderFailureCause::Caa,
            AcmeCause::Connection => CertificateOrderFailureCause::Connection,
            AcmeCause::IncorrectResponse => CertificateOrderFailureCause::IncorrectResponse,
            AcmeCause::RateLimitedAccount => CertificateOrderFailureCause::AccountRateLimit,
            AcmeCause::RateLimitedDomain => CertificateOrderFailureCause::NameRateLimit,
            AcmeCause::RejectedName => CertificateOrderFailureCause::RejectedName,
            AcmeCause::ServerUnreachable => CertificateOrderFailureCause::LetsEncryptUnreachable,
            AcmeCause::EabError => CertificateOrderFailureCause::Other,
            AcmeCause::Other => classify_detail(&classified.detail, None),
        },
        None => match error {
            AcmeOrderError::Tls(TlsError::Acme(what)) if never_reached_the_ca(what) => {
                CertificateOrderFailureCause::LetsEncryptUnreachable
            }
            _ => classify_detail(&message, None),
        },
    };
    CertificateOrderError { message, cause }
}

/// Whether the client's failure is a request that got no answer from the CA.
fn never_reached_the_ca(message: &str) -> bool {
    message.starts_with("failed to reach ACME directory")
        || message.starts_with("ACME newNonce request failed")
        || (message.starts_with("ACME POST ") && message.contains(" failed: "))
}

#[async_trait]
impl CertificateAuthority for AcmeAuthority {
    fn is_lets_encrypt(&self) -> bool {
        acme_config_from_env(&self.env).uses_lets_encrypt_budget()
    }

    fn refusal(&self) -> Option<String> {
        free_certificates_refusal(&self.env)
    }

    async fn order_and_store(&self, domain: &str) -> Result<(), CertificateOrderError> {
        let executor = (self.executor_of)(&self.env).map_err(|message| CertificateOrderError {
            message,
            cause: CertificateOrderFailureCause::Other,
        })?;
        let storage = PgAcmeStorage::new(self.pool.clone());
        let domain = domain.to_string();
        // An order the sweep's time limit stops waiting for carries on, as Node's did, and
        // cleans up its challenge when it ends.
        let order = tokio::spawn(async move {
            executor
                .issue_certificate(&domain, &storage, &AcmeOrderOptions::default())
                .await
                .map(|_| ())
        });
        match order.await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(order_error(&error)),
            Err(error) => Err(CertificateOrderError {
                message: format!("The certificate order stopped before it ended: {error}"),
                cause: CertificateOrderFailureCause::Other,
            }),
        }
    }
}

/// The certificate steps of every kind of custom domain, on this server's database, its cache
/// (the failures), `counters` (the allowance and the shares: Valkey, or the process's own on a
/// server without one, as the Custom Domains routes count them), the names' locks (Valkey's, or
/// the process's), egress-guarded requests and DNS.
pub fn custom_domain_certificates(
    deps: &ExecutorDeps,
    counters: Arc<dyn AtomicCacheBackend>,
) -> CustomDomainCertificates {
    let locks = Semaphore::from_backend(deps.valkey.as_deref());
    let authority = Arc::new(AcmeAuthority::new(
        deps.env.as_ref().clone(),
        deps.pool.clone(),
    ));
    let orders = CertificateOrders::new(
        deps.pool.clone(),
        Arc::clone(&deps.cache),
        Some(counters),
        locks,
        authority,
    );
    // Private networks are kept out on OneUptime Cloud, and wherever
    // DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES says so (`DataSourceEgressGuard`).
    let mut warnings = Vec::new();
    let block_private = deps.billing_enabled
        || deps.env.parse_switch(
            "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
            false,
            false,
            &mut warnings,
        );
    CustomDomainCertificates::new(
        orders,
        Arc::clone(&deps.service),
        Arc::new(LiveDomainReach::new(block_private)),
        Arc::new(LiveDnsResolver::from_system_resolv_conf()),
        CnameTargets::from_env(&deps.env),
    )
}

/// Puts the fifteen `StatusPageCerts:*`, `DashboardCerts:*` and `FormCerts:*` jobs, and the
/// daily `Certificates:NotifyCustomDomainOwners`, on the worker's executors.
pub fn register_executors(
    executors: &mut DomainExecutorRegistry,
    deps: &ExecutorDeps,
    counters: Arc<dyn AtomicCacheBackend>,
) {
    let certs = Arc::new(custom_domain_certificates(deps, counters));
    jobs::register_executors(executors, &certs);
    jobs::register_notify_executor(
        executors,
        &certs,
        Arc::clone(&deps.service),
        Some(deps.effective_mail_service()),
        jobs::NoticeSettings::from_env(&deps.env),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_frontend_host::acme::ClassifiedCertificateError;

    #[test]
    fn a_failed_order_keeps_the_cause_node_stores() {
        let problem = |cause, detail: &str| AcmeOrderError::CaProblem {
            classified_reason: "reason".to_string(),
            classified: Box::new(ClassifiedCertificateError {
                cause,
                side: ou_frontend_host::acme::CertificateOrderFailureSide::Customer,
                reason: "reason".to_string(),
                detail: detail.to_string(),
                retry_after: None,
            }),
        };
        assert_eq!(
            order_error(&problem(AcmeCause::Caa, "")).cause,
            CertificateOrderFailureCause::Caa
        );
        assert_eq!(
            order_error(&problem(AcmeCause::RateLimitedDomain, "")).cause,
            CertificateOrderFailureCause::NameRateLimit
        );
        assert_eq!(
            order_error(&problem(
                AcmeCause::Other,
                "1.2.3.4: Timeout during connect (likely firewall problem)"
            ))
            .cause,
            CertificateOrderFailureCause::Connection
        );
        let unreachable = AcmeOrderError::Tls(TlsError::Acme(
            "failed to reach ACME directory https://acme.test/directory: connection refused"
                .to_string(),
        ));
        let failure = order_error(&unreachable);
        assert_eq!(
            failure.cause,
            CertificateOrderFailureCause::LetsEncryptUnreachable
        );
        assert!(failure.message.contains("failed to reach ACME directory"));
        let other = AcmeOrderError::Tls(TlsError::Acme(
            "timed out waiting for ACME authorization for a.test".to_string(),
        ));
        assert_eq!(
            order_error(&other).cause,
            CertificateOrderFailureCause::Other
        );
    }

    #[test]
    fn no_order_is_placed_without_an_account_key_to_place_it_with() {
        let mut env = EnvSource::new();
        assert_eq!(
            free_certificates_refusal(&env).as_deref(),
            Some(NO_ACCOUNT_KEY)
        );
        env.set("CUSTOM_DOMAIN_CERTIFICATES", " LetsEncrypt ");
        assert_eq!(free_certificates_refusal(&env), None);
        let mut provisioned = EnvSource::new();
        provisioned.set("PROVISION_SSL", "true");
        assert_eq!(free_certificates_refusal(&provisioned), None);
        // Exactly true, as Node reads it.
        provisioned.set("PROVISION_SSL", "TRUE");
        assert_eq!(
            free_certificates_refusal(&provisioned).as_deref(),
            Some(NO_ACCOUNT_KEY)
        );
        let mut keyed = EnvSource::new();
        keyed.set("LETS_ENCRYPT_ACCOUNT_KEY", "LS0tLS1CRUdJTg==");
        assert_eq!(free_certificates_refusal(&keyed), None);
    }
}
