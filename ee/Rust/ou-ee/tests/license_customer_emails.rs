//! The emails an Enterprise license's customer gets (#14512), as Node's
//! `CustomerLicenseEmailRun` and `SendLicenseNotificationEmails` sent them: the license email to
//! its contacts, a renewal to its contacts and its installations' master admins, an email the
//! mail service refused tried again a quarter hour later up to four times, the expiry reminders,
//! which name everything that stops, and the weekly email while its installations are over its
//! user limit.

use std::collections::BTreeSet;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_config::EnvSource;
use ou_ee::license::EnterpriseFeature;
use ou_ee::pg_billing::BillingMailer;
use ou_ee::pg_license::{
    customer_license_email_dedup_key, decide_customer_license_email, license_expiry_reminder_copy,
    CustomerLicenseEmailAction, PgLicenseStore, ACTIVITY_RENEWAL_EMAIL, ACTIVITY_USER_LIMIT_EMAIL,
    MAX_LICENSE_EMAIL_ATTEMPTS,
};
use ou_notifications::email_templates::render_email_template;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug, Clone)]
struct Sent {
    to: String,
    subject: String,
    template: String,
    vars: Map<String, Value>,
}

#[derive(Debug, Default)]
struct Mailbox {
    sent: Mutex<Vec<Sent>>,
    refuse: Mutex<bool>,
}

impl Mailbox {
    fn take(&self) -> Vec<Sent> {
        std::mem::take(&mut *self.sent.lock())
    }
}

#[async_trait]
impl BillingMailer for Mailbox {
    async fn send_template(
        &self,
        recipient: &str,
        subject: &str,
        template: &str,
        vars: Map<String, Value>,
        _project_id: Option<Uuid>,
    ) -> Result<(), String> {
        if *self.refuse.lock() {
            return Err("the mail server refused".to_string());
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

const URL: &str = "https://oneuptime.test";

/// Now, to the microsecond PostgreSQL keeps, so a time read back compares equal.
fn now_in_micros() -> DateTime<Utc> {
    let now = Utc::now();
    DateTime::<Utc>::from_timestamp_micros(now.timestamp_micros()).unwrap_or(now)
}

fn store(pool: &PgPool) -> PgLicenseStore {
    PgLicenseStore::from_env(
        pool.clone(),
        &EnvSource::from_pairs([("BILLING_ENABLED", "true")]),
    )
}

#[allow(clippy::too_many_arguments)]
async fn insert_license(
    pool: &PgPool,
    company: &str,
    expires_at: DateTime<Utc>,
    pending: bool,
    told: Option<DateTime<Utc>>,
    email: Option<&str>,
    others: Option<&str>,
    user_limit: Option<i32>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "EnterpriseLicense"
           (_id, version, "companyName", "licenseKey", "expiresAt", "isLicenseEmailPending",
            "customerNotifiedExpiresAt", email, "otherContactEmails", "userLimit")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9)"#,
    )
    .bind(id)
    .bind(company)
    .bind(format!("OU-{}", id.simple()))
    .bind(expires_at)
    .bind(pending)
    .bind(told)
    .bind(email)
    .bind(others)
    .bind(user_limit)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_instance(
    pool: &PgPool,
    license_id: Uuid,
    user_count: i32,
    admins: &[&str],
    reported_at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "EnterpriseLicenseInstance"
           (_id, version, "enterpriseLicenseId", "instanceId", "userCount", "masterAdminEmails", "lastReportedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
    )
    .bind(Uuid::new_v4())
    .bind(license_id)
    .bind(format!("inst-{}", Uuid::new_v4().simple()))
    .bind(user_count)
    .bind(json!(admins))
    .bind(reported_at)
    .execute(pool)
    .await?;
    Ok(())
}

async fn told(pool: &PgPool, id: Uuid) -> Result<(bool, Option<DateTime<Utc>>), sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "isLicenseEmailPending", "customerNotifiedExpiresAt" FROM "EnterpriseLicense" WHERE _id = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await
}

async fn activities(
    pool: &PgPool,
    id: Uuid,
) -> Result<Vec<(String, Option<String>, Option<String>)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "activityType", "deliveryStatus", "dedupKey" FROM "EnterpriseLicenseActivity"
           WHERE "enterpriseLicenseId" = $1 ORDER BY "createdAt" ASC"#,
    )
    .bind(id)
    .fetch_all(pool)
    .await
}

#[tokio::test]
async fn a_new_license_sends_each_contact_their_license_email_once() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = now_in_micros();
    let expires = now + ChronoDuration::days(365);
    let license = insert_license(
        &pool,
        "Acme",
        expires,
        true,
        None,
        Some("Owner@Acme.test"),
        Some("ops@acme.test, not-an-email"),
        Some(50),
    )
    .await?;
    let store = store(&pool);
    let mailbox = Mailbox::default();
    let run = store
        .process_pending_customer_emails_with_mailer(Some(&mailbox), URL, now)
        .await?;
    assert_eq!(run.sent, 1);
    let sent = mailbox.take();
    assert_eq!(
        sent.iter().map(|s| s.to.as_str()).collect::<Vec<_>>(),
        vec!["owner@acme.test", "ops@acme.test"]
    );
    let first = &sent[0];
    assert_eq!(first.template, "EnterpriseLicenseReady.hbs");
    assert_eq!(
        first.subject,
        "Your OneUptime Enterprise license for Acme is ready"
    );
    assert_eq!(first.vars["companyName"], json!("Acme"));
    assert_eq!(first.vars["licenseType"], json!("Production"));
    assert_eq!(first.vars["userLimit"], json!("50 users"));
    assert_eq!(first.vars["linkValidDays"], json!("14"));
    assert_eq!(
        first.vars["expiresAt"],
        json!(expires.format("%b %-d, %Y").to_string())
    );
    assert_eq!(
        first.vars["requestLinkUrl"],
        json!("https://oneuptime.test/accounts/enterprise-license")
    );
    assert!(first.vars["recipientReason"]
        .as_str()
        .is_some_and(|r| r.contains("you are a contact")));
    let key = first.vars["licenseKey"].as_str().ok_or("masked key")?;
    assert!(key.contains("••••") && !key.contains(&license.simple().to_string()));
    // Each contact a link of their own.
    let links: Vec<&str> = sent
        .iter()
        .filter_map(|s| s.vars["licensePageUrl"].as_str())
        .collect();
    assert_eq!(links.len(), 2);
    assert_ne!(links[0], links[1]);
    assert!(links[0].starts_with("https://oneuptime.test/accounts/enterprise-license/"));

    assert_eq!(told(&pool, license).await?, (false, Some(expires)));
    let recorded = activities(&pool, license).await?;
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].0, "LicenseEmail");
    assert_eq!(recorded[0].1.as_deref(), Some("Sent"));
    assert_eq!(
        recorded[0].2.as_deref(),
        Some(customer_license_email_dedup_key(false, expires, now).as_str())
    );

    // Told: the next runs send nothing.
    store
        .process_pending_customer_emails_with_mailer(Some(&mailbox), URL, now)
        .await?;
    assert!(mailbox.take().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_renewal_tells_the_contacts_and_the_installations_master_admins() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = now_in_micros();
    let old = now + ChronoDuration::days(10);
    let renewed = old + ChronoDuration::days(365);
    let license = insert_license(
        &pool,
        "Acme",
        renewed,
        false,
        Some(old),
        Some("owner@acme.test"),
        None,
        None,
    )
    .await?;
    insert_instance(
        &pool,
        license,
        3,
        &["Admin@Acme.test", "owner@acme.test"],
        now,
    )
    .await?;
    let mailbox = Mailbox::default();
    store(&pool)
        .process_pending_customer_emails_with_mailer(Some(&mailbox), URL, now)
        .await?;
    let sent = mailbox.take();
    assert_eq!(
        sent.iter().map(|s| s.to.as_str()).collect::<Vec<_>>(),
        vec!["owner@acme.test", "admin@acme.test"]
    );
    for email in &sent {
        assert_eq!(email.template, "EnterpriseLicenseRenewed.hbs");
        assert_eq!(
            email.subject,
            format!(
                "Your OneUptime Enterprise license for Acme is renewed until {}",
                renewed.format("%b %-d, %Y")
            )
        );
        assert_eq!(email.vars["userLimit"], json!("No limit"));
    }
    // The contact gets the license page; the master admin runs an installation and gets none.
    assert!(sent[0].vars.contains_key("licensePageUrl"));
    assert!(!sent[1].vars.contains_key("licensePageUrl"));
    assert!(sent[1].vars["recipientReason"]
        .as_str()
        .is_some_and(|r| r.contains("master admin")));
    assert_eq!(told(&pool, license).await?, (false, Some(renewed)));
    Ok(())
}

#[tokio::test]
async fn a_refused_email_is_tried_a_quarter_hour_later_four_times_at_most() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    // At the start of a quarter hour, so a run thirty seconds later falls in the same one.
    let start = DateTime::<Utc>::from_timestamp_millis(
        Utc::now().timestamp_millis() / 900_000 * 900_000 + 60_000,
    )
    .ok_or("a time")?;
    let expires = start + ChronoDuration::days(365);
    let license = insert_license(
        &pool,
        "Acme",
        expires,
        true,
        None,
        Some("owner@acme.test"),
        None,
        None,
    )
    .await?;
    let store = store(&pool);
    let mailbox = Mailbox::default();
    *mailbox.refuse.lock() = true;
    for attempt in 0..MAX_LICENSE_EMAIL_ATTEMPTS {
        let at = start + ChronoDuration::minutes(15 * attempt);
        store
            .process_pending_customer_emails_with_mailer(Some(&mailbox), URL, at)
            .await?;
        // A second run in the same quarter hour does not send it again.
        store
            .process_pending_customer_emails_with_mailer(
                Some(&mailbox),
                URL,
                at + ChronoDuration::seconds(30),
            )
            .await?;
        let failed = activities(&pool, license)
            .await?
            .iter()
            .filter(|a| a.1.as_deref() == Some("Failed"))
            .count();
        assert_eq!(failed as i64, attempt + 1);
        let (pending, _) = told(&pool, license).await?;
        assert_eq!(
            pending,
            attempt + 1 < MAX_LICENSE_EMAIL_ATTEMPTS,
            "waits until it failed four times"
        );
    }
    // After the fourth failure it is no longer waited for.
    store
        .process_pending_customer_emails_with_mailer(
            Some(&mailbox),
            URL,
            start + ChronoDuration::hours(3),
        )
        .await?;
    assert_eq!(
        activities(&pool, license).await?.len() as i64,
        MAX_LICENSE_EMAIL_ATTEMPTS
    );
    Ok(())
}

#[tokio::test]
async fn a_renewal_or_a_user_limit_email_nobody_got_is_not_counted_as_sent() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = now_in_micros();
    let old = now + ChronoDuration::days(60);
    let renewed = old + ChronoDuration::days(365);
    // An evaluation license with no company name yet.
    let license = insert_license(
        &pool,
        " ",
        renewed,
        false,
        Some(old),
        Some("owner@acme.test"),
        None,
        Some(5),
    )
    .await?;
    sqlx::query(r#"UPDATE "EnterpriseLicense" SET "isEvaluationLicense" = true WHERE _id = $1"#)
        .bind(license)
        .execute(&pool)
        .await?;
    // Two installations with a master admin in common, and an address that is none.
    let admins = ["admin@acme.test", "not an address"];
    insert_instance(&pool, license, 4, &admins, now).await?;
    insert_instance(&pool, license, 4, &["Admin@acme.test "], now).await?;
    let store = store(&pool);
    let mailbox = Mailbox::default();
    *mailbox.refuse.lock() = true;

    let run = store
        .process_pending_customer_emails_with_mailer(Some(&mailbox), URL, now)
        .await?;
    assert_eq!((run.sent, run.undelivered), (0, 1));
    let reminders = store
        .process_expiry_reminders_with_mailer(Some(&mailbox), URL, now)
        .await?;
    assert_eq!(reminders.user_limit_emails, 0);
    let recorded: Vec<(String, Option<String>)> = activities(&pool, license)
        .await?
        .into_iter()
        .map(|(activity, delivery, _)| (activity, delivery))
        .collect();
    assert_eq!(
        recorded,
        vec![
            (
                ACTIVITY_RENEWAL_EMAIL.to_string(),
                Some("Failed".to_string())
            ),
            (
                ACTIVITY_USER_LIMIT_EMAIL.to_string(),
                Some("Failed".to_string())
            ),
        ]
    );
    // The customer still does not know of the renewal.
    assert_eq!(told(&pool, license).await?, (false, Some(old)));

    // A quarter of an hour later the mail service takes it.
    *mailbox.refuse.lock() = false;
    let run = store
        .process_pending_customer_emails_with_mailer(
            Some(&mailbox),
            URL,
            now + ChronoDuration::minutes(15),
        )
        .await?;
    assert_eq!((run.sent, run.undelivered), (1, 0));
    let sent = mailbox.take();
    assert_eq!(
        sent.iter().map(|s| s.to.as_str()).collect::<Vec<_>>(),
        vec!["owner@acme.test", "admin@acme.test"]
    );
    assert!(sent[0]
        .subject
        .starts_with("Your OneUptime Enterprise license for your company is renewed until "));
    assert_eq!(sent[0].vars["licenseType"], json!("Evaluation"));
    assert_eq!(told(&pool, license).await?, (false, Some(renewed)));
    Ok(())
}

#[tokio::test]
async fn licenses_the_job_has_not_seen_start_from_their_expiry_without_an_email() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = now_in_micros();
    let unseen_expiry = now + ChronoDuration::days(100);
    let unseen = insert_license(
        &pool,
        "Unseen",
        unseen_expiry,
        false,
        None,
        Some("a@unseen.test"),
        None,
        None,
    )
    .await?;
    let corrected_expiry = now + ChronoDuration::days(50);
    let corrected = insert_license(
        &pool,
        "Corrected",
        corrected_expiry,
        false,
        Some(corrected_expiry + ChronoDuration::hours(5)),
        Some("a@corrected.test"),
        None,
        None,
    )
    .await?;
    let waiting = insert_license(
        &pool,
        "NoContact",
        now + ChronoDuration::days(30),
        true,
        None,
        None,
        None,
        None,
    )
    .await?;
    let mailbox = Mailbox::default();
    let run = store(&pool)
        .process_pending_customer_emails_with_mailer(Some(&mailbox), URL, now)
        .await?;
    assert!(mailbox.take().is_empty());
    assert_eq!((run.sent, run.waiting, run.started), (0, 1, 2));
    assert_eq!(told(&pool, unseen).await?, (false, Some(unseen_expiry)));
    assert_eq!(
        told(&pool, corrected).await?,
        (false, Some(corrected_expiry))
    );
    assert_eq!(told(&pool, waiting).await?, (true, None));
    // Without billing (a self-hosted installation, whose license table is empty) nothing runs.
    let self_hosted = PgLicenseStore::from_env(pool.clone(), &EnvSource::new());
    assert_eq!(
        self_hosted.process_pending_customer_emails(now).await?.sent,
        0
    );
    assert_eq!(
        self_hosted
            .process_expiry_reminders(now)
            .await?
            .expiry_reminders,
        0
    );
    // On OneUptime Cloud the job runs with the store's own mailer: none here, so the license
    // still waiting for a contact waits on.
    let cloud = store(&pool).process_pending_customer_emails(now).await?;
    assert_eq!(cloud.waiting, 1);
    Ok(())
}

#[test]
fn what_a_license_needs_is_decided_as_node_decided_it() {
    let now = now_in_micros();
    let day = ChronoDuration::days(1);
    use CustomerLicenseEmailAction::*;
    assert_eq!(
        decide_customer_license_email(true, None, now, 1),
        SendLicenseEmail
    );
    assert_eq!(
        decide_customer_license_email(true, None, now, 0),
        WaitForContacts
    );
    assert_eq!(
        decide_customer_license_email(false, None, now, 1),
        StartFromExpiry
    );
    assert_eq!(
        decide_customer_license_email(false, Some(now - day - ChronoDuration::seconds(1)), now, 1),
        SendRenewalEmail
    );
    assert_eq!(
        decide_customer_license_email(false, Some(now - day), now, 1),
        MoveToExpiry
    );
    assert_eq!(
        decide_customer_license_email(false, Some(now + day), now, 1),
        MoveToExpiry
    );
    assert_eq!(
        decide_customer_license_email(false, Some(now), now, 1),
        Nothing
    );
}

#[tokio::test]
async fn a_license_over_its_user_limit_emails_everyone_at_most_once_a_week() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = now_in_micros();
    let license = insert_license(
        &pool,
        "Acme",
        now + ChronoDuration::days(300),
        false,
        Some(now + ChronoDuration::days(300)),
        Some("owner@acme.test"),
        None,
        Some(5),
    )
    .await?;
    insert_instance(&pool, license, 8, &["admin@acme.test"], now).await?;
    // One that was taken down months ago: its users are not counted, so neither is it.
    insert_instance(&pool, license, 3, &[], now - ChronoDuration::days(200)).await?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (_id, version, "enterpriseLicenseNotificationEmail")
           VALUES ($1, 1, 'licenses@oneuptime.test')
           ON CONFLICT (_id) DO UPDATE SET "enterpriseLicenseNotificationEmail" = EXCLUDED."enterpriseLicenseNotificationEmail""#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    let store = store(&pool);
    let mailbox = Mailbox::default();
    let run = store
        .process_expiry_reminders_with_mailer(Some(&mailbox), URL, now)
        .await?;
    assert_eq!(run.user_limit_emails, 1);
    let sent = mailbox.take();
    assert_eq!(
        sent.iter().map(|s| s.to.as_str()).collect::<Vec<_>>(),
        vec![
            "owner@acme.test",
            "admin@acme.test",
            "licenses@oneuptime.test"
        ]
    );
    for email in &sent {
        assert_eq!(email.template, "EnterpriseLicenseUserLimitBreach.hbs");
        assert_eq!(
            email.subject,
            "[Action Required] OneUptime Enterprise license for Acme is over its user limit"
        );
        assert_eq!(email.vars["userLimit"], json!("5"));
        assert_eq!(email.vars["currentUserCount"], json!("8"));
        assert_eq!(email.vars["usersOverLimit"], json!("3"));
        assert_eq!(email.vars["instanceCount"], json!("1"));
    }
    assert!(sent[2].vars["recipientReason"]
        .as_str()
        .is_some_and(|r| r.contains("gets OneUptime's Enterprise license notifications")));

    // The next days of the week: nothing; a week (less half a day) later: again.
    for days in 1..=6 {
        store
            .process_expiry_reminders_with_mailer(
                Some(&mailbox),
                URL,
                now + ChronoDuration::days(days),
            )
            .await?;
        assert!(mailbox.take().is_empty(), "day {days}");
    }
    // The installation went on reporting every day.
    sqlx::query(
        r#"UPDATE "EnterpriseLicenseInstance" SET "lastReportedAt" = $2
           WHERE "enterpriseLicenseId" = $1 AND "lastReportedAt" = $3"#,
    )
    .bind(license)
    .bind(now + ChronoDuration::days(7) - ChronoDuration::hours(1))
    .bind(now)
    .execute(&pool)
    .await?;
    store
        .process_expiry_reminders_with_mailer(Some(&mailbox), URL, now + ChronoDuration::days(7))
        .await?;
    assert_eq!(mailbox.take().len(), 3);
    let emails = activities(&pool, license)
        .await?
        .into_iter()
        .filter(|a| a.0 == ACTIVITY_USER_LIMIT_EMAIL)
        .count();
    assert_eq!(emails, 2);
    Ok(())
}

/// What stops with the license, in the reminder's order: the feature, what the reminder calls
/// it, and how the guide begins to say so (`self-hosted/enterprise.md`).
const STOPS_WITH_THE_LICENSE: [(EnterpriseFeature, &str, &str); 8] = [
    (
        EnterpriseFeature::CustomNotificationChannels,
        "Custom channels",
        "Custom channels stop.",
    ),
    (
        EnterpriseFeature::Backups,
        "Scheduled backups",
        "Scheduled backups and restore drills stop.",
    ),
    (
        EnterpriseFeature::Scim,
        "SCIM provisioning",
        "SCIM provisioning stops.",
    ),
    (
        EnterpriseFeature::AuditLogs,
        "Audit logging",
        "Audit logging stops recording.",
    ),
    (
        EnterpriseFeature::InstanceHealth,
        "PostgreSQL and Valkey health alerts",
        "PostgreSQL and Valkey health alerts stop.",
    ),
    (
        EnterpriseFeature::TelemetryRetention,
        "Retention overrides",
        "Retention overrides stop applying.",
    ),
    (
        EnterpriseFeature::StatusPageBranding,
        "Hiding \"Powered by OneUptime\"",
        "Status pages show Powered by OneUptime again.",
    ),
    (
        EnterpriseFeature::HelpAndSupport,
        "Help and Support",
        "Help and Support returns to OneUptime's defaults.",
    ),
];

/// What goes on applying without a license, and can only no longer be changed.
const GOES_ON_APPLYING: [EnterpriseFeature; 5] = [
    EnterpriseFeature::TeamCompliance,
    EnterpriseFeature::CustomRoles,
    EnterpriseFeature::IpAllowlists,
    EnterpriseFeature::StatusPageAccessControls,
    EnterpriseFeature::SessionLength,
];

/// A feature added later has to be decided here too: it stops with the license, and the
/// reminder and the guide say so, or it goes on applying.
#[test]
fn every_enterprise_feature_either_stops_with_the_license_or_goes_on_applying() -> TestResult {
    let every: BTreeSet<&str> = EnterpriseFeature::EACH
        .into_iter()
        .map(EnterpriseFeature::as_str)
        .collect();
    let the_frontends: BTreeSet<&str> =
        include_str!("../../../../packages/Common/Types/EnterpriseLicense/EnterpriseFeature.ts")
            .lines()
            .filter_map(|line| line.split_once(" = \"")?.1.strip_suffix("\","))
            .collect();
    assert_eq!(every, the_frontends);
    for feature in EnterpriseFeature::EACH {
        let stops = STOPS_WITH_THE_LICENSE
            .iter()
            .any(|(stops, ..)| *stops == feature);
        assert_ne!(stops, GOES_ON_APPLYING.contains(&feature), "{feature:?}");
    }

    // The guide lists the same, no more and no less.
    let guide = include_str!(
        "../../../../packages/App/FeatureSet/Docs/Content/en/self-hosted/enterprise.md"
    );
    let (_, list) = guide
        .split_once("What stops when a license lapses:")
        .ok_or("the guide's list")?;
    let (list, _) = list
        .split_once("What does **not** stop:")
        .ok_or("the list's end")?;
    let bullets: BTreeSet<&str> = list
        .lines()
        .filter_map(|line| Some(line.strip_prefix("- **")?.split_once("**")?.0))
        .collect();
    assert_eq!(
        bullets,
        BTreeSet::from(STOPS_WITH_THE_LICENSE.map(|(_, _, says)| says))
    );
    Ok(())
}

#[tokio::test]
async fn an_expiry_reminder_says_what_happens_and_goes_once() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    // The job runs in the morning, and a license runs out at midnight: the one-week reminder
    // came due eight hours ago.
    let now: DateTime<Utc> = "2031-03-10T08:00:00Z".parse()?;
    let expires: DateTime<Utc> = "2031-03-17T00:00:00Z".parse()?;
    insert_license(
        &pool,
        "Acme",
        expires,
        false,
        Some(expires),
        Some("owner@acme.test"),
        None,
        None,
    )
    .await?;
    let store = store(&pool);
    let mailbox = Mailbox::default();
    let run = store
        .process_expiry_reminders_with_mailer(Some(&mailbox), URL, now)
        .await?;
    assert_eq!(run.expiry_reminders, 1);
    let sent = mailbox.take();
    assert_eq!(sent.len(), 1);
    let copy = license_expiry_reminder_copy("Acme", expires, now, false);
    assert_eq!(sent[0].subject, copy.subject);
    assert_eq!(
        sent[0].subject,
        "[Reminder] OneUptime Enterprise license for Acme expires in 7 days"
    );
    assert_eq!(sent[0].template, "EnterpriseLicenseExpiryReminder.hbs");
    assert_eq!(sent[0].vars["emailTitle"], json!(copy.email_title));
    assert_eq!(sent[0].vars["expiresAt"], json!("Mar 17, 2031"));
    assert_eq!(sent[0].vars["expiryStatus"], json!("Expires in 7 days"));
    assert!(sent[0].vars["expiryStatusMessage"]
        .as_str()
        .is_some_and(|m| m.contains("30-day grace period")));

    // It names what stops, each with what that means, and calls none of it unaffected.
    let read = render_email_template(&sent[0].template, &Value::Object(sent[0].vars.clone()))?
        .replace("&quot;", "\"");
    let (_, list) = read
        .split_once("Stops on Apr 16, 2031, until a renewed license is activated:")
        .ok_or("the list")?;
    let mut rest = list;
    for (feature, name, _) in STOPS_WITH_THE_LICENSE {
        let (_, after) = rest
            .split_once(&format!(">{name}</p>"))
            .ok_or_else(|| format!("{feature:?} after those before it"))?;
        rest = after;
    }
    assert_eq!(
        list.matches("class=\"st-DetailCard-value\"").count(),
        STOPS_WITH_THE_LICENSE.len()
    );
    for says in [
        "Nobody is paged or notified over one.",
        "No new backup is made, and no restore drill runs.",
        "The enterprise OneUptime Health dashboards and the Query Console are locked.",
        "Monitoring, alerts and incidents are not affected, and people are still paged by email, text message, call, push notification and chat.",
    ] {
        assert!(list.contains(says), "{says}");
    }
    assert_eq!(read.matches("not affected").count(), 1);
    // Once for its stage.
    store
        .process_expiry_reminders_with_mailer(Some(&mailbox), URL, now + ChronoDuration::hours(2))
        .await?;
    assert!(mailbox.take().is_empty());
    Ok(())
}

/// The license server sent the reminder before it was updated: its record is found, and the
/// customer reads it once.
#[tokio::test]
async fn a_reminder_sent_before_an_update_is_not_sent_again() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = now_in_micros();
    let expires = now + ChronoDuration::days(7) - ChronoDuration::hours(1);
    let told = |company: &'static str| {
        insert_license(
            &pool,
            company,
            expires,
            false,
            Some(expires),
            Some("owner@acme.test"),
            None,
            None,
        )
    };
    let (reminded, other) = (told("Acme").await?, told("Globex").await?);
    let as_node_wrote_it = expires.format("ExpiryReminder:OneWeek:%Y-%m-%dT%H:%M:%S%.3fZ");
    sqlx::query(
        r#"INSERT INTO "EnterpriseLicenseActivity"
           (_id, version, "enterpriseLicenseId", "activityType", "reminderStage", "dedupKey",
            recipients, "licenseExpiresAt", "deliveryStatus")
           VALUES ($1, 1, $2, 'ExpiryReminder', 'OneWeek', $3, '["owner@acme.test"]', $4, 'Sent')"#,
    )
    .bind(Uuid::new_v4())
    .bind(reminded)
    .bind(as_node_wrote_it.to_string())
    .bind(expires)
    .execute(&pool)
    .await?;

    let mailbox = Mailbox::default();
    let run = store(&pool)
        .process_expiry_reminders_with_mailer(Some(&mailbox), URL, now)
        .await?;
    assert_eq!(run.expiry_reminders, 1);
    let sent = mailbox.take();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].subject.contains("Globex"), "{}", sent[0].subject);
    assert_eq!(activities(&pool, reminded).await?.len(), 1);
    assert_eq!(activities(&pool, other).await?.len(), 1);
    Ok(())
}

#[test]
fn the_expiry_copy_says_what_happens_before_during_and_after_the_grace_period() -> TestResult {
    let now: DateTime<Utc> = "2031-03-10T08:00:00Z".parse()?;
    let evaluation = license_expiry_reminder_copy("Acme", now + ChronoDuration::days(1), now, true);
    assert_eq!(
        evaluation.subject,
        "[Reminder] OneUptime Enterprise evaluation for Acme ends in 1 day"
    );
    let today = license_expiry_reminder_copy("Acme", now + ChronoDuration::hours(3), now, false);
    assert_eq!(today.expiry_status, "Expires today");
    // Sixteen hours are left, and the day beside it is tomorrow's.
    let midnight = "2031-03-11T00:00:00Z".parse()?;
    let tomorrow = license_expiry_reminder_copy("Acme", midnight, now, false);
    assert_eq!(tomorrow.expiry_status, "Expires in 1 day");
    let expired = license_expiry_reminder_copy("Acme", now - ChronoDuration::days(3), now, false);
    assert_eq!(
        expired.subject,
        "[Action Required] OneUptime Enterprise license for Acme has expired"
    );
    assert_eq!(expired.expiry_status, "Expired 3 days ago");
    assert!(expired.expiry_status_message.contains("stays on until"));
    let lapsed = license_expiry_reminder_copy("Acme", now - ChronoDuration::days(40), now, false);
    assert!(lapsed.expiry_status_message.contains("have stopped"));
    let just = license_expiry_reminder_copy("Acme", now, now, false);
    assert_eq!(just.expiry_status, "Expired today");

    // Each says in short what stops, and since when or from when.
    for (copy, when) in [
        (evaluation, "Stops on Apr 10, 2031"),
        (today, "Stops on Apr 9, 2031"),
        (tomorrow, "Stops on Apr 10, 2031"),
        (expired, "Stops on Apr 6, 2031"),
        (lapsed, "Stopped since Feb 28, 2031"),
        (just, "Stops on Apr 9, 2031"),
    ] {
        assert!(
            copy.expiry_status_message.contains(
                "pages over custom channels, scheduled backups, SCIM provisioning, audit logging and more"
            ),
            "{}",
            copy.expiry_status_message
        );
        assert_eq!(
            copy.what_stops_when,
            format!("{when}, until a renewed license is activated:")
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_license_an_error_stops_is_left_to_the_next_run_and_the_others_go_on() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = now_in_micros();
    insert_license(
        &pool,
        "Acme",
        now + ChronoDuration::days(7) + ChronoDuration::hours(1),
        true,
        None,
        Some("owner@acme.test"),
        None,
        Some(1),
    )
    .await?;
    let store = store(&pool);
    let mailbox = Mailbox::default();
    // The license page's links cannot be written, nor the installations read.
    sqlx::query(
        r#"ALTER TABLE "EnterpriseLicenseAccessLink" RENAME TO "EnterpriseLicenseAccessLinkAway""#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"ALTER TABLE "EnterpriseLicenseInstance" RENAME TO "EnterpriseLicenseInstanceAway""#,
    )
    .execute(&pool)
    .await?;
    let customer = store
        .process_pending_customer_emails_with_mailer(Some(&mailbox), URL, now)
        .await?;
    assert_eq!(customer.failed, 1);
    let notifications = store
        .process_expiry_reminders_with_mailer(Some(&mailbox), URL, now)
        .await?;
    assert_eq!(notifications.failed, 1);
    assert!(mailbox.take().is_empty());
    Ok(())
}
