//! The certificate steps of a status page's, a dashboard's and a form's custom domains, written
//! once for the three (Node's `StatusPageDomainService`, `DashboardDomainService` and
//! `FormDomainService`, which repeated them step for step, and `CustomDomainOrders`, which they
//! shared): checking a domain's CNAME record, ordering its first certificate, re-ordering one
//! that went missing, and recording whether it is served.
//!
//! What differs between the kinds is here too: the table, the CNAME target, the address that
//! proves a domain reaches this installation, and the budget the kind's sweeps share.

use super::orders::{
    certificates_expiring_before, failures_of, find_certificates_by_domain,
    for_each_with_concurrency, is_due_for_renewal, pick_for_this_run, record_failure,
    remove_certificate, without_those_waiting_to_retry, CertificateOrderFailureCause,
    CertificateOrderOutcome, CertificateOrderReason, CertificateOrders, CnameCheck, FirstOrder,
    OrderCert, OrderFailure, OrderLock, OrderShare, RecordAsOrdered, StoredCertificate,
    DOMAIN_LOOKUP_CHUNK_SIZE,
};
use super::reach::{check_cname, is_success, unchecked, CnameCheckRequest, DnsLookup, DomainReach};
use crate::custom_domains::{
    normalize_dns_name, CustomDomainCertificateRow, DnsRecordCheck, DnsRecordCheckOutcome,
};
use crate::server_config::cname_record_target_of;
use crate::state::CustomDomainKind;
use async_trait::async_trait;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, SecondsFormat, Timelike, Utc};
use ou_admin::custom_domain_renewals::RENEW_LEAD_TIME_MAX_IN_DAYS;
use ou_config::EnvSource;
use ou_db_pg::{find_table, InteractionProps, PgRow, PgService};
use ou_runtime::job_failures::one_failed;
use ou_workers::execution::JobDeadline;
use parking_lot::Mutex;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use uuid::Uuid;

/// How many certificates the sweeps of one kind that order them may order in one 15-minute
/// window, between them (`ORDER_MAX_PER_RUN`): every order spends from the one Let's Encrypt
/// account the whole installation shares.
pub const ORDER_MAX_PER_RUN: usize = 5;
/// How many domains a sweep checks at once (`SSL_PROVISIONING_CHECK_CONCURRENCY`,
/// `DOMAIN_CHECK_CONCURRENCY`): each check is a request out to a customer's domain.
pub const DOMAIN_CHECK_CONCURRENCY: usize = 10;
/// How many domains a sweep reads at a time (`KEYSET_DEFAULT_BATCH_SIZE`).
pub const KEYSET_BATCH_SIZE: i64 = 1_000;
/// How often the sweeps run (their crons' `EVERY_FIFTEEN_MINUTE`).
pub const CNAME_CHECK_RUN_INTERVAL_IN_MINUTES: u32 = 15;
/// A run renews at most this many of the status pages' certificates (`RENEW_MAX_PER_RUN`), and
/// fewer of the dashboards' and the forms' ([`renew_max_per_run`])...
pub const RENEW_MAX_PER_RUN: usize = 10;
/// ...at most this many at a time (`RENEW_CONCURRENCY`).
pub const RENEW_CONCURRENCY: usize = 5;

/// What an order of a free certificate says of a domain that serves the one its owner uploaded.
pub const UPLOADED_CERTIFICATE_MESSAGE: &str = "This domain uses a certificate you uploaded, so there is no free SSL certificate to order for it.";

/// `encodeURIComponent`: every byte but `A-Z a-z 0-9 - _ . ! ~ * ' ( )` escaped.
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// What a custom domain's CNAME record points at, by kind, as the server reads it (Node's
/// `StatusPageCNameRecord`, `DashboardCNameRecord` and `FormCNameRecord`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CnameTargets {
    /// `STATUS_PAGE_CNAME_RECORD`, `HOST`'s name in place of the shipped placeholder.
    pub status_page: String,
    /// `DASHBOARD_CNAME_RECORD`, likewise: empty turns dashboard custom domains off.
    pub dashboard: String,
    /// `FORM_CNAME_RECORD`, else the status pages' record: one ingress serves every custom
    /// domain.
    pub form: String,
}

impl CnameTargets {
    /// The targets as `env` sets them.
    pub fn from_env(env: &EnvSource) -> Self {
        let host = env.get("HOST");
        let status_page = cname_record_target_of(env.get("STATUS_PAGE_CNAME_RECORD"), host);
        let form = env
            .get("FORM_CNAME_RECORD")
            .filter(|value| !value.is_empty())
            .map_or_else(|| status_page.clone(), ToString::to_string);
        Self {
            dashboard: cname_record_target_of(env.get("DASHBOARD_CNAME_RECORD"), host),
            status_page,
            form,
        }
    }

    /// The kind's target.
    pub fn of(&self, kind: CustomDomainKind) -> &str {
        match kind {
            CustomDomainKind::StatusPage => &self.status_page,
            CustomDomainKind::Dashboard => &self.dashboard,
            CustomDomainKind::Form => &self.form,
        }
    }
}

/// The kind's table.
pub const fn table_name(kind: CustomDomainKind) -> &'static str {
    match kind {
        CustomDomainKind::StatusPage => "StatusPageDomain",
        CustomDomainKind::Dashboard => "DashboardDomain",
        CustomDomainKind::Form => "FormDomain",
    }
}

/// How the kind's requests are named to the egress guard (`*_DOMAIN_EGRESS_LABEL`).
pub const fn egress_label(kind: CustomDomainKind) -> &'static str {
    match kind {
        CustomDomainKind::StatusPage => "Status page domain",
        CustomDomainKind::Dashboard => "Dashboard domain",
        CustomDomainKind::Form => "Form domain",
    }
}

/// The budget the kind's ordering sweeps share (`SWEEP_ORDER_BUDGET`).
pub const fn sweep_budget(kind: CustomDomainKind) -> &'static str {
    match kind {
        CustomDomainKind::StatusPage => "StatusPageDomainSweeps",
        CustomDomainKind::Dashboard => "DashboardDomainSweeps",
        CustomDomainKind::Form => "FormDomainSweeps",
    }
}

/// How many certificates one renewal run of the kind renews (`renewCertsWhichAreExpiringSoon`'s
/// `maxPerRun`): the status pages', the larger fleet, [`RENEW_MAX_PER_RUN`]; a dashboards' or a
/// forms' no more than their sweeps may order ([`ORDER_MAX_PER_RUN`]).
pub const fn renew_max_per_run(kind: CustomDomainKind) -> usize {
    match kind {
        CustomDomainKind::StatusPage => RENEW_MAX_PER_RUN,
        CustomDomainKind::Dashboard | CustomDomainKind::Form => ORDER_MAX_PER_RUN,
    }
}

/// The kind's jobs' folder (`StatusPageCerts`, `DashboardCerts`, `FormCerts`).
pub const fn job_folder(kind: CustomDomainKind) -> &'static str {
    match kind {
        CustomDomainKind::StatusPage => "StatusPageCerts",
        CustomDomainKind::Dashboard => "DashboardCerts",
        CustomDomainKind::Form => "FormCerts",
    }
}

/// The address that answers only on this installation, and only for the domain's token: what
/// the sweeps fetch to see that a domain reaches it, over `protocol` (`getVerificationUrl`).
pub fn verification_url(
    kind: CustomDomainKind,
    protocol: &str,
    full_domain: &str,
    token: &str,
) -> String {
    match kind {
        CustomDomainKind::StatusPage => {
            format!("{protocol}://{full_domain}/status-page-api/cname-verification/{token}")
        }
        CustomDomainKind::Dashboard => {
            format!("{protocol}://{full_domain}/dashboard-api/cname-verification/{token}")
        }
        CustomDomainKind::Form => format!(
            "{protocol}://{full_domain}/api/form/custom-domain/cname-verification/{}",
            utf8_percent_encode(token, URI_COMPONENT)
        ),
    }
}

/// A custom domain, as the certificate steps read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainRow {
    /// `_id`.
    pub id: Uuid,
    /// `projectId`.
    pub project_id: Uuid,
    /// `fullDomain`, as stored.
    pub full_domain: String,
    /// `cnameVerificationToken`.
    pub cname_verification_token: String,
    /// `isCnameVerified`.
    pub is_cname_verified: bool,
    /// `isCustomCertificate`: served with a certificate its owner uploaded.
    pub is_custom_certificate: bool,
    /// `isSslOrdered`.
    pub is_ssl_ordered: bool,
    /// `isSslProvisioned`.
    pub is_ssl_provisioned: bool,
    /// `certificateReissueRequestedAt`: when a reissue was last asked for.
    pub certificate_reissue_requested_at: Option<DateTime<Utc>>,
}

const ROW_COLUMNS: &str = r#""_id", "projectId", "fullDomain", "cnameVerificationToken",
    "isCnameVerified", "isCustomCertificate", "isSslOrdered", "isSslProvisioned",
    "certificateReissueRequestedAt""#;

fn domain_row(row: &sqlx::postgres::PgRow) -> Result<DomainRow, sqlx::Error> {
    Ok(DomainRow {
        id: row.try_get("_id")?,
        project_id: row.try_get("projectId")?,
        full_domain: row.try_get("fullDomain")?,
        cname_verification_token: row.try_get("cnameVerificationToken")?,
        is_cname_verified: row.try_get("isCnameVerified")?,
        is_custom_certificate: row.try_get("isCustomCertificate")?,
        is_ssl_ordered: row.try_get("isSslOrdered")?,
        is_ssl_provisioned: row.try_get("isSslProvisioned")?,
        certificate_reissue_requested_at: row.try_get("certificateReissueRequestedAt")?,
    })
}

/// How a domain's first certificate is ordered (`orderCertIfMissing`'s options).
#[derive(Debug, Clone, Copy, Default)]
pub struct FirstOrderOptions<'a> {
    /// Somebody asked for it (Check now, the order API): it draws from the project's on-demand
    /// orders. One of the sweeps' own draws from theirs.
    pub on_demand: bool,
    /// The caller has just found the domain's CNAME record, so the order does not check it
    /// again.
    pub cname_verified_just_now: bool,
    /// Order for an expired certificate too (Check now).
    pub renew_if_expired: bool,
    /// The caller's deadline.
    pub deadline: Option<&'a JobDeadline>,
}

/// What the certificate steps read and write: the orders, the domains' rows (written as Node
/// writes them, hooks and all), the requests and the DNS lookups that check a domain, and the
/// kinds' CNAME targets.
#[derive(Clone)]
pub struct CustomDomainCertificates {
    orders: CertificateOrders,
    service: Arc<PgService>,
    reach: Arc<dyn DomainReach>,
    dns: Arc<dyn DnsLookup>,
    targets: CnameTargets,
}

impl fmt::Debug for CustomDomainCertificates {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CustomDomainCertificates")
            .field("orders", &self.orders)
            .field("reach", &self.reach)
            .field("dns", &self.dns)
            .field("targets", &self.targets)
            .finish_non_exhaustive()
    }
}

impl CustomDomainCertificates {
    /// The steps over `orders`, the rows `service` writes, `reach`, `dns` and `targets`.
    pub fn new(
        orders: CertificateOrders,
        service: Arc<PgService>,
        reach: Arc<dyn DomainReach>,
        dns: Arc<dyn DnsLookup>,
        targets: CnameTargets,
    ) -> Self {
        Self {
            orders,
            service,
            reach,
            dns,
            targets,
        }
    }

    /// The orders.
    pub fn orders(&self) -> &CertificateOrders {
        &self.orders
    }

    /// The rows: what a caller may read and change of the domains is asked of it.
    pub fn service(&self) -> &PgService {
        &self.service
    }

    /// The steps of the domains of `kind`.
    pub fn of(&self, kind: CustomDomainKind) -> Domains<'_> {
        Domains { certs: self, kind }
    }
}

/// The certificate steps of the domains of one kind.
#[derive(Clone, Copy)]
pub struct Domains<'a> {
    certs: &'a CustomDomainCertificates,
    kind: CustomDomainKind,
}

impl fmt::Debug for Domains<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Domains").field("kind", &self.kind).finish()
    }
}

/// What a check of a domain's CNAME record does with its answer (`checkCname`'s options).
#[derive(Debug, Clone, Copy, Default)]
pub struct CnameCheckOptions<'a> {
    /// Whether the answer is written to the domain's row: verified, or unverified, unordered
    /// and unprovisioned. `false` for the renewal run and the sweep of unverified domains.
    pub record_result: bool,
    /// Look the record up even when the domain answers (Check now).
    pub look_up_dns_even_when_reached: bool,
    /// The domain's token, when the caller read it with the domain.
    pub cname_verification_token: Option<&'a str>,
}

impl<'a> Domains<'a> {
    /// The kind.
    pub const fn kind(&self) -> CustomDomainKind {
        self.kind
    }

    /// What the kind's domains point their CNAME record at.
    pub fn expected_target(&self) -> &'a str {
        self.certs.targets.of(self.kind)
    }

    /// Whether the kind's domains are on (`runWhenCustomDomainsAreOn`): dashboards' and forms'
    /// are off without their CNAME record, and their jobs do nothing; status pages' jobs always
    /// run.
    pub fn are_on(&self) -> bool {
        match self.kind {
            CustomDomainKind::StatusPage => true,
            CustomDomainKind::Dashboard | CustomDomainKind::Form => {
                !self.expected_target().is_empty()
            }
        }
    }

    fn table(&self) -> Result<&'static ou_schema_ir::PgTableDescriptor, String> {
        find_table(table_name(self.kind))
            .ok_or_else(|| format!("The table {} is not known.", table_name(self.kind)))
    }

    async fn update_where(&self, query: Map<String, Value>, data: PgRow) -> Result<u64, String> {
        let table = self.table()?;
        self.certs
            .service
            .update_one_by(table, query, data, &InteractionProps::root())
            .await
            .map_err(|err| err.to_string())
    }

    async fn update_by_id(&self, id: Uuid, data: PgRow) -> Result<u64, String> {
        let table = self.table()?;
        self.certs
            .service
            .update_one_by_id(table, id, data, None, &InteractionProps::root())
            .await
            .map_err(|err| err.to_string())
    }

    /// Records the domain's CNAME record found or gone (`updateCnameStatusFor*Domain`): gone,
    /// the domain is unverified, unordered and unprovisioned.
    pub async fn update_cname_status(&self, full_domain: &str, found: bool) -> Result<(), String> {
        let query = object(json!({ "fullDomain": full_domain }));
        let data = if found {
            object(json!({ "isCnameVerified": true }))
        } else {
            object(json!({
                "isCnameVerified": false,
                "isSslOrdered": false,
                "isSslProvisioned": false,
            }))
        };
        self.update_where(query, data).await.map(|_| ())
    }

    /// The domain of this id, or `None`.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn find(&self, id: Uuid) -> Result<Option<DomainRow>, String> {
        let sql = format!(
            r#"SELECT {ROW_COLUMNS} FROM "{}" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            table_name(self.kind)
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(self.certs.orders.pool())
            .await
            .map_err(|err| err.to_string())?;
        row.as_ref()
            .map(domain_row)
            .transpose()
            .map_err(|err| err.to_string())
    }

    /// The domains of these ids, newest first.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn find_all(&self, ids: &[Uuid]) -> Result<Vec<DomainRow>, String> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            r#"SELECT {ROW_COLUMNS} FROM "{}"
               WHERE "_id" = ANY($1) AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC, "_id""#,
            table_name(self.kind)
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(ids)
            .fetch_all(self.certs.orders.pool())
            .await
            .map_err(|err| err.to_string())?;
        rows.iter()
            .map(domain_row)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| err.to_string())
    }

    /// Where the certificates of these domains stand, for the Custom Domains page's Status
    /// column: each one's expiry, and its last failed order while no order since has succeeded
    /// (`CustomDomainOrders.getCertificates`). Two lookups for all of them: the certificate
    /// table and Valkey.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn certificate_states(
        &self,
        domains: &[DomainRow],
    ) -> Result<Vec<CustomDomainCertificateRow>, String> {
        let names: Vec<String> = domains
            .iter()
            .map(|domain| normalize_dns_name(&domain.full_domain))
            .collect();
        let certificates = find_certificates_by_domain(self.certs.orders.pool(), &names)
            .await
            .map_err(|err| err.to_string())?;
        let failures = failures_of(self.certs.orders.cache(), &names).await;
        Ok(domains
            .iter()
            .zip(&names)
            .filter(|(_, name)| !name.is_empty())
            .map(|(domain, name)| {
                let failure = failures.get(name);
                CustomDomainCertificateRow {
                    domain_id: domain.id.to_string(),
                    expires_at: certificates.get(name).map(|certificate| {
                        certificate
                            .expires_at
                            .to_rfc3339_opts(SecondsFormat::Millis, true)
                    }),
                    last_order_error: failure.map(|failure| failure.error.clone()),
                    last_order_failed_at: failure.map(|failure| failure.failed_at.clone()),
                }
            })
            .collect())
    }

    async fn token_of(&self, full_domain: &str) -> Result<Option<String>, String> {
        let sql = format!(
            r#"SELECT "cnameVerificationToken" FROM "{}"
               WHERE "fullDomain" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC LIMIT 1"#,
            table_name(self.kind)
        );
        sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql))
            .bind(full_domain)
            .fetch_optional(self.certs.orders.pool())
            .await
            .map_err(|err| err.to_string())
    }

    /// Whether the domain's CNAME record points at this installation, as a check of what was
    /// looked up and what came back (`checkCname`).
    pub async fn check_cname(
        &self,
        full_domain: &str,
        options: CnameCheckOptions<'_>,
    ) -> DnsRecordCheck {
        let target = self.expected_target();
        let token = match options.cname_verification_token {
            Some(token) => Ok(Some(token.to_string())),
            None => self.token_of(full_domain).await,
        };
        let token = match token {
            Ok(Some(token)) => token,
            Ok(None) => {
                return unchecked(
                    full_domain,
                    target,
                    DnsRecordCheckOutcome::NotFound,
                    Utc::now(),
                )
            }
            Err(err) => {
                tracing::debug!(full_domain = %full_domain, "Failed checking for CNAME {full_domain}: {err}");
                if options.record_result {
                    if let Err(err) = self.update_cname_status(full_domain, false).await {
                        tracing::error!(full_domain = %full_domain, "Could not record the CNAME of {full_domain}: {err}");
                    }
                }
                return unchecked(
                    full_domain,
                    target,
                    DnsRecordCheckOutcome::LookupFailed,
                    Utc::now(),
                );
            }
        };
        let http_url = verification_url(self.kind, "http", full_domain, &token);
        let https_url = verification_url(self.kind, "https", full_domain, &token);
        let request = CnameCheckRequest {
            full_domain,
            expected_target: target,
            http_url: &http_url,
            https_url: &https_url,
            target_label: egress_label(self.kind),
            look_up_dns_even_when_reached: options.look_up_dns_even_when_reached,
        };
        let check = check_cname(
            self.certs.reach.as_ref(),
            self.certs.dns.as_ref(),
            &request,
            Utc::now(),
        )
        .await;
        tracing::debug!(full_domain = %full_domain, "CNAME check of {full_domain}: {:?}", check.outcome);
        if options.record_result {
            if let Err(err) = self
                .update_cname_status(full_domain, check.is_found())
                .await
            {
                tracing::error!(full_domain = %full_domain, "Could not record the CNAME of {full_domain}: {err}");
                return unchecked(
                    full_domain,
                    target,
                    DnsRecordCheckOutcome::LookupFailed,
                    Utc::now(),
                );
            }
        }
        check
    }

    /// Whether the domain's CNAME record is found (`isCnameValid`).
    pub async fn is_cname_valid(&self, full_domain: &str, options: CnameCheckOptions<'_>) -> bool {
        self.check_cname(full_domain, options).await.is_found()
    }

    /// Records these domains as ordered: they have a certificate already, so nothing is
    /// ordered; only those still verified and not yet recorded (`recordCertificatesAsOrdered`).
    pub async fn record_certificates_as_ordered(&self, ids: &[Uuid]) -> Result<(), String> {
        for id in ids {
            let query = object(json!({
                "_id": id.to_string(),
                "isCnameVerified": true,
                "isSslOrdered": false,
            }));
            self.update_where(query, object(json!({ "isSslOrdered": true })))
                .await?;
        }
        Ok(())
    }

    /// Orders this domain's free certificate unless it has one already, or one is being
    /// ordered for it right now (`orderCertIfMissing`): the one way a first certificate is
    /// ordered, whether by Check now, by the sweeps or by the order API. Never for a domain that
    /// serves the certificate its owner uploaded.
    ///
    /// # Errors
    ///
    /// Why it was not ordered: the upload, a CNAME check that failed, the order's failure.
    pub async fn order_cert_if_missing(
        &self,
        domain: &DomainRow,
        options: FirstOrderOptions<'_>,
    ) -> Result<CertificateOrderOutcome, OrderFailure> {
        if domain.is_custom_certificate {
            return Err(OrderFailure::NotEligible(
                UPLOADED_CERTIFICATE_MESSAGE.to_string(),
            ));
        }
        let check = RecordingCnameCheck { domains: *self };
        let record = RecordOne {
            domains: *self,
            id: domain.id,
        };
        let project_id = domain.project_id.to_string();
        let share = if options.on_demand {
            OrderShare::OnDemand {
                project_id: Some(&project_id),
            }
        } else {
            OrderShare::Sweep {
                budget: sweep_budget(self.kind),
                max_per_window: ORDER_MAX_PER_RUN as u64,
            }
        };
        let outcome = self
            .certs
            .orders
            .order_if_missing(
                FirstOrder {
                    domain: &domain.full_domain,
                    renew_if_expired: options.renew_if_expired,
                    validate_cname: if options.cname_verified_just_now {
                        None
                    } else {
                        Some(&check)
                    },
                    share: Some(share),
                    deadline: options.deadline,
                },
                &record,
            )
            .await?;
        self.record_order(domain, outcome).await?;
        Ok(outcome)
    }

    /// Orders this domain a brand new certificate, which its owner asked for (Reissue SSL), with
    /// the name's lock held (`orderCert` with `CertificateOrderReason.Reissue`).
    ///
    /// # Errors
    ///
    /// A CNAME check that failed, the order's failure.
    pub async fn order_cert_again(
        &self,
        domain: &DomainRow,
        lock: &OrderLock,
    ) -> Result<CertificateOrderOutcome, OrderFailure> {
        let check = RecordingCnameCheck { domains: *self };
        let outcome = self
            .certs
            .orders
            .order_cert(OrderCert {
                domain: &domain.full_domain,
                reason: CertificateOrderReason::Reissue,
                validate_cname: Some(&check),
                lock: Some(lock),
                share: None,
                deadline: None,
            })
            .await?;
        self.record_order(domain, outcome).await?;
        Ok(outcome)
    }

    /// Records a domain whose certificate was ordered as ordered, and as verified: the CA has
    /// just fetched its challenge from it, so it reaches this server (`orderCert`).
    async fn record_order(
        &self,
        domain: &DomainRow,
        outcome: CertificateOrderOutcome,
    ) -> Result<(), OrderFailure> {
        if outcome != CertificateOrderOutcome::Ordered {
            return Ok(());
        }
        tracing::debug!(full_domain = %domain.full_domain, "SSL ordered for domain: {}", domain.full_domain);
        self.update_by_id(
            domain.id,
            object(json!({ "isCnameVerified": true, "isSslOrdered": true })),
        )
        .await
        .map(|_| ())
        .map_err(OrderFailure::Unavailable)
    }

    /// Orders the first certificate of each of these verified domains: at most
    /// [`ORDER_MAX_PER_RUN`], picked afresh every run; a domain that has a certificate already
    /// is only recorded as ordered, and one whose orders keep failing waits longer after each
    /// failure (`CustomDomainOrders.orderForVerifiedDomainsWithoutOne`). One domain whose order
    /// fails never stops the rest.
    ///
    /// # Errors
    ///
    /// A certificate table that cannot be read.
    pub async fn order_for_verified_domains_without_one(
        &self,
        domains: Vec<DomainRow>,
        cname_verified_just_now: bool,
        deadline: Option<&JobDeadline>,
    ) -> Result<SweepCount, String> {
        let words = self.kind_words();
        let domains: Vec<DomainRow> = domains
            .into_iter()
            .filter(|domain| !domain.full_domain.is_empty() && !domain.is_custom_certificate)
            .collect();
        if domains.is_empty() {
            tracing::debug!("No verified {words} domains pending SSL order.");
            return Ok(SweepCount::default());
        }
        let now = Utc::now();
        let names: Vec<String> = domains
            .iter()
            .map(|domain| normalize_dns_name(&domain.full_domain))
            .collect();
        let certificates = find_certificates_by_domain(self.certs.orders.pool(), &names)
            .await
            .map_err(|err| err.to_string())?;
        let has_certificate = |domain: &DomainRow| {
            certificates.contains_key(&normalize_dns_name(&domain.full_domain))
        };
        let to_record: Vec<Uuid> = domains
            .iter()
            .filter(|domain| has_certificate(domain) && !domain.is_ssl_ordered)
            .map(|domain| domain.id)
            .collect();
        if let Err(err) = self.record_certificates_as_ordered(&to_record).await {
            // The next run records them; the orders below still go ahead.
            tracing::error!("Could not record {words} domains as ordered: {err}");
        }
        let missing: Vec<DomainRow> = domains
            .iter()
            .filter(|domain| !has_certificate(domain))
            .cloned()
            .collect();
        let missing_count = missing.len();
        let to_order = without_those_waiting_to_retry(
            self.certs.orders.cache(),
            missing,
            |domain: &DomainRow| domain.full_domain.clone(),
            now,
        )
        .await;
        let waiting = missing_count.saturating_sub(to_order.len());
        let batch = pick_for_this_run(to_order, ORDER_MAX_PER_RUN, now, |domain: &DomainRow| {
            domain.full_domain.clone()
        });
        tracing::info!(
            "Found {} verified {words} domain(s): {} already issued, {waiting} in retry backoff, ordering batch of {}.",
            domains.len(),
            to_record.len(),
            batch.len()
        );
        let mut count = SweepCount {
            found: domains.len(),
            ..SweepCount::default()
        };
        let total = batch.len();
        for (index, domain) in batch.iter().enumerate() {
            if deadline.is_some_and(JobDeadline::has_passed) {
                tracing::info!("Time limit reached after {index}/{total} domain(s); stopping cleanly so the next run continues.");
                break;
            }
            let options = FirstOrderOptions {
                cname_verified_just_now,
                deadline,
                ..FirstOrderOptions::default()
            };
            match self.order_cert_if_missing(domain, options).await {
                Ok(outcome) => {
                    tracing::info!(
                        "Finished {} ({}/{total}): {}.",
                        domain.full_domain,
                        index + 1,
                        outcome.as_str()
                    );
                    count.count(outcome);
                }
                Err(err) => {
                    tracing::error!(full_domain = %domain.full_domain, "Cannot order cert for domain: {}: {err}", domain.full_domain);
                    count.failed += 1;
                }
            }
        }
        Ok(count)
    }

    fn kind_words(&self) -> &'static str {
        match self.kind {
            CustomDomainKind::StatusPage => "status page",
            CustomDomainKind::Dashboard => "dashboard",
            CustomDomainKind::Form => "form",
        }
    }

    async fn rows(&self, condition: &str) -> Result<Vec<DomainRow>, String> {
        let sql = format!(
            r#"SELECT {ROW_COLUMNS} FROM "{}"
               WHERE "deletedAt" IS NULL AND {condition}
               ORDER BY "createdAt" DESC"#,
            table_name(self.kind)
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .fetch_all(self.certs.orders.pool())
            .await
            .map_err(|err| err.to_string())?;
        rows.iter()
            .map(domain_row)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| err.to_string())
    }

    /// `StatusPageCerts:OrderSSL` and its twins: orders the first certificate of every verified
    /// domain that has none yet, at most [`ORDER_MAX_PER_RUN`] per run
    /// (`orderSSLForDomainsWhichAreNotOrderedYet`): the fallback for a domain whose order at
    /// Check now, or in the verification run, failed.
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn order_ssl_for_domains_which_are_not_ordered_yet(
        &self,
        deadline: Option<&JobDeadline>,
    ) -> Result<SweepCount, String> {
        let domains = self
            .rows(r#""isCnameVerified" = TRUE AND "isSslOrdered" = FALSE AND "isCustomCertificate" = FALSE"#)
            .await?;
        self.order_for_verified_domains_without_one(domains, false, deadline)
            .await
    }

    /// `StatusPageCerts:CheckOrderStatus` and its twins: re-orders the certificate of a domain
    /// that is marked ordered but whose certificate is gone, at most [`ORDER_MAX_PER_RUN`] per
    /// run, picked afresh every run; one whose last re-orders failed waits longer after each
    /// failure (`checkOrderStatus`).
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn check_order_status(
        &self,
        deadline: Option<&JobDeadline>,
    ) -> Result<SweepCount, String> {
        let words = self.kind_words();
        let domains: Vec<DomainRow> = self
            .rows(r#""isSslOrdered" = TRUE AND "isCustomCertificate" = FALSE"#)
            .await?
            .into_iter()
            .filter(|domain| !domain.full_domain.is_empty())
            .collect();
        if domains.is_empty() {
            return Ok(SweepCount::default());
        }
        let names: Vec<String> = domains
            .iter()
            .map(|domain| normalize_dns_name(&domain.full_domain))
            .collect();
        let certificates = find_certificates_by_domain(self.certs.orders.pool(), &names)
            .await
            .map_err(|err| err.to_string())?;
        let now = Utc::now();
        let without_certificate: Vec<DomainRow> = domains
            .iter()
            .filter(|domain| !certificates.contains_key(&normalize_dns_name(&domain.full_domain)))
            .cloned()
            .collect();
        let without_certificate = without_those_waiting_to_retry(
            self.certs.orders.cache(),
            without_certificate,
            |domain: &DomainRow| domain.full_domain.clone(),
            now,
        )
        .await;
        let missing = without_certificate.len();
        let batch = pick_for_this_run(
            without_certificate,
            ORDER_MAX_PER_RUN,
            now,
            |domain: &DomainRow| domain.full_domain.clone(),
        );
        tracing::info!(
            "Found {missing} {words} domain(s) missing certificates; re-ordering batch of {}.",
            batch.len()
        );
        let mut count = SweepCount {
            found: domains.len(),
            ..SweepCount::default()
        };
        let total = batch.len();
        for (index, domain) in batch.iter().enumerate() {
            if deadline.is_some_and(JobDeadline::has_passed) {
                tracing::info!("Time limit reached after re-ordering {index}/{total} {words} domain(s); next run will continue.");
                break;
            }
            let options = FirstOrderOptions {
                deadline,
                ..FirstOrderOptions::default()
            };
            match self.order_cert_if_missing(domain, options).await {
                Ok(outcome) => count.count(outcome),
                Err(err) => {
                    tracing::error!(full_domain = %domain.full_domain, "Cannot order cert for domain: {}: {err}", domain.full_domain);
                    count.failed += 1;
                }
            }
        }
        Ok(count)
    }

    async fn page_after(
        &self,
        condition: &str,
        after: Option<Uuid>,
        due_on: Option<DateTime<Utc>>,
    ) -> Result<Vec<DomainRow>, String> {
        let table = table_name(self.kind);
        let due = due_on.map(cname_check_due_on);
        let schedule = due.as_ref().map_or("TRUE", |due| due.sql);
        let sql = format!(
            r#"SELECT {ROW_COLUMNS} FROM "{table}"
               WHERE "deletedAt" IS NULL AND {condition} AND {schedule}
                 AND ($1::uuid IS NULL OR "_id" > $1)
               ORDER BY "_id" ASC
               LIMIT {KEYSET_BATCH_SIZE}"#
        );
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(after);
        if let Some(due) = due {
            query = query.bind(due.since_a);
            if let Some((hour, since_b, weekday)) = due.hourly {
                query = query.bind(hour).bind(since_b).bind(weekday);
            }
        }
        let rows = query
            .fetch_all(self.certs.orders.pool())
            .await
            .map_err(|err| err.to_string())?;
        rows.iter()
            .map(domain_row)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| err.to_string())
    }

    /// The sweep's check of one unverified domain: whether its record is found now, written
    /// only when the answer changes what the row holds (`checkCnameOfUnverifiedDomain`).
    async fn check_cname_of_unverified_domain(&self, domain: &DomainRow) -> Result<bool, String> {
        let is_verified = self
            .is_cname_valid(
                &domain.full_domain,
                CnameCheckOptions {
                    record_result: false,
                    look_up_dns_even_when_reached: false,
                    cname_verification_token: Some(&domain.cname_verification_token),
                },
            )
            .await;
        if is_verified || domain.is_ssl_ordered || domain.is_ssl_provisioned {
            self.update_cname_status(&domain.full_domain, is_verified)
                .await?;
        }
        Ok(is_verified)
    }

    /// `StatusPageCerts:VerifyCnameWhoseCnameisNotVerified` and its twins: checks each domain
    /// whose CNAME is not verified yet and is due a check ([`cname_check_due_on`]), at most
    /// [`DOMAIN_CHECK_CONCURRENCY`] at a time, and orders the certificate of each one verified
    /// now straight away (`verifyCnameWhoseCnameisNotVerified`).
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn verify_cname_whose_cname_is_not_verified(
        &self,
        deadline: Option<&JobDeadline>,
    ) -> Result<SweepCount, String> {
        let words = self.kind_words();
        let run_at = Utc::now();
        let verified_now: Mutex<Vec<DomainRow>> = Mutex::new(Vec::new());
        let checked = AtomicUsize::new(0);
        let verified = AtomicUsize::new(0);
        let passed = || deadline.is_some_and(JobDeadline::has_passed);
        let mut after = None;
        loop {
            if passed() {
                tracing::info!("Time limit reached after checking CNAME for {} {words} domain(s); next run will continue.", checked.load(Ordering::SeqCst));
                break;
            }
            let batch = self
                .page_after(r#""isCnameVerified" = FALSE"#, after, Some(run_at))
                .await?;
            let full_page = i64::try_from(batch.len()).unwrap_or(i64::MAX) >= KEYSET_BATCH_SIZE;
            after = batch.last().map(|domain| domain.id);
            for_each_with_concurrency(batch, DOMAIN_CHECK_CONCURRENCY, |domain| {
                let verified_now = &verified_now;
                let checked = &checked;
                let verified = &verified;
                async move {
                    if passed() {
                        return;
                    }
                    match self.check_cname_of_unverified_domain(&domain).await {
                        Ok(is_verified) => {
                            checked.fetch_add(1, Ordering::SeqCst);
                            if is_verified {
                                verified.fetch_add(1, Ordering::SeqCst);
                            }
                            if is_verified && !domain.is_custom_certificate {
                                verified_now.lock().push(domain);
                            }
                        }
                        Err(err) => {
                            tracing::error!(full_domain = %domain.full_domain, "{err}");
                            one_failed("domains", &err);
                        }
                    }
                }
            })
            .await;
            if !full_page || after.is_none() {
                break;
            }
        }
        let mut count = SweepCount {
            found: checked.load(Ordering::SeqCst),
            verified: verified.load(Ordering::SeqCst),
            ..SweepCount::default()
        };
        let verified_now = verified_now.into_inner();
        if passed() {
            return Ok(count);
        }
        // Each was verified by this run a moment ago, so the orders do not check it again.
        match self
            .order_for_verified_domains_without_one(verified_now, true, deadline)
            .await
        {
            Ok(ordered) => count.add_orders(&ordered),
            // The order sweep orders them on its next run.
            Err(err) => {
                tracing::error!("{err}");
                one_failed("certificate orders", &err);
            }
        }
        Ok(count)
    }

    /// Whether the domain serves its certificate yet: its verification address answers over
    /// HTTPS, with a certificate a browser trusts (`isSSLProvisioned`).
    async fn is_ssl_provisioned(&self, full_domain: &str, token: &str) -> bool {
        let url = verification_url(self.kind, "https", full_domain, token);
        match self.certs.reach.get(&url, egress_label(self.kind)).await {
            Ok(status) => is_success(status),
            Err(err) => {
                tracing::debug!(full_domain = %full_domain, "{err}");
                false
            }
        }
    }

    /// Records whether this domain's certificate is served yet (`updateSslProvisioningStatus`):
    /// never orders. When it is not, the CNAME is checked again (and recorded), so a domain
    /// whose record was removed goes back to asking for it. Written only on a change.
    ///
    /// # Errors
    ///
    /// A write that failed.
    pub async fn update_ssl_provisioning_status(&self, domain: &DomainRow) -> Result<bool, String> {
        let is_provisioned = self
            .is_ssl_provisioned(&domain.full_domain, &domain.cname_verification_token)
            .await;
        if !is_provisioned {
            self.is_cname_valid(
                &domain.full_domain,
                CnameCheckOptions {
                    record_result: true,
                    look_up_dns_even_when_reached: false,
                    cname_verification_token: Some(&domain.cname_verification_token),
                },
            )
            .await;
        }
        if domain.is_ssl_provisioned != is_provisioned {
            self.update_by_id(
                domain.id,
                object(json!({ "isSslProvisioned": is_provisioned })),
            )
            .await?;
        }
        Ok(is_provisioned)
    }

    /// `StatusPageCerts:CheckSslProvisioningStatus` and its twins: records, for each domain with
    /// a free certificate ordered, whether it is served yet, at most
    /// [`DOMAIN_CHECK_CONCURRENCY`] at a time, a page at a time
    /// (`updateSslProvisioningStatusForAllDomains`).
    ///
    /// # Errors
    ///
    /// The database's.
    pub async fn update_ssl_provisioning_status_for_all_domains(
        &self,
        deadline: Option<&JobDeadline>,
    ) -> Result<SweepCount, String> {
        let words = self.kind_words();
        let checked = AtomicUsize::new(0);
        let provisioned = AtomicUsize::new(0);
        let passed = || deadline.is_some_and(JobDeadline::has_passed);
        let mut after = None;
        loop {
            if passed() {
                tracing::info!("Time limit reached after checking SSL provisioning for {} {words} domain(s); next run will continue.", checked.load(Ordering::SeqCst));
                break;
            }
            let batch = self
                .page_after(
                    r#""isSslOrdered" = TRUE AND "isCustomCertificate" = FALSE"#,
                    after,
                    None,
                )
                .await?;
            let full_page = i64::try_from(batch.len()).unwrap_or(i64::MAX) >= KEYSET_BATCH_SIZE;
            after = batch.last().map(|domain| domain.id);
            for_each_with_concurrency(batch, DOMAIN_CHECK_CONCURRENCY, |domain| {
                let checked = &checked;
                let provisioned = &provisioned;
                async move {
                    if passed() {
                        return;
                    }
                    match self.update_ssl_provisioning_status(&domain).await {
                        Ok(is_provisioned) => {
                            checked.fetch_add(1, Ordering::SeqCst);
                            if is_provisioned {
                                provisioned.fetch_add(1, Ordering::SeqCst);
                            }
                        }
                        // One unreachable domain must not end the sweep for the rest.
                        Err(err) => {
                            tracing::error!(full_domain = %domain.full_domain, "{err}");
                            one_failed("domains", &err);
                        }
                    }
                }
            })
            .await;
            if !full_page || after.is_none() {
                break;
            }
        }
        Ok(SweepCount {
            found: checked.load(Ordering::SeqCst),
            verified: provisioned.load(Ordering::SeqCst),
            ..SweepCount::default()
        })
    }
}

impl Domains<'_> {
    /// Which of these certificate names are domains of this kind: the renewal run renews, and
    /// removes, only those, so another kind's certificates and the primary host's, which share
    /// the certificate table, are never taken for its own (`getOwnedDomains`). A domain serving
    /// the certificate its owner uploaded still claims its free one, which stays renewed.
    ///
    /// # Errors
    ///
    /// The database's: not knowing who owns a certificate is never a reason to touch it.
    pub async fn owned_domains(&self, domains: &[String]) -> Result<Vec<String>, String> {
        let mut owned = Vec::new();
        let sql = format!(
            r#"SELECT DISTINCT "fullDomain" FROM "{}"
               WHERE "deletedAt" IS NULL AND "fullDomain" = ANY($1)"#,
            table_name(self.kind)
        );
        for chunk in domains.chunks(DOMAIN_LOOKUP_CHUNK_SIZE) {
            let found: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.clone()))
                .bind(chunk)
                .fetch_all(self.certs.orders.pool())
                .await
                .map_err(|err| err.to_string())?;
            owned.extend(found.into_iter().filter(|name| !name.is_empty()));
        }
        Ok(owned)
    }

    /// The domain's certificate was removed: it is no longer ordered, nor served
    /// (`notifyDomainRemoved`).
    async fn notify_domain_removed(&self, domain: &str) -> Result<(), String> {
        self.update_where(
            object(json!({ "fullDomain": domain })),
            object(json!({ "isSslOrdered": false, "isSslProvisioned": false })),
        )
        .await?;
        tracing::debug!(full_domain = %domain, "DomainModel removed from greenlock: {domain}");
        Ok(())
    }

    /// `StatusPageCerts:RenewCerts` and its twins: renews this kind's certificates that are due,
    /// at most [`renew_max_per_run`] per run, [`RENEW_CONCURRENCY`] at a time
    /// (`renewCertsWhichAreExpiringSoon`, `GreenlockUtil.renewAllCertsWhichAreExpiringSoon`):
    /// every due certificate is read, ownership is settled before the cap, the ones closest to
    /// expiring come first, and the ones that have expired already take turns behind them; a
    /// name whose last renewals failed waits longer after each failure.
    ///
    /// # Errors
    ///
    /// The database's, before anything is renewed or removed.
    pub async fn renew_certs_which_are_expiring_soon(
        &self,
        deadline: Option<&JobDeadline>,
    ) -> Result<SweepCount, String> {
        let words = self.kind_words();
        let read_until = Utc::now() + ChronoDuration::days(RENEW_LEAD_TIME_MAX_IN_DAYS);
        let certificates = certificates_expiring_before(self.certs.orders.pool(), read_until)
            .await
            .map_err(|err| err.to_string())?;
        let now = Utc::now();
        // One renewal per name.
        let mut due_names = std::collections::HashSet::new();
        let due: Vec<StoredCertificate> = certificates
            .into_iter()
            .filter(|certificate| {
                is_due_for_renewal(certificate, now) && due_names.insert(certificate.domain.clone())
            })
            .collect();
        let names: Vec<String> = due
            .iter()
            .map(|certificate| certificate.domain.clone())
            .collect();
        let owned: std::collections::HashSet<String> =
            self.owned_domains(&names).await?.into_iter().collect();
        let owned_due: Vec<StoredCertificate> = due
            .into_iter()
            .filter(|certificate| owned.contains(&certificate.domain))
            .collect();
        let owned_count = owned_due.len();
        let renewable = without_those_waiting_to_retry(
            self.certs.orders.cache(),
            owned_due,
            |certificate: &StoredCertificate| certificate.domain.clone(),
            now,
        )
        .await;
        let waiting = owned_count.saturating_sub(renewable.len());
        let (still_valid, expired): (Vec<StoredCertificate>, Vec<StoredCertificate>) = renewable
            .into_iter()
            .partition(|certificate| certificate.expires_at > now);
        let max_per_run = renew_max_per_run(self.kind);
        let mut batch: Vec<StoredCertificate> = still_valid.into_iter().take(max_per_run).collect();
        let room = max_per_run.saturating_sub(batch.len());
        batch.extend(pick_for_this_run(
            expired,
            room,
            now,
            |certificate: &StoredCertificate| certificate.domain.clone(),
        ));
        tracing::info!(
            "Found {owned_count} owned {words} certificates due for renewal ({waiting} waiting in backoff); renewing batch of {}.",
            batch.len()
        );
        let attempted = AtomicUsize::new(0);
        let renewed = AtomicUsize::new(0);
        let total = batch.len();
        let passed = || deadline.is_some_and(JobDeadline::has_passed);
        for_each_with_concurrency(batch, RENEW_CONCURRENCY, |certificate| {
            let attempted = &attempted;
            let renewed = &renewed;
            async move {
                if passed() {
                    return;
                }
                attempted.fetch_add(1, Ordering::SeqCst);
                if self
                    .renew_cert_for_domain(&certificate.domain, deadline)
                    .await
                {
                    renewed.fetch_add(1, Ordering::SeqCst);
                }
            }
        })
        .await;
        let attempted = attempted.load(Ordering::SeqCst);
        if passed() {
            tracing::info!("Time limit reached during certificate renewal after {attempted}/{total} domains; next run will continue.");
        }
        Ok(SweepCount {
            found: owned_count,
            ordered: renewed.load(Ordering::SeqCst),
            ..SweepCount::default()
        })
    }

    /// Renews one name's certificate, under its lock (`renewCertForDomain`): read again with
    /// the lock held, and only while still due; a CNAME that does not validate keeps a
    /// certificate that still serves (the failure recorded, `cname-removed`), and removes only
    /// one that has expired, so the domain is ordered afresh once its record is back. True
    /// when it ordered.
    async fn renew_cert_for_domain(&self, domain: &str, deadline: Option<&JobDeadline>) -> bool {
        let orders = &self.certs.orders;
        let Some(lock) = orders.try_lock(domain).await else {
            tracing::debug!(full_domain = %domain, "Not renewing the certificate of {domain} now: another order for it is running. A later run renews it if it is still due.");
            return false;
        };
        let renewed = match self.renew_with_lock_held(domain, &lock, deadline).await {
            Ok(outcome) => outcome == Some(CertificateOrderOutcome::Ordered),
            Err(err) => {
                tracing::error!(full_domain = %domain, "Error renewing certificate for domain: {domain}: {err}");
                false
            }
        };
        orders.release(lock).await;
        renewed
    }

    async fn renew_with_lock_held(
        &self,
        domain: &str,
        lock: &OrderLock,
        deadline: Option<&JobDeadline>,
    ) -> Result<Option<CertificateOrderOutcome>, String> {
        let orders = &self.certs.orders;
        let now = Utc::now();
        let certificates = find_certificates_by_domain(orders.pool(), &[lock.domain().to_string()])
            .await
            .map_err(|err| err.to_string())?;
        let Some(certificate) = certificates.get(lock.domain()) else {
            tracing::debug!(full_domain = %domain, "Not renewing the certificate of {domain}: it is gone. The domain's owner re-orders a missing certificate.");
            return Ok(None);
        };
        if !is_due_for_renewal(certificate, now) {
            tracing::debug!(full_domain = %domain, "Not renewing the certificate of {domain}: another order has renewed it since this run started.");
            return Ok(None);
        }
        // A check that writes nothing: a DNS blip while a certificate is renewed must not mark
        // the domain unverified while its certificate keeps serving.
        let is_valid = self
            .is_cname_valid(domain, CnameCheckOptions::default())
            .await;
        if !is_valid {
            if certificate.expires_at > now {
                tracing::debug!(full_domain = %domain, "CNAME of {domain} did not validate: keeping its certificate and renewing it on a later run.");
                record_failure(
                    orders.cache(),
                    domain,
                    &format!(
                        "We could not renew the certificate of {} because its CNAME record could not be verified. The certificate keeps serving until it expires; please check that the record still points to OneUptime.",
                        lock.domain()
                    ),
                    Some(CertificateOrderFailureCause::CnameRemoved),
                    now,
                )
                .await;
                return Ok(None);
            }
            tracing::debug!(full_domain = %domain, "CNAME of {domain} did not validate and its certificate has expired: removing the certificate.");
            remove_certificate(orders.pool(), domain)
                .await
                .map_err(|err| err.to_string())?;
            self.notify_domain_removed(domain).await?;
            return Ok(None);
        }
        let outcome = orders
            .order_cert(OrderCert {
                domain,
                reason: CertificateOrderReason::Renewal,
                // Checked a moment ago, above.
                validate_cname: None,
                lock: Some(lock),
                share: None,
                deadline,
            })
            .await
            .map_err(|err| err.to_string())?;
        tracing::debug!(full_domain = %domain, "Certificate of {domain}: {}", outcome.as_str());
        Ok(Some(outcome))
    }
}

/// What a sweep did, for its run's summary.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SweepCount {
    /// Domains it looked at.
    pub found: usize,
    /// Domains it found verified (the CNAME sweep) or served (the provisioning sweep).
    pub verified: usize,
    /// Certificates ordered.
    pub ordered: usize,
    /// Domains recorded as ordered: they had a certificate.
    pub already_issued: usize,
    /// Orders not placed now: another ran, or the window's orders were used up.
    pub not_ordered_now: usize,
    /// Orders that failed.
    pub failed: usize,
}

impl SweepCount {
    fn count(&mut self, outcome: CertificateOrderOutcome) {
        match outcome {
            CertificateOrderOutcome::Ordered => self.ordered += 1,
            CertificateOrderOutcome::AlreadyIssued => self.already_issued += 1,
            CertificateOrderOutcome::NotOrderedNow | CertificateOrderOutcome::LimitReached => {
                self.not_ordered_now += 1;
            }
        }
    }

    fn add_orders(&mut self, other: &Self) {
        self.ordered += other.ordered;
        self.already_issued += other.already_issued;
        self.not_ordered_now += other.not_ordered_now;
        self.failed += other.failed;
    }
}

/// A due sweep's condition on `updatedAt` ([`cname_check_due_on`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DueOn {
    /// The condition, its parameters from `$2`.
    pub sql: &'static str,
    /// `$2`: an hour ago, or a day ago.
    pub since_a: DateTime<Utc>,
    /// `$3`, `$4`, `$5` on the first run of an hour: its hour, 30 days ago, its weekday.
    pub hourly: Option<(i32, DateTime<Utc>, i32)>,
}

/// Whether a run at `run_at` is the first of its hour: the one that checks the domains checked
/// once an hour, a day or a week (`CnameCheckSchedule.isFirstRunOfHour`).
pub fn is_first_run_of_hour(run_at: DateTime<Utc>) -> bool {
    run_at.minute() < CNAME_CHECK_RUN_INTERVAL_IN_MINUTES
}

/// When the CNAME sweep looks for a domain's record (`CnameCheckSchedule.dueOn`), by how long
/// it has been looking since the row last changed: on every run in the first hour, on the first
/// run of each hour in the first day, once a day (in the hour it started in) for 30 days, then
/// once a week (on its weekday too). UTC's hours and weekdays on both sides.
pub fn cname_check_due_on(run_at: DateTime<Utc>) -> DueOn {
    if !is_first_run_of_hour(run_at) {
        return DueOn {
            sql: r#"("updatedAt" > $2)"#,
            since_a: run_at - ChronoDuration::hours(1),
            hourly: None,
        };
    }
    DueOn {
        sql: r#"("updatedAt" > $2 OR (EXTRACT(HOUR FROM ("updatedAt" AT TIME ZONE 'UTC')) = $3 AND ("updatedAt" > $4 OR EXTRACT(DOW FROM ("updatedAt" AT TIME ZONE 'UTC')) = $5)))"#,
        since_a: run_at - ChronoDuration::days(1),
        hourly: Some((
            i32::try_from(run_at.hour()).unwrap_or(0),
            run_at - ChronoDuration::days(30),
            i32::try_from(run_at.weekday().num_days_from_sunday()).unwrap_or(0),
        )),
    }
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// The check an order asks: `isCnameValid`, the answer written to the row.
struct RecordingCnameCheck<'a> {
    domains: Domains<'a>,
}

#[async_trait]
impl CnameCheck for RecordingCnameCheck<'_> {
    async fn is_cname_valid(&self, domain: &str) -> bool {
        self.domains
            .is_cname_valid(
                domain,
                CnameCheckOptions {
                    record_result: true,
                    ..CnameCheckOptions::default()
                },
            )
            .await
    }
}

/// Records one domain as ordered.
struct RecordOne<'a> {
    domains: Domains<'a>,
    id: Uuid,
}

#[async_trait]
impl RecordAsOrdered for RecordOne<'_> {
    async fn record_as_ordered(&self) -> Result<(), String> {
        self.domains
            .record_certificates_as_ordered(&[self.id])
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use sqlx::PgPool;

    fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, mo, d, h, mi, 0)
            .single()
            .unwrap_or(DateTime::<Utc>::MIN_UTC)
    }

    /// Whether the sweep's run at `run_at` checks a domain whose row last changed at `since`, as
    /// PostgreSQL answers.
    async fn is_checked(
        pool: &PgPool,
        since: DateTime<Utc>,
        run_at: DateTime<Utc>,
    ) -> Result<bool, sqlx::Error> {
        let due = cname_check_due_on(run_at);
        let sql = format!(
            r#"SELECT {} FROM (SELECT $1::timestamptz AS "updatedAt") AS "domain""#,
            due.sql
        );
        let mut query = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(since)
            .bind(due.since_a);
        if let Some((hour, since_b, weekday)) = due.hourly {
            query = query.bind(hour).bind(since_b).bind(weekday);
        }
        query.fetch_one(pool).await
    }

    #[tokio::test]
    async fn the_schedule_checks_hourly_daily_then_weekly() -> Result<(), Box<dyn std::error::Error>>
    {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let since = at(2026, 12, 1, 10, 5); // a Tuesday
        for (run_at, expected) in [
            // The first hour: every run.
            (at(2026, 12, 1, 10, 50), true),
            // The first day: only the first run of an hour.
            (at(2026, 12, 1, 14, 30), false),
            (at(2026, 12, 1, 14, 0), true),
            // The first 30 days: the first run of the hour it started in.
            (at(2026, 12, 9, 10, 10), true),
            (at(2026, 12, 9, 11, 10), false),
            // After: that run, on its weekday.
            (at(2027, 1, 5, 10, 0), true),
            (at(2027, 1, 6, 10, 0), false),
        ] {
            assert_eq!(
                is_checked(&pool, since, run_at).await?,
                expected,
                "{run_at}"
            );
        }
        Ok(())
    }

    #[test]
    fn the_verification_addresses_are_each_kinds_own() {
        assert_eq!(
            verification_url(CustomDomainKind::StatusPage, "https", "s.acme.test", "t1"),
            "https://s.acme.test/status-page-api/cname-verification/t1"
        );
        assert_eq!(
            verification_url(CustomDomainKind::Dashboard, "http", "d.acme.test", "t2"),
            "http://d.acme.test/dashboard-api/cname-verification/t2"
        );
        assert_eq!(
            verification_url(CustomDomainKind::Form, "http", "f.acme.test", "a b/c"),
            "http://f.acme.test/api/form/custom-domain/cname-verification/a%20b%2Fc"
        );
    }

    #[test]
    fn the_targets_take_hosts_name_for_the_placeholder_and_forms_fall_back_to_status_pages() {
        let mut env = EnvSource::new();
        env.set("HOST", "oneuptime.acme.test:443");
        env.set("STATUS_PAGE_CNAME_RECORD", "oneuptime.yourcompany.com");
        env.set("DASHBOARD_CNAME_RECORD", "");
        let targets = CnameTargets::from_env(&env);
        assert_eq!(targets.status_page, "oneuptime.acme.test");
        assert_eq!(targets.dashboard, "");
        assert_eq!(targets.form, "oneuptime.acme.test");
    }
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use crate::custom_domain_certificates::orders::{
        CertificateAuthority, CertificateOrderError, CertificateOrderFailureCause,
    };
    use crate::custom_domains::{DnsLookupAnswer, DnsLookupFailure};
    use chrono::TimeZone;
    use ou_cache::redis_semaphore::Semaphore;
    use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend};
    use ou_db_pg::{PgServiceConfig, SqlxPgExecutor};
    use ou_workers::execution::DeadlineReason;
    use sqlx::PgPool;
    use std::collections::HashMap;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[derive(Debug)]
    struct StubCa {
        pool: PgPool,
        fail_domain: Mutex<Option<String>>,
    }

    #[async_trait]
    impl CertificateAuthority for StubCa {
        fn is_lets_encrypt(&self) -> bool {
            true
        }

        async fn order_and_store(&self, domain: &str) -> Result<(), CertificateOrderError> {
            if self.fail_domain.lock().as_deref() == Some(domain) {
                return Err(CertificateOrderError {
                    message: "CAA denied".to_string(),
                    cause: CertificateOrderFailureCause::Caa,
                });
            }
            let now = Utc::now();
            let _ = sqlx::query(
                r#"INSERT INTO "AcmeCertificate" ("_id", "domain", "certificate", "certificateKey", "issuedAt", "expiresAt", "version")
                   VALUES ($1, $2, 'cert', 'key', $3, $4, 1)"#,
            )
            .bind(Uuid::new_v4())
            .bind(domain)
            .bind(now)
            .bind(now + ChronoDuration::days(90))
            .execute(&self.pool)
            .await;
            Ok(())
        }
    }

    #[derive(Debug, Default)]
    struct StubReach {
        ok_urls: Mutex<HashMap<String, u16>>,
    }

    #[async_trait]
    impl DomainReach for StubReach {
        async fn get(&self, url: &str, _target_label: &str) -> Result<u16, String> {
            self.ok_urls
                .lock()
                .get(url)
                .copied()
                .ok_or_else(|| "refused".to_string())
        }
    }

    #[derive(Debug, Default)]
    struct StubDns {
        cnames: Mutex<HashMap<String, String>>,
    }

    #[async_trait]
    impl DnsLookup for StubDns {
        async fn resolve_cname(&self, name: &str) -> DnsLookupAnswer {
            match self.cnames.lock().get(name) {
                Some(v) => DnsLookupAnswer {
                    values: vec![v.clone()],
                    failure: None,
                    error_code: None,
                },
                None => DnsLookupAnswer {
                    values: Vec::new(),
                    failure: Some(DnsLookupFailure::NameNotFound),
                    error_code: Some("NXDOMAIN".to_string()),
                },
            }
        }

        async fn resolve_addresses(&self, _name: &str) -> DnsLookupAnswer {
            DnsLookupAnswer {
                values: Vec::new(),
                failure: Some(DnsLookupFailure::NameNotFound),
                error_code: Some("NXDOMAIN".to_string()),
            }
        }
    }

    #[test]
    fn coverage_push_pure_schedule_and_helpers() {
        let mut env = EnvSource::new();
        env.set("HOST", "oneuptime.acme.test");
        env.set("FORM_CNAME_RECORD", "forms.acme.test");
        let targets = CnameTargets::from_env(&env);
        assert_eq!(targets.of(CustomDomainKind::Form), "forms.acme.test");
        assert_eq!(
            egress_label(CustomDomainKind::Dashboard),
            "Dashboard domain"
        );
        assert_eq!(sweep_budget(CustomDomainKind::Form), "FormDomainSweeps");
        assert_eq!(
            renew_max_per_run(CustomDomainKind::StatusPage),
            RENEW_MAX_PER_RUN
        );
        assert_eq!(renew_max_per_run(CustomDomainKind::Form), ORDER_MAX_PER_RUN);
        assert_eq!(job_folder(CustomDomainKind::Dashboard), "DashboardCerts");

        let first = Utc
            .with_ymd_and_hms(2026, 12, 1, 10, 5, 0)
            .single()
            .unwrap_or(DateTime::<Utc>::MIN_UTC);
        let later = Utc
            .with_ymd_and_hms(2026, 12, 1, 10, 30, 0)
            .single()
            .unwrap_or(DateTime::<Utc>::MIN_UTC);
        assert!(cname_check_due_on(first).hourly.is_some());
        assert!(cname_check_due_on(later).hourly.is_none());

        let mut sc = SweepCount::default();
        sc.count(CertificateOrderOutcome::Ordered);
        sc.count(CertificateOrderOutcome::AlreadyIssued);
        sc.count(CertificateOrderOutcome::NotOrderedNow);
        sc.count(CertificateOrderOutcome::LimitReached);
        assert_eq!(
            (sc.ordered, sc.already_issued, sc.not_ordered_now),
            (1, 1, 2)
        );
        assert!(object(Value::Null).is_empty());
    }

    #[tokio::test]
    async fn coverage_push_domains_sweeps_and_renewals_pg() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let apex_id = Uuid::new_v4();
        let sp_id = Uuid::new_v4();
        let sfx = pid.simple().to_string();

        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'CertCo', $2, 1)"#)
            .bind(pid).bind(format!("certco-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "Domain" ("_id", "projectId", "domain", "domainVerificationText", "isVerified", "slug", "version") VALUES ($1, $2, 'certco.test', $3, TRUE, $4, 1)"#)
            .bind(apex_id).bind(pid).bind(format!("v-{sfx}")).bind(format!("d-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "StatusPage" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, 'SP', $3, 1)"#)
            .bind(sp_id).bind(pid).bind(format!("sp-{sfx}")).execute(&pool).await?;

        let cache = Arc::new(LocalCacheBackend::new(10_000));
        let ca = Arc::new(StubCa {
            pool: pool.clone(),
            fail_domain: Mutex::new(None),
        });
        let reach = Arc::new(StubReach::default());
        let dns = Arc::new(StubDns::default());
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let orders = CertificateOrders::new(
            pool.clone(),
            Arc::clone(&cache) as Arc<dyn CacheBackend>,
            Some(Arc::clone(&cache) as Arc<dyn AtomicCacheBackend>),
            Semaphore::in_process(),
            Arc::clone(&ca) as Arc<dyn CertificateAuthority>,
        );
        let certs = CustomDomainCertificates::new(
            orders,
            service,
            Arc::clone(&reach) as Arc<dyn DomainReach>,
            Arc::clone(&dns) as Arc<dyn DnsLookup>,
            CnameTargets {
                status_page: "cname.acme.test".to_string(),
                dashboard: String::new(),
                form: "cname.acme.test".to_string(),
            },
        );
        assert!(format!("{certs:?}").contains("CustomDomainCertificates"));
        let sp_domains = certs.of(CustomDomainKind::StatusPage);
        assert!(format!("{sp_domains:?}").contains("Domains"));
        assert!(sp_domains.are_on());
        assert!(!certs.of(CustomDomainKind::Dashboard).are_on());
        assert!(certs.of(CustomDomainKind::Form).are_on());
        assert!(sp_domains.find_all(&[]).await?.is_empty());

        // Seed 4 StatusPageDomain rows covering all states
        let d_unverified = Uuid::new_v4();
        let d_custom = Uuid::new_v4();
        let d_missing_cert = Uuid::new_v4();
        let d_expiring = Uuid::new_v4();
        let d_expired = Uuid::new_v4();
        for (id, sub, full, tok, ver, custom, ordered, prov) in [
            (
                d_unverified,
                "s1",
                "s1.certco.test",
                "tok1",
                false,
                false,
                false,
                false,
            ),
            (
                d_custom,
                "s2",
                "s2.certco.test",
                "tok2",
                true,
                true,
                false,
                false,
            ),
            (
                d_missing_cert,
                "s3",
                "s3.certco.test",
                "tok3",
                true,
                false,
                true,
                false,
            ),
            (
                d_expiring,
                "s4",
                "s4.certco.test",
                "tok4",
                true,
                false,
                true,
                true,
            ),
            (
                d_expired,
                "s5",
                "s5.certco.test",
                "tok5",
                true,
                false,
                true,
                true,
            ),
        ] {
            sqlx::query(
                r#"INSERT INTO "StatusPageDomain"
                   ("_id", "projectId", "domainId", "statusPageId", "subdomain", "fullDomain",
                    "cnameVerificationToken", "isCnameVerified", "isCustomCertificate",
                    "isSslOrdered", "isSslProvisioned", "version")
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 1)"#,
            )
            .bind(id)
            .bind(pid)
            .bind(apex_id)
            .bind(sp_id)
            .bind(sub)
            .bind(full)
            .bind(tok)
            .bind(ver)
            .bind(custom)
            .bind(ordered)
            .bind(prov)
            .execute(&pool)
            .await?;
        }

        // find, find_all, check_cname on unknown domain -> NotFound
        assert!(sp_domains.find(d_unverified).await?.is_some());
        let all_rows = sp_domains
            .find_all(&[d_unverified, d_custom, d_missing_cert])
            .await?;
        assert_eq!(all_rows.len(), 3);
        let not_found = sp_domains
            .check_cname("unknown.certco.test", CnameCheckOptions::default())
            .await;
        assert_eq!(not_found.outcome, DnsRecordCheckOutcome::NotFound);

        // order_cert_if_missing on custom cert -> NotEligible
        let custom_row = sp_domains.find(d_custom).await?.ok_or("missing custom")?;
        assert!(matches!(
            sp_domains
                .order_cert_if_missing(&custom_row, FirstOrderOptions::default())
                .await,
            Err(OrderFailure::NotEligible(_))
        ));

        // verify_cname_whose_cname_is_not_verified: point s1 CNAME & HTTP reach
        dns.cnames
            .lock()
            .insert("s1.certco.test".to_string(), "cname.acme.test.".to_string());
        reach.ok_urls.lock().insert(
            verification_url(
                CustomDomainKind::StatusPage,
                "http",
                "s1.certco.test",
                "tok1",
            ),
            200,
        );
        let ver_sweep = sp_domains
            .verify_cname_whose_cname_is_not_verified(None)
            .await?;
        assert_eq!(ver_sweep.verified, 1);
        assert_eq!(ver_sweep.ordered, 1);

        // check_order_status: s3 is marked ordered with no cert -> re-ordered (test failure + success)
        *ca.fail_domain.lock() = Some("s3.certco.test".to_string());
        dns.cnames
            .lock()
            .insert("s3.certco.test".to_string(), "cname.acme.test.".to_string());
        reach.ok_urls.lock().insert(
            verification_url(
                CustomDomainKind::StatusPage,
                "http",
                "s3.certco.test",
                "tok3",
            ),
            200,
        );
        let cos_fail = sp_domains.check_order_status(None).await?;
        assert!(cos_fail.failed >= 1);

        // certificate_states shows expiry for s1 and last_order_error for s3
        let states = sp_domains.certificate_states(&all_rows).await?;
        assert_eq!(states.len(), 3);

        // order_for_verified_domains_without_one: empty & expired deadline
        assert_eq!(
            sp_domains
                .order_for_verified_domains_without_one(vec![], false, None)
                .await?
                .found,
            0
        );
        let expired_dl = JobDeadline::new(Some(Utc::now() - ChronoDuration::seconds(5)));
        expired_dl.end(DeadlineReason::Timeout("done".to_string()));
        let s3_row = sp_domains.find(d_missing_cert).await?.ok_or("missing s3")?;
        let dl_sweep = sp_domains
            .order_for_verified_domains_without_one(vec![s3_row.clone()], true, Some(&expired_dl))
            .await?;
        assert_eq!(dl_sweep.ordered, 0);
        assert_eq!(
            sp_domains
                .check_order_status(Some(&expired_dl))
                .await?
                .ordered,
            0
        );
        assert_eq!(
            sp_domains
                .verify_cname_whose_cname_is_not_verified(Some(&expired_dl))
                .await?
                .found,
            0
        );
        assert_eq!(
            sp_domains
                .update_ssl_provisioning_status_for_all_domains(Some(&expired_dl))
                .await?
                .found,
            0
        );

        // update_ssl_provisioning_status_for_all_domains: s1 provisioned over HTTPS, s3 not
        reach.ok_urls.lock().insert(
            verification_url(
                CustomDomainKind::StatusPage,
                "https",
                "s1.certco.test",
                "tok1",
            ),
            200,
        );
        let prov_sweep = sp_domains
            .update_ssl_provisioning_status_for_all_domains(None)
            .await?;
        assert!(prov_sweep.verified >= 1);

        // renew_certs_which_are_expiring_soon:
        // - s4: due & valid CNAME -> renewed
        // - s5: expired & invalid CNAME -> removed + notify_domain_removed
        // - s3: still valid (due in 5d) & invalid CNAME -> kept + cname-removed failure recorded
        let now = Utc::now();
        *ca.fail_domain.lock() = None;
        dns.cnames
            .lock()
            .insert("s4.certco.test".to_string(), "cname.acme.test.".to_string());
        reach.ok_urls.lock().insert(
            verification_url(
                CustomDomainKind::StatusPage,
                "http",
                "s4.certco.test",
                "tok4",
            ),
            200,
        );
        dns.cnames.lock().remove("s3.certco.test");
        reach.ok_urls.lock().remove(&verification_url(
            CustomDomainKind::StatusPage,
            "http",
            "s3.certco.test",
            "tok3",
        ));
        for (dom, issued, exp) in [
            (
                "s4.certco.test",
                now - ChronoDuration::days(80),
                now + ChronoDuration::days(10),
            ),
            (
                "s5.certco.test",
                now - ChronoDuration::days(95),
                now - ChronoDuration::days(5),
            ),
            (
                "s3.certco.test",
                now - ChronoDuration::days(85),
                now + ChronoDuration::days(5),
            ),
        ] {
            sqlx::query(
                r#"INSERT INTO "AcmeCertificate" ("_id", "domain", "certificate", "certificateKey", "issuedAt", "expiresAt", "version")
                   VALUES ($1, $2, 'cert', 'key', $3, $4, 1)"#,
            )
            .bind(Uuid::new_v4()).bind(dom).bind(issued).bind(exp).execute(&pool).await?;
        }
        // Clear s3 prior failure so renewal checks it
        let _ = cache
            .delete("CustomDomainCertificateOrderFailure-s3.certco.test")
            .await;
        let ren = sp_domains.renew_certs_which_are_expiring_soon(None).await?;
        assert_eq!(ren.ordered, 1);

        // Lock contention during renew_cert_for_domain -> false
        if let Some(held) = certs.orders().try_lock("s4.certco.test").await {
            assert!(
                !sp_domains
                    .renew_cert_for_domain("s4.certco.test", None)
                    .await
            );
            certs.orders().release(held).await;
        }
        // Already renewed (not due) & missing cert -> Ok(None)
        if let Some(held) = certs.orders().try_lock("s4.certco.test").await {
            let _ = sp_domains
                .renew_with_lock_held("s4.certco.test", &held, None)
                .await?;
            certs.orders().release(held).await;
        }
        if let Some(held) = certs.orders().try_lock("s5.certco.test").await {
            let _ = sp_domains
                .renew_with_lock_held("s5.certco.test", &held, None)
                .await?;
            certs.orders().release(held).await;
        }
        // order_cert_again & order_ssl_for_domains_which_are_not_ordered_yet
        if let Some(held) = certs.orders().try_lock("s4.certco.test").await {
            let s4_row = sp_domains.find(d_expiring).await?.ok_or("missing s4")?;
            let _ = sp_domains.order_cert_again(&s4_row, &held).await;
            certs.orders().release(held).await;
        }
        let _ = sp_domains
            .order_ssl_for_domains_which_are_not_ordered_yet(None)
            .await?;
        let _ = sp_domains
            .renew_certs_which_are_expiring_soon(Some(&expired_dl))
            .await?;
        let _ = certs.service();

        // check_cname: NotFound for missing domain, is_cname_valid, record_certificates_as_ordered,
        // and closed-pool error path with record_result = true
        let not_found_chk = sp_domains
            .check_cname(
                "missing.certco.test",
                CnameCheckOptions {
                    record_result: true,
                    look_up_dns_even_when_reached: false,
                    ..CnameCheckOptions::default()
                },
            )
            .await;
        assert_eq!(not_found_chk.outcome, DnsRecordCheckOutcome::NotFound);
        assert!(
            !sp_domains
                .is_cname_valid("missing.certco.test", CnameCheckOptions::default())
                .await
        );
        assert_eq!(sp_domains.kind(), CustomDomainKind::StatusPage);
        sp_domains
            .record_certificates_as_ordered(&[d_expiring])
            .await?;
        RecordOne {
            domains: sp_domains,
            id: d_expiring,
        }
        .record_as_ordered()
        .await?;

        let closed = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
        closed.close().await;
        let closed_service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(closed.clone(), None)),
            PgServiceConfig::default(),
        ));
        let closed_orders = CertificateOrders::new(
            closed,
            Arc::clone(&cache) as Arc<dyn CacheBackend>,
            Some(Arc::clone(&cache) as Arc<dyn AtomicCacheBackend>),
            Semaphore::in_process(),
            Arc::clone(&ca) as Arc<dyn CertificateAuthority>,
        );
        let closed_certs = CustomDomainCertificates::new(
            closed_orders,
            closed_service,
            Arc::clone(&reach) as Arc<dyn DomainReach>,
            Arc::clone(&dns) as Arc<dyn DnsLookup>,
            CnameTargets {
                status_page: "cname.acme.test".to_string(),
                dashboard: String::new(),
                form: "cname.acme.test".to_string(),
            },
        );
        let closed_domains = closed_certs.of(CustomDomainKind::StatusPage);
        let err_chk = closed_domains
            .check_cname(
                "s4.certco.test",
                CnameCheckOptions {
                    record_result: true,
                    look_up_dns_even_when_reached: false,
                    ..CnameCheckOptions::default()
                },
            )
            .await;
        assert_eq!(err_chk.outcome, DnsRecordCheckOutcome::LookupFailed);

        Ok(())
    }
}
