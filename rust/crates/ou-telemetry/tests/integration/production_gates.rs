//! Live PostgreSQL + Valkey + ClickHouse integration tests for Wave 2D
//! production telemetry gates:
//! - `PgValkeyBudgetGate` (3-tier hierarchy, Valkey Lua accounting, reconciliation, fail-open)
//! - `ValkeyRpmLimiter` (atomic INCRBY+EXPIRE Lua, window reset, fail-open)
//! - `ValkeyQueueShedder` (PG `ou_jobs` backlog + hysteresis + Valkey memory/backpressure)
//! - `TelemetryInsertBackpressure` + `WalBatchWriter` (ClickHouse insert failure -> Valkey marker)
//! - `PgBillingProjectAdmission` (`BILLING_ENABLED=true`: Free/Paid/Marketplace/Reseller/provider)
//! - `build_production_otlp_router` + `spawn_production_otlp_grpc_server` end-to-end

use async_trait::async_trait;
use axum::body::Body;
use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use fred::interfaces::KeysInterface;
use fred::prelude::Builder;
use http::{Method, Request, StatusCode};
use ou_billing::{
    BillingError, BillingProvider, BillingService, BillingSettings, BillingSubscription, Invoice,
    InvoicePaymentResult, MeteredPlanPrice, MeteredSubscription, MeteredUsageWriteOptions,
    NewCustomer, PaymentMethod, PlanSubscription, SubscribeToMeteredPlan, SubscribeToPlan,
    SubscriptionItemSpec, SubscriptionPlans, SubscriptionStatus, SubscriptionStatusPage,
};
use ou_cache::{CacheBackend, CacheError, LocalCacheBackend, ValkeyCacheBackend};
use ou_crypto::{encrypt, legacy_hash_bare};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig, WalConfig};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_telemetry::auth::{
    BudgetCharge, BudgetRefusalKind, BudgetScope, BudgetSignal, ChargedScope, QueueShedder,
    RpmDecision, HEADER_ONEUPTIME_TOKEN,
};
use ou_telemetry::billing_admission::{
    forget_billing_answer, shared_generation_key, shared_verdict_key, PgBillingProjectAdmission,
};
use ou_telemetry::budget_gate::{
    budget_active_set_key, budget_day_key, budget_rate_key, compute_budget_day, PgValkeyBudgetGate,
    BUDGET_TOTAL_SIGNAL_SLUG, GLOBAL_CONFIG_ID,
};
use ou_telemetry::ingestion_keys::{
    IngestionKeyError, PayAsYouGo, PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE,
};
use ou_telemetry::production::{build_production_otlp_router, ProductionOtlpConfig};
use ou_telemetry::ttl_cache::ManualClock;
use ou_telemetry::valkey_gates::{
    is_valkey_over_memory_limit, parse_queued_telemetry_job_key, parse_valkey_info, rpm_rate_key,
    QueueShedderSettings, TelemetryInsertBackpressure, ValkeyQueueShedder, ValkeyRpmLimiter,
};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use ou_workers::TELEMETRY_INSERT_BACKPRESSURE_KEY;
use parking_lot::Mutex;
use serde_json::json;
use sqlx::PgPool;
use std::fmt;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn valkey_backend() -> Result<Option<Arc<ValkeyCacheBackend>>, Box<dyn std::error::Error>> {
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(None);
    };
    Ok(Some(Arc::new(ValkeyCacheBackend::connect(&url).await?)))
}

async fn insert_project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Test', $2)"#,
    )
    .bind(id)
    .bind(format!("test-{id}"))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_ingestion_key(
    pool: &PgPool,
    project_id: Uuid,
    raw_secret: &str,
    encryption_secret: &str,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    let hash = legacy_hash_bare(&raw_secret.to_lowercase(), encryption_secret);
    let sealed = encrypt(raw_secret, encryption_secret);
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey"
           ("_id", "version", "projectId", "name", "secretKey", "secretKeyHash", "keyType", "isEnabled")
           VALUES ($1, 1, $2, 'Test Key', $3, $4, 'Server', true)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(sealed)
    .bind(hash)
    .execute(pool)
    .await?;
    Ok(id)
}

fn sample_plans() -> SubscriptionPlans {
    SubscriptionPlans::from_env([
        (
            "SUBSCRIPTION_PLAN_FREE",
            "Free,price_free_m,price_free_y,0,0,1,0",
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,price_growth_m,price_growth_y,22,220,2,14",
        ),
        (
            "SUBSCRIPTION_PLAN_SCALE",
            "Scale,price_scale_m,price_scale_y,99,990,3,14",
        ),
    ])
}

/// What happens while the payment provider is being asked.
type Meanwhile = Pin<Box<dyn Future<Output = ()> + Send>>;

struct MockBillingProvider {
    has_methods: AtomicBool,
    fail_unavailable: AtomicBool,
    calls: AtomicUsize,
    meanwhile: Mutex<Option<Meanwhile>>,
}

impl fmt::Debug for MockBillingProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockBillingProvider")
            .finish_non_exhaustive()
    }
}

impl MockBillingProvider {
    fn new(has_methods: bool) -> Self {
        Self {
            has_methods: AtomicBool::new(has_methods),
            fail_unavailable: AtomicBool::new(false),
            calls: AtomicUsize::new(0),
            meanwhile: Mutex::new(None),
        }
    }
}

#[async_trait]
impl BillingProvider for MockBillingProvider {
    async fn create_customer(&self, _: NewCustomer<'_>) -> Result<String, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn subscribe_to_plan(
        &self,
        _: SubscribeToPlan<'_>,
    ) -> Result<PlanSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn subscribe_to_metered_plan(
        &self,
        _: SubscribeToMeteredPlan<'_>,
    ) -> Result<MeteredSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn is_promo_code_valid(&self, _: &str) -> Result<bool, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn change_plan(
        &self,
        _: &str,
        _: &[SubscriptionItemSpec],
        _: &str,
    ) -> Result<BillingSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn change_quantity(&self, _: &str, _: u64, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn add_or_update_metered_pricing(
        &self,
        _: &str,
        _: &MeteredPlanPrice,
        _: u64,
        _: MeteredUsageWriteOptions<'_>,
    ) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn pay_invoice(&self, _: &str) -> Result<InvoicePaymentResult, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn extend_trial(&self, _: &str, _: u32, _: i64) -> Result<i64, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn cancel_subscription(&self, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_customer_balance(&self, _: &str) -> Result<i64, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_subscription_items(
        &self,
        _: &str,
    ) -> Result<Vec<SubscriptionItemSpec>, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_subscription(&self, _: &str) -> Result<BillingSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_subscription_status(&self, _: &str) -> Result<SubscriptionStatus, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn list_subscription_statuses(
        &self,
        _: Option<&str>,
        _: u32,
    ) -> Result<SubscriptionStatusPage, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_payment_methods(&self, _: &str) -> Result<Vec<PaymentMethod>, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn has_payment_methods(&self, _customer_id: &str) -> Result<bool, BillingError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail_unavailable.load(Ordering::SeqCst) {
            return Err(BillingError::ServiceUnavailable(
                "Stripe API temporarily unavailable".to_string(),
            ));
        }
        let answer = self.has_methods.load(Ordering::SeqCst);
        let meanwhile = self.meanwhile.lock().take();
        if let Some(meanwhile) = meanwhile {
            meanwhile.await;
        }
        Ok(answer)
    }
    async fn set_default_payment_method(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn make_payment_method_default(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn sync_subscription_payment_methods_with_customer_default(
        &self,
        _: &str,
    ) -> Result<Vec<String>, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn delete_payment_method(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_setup_intent_secret(&self, _: &str) -> Result<String, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_invoices(&self, _: &str) -> Result<Vec<Invoice>, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_invoice(&self, _: &str, _: &str) -> Result<Invoice, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn void_invoice(&self, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn generate_invoice_and_charge_customer(
        &self,
        _: ou_billing::InvoiceCharge<'_>,
    ) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
}

#[tokio::test]
async fn pg_valkey_budget_gate_enforces_three_tier_hierarchy_and_rate_limits() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let valkey = ou_testkit::or_skip!(valkey_backend().await?);
    let client = valkey.client().clone();

    let project_id = insert_project(&pool).await?;
    let key_id =
        insert_ingestion_key(&pool, project_id, &Uuid::new_v4().to_string(), "sec").await?;
    let pid = project_id.to_string();
    let kid = key_id.to_string();

    let now = Utc
        .with_ymd_and_hms(2026, 12, 14, 10, 0, 0)
        .single()
        .ok_or("bad date")?;
    let day = compute_budget_day(now, Some("00:00"), Some("UTC"));
    assert_eq!(day.id, "20261214T0000Z");

    let gate = PgValkeyBudgetGate::new(pool.clone(), Some(client.clone()));

    // 1. Unlimited project admits immediately without writing Valkey counters.
    assert!(gate
        .admit_at(&pid, &kid, BudgetSignal::Logs, 1024, now)
        .await
        .is_ok());
    let proj_log_key = budget_day_key(&day.id, "project", &pid, "logs");
    let exists: i64 = client.exists(&proj_log_key).await?;
    assert_eq!(exists, 0);

    // 2. Configure small per-signal daily limit on Project (~1 KiB = 1024 / 2^30 GiB)
    //    and a slightly tighter key limit (~512 B).
    let one_kib_gb = 1024.0_f64 / (1024.0 * 1024.0 * 1024.0);
    let half_kib_gb = 512.0_f64 / (1024.0 * 1024.0 * 1024.0);
    sqlx::query(r#"UPDATE "Project" SET "logsDailyIngestionBudgetInGB" = $2 WHERE "_id" = $1"#)
        .bind(project_id)
        .bind(one_kib_gb)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"UPDATE "TelemetryIngestionKey" SET "logsDailyIngestionBudgetInGB" = $2 WHERE "_id" = $1"#,
    )
    .bind(key_id)
    .bind(half_kib_gb)
    .execute(&pool)
    .await?;
    gate.clear_project_cache(Some(&pid));
    gate.clear_key_cache(Some(&kid));

    // First 600 bytes crosses key's 512 B limit (Node admits crossing request, refuses next).
    assert!(gate
        .admit_at(&pid, &kid, BudgetSignal::Logs, 600, now)
        .await
        .is_ok());
    // Second request is refused at IngestionKey scope (403 DailyBudgetExhausted).
    let refusal = gate
        .admit_at(&pid, &kid, BudgetSignal::Logs, 100, now)
        .await
        .err()
        .ok_or("expected key daily exhaustion")?;
    assert_eq!(refusal.kind, BudgetRefusalKind::DailyBudgetExhausted);
    assert_eq!(refusal.scope, BudgetScope::IngestionKey);
    assert!(refusal.retry_after_seconds.is_none());

    // Another key in the same project can still send up to the project's 1024 B limit (600 already used).
    let key2 = insert_ingestion_key(&pool, project_id, &Uuid::new_v4().to_string(), "sec").await?;
    let kid2 = key2.to_string();
    assert!(gate
        .admit_at(&pid, &kid2, BudgetSignal::Logs, 500, now)
        .await
        .is_ok());
    // Now project total logs used = 1100 >= 1024 -> refused at ProjectSignal scope!
    let proj_refusal = gate
        .admit_at(&pid, &kid2, BudgetSignal::Logs, 50, now)
        .await
        .err()
        .ok_or("expected project signal daily exhaustion")?;
    assert_eq!(proj_refusal.kind, BudgetRefusalKind::DailyBudgetExhausted);
    assert_eq!(proj_refusal.scope, BudgetScope::ProjectSignal);

    // 3. A batch counted at 1,000 B as it arrived and stored in 100 B is settled to it, which
    //    brings the project back under 1024 B, so it admits again.
    gate.settle_charge_at(
        &BudgetCharge {
            day_id: day.id.clone(),
            counted_bytes: 1_000,
            scopes: vec![ChargedScope {
                scope: "project",
                scope_id: pid.clone(),
                signal_slug: "logs".to_string(),
                warning_bytes: None,
            }],
        },
        100,
        now,
    )
    .await;
    assert!(gate
        .admit_at(&pid, &kid2, BudgetSignal::Logs, 100, now)
        .await
        .is_ok());

    // 4. Project total budget overrides everything when exhausted (tier 1 beats tier 2).
    sqlx::query(r#"UPDATE "Project" SET "totalDailyIngestionBudgetInGB" = $2 WHERE "_id" = $1"#)
        .bind(project_id)
        .bind(half_kib_gb)
        .execute(&pool)
        .await?;
    gate.clear_project_cache(Some(&pid));
    assert!(gate
        .admit_at(&pid, &kid2, BudgetSignal::Traces, 600, now)
        .await
        .is_ok());
    let total_refusal = gate
        .admit_at(&pid, &kid2, BudgetSignal::Metrics, 10, now)
        .await
        .err()
        .ok_or("expected project total daily exhaustion")?;
    assert_eq!(total_refusal.kind, BudgetRefusalKind::DailyBudgetExhausted);
    assert_eq!(total_refusal.scope, BudgetScope::ProjectTotal);

    // 5. Project 0 override lifts instance default set in GlobalConfig.
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "tracesDailyIngestionBudgetInGB" = $2 WHERE "_id" = $1"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .bind(half_kib_gb)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "Project" SET "totalDailyIngestionBudgetInGB" = 0, "tracesDailyIngestionBudgetInGB" = 0 WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    gate.clear_instance_cache();
    gate.clear_project_cache(Some(&pid));
    assert!(gate
        .admit_at(&pid, &kid2, BudgetSignal::Traces, 5_000, now)
        .await
        .is_ok());

    // 6. Per-second GCRA rate limit (~1 KiB/s) refuses burst > 1s with RateLimited + retry_after.
    let one_kib_mb = 1024.0_f64 / (1024.0 * 1024.0);
    sqlx::query(
        r#"UPDATE "Project" SET "metricsIngestionRateLimitInMBPerSecond" = $2 WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .bind(one_kib_mb)
    .execute(&pool)
    .await?;
    gate.clear_project_cache(Some(&pid));
    assert!(gate
        .admit_at(&pid, &kid2, BudgetSignal::Metrics, 3_072, now)
        .await
        .is_ok());
    let rate_refusal = gate
        .admit_at(&pid, &kid2, BudgetSignal::Metrics, 100, now)
        .await
        .err()
        .ok_or("expected rate limit refusal")?;
    assert_eq!(rate_refusal.kind, BudgetRefusalKind::RateLimited);
    assert_eq!(rate_refusal.scope, BudgetScope::ProjectSignal);
    assert!(rate_refusal.retry_after_seconds.unwrap_or(0) >= 1);

    // 7. Fail-open when Valkey is None or disconnected.
    let fail_open_gate = PgValkeyBudgetGate::new(pool.clone(), None);
    assert!(fail_open_gate
        .admit_at(&pid, &kid2, BudgetSignal::Metrics, 100_000, now)
        .await
        .is_ok());

    // Cleanup Valkey keys created by this test.
    for k in [
        budget_day_key(&day.id, "project", &pid, "logs"),
        budget_day_key(&day.id, "project", &pid, "traces"),
        budget_day_key(&day.id, "project", &pid, "metrics"),
        budget_day_key(&day.id, "project", &pid, BUDGET_TOTAL_SIGNAL_SLUG),
        budget_day_key(&day.id, "ingestion-key", &kid, "logs"),
        budget_rate_key("project", &pid, "logs"),
        budget_rate_key("project", &pid, "traces"),
        budget_rate_key("project", &pid, "metrics"),
        budget_rate_key("project", &pid, BUDGET_TOTAL_SIGNAL_SLUG),
        budget_rate_key("ingestion-key", &kid, "logs"),
        budget_active_set_key(&day.id),
    ] {
        let _: i64 = client.del(&k).await?;
    }
    Ok(())
}

#[tokio::test]
async fn valkey_rpm_limiter_counts_sets_ttl_and_fails_open() -> TestResult {
    let valkey = ou_testkit::or_skip!(valkey_backend().await?);
    let client = valkey.client().clone();
    let limiter = ValkeyRpmLimiter::with_jitter(client.clone(), 0);

    let key_id = Uuid::new_v4().to_string();
    let now = Utc
        .with_ymd_and_hms(2026, 12, 14, 10, 15, 20)
        .single()
        .ok_or("bad date")?;
    let bucket = now.timestamp_millis().div_euclid(60_000);
    let redis_key = rpm_rate_key(&key_id, bucket);

    // 0 limit -> unlimited without touching Valkey.
    assert_eq!(
        limiter.consume_at(&key_id, 0, now).await,
        RpmDecision::Allowed
    );
    let exists: i64 = client.exists(&redis_key).await?;
    assert_eq!(exists, 0);

    // Limit = 3: first 3 allowed, 4th rate-limited with retry_after = 40s.
    for _ in 0..3 {
        assert_eq!(
            limiter.consume_at(&key_id, 3, now).await,
            RpmDecision::Allowed
        );
    }
    assert_eq!(
        limiter.consume_at(&key_id, 3, now).await,
        RpmDecision::RateLimited {
            retry_after_seconds: 40,
            first_in_window: true,
        }
    );
    assert_eq!(
        limiter.consume_at(&key_id, 3, now).await,
        RpmDecision::RateLimited {
            retry_after_seconds: 40,
            first_in_window: false,
        }
    );

    let ttl: i64 = client.ttl(&redis_key).await?;
    assert!(ttl > 60 && ttl <= 120, "unexpected TTL: {ttl}");

    // Disconnected client fails open (`CounterUnavailable`).
    let disconnected = Builder::default_centralized().build()?;
    let offline_limiter = ValkeyRpmLimiter::with_jitter(disconnected, 0);
    assert_eq!(
        offline_limiter.consume_at(&key_id, 1, now).await,
        RpmDecision::CounterUnavailable
    );

    let _: i64 = client.del(&redis_key).await?;
    Ok(())
}

#[tokio::test]
async fn valkey_queue_shedder_and_clickhouse_backpressure_integration() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let valkey = ou_testkit::or_skip!(valkey_backend().await?);
    let client = valkey.client().clone();

    // Ensure clean backpressure key before starting.
    let _: i64 = client.del(TELEMETRY_INSERT_BACKPRESSURE_KEY).await?;

    // 1. PG ou_jobs shedding + 80% release hysteresis.
    let pg_jobs = PgJobQueue::new(pool.clone());
    pg_jobs.ensure_schema().await?;
    let project_a = Uuid::new_v4().to_string();
    let project_b = Uuid::new_v4().to_string();

    for i in 0..5 {
        let mut job = EnqueueJob::new(
            "Telemetry",
            json!({ "projectId": project_a, "signal": "logs" }),
        );
        job.idempotency_key = Some(format!("logs-{project_a}-batch-{i}"));
        pg_jobs.enqueue(&job).await?;
    }

    let shedder = ValkeyQueueShedder::new(
        Some(pool.clone()),
        Some(client.clone()),
        QueueShedderSettings {
            project_queue_limit: 5,
            valkey_memory_limit_percent: 85,
            retry_after_seconds: 30,
            refresh_interval: Duration::from_secs(10),
            stale_after: Duration::from_secs(60),
            ..QueueShedderSettings::default()
        },
    );

    // Before first refresh -> fails open.
    assert!(shedder.check_shed(&project_a, BudgetSignal::Logs).is_none());

    shedder.refresh().await;
    // Project A logs >= 5 -> shed; Project A traces & Project B logs -> NOT shed.
    let shed = shedder
        .check_shed(&project_a, BudgetSignal::Logs)
        .ok_or("expected project A logs to shed")?;
    assert_eq!(shed.scope, BudgetScope::QueueBacklogged);
    assert_eq!(shed.retry_after_seconds, Some(30));
    assert!(shedder
        .check_shed(&project_a, BudgetSignal::Traces)
        .is_none());
    assert!(shedder.check_shed(&project_b, BudgetSignal::Logs).is_none());

    // Delete 1 job -> 4 left = 80% of 5 -> STILL shed because of hysteresis!
    sqlx::query(
        r#"DELETE FROM "ou_jobs" WHERE "id" = (SELECT "id" FROM "ou_jobs" WHERE "queue" = 'Telemetry' LIMIT 1)"#,
    )
    .execute(&pool)
    .await?;
    shedder.refresh().await;
    assert!(shedder.check_shed(&project_a, BudgetSignal::Logs).is_some());

    // Delete 1 more -> 3 left < 80% of 5 -> released!
    sqlx::query(
        r#"DELETE FROM "ou_jobs" WHERE "id" = (SELECT "id" FROM "ou_jobs" WHERE "queue" = 'Telemetry' LIMIT 1)"#,
    )
    .execute(&pool)
    .await?;
    shedder.refresh().await;
    assert!(shedder.check_shed(&project_a, BudgetSignal::Logs).is_none());

    // 2. ClickHouse insert failure via WalBatchWriter sets TELEMETRY_INSERT_BACKPRESSURE_KEY in Valkey!
    let wal_dir = tempfile::tempdir()?;
    let bp = Arc::new(TelemetryInsertBackpressure::new(
        Arc::clone(&valkey) as Arc<dyn CacheBackend>
    ));
    let wal_writer = WalBatchWriter::open(WalBatcherConfig::new(WalConfig::new(wal_dir.path())))?
        .with_backpressure(Arc::clone(&bp));
    wal_writer
        .enqueue_row("LogItemV3", &json!({ "body": "hello" }))
        .await?;
    wal_writer.flush_all_to_wal().await?;

    // Drain against an unreachable ClickHouse endpoint -> error AND Valkey key set with ~120s TTL.
    let bad_ch = ClickHouseClient::new(ClickHouseConfig {
        request_timeout: Duration::from_millis(500),
        ..ClickHouseConfig::new("http://127.0.0.1:1")
    })?;
    assert!(wal_writer.drain_wal_to_clickhouse(&bad_ch).await.is_err());
    assert!(bp.is_active().await);
    assert!(ou_workers::is_clickhouse_pushing_back(valkey.as_ref()).await);
    let ttl: i64 = client.ttl(TELEMETRY_INSERT_BACKPRESSURE_KEY).await?;
    assert!(ttl > 60 && ttl <= 120, "unexpected backpressure TTL: {ttl}");

    // The shedder refuses nothing for it, as Node's never did: OneUptime
    // Health says ClickHouse pushes back (clickhouse-insert-backpressure).
    shedder.refresh().await;
    assert!(shedder
        .check_shed(&project_b, BudgetSignal::Metrics)
        .is_none());

    // Throttle prevents immediate rewrite within 10s.
    assert!(!bp.record().await);

    // Cleanup global backpressure key.
    let _: i64 = client.del(TELEMETRY_INSERT_BACKPRESSURE_KEY).await?;

    // Pure helper unit assertions.
    let info = parse_valkey_info("# Memory\nused_memory:900\nmaxmemory:1000\n");
    assert!(is_valkey_over_memory_limit(&info, 85));
    assert!(!is_valkey_over_memory_limit(&info, 95));
    let parsed_job = parse_queued_telemetry_job_key(&format!("traces-{project_a}-123"));
    assert_eq!(
        parsed_job,
        Some((project_a.to_lowercase(), BudgetSignal::Traces))
    );
    Ok(())
}

/// What the shedder refuses is written where OneUptime Health reads it
/// (#14998, Node's `TelemetryIngestRefusalsFleet`, #12764): after a refresh
/// that refuses a project's logs for their backlog in `ou_jobs`, its snapshot
/// is in Valkey, in the Node release's shape, for a minute, and its name in
/// the set; once the backlog is stored, the next refresh takes both back.
#[tokio::test]
async fn the_shedder_writes_what_it_refuses_where_oneuptime_health_reads_it() -> TestResult {
    use ou_admin::telemetry_refusals::{TelemetryIngestRefusalsFleet, TelemetryRefusalsKeys};

    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let valkey = ou_testkit::or_skip!(valkey_backend().await?);
    let pg_jobs = PgJobQueue::new(pool.clone());
    pg_jobs.ensure_schema().await?;
    let project = Uuid::new_v4().to_string();
    for i in 0..3 {
        let mut job = EnqueueJob::new(
            "Telemetry",
            json!({ "projectId": project, "signal": "logs" }),
        );
        job.idempotency_key = Some(format!("logs-{project}-batch-{i}"));
        pg_jobs.enqueue(&job).await?;
    }
    let keys = TelemetryRefusalsKeys::prefixed(&format!("ou-telemetry-test:{}:", Uuid::new_v4()));
    let fleet = Arc::new(
        TelemetryIngestRefusalsFleet::new(Arc::clone(&valkey))
            .with_keys(keys.clone())
            .with_process_name("app-0:1"),
    );
    let shedder = ValkeyQueueShedder::new(
        Some(pool.clone()),
        Some(valkey.client().clone()),
        QueueShedderSettings {
            project_queue_limit: 3,
            // No memory line: only the backlog refuses here.
            valkey_memory_limit_percent: 0,
            ..QueueShedderSettings::default()
        },
    )
    .with_refusals_fleet(Arc::clone(&fleet));

    shedder.refresh().await;
    assert!(shedder.check_shed(&project, BudgetSignal::Logs).is_some());
    let key = format!("{}app-0:1", keys.process_prefix);
    let raw: Option<String> = valkey.client().get(&key).await?;
    let written: serde_json::Value = serde_json::from_str(&raw.ok_or("the snapshot is written")?)?;
    assert_eq!(written["process"], "app-0:1");
    assert_eq!(written["projectQueueLimit"], 3);
    assert_eq!(written["valkeyMemoryLimitPercent"], 0);
    assert_eq!(written["isRefusingAll"], false);
    assert_eq!(written["isQueueValkeySeparate"], false);
    assert!(written["readAt"].as_i64().is_some_and(|at| at > 0));
    assert_eq!(
        written["projects"],
        json!([{ "projectId": project, "signal": "logs", "estimatedQueuedBatches": 3 }])
    );
    let ttl: i64 = valkey.client().pttl(&key).await?;
    assert!(ttl > 0 && ttl <= 60_000, "{ttl}");
    let read = fleet.read_snapshots().await?;
    assert_eq!(read.len(), 1);
    assert_eq!(read[0].write.projects[0].project_id, project);

    // The backlog stored: the next refresh refuses nothing, and takes it back.
    sqlx::query(r#"DELETE FROM "ou_jobs" WHERE "queue" = 'Telemetry'"#)
        .execute(&pool)
        .await?;
    shedder.refresh().await;
    assert!(shedder.check_shed(&project, BudgetSignal::Logs).is_none());
    let raw: Option<String> = valkey.client().get(&key).await?;
    assert_eq!(raw, None);
    assert!(valkey.set_members(&keys.index).await?.is_empty());
    assert!(fleet.read_snapshots().await?.is_empty());
    let _: i64 = valkey.client().del(&keys.index).await?;
    Ok(())
}

/// Regression for #15815: when the `ou_jobs` backlog query fails while Valkey
/// still answers (`INFO memory` or a connected Valkey with no memory line),
/// previously refused projects stay refused until `stale_after` elapses.
#[tokio::test]
async fn failed_ou_jobs_read_keeps_refused_project_until_snapshot_is_stale() -> TestResult {
    use ou_admin::telemetry_refusals::{TelemetryIngestRefusalsFleet, TelemetryRefusalsKeys};

    for memory_limit in [85_u64, 0_u64] {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let valkey = ou_testkit::or_skip!(valkey_backend().await?);
        let pg_jobs = PgJobQueue::new(pool.clone());
        pg_jobs.ensure_schema().await?;
        let project = Uuid::new_v4().to_string();
        for i in 0..3 {
            let mut job = EnqueueJob::new(
                "Telemetry",
                json!({ "projectId": project, "signal": "logs" }),
            );
            job.idempotency_key = Some(format!("logs-{project}-batch-{i}"));
            pg_jobs.enqueue(&job).await?;
        }
        let keys =
            TelemetryRefusalsKeys::prefixed(&format!("ou-telemetry-test:{}:", Uuid::new_v4()));
        let fleet = Arc::new(
            TelemetryIngestRefusalsFleet::new(Arc::clone(&valkey))
                .with_keys(keys.clone())
                .with_process_name("app-0:1"),
        );
        let shedder = ValkeyQueueShedder::new(
            Some(pool.clone()),
            Some(valkey.client().clone()),
            QueueShedderSettings {
                project_queue_limit: 3,
                valkey_memory_limit_percent: memory_limit,
                stale_after: Duration::from_millis(250),
                ..QueueShedderSettings::default()
            },
        )
        .with_refusals_fleet(Arc::clone(&fleet));

        // 1. Initial refresh succeeds and refuses the flooding project.
        shedder.refresh().await;
        let refusal = shedder
            .check_shed(&project, BudgetSignal::Logs)
            .ok_or("expected project to be refused after initial backlog read")?;
        assert_eq!(refusal.scope, BudgetScope::QueueBacklogged);

        // 2. Make the `ou_jobs` query fail while Valkey still answers.
        sqlx::query(r#"DROP TABLE "ou_jobs""#)
            .execute(&pool)
            .await?;
        shedder.refresh().await;

        // While the backlog snapshot is still within `stale_after`, the project stays refused
        // and OneUptime Health still sees the refusal.
        let kept = shedder
            .check_shed(&project, BudgetSignal::Logs)
            .ok_or("project must stay refused while backlog read is failing and not yet stale")?;
        assert_eq!(kept.scope, BudgetScope::QueueBacklogged);
        let written = fleet.read_snapshots().await?;
        assert_eq!(written.len(), 1);
        assert_eq!(written[0].write.projects.len(), 1);
        assert_eq!(written[0].write.projects[0].project_id, project);

        // 3. Once `stale_after` elapses with `ou_jobs` still failing, shedding fails open
        // and a subsequent refresh withdraws the stale refusal from OneUptime Health.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            shedder.check_shed(&project, BudgetSignal::Logs).is_none(),
            "stale backlog snapshot must fail open"
        );
        shedder.refresh().await;
        assert!(fleet.read_snapshots().await?.is_empty());

        let _: i64 = valkey.client().del(&keys.index).await?;
    }
    Ok(())
}

#[tokio::test]
async fn pg_billing_project_admission_enforces_payg_rules() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let valkey = ou_testkit::or_skip!(valkey_backend().await?);
    let cache: Arc<dyn CacheBackend> = Arc::clone(&valkey) as Arc<dyn CacheBackend>;
    let clock = ManualClock::new();
    let plans = sample_plans();

    // 1. BILLING_ENABLED=false admits everything.
    let off = PgBillingProjectAdmission::new(
        pool.clone(),
        false,
        plans.clone(),
        None,
        Some(Arc::clone(&cache)),
        clock.clone(),
    );
    let free_no_card = insert_project(&pool).await?;
    off.require(&free_no_card.to_string()).await?;

    // 2. BILLING_ENABLED=true: Free plan without card -> 402 PaymentRequired.
    let provider = Arc::new(MockBillingProvider::new(false));
    let billing_svc = Arc::new(BillingService::new(
        BillingSettings::new(true, "sk_test_mock", ""),
        Some(provider.clone()),
    ));
    let on = PgBillingProjectAdmission::new(
        pool.clone(),
        true,
        plans,
        Some(billing_svc),
        Some(Arc::clone(&cache)),
        clock.clone(),
    );

    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderPlanId" = 'price_free_m', "paymentProviderCustomerId" = 'cus_1' WHERE "_id" = $1"#,
    )
    .bind(free_no_card)
    .execute(&pool)
    .await?;

    let err = on
        .require(&free_no_card.to_string())
        .await
        .err()
        .ok_or("expected PaymentRequired for free project without card")?;
    assert_eq!(
        err,
        IngestionKeyError::PaymentRequired(PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.to_string())
    );
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1);

    // Adding a card and invalidating makes the provider check succeed and cache true in PG + Valkey.
    provider.has_methods.store(true, Ordering::SeqCst);
    forget_billing_answer(Some(cache.as_ref()), &free_no_card.to_string()).await;
    // Also clear kept payment method readAt so live check runs.
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderPaymentMethodReadAt" = NULL WHERE "_id" = $1"#,
    )
    .bind(free_no_card)
    .execute(&pool)
    .await?;
    on.require(&free_no_card.to_string()).await?;
    assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
    let kept: Option<bool> = sqlx::query_scalar(
        r#"SELECT "paymentProviderHasPaymentMethod" FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(free_no_card)
    .fetch_one(&pool)
    .await?;
    assert_eq!(kept, Some(true));

    // 3. Paid plan (Growth) -> admitted without touching provider.
    let paid = insert_project(&pool).await?;
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderPlanId" = 'price_growth_m' WHERE "_id" = $1"#,
    )
    .bind(paid)
    .execute(&pool)
    .await?;
    on.require(&paid.to_string()).await?;
    assert_eq!(provider.calls.load(Ordering::SeqCst), 2);

    // 4. Marketplace project -> active admitted, canceled refused.
    let mkt = insert_project(&pool).await?;
    sqlx::query(
        r#"UPDATE "Project" SET "billingMarketplace" = 'aws', "paymentProviderSubscriptionStatus" = 'active' WHERE "_id" = $1"#,
    )
    .bind(mkt)
    .execute(&pool)
    .await?;
    on.require(&mkt.to_string()).await?;

    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderSubscriptionStatus" = 'canceled' WHERE "_id" = $1"#,
    )
    .bind(mkt)
    .execute(&pool)
    .await?;
    forget_billing_answer(Some(cache.as_ref()), &mkt.to_string()).await;
    assert!(matches!(
        on.require(&mkt.to_string()).await,
        Err(IngestionKeyError::PaymentRequired(_))
    ));

    // 5. Reseller agreement with redeemed PromoCode -> admitted!
    let reseller_proj = insert_project(&pool).await?;
    let reseller_id = Uuid::new_v4();
    let reseller_plan_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Reseller" ("_id", "version", "name", "description", "username", "password", "resellerId", "changePlanLink", "enableTelemetryFeatures")
           VALUES ($1, 1, 'R', 'Reseller desc', 'r-user', 'r-pass', 'r-1', 'https://example.com', true)"#,
    )
    .bind(reseller_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ResellerPlan" ("_id", "version", "resellerId", "name", "description", "planId", "planType")
           VALUES ($1, 1, $2, 'RP', 'Reseller plan desc', 'rp-1', 'Scale')"#,
    )
    .bind(reseller_plan_id)
    .bind(reseller_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "Project" SET "resellerId" = $2, "resellerPlanId" = $3 WHERE "_id" = $1"#,
    )
    .bind(reseller_proj)
    .bind(reseller_id)
    .bind(reseller_plan_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "PromoCode" ("_id", "version", "promoCodeId", "resellerId", "projectId", "isPromoCodeUsed")
           VALUES ($1, 1, 'PROMO-1', $2, $3, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(reseller_id)
    .bind(reseller_proj)
    .execute(&pool)
    .await?;
    on.require(&reseller_proj.to_string()).await?;

    // 6. Fresh kept payment method within 24h on Free plan -> admitted without provider call.
    let fresh_card = insert_project(&pool).await?;
    sqlx::query(
        r#"UPDATE "Project"
           SET "paymentProviderPlanId" = 'price_free_m',
               "paymentProviderCustomerId" = 'cus_fresh',
               "paymentProviderHasPaymentMethod" = true,
               "paymentProviderPaymentMethodReadAt" = $2
           WHERE "_id" = $1"#,
    )
    .bind(fresh_card)
    .bind(Utc::now() - ChronoDuration::hours(2))
    .execute(&pool)
    .await?;
    on.require(&fresh_card.to_string()).await?;
    assert_eq!(provider.calls.load(Ordering::SeqCst), 2);

    // Cleanup Valkey keys.
    for pid in [free_no_card, paid, mkt, reseller_proj, fresh_card] {
        let s = pid.to_string();
        let _ = cache.delete(&shared_verdict_key(&s)).await;
        let _ = cache.delete(&shared_generation_key(&s)).await;
    }
    Ok(())
}

/// A cache nothing reaches.
struct OutOfReach;

#[async_trait]
impl CacheBackend for OutOfReach {
    async fn get(&self, _: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("out of reach".to_string()))
    }
    async fn set(&self, _: &str, _: String, _: Duration) -> Result<(), CacheError> {
        Err(CacheError::Backend("out of reach".to_string()))
    }
    async fn delete(&self, _: &str) -> Result<(), CacheError> {
        Err(CacheError::Backend("out of reach".to_string()))
    }
}

/// A marketplace suspends a purchase. Every surface of a server has a gate of its own for the
/// telemetry it takes in: none of them believes from then on what it answered a moment ago, with
/// Valkey, without it, and while it is out of reach.
#[tokio::test]
async fn every_gate_of_a_server_forgets_a_project_at_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let valkey = ou_testkit::or_skip!(valkey_backend().await?);
    let local: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
    let caches = [
        Some(valkey as Arc<dyn CacheBackend>),
        Some(local),
        Some(Arc::new(OutOfReach) as Arc<dyn CacheBackend>),
        None,
    ];
    for cache in caches {
        let project = insert_project(&pool).await?;
        let status = |status: &'static str| {
            sqlx::query(
                r#"UPDATE "Project" SET "billingMarketplace" = 'AWS',
                       "paymentProviderSubscriptionStatus" = $2 WHERE "_id" = $1"#,
            )
            .bind(project)
            .bind(status)
            .execute(&pool)
        };
        status("active").await?;
        // None of them asks again on its own: their clock stands still.
        let clock = ManualClock::new();
        let gate = || {
            let (plans, cache) = (sample_plans(), cache.clone());
            PgBillingProjectAdmission::new(pool.clone(), true, plans, None, cache, clock.clone())
        };
        let gates = [gate(), gate()];
        let project = project.to_string();
        for gate in &gates {
            assert!(gate.can_use_pay_as_you_go(&project).await?);
        }
        status("unpaid").await?;
        for gate in &gates {
            assert!(gate.can_use_pay_as_you_go(&project).await?);
        }
        forget_billing_answer(cache.as_deref(), &project.to_uppercase()).await;
        for gate in &gates {
            assert!(!gate.can_use_pay_as_you_go(&project).await?);
        }
    }
    Ok(())
}

/// The card is removed while the payment provider is still being asked for it: the answer from
/// before is given to who asked, and to nobody after.
#[tokio::test]
async fn an_answer_that_changed_while_it_was_worked_out_is_not_remembered() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
    let project = insert_project(&pool).await?;
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderPlanId" = 'price_free_m',
               "paymentProviderCustomerId" = 'cus_1' WHERE "_id" = $1"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    let provider = Arc::new(MockBillingProvider::new(true));
    let (webhook_pool, webhook_cache) = (pool.clone(), Arc::clone(&cache));
    *provider.meanwhile.lock() = Some(Box::pin(async move {
        // Its webhook keeps what a later read said, and tells every server.
        let kept = sqlx::query(
            r#"UPDATE "Project" SET "paymentProviderHasPaymentMethod" = false,
                   "paymentProviderPaymentMethodReadAt" = NOW() + INTERVAL '1 minute'
               WHERE "_id" = $1"#,
        )
        .bind(project)
        .execute(&webhook_pool)
        .await;
        assert!(kept.is_ok(), "{kept:?}");
        forget_billing_answer(Some(webhook_cache.as_ref()), &project.to_string()).await;
    }));
    let settings = BillingSettings::new(true, "sk_test_mock", "");
    let gate = PgBillingProjectAdmission::new(
        pool,
        true,
        sample_plans(),
        Some(Arc::new(BillingService::new(settings, Some(provider)))),
        Some(cache),
        ManualClock::new(),
    );
    let project = project.to_string();
    assert!(gate.can_use_pay_as_you_go(&project).await?);
    assert!(!gate.can_use_pay_as_you_go(&project).await?);
    Ok(())
}

/// The features a trial without a card is held back from open for a project
/// that pays: an active paid plan, a reseller agreement, a marketplace
/// purchase in force, or a card on file, on any plan. A trial of a paid plan
/// does not pay.
#[tokio::test]
async fn pg_billing_project_admission_pays_for_held_back_features() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let clock = ManualClock::new();
    let provider = Arc::new(MockBillingProvider::new(false));
    let billing_svc = Arc::new(BillingService::new(
        BillingSettings::new(true, "sk_test_mock", ""),
        Some(provider.clone()),
    ));
    let on = PgBillingProjectAdmission::new(
        pool.clone(),
        true,
        sample_plans(),
        Some(billing_svc),
        None,
        clock.clone(),
    );
    let set = |project: Uuid, sql: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query(sql).bind(project).execute(&pool).await?;
            Ok::<(), sqlx::Error>(())
        }
    };

    // No project, and a project with no plan or card: nothing paid.
    assert!(
        !on.pays_for_held_back_features(&Uuid::new_v4().to_string())
            .await?
    );
    let bare = insert_project(&pool).await?;
    assert!(!on.pays_for_held_back_features(&bare.to_string()).await?);

    // A trial of a paid plan without a card does not pay; the plan in force does.
    let trial = insert_project(&pool).await?;
    set(
        trial,
        r#"UPDATE "Project" SET "paymentProviderPlanId" = 'price_growth_m', "paymentProviderSubscriptionStatus" = 'trialing' WHERE "_id" = $1"#,
    )
    .await?;
    assert!(!on.pays_for_held_back_features(&trial.to_string()).await?);
    set(
        trial,
        r#"UPDATE "Project" SET "paymentProviderSubscriptionStatus" = 'active' WHERE "_id" = $1"#,
    )
    .await?;
    assert!(on.pays_for_held_back_features(&trial.to_string()).await?);
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);

    // An active Free plan pays nothing until the provider has a card, which is kept.
    let free = insert_project(&pool).await?;
    set(
        free,
        r#"UPDATE "Project" SET "paymentProviderPlanId" = 'price_free_m', "paymentProviderSubscriptionStatus" = 'active', "paymentProviderCustomerId" = 'cus_free' WHERE "_id" = $1"#,
    )
    .await?;
    assert!(!on.pays_for_held_back_features(&free.to_string()).await?);
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
    // The refusal is kept for the hour: the provider is not asked again.
    assert!(!on.pays_for_held_back_features(&free.to_string()).await?);
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
    // A card added on the billing page is kept at once.
    set(
        free,
        r#"UPDATE "Project" SET "paymentProviderHasPaymentMethod" = true, "paymentProviderPaymentMethodReadAt" = now() WHERE "_id" = $1"#,
    )
    .await?;
    assert!(on.pays_for_held_back_features(&free.to_string()).await?);
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1);

    // A trial with a card on file pays.
    provider.has_methods.store(true, Ordering::SeqCst);
    let carded_trial = insert_project(&pool).await?;
    set(
        carded_trial,
        r#"UPDATE "Project" SET "paymentProviderPlanId" = 'price_scale_m', "paymentProviderSubscriptionStatus" = 'trialing', "paymentProviderCustomerId" = 'cus_trial' WHERE "_id" = $1"#,
    )
    .await?;
    assert!(
        on.pays_for_held_back_features(&carded_trial.to_string())
            .await?
    );
    assert_eq!(provider.calls.load(Ordering::SeqCst), 2);

    // A marketplace purchase pays while it is in force.
    let marketplace = insert_project(&pool).await?;
    set(
        marketplace,
        r#"UPDATE "Project" SET "billingMarketplace" = 'aws', "paymentProviderSubscriptionStatus" = 'past_due' WHERE "_id" = $1"#,
    )
    .await?;
    assert!(
        on.pays_for_held_back_features(&marketplace.to_string())
            .await?
    );
    set(
        marketplace,
        r#"UPDATE "Project" SET "paymentProviderSubscriptionStatus" = 'canceled' WHERE "_id" = $1"#,
    )
    .await?;
    assert!(
        !on.pays_for_held_back_features(&marketplace.to_string())
            .await?
    );

    // A provider that cannot answer is no answer either way.
    provider.fail_unavailable.store(true, Ordering::SeqCst);
    let unknown = insert_project(&pool).await?;
    set(
        unknown,
        r#"UPDATE "Project" SET "paymentProviderCustomerId" = 'cus_unknown' WHERE "_id" = $1"#,
    )
    .await?;
    assert!(matches!(
        on.pays_for_held_back_features(&unknown.to_string()).await,
        Err(IngestionKeyError::Unavailable(_))
    ));

    // With billing off, every project pays.
    let off =
        PgBillingProjectAdmission::new(pool.clone(), false, sample_plans(), None, None, clock);
    assert!(off.pays_for_held_back_features(&bare.to_string()).await?);
    Ok(())
}

#[tokio::test]
async fn pg_billing_project_admission_require_live_skips_stale_denial_caches() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let valkey = ou_testkit::or_skip!(valkey_backend().await?);
    let cache: Arc<dyn CacheBackend> = Arc::clone(&valkey) as Arc<dyn CacheBackend>;
    let clock = ManualClock::new();
    let plans = sample_plans();

    let provider = Arc::new(MockBillingProvider::new(false));
    let billing_svc = Arc::new(BillingService::new(
        BillingSettings::new(true, "sk_test_live", ""),
        Some(provider.clone()),
    ));
    let admission = PgBillingProjectAdmission::new(
        pool.clone(),
        true,
        plans,
        Some(billing_svc),
        Some(Arc::clone(&cache)),
        clock,
    );

    // 1. Free project without card -> require_live returns 402 PaymentRequired and populates caches.
    let free_proj = insert_project(&pool).await?;
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderPlanId" = 'price_free_m', "paymentProviderCustomerId" = 'cus_live_1' WHERE "_id" = $1"#,
    )
    .bind(free_proj)
    .execute(&pool)
    .await?;

    let t0 = Utc::now();
    let err = admission
        .require_live_at(&free_proj.to_string(), t0)
        .await
        .err()
        .ok_or("expected PaymentRequired for free project without card")?;
    assert_eq!(
        err,
        IngestionKeyError::PaymentRequired(PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.to_string())
    );
    assert!(err.to_string().contains("Add a payment method"));
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1);

    // 2. User adds a card in Stripe WITHOUT invalidating local/Valkey/PG caches:
    //    - cached ingest admission (`require`) still serves the short stale denial without hitting Stripe;
    //    - `require_live` bypasses local denial cache, Valkey denial cache, AND PG kept `false`,
    //      calls Stripe live, unblocks immediately, and persists `hasPaymentMethod = true`!
    provider.has_methods.store(true, Ordering::SeqCst);
    assert!(matches!(
        admission.require(&free_proj.to_string()).await,
        Err(IngestionKeyError::PaymentRequired(_))
    ));
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1);

    admission
        .require_live_at(&free_proj.to_string(), t0 + ChronoDuration::seconds(1))
        .await?;
    assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
    let kept: Option<bool> = sqlx::query_scalar(
        r#"SELECT "paymentProviderHasPaymentMethod" FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(free_proj)
    .fetch_one(&pool)
    .await?;
    assert_eq!(kept, Some(true));

    // 3. Growth plan without card -> require_live admits without touching provider.
    let growth_proj = insert_project(&pool).await?;
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderPlanId" = 'price_growth_m' WHERE "_id" = $1"#,
    )
    .bind(growth_proj)
    .execute(&pool)
    .await?;
    admission.require_live(&growth_proj.to_string()).await?;
    assert_eq!(provider.calls.load(Ordering::SeqCst), 2);

    // 4. Provider ServiceUnavailable maps to IngestionKeyError::Unavailable.
    let unavail_proj = insert_project(&pool).await?;
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderPlanId" = 'price_free_m', "paymentProviderCustomerId" = 'cus_unavail' WHERE "_id" = $1"#,
    )
    .bind(unavail_proj)
    .execute(&pool)
    .await?;
    provider.fail_unavailable.store(true, Ordering::SeqCst);
    let unavail_err = admission
        .require_live(&unavail_proj.to_string())
        .await
        .err()
        .ok_or("expected Unavailable when provider returns ServiceUnavailable")?;
    assert_eq!(
        unavail_err,
        IngestionKeyError::Unavailable("Stripe API temporarily unavailable".to_string())
    );

    for pid in [free_proj, growth_proj, unavail_proj] {
        let s = pid.to_string();
        let _ = cache.delete(&shared_verdict_key(&s)).await;
        let _ = cache.delete(&shared_generation_key(&s)).await;
    }
    Ok(())
}

#[tokio::test]
async fn build_production_otlp_router_and_grpc_server_end_to_end() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let valkey = ou_testkit::or_skip!(valkey_backend().await?);
    let wal_dir = tempfile::tempdir()?;
    let enc = "prod-otlp-test-secret";

    let mut config = ProductionOtlpConfig::new(
        pool.clone(),
        Some(Arc::clone(&valkey)),
        WalBatcherConfig::new(WalConfig::new(wal_dir.path())),
        enc,
        None,
    );
    config.billing_enabled = true;
    config.subscription_plans = sample_plans();

    let runtime = build_production_otlp_router(config)?;

    // Unpaid project -> HTTP 402 Payment Required.
    let unpaid_proj = insert_project(&pool).await?;
    let unpaid_token = Uuid::new_v4().to_string();
    insert_ingestion_key(&pool, unpaid_proj, &unpaid_token, enc).await?;

    let req = Request::builder()
        .method(Method::POST)
        .uri("/otlp/v1/logs")
        .header("content-type", "application/json")
        .header(HEADER_ONEUPTIME_TOKEN, &unpaid_token)
        .body(Body::from(r#"{"resourceLogs":[]}"#))?;
    let resp = runtime.router.clone().oneshot(req).await?;
    assert_eq!(resp.status(), StatusCode::PAYMENT_REQUIRED);

    // Paid project -> HTTP 200 OK under /telemetry/otlp/v1/logs.
    let paid_proj = insert_project(&pool).await?;
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderPlanId" = 'price_growth_m' WHERE "_id" = $1"#,
    )
    .bind(paid_proj)
    .execute(&pool)
    .await?;
    let paid_token = Uuid::new_v4().to_string();
    insert_ingestion_key(&pool, paid_proj, &paid_token, enc).await?;

    let req = Request::builder()
        .method(Method::POST)
        .uri("/telemetry/otlp/v1/logs")
        .header("content-type", "application/json")
        .header(HEADER_ONEUPTIME_TOKEN, &paid_token)
        .body(Body::from(r#"{"resourceLogs":[]}"#))?;
    let resp = runtime.router.clone().oneshot(req).await?;
    assert_eq!(resp.status(), StatusCode::OK);

    // Spawn OTLP gRPC server on ephemeral port and shut down cleanly.
    let handle = runtime
        .spawn_grpc_server(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
        .await?;
    assert_ne!(handle.local_addr.port(), 0);
    handle.shutdown().await;

    // Cleanup Valkey keys.
    for pid in [unpaid_proj, paid_proj] {
        let s = pid.to_string();
        let _ = valkey.delete(&shared_verdict_key(&s)).await;
        let _ = valkey.delete(&shared_generation_key(&s)).await;
    }
    Ok(())
}

/// A job's key may hold a name of any letters after its project.
#[test]
fn a_queued_jobs_key_is_read_whatever_letters_it_holds() {
    let project = "5c5a3a2e-5d1c-4e0f-9b1a-2f0f5a1c9d3e";
    for key in [
        "traces-€€€€€€€€€€€€€",
        "logs-é-ééééééééééééééééééééééééééééé",
        "-привет, это не ключ задания-",
    ] {
        assert_eq!(parse_queued_telemetry_job_key(key), None, "{key}");
    }
    assert_eq!(
        parse_queued_telemetry_job_key(&format!("traces-{project}-привет")),
        Some((project.to_string(), BudgetSignal::Traces))
    );
}
