//! The steps every order of a free certificate takes, whoever places it: a status page's, a
//! dashboard's or a form's domain, ordered by one of their sweeps, by Check now or Reissue SSL,
//! or renewed, and the installation's own host (Node's `Utils/Greenlock/CertificateOrder*.ts`,
//! and `GreenlockUtil.orderCert`, `pickForThisRun`, `findCertificatesByDomain`,
//! `isDueForRenewal`).
//!
//! - One order per name at a time, across every replica: the name's lock
//!   ([`CertificateOrders::try_lock`], `mutex:CustomDomainCertificateOrder-<name>`, the key
//!   Node's `CertificateOrderLock` takes), taken without waiting. A caller that finds it taken
//!   orders nothing: the order already running is the one it would have placed.
//! - Within the installation's Let's Encrypt allowance ([`CertificateOrderReason::limit`]):
//!   one counter per 15-minute window, which renewals may use whole and new certificates only in
//!   part, and to which a refused order adds nothing.
//! - Within the caller's own share ([`OrderShare`]): a sweep's budget per window, which the
//!   sweeps of one kind of domain draw from together, or a project's on-demand one. An order
//!   somebody asks for (Check now, the order API) is placed at most once per name per window
//!   ([`CertificateOrders::claim_on_demand`]).
//! - A failed order is kept in Valkey ([`CertificateOrderFailure`], under Node's key) for the
//!   domain's Status column and the sweeps' back-off; an order that succeeds clears it.
//! - Nothing is deleted: a CNAME check that fails refuses the order and leaves the name's
//!   certificate as it is.

use crate::custom_domains::{normalize_dns_name, CertificateOrderFailure};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
pub use ou_admin::certificate_order_failures::{
    classify_detail, CertificateOrderError, CertificateOrderFailureCause,
};
use ou_admin::certificates::is_internal_record_domain;
use ou_admin::custom_domain_renewals::RENEW_LEAD_TIME_MAX_IN_DAYS;
use ou_cache::redis_semaphore::{LockRequest, LostLockError, Semaphore};
use ou_cache::{AtomicCacheBackend, CacheBackend};
use ou_workers::execution::JobDeadline;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

/// The namespace of the name's order lock (`CertificateOrderLock.NAMESPACE`).
pub const LOCK_NAMESPACE: &str = "CustomDomainCertificateOrder";
/// How long the lock outlives a holder that died without giving it back; a live holder
/// refreshes it (`CertificateOrderLock.TIMEOUT_IN_MS`).
pub const LOCK_TIMEOUT: Duration = Duration::from_secs(2 * 60);

/// The namespace of the installation's Let's Encrypt allowance (`CertificateOrderBudget`).
pub const ALLOWANCE_NAMESPACE: &str = "LetsEncryptAccountOrderBudget";
/// Orders of any kind in one window: any three hours overlap at most 13 windows, so at most
/// 260 orders, under Let's Encrypt's 300 (`ORDERS_PER_WINDOW`).
pub const ORDERS_PER_WINDOW: u64 = 20;
/// Of those, how many may be new certificates, so renewals always keep 8
/// (`NEW_CERTIFICATE_ORDERS_PER_WINDOW`).
pub const NEW_CERTIFICATE_ORDERS_PER_WINDOW: u64 = 12;
/// The window the allowance and the shares are counted in, the sweeps' schedule.
pub const WINDOW_IN_MINUTES: i64 = 15;

/// The namespace of the shares several callers draw from (`CertificateOrder.ORDER_BUDGET_NAMESPACE`).
pub const SHARE_NAMESPACE: &str = "CustomDomainCertificateOrderBudget";
/// The share a project's on-demand orders draw from (`CertificateOrder.ON_DEMAND_ORDER_BUDGET`).
pub const ON_DEMAND_SHARE: &str = "CustomDomainOnDemandOrders";
/// How many on-demand orders one project may place in a window.
pub const ON_DEMAND_ORDERS_PER_PROJECT_PER_WINDOW: u64 = 5;
/// The namespace of a name's on-demand window (`CertificateOrder.ON_DEMAND_ORDER_NAMESPACE`).
pub const ON_DEMAND_NAMESPACE: &str = "CustomDomainOnDemandCertificateOrder";
/// What a name's window holds while its order runs, in place of why the order failed
/// (`ON_DEMAND_ORDERING`).
const ON_DEMAND_ORDERING: &str = "ordering";

/// The namespace of the failed orders (`CertificateOrderFailures.NAMESPACE`).
pub const FAILURE_NAMESPACE: &str = "CustomDomainCertificateOrderFailure";
/// How long a failure is kept without another one (`KEEP_FOR_IN_DAYS`).
pub const FAILURE_KEEP_FOR_IN_DAYS: i64 = 7;
/// How long the automatic orders wait after one failure...
pub const FIRST_RETRY_DELAY_IN_MINUTES: i64 = 15;
/// ...doubling with each further failure in a row, up to this.
pub const LONGEST_RETRY_DELAY_IN_HOURS: i64 = 6;
/// A failure is recorded when its order ends, a minute or two after the sweep started it: the
/// sweep on the tick its delay ends on still orders it (`RETRY_GRACE_IN_MINUTES`).
pub const RETRY_GRACE_IN_MINUTES: i64 = 2;
/// What a failure says when its order said nothing.
pub const DEFAULT_FAILURE_ERROR: &str = "We could not order an SSL certificate for this domain.";

/// The fewest days before it expires that a certificate is renewed; the days are spread by its
/// name up to [`RENEW_LEAD_TIME_MAX_IN_DAYS`].
pub const RENEW_LEAD_TIME_MIN_IN_DAYS: i64 = 25;
/// The lifetime the lead times are made for: Let's Encrypt's (`LEAD_TIME_LIFETIME_IN_DAYS`).
pub const LEAD_TIME_LIFETIME_IN_DAYS: i64 = 90;

/// How many names one certificate lookup asks for at once (`DOMAIN_LOOKUP_CHUNK_SIZE`).
pub const DOMAIN_LOOKUP_CHUNK_SIZE: usize = 500;
/// The longest one order may take (`GreenlockUtil.ORDER_TIMEOUT_IN_MS`).
pub const ORDER_TIMEOUT: Duration = Duration::from_secs(90);
/// The shortest an order is given when its job's deadline is near (`resolveOrderTimeoutMs`).
pub const MIN_ORDER_TIMEOUT: Duration = Duration::from_secs(1);

const MINUTE_IN_MS: i64 = 60 * 1000;
const DAY_IN_MS: i64 = 24 * 60 * MINUTE_IN_MS;

// ============================================================================
// Why an order is placed, how it ended, and why it failed
// ============================================================================

/// Why a certificate is ordered, which decides what the order may spend
/// (`CertificateOrderReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertificateOrderReason {
    /// A certificate that is serving comes due for renewal, or has expired.
    Renewal,
    /// The installation's own host, ordered and renewed by CoreSSL.
    PrimaryHost,
    /// A custom domain's first certificate, or one that has gone missing.
    FirstCertificate,
    /// A brand new certificate somebody asked for (Reissue SSL).
    Reissue,
}

impl CertificateOrderReason {
    /// How many orders of the window an order of this reason may be counted within
    /// (`CertificateOrderBudget.getLimit`): renewals come first.
    pub const fn limit(self) -> u64 {
        match self {
            Self::Renewal | Self::PrimaryHost => ORDERS_PER_WINDOW,
            Self::FirstCertificate | Self::Reissue => NEW_CERTIFICATE_ORDERS_PER_WINDOW,
        }
    }

    /// The reason as Node's log lines name it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Renewal => "Renewal",
            Self::PrimaryHost => "PrimaryHost",
            Self::FirstCertificate => "FirstCertificate",
            Self::Reissue => "Reissue",
        }
    }
}

/// How a request to order a certificate ended, when it did not fail
/// (`CertificateOrderOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertificateOrderOutcome {
    /// A certificate was ordered and stored.
    Ordered,
    /// The name already had a certificate: it was recorded as ordered, nothing was ordered.
    AlreadyIssued,
    /// Nothing was ordered now: another order for the name was running, or its lock could not
    /// be taken. The sweeps try again.
    NotOrderedNow,
    /// Nothing was ordered now: this window's orders are used up, the caller's share or the
    /// installation's allowance. The next window has new ones.
    LimitReached,
}

impl CertificateOrderOutcome {
    /// The outcome as Node's log lines name it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ordered => "Ordered",
            Self::AlreadyIssued => "AlreadyIssued",
            Self::NotOrderedNow => "NotOrderedNow",
            Self::LimitReached => "LimitReached",
        }
    }
}

/// Why nothing was ordered for a domain, when it was not simply not now
/// ([`CertificateOrderOutcome`]).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OrderFailure {
    /// The domain cannot be ordered for as it is: its CNAME record is not found, or it serves
    /// the certificate its owner uploaded. Nothing is recorded.
    #[error("{0}")]
    NotEligible(String),
    /// The order failed. It is recorded with its cause.
    #[error("{}", .0.message)]
    Failed(CertificateOrderError),
    /// The certificates or the domain's row could not be read or written.
    #[error("{0}")]
    Unavailable(String),
}

impl OrderFailure {
    /// What the person who placed the order is told: the sentence, or, for a fault of this
    /// server's that says nothing to them, that the order did not work.
    pub fn said(&self) -> String {
        match self {
            Self::NotEligible(message) => message.clone(),
            Self::Failed(failure) if !failure.message.trim().is_empty() => failure.message.clone(),
            Self::Failed(_) | Self::Unavailable(_) => DEFAULT_FAILURE_ERROR.to_string(),
        }
    }
}

/// How long one order may take, and what to check when it does not end in time
/// (`GreenlockUtil.runWithOrderTimeout`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderLimit {
    /// The longest it may take.
    pub timeout: Duration,
    /// What to check when it takes longer.
    pub what_to_check: String,
}

impl Default for OrderLimit {
    fn default() -> Self {
        Self {
            timeout: ORDER_TIMEOUT,
            what_to_check: "Verify that port 80 (HTTP) reaches OneUptime for HTTP-01 validation."
                .to_string(),
        }
    }
}

// ============================================================================
// Where the certificates come from
// ============================================================================

/// The certificate authority the orders go to, and where the certificates it issues are kept
/// for the ingress: Let's Encrypt, or the ACME server `ACME_DIRECTORY_URL` names.
#[async_trait]
pub trait CertificateAuthority: Send + Sync + fmt::Debug {
    /// Whether its orders spend Let's Encrypt's allowance (Node's `AcmeServer.isLetsEncrypt`):
    /// another ACME server's take none of it.
    fn is_lets_encrypt(&self) -> bool;

    /// Why it orders nothing at all, asked before anything is spent: no account key to order
    /// with (Node's `getOrCreateAcmeAccountKeyInBase64` refusing).
    fn refusal(&self) -> Option<String> {
        None
    }

    /// How long an order of `domain` may take: longer for a name proved over DNS, whose record
    /// must be served first.
    fn order_limit(&self, domain: &str) -> OrderLimit {
        let _ = domain;
        OrderLimit::default()
    }

    /// Orders `domain`'s certificate and stores it where the ingress reads it
    /// (`orderAndStoreCertificate`).
    async fn order_and_store(&self, domain: &str) -> Result<(), CertificateOrderError>;
}

/// Whether a domain's CNAME record points at this installation now (a service's
/// `isCnameValid`), for an order to ask before anything is spent.
#[async_trait]
pub trait CnameCheck: Send + Sync {
    /// Whether `domain`'s record is found.
    async fn is_cname_valid(&self, domain: &str) -> bool;
}

/// Records a name that has a certificate already as ordered, instead of ordering one
/// (`orderIfMissing`'s `recordAsOrdered`).
#[async_trait]
pub trait RecordAsOrdered: Send + Sync {
    /// Records it.
    async fn record_as_ordered(&self) -> Result<(), String>;
}

/// The share of orders an order draws from besides the installation's allowance
/// (`CertificateOrder.getOrderShare`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderShare<'a> {
    /// A sweep's budget, which the sweeps of one kind of domain share.
    Sweep {
        /// The budget's name.
        budget: &'a str,
        /// How many orders it holds per window.
        max_per_window: u64,
    },
    /// A project's on-demand orders.
    OnDemand {
        /// The project, when known.
        project_id: Option<&'a str>,
    },
}

/// The order lock of one name, held ([`CertificateOrders::try_lock`]).
#[derive(Debug)]
pub struct OrderLock {
    domain: String,
    held: ou_cache::redis_semaphore::HeldLock,
}

impl OrderLock {
    /// The name it locks, normalized.
    pub fn domain(&self) -> &str {
        &self.domain
    }

    /// Whether it still holds the name: false once Valkey lost it (`isHeldFor`).
    pub fn is_held(&self) -> bool {
        self.held.is_acquired()
    }
}

/// One order (`GreenlockUtil.orderCert`'s data).
pub struct OrderCert<'a> {
    /// The name.
    pub domain: &'a str,
    /// Why it is ordered.
    pub reason: CertificateOrderReason,
    /// The check that the domain still points here, asked before anything is spent; `None`
    /// when the caller checked it a moment ago.
    pub validate_cname: Option<&'a dyn CnameCheck>,
    /// The name's lock, when the caller holds it already.
    pub lock: Option<&'a OrderLock>,
    /// The caller's own share, asked once the CNAME check has passed.
    pub share: Option<OrderShare<'a>>,
    /// The caller's deadline.
    pub deadline: Option<&'a JobDeadline>,
}

/// A first order: one for a name that may have its certificate already
/// (`CertificateOrder.orderIfMissing`'s data).
pub struct FirstOrder<'a> {
    /// The name.
    pub domain: &'a str,
    /// Order for a name whose certificate has expired too (Check now).
    pub renew_if_expired: bool,
    /// See [`OrderCert::validate_cname`].
    pub validate_cname: Option<&'a dyn CnameCheck>,
    /// See [`OrderCert::share`].
    pub share: Option<OrderShare<'a>>,
    /// See [`OrderCert::deadline`].
    pub deadline: Option<&'a JobDeadline>,
}

impl fmt::Debug for OrderCert<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OrderCert")
            .field("domain", &self.domain)
            .field("reason", &self.reason)
            .field("validates_cname", &self.validate_cname.is_some())
            .field("lock", &self.lock)
            .field("share", &self.share)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for FirstOrder<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FirstOrder")
            .field("domain", &self.domain)
            .field("renew_if_expired", &self.renew_if_expired)
            .field("validates_cname", &self.validate_cname.is_some())
            .field("share", &self.share)
            .finish_non_exhaustive()
    }
}

/// A name's certificate as the certificate table keeps it (`AcmeCertificate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCertificate {
    /// The name, as stored.
    pub domain: String,
    /// When it was issued, when known.
    pub issued_at: Option<DateTime<Utc>>,
    /// When it expires.
    pub expires_at: DateTime<Utc>,
}

// ============================================================================
// The orders
// ============================================================================

/// What the orders read and write: the certificate table, Valkey's failures and counters, the
/// names' locks, and the certificate authority.
#[derive(Clone)]
pub struct CertificateOrders {
    pool: PgPool,
    cache: Arc<dyn CacheBackend>,
    counters: Option<Arc<dyn AtomicCacheBackend>>,
    locks: Semaphore,
    authority: Arc<dyn CertificateAuthority>,
}

impl fmt::Debug for CertificateOrders {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CertificateOrders")
            .field("has_counters", &self.counters.is_some())
            .field("locks", &self.locks)
            .field("authority", &self.authority)
            .finish_non_exhaustive()
    }
}

impl CertificateOrders {
    /// The orders over `pool`, `cache` (where failures are kept), `counters` (the allowance and
    /// the shares; without them nothing is ordered, as Node orders nothing without Redis), the
    /// names' `locks`, and `authority`.
    pub fn new(
        pool: PgPool,
        cache: Arc<dyn CacheBackend>,
        counters: Option<Arc<dyn AtomicCacheBackend>>,
        locks: Semaphore,
        authority: Arc<dyn CertificateAuthority>,
    ) -> Self {
        Self {
            pool,
            cache,
            counters,
            locks,
            authority,
        }
    }

    /// The database the certificates are kept in.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Where the failures are kept.
    pub fn cache(&self) -> &dyn CacheBackend {
        self.cache.as_ref()
    }

    /// The name's order lock, or `None` when it is taken or cannot be taken at all
    /// (`CertificateOrderLock.tryLock`).
    pub async fn try_lock(&self, domain: &str) -> Option<OrderLock> {
        let name = normalize_dns_name(domain);
        let lost_name = name.clone();
        let request = LockRequest {
            namespace: LOCK_NAMESPACE.to_string(),
            key: name.clone(),
            lock_timeout: Some(LOCK_TIMEOUT),
            acquire_attempts_limit: Some(1),
            on_lock_lost: Some(Arc::new(move |err: LostLockError| {
                tracing::error!(
                    full_domain = %lost_name,
                    "Lost the certificate order lock of {lost_name} while ordering: {err}"
                );
            })),
            ..LockRequest::default()
        };
        match self.locks.lock(request).await {
            Ok(held) => Some(OrderLock { domain: name, held }),
            Err(err) if err.is_timeout() => {
                tracing::debug!(
                    full_domain = %name,
                    "A certificate for {name} is being ordered already: not ordering another"
                );
                None
            }
            Err(err) => {
                tracing::error!(
                    full_domain = %name,
                    "Could not take the certificate order lock of {name}: not ordering now: {err}"
                );
                None
            }
        }
    }

    /// Gives the lock back. Never fails: the lock runs out on its own.
    pub async fn release(&self, lock: OrderLock) {
        if let Err(err) = self.locks.release(&lock.held).await {
            tracing::error!(full_domain = %lock.domain, "Could not release the certificate order lock of {}: {err}", lock.domain);
        }
    }

    /// Takes one order of the window from `share` (`CertificateOrder.takeOrderSlot`): true while
    /// fewer than its limit were taken. A taken order is not given back: one that fails still
    /// cost the account a validation.
    pub async fn take_share(&self, share: OrderShare<'_>, now: DateTime<Utc>) -> bool {
        let (budget, max_per_window) = match share {
            OrderShare::Sweep {
                budget,
                max_per_window,
            } => (budget.to_string(), max_per_window),
            OrderShare::OnDemand { project_id } => (
                format!(
                    "{ON_DEMAND_SHARE}-{}",
                    project_id
                        .filter(|id| !id.trim().is_empty())
                        .unwrap_or("unknown-project")
                ),
                ON_DEMAND_ORDERS_PER_PROJECT_PER_WINDOW,
            ),
        };
        let Some(counters) = self.counters.as_ref() else {
            tracing::error!(
                "Could not read the certificate order budget {budget}: not ordering now: no Valkey"
            );
            return false;
        };
        let key = format!("{SHARE_NAMESPACE}-{budget}-{}", window_index(now));
        match counters.increment_with_expiry(&key, two_windows()).await {
            Ok(taken) => taken <= max_per_window,
            Err(err) => {
                tracing::error!(
                    "Could not read the certificate order budget {budget}: not ordering now: {err}"
                );
                false
            }
        }
    }

    /// Takes one order of the window from the installation's Let's Encrypt allowance for an
    /// order of `reason` (`CertificateOrderBudget.takeSlot`): true when it may be placed.
    pub async fn take_allowance(
        &self,
        reason: CertificateOrderReason,
        now: DateTime<Utc>,
        domain: &str,
    ) -> bool {
        let limit = reason.limit();
        let Some(counters) = self.counters.as_ref() else {
            tracing::error!(full_domain = %domain, "Could not read this installation's Let's Encrypt order budget: not ordering now: no Valkey");
            return false;
        };
        let key = format!("{ALLOWANCE_NAMESPACE}-window-{}", window_index(now));
        match counters
            .increment_if_below(&key, 1, limit, two_windows())
            .await
        {
            Ok(Some(_)) => true,
            Ok(None) => {
                tracing::warn!(
                    full_domain = %domain,
                    "Not ordering a certificate for {domain} now: this installation's Let's Encrypt orders for this 15-minute window are used up ({limit} for a {} order). It is tried again in a later window.",
                    reason.as_str()
                );
                false
            }
            Err(err) => {
                tracing::error!(full_domain = %domain, "Could not read this installation's Let's Encrypt order budget: not ordering now: {err}");
                false
            }
        }
    }

    /// Orders a certificate for a name and stores it (`GreenlockUtil.orderCert`): under the
    /// name's lock, within the caller's share and the installation's allowance, recording a
    /// failure and clearing it once an order succeeds.
    ///
    /// # Errors
    ///
    /// The CNAME check failed (nothing is recorded then), or the order did (it is recorded).
    pub async fn order_cert(
        &self,
        order: OrderCert<'_>,
    ) -> Result<CertificateOrderOutcome, OrderFailure> {
        let domain = normalize_dns_name(order.domain);
        if order.deadline.is_some_and(JobDeadline::has_passed) {
            tracing::debug!(full_domain = %domain, "Skipping SSL order for {domain}: job time limit already reached.");
            return Ok(CertificateOrderOutcome::NotOrderedNow);
        }
        if let Some(lock) = order.lock {
            if lock.domain != domain {
                return Err(OrderFailure::Unavailable(format!(
                    "The certificate order lock handed in for {domain} is not held."
                )));
            }
            if !lock.is_held() {
                tracing::debug!(full_domain = %domain, "Not ordering a certificate for {domain}: the lock on the name was lost before the order");
                return Ok(CertificateOrderOutcome::NotOrderedNow);
            }
            return self.order_cert_with_lock_held(&domain, &order).await;
        }
        let Some(lock) = self.try_lock(&domain).await else {
            return Ok(CertificateOrderOutcome::NotOrderedNow);
        };
        let outcome = self.order_cert_with_lock_held(&domain, &order).await;
        self.release(lock).await;
        outcome
    }

    async fn order_cert_with_lock_held(
        &self,
        domain: &str,
        order: &OrderCert<'_>,
    ) -> Result<CertificateOrderOutcome, OrderFailure> {
        tracing::debug!(
            full_domain = %domain,
            "Ordering certificate for domain: {domain} ({})",
            order.reason.as_str()
        );
        if let Some(check) = order.validate_cname {
            if !check.is_cname_valid(domain).await {
                tracing::error!(full_domain = %domain, "Cname is not valid for domain: {domain}. Not ordering, and keeping its certificate, if it has one.");
                return Err(OrderFailure::NotEligible(format!(
                    "Cname is not valid for domain {domain}"
                )));
            }
        }
        if let Some(share) = order.share {
            if !self.take_share(share, Utc::now()).await {
                tracing::debug!(full_domain = %domain, "Not ordering a certificate for {domain} now: this window's orders of its kind are used up");
                return Ok(CertificateOrderOutcome::LimitReached);
            }
        }
        let failed = match self.authority.refusal() {
            Some(message) => Some(CertificateOrderError {
                message,
                cause: CertificateOrderFailureCause::Other,
            }),
            None => {
                // Another ACME server's orders take none of Let's Encrypt's allowance.
                if self.authority.is_lets_encrypt()
                    && !self.take_allowance(order.reason, Utc::now(), domain).await
                {
                    return Ok(CertificateOrderOutcome::LimitReached);
                }
                let limit = self.authority.order_limit(domain);
                let time_limit = order_time_limit(limit.timeout, order.deadline, Utc::now());
                match tokio::time::timeout(time_limit, self.authority.order_and_store(domain)).await
                {
                    Ok(Ok(())) => None,
                    Ok(Err(failure)) => Some(failure),
                    Err(_) => Some(CertificateOrderError {
                        message: format!(
                            "Ordering SSL certificate for {domain} timed out after {}. {}",
                            format_duration(time_limit),
                            limit.what_to_check
                        ),
                        cause: CertificateOrderFailureCause::Other,
                    }),
                }
            }
        };
        if let Some(failure) = failed {
            tracing::error!(
                full_domain = %domain,
                "Error ordering certificate for domain: {domain}: {}",
                failure.message
            );
            record_failure(
                self.cache.as_ref(),
                domain,
                &failure.message,
                Some(failure.cause),
                Utc::now(),
            )
            .await;
            return Err(OrderFailure::Failed(failure));
        }
        clear_failure(self.cache.as_ref(), domain).await;
        Ok(CertificateOrderOutcome::Ordered)
    }

    /// Orders the first certificate of a name, unless it has one already or one is being
    /// ordered for it right now (`CertificateOrder.orderIfMissing`): with the lock held, the
    /// certificate table is read again, and a name that has a certificate is only recorded as
    /// ordered.
    ///
    /// # Errors
    ///
    /// What [`Self::order_cert`] says, what `record` says, and a certificate table that cannot
    /// be read.
    pub async fn order_if_missing(
        &self,
        first: FirstOrder<'_>,
        record: &dyn RecordAsOrdered,
    ) -> Result<CertificateOrderOutcome, OrderFailure> {
        let domain = normalize_dns_name(first.domain);
        let Some(lock) = self.try_lock(&domain).await else {
            return Ok(CertificateOrderOutcome::NotOrderedNow);
        };
        let outcome = self
            .order_if_missing_with_lock_held(&domain, &first, record, &lock)
            .await;
        self.release(lock).await;
        outcome
    }

    async fn order_if_missing_with_lock_held(
        &self,
        domain: &str,
        first: &FirstOrder<'_>,
        record: &dyn RecordAsOrdered,
        lock: &OrderLock,
    ) -> Result<CertificateOrderOutcome, OrderFailure> {
        let certificates = find_certificates_by_domain(&self.pool, &[domain.to_string()])
            .await
            .map_err(|err| OrderFailure::Unavailable(err.to_string()))?;
        let is_usable = certificates.get(domain).is_some_and(|certificate| {
            !first.renew_if_expired || certificate.expires_at > Utc::now()
        });
        if is_usable {
            tracing::debug!(full_domain = %domain, "{domain} already has a certificate: recording it as ordered instead of ordering another");
            record
                .record_as_ordered()
                .await
                .map_err(OrderFailure::Unavailable)?;
            return Ok(CertificateOrderOutcome::AlreadyIssued);
        }
        self.order_cert(OrderCert {
            domain,
            reason: CertificateOrderReason::FirstCertificate,
            validate_cname: first.validate_cname,
            lock: Some(lock),
            share: first.share,
            deadline: first.deadline,
        })
        .await
    }
}

/// Whether an order somebody asks for may be placed for a name now, and, when it may not, how
/// the last one placed ended (`OnDemandOrderClaim`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OnDemandClaim {
    /// Nobody asked within the window: the caller orders, and has the window now.
    Granted,
    /// One was placed within the window.
    Taken {
        /// Why it failed, if it did.
        last_error: Option<String>,
    },
}

/// The orders somebody asks for: Check now and the order API, at most one per name per window
/// across every replica (`CertificateOrder.claimOnDemandOrder`). An order that fails leaves the
/// domain unordered, so without it every click after a failure, or a script, would place
/// another order against the one Let's Encrypt account the installation shares.
impl CertificateOrders {
    fn on_demand_key(domain: &str) -> String {
        format!("{ON_DEMAND_NAMESPACE}-{}", normalize_dns_name(domain))
    }

    fn on_demand_window() -> Duration {
        Duration::from_secs(u64::try_from(WINDOW_IN_MINUTES * 60).unwrap_or(900))
    }

    /// Claims this window's on-demand order for the name. Exactly one caller per window is
    /// granted it; any other hears how the last one ended. Without Valkey nothing is ordered on
    /// demand: the sweeps order the certificate.
    pub async fn claim_on_demand(&self, domain: &str) -> OnDemandClaim {
        let key = Self::on_demand_key(domain);
        let refused = OnDemandClaim::Taken { last_error: None };
        let Some(counters) = self.counters.as_ref() else {
            tracing::error!(full_domain = %domain, "Could not check the on-demand certificate order window of {domain}: not ordering now: no Valkey");
            return refused;
        };
        let claimed = counters
            .set_if_absent(
                &key,
                ON_DEMAND_ORDERING.to_string(),
                Self::on_demand_window(),
            )
            .await;
        let last = match claimed {
            Ok(true) => return OnDemandClaim::Granted,
            Ok(false) => self.cache.get(&key).await,
            Err(err) => Err(err),
        };
        match last {
            Ok(last) => OnDemandClaim::Taken {
                last_error: last.filter(|last| !last.is_empty() && last != ON_DEMAND_ORDERING),
            },
            Err(err) => {
                tracing::error!(full_domain = %domain, "Could not check the on-demand certificate order window of {domain}: not ordering now: {err}");
                refused
            }
        }
    }

    /// Gives the window back: it was claimed, but nothing was ordered (another order of the name
    /// was running, or this window's orders were used up), so the next click may try again. Only
    /// a claim still marked as ordering is removed, never a recorded failure
    /// (`releaseOnDemandOrder`). Never fails.
    pub async fn release_on_demand(&self, domain: &str) {
        let Some(counters) = self.counters.as_ref() else {
            return;
        };
        if let Err(err) = counters
            .delete_if_value(&Self::on_demand_key(domain), ON_DEMAND_ORDERING)
            .await
        {
            tracing::error!(full_domain = %domain, "Could not give the on-demand certificate order window of {domain} back: {err}");
        }
    }

    /// Remembers why the on-demand order of this window failed, so a click within the window
    /// shows it; the window starts again, so the next order waits a window from the failure
    /// (`recordOnDemandOrderFailure`). Never fails.
    pub async fn record_on_demand_failure(&self, domain: &str, error: &str) {
        let error = match error.trim() {
            "" => DEFAULT_FAILURE_ERROR,
            error => error,
        };
        if let Err(err) = self
            .cache
            .set(
                &Self::on_demand_key(domain),
                error.to_string(),
                Self::on_demand_window(),
            )
            .await
        {
            tracing::error!(full_domain = %domain, "Could not keep why the certificate order of {domain} failed: {err}");
        }
    }
}

/// The 15-minute window `now` falls in, the same on every replica (`getWindowIndex`).
pub fn window_index(now: DateTime<Utc>) -> i64 {
    now.timestamp_millis()
        .div_euclid(WINDOW_IN_MINUTES * MINUTE_IN_MS)
}

/// Two windows: long enough for every replica's clock.
fn two_windows() -> Duration {
    Duration::from_secs(u64::try_from(WINDOW_IN_MINUTES * 2 * 60).unwrap_or(1_800))
}

/// The order's time limit (`resolveOrderTimeoutMs`): `limit`, or less when the job's deadline is
/// nearer, but never under [`MIN_ORDER_TIMEOUT`].
pub fn order_time_limit(
    limit: Duration,
    deadline: Option<&JobDeadline>,
    now: DateTime<Utc>,
) -> Duration {
    let Some(remaining) = deadline.and_then(|deadline| deadline.remaining_ms(now)) else {
        return limit;
    };
    Duration::from_millis(remaining)
        .min(limit)
        .max(MIN_ORDER_TIMEOUT)
}

/// How long something took, in Node's words (`QueueJobContext.formatDuration`): `850ms`,
/// `12s`, `1m 30s`, `2h 5m`.
pub fn format_duration(duration: Duration) -> String {
    let ms = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
    if ms < 1_000 {
        return format!("{ms}ms");
    }
    // `Math.round(ms / 1000)`.
    let total_seconds = (ms + 500) / 1_000;
    if total_seconds < 60 {
        return format!("{total_seconds}s");
    }
    let total_minutes = total_seconds / 60;
    let seconds = total_seconds % 60;
    if total_minutes < 60 {
        return if seconds == 0 {
            format!("{total_minutes}m")
        } else {
            format!("{total_minutes}m {seconds}s")
        };
    }
    let hours = total_minutes / 60;
    let minutes = total_minutes % 60;
    if minutes == 0 {
        format!("{hours}h")
    } else {
        format!("{hours}h {minutes}m")
    }
}

// ============================================================================
// The failed orders (`CertificateOrderFailures`)
// ============================================================================

fn failure_key(name: &str) -> String {
    format!("{FAILURE_NAMESPACE}-{name}")
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn parse_iso(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// A failure as Valkey keeps it, or `None` for anything else (`CertificateOrderFailures.parse`):
/// its error a string and its `failedAt` a date; a count that is no positive number reads as
/// one, and a cause this version does not know as none.
pub fn parse_failure(value: &str) -> Option<CertificateOrderFailure> {
    let json: Value = serde_json::from_str(value).ok()?;
    let object = json.as_object()?;
    let error = object.get("error")?.as_str()?.to_string();
    let failed_at = parse_iso(object.get("failedAt")?.as_str()?)?;
    let failures = object
        .get("failures")
        .and_then(Value::as_f64)
        .filter(|count| count.is_finite() && *count > 0.0)
        .map_or(1, |count| {
            // A count of failures in a row is small; a larger one reads as the largest.
            u32::try_from(count.floor() as i64)
                .unwrap_or(u32::MAX)
                .max(1)
        });
    let cause = object
        .get("cause")
        .and_then(Value::as_str)
        .and_then(CertificateOrderFailureCause::read)
        .map(|cause| cause.as_str().to_string());
    let first_failed_at = object
        .get("firstFailedAt")
        .and_then(Value::as_str)
        .and_then(parse_iso)
        .map(iso);
    Some(CertificateOrderFailure {
        error,
        cause,
        failed_at: iso(failed_at),
        first_failed_at,
        failures,
    })
}

/// When `failure` failed last.
pub fn failed_at(failure: &CertificateOrderFailure) -> Option<DateTime<Utc>> {
    parse_iso(&failure.failed_at)
}

/// Records a failed order of `domain` (`CertificateOrderFailures.record`): another failure in a
/// row, kept for [`FAILURE_KEEP_FOR_IN_DAYS`]. Never fails.
pub async fn record_failure(
    cache: &dyn CacheBackend,
    domain: &str,
    error: &str,
    cause: Option<CertificateOrderFailureCause>,
    now: DateTime<Utc>,
) {
    let name = normalize_dns_name(domain);
    let key = failure_key(&name);
    let previous = match cache.get(&key).await {
        Ok(value) => value.as_deref().and_then(parse_failure),
        Err(err) => {
            tracing::error!(full_domain = %name, "Could not record the failed certificate order of {name}: {err}");
            return;
        }
    };
    let error = match error.trim() {
        "" => DEFAULT_FAILURE_ERROR.to_string(),
        error => error.to_string(),
    };
    let first_failed_at = previous.as_ref().map_or_else(
        || iso(now),
        |previous| {
            previous
                .first_failed_at
                .clone()
                .unwrap_or_else(|| previous.failed_at.clone())
        },
    );
    let failures = previous
        .as_ref()
        .map_or(0, |previous| previous.failures)
        .saturating_add(1);
    // The keys in Node's order: error, cause, failedAt, firstFailedAt, failures.
    let mut record = Map::new();
    record.insert("error".to_string(), json!(error));
    if let Some(cause) = cause {
        record.insert("cause".to_string(), json!(cause.as_str()));
    }
    record.insert("failedAt".to_string(), json!(iso(now)));
    record.insert("firstFailedAt".to_string(), json!(first_failed_at));
    record.insert("failures".to_string(), json!(failures));
    let keep_for = Duration::from_secs(
        u64::try_from(FAILURE_KEEP_FOR_IN_DAYS * 24 * 60 * 60).unwrap_or(604_800),
    );
    if let Err(err) = cache
        .set(&key, Value::Object(record).to_string(), keep_for)
        .await
    {
        tracing::error!(full_domain = %name, "Could not record the failed certificate order of {name}: {err}");
    }
}

/// An order of the name succeeded: forgets its failures (`CertificateOrderFailures.clear`).
pub async fn clear_failure(cache: &dyn CacheBackend, domain: &str) {
    let name = normalize_dns_name(domain);
    if let Err(err) = cache.delete(&failure_key(&name)).await {
        tracing::error!(full_domain = %name, "Could not clear the failed certificate orders of {name}: {err}");
    }
}

/// The recorded failure of each of these names that has one, by normalized name
/// (`CertificateOrderFailures.get`). Empty when Valkey cannot be read: then nothing waits, and
/// nothing shows a failure.
pub async fn failures_of(
    cache: &dyn CacheBackend,
    domains: &[String],
) -> HashMap<String, CertificateOrderFailure> {
    let mut failures = HashMap::new();
    let mut seen = HashSet::new();
    for domain in domains {
        let name = normalize_dns_name(domain);
        if name.is_empty() || !seen.insert(name.clone()) {
            continue;
        }
        match cache.get(&failure_key(&name)).await {
            Ok(value) => {
                if let Some(failure) = value.as_deref().and_then(parse_failure) {
                    failures.insert(name, failure);
                }
            }
            Err(err) => {
                tracing::error!("Could not read the failed certificate orders: {err}");
                return HashMap::new();
            }
        }
    }
    failures
}

/// How long the automatic orders wait after `failures` failures in a row
/// (`getRetryDelayInMinutes`): 15 minutes, doubling, up to 6 hours.
pub fn retry_delay_in_minutes(failures: u32) -> i64 {
    let longest = LONGEST_RETRY_DELAY_IN_HOURS * 60;
    let in_a_row = failures.max(1);
    if in_a_row > 20 {
        return longest;
    }
    (FIRST_RETRY_DELAY_IN_MINUTES * (1_i64 << (in_a_row - 1))).min(longest)
}

/// When the sweeps and renewal runs order the name again (`getRetryAt`).
pub fn retry_at(failure: &CertificateOrderFailure) -> Option<DateTime<Utc>> {
    failed_at(failure)
        .map(|at| at + ChronoDuration::minutes(retry_delay_in_minutes(failure.failures)))
}

/// Whether a name whose last order failed still waits (`isWaitingToRetry`).
pub fn is_waiting_to_retry(failure: Option<&CertificateOrderFailure>, now: DateTime<Utc>) -> bool {
    failure
        .and_then(retry_at)
        .is_some_and(|at| at - ChronoDuration::minutes(RETRY_GRACE_IN_MINUTES) > now)
}

/// The items whose name is not waiting after a failed order: what a sweep or a renewal run may
/// order now (`withoutThoseWaitingToRetry`).
pub async fn without_those_waiting_to_retry<T>(
    cache: &dyn CacheBackend,
    items: Vec<T>,
    domain_of: impl Fn(&T) -> String,
    now: DateTime<Utc>,
) -> Vec<T> {
    if items.is_empty() {
        return items;
    }
    let names: Vec<String> = items.iter().map(&domain_of).collect();
    let failures = failures_of(cache, &names).await;
    items
        .into_iter()
        .filter(|item| {
            !is_waiting_to_retry(failures.get(&normalize_dns_name(&domain_of(item))), now)
        })
        .collect()
}

// ============================================================================
// Which items a capped run takes, and when a certificate is due
// ============================================================================

/// 32-bit FNV-1a over the text's UTF-16 code units, as JavaScript's `charCodeAt` reads them
/// (`GreenlockUtil.hashText`).
fn hash_text(text: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for unit in text.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// The items a capped sweep works on in this run: at most `max`, chosen by a shuffle that is
/// the same for every replica within one 15-minute window and different in the next, so an
/// item whose work keeps failing cannot hold a slot run after run (`pickForThisRun`).
pub fn pick_for_this_run<T>(
    items: Vec<T>,
    max: usize,
    now: DateTime<Utc>,
    key_of: impl Fn(&T) -> String,
) -> Vec<T> {
    let window = window_index(now);
    let shuffle = items.len() > max;
    let mut ranked: Vec<(u32, String, T)> = items
        .into_iter()
        .map(|item| {
            let key = key_of(&item);
            let rank = if shuffle {
                hash_text(&format!("{window}:{key}"))
            } else {
                0
            };
            (rank, key, item)
        })
        .collect();
    ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    ranked
        .into_iter()
        .take(max)
        .map(|(_, _, item)| item)
        .collect()
}

/// The name's own renewal lead time, somewhere from 25 to 40 days: the same on every run and
/// replica, so the certificates that expire on one day are renewed days apart
/// (`getRenewalLeadTimeInDays`).
pub fn renewal_lead_time_in_days(domain: &str) -> i64 {
    let span = RENEW_LEAD_TIME_MAX_IN_DAYS - RENEW_LEAD_TIME_MIN_IN_DAYS;
    let mut hash: i64 = 0;
    for unit in domain.encode_utf16() {
        hash = (hash * 31 + i64::from(unit)) % 1_000_003;
    }
    RENEW_LEAD_TIME_MIN_IN_DAYS + hash % (span + 1)
}

/// The lead time of a certificate that lives `issued_at` to `expires_at`, in milliseconds
/// (`CertificateLifetime.leadTimeInMs`): `lead_time_ms` for a 90-day certificate, and the same
/// share of its life for one that lives less.
pub fn lead_time_in_ms(
    lead_time_ms: f64,
    issued_at: Option<DateTime<Utc>>,
    expires_at: DateTime<Utc>,
) -> f64 {
    let Some(issued_at) = issued_at else {
        return lead_time_ms;
    };
    let lifetime = (expires_at - issued_at).num_milliseconds() as f64;
    let full_lifetime = (LEAD_TIME_LIFETIME_IN_DAYS * DAY_IN_MS) as f64;
    if lifetime <= 0.0 || lifetime >= full_lifetime - DAY_IN_MS as f64 {
        return lead_time_ms;
    }
    lead_time_ms * (lifetime / full_lifetime)
}

/// Whether a certificate has reached its own renewal lead time; an expired one is due too
/// (`isDueForRenewal`).
pub fn is_due_for_renewal(certificate: &StoredCertificate, now: DateTime<Utc>) -> bool {
    if certificate.domain.is_empty() {
        return false;
    }
    let lead_time = (renewal_lead_time_in_days(&certificate.domain) * DAY_IN_MS) as f64;
    let lead = lead_time_in_ms(lead_time, certificate.issued_at, certificate.expires_at);
    // `new Date(expiresAt - lead)` drops what is under a millisecond.
    let renew_at_ms = (certificate.expires_at.timestamp_millis() as f64 - lead).trunc() as i64;
    renew_at_ms <= now.timestamp_millis()
}

// ============================================================================
// The certificate table (`AcmeCertificate`)
// ============================================================================

/// The certificate each of these names has, by name as stored, looked up
/// [`DOMAIN_LOOKUP_CHUNK_SIZE`] names at a time; where a name has more than one row, the one
/// that expires last (`findCertificatesByDomain`). OneUptime's own records are none.
///
/// # Errors
///
/// The database's.
pub async fn find_certificates_by_domain(
    pool: &PgPool,
    domains: &[String],
) -> Result<HashMap<String, StoredCertificate>, sqlx::Error> {
    let mut certificates: HashMap<String, StoredCertificate> = HashMap::new();
    let mut seen = HashSet::new();
    let names: Vec<String> = domains
        .iter()
        .filter(|name| !name.is_empty() && seen.insert(name.as_str()))
        .cloned()
        .collect();
    for chunk in names.chunks(DOMAIN_LOOKUP_CHUNK_SIZE) {
        let rows: Vec<(String, DateTime<Utc>, Option<DateTime<Utc>>)> = sqlx::query_as(
            r#"SELECT "domain", "expiresAt", "issuedAt"
               FROM "AcmeCertificate"
               WHERE "deletedAt" IS NULL AND "domain" = ANY($1)"#,
        )
        .bind(chunk)
        .fetch_all(pool)
        .await?;
        for (domain, expires_at, issued_at) in rows {
            if domain.is_empty() || is_internal_record_domain(&domain) {
                continue;
            }
            let later = certificates
                .get(&domain)
                .is_none_or(|existing| expires_at > existing.expires_at);
            if later {
                certificates.insert(
                    domain.clone(),
                    StoredCertificate {
                        domain,
                        issued_at,
                        expires_at,
                    },
                );
            }
        }
    }
    Ok(certificates)
}

/// Every certificate that expires before `before`, soonest first, OneUptime's own records left
/// out: what a renewal run reads (`AcmeCertificateService.findAllBy` with `expiresAt <=`).
///
/// # Errors
///
/// The database's.
pub async fn certificates_expiring_before(
    pool: &PgPool,
    before: DateTime<Utc>,
) -> Result<Vec<StoredCertificate>, sqlx::Error> {
    let rows: Vec<(String, DateTime<Utc>, Option<DateTime<Utc>>)> = sqlx::query_as(
        r#"SELECT "domain", "expiresAt", "issuedAt"
           FROM "AcmeCertificate"
           WHERE "deletedAt" IS NULL AND "expiresAt" <= $1
           ORDER BY "expiresAt" ASC"#,
    )
    .bind(before)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .filter(|(domain, _, _)| !domain.is_empty() && !is_internal_record_domain(domain))
        .map(|(domain, expires_at, issued_at)| StoredCertificate {
            domain,
            issued_at,
            expires_at,
        })
        .collect())
}

/// Deletes the name's certificate (`GreenlockUtil.removeDomain`: `deleteBy` of one row, which
/// deletes it outright).
///
/// # Errors
///
/// The database's.
pub async fn remove_certificate(pool: &PgPool, domain: &str) -> Result<u64, sqlx::Error> {
    let removed = sqlx::query(
        r#"DELETE FROM "AcmeCertificate"
           WHERE "_id" = (
               SELECT "_id" FROM "AcmeCertificate"
               WHERE "deletedAt" IS NULL AND "domain" = $1
               ORDER BY "createdAt" DESC
               LIMIT 1
           )"#,
    )
    .bind(domain)
    .execute(pool)
    .await?;
    Ok(removed.rows_affected())
}

/// Runs `work` for each of `items`, at most `concurrency` at a time
/// (`ArrayUtil.forEachWithConcurrency`).
pub async fn for_each_with_concurrency<T, F, Fut>(items: Vec<T>, concurrency: usize, work: F)
where
    F: Fn(T) -> Fut,
    Fut: Future<Output = ()>,
{
    use futures::StreamExt;
    futures::stream::iter(items)
        .for_each_concurrent(concurrency.max(1), work)
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    /// A moment, in milliseconds since the epoch, as a date.
    fn at_ms(ms: i64) -> DateTime<Utc> {
        Utc.timestamp_millis_opt(ms)
            .single()
            .unwrap_or(DateTime::<Utc>::MIN_UTC)
    }

    #[test]
    fn retry_delays_double_from_a_quarter_hour_to_six_hours() {
        let delays: Vec<i64> = [0, 1, 2, 3, 4, 5, 6, 21, u32::MAX]
            .into_iter()
            .map(retry_delay_in_minutes)
            .collect();
        assert_eq!(delays, vec![15, 15, 30, 60, 120, 240, 360, 360, 360]);
    }

    #[test]
    fn durations_read_as_node_writes_them() {
        assert_eq!(format_duration(Duration::from_millis(850)), "850ms");
        assert_eq!(format_duration(Duration::from_millis(12_400)), "12s");
        assert_eq!(format_duration(Duration::from_secs(90)), "1m 30s");
        assert_eq!(format_duration(Duration::from_secs(120)), "2m");
        assert_eq!(
            format_duration(Duration::from_secs(2 * 3600 + 300)),
            "2h 5m"
        );
        assert_eq!(format_duration(Duration::from_secs(3600)), "1h");
    }

    #[test]
    fn the_hash_and_the_lead_time_are_nodes() {
        // FNV-1a's published value for "a", and JavaScript's for the shuffle's keys.
        assert_eq!(hash_text(""), 0x811c_9dc5);
        assert_eq!(hash_text("a"), 0xe40c_292c);
        for domain in ["status.example.com", "a", "dashboard.acme.io"] {
            let days = renewal_lead_time_in_days(domain);
            assert!((25..=40).contains(&days), "{domain}: {days}");
        }
        // (97 % 1000003) % 16 = 1
        assert_eq!(renewal_lead_time_in_days("a"), 26);
    }

    #[test]
    fn a_failure_reads_as_node_parses_it() {
        let parsed = parse_failure(
            r#"{"error":"CAA says no","cause":"caa","failedAt":"2026-12-16T10:00:00.000Z","firstFailedAt":"2026-12-15T10:00:00.000Z","failures":3}"#,
        );
        assert_eq!(
            parsed,
            Some(CertificateOrderFailure {
                error: "CAA says no".to_string(),
                cause: Some("caa".to_string()),
                failed_at: "2026-12-16T10:00:00.000Z".to_string(),
                first_failed_at: Some("2026-12-15T10:00:00.000Z".to_string()),
                failures: 3,
            })
        );
        // A record kept before causes and first failures were: it reads, with one failure.
        let old =
            parse_failure(r#"{"error":"x","failedAt":"2026-12-16T10:00:00Z","cause":"what"}"#);
        assert_eq!(
            old.map(|failure| (failure.failures, failure.cause, failure.first_failed_at)),
            Some((1, None, None))
        );
        assert_eq!(parse_failure(r#"{"error":"x","failedAt":"never"}"#), None);
        assert_eq!(
            parse_failure(r#"{"error":7,"failedAt":"2026-12-16T10:00:00Z"}"#),
            None
        );
        assert_eq!(parse_failure("not json"), None);
    }

    #[test]
    fn a_name_waits_out_its_delay_less_the_grace() {
        let failed = at_ms(1_800_000_000_000);
        let failure = CertificateOrderFailure {
            error: "x".to_string(),
            cause: None,
            failed_at: iso(failed),
            first_failed_at: None,
            failures: 2,
        };
        // Two failures in a row: 30 minutes, less two of grace.
        assert!(is_waiting_to_retry(
            Some(&failure),
            failed + ChronoDuration::minutes(27)
        ));
        assert!(!is_waiting_to_retry(
            Some(&failure),
            failed + ChronoDuration::minutes(28)
        ));
        assert!(!is_waiting_to_retry(None, failed));
    }

    #[test]
    fn a_capped_run_takes_the_same_items_on_every_replica_and_others_next_window() {
        let items: Vec<String> = (0..40).map(|i| format!("d{i}.example.com")).collect();
        let now = at_ms(1_800_000_000_000);
        let first = pick_for_this_run(items.clone(), 5, now, Clone::clone);
        let again = pick_for_this_run(
            items.clone(),
            5,
            now + ChronoDuration::minutes(1),
            Clone::clone,
        );
        assert_eq!(first.len(), 5);
        // Within one window (the same 15 minutes), the same pick.
        if window_index(now) == window_index(now + ChronoDuration::minutes(1)) {
            assert_eq!(first, again);
        }
        let later = pick_for_this_run(
            items.clone(),
            5,
            now + ChronoDuration::minutes(15),
            Clone::clone,
        );
        assert_ne!(first, later);
        // No shuffle when everything fits: by key.
        let few = vec!["b".to_string(), "a".to_string()];
        assert_eq!(pick_for_this_run(few, 5, now, Clone::clone), vec!["a", "b"]);
    }

    #[test]
    fn a_certificate_is_due_at_its_own_lead_time_and_a_short_lived_one_at_its_share() {
        let now = at_ms(1_800_000_000_000);
        let domain = "status.example.com".to_string();
        let lead = renewal_lead_time_in_days(&domain);
        let issued_at = now - ChronoDuration::days(90 - lead) - ChronoDuration::days(1);
        let ninety_days = |expires_at: DateTime<Utc>| StoredCertificate {
            domain: domain.clone(),
            issued_at: Some(expires_at - ChronoDuration::days(90)),
            expires_at,
        };
        assert!(!is_due_for_renewal(
            &ninety_days(now + ChronoDuration::days(lead) + ChronoDuration::hours(1)),
            now
        ));
        assert!(is_due_for_renewal(
            &ninety_days(now + ChronoDuration::days(lead) - ChronoDuration::hours(1)),
            now
        ));
        assert!(is_due_for_renewal(
            &ninety_days(now - ChronoDuration::days(1)),
            now
        ));
        let _ = issued_at;
        // A day-long certificate is due at the same share of its own life.
        let day_long = StoredCertificate {
            domain: domain.clone(),
            issued_at: Some(now - ChronoDuration::hours(1)),
            expires_at: now + ChronoDuration::hours(23),
        };
        let share_ms = lead_time_in_ms(
            (lead * DAY_IN_MS) as f64,
            day_long.issued_at,
            day_long.expires_at,
        );
        assert!(share_ms < (DAY_IN_MS as f64));
        assert_eq!(
            is_due_for_renewal(&day_long, now),
            (day_long.expires_at.timestamp_millis() as f64 - share_ms)
                <= now.timestamp_millis() as f64
        );
    }

    #[test]
    fn the_order_time_limit_is_the_nearer_of_ninety_seconds_and_the_deadline() {
        let now = Utc::now();
        let limit = |deadline: Option<&JobDeadline>| order_time_limit(ORDER_TIMEOUT, deadline, now);
        assert_eq!(limit(None), ORDER_TIMEOUT);
        let far = JobDeadline::new(Some(now + ChronoDuration::minutes(10)));
        assert_eq!(limit(Some(&far)), ORDER_TIMEOUT);
        let near = JobDeadline::new(Some(now + ChronoDuration::seconds(30)));
        assert_eq!(limit(Some(&near)), Duration::from_secs(30));
        let past = JobDeadline::new(Some(now - ChronoDuration::seconds(30)));
        assert_eq!(limit(Some(&past)), MIN_ORDER_TIMEOUT);
        // A name proved over DNS has longer.
        let over_dns = Duration::from_secs(300);
        assert_eq!(order_time_limit(over_dns, None, now), over_dns);
        assert_eq!(order_time_limit(over_dns, Some(&far), now), over_dns);
    }
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    use ou_workers::execution::DeadlineReason;
    use parking_lot::Mutex;
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[derive(Debug)]
    struct MockCa {
        lets_encrypt: bool,
        refusal: Mutex<Option<String>>,
        fail: Mutex<Option<CertificateOrderError>>,
        delay: Mutex<Duration>,
    }

    impl MockCa {
        fn ok(lets_encrypt: bool) -> Self {
            Self {
                lets_encrypt,
                refusal: Mutex::new(None),
                fail: Mutex::new(None),
                delay: Mutex::new(Duration::ZERO),
            }
        }
    }

    #[async_trait]
    impl CertificateAuthority for MockCa {
        fn is_lets_encrypt(&self) -> bool {
            self.lets_encrypt
        }

        fn refusal(&self) -> Option<String> {
            self.refusal.lock().clone()
        }

        fn order_limit(&self, _domain: &str) -> OrderLimit {
            OrderLimit {
                timeout: Duration::from_millis(40),
                what_to_check: "Check port 80.".to_string(),
            }
        }

        async fn order_and_store(&self, _domain: &str) -> Result<(), CertificateOrderError> {
            let d = *self.delay.lock();
            if !d.is_zero() {
                tokio::time::sleep(d).await;
            }
            if let Some(err) = self.fail.lock().clone() {
                return Err(err);
            }
            Ok(())
        }
    }

    struct ConstCname(bool);

    #[async_trait]
    impl CnameCheck for ConstCname {
        async fn is_cname_valid(&self, _domain: &str) -> bool {
            self.0
        }
    }

    struct CountingRecord(Mutex<usize>);

    #[async_trait]
    impl RecordAsOrdered for CountingRecord {
        async fn record_as_ordered(&self) -> Result<(), String> {
            *self.0.lock() += 1;
            Ok(())
        }
    }

    #[test]
    fn coverage_push_enum_strings_and_debug() {
        for r in [
            CertificateOrderReason::Renewal,
            CertificateOrderReason::PrimaryHost,
            CertificateOrderReason::FirstCertificate,
            CertificateOrderReason::Reissue,
        ] {
            assert!(!r.as_str().is_empty());
            assert!(r.limit() >= NEW_CERTIFICATE_ORDERS_PER_WINDOW);
        }
        for o in [
            CertificateOrderOutcome::Ordered,
            CertificateOrderOutcome::AlreadyIssued,
            CertificateOrderOutcome::NotOrderedNow,
            CertificateOrderOutcome::LimitReached,
        ] {
            assert!(!o.as_str().is_empty());
        }
        assert_eq!(OrderFailure::NotEligible("nope".to_string()).said(), "nope");
        assert_eq!(
            OrderFailure::Failed(CertificateOrderError {
                message: "dns err".to_string(),
                cause: CertificateOrderFailureCause::Dns,
            })
            .said(),
            "dns err"
        );
        assert_eq!(
            OrderFailure::Failed(CertificateOrderError {
                message: "   ".to_string(),
                cause: CertificateOrderFailureCause::Other,
            })
            .said(),
            DEFAULT_FAILURE_ERROR
        );
        assert_eq!(
            OrderFailure::Unavailable("db down".to_string()).said(),
            DEFAULT_FAILURE_ERROR
        );
        let oc = OrderCert {
            domain: "a.test",
            reason: CertificateOrderReason::FirstCertificate,
            validate_cname: None,
            lock: None,
            share: None,
            deadline: None,
        };
        assert!(format!("{oc:?}").contains("OrderCert"));
        let fo = FirstOrder {
            domain: "a.test",
            renew_if_expired: false,
            validate_cname: None,
            share: None,
            deadline: None,
        };
        assert!(format!("{fo:?}").contains("FirstOrder"));
        assert!(!is_due_for_renewal(
            &StoredCertificate {
                domain: String::new(),
                issued_at: None,
                expires_at: Utc::now(),
            },
            Utc::now()
        ));
        assert_eq!(lead_time_in_ms(1000.0, None, Utc::now()), 1000.0);
    }

    #[tokio::test]
    async fn coverage_push_orders_locks_budgets_on_demand_and_pg() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let cache = Arc::new(LocalCacheBackend::new(10_000));
        let ca = Arc::new(MockCa::ok(true));

        // 1. No-counters orders: take_share, take_allowance, claim_on_demand, release_on_demand
        let no_valkey = CertificateOrders::new(
            pool.clone(),
            Arc::clone(&cache) as Arc<dyn CacheBackend>,
            None,
            Semaphore::in_process(),
            Arc::clone(&ca) as Arc<dyn CertificateAuthority>,
        );
        assert!(format!("{no_valkey:?}").contains("CertificateOrders"));
        assert!(
            !no_valkey
                .take_share(OrderShare::OnDemand { project_id: None }, Utc::now())
                .await
        );
        assert!(
            !no_valkey
                .take_allowance(CertificateOrderReason::Renewal, Utc::now(), "x.test")
                .await
        );
        assert_eq!(
            no_valkey.claim_on_demand("x.test").await,
            OnDemandClaim::Taken { last_error: None }
        );
        no_valkey.release_on_demand("x.test").await;

        // 2. Full orders with counters
        let orders = CertificateOrders::new(
            pool.clone(),
            Arc::clone(&cache) as Arc<dyn CacheBackend>,
            Some(Arc::clone(&cache) as Arc<dyn AtomicCacheBackend>),
            Semaphore::in_process(),
            Arc::clone(&ca) as Arc<dyn CertificateAuthority>,
        );
        // On-demand claim -> taken while ordering -> release -> claim again -> record failure -> taken with error
        assert_eq!(
            orders.claim_on_demand("od.test").await,
            OnDemandClaim::Granted
        );
        assert_eq!(
            orders.claim_on_demand("od.test").await,
            OnDemandClaim::Taken { last_error: None }
        );
        orders.release_on_demand("od.test").await;
        assert_eq!(
            orders.claim_on_demand("od.test").await,
            OnDemandClaim::Granted
        );
        orders.record_on_demand_failure("od.test", "   ").await;
        assert_eq!(
            orders.claim_on_demand("od.test").await,
            OnDemandClaim::Taken {
                last_error: Some(DEFAULT_FAILURE_ERROR.to_string())
            }
        );
        orders
            .record_on_demand_failure("od.test", "CAA blocked")
            .await;
        assert_eq!(
            orders.claim_on_demand("od.test").await,
            OnDemandClaim::Taken {
                last_error: Some("CAA blocked".to_string())
            }
        );

        // Lock acquisition & contention & mismatched lock domain
        let held = orders.try_lock("lock.test").await.ok_or("lock failed")?;
        assert!(held.is_held());
        assert!(orders.try_lock("lock.test").await.is_none());
        let mismatch = orders
            .order_cert(OrderCert {
                domain: "other.test",
                reason: CertificateOrderReason::Reissue,
                validate_cname: None,
                lock: Some(&held),
                share: None,
                deadline: None,
            })
            .await;
        assert!(matches!(mismatch, Err(OrderFailure::Unavailable(_))));
        orders.release(held).await;

        // Expired deadline -> NotOrderedNow
        let expired = JobDeadline::new(Some(Utc::now() - ChronoDuration::seconds(5)));
        expired.end(DeadlineReason::Timeout("time up".to_string()));
        assert_eq!(
            orders
                .order_cert(OrderCert {
                    domain: "dl.test",
                    reason: CertificateOrderReason::Renewal,
                    validate_cname: None,
                    lock: None,
                    share: None,
                    deadline: Some(&expired),
                })
                .await?,
            CertificateOrderOutcome::NotOrderedNow
        );

        // CNAME invalid -> NotEligible
        let bad_cname = ConstCname(false);
        assert!(matches!(
            orders
                .order_cert(OrderCert {
                    domain: "badcname.test",
                    reason: CertificateOrderReason::FirstCertificate,
                    validate_cname: Some(&bad_cname),
                    lock: None,
                    share: None,
                    deadline: None,
                })
                .await,
            Err(OrderFailure::NotEligible(_))
        ));

        // Share exhausted -> LimitReached
        assert_eq!(
            orders
                .order_cert(OrderCert {
                    domain: "cap.test",
                    reason: CertificateOrderReason::FirstCertificate,
                    validate_cname: None,
                    lock: None,
                    share: Some(OrderShare::Sweep {
                        budget: "TinyBudget",
                        max_per_window: 0,
                    }),
                    deadline: None,
                })
                .await?,
            CertificateOrderOutcome::LimitReached
        );

        // Authority refusal -> Failed + recorded
        *ca.refusal.lock() = Some("No account key".to_string());
        assert!(matches!(
            orders
                .order_cert(OrderCert {
                    domain: "refuse.test",
                    reason: CertificateOrderReason::FirstCertificate,
                    validate_cname: None,
                    lock: None,
                    share: None,
                    deadline: None,
                })
                .await,
            Err(OrderFailure::Failed(_))
        ));
        *ca.refusal.lock() = None;

        // Timeout -> Failed + recorded, then success clears failure
        *ca.delay.lock() = Duration::from_millis(120);
        assert!(matches!(
            orders
                .order_cert(OrderCert {
                    domain: "slow.test",
                    reason: CertificateOrderReason::FirstCertificate,
                    validate_cname: None,
                    lock: None,
                    share: None,
                    deadline: None,
                })
                .await,
            Err(OrderFailure::Failed(_))
        ));
        *ca.delay.lock() = Duration::ZERO;
        // Second failure increments count & preserves firstFailedAt; empty error uses default
        record_failure(cache.as_ref(), "slow.test", "   ", None, Utc::now()).await;
        let fails = failures_of(
            cache.as_ref(),
            &[
                String::new(),
                "slow.test".to_string(),
                "SLOW.TEST".to_string(),
            ],
        )
        .await;
        assert_eq!(fails.get("slow.test").map(|f| f.failures), Some(2));
        assert!(orders
            .order_cert(OrderCert {
                domain: "slow.test",
                reason: CertificateOrderReason::FirstCertificate,
                validate_cname: None,
                lock: None,
                share: Some(OrderShare::OnDemand {
                    project_id: Some("proj-1")
                }),
                deadline: None,
            })
            .await
            .is_ok());

        // Exhaust LE allowance for FirstCertificate (12) -> LimitReached
        for i in 0..13 {
            let _ = orders
                .take_allowance(
                    CertificateOrderReason::FirstCertificate,
                    Utc::now(),
                    &format!("a{i}.test"),
                )
                .await;
        }
        assert_eq!(
            orders
                .order_cert(OrderCert {
                    domain: "over.test",
                    reason: CertificateOrderReason::FirstCertificate,
                    validate_cname: None,
                    lock: None,
                    share: None,
                    deadline: None,
                })
                .await?,
            CertificateOrderOutcome::LimitReached
        );

        // Non-LE CA bypasses LE allowance
        let custom_ca = Arc::new(MockCa::ok(false));
        let custom_orders = CertificateOrders::new(
            pool.clone(),
            Arc::clone(&cache) as Arc<dyn CacheBackend>,
            Some(Arc::clone(&cache) as Arc<dyn AtomicCacheBackend>),
            Semaphore::in_process(),
            custom_ca,
        );
        assert_eq!(
            custom_orders
                .order_cert(OrderCert {
                    domain: "nonle.test",
                    reason: CertificateOrderReason::PrimaryHost,
                    validate_cname: None,
                    lock: None,
                    share: None,
                    deadline: None,
                })
                .await?,
            CertificateOrderOutcome::Ordered
        );

        // PG cert lookup: duplicate rows (picks later expiry), internal record filtered, order_if_missing, remove_certificate
        let now = Utc::now();
        for (dom, exp) in [
            ("dup.test", now + ChronoDuration::days(10)),
            ("dup.test", now + ChronoDuration::days(60)),
            ("expired.test", now - ChronoDuration::days(2)),
            (
                "__oneuptime_internal__.test",
                now + ChronoDuration::days(30),
            ),
        ] {
            sqlx::query(
                r#"INSERT INTO "AcmeCertificate" ("_id", "domain", "certificate", "certificateKey", "issuedAt", "expiresAt", "version")
                   VALUES ($1, $2, 'c', 'k', $3, $4, 1)"#,
            )
            .bind(Uuid::new_v4()).bind(dom).bind(now - ChronoDuration::days(5)).bind(exp)
            .execute(&pool).await?;
        }
        let found = find_certificates_by_domain(
            &pool,
            &[
                "dup.test".to_string(),
                "dup.test".to_string(),
                String::new(),
            ],
        )
        .await?;
        assert!(found
            .get("dup.test")
            .is_some_and(|c| c.expires_at > now + ChronoDuration::days(50)));
        let expiring = certificates_expiring_before(&pool, now + ChronoDuration::days(20)).await?;
        assert!(expiring.iter().any(|c| c.domain == "expired.test"));

        let rec = CountingRecord(Mutex::new(0));
        assert_eq!(
            custom_orders
                .order_if_missing(
                    FirstOrder {
                        domain: "dup.test",
                        renew_if_expired: true,
                        validate_cname: None,
                        share: None,
                        deadline: None,
                    },
                    &rec,
                )
                .await?,
            CertificateOrderOutcome::AlreadyIssued
        );
        assert_eq!(*rec.0.lock(), 1);
        assert_eq!(
            custom_orders
                .order_if_missing(
                    FirstOrder {
                        domain: "expired.test",
                        renew_if_expired: true,
                        validate_cname: None,
                        share: None,
                        deadline: None,
                    },
                    &rec,
                )
                .await?,
            CertificateOrderOutcome::Ordered
        );
        assert_eq!(remove_certificate(&pool, "expired.test").await?, 1);

        // without_those_waiting_to_retry empty & for_each_with_concurrency
        assert!(without_those_waiting_to_retry(
            cache.as_ref(),
            Vec::<String>::new(),
            Clone::clone,
            now
        )
        .await
        .is_empty());
        let count = std::sync::atomic::AtomicUsize::new(0);
        for_each_with_concurrency(vec![1usize, 2, 3], 2, |_| {
            let c = &count;
            async move {
                c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        })
        .await;
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 3);

        Ok(())
    }
}
