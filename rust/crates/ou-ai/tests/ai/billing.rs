//! AI credits (`AIBillingService`): recharges by hand and Auto Recharge, with billing on and
//! off, one at a time across servers under Node's lock, waiting after a failed charge.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ou_ai::billing::{
    auto_recharge_settings, parse_email_list, AiBilling, AiCreditCharger, AutoRechargeChange,
    AutoRechargeSettings, AutoRechargeState, ChargeError, CustomerCharge, RechargeGuard,
    AI_BALANCE_RECHARGE_ITEM, BILLING_NOT_ENABLED_MESSAGE, NO_PAYMENT_METHODS_MESSAGE,
    NO_PAYMENT_PROVIDER_MESSAGE,
};
use ou_ai::store::memory::{InMemoryAiStore, InMemoryProject};
use ou_ai::store::{ProjectAiRow, ProjectAiStore, ProjectBillingDetails};
use ou_billing::{BalanceRecharged, PAYMENT_PROVIDER_REFUSED_MESSAGE};
use ou_cache::{CacheBackend, CacheError, DistributedLock, LocalCacheBackend, LockLease};
use ou_db_pg::DbError;
use parking_lot::Mutex;
use uuid::Uuid;

use crate::common::{Stores, TestResult, PROJECT};

/// The payment provider, answering as each test sets it.
#[derive(Debug)]
pub struct Charger {
    has_methods: Mutex<Result<bool, ChargeError>>,
    pub charge: Mutex<Result<BalanceRecharged, ChargeError>>,
    marketplace: Mutex<Result<BalanceRecharged, ChargeError>>,
    pub charges: Mutex<Vec<CustomerCharge>>,
    marketplace_charges: Mutex<Vec<(Uuid, f64, bool)>>,
}

impl Charger {
    pub fn accepting() -> Arc<Self> {
        Arc::new(Self {
            has_methods: Mutex::new(Ok(true)),
            charge: Mutex::new(Ok(BalanceRecharged::Charged)),
            marketplace: Mutex::new(Ok(BalanceRecharged::Charged)),
            charges: Mutex::new(Vec::new()),
            marketplace_charges: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl AiCreditCharger for Charger {
    async fn record_marketplace_recharge(
        &self,
        project_id: Uuid,
        amount_in_usd: f64,
        is_automatic: bool,
    ) -> Result<BalanceRecharged, ChargeError> {
        self.marketplace_charges
            .lock()
            .push((project_id, amount_in_usd, is_automatic));
        self.marketplace.lock().clone()
    }

    async fn has_payment_methods(&self, customer_id: Option<&str>) -> Result<bool, ChargeError> {
        assert_eq!(customer_id, Some("cus_acme"));
        self.has_methods.lock().clone()
    }

    async fn charge_customer(
        &self,
        charge: &CustomerCharge,
    ) -> Result<BalanceRecharged, ChargeError> {
        self.charges.lock().push(charge.clone());
        self.charge.lock().clone()
    }
}

/// A project with `balance` cents of AI credits, Auto Recharge (`auto`) adding $25 below $10,
/// and a customer with a payment method.
pub fn project(balance: i64, auto: bool) -> InMemoryProject {
    InMemoryProject {
        ai: ProjectAiRow {
            ai_current_balance_in_usd_cents: balance,
            enable_auto_recharge_ai_balance: auto,
            auto_ai_recharge_by_balance_in_usd: 25,
            auto_recharge_ai_when_current_balance_falls_in_usd: 10,
            ..ProjectAiRow::default()
        },
        billing: ProjectBillingDetails {
            name: Some("Acme".to_string()),
            payment_provider_customer_id: Some("cus_acme".to_string()),
            billing_marketplace: None,
            send_invoices_by_email: true,
            finance_accounting_email: Some("AP@acme.test; books@acme.test".to_string()),
            ..ProjectBillingDetails::default()
        },
        ..InMemoryProject::default()
    }
}

pub fn local_guard() -> (RechargeGuard, Arc<LocalCacheBackend>) {
    let cache = Arc::new(LocalCacheBackend::new(1000));
    (
        RechargeGuard::new(cache.clone(), cache.clone())
            .with_acquire_timeout(Duration::from_millis(200)),
        cache,
    )
}

async fn balance(projects: &dyn ProjectAiStore) -> Result<i64, DbError> {
    Ok(projects
        .project_ai_row(PROJECT)
        .await?
        .map_or(0, |row| row.ai_current_balance_in_usd_cents))
}

#[tokio::test]
async fn recharges_by_hand() -> TestResult {
    ou_testkit::trace_everything();
    let store = Arc::new(InMemoryAiStore::new());
    store.put_project(PROJECT, project(100, false));
    let (guard, cache) = local_guard();
    let charger = Charger::accepting();
    let billing = AiBilling::new(store.clone(), guard.clone(), true, Some(charger.clone()));
    assert!(billing.is_billing_enabled());
    assert!(format!("{billing:?}").contains("on_valkey: true"));

    // A failure Auto Recharge remembered is forgotten once the card is charged.
    guard.remember_failure(PROJECT).await;
    assert_eq!(billing.recharge_balance(PROJECT, 20.5).await?, 2150);
    assert!(!guard.has_recent_failure(PROJECT).await);
    let charges = charger.charges.lock().clone();
    assert_eq!(
        charges,
        vec![CustomerCharge {
            customer_id: Some("cus_acme".to_string()),
            item: AI_BALANCE_RECHARGE_ITEM,
            amount_in_usd: 20.5,
            send_invoice_by_email: true,
            recipient_emails: vec!["ap@acme.test".to_string(), "books@acme.test".to_string()],
            project_id: PROJECT,
            fills_low_balance: false,
        }]
    );
    // The lock was given back.
    let lease = cache
        .acquire(&RechargeGuard::lock_key(PROJECT), Duration::from_secs(1))
        .await?
        .ok_or("the lock is still held")?;
    cache.release(&lease).await?;

    // Where AI is not billed, nothing is charged.
    let off = AiBilling::new(store.clone(), guard.clone(), false, Some(charger.clone()));
    assert!(!off.is_billing_enabled());
    assert_eq!(
        off.recharge_balance(PROJECT, 20.0).await,
        Err(DbError::BadData(BILLING_NOT_ENABLED_MESSAGE.to_string()))
    );
    assert_eq!(off.recharge_if_balance_is_low(PROJECT, None).await?, 0);
    // A server without a payment provider refuses; a project that is gone is charged nothing.
    let (guard, _) = local_guard();
    let unpaid = AiBilling::new(store.clone(), guard.clone(), true, None);
    assert_eq!(
        unpaid.recharge_balance(PROJECT, 20.0).await,
        Err(DbError::ServiceUnavailable(
            NO_PAYMENT_PROVIDER_MESSAGE.to_string()
        ))
    );
    let billing = AiBilling::new(store.clone(), guard.clone(), true, Some(charger.clone()));
    assert_eq!(billing.recharge_balance(Uuid::new_v4(), 20.0).await?, 0);

    // A refusal is told to whoever asked in the payment provider's words.
    *charger.charge.lock() = Err(ChargeError::Refused("Your card was declined".to_string()));
    assert_eq!(
        billing.recharge_balance(PROJECT, 20.0).await,
        Err(DbError::BadData("Your payment could not be completed: Your card was declined. Please update your payment method in Project Settings > Billing and Invoices > Billing and try again.".to_string()))
    );
    *charger.charge.lock() = Err(ChargeError::Refused("Declined!".to_string()));
    assert!(matches!(
        billing.recharge_balance(PROJECT, 20.0).await,
        Err(DbError::BadData(message)) if message.contains(": Declined! Please")
    ));
    *charger.charge.lock() = Err(ChargeError::Refused("  ".to_string()));
    assert!(matches!(
        billing.recharge_balance(PROJECT, 20.0).await,
        Err(DbError::BadData(message)) if message.contains(PAYMENT_PROVIDER_REFUSED_MESSAGE)
    ));
    *charger.charge.lock() = Err(ChargeError::Failed(DbError::Database(
        "timeout".to_string(),
    )));
    assert_eq!(
        billing.recharge_balance(PROJECT, 20.0).await,
        Err(DbError::Database("timeout".to_string()))
    );
    // A failure by hand is not one Auto Recharge waits for.
    assert!(!guard.has_recent_failure(PROJECT).await);
    *charger.has_methods.lock() = Ok(false);
    assert_eq!(
        billing.recharge_balance(PROJECT, 20.0).await,
        Err(DbError::BadData(NO_PAYMENT_METHODS_MESSAGE.to_string()))
    );
    *charger.has_methods.lock() = Err(ChargeError::Failed(DbError::Database("stripe".to_string())));
    assert_eq!(
        billing.recharge_balance(PROJECT, 20.0).await,
        Err(DbError::Database("stripe".to_string()))
    );
    assert_eq!(balance(store.as_ref()).await?, 2150);

    // A cloud marketplace bills the project instead of a card.
    let mut marketplace = project(0, false);
    marketplace.billing.billing_marketplace = Some("AWS".to_string());
    store.put_project(PROJECT, marketplace);
    assert_eq!(billing.recharge_balance(PROJECT, 30.0).await?, 3000);
    assert_eq!(
        charger.marketplace_charges.lock().clone(),
        vec![(PROJECT, 30.0, false)]
    );
    *charger.marketplace.lock() = Err(ChargeError::Failed(DbError::BadData(
        "The purchase has ended.".to_string(),
    )));
    assert_eq!(
        billing.recharge_balance(PROJECT, 30.0).await,
        Err(DbError::BadData("The purchase has ended.".to_string()))
    );
    Ok(())
}

#[tokio::test]
async fn auto_recharge() -> TestResult {
    ou_testkit::trace_everything();
    let store = Arc::new(InMemoryAiStore::new());
    let (guard, _) = local_guard();
    let charger = Charger::accepting();
    let billing = AiBilling::new(store.clone(), guard.clone(), true, Some(charger.clone()));

    assert_eq!(billing.recharge_if_balance_is_low(PROJECT, None).await?, 0);
    // Not set up, or above the balance it recharges at: nothing is charged.
    store.put_project(PROJECT, project(500, false));
    assert_eq!(
        billing.recharge_if_balance_is_low(PROJECT, None).await?,
        500
    );
    let row = store.project(PROJECT).ok_or("no project")?.ai;
    assert_eq!(
        billing.auto_recharge_state(PROJECT, &row).await,
        AutoRechargeState::Off
    );
    store.put_project(PROJECT, project(1000, true));
    assert_eq!(
        billing.recharge_if_balance_is_low(PROJECT, None).await?,
        1000
    );
    let row = store.project(PROJECT).ok_or("no project")?.ai;
    assert_eq!(
        billing.auto_recharge_state(PROJECT, &row).await,
        AutoRechargeState::Ready
    );

    // Below it, what it adds is charged.
    store.put_project(PROJECT, project(999, true));
    assert_eq!(
        billing.recharge_if_balance_is_low(PROJECT, None).await?,
        3499
    );
    assert_eq!(charger.charges.lock().len(), 1);

    // A failed charge is remembered: Auto Recharge waits, and says so.
    store.put_project(PROJECT, project(0, true));
    *charger.charge.lock() = Err(ChargeError::Refused("Declined".to_string()));
    assert_eq!(
        billing.recharge_if_balance_is_low(PROJECT, None).await,
        Err(DbError::BadData(
            "The payment provider refused the payment: Declined".to_string()
        ))
    );
    assert_eq!(
        billing.auto_recharge_state(PROJECT, &row).await,
        AutoRechargeState::Failed
    );
    assert_eq!(billing.recharge_if_balance_is_low(PROJECT, None).await?, 0);
    assert_eq!(charger.charges.lock().len(), 2);
    *charger.charge.lock() = Err(ChargeError::Failed(DbError::Database("down".to_string())));
    guard.forget_failure(PROJECT).await;
    assert_eq!(
        billing.recharge_if_balance_is_low(PROJECT, None).await,
        Err(DbError::Database("down".to_string()))
    );

    // Saving Auto Recharge charges at once, even after a failure, as the saver's recharge.
    *charger.charge.lock() = Ok(BalanceRecharged::Charged);
    let change = AutoRechargeChange {
        enable_auto_recharge_ai_balance: true,
        auto_ai_recharge_by_balance_in_usd: Some(40),
        auto_recharge_ai_when_current_balance_falls_in_usd: Some(20),
        ignore_recent_failure: true,
    };
    assert_eq!(
        billing
            .recharge_if_balance_is_low(PROJECT, Some(&change))
            .await?,
        4000
    );
    let last = charger.charges.lock().last().cloned().ok_or("no charge")?;
    assert_eq!(last.amount_in_usd, 40.0);
    assert!(last.fills_low_balance);
    Ok(())
}

/// A payment provider that keeps what it charged for adds the credits itself: nothing is added a
/// second time, and its balance is the one that is answered (#18233).
#[tokio::test]
async fn credits_the_payment_provider_added_are_not_added_again() -> TestResult {
    let store = Arc::new(InMemoryAiStore::new());
    store.put_project(PROJECT, project(100, true));
    let (guard, _) = local_guard();
    let charger = Charger::accepting();
    let billing = AiBilling::new(store.clone(), guard.clone(), true, Some(charger.clone()));
    *charger.charge.lock() = Ok(BalanceRecharged::Credited {
        amount_in_cents: 2500,
        balance_in_cents: 2600,
    });
    guard.remember_failure(PROJECT).await;
    assert_eq!(billing.recharge_balance(PROJECT, 25.0).await?, 2600);
    assert!(!guard.has_recent_failure(PROJECT).await);
    assert_eq!(
        billing.recharge_if_balance_is_low(PROJECT, None).await?,
        2600
    );
    // The provider's to add, and this one's store was not asked to.
    assert_eq!(balance(store.as_ref()).await?, 100);
    Ok(())
}

/// The payment provider's answer did not come: whoever asked is told so and not that the payment
/// failed, and Auto Recharge waits before it charges again (#18233).
#[tokio::test]
async fn a_recharge_whose_answer_did_not_come_is_not_said_to_have_failed() -> TestResult {
    ou_testkit::trace_everything();
    let store = Arc::new(InMemoryAiStore::new());
    store.put_project(PROJECT, project(100, true));
    let (guard, _) = local_guard();
    let charger = Charger::accepting();
    let billing = AiBilling::new(store.clone(), guard.clone(), true, Some(charger.clone()));
    let words = "It is not known yet whether this payment went through.";
    *charger.charge.lock() = Err(ChargeError::OutcomeUnknown(words.to_string()));
    let not_known = || Err(DbError::ServiceUnavailable(words.to_string()));
    assert_eq!(billing.recharge_balance(PROJECT, 25.0).await, not_known());
    assert!(!guard.has_recent_failure(PROJECT).await);
    let automatic = billing.recharge_if_balance_is_low(PROJECT, None).await;
    assert_eq!(automatic, not_known());
    assert!(guard.has_recent_failure(PROJECT).await);
    let row = store.project(PROJECT).ok_or("no project")?;
    assert!(!row.failed_ai_balance_charge_notification_sent_to_owners);
    assert_eq!(balance(store.as_ref()).await?, 100);
    Ok(())
}

/// So it is with a cloud marketplace: credits that were added with the charge are not added again,
/// and a recharge of which nobody knows whether it went through is not said to have failed.
#[tokio::test]
async fn a_marketplace_recharge_is_not_added_twice_nor_called_failed_too_early() -> TestResult {
    let store = Arc::new(InMemoryAiStore::new());
    let mut billed_there = project(100, true);
    billed_there.billing.billing_marketplace = Some("AWS".to_string());
    store.put_project(PROJECT, billed_there);
    let (guard, _) = local_guard();
    let charger = Charger::accepting();
    let billing = AiBilling::new(store.clone(), guard.clone(), true, Some(charger.clone()));
    *charger.marketplace.lock() = Ok(BalanceRecharged::Credited {
        amount_in_cents: 2500,
        balance_in_cents: 2600,
    });
    assert_eq!(billing.recharge_balance(PROJECT, 25.0).await?, 2600);

    let words = "It is not known whether this recharge went through.";
    *charger.marketplace.lock() = Err(ChargeError::OutcomeUnknown(words.to_string()));
    let not_known = || Err(DbError::ServiceUnavailable(words.to_string()));
    assert_eq!(billing.recharge_balance(PROJECT, 25.0).await, not_known());
    let automatic = billing.recharge_if_balance_is_low(PROJECT, None).await;
    assert_eq!(automatic, not_known());
    assert!(guard.has_recent_failure(PROJECT).await);
    let row = store.project(PROJECT).ok_or("no project")?;
    assert!(!row.failed_ai_balance_charge_notification_sent_to_owners);
    assert_eq!(balance(store.as_ref()).await?, 100);
    Ok(())
}

/// The project's row as another server leaves it between two reads.
#[derive(Debug)]
struct Sequenced {
    inner: Arc<InMemoryAiStore>,
    rows: Mutex<VecDeque<Option<ProjectAiRow>>>,
    fail_credit: bool,
}

#[async_trait]
impl ProjectAiStore for Sequenced {
    async fn project_ai_row(&self, project_id: Uuid) -> Result<Option<ProjectAiRow>, DbError> {
        let next = self.rows.lock().pop_front();
        match next {
            Some(row) => Ok(row),
            None => self.inner.project_ai_row(project_id).await,
        }
    }

    async fn project_billing_details(
        &self,
        project_id: Uuid,
    ) -> Result<Option<ProjectBillingDetails>, DbError> {
        self.inner.project_billing_details(project_id).await
    }

    async fn deduct_ai_balance(&self, project_id: Uuid, amount: i64) -> Result<(), DbError> {
        self.inner.deduct_ai_balance(project_id, amount).await
    }

    async fn credit_ai_balance(&self, project_id: Uuid, amount: i64) -> Result<(), DbError> {
        if self.fail_credit {
            return Err(DbError::Database("credit".to_string()));
        }
        self.inner.credit_ai_balance(project_id, amount).await
    }
}

#[tokio::test]
async fn auto_recharge_reads_again_under_the_lock() -> TestResult {
    ou_testkit::trace_everything();
    let inner = Arc::new(InMemoryAiStore::new());
    inner.put_project(PROJECT, project(0, true));
    let low = project(0, true).ai;
    let refilled = project(5000, true).ai;
    let charger = Charger::accepting();
    let with_rows = |rows: Vec<Option<ProjectAiRow>>, fail_credit: bool| {
        let (guard, _) = local_guard();
        AiBilling::new(
            Arc::new(Sequenced {
                inner: inner.clone(),
                rows: Mutex::new(rows.into()),
                fail_credit,
            }),
            guard,
            true,
            Some(charger.clone()),
        )
    };
    // Another server recharged while this one waited for the lock.
    let billing = with_rows(vec![Some(low.clone()), Some(refilled)], false);
    assert_eq!(
        billing.recharge_if_balance_is_low(PROJECT, None).await?,
        5000
    );
    // The project went away.
    let billing = with_rows(vec![Some(low.clone()), None], false);
    assert_eq!(billing.recharge_if_balance_is_low(PROJECT, None).await?, 0);
    assert!(charger.charges.lock().is_empty());
    // Charged, and the credits could not be added: the error is the caller's.
    let billing = with_rows(vec![Some(low)], true);
    assert_eq!(
        billing.recharge_if_balance_is_low(PROJECT, None).await,
        Err(DbError::Database("credit".to_string()))
    );
    Ok(())
}

/// A cache that is down.
#[derive(Debug)]
struct Down;

#[async_trait]
impl CacheBackend for Down {
    async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("down".to_string()))
    }

    async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), CacheError> {
        Err(CacheError::Backend("down".to_string()))
    }

    async fn delete(&self, _key: &str) -> Result<(), CacheError> {
        Err(CacheError::Backend("down".to_string()))
    }
}

#[async_trait]
impl DistributedLock for Down {
    async fn acquire(&self, _key: &str, _ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        Err(CacheError::Backend("down".to_string()))
    }

    async fn release(&self, _lease: &LockLease) -> Result<bool, CacheError> {
        Err(CacheError::Backend("down".to_string()))
    }
}

#[tokio::test]
async fn without_the_lock_auto_recharge_does_not_run() -> TestResult {
    ou_testkit::trace_everything();
    let store = Arc::new(InMemoryAiStore::new());
    store.put_project(PROJECT, project(100, true));
    let charger = Charger::accepting();
    for guard in [
        RechargeGuard::without_valkey(),
        RechargeGuard::new(Arc::new(Down), Arc::new(Down)),
    ] {
        assert!(!guard.has_recent_failure(PROJECT).await);
        guard.remember_failure(PROJECT).await;
        guard.forget_failure(PROJECT).await;
        let billing = AiBilling::new(store.clone(), guard.clone(), true, Some(charger.clone()));
        assert_eq!(
            billing.recharge_if_balance_is_low(PROJECT, None).await?,
            100
        );
        // A recharge by hand proceeds without it.
        assert_eq!(billing.recharge_balance(PROJECT, 20.0).await?, 2100);
        store.put_project(PROJECT, project(100, true));
    }
    // A lease that cannot be given back is left to run out.
    RechargeGuard::new(Arc::new(Down), Arc::new(Down))
        .release_lock(Some(LockLease {
            key: "k".to_string(),
            token: "t".to_string(),
        }))
        .await;
    RechargeGuard::without_valkey().release_lock(None).await;

    // A recharge under way elsewhere is waited for, then given up on.
    let (guard, cache) = local_guard();
    let held = cache
        .acquire(&RechargeGuard::lock_key(PROJECT), Duration::from_secs(30))
        .await?
        .ok_or("not held")?;
    let billing = AiBilling::new(store.clone(), guard.clone(), true, Some(charger.clone()));
    assert_eq!(
        billing.recharge_if_balance_is_low(PROJECT, None).await?,
        100
    );
    cache.release(&held).await?;
    assert_eq!(charger.charges.lock().len(), 2);
    Ok(())
}

#[tokio::test]
async fn the_lock_and_the_failure_are_nodes_in_valkey() -> TestResult {
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ou_cache::ValkeyCacheBackend::connect(&url).await?);
    let client = ou_testkit::or_skip!(crate::daily_usage::valkey().await?);
    let guard = RechargeGuard::new(valkey.clone(), valkey.clone())
        .with_acquire_timeout(Duration::from_millis(150));
    let project = Uuid::new_v4();
    let lease = guard.take_lock(project).await.ok_or("no lock")?;
    // Node's servers wait on the same key.
    let held: Option<String> = fred::interfaces::KeysInterface::get(
        &client,
        format!("mutex:AIBillingService.recharge-{project}"),
    )
    .await?;
    assert_eq!(held.as_deref(), Some(lease.token.as_str()));
    assert!(guard.take_lock(project).await.is_none());
    guard.release_lock(Some(lease)).await;
    let lease = guard.take_lock(project).await.ok_or("no lock")?;
    guard.release_lock(Some(lease)).await;

    guard.remember_failure(project).await;
    let failed_at: Option<String> =
        fred::interfaces::KeysInterface::get(&client, format!("ai-auto-recharge-failed-{project}"))
            .await?;
    assert!(failed_at.is_some_and(|at| at.ends_with('Z')));
    assert!(guard.has_recent_failure(project).await);
    guard.forget_failure(project).await;
    assert!(!guard.has_recent_failure(project).await);

    // Renewable lock keeps the Valkey lease alive past its initial TTL (#14199).
    let renewable_guard = RechargeGuard::new(valkey.clone(), valkey.clone())
        .with_lock_timeout(Duration::from_millis(200))
        .with_acquire_timeout(Duration::from_millis(50));
    let held_guard = renewable_guard
        .take_renewable_lock(project)
        .await
        .ok_or("no renewable lock")?;
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert!(held_guard.is_held());
    assert!(!held_guard.is_lost());
    // A competing replica still cannot take the lock while the first holds it.
    assert!(renewable_guard.take_renewable_lock(project).await.is_none());
    renewable_guard
        .release_renewable_lock(Some(held_guard))
        .await;
    let reacquired = renewable_guard
        .take_renewable_lock(project)
        .await
        .ok_or("lock not released")?;
    renewable_guard
        .release_renewable_lock(Some(reacquired))
        .await;
    Ok(())
}

#[tokio::test]
async fn slow_recharge_renews_lock_so_competing_recharge_cannot_overlap() -> TestResult {
    #[derive(Debug)]
    struct SlowCharger {
        delay: Duration,
        calls: Mutex<u32>,
    }

    #[async_trait]
    impl AiCreditCharger for SlowCharger {
        async fn record_marketplace_recharge(
            &self,
            _project_id: Uuid,
            _amount_in_usd: f64,
            _is_automatic: bool,
        ) -> Result<BalanceRecharged, ChargeError> {
            Ok(BalanceRecharged::Charged)
        }

        async fn has_payment_methods(
            &self,
            _customer_id: Option<&str>,
        ) -> Result<bool, ChargeError> {
            Ok(true)
        }

        async fn charge_customer(
            &self,
            _charge: &CustomerCharge,
        ) -> Result<BalanceRecharged, ChargeError> {
            *self.calls.lock() += 1;
            tokio::time::sleep(self.delay).await;
            Ok(BalanceRecharged::Charged)
        }
    }

    let store = Arc::new(InMemoryAiStore::new());
    store.put_project(PROJECT, project(500, true));
    let cache = Arc::new(LocalCacheBackend::new(100));
    // The lock is renewed at 80% of its lease, so the lease leaves the renewal 300 ms to be on
    // time: a 120 ms lease left it 24, which a loaded CI runner missed, and the second recharge
    // then took the lock and charged too (run 50382008397). The charge outlasts three leases.
    let guard = RechargeGuard::new(cache.clone(), cache.clone())
        .with_lock_timeout(Duration::from_millis(1500))
        .with_acquire_timeout(Duration::from_secs(10));
    let charger = Arc::new(SlowCharger {
        delay: Duration::from_millis(4000),
        calls: Mutex::new(0),
    });
    let billing = AiBilling::new(store.clone(), guard, true, Some(charger.clone()));

    let (a, b) = tokio::join!(
        billing.recharge_if_balance_is_low(PROJECT, None),
        billing.recharge_if_balance_is_low(PROJECT, None),
    );
    assert_eq!(a?, 3000);
    assert_eq!(b?, 3000);
    // Because the first holder renewed its 1.5 s lock across the 4 s charge, the second
    // waiter saw the updated balance after acquiring and charged nothing.
    assert_eq!(*charger.calls.lock(), 1);
    Ok(())
}

#[tokio::test]
async fn recharges_at_once_each_add_their_credits_on_postgres() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres().await?);
    stores.add_project(PROJECT, &project(100, false)).await?;
    let charger = Charger::accepting();
    let billing = AiBilling::new(
        stores.projects.clone(),
        RechargeGuard::without_valkey(),
        true,
        Some(charger.clone()),
    );
    let (first, second) = tokio::join!(
        billing.recharge_balance(PROJECT, 20.0),
        billing.recharge_balance(PROJECT, 30.0)
    );
    first?;
    second?;
    assert_eq!(balance(stores.projects.as_ref()).await?, 5100);
    // A failed charge adds nothing.
    *charger.charge.lock() = Err(ChargeError::Refused("Declined".to_string()));
    assert!(billing.recharge_balance(PROJECT, 20.0).await.is_err());
    assert_eq!(balance(stores.projects.as_ref()).await?, 5100);
    Ok(())
}

#[test]
fn auto_recharge_is_read_from_the_row_or_a_change() {
    let row = ProjectAiRow {
        enable_auto_recharge_ai_balance: true,
        ..ProjectAiRow::default()
    };
    assert_eq!(
        auto_recharge_settings(&row, None),
        AutoRechargeSettings {
            is_set_up: true,
            recharge_by_in_usd: 20,
            when_balance_falls_to_in_usd: 10
        }
    );
    assert!(!auto_recharge_settings(&ProjectAiRow::default(), None).is_set_up);
    let change = AutoRechargeChange {
        enable_auto_recharge_ai_balance: true,
        auto_ai_recharge_by_balance_in_usd: Some(0),
        ..AutoRechargeChange::default()
    };
    // A change decides, even off the row's settings.
    let changed = auto_recharge_settings(&ProjectAiRow::default(), Some(&change));
    assert_eq!(changed.recharge_by_in_usd, 0);
    assert!(!changed.is_set_up);
    let change = AutoRechargeChange {
        enable_auto_recharge_ai_balance: true,
        auto_recharge_ai_when_current_balance_falls_in_usd: Some(30),
        ..AutoRechargeChange::default()
    };
    let changed = auto_recharge_settings(&ProjectAiRow::default(), Some(&change));
    assert!(changed.is_set_up);
    assert_eq!(changed.when_balance_falls_to_in_usd, 30);
    let off = AutoRechargeChange::default();
    assert!(!auto_recharge_settings(&row, Some(&off)).is_set_up);
}

#[test]
fn the_guard_names_nodes_keys() {
    let project = Uuid::from_u128(7);
    assert_eq!(
        RechargeGuard::lock_key(project),
        format!("mutex:AIBillingService.recharge-{project}")
    );
    assert_eq!(
        RechargeGuard::failure_key(project),
        format!("ai-auto-recharge-failed-{project}")
    );
}

#[test]
fn invoices_go_to_each_address_once() {
    assert_eq!(parse_email_list(None), Vec::<String>::new());
    assert_eq!(parse_email_list(Some("")), Vec::<String>::new());
    assert_eq!(
        parse_email_list(Some(
            " AP@acme.test, books@acme.test;ap@acme.test\nother@acme.test "
        )),
        vec!["ap@acme.test", "books@acme.test", "other@acme.test"]
    );
}
