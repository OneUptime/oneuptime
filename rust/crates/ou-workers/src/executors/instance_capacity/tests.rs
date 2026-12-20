use super::readers::*;
use super::*;
use crate::execution::JobDeadline;
use crate::executors::support::ExecutorDeps;
use chrono::{Duration as ChronoDuration, Utc};
use std::time::Duration;
use uuid::Uuid;

use chrono::TimeZone;
use ou_config::EnvSource;
use std::sync::Arc;
use tokio::sync::Mutex as TokioMutex;

#[test]
fn byte_quantity_and_valkey_info_and_forecast_parsers_work() {
    assert_eq!(parse_byte_quantity("1024"), Some(1024));
    assert_eq!(parse_byte_quantity("25Gi"), Some(25 * 1024 * 1024 * 1024));
    assert_eq!(parse_byte_quantity("500Mi"), Some(500 * 1024 * 1024));
    assert_eq!(parse_byte_quantity("10G"), Some(10_000_000_000));
    assert_eq!(parse_byte_quantity("0"), None);
    assert_eq!(parse_byte_quantity(""), None);

    let info = "# Memory\r\nused_memory:1048576\r\nmaxmemory:2097152\r\n";
    assert_eq!(parse_valkey_info_memory(info), Some((1_048_576, 2_097_152)));

    // Valkey hysteresis & critical thresholds
    let unlimited = evaluate_valkey_memory_reading("Valkey", 100, 0, 85.0, false);
    assert_eq!(unlimited.state, CapacityState::NearLimit);
    assert!(!unlimited.is_critical);

    let hyst_keep = evaluate_valkey_memory_reading("Valkey", 65, 100, 85.0, true);
    assert_eq!(hyst_keep.state, CapacityState::NearLimit);
    let hyst_clear = evaluate_valkey_memory_reading("Valkey", 59, 100, 85.0, true);
    assert_eq!(hyst_clear.state, CapacityState::Healthy);
    let crit = evaluate_valkey_memory_reading("Valkey", 86, 100, 85.0, false);
    assert_eq!(crit.state, CapacityState::NearLimit);
    assert!(crit.is_critical);

    // Forecast median daily growth: +10/day with 50 remaining -> 5 days
    let base = Utc
        .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
        .single()
        .unwrap_or_else(Utc::now);
    let pts = vec![
        (base, 10.0),
        (base + ChronoDuration::days(1), 20.0),
        (base + ChronoDuration::days(2), 30.0),
        (base + ChronoDuration::days(3), 40.0),
        (base + ChronoDuration::days(4), 50.0),
    ];
    let days = forecast_days_until_full(&pts, 50.0, 100.0);
    assert_eq!(days, Some(5.0));
}

#[derive(Debug, Default)]
struct CapTestMailTransport {
    sent: Arc<TokioMutex<Vec<(String, String)>>>,
}

#[async_trait::async_trait]
impl ou_notifications::email::MailTransport for CapTestMailTransport {
    fn provider_name(&self) -> &'static str {
        "cap-test"
    }

    async fn send_mail(
        &self,
        msg: &ou_notifications::email::EmailMessage,
    ) -> Result<Option<String>, ou_notifications::email::EmailError> {
        self.sent
            .lock()
            .await
            .push((msg.to.clone(), msg.subject.clone()));
        Ok(Some("cap-msg-id".to_string()))
    }
}

#[derive(Debug)]
struct CapTestMailTransports {
    sent: Arc<TokioMutex<Vec<(String, String)>>>,
}

#[async_trait::async_trait]
impl ou_notifications::email_service::MailTransports for CapTestMailTransports {
    async fn transport(
        &self,
        _server: &ou_notifications::email_settings::EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<
        Box<dyn ou_notifications::email::MailTransport>,
        ou_notifications::email_service::EmailSendError,
    > {
        Ok(Box::new(CapTestMailTransport {
            sent: Arc::clone(&self.sent),
        }))
    }

    fn server_sendgrid(
        &self,
        _config: &ou_notifications::email_settings::SendGridConfig,
    ) -> Box<dyn ou_notifications::email::MailTransport> {
        Box::new(CapTestMailTransport {
            sent: Arc::clone(&self.sent),
        })
    }
}

#[tokio::test]
async fn live_pg_instance_capacity_warns_escalates_resolves_records_and_prunes(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let sent = Arc::new(TokioMutex::new(Vec::new()));
    let pg_service = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig::default(),
    ));
    let mail_service = Arc::new(ou_notifications::email_service::MailService::new(
        Arc::new(ou_notifications::email_store::PgEmailStore::new(
            Arc::clone(&pg_service),
        )),
        Arc::new(CapTestMailTransports {
            sent: Arc::clone(&sent),
        }),
        ou_notifications::email_settings::ServerEmailEnvironmentReading {
            is_set: true,
            server_type: Some(ou_notifications::email_settings::EmailServerType::Sendgrid),
            settings: Some(ou_notifications::email_settings::ServerEmailSettings {
                email_server_type: Some("Sendgrid".to_string()),
                sendgrid_api_key: Some("SG.cap-test".to_string()),
                sendgrid_from_email: Some("alerts@oneuptime.test".to_string()),
                sendgrid_from_name: Some("OneUptime".to_string()),
                ..ou_notifications::email_settings::ServerEmailSettings::default()
            }),
            problems: Vec::new(),
            ignored: Vec::new(),
        },
        ou_notifications::email_templates::EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    ));

    // Seed an active master admin
    let admin_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isMasterAdmin")
           VALUES ($1, 1, 'admin@oneuptime.test', 'Master Admin', $2, TRUE)"#,
    )
    .bind(admin_id)
    .bind(format!("admin-{}", admin_id.simple()))
    .execute(&pool)
    .await?;

    // Seed an old InstanceCapacitySample (>400 days) to prove pruning works
    let old_sample_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "InstanceCapacitySample"
           ("_id", "version", "check", "scope", "value", "limit", "sampledAt")
           VALUES ($1, 1, 'postgres-connections', 'postgres', 1, 100, $2)"#,
    )
    .bind(old_sample_id)
    .bind(Utc::now() - ChronoDuration::days(410))
    .execute(&pool)
    .await?;

    // Ensure ou_jobs exists and insert a stale WorkerCritical job waiting 10 minutes (warning, not critical!)
    let queue = ou_jobs::PgJobQueue::new(pool.clone());
    queue.ensure_schema().await?;
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "available_at")
           VALUES ('WorkerCritical', '{"jobName":"Test:Backlog"}'::jsonb, 'queued', NOW() - interval '10 minutes')"#,
    )
    .execute(&pool)
    .await?;

    let cache: Arc<dyn ou_cache::CacheBackend> = Arc::new(ou_cache::LocalCacheBackend::new(128));
    let env = EnvSource::from_pairs([("HOST", "status.acme.test")]);
    let deps = ExecutorDeps::new(pool.clone(), pg_service, Arc::clone(&cache))
        .with_env(Arc::new(env))
        .with_mail_service(mail_service);

    // Pass 1: Warning -> NotificationActive, warning email sent, samples written, old sample pruned, dead-man switch stamped!
    let run1 = evaluate_instance_capacity(&deps, &JobDeadline::none()).await?;
    assert_eq!(run1.checks_evaluated, 6);
    assert!(run1.notifications_written >= 1);
    assert!(run1.samples_written >= 1);
    assert_eq!(run1.samples_pruned, 1);

    let stamp = cache.get(OWN_CHECK_INSTANCE_CAPACITY_KEY).await?;
    assert!(stamp.is_some());

    let old_exists: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(SELECT 1 FROM "InstanceCapacitySample" WHERE "_id" = $1)"#,
    )
    .bind(old_sample_id)
    .fetch_one(&pool)
    .await?;
    assert!(!old_exists);

    {
        let emails = sent.lock().await;
        assert_eq!(emails.len(), 1);
        assert_eq!(emails[0].0, "admin@oneuptime.test");
        assert!(
            emails[0]
                .1
                .contains("ACTION REQUIRED: Background jobs are falling behind"),
            "{}",
            emails[0].1
        );
        assert!(
            emails[0].1.contains("on status.acme.test"),
            "{}",
            emails[0].1
        );
    }

    // Pass 2: Escalate job wait to 70 minutes (>60m critical line) -> critical escalation email!
    sqlx::query(
        r#"UPDATE "ou_jobs" SET "available_at" = NOW() - interval '70 minutes' WHERE "queue" = 'WorkerCritical'"#,
    )
    .execute(&pool)
    .await?;
    let _ = evaluate_instance_capacity(&deps, &JobDeadline::none()).await?;
    assert_eq!(
        sent.lock().await.len(),
        2,
        "critical escalation should send second email"
    );

    // Pass 3: Drain queue -> Resolved row + Healthy again email!
    sqlx::query(r#"DELETE FROM "ou_jobs" WHERE "queue" = 'WorkerCritical'"#)
        .execute(&pool)
        .await?;
    let _ = evaluate_instance_capacity(&deps, &JobDeadline::none()).await?;
    {
        let emails = sent.lock().await;
        assert_eq!(emails.len(), 3, "recovery should send Healthy again email");
        assert!(
            emails[2].1.contains("Healthy again: Background jobs"),
            "{}",
            emails[2].1
        );
    }

    let latest_st: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "InstanceHealthLog"
           WHERE "eventType" = 'QueueBacklogNotification'
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(latest_st, "Resolved");

    Ok(())
}

/// Regression test for `#14407` Finding 3: `read_probe_backlog_capacity`
/// matches lowercase `Probe.connectionStatus = 'connected'`.
#[tokio::test]
async fn probe_backlog_recognizes_lowercase_connected_status(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let pg_service = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig::default(),
    ));
    let cache: Arc<dyn ou_cache::CacheBackend> = Arc::new(ou_cache::LocalCacheBackend::new(64));
    let deps = ExecutorDeps::new(pool.clone(), pg_service, cache);

    let probe_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe"
           ("_id", "version", "key", "name", "slug", "probeVersion",
            "isGlobalProbe", "shouldAutoEnableProbeOnNewMonitors", "connectionStatus")
           VALUES ($1, 1, 'probe-key-1', 'Global US', $2, '18.7.0',
                   TRUE, TRUE, 'Connected')"#,
    )
    .bind(probe_id)
    .bind(format!("global-us-{}", probe_id.simple()))
    .execute(&pool)
    .await?;

    // Wrong-cased `'Connected'` does NOT match the canonical `'connected'` status,
    // so `connected_ids` is empty and the check holds `CapacityState::Unknown`.
    let (wrong_case_eval, _) = read_probe_backlog_capacity(&deps, Utc::now(), false).await;
    assert_eq!(
        wrong_case_eval.state,
        CapacityState::Unknown,
        "non-canonical 'Connected' should not match connected global probes"
    );

    sqlx::query(r#"UPDATE "Probe" SET "connectionStatus" = 'connected' WHERE "_id" = $1"#)
        .bind(probe_id)
        .execute(&pool)
        .await?;

    let (eval, samples) = read_probe_backlog_capacity(&deps, Utc::now(), false).await;
    assert!(
        !eval.is_not_applicable,
        "connected global probe with lowercase 'connected' must be recognized"
    );
    assert_eq!(eval.state, CapacityState::Healthy);
    assert_eq!(eval.metadata["connectedProbes"], 1);
    assert!(
        eval.measure
            .contains("No global probe has a monitor to check yet."),
        "unexpected measure: {}",
        eval.measure
    );
    assert!(samples.is_empty());
    Ok(())
}
