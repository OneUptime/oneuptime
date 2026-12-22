//! The certificate jobs on the worker: five steps for each of the three kinds of custom domain,
//! every 15 minutes (Node's `StatusPageCerts.ts`, `DashboardCerts.ts` and `FormCerts.ts`), the
//! daily notice to their owners, and the installation's own host's certificate, every hour.
//!
//! A dashboard's or a form's domains are off without their CNAME record
//! (`runWhenCustomDomainsAreOn`): the Custom Domains API refuses to verify or order anything
//! for them, so their jobs do nothing either.

use super::domains::{job_folder, CustomDomainCertificates, SweepCount};
use super::notices::{self, NoticeRun};
use super::primary_host::{ensure_primary_host_certificate, ENSURE_PRIMARY_HOST_CERTIFICATE};
use crate::state::CustomDomainKind;
use async_trait::async_trait;
use chrono::Utc;
use ou_admin::ingress_certificates::strip_port;
use ou_admin::tls_certificates::TlsCertificateSettings;
use ou_config::EnvSource;
use ou_db_pg::PgService;
use ou_notifications::email_service::MailService;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use std::fmt;
use std::sync::Arc;

/// The daily notice to the owners of custom domains whose certificate is about to stop working.
pub const NOTIFY_CUSTOM_DOMAIN_OWNERS: &str = "Certificates:NotifyCustomDomainOwners";

/// One of the five steps each kind of custom domain runs as a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertificateStep {
    /// `VerifyCnameWhoseCnameisNotVerified`: checks unverified domains when they are due, and
    /// orders the certificate of each one verified now.
    VerifyCname,
    /// `OrderSSL`: orders the first certificate of verified domains still without one.
    OrderSsl,
    /// `CheckOrderStatus`: re-orders the certificate of an ordered domain that lost it.
    CheckOrderStatus,
    /// `CheckSslProvisioningStatus`: records whether each ordered domain serves its certificate.
    CheckSslProvisioningStatus,
    /// `RenewCerts`: renews certificates before they expire.
    RenewCerts,
}

impl CertificateStep {
    /// Every step.
    pub const ALL: [Self; 5] = [
        Self::VerifyCname,
        Self::OrderSsl,
        Self::CheckOrderStatus,
        Self::CheckSslProvisioningStatus,
        Self::RenewCerts,
    ];

    /// The step's job, after its kind's folder.
    pub const fn job(self) -> &'static str {
        match self {
            Self::VerifyCname => "VerifyCnameWhoseCnameisNotVerified",
            Self::OrderSsl => "OrderSSL",
            Self::CheckOrderStatus => "CheckOrderStatus",
            Self::CheckSslProvisioningStatus => "CheckSslProvisioningStatus",
            Self::RenewCerts => "RenewCerts",
        }
    }

    /// The job's name for `kind` (`StatusPageCerts:OrderSSL`).
    pub fn job_name(self, kind: CustomDomainKind) -> String {
        format!("{}:{}", job_folder(kind), self.job())
    }
}

/// Every kind of custom domain, as its jobs run.
pub const KINDS: [CustomDomainKind; 3] = [
    CustomDomainKind::StatusPage,
    CustomDomainKind::Dashboard,
    CustomDomainKind::Form,
];

/// Every job name these steps run, sorted.
pub fn job_names() -> Vec<String> {
    let mut names: Vec<String> = KINDS
        .into_iter()
        .flat_map(|kind| CertificateStep::ALL.map(|step| step.job_name(kind)))
        .collect();
    names.sort_unstable();
    names
}

/// Why a kind's jobs do nothing on this installation, if they do not.
fn off_because(kind: CustomDomainKind, job_name: &str) -> String {
    match kind {
        CustomDomainKind::Form => format!("{job_name}: neither FORM_CNAME_RECORD nor STATUS_PAGE_CNAME_RECORD is set, so forms on custom domains are off on this installation. Skipping."),
        CustomDomainKind::Dashboard | CustomDomainKind::StatusPage => format!("{job_name}: DASHBOARD_CNAME_RECORD is not set, so dashboard custom domains are off on this installation. Skipping."),
    }
}

fn domains_words(kind: CustomDomainKind) -> &'static str {
    match kind {
        CustomDomainKind::StatusPage => "status page",
        CustomDomainKind::Dashboard => "dashboard",
        CustomDomainKind::Form => "form",
    }
}

fn summary(step: CertificateStep, kind: CustomDomainKind, done: &SweepCount) -> String {
    let words = domains_words(kind);
    let orders = format!(
        "{} certificate(s) ordered, {} recorded as issued already, {} not ordered now, {} order(s) failed",
        done.ordered, done.already_issued, done.not_ordered_now, done.failed
    );
    match step {
        CertificateStep::VerifyCname => format!(
            "Checked the CNAME record of {} unverified {words} domain(s): {} verified now; {orders}.",
            done.found, done.verified
        ),
        CertificateStep::OrderSsl => format!(
            "{} verified {words} domain(s) without a certificate order: {orders}.",
            done.found
        ),
        CertificateStep::CheckOrderStatus => format!(
            "{} ordered {words} domain(s): {orders}.",
            done.found
        ),
        CertificateStep::CheckSslProvisioningStatus => format!(
            "Checked {} ordered {words} domain(s) over HTTPS: {} serve their certificate.",
            done.found, done.verified
        ),
        CertificateStep::RenewCerts => format!(
            "{} {words} certificate(s) due for renewal: {} renewed.",
            done.found, done.ordered
        ),
    }
}

struct CertificateStepJob {
    certs: Arc<CustomDomainCertificates>,
    kind: CustomDomainKind,
    step: CertificateStep,
}

impl fmt::Debug for CertificateStepJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CertificateStepJob")
            .field("kind", &self.kind)
            .field("step", &self.step)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl DomainJobExecutor for CertificateStepJob {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let domains = self.certs.of(self.kind);
        if !domains.are_on() {
            let skipped = off_because(self.kind, spec.name);
            tracing::debug!("{skipped}");
            return Ok(JobExecutionResult {
                records_processed: 0,
                summary: skipped,
            });
        }
        let deadline = Some(&ctx.deadline);
        let done = match self.step {
            CertificateStep::VerifyCname => {
                domains
                    .verify_cname_whose_cname_is_not_verified(deadline)
                    .await
            }
            CertificateStep::OrderSsl => {
                domains
                    .order_ssl_for_domains_which_are_not_ordered_yet(deadline)
                    .await
            }
            CertificateStep::CheckOrderStatus => domains.check_order_status(deadline).await,
            CertificateStep::CheckSslProvisioningStatus => {
                domains
                    .update_ssl_provisioning_status_for_all_domains(deadline)
                    .await
            }
            CertificateStep::RenewCerts => {
                domains.renew_certs_which_are_expiring_soon(deadline).await
            }
        }
        .map_err(HandlerError::Failed)?;
        Ok(JobExecutionResult {
            records_processed: u64::try_from(done.found).unwrap_or(u64::MAX),
            summary: summary(self.step, self.kind, &done),
        })
    }
}

/// Puts the fifteen certificate jobs of the three kinds of custom domain on the worker's
/// executors, all over `certs`.
pub fn register_executors(
    registry: &mut DomainExecutorRegistry,
    certs: &Arc<CustomDomainCertificates>,
) {
    for kind in KINDS {
        for step in CertificateStep::ALL {
            registry.register_job(
                step.job_name(kind),
                Arc::new(CertificateStepJob {
                    certs: Arc::clone(certs),
                    kind,
                    step,
                }),
            );
        }
    }
}

/// What the daily notice reads of the server's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeSettings {
    /// `CUSTOM_DOMAIN_CERTIFICATE_EMAILS`: whether the owners are emailed (default on); the rows
    /// keep what was found either way.
    pub may_tell: bool,
    /// HOST's name, without its port (`CertificateOwners.getPrimaryHostname`).
    pub primary_host: String,
    /// The Dashboard's address (`DashboardClientUrl`), `None` without HOST.
    pub dashboard_url: Option<String>,
}

impl NoticeSettings {
    /// The settings as `env` sets them.
    pub fn from_env(env: &EnvSource) -> Self {
        let mut warnings = Vec::new();
        let may_tell = env.parse_bool(
            "CUSTOM_DOMAIN_CERTIFICATE_EMAILS",
            true,
            false,
            &mut warnings,
        );
        for warning in warnings {
            tracing::warn!("{}: {}", warning.key, warning.message);
        }
        let host = env.get("HOST").unwrap_or_default().trim().to_lowercase();
        let protocol = if env.get("HTTP_PROTOCOL") == Some("https") {
            "https"
        } else {
            "http"
        };
        Self {
            may_tell,
            primary_host: strip_port(&host).trim().to_string(),
            dashboard_url: (!host.is_empty()).then(|| format!("{protocol}://{host}/dashboard")),
        }
    }
}

struct NotifyOwnersJob {
    certs: Arc<CustomDomainCertificates>,
    service: Arc<PgService>,
    mail: Option<Arc<MailService>>,
    settings: NoticeSettings,
}

impl fmt::Debug for NotifyOwnersJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NotifyOwnersJob")
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl DomainJobExecutor for NotifyOwnersJob {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let orders = self.certs.orders();
        let done = notices::run(
            orders.pool(),
            orders.cache(),
            &self.service,
            self.mail.as_deref(),
            NoticeRun {
                now: Utc::now(),
                may_tell: self.settings.may_tell,
                primary_host: &self.settings.primary_host,
                dashboard_url: self.settings.dashboard_url.as_deref(),
                deadline: Some(&ctx.deadline),
            },
        )
        .await
        .map_err(HandlerError::Failed)?;
        Ok(JobExecutionResult {
            records_processed: u64::try_from(done.told).unwrap_or(u64::MAX),
            summary: format!(
                "{NOTIFY_CUSTOM_DOMAIN_OWNERS} - {} certificate notices kept, {} domains told to the owners of {} projects",
                done.written, done.told, done.emailed_projects
            ),
        })
    }
}

/// Puts `Certificates:NotifyCustomDomainOwners` on the worker's executors: the certificates and
/// failures `certs` reads, the rows `service` reads the owners from, the owners emailed with
/// `mail`.
pub fn register_notify_executor(
    registry: &mut DomainExecutorRegistry,
    certs: &Arc<CustomDomainCertificates>,
    service: Arc<PgService>,
    mail: Option<Arc<MailService>>,
    settings: NoticeSettings,
) {
    registry.register_job(
        NOTIFY_CUSTOM_DOMAIN_OWNERS,
        Arc::new(NotifyOwnersJob {
            certs: Arc::clone(certs),
            service,
            mail,
            settings,
        }),
    );
}

struct PrimaryHostJob {
    certs: Arc<CustomDomainCertificates>,
    settings: TlsCertificateSettings,
}

impl fmt::Debug for PrimaryHostJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PrimaryHostJob")
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl DomainJobExecutor for PrimaryHostJob {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let done = ensure_primary_host_certificate(
            self.certs.orders(),
            &self.settings,
            Some(&ctx.deadline),
            Utc::now(),
        )
        .await
        .map_err(HandlerError::Failed)?;
        Ok(JobExecutionResult {
            records_processed: u64::from(done.ordered),
            summary: done.summary,
        })
    }
}

/// Puts `CoreSSL:EnsurePrimaryHostCertificate` on the worker's executors: the installation's own
/// host, as `settings` has it, ordered through `certs`' orders.
pub fn register_primary_host_executor(
    registry: &mut DomainExecutorRegistry,
    certs: &Arc<CustomDomainCertificates>,
    settings: TlsCertificateSettings,
) {
    registry.register_job(
        ENSURE_PRIMARY_HOST_CERTIFICATE,
        Arc::new(PrimaryHostJob {
            certs: Arc::clone(certs),
            settings,
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_notice_reads_hosts_name_and_the_dashboards_address() {
        let mut env = EnvSource::new();
        assert_eq!(
            NoticeSettings::from_env(&env),
            NoticeSettings {
                may_tell: true,
                primary_host: String::new(),
                dashboard_url: None,
            }
        );
        env.set("HOST", "OneUptime.Acme.test:8443");
        env.set("HTTP_PROTOCOL", "https");
        env.set("CUSTOM_DOMAIN_CERTIFICATE_EMAILS", "false");
        assert_eq!(
            NoticeSettings::from_env(&env),
            NoticeSettings {
                may_tell: false,
                primary_host: "oneuptime.acme.test".to_string(),
                dashboard_url: Some("https://oneuptime.acme.test:8443/dashboard".to_string()),
            }
        );
        // Invalid bool value triggers warning path
        let mut bad_env = EnvSource::new();
        bad_env.set("CUSTOM_DOMAIN_CERTIFICATE_EMAILS", "not-a-bool");
        assert!(NoticeSettings::from_env(&bad_env).may_tell);
    }

    #[derive(Debug)]
    struct NoopCa;

    #[async_trait]
    impl super::super::orders::CertificateAuthority for NoopCa {
        fn is_lets_encrypt(&self) -> bool {
            false
        }
        async fn order_and_store(
            &self,
            _domain: &str,
        ) -> Result<(), super::super::orders::CertificateOrderError> {
            Ok(())
        }
    }

    #[derive(Debug)]
    struct NoopReach;

    #[async_trait]
    impl super::super::reach::DomainReach for NoopReach {
        async fn get(&self, _url: &str, _target_label: &str) -> Result<u16, String> {
            Ok(200)
        }
    }

    #[derive(Debug)]
    struct NoopDns;

    #[async_trait]
    impl super::super::reach::DnsLookup for NoopDns {
        async fn resolve_cname(&self, _name: &str) -> crate::custom_domains::DnsLookupAnswer {
            crate::custom_domains::DnsLookupAnswer {
                values: Vec::new(),
                failure: Some(crate::custom_domains::DnsLookupFailure::NameNotFound),
                error_code: Some("NXDOMAIN".to_string()),
            }
        }
        async fn resolve_addresses(&self, _name: &str) -> crate::custom_domains::DnsLookupAnswer {
            crate::custom_domains::DnsLookupAnswer {
                values: Vec::new(),
                failure: Some(crate::custom_domains::DnsLookupFailure::NameNotFound),
                error_code: Some("NXDOMAIN".to_string()),
            }
        }
    }

    #[tokio::test]
    async fn certificate_step_notify_and_primary_host_jobs_register_and_execute_pg(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = Arc::new(PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let cache = Arc::new(ou_cache::LocalCacheBackend::new(64));
        let orders = super::super::orders::CertificateOrders::new(
            pool,
            Arc::clone(&cache) as Arc<dyn ou_cache::CacheBackend>,
            Some(Arc::clone(&cache) as Arc<dyn ou_cache::AtomicCacheBackend>),
            ou_cache::redis_semaphore::Semaphore::in_process(),
            Arc::new(NoopCa),
        );
        let certs = Arc::new(CustomDomainCertificates::new(
            orders,
            Arc::clone(&service),
            Arc::new(NoopReach),
            Arc::new(NoopDns),
            super::super::domains::CnameTargets {
                status_page: "sp.acme.test".to_string(),
                dashboard: String::new(),
                form: String::new(),
            },
        ));

        let mut reg = DomainExecutorRegistry::ported_only();
        register_executors(&mut reg, &certs);
        register_notify_executor(
            &mut reg,
            &certs,
            Arc::clone(&service),
            None,
            NoticeSettings::from_env(&EnvSource::new()),
        );
        register_primary_host_executor(
            &mut reg,
            &certs,
            TlsCertificateSettings::from_env(&EnvSource::new()),
        );

        let ctx = WorkerJobContext::new(
            "StatusPageCerts:OrderSSL",
            ou_workers::queues::QueueName::Worker,
            serde_json::json!({}),
            ou_workers::execution::JobDeadline::with_timeout(std::time::Duration::from_secs(30)),
        );
        let spec = ou_workers::catalog::find_job_spec("StatusPageCerts:OrderSSL", false)
            .or_else(|| ou_workers::catalog::find_job_spec("StatusPageCerts:OrderSSL", true))
            .ok_or("missing cert spec")?;

        // OFF kind (Form) -> skips via off_because
        let off_job = CertificateStepJob {
            certs: Arc::clone(&certs),
            kind: CustomDomainKind::Form,
            step: CertificateStep::OrderSsl,
        };
        assert!(format!("{off_job:?}").contains("CertificateStepJob"));
        let off_res = off_job.execute(spec, &ctx).await?;
        assert!(off_res.summary.contains("Skipping"));

        // ON kind (StatusPage) -> executes all 5 steps against empty PG tables
        for step in CertificateStep::ALL {
            let job = CertificateStepJob {
                certs: Arc::clone(&certs),
                kind: CustomDomainKind::StatusPage,
                step,
            };
            let res = job.execute(spec, &ctx).await?;
            assert_eq!(res.records_processed, 0);
        }

        // NotifyOwnersJob + PrimaryHostJob
        let notify_job = NotifyOwnersJob {
            certs: Arc::clone(&certs),
            service,
            mail: None,
            settings: NoticeSettings::from_env(&EnvSource::new()),
        };
        assert!(format!("{notify_job:?}").contains("NotifyOwnersJob"));
        let n_res = notify_job.execute(spec, &ctx).await?;
        assert_eq!(n_res.records_processed, 0);

        let primary_job = PrimaryHostJob {
            certs,
            settings: TlsCertificateSettings::from_env(&EnvSource::new()),
        };
        assert!(format!("{primary_job:?}").contains("PrimaryHostJob"));
        let _ = primary_job.execute(spec, &ctx).await?;
        Ok(())
    }

    #[test]
    fn the_fifteen_jobs_are_nodes_names() {
        let names = job_names();
        assert_eq!(names.len(), 15);
        assert!(names.contains(&"StatusPageCerts:VerifyCnameWhoseCnameisNotVerified".to_string()));
        assert!(names.contains(&"DashboardCerts:CheckSslProvisioningStatus".to_string()));
        assert!(names.contains(&"FormCerts:RenewCerts".to_string()));

        // Direct helpers: off_because, domains_words, summary (all 5 steps & all 3 kinds)
        for kind in KINDS {
            assert!(!domains_words(kind).is_empty());
            assert!(off_because(kind, "Job").contains("Skipping"));
            for step in CertificateStep::ALL {
                let s = summary(
                    step,
                    kind,
                    &SweepCount {
                        found: 3,
                        verified: 2,
                        ordered: 1,
                        already_issued: 1,
                        not_ordered_now: 0,
                        failed: 1,
                    },
                );
                assert!(!s.is_empty());
            }
        }
    }
}
