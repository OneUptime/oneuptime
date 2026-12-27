use super::readers::*;
use super::*;
use crate::execution::JobDeadline;
use crate::executors::support::ExecutorDeps;
use chrono::{Duration as ChronoDuration, Utc};
use std::time::Duration;
use uuid::Uuid;

use chrono::TimeZone;
use ou_admin::health_catalogue::{catalogue, QueueJobsSetting};
use ou_admin::instance_capacity::{
    evaluate_clickhouse_disk, evaluate_pgbouncer, evaluate_postgres, evaluate_postgres_disk,
    evaluate_probes, evaluate_queues, evaluate_valkey, CapacityForecast, CapacityResult,
    CapacityValkey, ClickhouseDiskReading, ClickhouseDiskSettings, ForecastBasis, Growth,
    PgBouncerReading, PostgresDiskReading, PostgresReading, PostgresVolumeSource, ProbeReading,
    QueueJobsRunBy, QueueReading, ValkeyReading,
};
use ou_cache::CacheBackend;
use ou_config::setup::InstallKind;
use ou_config::EnvSource;
use ou_jobs::lock::SharedLock;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Mutex as TokioMutex;

#[test]
fn byte_quantities_and_forecasts_are_read() {
    assert_eq!(parse_byte_quantity("1024"), Some(1024));
    assert_eq!(parse_byte_quantity("25Gi"), Some(25 * 1024 * 1024 * 1024));
    assert_eq!(parse_byte_quantity("500Mi"), Some(500 * 1024 * 1024));
    assert_eq!(parse_byte_quantity("10G"), Some(10_000_000_000));
    assert_eq!(parse_byte_quantity("0"), None);
    assert_eq!(parse_byte_quantity(""), None);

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
    // What is there now was measured by this run.
    let made_by: Vec<Option<String>> =
        sqlx::query_scalar(r#"SELECT DISTINCT "createdByActorType" FROM "InstanceCapacitySample""#)
            .fetch_all(&pool)
            .await?;
    assert_eq!(made_by, [Some("System".to_string())]);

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

    let settings = ou_admin::HealthSettings::from_env(&deps.env, false);

    // Wrong-cased `'Connected'` does NOT match the canonical `'connected'` status,
    // so `connected_ids` is empty and the check holds `CapacityState::Unknown`.
    let (wrong_case_eval, _) =
        read_probe_backlog_capacity(&deps, &settings, Utc::now(), false).await;
    assert_eq!(
        wrong_case_eval.state,
        CapacityState::Unknown,
        "non-canonical 'Connected' should not match connected global probes"
    );

    sqlx::query(r#"UPDATE "Probe" SET "connectionStatus" = 'connected' WHERE "_id" = $1"#)
        .bind(probe_id)
        .execute(&pool)
        .await?;

    let (eval, samples) = read_probe_backlog_capacity(&deps, &settings, Utc::now(), false).await;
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

#[tokio::test]
async fn live_pg_instance_capacity_localizes_emails_and_persists_log_templates(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let sent: Arc<TokioMutex<Vec<(String, String, String)>>> =
        Arc::new(TokioMutex::new(Vec::new()));

    #[derive(Debug)]
    struct CaptureBodyTransport {
        sent: Arc<TokioMutex<Vec<(String, String, String)>>>,
    }
    #[async_trait::async_trait]
    impl ou_notifications::email::MailTransport for CaptureBodyTransport {
        fn provider_name(&self) -> &'static str {
            "cap-i18n-test"
        }
        async fn send_mail(
            &self,
            msg: &ou_notifications::email::EmailMessage,
        ) -> Result<Option<String>, ou_notifications::email::EmailError> {
            self.sent
                .lock()
                .await
                .push((msg.to.clone(), msg.subject.clone(), msg.html.clone()));
            Ok(Some("cap-i18n-id".to_string()))
        }
    }
    #[derive(Debug)]
    struct CaptureBodyTransports {
        sent: Arc<TokioMutex<Vec<(String, String, String)>>>,
    }
    #[async_trait::async_trait]
    impl ou_notifications::email_service::MailTransports for CaptureBodyTransports {
        async fn transport(
            &self,
            _server: &ou_notifications::email_settings::EmailServer,
            _timeout: Option<Duration>,
        ) -> Result<
            Box<dyn ou_notifications::email::MailTransport>,
            ou_notifications::email_service::EmailSendError,
        > {
            Ok(Box::new(CaptureBodyTransport {
                sent: Arc::clone(&self.sent),
            }))
        }
        fn server_sendgrid(
            &self,
            _config: &ou_notifications::email_settings::SendGridConfig,
        ) -> Box<dyn ou_notifications::email::MailTransport> {
            Box::new(CaptureBodyTransport {
                sent: Arc::clone(&self.sent),
            })
        }
    }

    let pg_service = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig::default(),
    ));
    let mail_service = Arc::new(ou_notifications::email_service::MailService::new(
        Arc::new(ou_notifications::email_store::PgEmailStore::new(
            Arc::clone(&pg_service),
        )),
        Arc::new(CaptureBodyTransports {
            sent: Arc::clone(&sent),
        }),
        ou_notifications::email_settings::ServerEmailEnvironmentReading {
            is_set: true,
            server_type: Some(ou_notifications::email_settings::EmailServerType::Sendgrid),
            settings: Some(ou_notifications::email_settings::ServerEmailSettings {
                email_server_type: Some("Sendgrid".to_string()),
                sendgrid_api_key: Some("SG.cap-i18n".to_string()),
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

    // Seed three master admins with different account languages: en, de, fr.
    for (email, lang) in [
        ("en-admin@oneuptime.test", "en"),
        ("de-admin@oneuptime.test", "de"),
        ("fr-admin@oneuptime.test", "fr"),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isMasterAdmin", "language")
               VALUES ($1, 1, $2, 'Admin', $3, TRUE, $4)"#,
        )
        .bind(id)
        .bind(email)
        .bind(format!("admin-{}", id.simple()))
        .bind(lang)
        .execute(&pool)
        .await?;
    }

    let queue = ou_jobs::PgJobQueue::new(pool.clone());
    queue.ensure_schema().await?;
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "available_at")
           VALUES ('WorkerCritical', '{"jobName":"Test:I18n"}'::jsonb, 'queued', NOW() - interval '10 minutes')"#,
    )
    .execute(&pool)
    .await?;

    let cache: Arc<dyn ou_cache::CacheBackend> = Arc::new(ou_cache::LocalCacheBackend::new(128));
    let env = EnvSource::from_pairs([("HOST", "status.acme.test")]);
    let deps = ExecutorDeps::new(pool.clone(), pg_service, Arc::clone(&cache))
        .with_env(Arc::new(env))
        .with_mail_service(mail_service);

    // Breach pass: each admin receives warning email in their own language.
    let _ = evaluate_instance_capacity(&deps, &JobDeadline::none()).await?;
    {
        let emails = sent.lock().await;
        assert_eq!(emails.len(), 3);
        let en_mail = emails
            .iter()
            .find(|(to, _, _)| to == "en-admin@oneuptime.test")
            .ok_or("missing en email")?;
        let de_mail = emails
            .iter()
            .find(|(to, _, _)| to == "de-admin@oneuptime.test")
            .ok_or("missing de email")?;
        let fr_mail = emails
            .iter()
            .find(|(to, _, _)| to == "fr-admin@oneuptime.test")
            .ok_or("missing fr email")?;

        assert!(en_mail
            .1
            .contains("ACTION REQUIRED: Background jobs are falling behind"));
        assert!(de_mail
            .1
            .contains("HANDLUNG ERFORDERLICH: Hintergrundaufgaben geraten in Rückstand"));
        assert!(de_mail.1.contains("auf status.acme.test"), "{}", de_mail.1);
        assert!(
            de_mail.2.contains("Kapazitätswarnung"),
            "de body missing badge"
        );
        assert!(fr_mail.1.contains("status.acme.test"));
        assert_ne!(fr_mail.1, en_mail.1, "French subject should be translated");
    }

    // Verify InstanceHealthLog persisted messageTemplate & messageValues.
    let (tpl, vals): (Option<String>, Option<serde_json::Value>) = sqlx::query_as(
        r#"SELECT "messageTemplate", "messageValues"
           FROM "InstanceHealthLog"
           WHERE "eventType" = 'QueueBacklogNotification'
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(tpl.as_deref(), Some(words::log_templates::DELIVERED));
    let vals = vals.ok_or("expected messageValues JSON")?;
    assert_eq!(vals["succeeded"], 3);
    assert_eq!(vals["failed"], 0);
    assert_eq!(vals["breach"]["template"], words::log_templates::NEAR_LIMIT);
    assert_eq!(
        vals["breach"]["values"]["measure"]["capacityCheck"]["queue"]["queue"],
        "WorkerCritical"
    );

    // Recovery pass: each admin receives localized "Healthy again" email.
    sqlx::query(r#"DELETE FROM "ou_jobs" WHERE "queue" = 'WorkerCritical'"#)
        .execute(&pool)
        .await?;
    let _ = evaluate_instance_capacity(&deps, &JobDeadline::none()).await?;
    {
        let emails = sent.lock().await;
        assert_eq!(emails.len(), 6);
        let de_resolved = emails[3..]
            .iter()
            .find(|(to, _, _)| to == "de-admin@oneuptime.test")
            .ok_or("missing de resolved email")?;
        assert!(
            de_resolved.1.contains("Wieder fehlerfrei:"),
            "German recovery subject should be translated: {}",
            de_resolved.1
        );
        assert!(
            !de_resolved.1.contains("Healthy again:"),
            "German recovery subject must not stay English: {}",
            de_resolved.1
        );
    }

    Ok(())
}

#[tokio::test]
async fn live_mock_pgbouncer_evaluates_waiting_clients_and_localizes_warning(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    fn frame(tag: u8, payload: &[u8]) -> Vec<u8> {
        let len = (payload.len() + 4) as i32;
        let mut out = Vec::with_capacity(5 + payload.len());
        out.push(tag);
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(payload);
        out
    }
    fn row_desc(cols: &[&str]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&(cols.len() as i16).to_be_bytes());
        for c in cols {
            body.extend_from_slice(c.as_bytes());
            body.push(0);
            body.extend_from_slice(&0_i32.to_be_bytes());
            body.extend_from_slice(&0_i16.to_be_bytes());
            body.extend_from_slice(&25_i32.to_be_bytes());
            body.extend_from_slice(&(-1_i16).to_be_bytes());
            body.extend_from_slice(&(-1_i32).to_be_bytes());
            body.extend_from_slice(&0_i16.to_be_bytes());
        }
        frame(b'T', &body)
    }
    fn data_row(vals: &[&str]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&(vals.len() as i16).to_be_bytes());
        for v in vals {
            body.extend_from_slice(&(v.len() as i32).to_be_bytes());
            body.extend_from_slice(v.as_bytes());
        }
        frame(b'D', &body)
    }

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let server = tokio::spawn(async move {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        loop {
            let mut len_buf = [0u8; 4];
            if stream.read_exact(&mut len_buf).await.is_err() {
                return;
            }
            let n = u32::from_be_bytes(len_buf) as usize;
            let mut body = vec![0u8; n.saturating_sub(4)];
            if stream.read_exact(&mut body).await.is_err() {
                return;
            }
            // Handle PostgreSQL SSLRequest (len=8, code=80877103) cleanly by declining SSL.
            if n == 8 && body == 80_877_103_u32.to_be_bytes() {
                let _ = stream.write_all(b"N").await;
                let _ = stream.flush().await;
                continue;
            }
            break;
        }
        let _ = stream.write_all(&frame(b'R', &0_i32.to_be_bytes())).await;
        let _ = stream.write_all(&frame(b'Z', b"I")).await;
        let _ = stream.flush().await;

        loop {
            let mut hdr = [0u8; 5];
            if stream.read_exact(&mut hdr).await.is_err() {
                break;
            }
            let tag = hdr[0];
            let mlen = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
            let mut payload = vec![0u8; mlen.saturating_sub(4)];
            if stream.read_exact(&mut payload).await.is_err() {
                break;
            }
            if tag == b'X' {
                break;
            }
            let sql = String::from_utf8_lossy(payload.strip_suffix(&[0]).unwrap_or(&payload));
            if tag == b'Q' && sql == "SHOW POOLS" {
                let _ = stream
                    .write_all(&row_desc(&[
                        "database",
                        "user",
                        "cl_waiting",
                        "sv_active",
                        "sv_idle",
                        "sv_used",
                        "sv_tested",
                        "sv_login",
                        "maxwait",
                        "maxwait_us",
                    ]))
                    .await;
                let _ = stream
                    .write_all(&data_row(&[
                        "oneuptimedb",
                        "oneuptime",
                        "4",
                        "20",
                        "0",
                        "0",
                        "0",
                        "0",
                        "12",
                        "0",
                    ]))
                    .await;
                let _ = stream.write_all(&frame(b'C', b"SHOW\0")).await;
                let _ = stream.write_all(&frame(b'Z', b"I")).await;
                let _ = stream.flush().await;
            } else if tag == b'Q' && sql == "SHOW DATABASES" {
                let _ = stream
                    .write_all(&row_desc(&["name", "pool_size", "max_connections"]))
                    .await;
                let _ = stream
                    .write_all(&data_row(&["oneuptimedb", "20", "20"]))
                    .await;
                let _ = stream.write_all(&frame(b'C', b"SHOW\0")).await;
                let _ = stream.write_all(&frame(b'Z', b"I")).await;
                let _ = stream.flush().await;
            }
        }
    });

    let pg_service = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig::default(),
    ));
    let cache: Arc<dyn ou_cache::CacheBackend> = Arc::new(ou_cache::LocalCacheBackend::new(64));
    let env = EnvSource::from_pairs([
        ("DATABASE_POOLER", "pgbouncer"),
        ("DATABASE_HOST", "127.0.0.1"),
        ("DATABASE_PORT", &port.to_string()),
        ("DATABASE_NAME", "oneuptimedb"),
        ("DATABASE_USERNAME", "oneuptime"),
    ]);
    let deps = ExecutorDeps::new(pool.clone(), pg_service, cache).with_env(Arc::new(env));
    let settings = ou_admin::HealthSettings::from_env(&deps.env, false);
    let now = Utc::now();

    let (eval, samples) = read_postgres_connections_capacity_with_pgbouncer_interval(
        &deps,
        &settings,
        now,
        false,
        Duration::from_millis(5),
    )
    .await;
    server.await?;

    assert_eq!(eval.state, CapacityState::NearLimit);
    assert!(eval.is_critical, "12s PgBouncer wait must be critical");
    assert_eq!(eval.threshold_percent, None);
    assert_eq!(eval.observed_percent, None);
    assert!(
        !samples.is_empty(),
        "direct PG connection sample still recorded"
    );
    assert!(
        eval.subject
            .contains("Statements wait in PgBouncer for a PostgreSQL connection"),
        "{}",
        eval.subject
    );
    assert!(
        eval.measure.contains("20 of the 20 connections"),
        "{}",
        eval.measure
    );

    // Verify German localization for PgBouncer warning email!
    let de_mail = words::render_capacity_warning_email(
        &eval.result,
        "status.acme.test",
        "https://status.acme.test",
        now,
        "de",
    );
    assert!(
        de_mail
            .subject
            .contains("HANDLUNG ERFORDERLICH: Anweisungen warten in PgBouncer"),
        "{}",
        de_mail.subject
    );
    assert_eq!(de_mail.vars["badgeText"], "Kapazität kritisch");
    assert_eq!(de_mail.vars["healthPageButtonText"], "Kapazität ansehen");

    Ok(())
}

#[test]
fn words_render_all_checks_install_kinds_forecasts_settings_and_emails() {
    let now = Utc
        .with_ymd_and_hms(2026, 10, 15, 14, 30, 0)
        .single()
        .unwrap_or_else(Utc::now);

    // 1. All parse_byte_quantity units & error cases + forecast edge cases.
    for (raw, expected) in [
        ("10B", Some(10)),
        ("2Ki", Some(2048)),
        ("2KiB", Some(2048)),
        ("1Ti", Some(1024_u64.pow(4))),
        ("3K", Some(3_000)),
        ("4M", Some(4_000_000)),
        ("5T", Some(5_000_000_000_000)),
        ("10XB", None),
        ("-5Gi", None),
        ("abcGi", None),
    ] {
        assert_eq!(parse_byte_quantity(raw), expected, "raw={raw}");
    }
    assert_eq!(forecast_days_until_full(&[], 10.0, 0.0), None);
    assert_eq!(forecast_days_until_full(&[], 100.0, 100.0), Some(0.0));
    assert_eq!(
        forecast_days_until_full(
            &[(now, 10.0), (now + ChronoDuration::days(1), 20.0)],
            20.0,
            100.0
        ),
        None
    );
    let declining = vec![
        (now, 50.0),
        (now + ChronoDuration::days(1), 40.0),
        (now + ChronoDuration::days(2), 30.0),
        (now + ChronoDuration::days(3), 20.0),
    ];
    assert_eq!(forecast_days_until_full(&declining, 20.0, 100.0), None);
    let slow = vec![
        (now, 10.0),
        (now + ChronoDuration::days(1), 10.01),
        (now + ChronoDuration::days(2), 10.02),
        (now + ChronoDuration::days(3), 10.03),
    ];
    assert_eq!(forecast_days_until_full(&slow, 10.03, 1000.0), None);
    let even_changes = vec![
        (now, 10.0),
        (now + ChronoDuration::hours(2), 12.0),
        (now + ChronoDuration::days(1), 22.0),
        (now + ChronoDuration::days(2), 42.0),
        (now + ChronoDuration::days(3), 52.0),
        (now + ChronoDuration::days(4), 62.0),
    ];
    assert!(forecast_days_until_full(&even_changes, 62.0, 100.0).is_some());

    let qv = evaluate_valkey_memory_reading("Queue Valkey", 80, 100, 85.0, false);
    assert_eq!(qv.kind, CapacityCheckKind::ValkeyMemory);
    for kind in CapacityCheckKind::ALL {
        assert!(!kind.check_slug().is_empty());
        assert!(!kind.event_type().is_empty());
        assert!(!kind.title().is_empty());
        assert!(!kind.default_remediation().is_empty());
    }

    // 2. Build real CapacityResult values across all 6 checks, all Forecast Growth variants,
    // all InstallKinds, and all QueueJobsRunBy variants using ou_admin::instance_capacity::evaluate_*!
    let full_forecast = CapacityForecast {
        growth: Growth::Full,
        per_day: None,
        basis: Some(ForecastBasis::Samples),
        full_at: Some(now.to_rfc3339()),
        settles_at: None,
    };
    let days_forecast_soon = CapacityForecast {
        growth: Growth::Days(0.4),
        per_day: Some(1_000_000_000.0),
        basis: Some(ForecastBasis::Samples),
        full_at: Some((now + ChronoDuration::hours(10)).to_rfc3339()),
        settles_at: None,
    };
    let days_forecast_weeks = CapacityForecast {
        growth: Growth::Days(12.0),
        per_day: Some(500_000_000.0),
        basis: Some(ForecastBasis::Partitions),
        full_at: Some((now + ChronoDuration::days(12)).to_rfc3339()),
        settles_at: None,
    };
    let not_growing_with_settle = CapacityForecast {
        growth: Growth::NotGrowing,
        per_day: None,
        basis: Some(ForecastBasis::Partitions),
        full_at: None,
        settles_at: Some(Some(50_000_000_000.0)),
    };
    let not_growing_plain = CapacityForecast {
        growth: Growth::NotGrowing,
        per_day: None,
        basis: Some(ForecastBasis::Samples),
        full_at: None,
        settles_at: None,
    };
    let not_enough_history = CapacityForecast {
        growth: Growth::NotEnoughHistory,
        per_day: None,
        basis: None,
        full_at: None,
        settles_at: None,
    };

    let ch_cfg = Some(ClickhouseDiskSettings {
        is_notification_on: true,
        near_limit_percent: 80.0,
    });
    let mut q_app = evaluate_queues(
        &[
            QueueReading {
                queue: "Telemetry".to_string(),
                oldest_waiting_ms: Some(900_000.0),
            },
            QueueReading {
                queue: "Worker".to_string(),
                oldest_waiting_ms: Some(700_000.0),
            },
        ],
        false,
        false,
    );
    q_app.queue_jobs_run_by = Some(QueueJobsRunBy::App);
    let mut q_workers = evaluate_queues(
        &[QueueReading {
            queue: "Worker".to_string(),
            oldest_waiting_ms: Some(7_200_000.0),
        }],
        true,
        false,
    );
    q_workers.queue_jobs_run_by = Some(QueueJobsRunBy::Workers);
    let mut q_crit = evaluate_queues(
        &[QueueReading {
            queue: "WorkerCritical".to_string(),
            oldest_waiting_ms: Some(300_000.0),
        }],
        false,
        false,
    );
    q_crit.queue_jobs_run_by = Some(QueueJobsRunBy::CriticalWorkers);

    let cases: Vec<CapacityResult> = vec![
        evaluate_valkey(
            &[
                ValkeyReading {
                    instance: CapacityValkey::Valkey,
                    used_bytes: Some(512.0 * 1024.0 * 1024.0),
                    max_bytes: Some(0.0),
                },
                ValkeyReading {
                    instance: CapacityValkey::QueueValkey,
                    used_bytes: Some(128.0 * 1024.0 * 1024.0),
                    max_bytes: Some(1024.0 * 1024.0 * 1024.0),
                },
            ],
            85.0,
            false,
        ),
        evaluate_valkey(
            &[ValkeyReading {
                instance: CapacityValkey::QueueValkey,
                used_bytes: Some(900.0 * 1024.0 * 1024.0),
                max_bytes: Some(1024.0 * 1024.0 * 1024.0),
            }],
            85.0,
            false,
        ),
        evaluate_valkey(&[], 85.0, false),
        q_app,
        q_workers,
        q_crit,
        evaluate_queues(
            &[QueueReading {
                queue: "Worker".to_string(),
                oldest_waiting_ms: Some(0.0),
            }],
            false,
            false,
        ),
        evaluate_postgres(
            Some(PostgresReading {
                in_use: 82.0,
                max: 100.0,
            }),
            false,
        ),
        evaluate_postgres(
            Some(PostgresReading {
                in_use: 20.0,
                max: 100.0,
            }),
            false,
        ),
        evaluate_postgres(None, false),
        evaluate_pgbouncer(
            Some(&PgBouncerReading {
                clients_waiting: vec![0.0, 0.0],
                max_wait_ms: 0.0,
                server_connections: Some(8.0),
                pool_size: Some(20.0),
            }),
            false,
        ),
        evaluate_pgbouncer(
            Some(&PgBouncerReading {
                clients_waiting: vec![4.0, 5.0],
                max_wait_ms: 12_000.0,
                server_connections: Some(20.0),
                pool_size: None,
            }),
            false,
        ),
        evaluate_pgbouncer(None, false),
        evaluate_postgres_disk(
            Some(PostgresDiskReading {
                total_bytes: Some(100.0 * 1024.0_f64.powi(3)),
                used_bytes: Some(85.0 * 1024.0_f64.powi(3)),
                source: Some(PostgresVolumeSource::Chart),
            }),
            false,
        ),
        evaluate_postgres_disk(
            Some(PostgresDiskReading {
                total_bytes: Some(100.0 * 1024.0_f64.powi(3)),
                used_bytes: Some(85.0 * 1024.0_f64.powi(3)),
                source: Some(PostgresVolumeSource::Cnpg),
            }),
            false,
        ),
        evaluate_postgres_disk(
            Some(PostgresDiskReading {
                total_bytes: Some(100.0 * 1024.0_f64.powi(3)),
                used_bytes: Some(85.0 * 1024.0_f64.powi(3)),
                source: Some(PostgresVolumeSource::External),
            }),
            false,
        ),
        evaluate_postgres_disk(
            Some(PostgresDiskReading {
                total_bytes: None,
                used_bytes: None,
                source: None,
            }),
            false,
        ),
        evaluate_postgres_disk(None, false),
        evaluate_clickhouse_disk(
            Some(&[
                ClickhouseDiskReading {
                    host: "ch-1".to_string(),
                    disk_name: "default".to_string(),
                    used_bytes: 90.0 * 1024.0_f64.powi(3),
                    total_bytes: 100.0 * 1024.0_f64.powi(3),
                    forecast: Some(full_forecast),
                },
                ClickhouseDiskReading {
                    host: "ch-2".to_string(),
                    disk_name: "default".to_string(),
                    used_bytes: 40.0 * 1024.0_f64.powi(3),
                    total_bytes: 100.0 * 1024.0_f64.powi(3),
                    forecast: None,
                },
            ]),
            ch_cfg,
            Some(InstallKind::Kubernetes),
            false,
        ),
        evaluate_clickhouse_disk(
            Some(&[ClickhouseDiskReading {
                host: "ch-1".to_string(),
                disk_name: "default".to_string(),
                used_bytes: 85.0 * 1024.0_f64.powi(3),
                total_bytes: 100.0 * 1024.0_f64.powi(3),
                forecast: Some(days_forecast_soon),
            }]),
            ch_cfg,
            Some(InstallKind::DockerCompose),
            false,
        ),
        evaluate_clickhouse_disk(
            Some(&[ClickhouseDiskReading {
                host: "ch-1".to_string(),
                disk_name: "default".to_string(),
                used_bytes: 82.0 * 1024.0_f64.powi(3),
                total_bytes: 100.0 * 1024.0_f64.powi(3),
                forecast: Some(days_forecast_weeks),
            }]),
            ch_cfg,
            None,
            false,
        ),
        evaluate_clickhouse_disk(
            Some(&[ClickhouseDiskReading {
                host: "ch-1".to_string(),
                disk_name: "default".to_string(),
                used_bytes: 81.0 * 1024.0_f64.powi(3),
                total_bytes: 100.0 * 1024.0_f64.powi(3),
                forecast: Some(not_growing_with_settle),
            }]),
            ch_cfg,
            Some(InstallKind::DockerCompose),
            false,
        ),
        evaluate_clickhouse_disk(
            Some(&[ClickhouseDiskReading {
                host: "ch-1".to_string(),
                disk_name: "default".to_string(),
                used_bytes: 81.0 * 1024.0_f64.powi(3),
                total_bytes: 100.0 * 1024.0_f64.powi(3),
                forecast: Some(not_growing_plain),
            }]),
            ch_cfg,
            Some(InstallKind::DockerCompose),
            false,
        ),
        evaluate_clickhouse_disk(
            Some(&[ClickhouseDiskReading {
                host: "ch-1".to_string(),
                disk_name: "default".to_string(),
                used_bytes: 81.0 * 1024.0_f64.powi(3),
                total_bytes: 100.0 * 1024.0_f64.powi(3),
                forecast: Some(not_enough_history),
            }]),
            ch_cfg,
            Some(InstallKind::DockerCompose),
            false,
        ),
        evaluate_clickhouse_disk(None, ch_cfg, None, false),
        evaluate_probes(
            Some(&[
                ProbeReading {
                    probe_id: "p-1".to_string(),
                    probe_name: "US-East".to_string(),
                    monitors: 40.0,
                    late: 12.0,
                },
                ProbeReading {
                    probe_id: "p-2".to_string(),
                    probe_name: "EU-West".to_string(),
                    monitors: 20.0,
                    late: 0.0,
                },
            ]),
            Some(true),
            false,
        ),
        evaluate_probes(Some(&[]), Some(true), false),
        evaluate_probes(Some(&[]), Some(false), false),
        evaluate_probes(None, None, false),
    ];

    for mut case in cases {
        for install in [
            Some(InstallKind::DockerCompose),
            Some(InstallKind::Kubernetes),
            Some(InstallKind::DockerComposeQuickstart),
            None,
        ] {
            case.install_kind = install;
            let w_plain = words::render_capacity_words(&case, now, "en", false);
            assert!(!w_plain.measure.is_empty());
            let w_html = words::render_capacity_words(&case, now, "en", true);
            assert!(!w_html.setting.is_empty());
            let _ = words::render_capacity_warning_email(
                &case,
                "status.example.com",
                "https://status.example.com",
                now,
                "en",
            );
            let _ = words::render_capacity_warning_email(&case, "", "", now, "de");
            let _ = words::render_capacity_resolved_email(
                &case,
                "status.example.com",
                "https://status.example.com",
                Some(3_700_000.0),
                now,
                "en",
            );
            let _ = words::render_capacity_resolved_email(&case, "", "", None, now, "fr");
            let _ = words::breach_log_words(&case, words::log_templates::PENDING, None);
            let _ = words::resolved_log_words(&case);
            let _ = evaluation_from_result(case.clone(), true, now);
        }
    }

    // Critical-limit lines for Valkey memory, PostgreSQL connections, and ClickHouse disk
    // must not promise push and SMS unconditionally; they refer to channels set up under
    // Outage Notifications instead.
    for (case, expected_en, expected_de) in [
        (
            evaluate_valkey(
                &[ValkeyReading {
                    instance: CapacityValkey::Valkey,
                    used_bytes: Some(90.0 * 1024.0 * 1024.0),
                    max_bytes: Some(100.0 * 1024.0 * 1024.0),
                }],
                85.0,
                false,
            ),
            "Critical from 85%: master admins are emailed again, and an outage notification goes out through any other channel set up under Outage Notifications.",
            "Kritisch ab 85 %: Master-Administratoren erhalten erneut eine E-Mail, und eine Ausfallbenachrichtigung wird über jeden anderen unter Ausfallbenachrichtigungen eingerichteten Kanal gesendet.",
        ),
        (
            evaluate_postgres(
                Some(PostgresReading {
                    in_use: 90.0,
                    max: 100.0,
                }),
                false,
            ),
            "Critical from 90%: master admins are emailed again, and an outage notification goes out through any other channel set up under Outage Notifications.",
            "Kritisch ab 90 %: Master-Administratoren erhalten erneut eine E-Mail, und eine Ausfallbenachrichtigung wird über jeden anderen unter Ausfallbenachrichtigungen eingerichteten Kanal gesendet.",
        ),
        (
            evaluate_clickhouse_disk(
                Some(&[ClickhouseDiskReading {
                    host: "ch-1".to_string(),
                    disk_name: "default".to_string(),
                    used_bytes: 90.0 * 1024.0_f64.powi(3),
                    total_bytes: 100.0 * 1024.0_f64.powi(3),
                    forecast: None,
                }]),
                ch_cfg,
                Some(InstallKind::DockerCompose),
                false,
            ),
            "Critical from 90%: master admins are emailed again, and an outage notification goes out through any other channel set up under Outage Notifications.",
            "Kritisch ab 90 %: Master-Administratoren erhalten erneut eine E-Mail, und eine Ausfallbenachrichtigung wird über jeden anderen unter Ausfallbenachrichtigungen eingerichteten Kanal gesendet.",
        ),
    ] {
        let en = words::render_capacity_words(&case, now, "en", false);
        assert!(
            en.limits.iter().any(|line| line == expected_en),
            "{:?}",
            en.limits
        );
        assert!(en.limits.iter().all(|line| !line.contains("push and SMS")));
        let de = words::render_capacity_words(&case, now, "de", false);
        assert!(
            de.limits.iter().any(|line| line == expected_de),
            "{:?}",
            de.limits
        );
    }
}

#[tokio::test]
async fn live_pg_ch_valkey_capacity_readers_lease_told_elsewhere_cooldown_and_disabled(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some(valkey_url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let Some(ch_url) = ou_testkit::service_url(ou_testkit::CLICKHOUSE_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ou_cache::ValkeyCacheBackend::connect(&valkey_url).await?);
    // The one database every ClickHouse has: the disks are the server's.
    let mut ch_config = ou_db_ch::ClickHouseConfig::new(&ch_url);
    ch_config.database = "default".to_string();
    let ch = ou_db_ch::ClickHouseClient::new(ch_config)?;
    let pg_service = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig::default(),
    ));
    let queue = ou_jobs::PgJobQueue::new(pool.clone());
    queue.ensure_schema().await?;

    let env = EnvSource::from_pairs([
        ("POSTGRES_VOLUME_SIZE_BYTES", "100Gi"),
        ("HOST", "cap.example.com"),
    ]);
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&pg_service),
        Arc::clone(&valkey) as Arc<dyn CacheBackend>,
    )
    .with_valkey(Arc::clone(&valkey))
    .with_clickhouse(ch)
    .with_env(Arc::new(env));
    let settings = ou_admin::HealthSettings::from_env(&deps.env, false);
    let now = Utc::now();

    // A server without a Valkey has none to measure: a notification from before resolves.
    let mut without = deps.clone();
    without.valkey = None;
    let (no_valkey, samples) = read_valkey_memory_capacity(&without, &settings, now, true).await;
    assert!(no_valkey.is_not_applicable);
    assert_eq!(no_valkey.measure, "This OneUptime runs without Valkey.");
    assert!(samples.is_empty());

    // 1. Live Valkey memory reader + Postgres disk reader + ClickHouse disk reader (with sample history!).
    let (vk_eval, vk_samples) = read_valkey_memory_capacity(&deps, &settings, now, false).await;
    assert_eq!(vk_eval.kind, CapacityCheckKind::ValkeyMemory);
    let page = ou_admin::instance_capacity_read::read_valkey_memory(&valkey).await;
    let page_limits: Vec<_> = page.iter().map(|reading| reading.max_bytes).collect();
    let limits: Vec<_> = vk_samples
        .iter()
        .map(|sample| Some(sample.limit.unwrap_or(0.0)))
        .collect();
    assert_eq!(limits, page_limits);
    assert!(vk_samples.iter().all(|sample| sample.value > 0.0));

    let (pgd_eval, pgd_samples) = read_postgres_disk_capacity(&deps, &settings, now, false).await;
    assert_eq!(pgd_eval.kind, CapacityCheckKind::PostgresDisk);
    let [disk] = pgd_samples.as_slice() else {
        return Err(format!("one reading of PostgreSQL's disk: {pgd_samples:?}").into());
    };
    assert!(disk.value > 0.0);
    assert_eq!(disk.limit, Some(100.0 * 1024.0_f64.powi(3)));

    let (ch_eval, ch_samples) = read_clickhouse_disk_capacity(&deps, &settings, now, false).await;
    assert_eq!(ch_eval.kind, CapacityCheckKind::ClickHouseDisk);
    assert!(!ch_samples.is_empty());
    let scope = ch_samples[0].scope.clone();
    for day in 1..=4_i64 {
        sqlx::query(
            r#"INSERT INTO "InstanceCapacitySample"
               ("_id", "version", "check", "scope", "value", "limit", "sampledAt")
               VALUES ($1, 1, 'clickhouse-disk', $2, $3::float8::numeric, $4::float8::numeric, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(&scope)
        .bind((day as f64) * 1_000_000_000.0)
        .bind(100_000_000_000.0_f64)
        .bind(now - ChronoDuration::days(5 - day))
        .execute(&pool)
        .await?;
    }
    let (ch_eval2, _) = read_clickhouse_disk_capacity(&deps, &settings, now, false).await;
    assert_eq!(ch_eval2.kind, CapacityCheckKind::ClickHouseDisk);

    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version", "clickhouseCapacityNotificationEnabled", "createdAt", "updatedAt")
           VALUES ($1, 1, FALSE, NOW(), NOW())
           ON CONFLICT ("_id") DO UPDATE SET "clickhouseCapacityNotificationEnabled" = FALSE"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .execute(&pool)
    .await?;
    let (ch_disabled, _) = read_clickhouse_disk_capacity(&deps, &settings, now, false).await;
    assert!(!ch_disabled.is_enabled);

    // 2. Notification state machine: disabled-while-open, unknown hold, cooldown hold, told_elsewhere, failed delivery (0 admins), not-applicable resolution!
    let dispatcher = ChannelDispatcher::from_executor_deps(&deps);
    let active_log = LatestHealthLog {
        status: "NotificationActive".to_string(),
        created_at: now - ChronoDuration::minutes(30),
        next_check_at: None,
        metadata: json!({ "notifiedAsCritical": false }),
    };
    assert!(
        apply_health_notification_state_machine(
            &deps,
            &dispatcher,
            &ch_disabled,
            Some(&active_log),
            false,
            now
        )
        .await?
    );
    assert!(
        !apply_health_notification_state_machine(
            &deps,
            &dispatcher,
            &ch_disabled,
            None,
            false,
            now
        )
        .await?
    );

    let unknown_eval = evaluation_from_result(evaluate_valkey(&[], 85.0, false), true, now);
    assert!(
        !apply_health_notification_state_machine(
            &deps,
            &dispatcher,
            &unknown_eval,
            None,
            false,
            now
        )
        .await?
    );

    let near_eval = evaluate_valkey_memory_reading("Valkey", 90, 100, 85.0, false);
    let cooldown_log = LatestHealthLog {
        status: "Failed".to_string(),
        created_at: now - ChronoDuration::minutes(5),
        next_check_at: Some(now + ChronoDuration::minutes(30)),
        metadata: json!({}),
    };
    assert!(
        !apply_health_notification_state_machine(
            &deps,
            &dispatcher,
            &near_eval,
            Some(&cooldown_log),
            false,
            now
        )
        .await?
    );
    assert!(
        apply_health_notification_state_machine(&deps, &dispatcher, &near_eval, None, true, now)
            .await?
    );
    assert!(
        apply_health_notification_state_machine(&deps, &dispatcher, &near_eval, None, false, now)
            .await?
    );
    let na_eval = evaluation_from_result(
        evaluate_postgres_disk(
            Some(PostgresDiskReading {
                total_bytes: None,
                used_bytes: None,
                source: None,
            }),
            false,
        ),
        true,
        now,
    );
    assert!(
        apply_health_notification_state_machine(
            &deps,
            &dispatcher,
            &na_eval,
            Some(&active_log),
            false,
            now
        )
        .await?
    );

    // 3. Lease held elsewhere + passed deadline early return.
    let expired = JobDeadline::none();
    expired.end(crate::execution::DeadlineReason::Shutdown("test".into()));
    assert_eq!(
        evaluate_instance_capacity(&deps, &expired)
            .await?
            .checks_evaluated,
        0
    );

    let elsewhere = SharedLock::try_hold(&pool, INSTANCE_CAPACITY_LEASE)
        .await?
        .ok_or("free")?;
    let local_cache: Arc<dyn CacheBackend> = Arc::new(ou_cache::LocalCacheBackend::new(64));
    let local_deps = ExecutorDeps::new(pool.clone(), Arc::clone(&pg_service), local_cache);
    for deps in [&deps, &local_deps] {
        let skipped = evaluate_instance_capacity(deps, &JobDeadline::none()).await?;
        assert!(skipped.skipped_lease);
        assert_eq!(skipped.checks_evaluated, 0);
    }
    elsewhere.release().await;

    let run_ok = evaluate_instance_capacity(&deps, &JobDeadline::none()).await?;
    assert_eq!(run_ok.checks_evaluated, 6);

    // 4. ClickHouse disk capacity reader branches: disabled, missing CH, history samples -> forecast!
    let hs = ou_admin::HealthSettings::default();
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "clickhouseCapacityNotificationEnabled" = FALSE
           WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
    )
    .execute(&pool)
    .await?;
    let (dis_eval, dis_samples) = read_clickhouse_disk_capacity(&deps, &hs, now, false).await;
    assert!(!dis_eval.is_enabled);
    assert!(dis_samples.is_empty());

    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "clickhouseCapacityNotificationEnabled" = TRUE
           WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
    )
    .execute(&pool)
    .await?;
    let no_ch_deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&pg_service),
        Arc::clone(&deps.cache),
    );
    let (_noch_eval, noch_samples) =
        read_clickhouse_disk_capacity(&no_ch_deps, &hs, now, false).await;
    assert!(noch_samples.is_empty());

    // Read live CH once to discover exact host:disk scope, then seed InstanceCapacitySample history points for it!
    let (_live_ch_eval, live_ch_samples) =
        read_clickhouse_disk_capacity(&deps, &hs, now, false).await;
    assert!(!live_ch_samples.is_empty());
    let real_scope = live_ch_samples[0].scope.clone();
    let real_limit = live_ch_samples[0].limit.unwrap_or(100_000_000_000.0);
    for day in 1..=5_i64 {
        crate::test_helpers::seed_row(
            &pool,
            "",
            "InstanceCapacitySample",
            json!({
                "check": "clickhouse-disk",
                "scope": real_scope,
                "value": real_limit * (0.2 + 0.1 * (day as f64)),
                "limit": real_limit,
                "sampledAt": (now - ChronoDuration::days(6 - day)).to_rfc3339()
            }),
        )
        .await?;
    }
    let (_forecast_eval, forecast_samples) =
        read_clickhouse_disk_capacity(&deps, &hs, now, false).await;
    assert!(!forecast_samples.is_empty());

    // Unreachable ClickHouse + empty mock ClickHouse server + unreachable PG history reader!
    let bad_ch_deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&pg_service),
        Arc::clone(&deps.cache),
    )
    .with_clickhouse(crate::test_helpers::unreachable_ch_client()?);
    let (_err_eval, err_samples) =
        read_clickhouse_disk_capacity(&bad_ch_deps, &hs, now, true).await;
    assert!(err_samples.is_empty());

    let empty_ch_app =
        axum::Router::new().fallback(|| async { (axum::http::StatusCode::OK, "{\"data\":[]}") });
    let empty_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let empty_addr = empty_listener.local_addr()?;
    let empty_srv = tokio::spawn(async move {
        let _ = axum::serve(empty_listener, empty_ch_app).await;
    });
    let empty_ch = ou_db_ch::ClickHouseClient::new(ou_db_ch::ClickHouseConfig::new(format!(
        "http://{empty_addr}"
    )))?;
    let empty_ch_deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&pg_service),
        Arc::clone(&deps.cache),
    )
    .with_clickhouse(empty_ch);
    let (_empty_eval, empty_samples) =
        read_clickhouse_disk_capacity(&empty_ch_deps, &hs, now, false).await;
    assert!(empty_samples.is_empty());
    empty_srv.abort();

    let _ = valkey.delete(OWN_CHECK_INSTANCE_CAPACITY_KEY).await;

    // Expired deadline skips all 6 readers & state machine cleanly; read_latest_health_log returns None for unknown type.
    let expired_dl = JobDeadline::none();
    expired_dl.end(crate::execution::DeadlineReason::Timeout("expired".into()));
    let exp_sum = evaluate_instance_capacity(&deps, &expired_dl).await?;
    assert_eq!(exp_sum.checks_evaluated, 0);
    assert!(read_latest_health_log(&pool, "NoSuchCapacityEventType")
        .await?
        .is_none());
    Ok(())
}

/// A forecast from what ClickHouse's partitions take speaks of telemetry alone, as PostgreSQL,
/// images and backups on the same disk are not in it (#13066); one from the disk's own samples
/// speaks of the disk.
#[test]
fn a_clickhouse_disk_s_forecast_says_what_it_covers() {
    const GB: f64 = 1_000_000_000.0;
    let now = Utc::now();
    let words_in = |language: &str, forecast: Option<CapacityForecast>| {
        let disk = ClickhouseDiskReading {
            host: "ch-1".into(),
            disk_name: "default".into(),
            used_bytes: 40.0 * GB,
            total_bytes: 100.0 * GB,
            forecast,
        };
        let settings = ClickhouseDiskSettings {
            is_notification_on: true,
            near_limit_percent: 80.0,
        };
        let result = evaluate_clickhouse_disk(
            Some(&[disk]),
            Some(settings),
            Some(InstallKind::DockerCompose),
            false,
        );
        words::render_capacity_words(&result, now, language, false)
            .forecast
            .map(|sentence| sentence.replace('\u{a0}', " "))
    };
    let of = |growth: Growth, basis: Option<ForecastBasis>, settles_at: Option<Option<f64>>| {
        Some(CapacityForecast {
            growth,
            per_day: None,
            basis,
            full_at: None,
            settles_at,
        })
    };
    let telemetry = Some(ForecastBasis::Partitions);
    let samples = Some(ForecastBasis::Samples);
    let not_growing = "Telemetry on this disk is not growing.";
    for (forecast, words) in [
        (
            of(Growth::NotGrowing, telemetry, Some(Some(60.0 * GB))),
            "Telemetry stops growing at its retention. The disk then holds about 60 GB of 100 GB, if nothing else on it grows.",
        ),
        (
            of(Growth::NotGrowing, telemetry, Some(Some(99.0 * GB))),
            "Telemetry stops growing at its retention. The disk then holds about 99 GB of 100 GB, if nothing else on it grows.",
        ),
        // Where it stands then is not known, or is no figure to name.
        (of(Growth::NotGrowing, telemetry, Some(Some(100.0 * GB))), not_growing),
        (of(Growth::NotGrowing, telemetry, Some(Some(0.0))), not_growing),
        (of(Growth::NotGrowing, telemetry, Some(None)), not_growing),
        (of(Growth::NotGrowing, telemetry, None), not_growing),
        (of(Growth::Full, telemetry, Some(None)), "It is full."),
        // The disk's own samples see all that is on it.
        (of(Growth::NotGrowing, samples, None), "It is not growing."),
        (of(Growth::NotGrowing, None, None), "It is not growing."),
        (
            of(Growth::NotEnoughHistory, None, None),
            "There is not enough history yet to say when it reaches its limit.",
        ),
    ] {
        assert_eq!(
            words_in("en", forecast.clone()).as_deref(),
            Some(words),
            "{forecast:?}"
        );
        // A German master admin reads none of it in English.
        assert!(
            words_in("de", forecast.clone()).is_some_and(|german| german != words),
            "{forecast:?}"
        );
    }
    assert_eq!(words_in("en", None), None);
}

#[test]
fn capacity_words_cover_all_forecast_growths_subjects_durations_and_telemetry_writer_install_kinds()
{
    let tr = ou_i18n::ServerTranslator::plain(Some("en"));
    let now = Utc::now();

    // format_capacity_duration (>= 48h days branch) & format_forecast_days (<1 day & NaN)
    assert!(words::format_capacity_duration(3.0 * 86_400_000.0, &tr, true).contains("3"));
    assert_eq!(
        words::format_forecast_days(0.4, &tr, false),
        "less than a day"
    );
    assert_eq!(
        words::format_forecast_days(f64::NAN, &tr, false),
        "less than a day"
    );

    // PgBouncer waiting < 1s -> "none of them yet for a second"
    let pgb_short = evaluate_pgbouncer(
        Some(&PgBouncerReading {
            clients_waiting: vec![2.0],
            max_wait_ms: 200.0,
            server_connections: Some(10.0),
            pool_size: Some(20.0),
        }),
        false,
    );
    assert!(words::capacity_subject(&pgb_short, "", &tr, false).contains("PgBouncer"));
    assert!(words::render_capacity_words(&pgb_short, now, "en", false)
        .measure
        .contains("none of them yet for a second"));

    // Critical postgres_disk & clickhouse_disk subjects
    let pg_disk_crit = evaluate_postgres_disk(
        Some(PostgresDiskReading {
            used_bytes: Some(96.0 * 1024.0_f64.powi(3)),
            total_bytes: Some(100.0 * 1024.0_f64.powi(3)),
            source: Some(PostgresVolumeSource::Chart),
        }),
        false,
    );
    assert!(words::capacity_subject(&pg_disk_crit, "srv", &tr, false).contains("almost full"));

    let ch_disk_crit = evaluate_clickhouse_disk(
        Some(&[ClickhouseDiskReading {
            host: "ch-1".into(),
            disk_name: "default".into(),
            used_bytes: 96.0 * 1024.0_f64.powi(3),
            total_bytes: 100.0 * 1024.0_f64.powi(3),
            forecast: Some(CapacityForecast {
                basis: Some(ForecastBasis::Samples),
                growth: Growth::Full,
                per_day: None,
                full_at: None,
                settles_at: None,
            }),
        }]),
        Some(ClickhouseDiskSettings {
            is_notification_on: true,
            near_limit_percent: 80.0,
        }),
        Some(InstallKind::DockerCompose),
        false,
    );
    assert!(words::capacity_subject(&ch_disk_crit, "srv", &tr, false).contains("almost full"));

    // Non-disk forecasts (Full, NotGrowing, NotEnoughHistory, Days without full_at)
    for (growth, expected) in [
        (Growth::Full, "It is at its limit."),
        (Growth::NotGrowing, "It is not growing."),
        (Growth::NotEnoughHistory, "not enough history"),
        (Growth::Days(5.0), "reaches its limit in about"),
    ] {
        let mut r = evaluate_postgres(
            Some(PostgresReading {
                in_use: 85.0,
                max: 100.0,
            }),
            false,
        );
        r.forecast = Some(CapacityForecast {
            basis: Some(ForecastBasis::Samples),
            growth,
            per_day: Some(10.0),
            full_at: None,
            settles_at: None,
        });
        let w = words::render_capacity_words(&r, now, "en", false);
        assert!(
            w.forecast.as_deref().is_some_and(|s| s.contains(expected)),
            "expected {expected}, got {:?}",
            w.forecast
        );
    }

    // Probe with empty name falls back to probe_id; generic fallback when all detail options are None
    let probe_empty = evaluate_probes(
        Some(&[ProbeReading {
            probe_id: "probe-uuid-1".into(),
            probe_name: String::new(),
            monitors: 20.0,
            late: 11.0,
        }]),
        Some(true),
        false,
    );
    assert!(words::capacity_subject(&probe_empty, "", &tr, false).contains("probe-uuid-1"));
    let generic = evaluate_postgres(None, false);
    assert!(words::capacity_subject(&generic, "", &tr, false).contains("near one of its limits"));

    // CapacitySetting::TelemetryWriters across all 4 install kinds
    for kind in [
        Some(InstallKind::DockerCompose),
        Some(InstallKind::Kubernetes),
        Some(InstallKind::DockerComposeQuickstart),
        None,
    ] {
        let mut r = evaluate_queues(
            &[QueueReading {
                queue: "Telemetry".into(),
                oldest_waiting_ms: Some(120_000.0),
            }],
            false,
            false,
        );
        r.install_kind = kind;
        r.setting = ou_admin::instance_capacity::CapacitySetting::TelemetryWriters;
        let w = words::render_capacity_words(&r, now, "en", false);
        assert!(w.setting.contains("telemetry writers"));
    }
}

/// OneUptime Health names the setting that gives a queue's workers more room
/// in the words of its catalogue: they are this check's.
#[test]
fn health_names_the_settings_this_check_names() {
    for install_kind in [
        InstallKind::DockerCompose,
        InstallKind::DockerComposeQuickstart,
        InstallKind::Kubernetes,
    ] {
        for run_by in [
            QueueJobsRunBy::App,
            QueueJobsRunBy::Workers,
            QueueJobsRunBy::CriticalWorkers,
        ] {
            let (template, slots) =
                words::workers_setting_template(Some(install_kind), Some(run_by));
            let setting = QueueJobsSetting {
                template: template.to_string(),
                slots: slots
                    .iter()
                    .map(|(slot, name)| ((*slot).to_string(), (*name).to_string()))
                    .collect(),
            };
            assert_eq!(
                catalogue().queue_jobs_setting(install_kind, run_by),
                Some(&setting),
                "{install_kind:?} {run_by:?}"
            );
        }
    }
}

/// The disks of every ClickHouse replica are judged and sampled, not those of the one asked. One
/// near its limit is told while another replica is away, but that none is only once each answered.
#[tokio::test]
async fn the_disks_of_every_clickhouse_replica_are_judged() -> Result<(), Box<dyn std::error::Error>>
{
    let deps = crate::test_helpers::test_deps(crate::test_helpers::unreachable_pg_pool()?);
    let settings = ou_admin::HealthSettings::default();
    for (free, was_near_limit, state, sampled) in [
        (
            [Some(60), Some(50), Some(10)],
            false,
            CapacityState::NearLimit,
            3,
        ),
        (
            [Some(60), None, Some(10)],
            false,
            CapacityState::NearLimit,
            2,
        ),
        ([Some(60), None, Some(50)], true, CapacityState::Unknown, 2),
        (
            [Some(60), Some(50), Some(50)],
            true,
            CapacityState::Healthy,
            3,
        ),
    ] {
        let clickhouse = crate::test_helpers::clickhouse_cluster(free).await?;
        let deps = deps.clone().with_clickhouse(clickhouse);
        let (judged, samples) =
            read_clickhouse_disk_capacity(&deps, &settings, Utc::now(), was_near_limit).await;
        assert_eq!(judged.state, state, "{free:?}");
        assert_eq!(samples.len(), sampled, "{free:?}");
    }
    Ok(())
}
