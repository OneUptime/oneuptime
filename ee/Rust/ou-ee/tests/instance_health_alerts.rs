//! The Enterprise PostgreSQL and Valkey health notifications
//! (`InstanceHealth:EvaluatePostgresHealth` / `EvaluateRedisHealth`) against
//! live PostgreSQL and Valkey: what each run writes to `InstanceHealthLog` and
//! the emails it hands the mailer, as Node's `evaluateInstanceHealthNotification`
//! writes and sends them.

use std::sync::Arc;

use async_trait::async_trait;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use fred::interfaces::KeysInterface;
use fred::types::Expiration;
use ou_cache::{
    CacheBackend, CacheError, DistributedLock, LocalCacheBackend, LockLease, ValkeyCacheBackend,
};
use ou_config::EnvSource;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_ee::governance::{PgAuditLogRecorder, PgGovernanceStore};
use ou_ee::instance_health::{
    evaluate_notification, evaluate_postgres_health, evaluate_redis_health,
    read_postgres_health_settings, read_postgres_health_snapshot, read_redis_health_settings,
    read_valkey_health_snapshot, run_instance_health_job, HealthCheck, HealthNotification,
    HealthNotifier, NotificationOutcome, POSTGRES_CONNECTION_EVENT, POSTGRES_HEALTH_JOB,
    POSTGRES_HEALTH_LEASE_KEY, POSTGRES_REPLICATION_SLOT_EVENT, POSTGRES_STORAGE_EVENT,
    POSTGRES_WRAPAROUND_EVENT, REDIS_CONNECTION_EVENT, REDIS_EVICTION_EVENT, REDIS_HEALTH_JOB,
    REDIS_MEMORY_EVENT, REDIS_PERSISTENCE_EVENT,
};
use ou_ee::license::{
    compute_ed25519_jwk_thumbprint, issue_license_token, InMemoryLicenseInputsLoader,
    LicenseInputs, LicenseProvider, LicenseTokenClaims, TrustedLicenseKeyRing,
    LICENSE_TOKEN_AUDIENCE, LICENSE_TOKEN_ISSUER,
};
use ou_ee::pg_billing::BillingMailer;
use ou_ee::session_length::{PgSessionLengthStore, SessionLengthProvider};
use ou_ee::workers::EnterpriseJobContext;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// One email handed to the mailer.
#[derive(Debug, Clone)]
struct Sent {
    to: String,
    subject: String,
    template: String,
    vars: Map<String, Value>,
}

/// A mailer that keeps what it is handed, and refuses it while `failing`.
#[derive(Debug, Default)]
struct RecordingMailer {
    sent: Mutex<Vec<Sent>>,
    failing: Mutex<bool>,
}

impl RecordingMailer {
    fn take(&self) -> Vec<Sent> {
        std::mem::take(&mut *self.sent.lock())
    }

    fn fail(&self, failing: bool) {
        *self.failing.lock() = failing;
    }
}

#[async_trait]
impl BillingMailer for RecordingMailer {
    async fn send_template(
        &self,
        recipient: &str,
        subject: &str,
        template: &str,
        vars: Map<String, Value>,
        _project_id: Option<Uuid>,
    ) -> Result<(), String> {
        if *self.failing.lock() {
            return Err("SMTP refused the message".to_string());
        }
        self.sent.lock().push(Sent {
            to: recipient.to_string(),
            subject: subject.to_string(),
            template: template.to_string(),
            vars,
        });
        Ok(())
    }
}

/// The latest `InstanceHealthLog` row of `event_type`, as the page reads it.
async fn latest(pool: &PgPool, event_type: &str) -> Result<Value, sqlx::Error> {
    sqlx::query_scalar::<_, Value>(
        r#"SELECT json_build_object(
                  'status', "status", 'message', "message",
                  'completedAt', "completedAt", 'nextCheckAt', "nextCheckAt",
                  'before', "capacityBeforePercent"::float8, 'after', "capacityAfterPercent"::float8,
                  'threshold', "thresholdPercent", 'metadata', "metadata")
           FROM "InstanceHealthLog" WHERE "eventType" = $1
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(event_type)
    .fetch_optional(pool)
    .await
    .map(Option::unwrap_or_default)
}

async fn rows_of(pool: &PgPool, event_type: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT count(*) FROM "InstanceHealthLog" WHERE "eventType" = $1"#)
        .bind(event_type)
        .fetch_one(pool)
        .await
}

async fn add_master_admins(pool: &PgPool) -> TestResult {
    for (email, is_master_admin) in [
        ("admin-one@health.test", true),
        ("admin-two@health.test", true),
        ("member@health.test", false),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" (_id, version, email, slug, "isMasterAdmin") VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(email)
        .bind(email.replace(['@', '.'], "-"))
        .bind(is_master_admin)
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn configure(pool: &PgPool, settings: &str) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "GlobalConfig" SET {settings} WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#
    )))
    .execute(pool)
    .await?;
    Ok(())
}

fn check(is_breaching: bool) -> HealthCheck {
    HealthCheck {
        is_breaching,
        is_critical: false,
        subject: "ACTION REQUIRED: PostgreSQL is 91.00% full".to_string(),
        badge_text: "Storage Warning".to_string(),
        details: vec![(
            "Storage Used: ".to_string(),
            "91.00% of the configured limit".to_string(),
        )],
        remediation: "Add storage.".to_string(),
        breach_message: "PostgreSQL storage reached 91.00%.".to_string(),
        resolved_message: "PostgreSQL storage returned to 40.00%.".to_string(),
        observed_percent: Some(91.0),
        threshold_percent: Some(80),
        metadata: json!({ "snapshot": { "databaseSizeInBytes": 1 } }),
    }
}

fn notification(
    is_enabled: bool,
    check: Option<HealthCheck>,
    told_elsewhere_by: Option<&'static str>,
) -> HealthNotification {
    HealthNotification {
        event_type: POSTGRES_STORAGE_EVENT,
        template: "PostgresHealthWarning.hbs",
        health_route: "/health/postgres",
        button_text: "View PostgreSQL Health",
        is_enabled,
        check,
        told_elsewhere_by,
    }
}

fn license_provider(valid: bool) -> Result<Arc<LicenseProvider>, Box<dyn std::error::Error>> {
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new())
        .map_err(|_| "pkcs8 failed")?;
    let kp = Ed25519KeyPair::from_pkcs8_maybe_unchecked(pkcs8.as_ref()).map_err(|_| "kp failed")?;
    let mut spki = vec![
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    spki.extend_from_slice(kp.public_key().as_ref());
    let pub_pem = format!(
        "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
        BASE64_STD.encode(&spki)
    );
    let raw_pub: [u8; 32] = kp.public_key().as_ref().try_into()?;
    let kid = compute_ed25519_jwk_thumbprint(&raw_pub);
    let mut ring = TrustedLicenseKeyRing::empty();
    ring.insert_verified_pem(&kid, &pub_pem)?;
    let now = Utc::now();
    let inputs = if valid {
        let (_, token) = issue_license_token(
            &kp,
            LicenseTokenClaims {
                iss: LICENSE_TOKEN_ISSUER.to_string(),
                aud: LICENSE_TOKEN_AUDIENCE.to_string(),
                sub: "health-lic".to_string(),
                license_key: "health-key".to_string(),
                company_name: "HealthCo".to_string(),
                user_limit: None,
                is_evaluation: false,
                features: vec!["*".to_string()],
                exp: (now + ChronoDuration::days(30)).timestamp(),
                iat: Some(now.timestamp()),
                instance_id: None,
                environment: None,
                can_be_white_labelled: Some(false),
            },
        )?;
        LicenseInputs {
            db_token: Some(token),
            ..LicenseInputs::default()
        }
    } else {
        LicenseInputs {
            enterprise_edition_first_seen_at: Some(now - ChronoDuration::days(60)),
            ..LicenseInputs::default()
        }
    };
    Ok(Arc::new(LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(inputs)),
        ring,
    )))
}

fn job_context(
    pool: &PgPool,
    license: Arc<LicenseProvider>,
    lock: Arc<dyn DistributedLock>,
    mailer: Arc<RecordingMailer>,
    cache: Option<Arc<dyn CacheBackend>>,
) -> Result<EnterpriseJobContext, Box<dyn std::error::Error>> {
    let clickhouse = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    Ok(EnterpriseJobContext::new(
        pool.clone(),
        Some(lock),
        EnvSource::from_pairs([("HOST", "health.test")]),
        license.clone(),
        Arc::new(SessionLengthProvider::new(Arc::new(
            PgSessionLengthStore::new(pool.clone()),
        ))),
        Arc::new(PgAuditLogRecorder::new(
            pool.clone(),
            clickhouse.clone(),
            license,
            true,
        )),
        Arc::new(PgGovernanceStore::new(pool.clone(), clickhouse, None)),
        None,
    )
    .with_billing_mailer(Some(mailer as Arc<dyn BillingMailer>))
    .with_cache(cache))
}

async fn valkey() -> Result<Option<ValkeyCacheBackend>, Box<dyn std::error::Error>> {
    match ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? {
        Some(url) => Ok(Some(ValkeyCacheBackend::connect(&url).await?)),
        None => Ok(None),
    }
}

/// The outage notifications say what its email did not: that a warning needs fixing now.
#[tokio::test]
async fn a_notification_keeps_whether_its_email_said_that_it_is_critical() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    add_master_admins(&pool).await?;
    let mailer = RecordingMailer::default();
    let env = EnvSource::from_pairs([("HOST", "health.test")]);
    let notifier = HealthNotifier::new(&pool, Some(&mailer), &env);
    let now = Utc::now();
    for is_critical in [false, true] {
        let found = HealthCheck {
            is_critical,
            ..check(true)
        };
        evaluate_notification(&notifier, &notification(true, Some(found), None), now).await?;
        let opened = latest(&pool, POSTGRES_STORAGE_EVENT).await?;
        assert_eq!(opened["status"], "NotificationActive");
        assert_eq!(opened["metadata"]["notifiedAsCritical"], is_critical);
        let cleared = notification(true, Some(check(false)), None);
        evaluate_notification(&notifier, &cleared, now).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_breach_is_opened_emailed_held_and_resolved() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    add_master_admins(&pool).await?;
    let mailer = RecordingMailer::default();
    let env = EnvSource::from_pairs([("HOST", "health.test"), ("HTTP_PROTOCOL", "https")]);
    let notifier = HealthNotifier::new(&pool, Some(&mailer), &env);
    let now = Utc::now();

    // Switched off with nothing open, or unable to tell: nothing is written.
    assert_eq!(
        evaluate_notification(
            &notifier,
            &notification(false, Some(check(true)), None),
            now
        )
        .await?,
        NotificationOutcome::Unchanged
    );
    assert_eq!(
        evaluate_notification(&notifier, &notification(true, None, None), now).await?,
        NotificationOutcome::Unchanged
    );
    assert_eq!(
        evaluate_notification(
            &notifier,
            &notification(true, Some(check(false)), None),
            now
        )
        .await?,
        NotificationOutcome::Unchanged
    );
    assert_eq!(rows_of(&pool, POSTGRES_STORAGE_EVENT).await?, 0);

    // A breach is opened and every master admin emailed.
    assert_eq!(
        evaluate_notification(&notifier, &notification(true, Some(check(true)), None), now).await?,
        NotificationOutcome::Notified {
            succeeded: 2,
            failed: 0
        }
    );
    let opened = latest(&pool, POSTGRES_STORAGE_EVENT).await?;
    assert_eq!(opened["status"], "NotificationActive");
    assert_eq!(
        opened["message"],
        "PostgreSQL storage reached 91.00%. Notification email delivery: 2 succeeded, 0 failed."
    );
    assert_eq!(opened["completedAt"], Value::Null);
    assert_eq!(opened["nextCheckAt"], Value::Null);
    assert_eq!(opened["before"], 91.0);
    assert_eq!(opened["threshold"], 80);
    assert_eq!(
        opened["metadata"]["notificationDelivery"],
        json!({ "attempted": 2, "succeeded": 2, "failed": 0 })
    );
    assert_eq!(opened["metadata"]["snapshot"]["databaseSizeInBytes"], 1);
    let sent = mailer.take();
    let mut recipients: Vec<&str> = sent.iter().map(|mail| mail.to.as_str()).collect();
    recipients.sort_unstable();
    assert_eq!(
        recipients,
        ["admin-one@health.test", "admin-two@health.test"]
    );
    assert_eq!(
        sent[0].subject,
        "ACTION REQUIRED: PostgreSQL is 91.00% full"
    );
    assert_eq!(sent[0].template, "PostgresHealthWarning.hbs");
    assert_eq!(
        sent[0].vars["healthPageLink"],
        "https://health.test/admin/health/postgres"
    );
    assert_eq!(
        sent[0].vars["healthPageButtonText"],
        "View PostgreSQL Health"
    );
    assert_eq!(
        sent[0].vars["detail1Text"],
        "91.00% of the configured limit"
    );
    assert_eq!(sent[0].vars["oneuptimeHost"], "health.test");

    // An open notification is not sent again.
    assert_eq!(
        evaluate_notification(&notifier, &notification(true, Some(check(true)), None), now).await?,
        NotificationOutcome::Unchanged
    );
    assert!(mailer.take().is_empty());

    // Cleared: resolved, with what was measured, and master admins are emailed.
    let mut cleared = check(false);
    cleared.observed_percent = Some(40.0);
    assert_eq!(
        evaluate_notification(&notifier, &notification(true, Some(cleared), None), now).await?,
        NotificationOutcome::Resolved
    );
    let resolved = latest(&pool, POSTGRES_STORAGE_EVENT).await?;
    assert_eq!(resolved["status"], "Resolved");
    assert_eq!(
        resolved["message"],
        "PostgreSQL storage returned to 40.00%."
    );
    assert_eq!(resolved["after"], 40.0);
    assert_eq!(resolved["before"], Value::Null);
    assert_eq!(resolved["metadata"]["resolutionReason"], "ConditionCleared");
    assert_eq!(resolved["metadata"]["resolvedEmailDelivered"], true);
    assert_eq!(
        resolved["metadata"]["resolvedEmailDelivery"],
        json!({ "attempted": 2, "succeeded": 2, "failed": 0 })
    );
    assert!(resolved["completedAt"].is_string());
    let resolved_sent = mailer.take();
    assert_eq!(resolved_sent.len(), 2);
    assert_eq!(resolved_sent[0].template, "SimpleMessage.hbs");
    assert_eq!(
        resolved_sent[0].subject,
        "RESOLVED: PostgreSQL health warning cleared on health.test"
    );
    let resolved_body = resolved_sent[0].vars["message"]
        .as_str()
        .unwrap_or_default();
    assert!(resolved_body.contains("PostgreSQL storage returned to 40.00%."));
    assert!(resolved_body.contains("https://health.test/admin/health/postgres"));
    assert!(resolved_body.contains("View PostgreSQL Health"));

    // No email delivered: failed, held through its cooldown, retried after it.
    mailer.fail(true);
    assert_eq!(
        evaluate_notification(&notifier, &notification(true, Some(check(true)), None), now).await?,
        NotificationOutcome::Notified {
            succeeded: 0,
            failed: 2
        }
    );
    let failed = latest(&pool, POSTGRES_STORAGE_EVENT).await?;
    assert_eq!(failed["status"], "Failed");
    assert_eq!(
        failed["message"],
        "PostgreSQL storage reached 91.00%. No notification email was delivered; retrying after a cooldown."
    );
    assert!(failed["nextCheckAt"].is_string());
    assert_eq!(
        failed["metadata"]["notificationDelivery"],
        json!({ "attempted": 2, "succeeded": 0, "failed": 2 })
    );
    mailer.fail(false);
    let later = now + ChronoDuration::minutes(30);
    assert_eq!(
        evaluate_notification(
            &notifier,
            &notification(true, Some(check(true)), None),
            later
        )
        .await?,
        NotificationOutcome::Unchanged
    );
    let after_cooldown = now + ChronoDuration::minutes(61);
    assert_eq!(
        evaluate_notification(
            &notifier,
            &notification(true, Some(check(true)), None),
            after_cooldown
        )
        .await?,
        NotificationOutcome::Notified {
            succeeded: 2,
            failed: 0
        }
    );
    assert_eq!(mailer.take().len(), 2);

    // Switched off while open: resolved as disabled.
    assert_eq!(
        evaluate_notification(&notifier, &notification(false, None, None), now).await?,
        NotificationOutcome::Disabled
    );
    let disabled = latest(&pool, POSTGRES_STORAGE_EVENT).await?;
    assert_eq!(disabled["status"], "Resolved");
    assert_eq!(
        disabled["metadata"],
        json!({ "resolutionReason": "NotificationsDisabled" })
    );
    let (template, values): (Option<String>, Option<Value>) = sqlx::query_as(
        r#"SELECT "messageTemplate", "messageValues" FROM "InstanceHealthLog"
           WHERE "eventType" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(POSTGRES_STORAGE_EVENT)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        template.as_deref(),
        Some("This instance-health notification state was resolved because the notification was disabled.")
    );
    assert_eq!(values, Some(json!({})));

    // Told elsewhere: opened without an email while the capacity notification is open.
    sqlx::query(
        r#"INSERT INTO "InstanceHealthLog" ("_id", "createdAt", "updatedAt", "version", "eventType", "status", "message", "metadata")
           VALUES ($1, NOW(), NOW(), 1, 'PostgresDiskCapacityNotification', 'NotificationActive', 'Disk is full.', '{}')"#,
    )
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    assert_eq!(
        evaluate_notification(
            &notifier,
            &notification(
                true,
                Some(check(true)),
                Some("PostgresDiskCapacityNotification")
            ),
            now
        )
        .await?,
        NotificationOutcome::ToldElsewhere
    );
    let told = latest(&pool, POSTGRES_STORAGE_EVENT).await?;
    assert_eq!(told["status"], "NotificationActive");
    assert_eq!(
        told["message"],
        "PostgreSQL storage reached 91.00%. Not emailed: another notification already told the master admins of it."
    );
    assert_eq!(told["metadata"]["toldElsewhere"], true);
    assert!(mailer.take().is_empty());

    // Without a mailer nothing can be delivered, and the notification says so.
    let silent = HealthNotifier::new(&pool, None, &EnvSource::new());
    evaluate_notification(&silent, &notification(false, None, None), now).await?;
    assert_eq!(
        evaluate_notification(
            &silent,
            &notification(
                true,
                Some(check(true)),
                Some("PostgresDiskCapacityNotification")
            ),
            now
        )
        .await?,
        NotificationOutcome::ToldElsewhere
    );
    evaluate_notification(&silent, &notification(false, None, None), now).await?;
    assert_eq!(
        evaluate_notification(
            &silent,
            &notification(true, Some(check(true)), Some("Nothing")),
            now
        )
        .await?,
        NotificationOutcome::Notified {
            succeeded: 0,
            failed: 2
        }
    );
    Ok(())
}

#[tokio::test]
async fn a_warning_escalates_when_critical_and_only_emailed_breaches_send_resolved() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    add_master_admins(&pool).await?;
    let mailer = RecordingMailer::default();
    let env = EnvSource::from_pairs([("HOST", "health.test"), ("HTTP_PROTOCOL", "https")]);
    let notifier = HealthNotifier::new(&pool, Some(&mailer), &env);
    let now = Utc::now();

    // 1. Open as a warning (non-critical).
    let mut warning = check(true);
    warning.is_critical = false;
    warning.badge_text = "Replication Slot Warning".to_string();
    warning.breach_message = "Slot replica_1 is retaining WAL.".to_string();
    let slot_note = |found: HealthCheck| HealthNotification {
        event_type: POSTGRES_REPLICATION_SLOT_EVENT,
        template: "PostgresHealthWarning.hbs",
        health_route: "/health/postgres",
        button_text: "View PostgreSQL Health",
        is_enabled: true,
        check: Some(found),
        told_elsewhere_by: None,
    };
    assert_eq!(
        evaluate_notification(&notifier, &slot_note(warning.clone()), now).await?,
        NotificationOutcome::Notified {
            succeeded: 2,
            failed: 0
        }
    );
    let opened = latest(&pool, POSTGRES_REPLICATION_SLOT_EVENT).await?;
    assert_eq!(opened["metadata"]["notifiedAsCritical"], false);
    assert_eq!(mailer.take().len(), 2);

    // Still a warning -> unchanged.
    assert_eq!(
        evaluate_notification(&notifier, &slot_note(warning), now).await?,
        NotificationOutcome::Unchanged
    );
    assert!(mailer.take().is_empty());

    // 2. Escalates to critical (e.g. slot lost WAL) -> master admins emailed again.
    let mut critical = check(true);
    critical.is_critical = true;
    critical.badge_text = "Replication Slot Critical".to_string();
    critical.breach_message = "Slot replica_1 has lost its WAL.".to_string();
    assert_eq!(
        evaluate_notification(&notifier, &slot_note(critical.clone()), now).await?,
        NotificationOutcome::Notified {
            succeeded: 2,
            failed: 0
        }
    );
    let escalated = latest(&pool, POSTGRES_REPLICATION_SLOT_EVENT).await?;
    assert_eq!(escalated["status"], "NotificationActive");
    assert_eq!(escalated["metadata"]["notifiedAsCritical"], true);
    let sent = mailer.take();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].vars["badgeType"], "critical");
    assert_eq!(sent[0].vars["badgeText"], "Replication Slot Critical");

    // Stays critical -> no third email.
    assert_eq!(
        evaluate_notification(&notifier, &slot_note(critical.clone()), now).await?,
        NotificationOutcome::Unchanged
    );
    assert!(mailer.take().is_empty());

    // 3. Resolves while mailer fails -> resolved row records resolvedEmailDelivered: false.
    mailer.fail(true);
    assert_eq!(
        evaluate_notification(&notifier, &slot_note(check(false)), now).await?,
        NotificationOutcome::Resolved
    );
    let resolved_failed = latest(&pool, POSTGRES_REPLICATION_SLOT_EVENT).await?;
    assert_eq!(resolved_failed["metadata"]["resolvedEmailDelivered"], false);
    assert_eq!(
        resolved_failed["metadata"]["resolvedEmailDelivery"],
        json!({ "attempted": 2, "succeeded": 0, "failed": 2 })
    );
    assert!(mailer.take().is_empty());
    mailer.fail(false);

    // 4. Open as warning, resolve without a mailer -> records resolvedEmailDelivered: false.
    assert_eq!(
        evaluate_notification(&notifier, &slot_note(check(true)), now).await?,
        NotificationOutcome::Notified {
            succeeded: 2,
            failed: 0
        }
    );
    let _ = mailer.take();
    let silent = HealthNotifier::new(&pool, None, &EnvSource::new());
    assert_eq!(
        evaluate_notification(&silent, &slot_note(check(false)), now).await?,
        NotificationOutcome::Resolved
    );
    let resolved_no_mailer = latest(&pool, POSTGRES_REPLICATION_SLOT_EVENT).await?;
    assert_eq!(
        resolved_no_mailer["metadata"]["resolvedEmailDelivered"],
        false
    );

    // 5. Failed initial breach resolves without sending a resolved email.
    mailer.fail(true);
    assert_eq!(
        evaluate_notification(&notifier, &slot_note(check(true)), now).await?,
        NotificationOutcome::Notified {
            succeeded: 0,
            failed: 2
        }
    );
    mailer.fail(false);
    assert_eq!(
        evaluate_notification(&notifier, &slot_note(check(false)), now).await?,
        NotificationOutcome::Resolved
    );
    assert!(mailer.take().is_empty());
    let resolved_from_failed = latest(&pool, POSTGRES_REPLICATION_SLOT_EVENT).await?;
    assert_eq!(
        resolved_from_failed["metadata"]["resolvedEmailDelivered"],
        Value::Null
    );

    // 6. Breach opened via toldElsewhere does not escalate or send a resolved email.
    sqlx::query(
        r#"INSERT INTO "InstanceHealthLog" ("_id", "createdAt", "updatedAt", "version", "eventType", "status", "message", "metadata")
           VALUES ($1, NOW(), NOW(), 1, 'PostgresDiskCapacityNotification', 'NotificationActive', 'Disk is full.', '{}')"#,
    )
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    assert_eq!(
        evaluate_notification(
            &notifier,
            &notification(
                true,
                Some(check(true)),
                Some("PostgresDiskCapacityNotification")
            ),
            now
        )
        .await?,
        NotificationOutcome::ToldElsewhere
    );
    assert_eq!(
        evaluate_notification(
            &notifier,
            &notification(
                true,
                Some(critical),
                Some("PostgresDiskCapacityNotification")
            ),
            now
        )
        .await?,
        NotificationOutcome::Unchanged
    );
    assert_eq!(
        evaluate_notification(
            &notifier,
            &notification(
                true,
                Some(check(false)),
                Some("PostgresDiskCapacityNotification")
            ),
            now
        )
        .await?,
        NotificationOutcome::Resolved
    );
    assert!(mailer.take().is_empty());
    let resolved_told_elsewhere = latest(&pool, POSTGRES_STORAGE_EVENT).await?;
    assert_eq!(
        resolved_told_elsewhere["metadata"]["resolvedEmailDelivered"],
        Value::Null
    );

    // 7. Valkey resolved email without HOST configured (no link, Valkey subject).
    let no_host_notifier = HealthNotifier::new(&pool, Some(&mailer), &EnvSource::new());
    let redis_note = |found: HealthCheck| HealthNotification {
        event_type: REDIS_PERSISTENCE_EVENT,
        template: "RedisHealthWarning.hbs",
        health_route: "/health/redis",
        button_text: "View Valkey Health",
        is_enabled: true,
        check: Some(found),
        told_elsewhere_by: None,
    };
    assert_eq!(
        evaluate_notification(&no_host_notifier, &redis_note(check(true)), now).await?,
        NotificationOutcome::Notified {
            succeeded: 2,
            failed: 0
        }
    );
    let _ = mailer.take();
    assert_eq!(
        evaluate_notification(&no_host_notifier, &redis_note(check(false)), now).await?,
        NotificationOutcome::Resolved
    );
    let redis_resolved = mailer.take();
    assert_eq!(redis_resolved.len(), 2);
    assert_eq!(
        redis_resolved[0].subject,
        "RESOLVED: Valkey health warning cleared"
    );
    assert!(redis_resolved[0].vars["message"]
        .as_str()
        .is_some_and(|body| !body.contains("<a href=")));
    Ok(())
}

#[tokio::test]
async fn postgres_health_opens_and_resolves_what_is_switched_on() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    add_master_admins(&pool).await?;
    let mailer = RecordingMailer::default();
    let env = EnvSource::from_pairs([("HOST", "health.test")]);
    let notifier = HealthNotifier::new(&pool, Some(&mailer), &env);
    let now = Utc::now();

    let defaults = read_postgres_health_settings(&pool).await?;
    assert!(!defaults.storage_enabled && !defaults.replication_slot_enabled);
    assert_eq!(defaults.storage_threshold, 80);
    assert_eq!(defaults.wraparound_threshold, 50);
    assert_eq!(defaults.retained_wal_limit_in_gb, 10);
    let outcomes = evaluate_postgres_health(&notifier, now).await?;
    assert_eq!(outcomes.len(), 4);
    assert!(outcomes
        .iter()
        .all(|(_, outcome)| *outcome == NotificationOutcome::Unchanged));

    let snapshot = read_postgres_health_snapshot(&pool)
        .await
        .ok_or("snapshot")?;
    assert!(snapshot
        .database_size_in_bytes
        .is_some_and(|size| size > 0.0));
    assert!(snapshot.wal_size_in_bytes.is_some());
    assert!(snapshot
        .usable_connections
        .is_some_and(|usable| usable >= 1.0));
    assert!(snapshot
        .client_backends
        .is_some_and(|backends| backends >= 1.0));
    assert!(snapshot.max_transaction_id_age.is_some());
    assert!(snapshot.replication_slots.is_some());

    configure(
        &pool,
        r#""postgresStorageNotificationEnabled" = true, "postgresStorageLimitInGb" = 1,
           "postgresStorageNotificationThresholdPercent" = 0,
           "postgresConnectionNotificationEnabled" = true, "postgresConnectionNotificationThresholdPercent" = 0,
           "postgresWraparoundNotificationEnabled" = true, "postgresWraparoundNotificationThresholdPercent" = 0"#,
    )
    .await?;
    let outcomes = evaluate_postgres_health(&notifier, now).await?;
    for event in [
        POSTGRES_STORAGE_EVENT,
        POSTGRES_CONNECTION_EVENT,
        POSTGRES_WRAPAROUND_EVENT,
    ] {
        assert!(
            outcomes.contains(&(
                event,
                NotificationOutcome::Notified {
                    succeeded: 2,
                    failed: 0
                }
            )),
            "{event}"
        );
        assert_eq!(latest(&pool, event).await?["status"], "NotificationActive");
    }
    let storage = latest(&pool, POSTGRES_STORAGE_EVENT).await?;
    assert_eq!(
        storage["metadata"]["storageLimitInBytes"].as_f64(),
        Some(1073741824.0)
    );
    assert!(storage["metadata"]["snapshot"]["databaseSizeInBytes"].is_number());
    let sent = mailer.take();
    assert_eq!(sent.len(), 6);
    assert!(sent
        .iter()
        .all(|mail| mail.template == "PostgresHealthWarning.hbs"
            && mail.subject.ends_with(" on health.test")
            && mail.vars["healthPageLink"] == "http://health.test/admin/health/postgres"));

    configure(
        &pool,
        r#""postgresStorageLimitInGb" = 100000, "postgresStorageNotificationThresholdPercent" = 100,
           "postgresConnectionNotificationThresholdPercent" = 100,
           "postgresWraparoundNotificationThresholdPercent" = 100"#,
    )
    .await?;
    let outcomes = evaluate_postgres_health(&notifier, now).await?;
    for event in [
        POSTGRES_STORAGE_EVENT,
        POSTGRES_CONNECTION_EVENT,
        POSTGRES_WRAPAROUND_EVENT,
    ] {
        assert!(
            outcomes.contains(&(event, NotificationOutcome::Resolved)),
            "{event}"
        );
        assert_eq!(
            latest(&pool, event).await?["metadata"]["resolutionReason"],
            "ConditionCleared"
        );
    }
    let resolved_sent = mailer.take();
    assert_eq!(resolved_sent.len(), 6);
    assert!(resolved_sent.iter().all(|mail| {
        mail.template == "SimpleMessage.hbs"
            && mail.subject == "RESOLVED: PostgreSQL health warning cleared on health.test"
    }));

    // A slot that holds WAL past the limit is notified; dropped, resolved.
    let mut holder = pool.acquire().await?;
    let slot = format!("ou_test_slot_{}", Uuid::new_v4().simple());
    sqlx::query("SELECT pg_create_physical_replication_slot($1, true, true)")
        .bind(&slot)
        .execute(&mut *holder)
        .await?;
    configure(
        &pool,
        r#""postgresStorageNotificationEnabled" = false, "postgresConnectionNotificationEnabled" = false,
           "postgresWraparoundNotificationEnabled" = false,
           "postgresReplicationSlotNotificationEnabled" = true, "postgresRetainedWalLimitInGb" = 0"#,
    )
    .await?;
    let outcomes = evaluate_postgres_health(&notifier, now).await?;
    assert!(outcomes.contains(&(
        POSTGRES_REPLICATION_SLOT_EVENT,
        NotificationOutcome::Notified {
            succeeded: 2,
            failed: 0
        }
    )));
    let opened = latest(&pool, POSTGRES_REPLICATION_SLOT_EVENT).await?;
    assert!(opened["metadata"]["snapshot"]["replicationSlots"]
        .as_array()
        .is_some_and(|slots| slots.iter().any(|found| found["slotName"] == slot.as_str())));
    let sent = mailer.take();
    assert!(sent[0].vars["detail4Text"]
        .as_str()
        .is_some_and(|text| text.contains(&slot)));
    sqlx::query("SELECT pg_drop_replication_slot($1)")
        .bind(&slot)
        .execute(&mut *holder)
        .await?;
    drop(holder);
    configure(&pool, r#""postgresRetainedWalLimitInGb" = 100000"#).await?;
    let outcomes = evaluate_postgres_health(&notifier, now).await?;
    assert!(outcomes.contains(&(
        POSTGRES_REPLICATION_SLOT_EVENT,
        NotificationOutcome::Resolved
    )));
    for event in [
        POSTGRES_STORAGE_EVENT,
        POSTGRES_CONNECTION_EVENT,
        POSTGRES_WRAPAROUND_EVENT,
    ] {
        assert_eq!(rows_of(&pool, event).await?, 2, "{event}");
    }

    let closed = PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new());
    closed.close().await;
    assert!(read_postgres_health_snapshot(&closed).await.is_none());
    let unreachable = HealthNotifier::new(&closed, Some(&mailer), &env);
    assert!(evaluate_postgres_health(&unreachable, now).await.is_err());
    assert!(read_redis_health_settings(&closed).await.is_err());
    Ok(())
}

#[tokio::test]
async fn valkey_health_opens_and_resolves_what_is_switched_on() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some(valkey) = valkey().await? else {
        return Ok(());
    };
    add_master_admins(&pool).await?;
    let sample_key = format!("ou-test-ee-health-sample-{}", Uuid::new_v4());
    let mailer = RecordingMailer::default();
    let notifier = HealthNotifier::new(&pool, Some(&mailer), &EnvSource::new());
    let now = Utc::now();

    let defaults = read_redis_health_settings(&pool).await?;
    assert!(!defaults.memory_enabled && !defaults.persistence_enabled);
    assert_eq!(defaults.connection_threshold, 80);
    let outcomes = evaluate_redis_health(&notifier, Some(&valkey), &sample_key, now).await?;
    assert!(outcomes
        .iter()
        .all(|(_, outcome)| *outcome == NotificationOutcome::Unchanged));
    let untouched: Option<String> = valkey.client().get(&sample_key).await?;
    assert_eq!(untouched, None);

    configure(
        &pool,
        r#""redisMemoryNotificationEnabled" = true, "redisMemoryNotificationThresholdPercent" = 0,
           "redisConnectionNotificationEnabled" = true, "redisConnectionNotificationThresholdPercent" = 0,
           "redisKeyEvictionNotificationEnabled" = true, "redisPersistenceFailureNotificationEnabled" = true"#,
    )
    .await?;
    let outcomes = evaluate_redis_health(&notifier, Some(&valkey), &sample_key, now).await?;
    assert!(outcomes.contains(&(
        REDIS_CONNECTION_EVENT,
        NotificationOutcome::Notified {
            succeeded: 2,
            failed: 0
        }
    )));
    assert_eq!(
        latest(&pool, REDIS_CONNECTION_EVENT).await?["status"],
        "NotificationActive"
    );
    let sent = mailer.take();
    assert!(sent
        .iter()
        .all(|mail| mail.template == "RedisHealthWarning.hbs"
            && mail.vars["healthPageButtonText"] == "View Valkey Health"
            && mail.vars["healthPageLink"] == ""));
    assert!(outcomes.contains(&(REDIS_EVICTION_EVENT, NotificationOutcome::Unchanged)));
    assert!(outcomes.contains(&(REDIS_PERSISTENCE_EVENT, NotificationOutcome::Unchanged)));
    let kept: Option<String> = valkey.client().get(&sample_key).await?;
    assert!(kept.is_some_and(|raw| raw.contains("\"older\"") && raw.contains("\"newer\"")));

    configure(
        &pool,
        r#""redisConnectionNotificationThresholdPercent" = 100"#,
    )
    .await?;
    let outcomes = evaluate_redis_health(&notifier, Some(&valkey), &sample_key, now).await?;
    assert!(outcomes.contains(&(REDIS_CONNECTION_EVENT, NotificationOutcome::Resolved)));
    assert!(outcomes.contains(&(REDIS_MEMORY_EVENT, NotificationOutcome::Unchanged)));
    let resolved_sent = mailer.take();
    assert_eq!(resolved_sent.len(), 2);
    assert!(resolved_sent.iter().all(|mail| {
        mail.template == "SimpleMessage.hbs"
            && mail.subject == "RESOLVED: Valkey health warning cleared"
            && mail.vars["message"]
                .as_str()
                .is_some_and(|body| !body.contains("<a href="))
    }));

    // Without Valkey nothing can be told; switched off, the open ones resolve.
    configure(
        &pool,
        r#""redisConnectionNotificationThresholdPercent" = 0"#,
    )
    .await?;
    evaluate_redis_health(&notifier, Some(&valkey), &sample_key, now).await?;
    let outcomes = evaluate_redis_health(&notifier, None, &sample_key, now).await?;
    assert!(outcomes
        .iter()
        .all(|(_, outcome)| *outcome == NotificationOutcome::Unchanged));
    configure(&pool, r#""redisConnectionNotificationEnabled" = false"#).await?;
    let outcomes = evaluate_redis_health(&notifier, None, &sample_key, now).await?;
    assert!(outcomes.contains(&(REDIS_CONNECTION_EVENT, NotificationOutcome::Disabled)));

    let _: i64 = valkey.client().del(&sample_key).await?;
    Ok(())
}

#[tokio::test]
async fn valkey_counters_are_measured_against_the_sample_kept() -> TestResult {
    let Some(valkey) = valkey().await? else {
        return Ok(());
    };
    let key = format!("ou-test-ee-health-counters-{}", Uuid::new_v4());
    let client = valkey.client();

    let first = read_valkey_health_snapshot(&valkey, &key).await?;
    assert_eq!(first.evicted_keys_delta, None);
    assert_eq!(first.counter_window_in_seconds, None);
    let uptime = first.info.uptime_in_seconds;

    // Within the window: measured against the kept sample, which only lives longer.
    let second = read_valkey_health_snapshot(&valkey, &key).await?;
    assert!(second.evicted_keys_delta.is_some());
    assert!(second.rejected_connections_delta.is_some());
    assert!(second
        .counter_window_in_seconds
        .is_some_and(|window| window >= 0.0));
    let ttl: i64 = client.ttl(&key).await?;
    assert!(ttl > 3000);

    // Past the window: rolled forward, the newer sample becoming the older.
    let stale = json!({
        "older": { "evictedKeys": 0, "rejectedConnections": 0, "uptimeInSeconds": uptime - 4000.0 },
        "newer": { "evictedKeys": 0, "rejectedConnections": 0, "uptimeInSeconds": uptime - 2000.0 },
    });
    let _: () = client
        .set(
            &key,
            stale.to_string(),
            Some(Expiration::EX(3600)),
            None,
            false,
        )
        .await?;
    let rolled = read_valkey_health_snapshot(&valkey, &key).await?;
    assert!(rolled
        .counter_window_in_seconds
        .is_some_and(|window| window >= 4000.0));
    let kept: String = client.get(&key).await?;
    let kept: Value = serde_json::from_str(&kept)?;
    assert_eq!(kept["older"]["uptimeInSeconds"], json!(uptime - 2000.0));

    // After a restart the counters started again: nothing is measured.
    let restarted = json!({ "evictedKeys": 0, "rejectedConnections": 0, "uptimeInSeconds": uptime + 1_000_000.0 });
    let _: () = client
        .set(
            &key,
            restarted.to_string(),
            Some(Expiration::EX(3600)),
            None,
            false,
        )
        .await?;
    let after_restart = read_valkey_health_snapshot(&valkey, &key).await?;
    assert_eq!(after_restart.evicted_keys_delta, None);
    assert_eq!(after_restart.rejected_connections_delta, None);
    let kept: String = client.get(&key).await?;
    let kept: Value = serde_json::from_str(&kept)?;
    assert_eq!(kept["older"], kept["newer"]);
    let _: i64 = client.del(&key).await?;
    Ok(())
}

#[tokio::test]
async fn the_jobs_run_licensed_by_one_worker_at_a_time() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    add_master_admins(&pool).await?;
    let now: DateTime<Utc> = Utc::now();
    let mailer = Arc::new(RecordingMailer::default());
    let lock: Arc<dyn DistributedLock> = Arc::new(LocalCacheBackend::new(64));

    let unlicensed = job_context(
        &pool,
        license_provider(false)?,
        lock.clone(),
        mailer.clone(),
        None,
    )?;
    let (written, summary) = run_instance_health_job(&unlicensed, POSTGRES_HEALTH_JOB, now).await?;
    assert_eq!(written, 0);
    assert!(summary.contains("skipped") && summary.contains("Enterprise license"));

    // On OneUptime Cloud (IS_BILLING_ENABLED=true), instance health runs even with no offline license (#16102).
    let mut cloud_ctx = job_context(
        &pool,
        license_provider(false)?,
        lock.clone(),
        mailer.clone(),
        None,
    )?;
    cloud_ctx.env = EnvSource::from_pairs([("HOST", "health.test"), ("BILLING_ENABLED", "true")]);
    let (_, cloud_summary) = run_instance_health_job(&cloud_ctx, POSTGRES_HEALTH_JOB, now).await?;
    assert!(
        !cloud_summary.contains("Enterprise license"),
        "Cloud billing mode must not skip on offline license: {cloud_summary}"
    );

    let license = license_provider(true)?;
    let held = lock
        .acquire(
            POSTGRES_HEALTH_LEASE_KEY,
            std::time::Duration::from_secs(60),
        )
        .await?
        .ok_or("lease")?;
    let licensed = job_context(&pool, license.clone(), lock.clone(), mailer.clone(), None)?;
    let (_, summary) = run_instance_health_job(&licensed, POSTGRES_HEALTH_JOB, now).await?;
    assert!(summary.contains("Another worker is evaluating it"));
    lock.release(&held).await?;

    configure(
        &pool,
        r#""postgresWraparoundNotificationEnabled" = true, "postgresWraparoundNotificationThresholdPercent" = 0"#,
    )
    .await?;
    let (written, summary) = run_instance_health_job(&licensed, POSTGRES_HEALTH_JOB, now).await?;
    assert_eq!(written, 1);
    assert!(summary.contains("PostgresWraparoundNotification: Notified"));
    let told = latest(&pool, POSTGRES_WRAPAROUND_EVENT).await?;
    assert_eq!(told["status"], "NotificationActive");
    // A warning, far from where it needs fixing: that it does is still to be told.
    assert_eq!(told["metadata"]["notifiedAsCritical"], false);
    let sent = mailer.take();
    assert_eq!(sent.len(), 2);
    assert!(sent[0].subject.ends_with(" on health.test"));
    let (written, summary) = run_instance_health_job(&licensed, POSTGRES_HEALTH_JOB, now).await?;
    assert_eq!(written, 0);
    assert!(summary.ends_with("nothing changed"));

    let local: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
    let without_valkey = job_context(
        &pool,
        license.clone(),
        lock.clone(),
        mailer.clone(),
        Some(local),
    )?;
    configure(&pool, r#""redisMemoryNotificationEnabled" = true"#).await?;
    let (written, summary) =
        run_instance_health_job(&without_valkey, REDIS_HEALTH_JOB, now).await?;
    assert_eq!(written, 0);
    assert!(summary.starts_with(REDIS_HEALTH_JOB));
    assert_eq!(rows_of(&pool, REDIS_MEMORY_EVENT).await?, 0);

    let closed = PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new());
    closed.close().await;
    let broken = job_context(&closed, license, lock, mailer, None)?;
    assert!(run_instance_health_job(&broken, POSTGRES_HEALTH_JOB, now)
        .await
        .is_err());
    Ok(())
}

/// A lock whose backend does not answer: Valkey is down.
struct UnreachableLock;

#[async_trait]
impl DistributedLock for UnreachableLock {
    async fn acquire(
        &self,
        _key: &str,
        _ttl: std::time::Duration,
    ) -> Result<Option<LockLease>, CacheError> {
        Err(CacheError::Backend("valkey down".to_string()))
    }
    async fn release(&self, _lease: &LockLease) -> Result<bool, CacheError> {
        Err(CacheError::Backend("valkey down".to_string()))
    }
}

#[tokio::test]
async fn a_job_that_cannot_take_its_lease_fails_and_evaluates_nothing() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    add_master_admins(&pool).await?;
    // Set so that an evaluation would notify at once.
    configure(
        &pool,
        r#""postgresWraparoundNotificationEnabled" = true, "postgresWraparoundNotificationThresholdPercent" = 0"#,
    )
    .await?;
    let mailer = Arc::new(RecordingMailer::default());
    let ctx = job_context(
        &pool,
        license_provider(true)?,
        Arc::new(UnreachableLock),
        mailer.clone(),
        None,
    )?;

    let failed = run_instance_health_job(&ctx, POSTGRES_HEALTH_JOB, Utc::now()).await;
    assert_eq!(failed, Err("cache backend error: valkey down".to_string()));
    assert_eq!(rows_of(&pool, POSTGRES_WRAPAROUND_EVENT).await?, 0);
    assert!(mailer.take().is_empty());
    Ok(())
}
