//! The email store over a fresh database holding the Node release's schema
//! (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES` is set):
//! the server's saved settings read back decrypted, an email's logs written as Node's
//! services write them, and a page's send result written only while it still says
//! Sending.

use ou_db_pg::testing::ToldWorkflows;
use ou_db_pg::{find_table, DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::email_log::{
    server_email_log_row, EmailAbout, EmailLogRow, MailStatus, ServerEmailLogFacts,
};
use ou_notifications::email_settings::{project_smtp_config_to_email_server, MailTransportType};
use ou_notifications::email_store::{
    EmailStore, PgEmailStore, GLOBAL_CONFIG_ID, STUCK_NOTIFICATION_STATUS_MESSAGE,
};
use ou_notifications::notification_records::NotificationRecords;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const USER: &str = "22222222-2222-4222-8222-222222222222";
const SENDING: &str = "33333333-3333-4333-8333-333333333333";
const STUCK: &str = "44444444-4444-4444-8444-444444444444";
const FAILED: &str = "55555555-5555-4555-8555-555555555555";
const BLANK: &str = "66666666-6666-4666-8666-666666666666";
const RACED: &str = "77777777-7777-4777-8777-777777777777";
const NOWHERE: &str = "88888888-8888-4888-8888-888888888888";

/// A secret built at run time, so that no scanner reads it as a real one.
fn made_up_secret(name: &str) -> String {
    format!("{name}-{}", "made-up-for-a-test")
}

fn service(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: made_up_secret("encryption"),
            ..PgServiceConfig::default()
        },
    ))
}

async fn execute(pool: &PgPool, statements: &[String]) -> Result<(), sqlx::Error> {
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(pool)
            .await?;
    }
    Ok(())
}

async fn text(pool: &PgPool, sql: &str) -> Result<Option<String>, sqlx::Error> {
    let (value,): (Option<String>,) = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .fetch_one(pool)
        .await?;
    Ok(value)
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

#[tokio::test]
async fn the_saved_settings_and_an_emails_logs_are_read_and_written_as_nodes() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    execute(
        &pool,
        &[format!(
            "INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"
        )],
    )
    .await?;
    let service = service(&pool);
    let store = PgEmailStore::new(service.clone());
    assert!(format!("{store:?}").contains("PgEmailStore"));

    // The release's migrations save the server's row: it reads as they left it.
    let seeded = store
        .saved_server_email_settings()
        .await?
        .ok_or("no seeded settings")?;
    assert_eq!(seeded.email_server_type.as_deref(), Some("Custom SMTP"));

    // Saved settings read back with their secrets decrypted, which are kept encrypted.
    let api_key = made_up_secret("sendgrid");
    let table = find_table("GlobalConfig").ok_or("no GlobalConfig table")?;
    let written = service
        .update_one_by(
            table,
            object(json!({ "_id": GLOBAL_CONFIG_ID })),
            object(json!({
                "emailServerType": "Sendgrid",
                "sendgridApiKey": api_key,
                "sendgridFromEmail": "noreply@example.com",
                "sendgridFromName": "Acme",
                "smtpPort": 587,
                "isSMTPSecure": true,
            })),
            &InteractionProps::root(),
        )
        .await?;
    assert_eq!(written, 1);
    let saved = store
        .saved_server_email_settings()
        .await?
        .ok_or("no saved settings")?;
    assert_eq!(saved.email_server_type.as_deref(), Some("Sendgrid"));
    assert_eq!(saved.sendgrid_api_key.as_deref(), Some(api_key.as_str()));
    assert_eq!(
        saved.sendgrid_from_email.as_deref(),
        Some("noreply@example.com")
    );
    assert_eq!(saved.smtp_port, Some(587));
    assert_eq!(saved.is_smtp_secure, Some(true));
    assert_eq!(saved.smtp_host, None);
    let stored = text(
        &pool,
        &format!(
            "SELECT \"sendgridApiKey\" FROM \"GlobalConfig\" WHERE _id = '{GLOBAL_CONFIG_ID}'"
        ),
    )
    .await?
    .ok_or("no stored key")?;
    assert_ne!(stored, api_key);
    // No row: nothing is saved.
    execute(&pool, &["DELETE FROM \"GlobalConfig\"".to_string()]).await?;
    assert_eq!(store.saved_server_email_settings().await?, None);

    // An email's Email Log row, as EmailLogService.create writes it.
    let mut row = EmailLogRow::new(
        PROJECT,
        "person@example.com",
        "Incident 7 is resolved",
        None,
        Some("IncidentResolved"),
        EmailAbout::default(),
    );
    row.from_email = Some("noreply@example.com".to_string());
    row.status = MailStatus::Success;
    row.status_message = "Email sent successfully.".to_string();
    row.provider_message_id = Some("message-1".to_string());
    let told = ToldWorkflows::install(&pool);
    store.create_email_log(&row).await?;
    // The workflows that wait for it start, though a mail sender's service has no emitter.
    assert_eq!(told.created("EmailLog").len(), 1);
    let (to, subject, status, template, provider): (String, String, String, String, String) =
        sqlx::query_as(
            "SELECT \"toEmail\", subject, status, \"templateType\", \"providerMessageId\" FROM \"EmailLog\"",
        )
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        (to, subject, status, template, provider),
        (
            "person@example.com".to_string(),
            "Incident 7 is resolved".to_string(),
            "Success".to_string(),
            "IncidentResolved".to_string(),
            "message-1".to_string(),
        )
    );

    // The server's own log, as ServerEmailLogWriter writes it.
    store
        .create_server_email_log(server_email_log_row(&ServerEmailLogFacts {
            is_server_settings: true,
            to_email: "person@example.com".to_string(),
            subject: Some("Reset your password".to_string()),
            template_type: Some("ForgotPassword".to_string()),
            project_id: None,
            is_sent: false,
            status_message: Some("The mail service refused it.".to_string()),
        }))
        .await?;
    let (to, status, message): (String, String, Option<String>) =
        sqlx::query_as("SELECT \"toEmail\", status, \"statusMessage\" FROM \"ServerEmailLog\"")
            .fetch_one(&pool)
            .await?;
    assert_eq!(to, "person@example.com");
    assert_eq!(status, "Error");
    assert_eq!(message.as_deref(), Some("The mail service refused it."));
    Ok(())
}

#[tokio::test]
async fn a_send_result_is_written_only_while_the_page_still_says_sending() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    // The timeline's other rows are not what this is about: its foreign keys go.
    let timeline = |id: &str, status: &str, message: &str| {
        format!(
            "INSERT INTO \"UserOnCallLogTimeline\" (_id, version, \"projectId\", \"userId\", \"userNotificationLogId\", \"onCallDutyPolicyExecutionLogId\", \"onCallDutyPolicyExecutionLogTimelineId\", \"userNotificationEventType\", status, \"statusMessage\") VALUES ('{id}', 1, '{PROJECT}', '{USER}', '{PROJECT}', '{PROJECT}', '{PROJECT}', 'Incident Created', '{status}', '{message}')"
        )
    };
    execute(
        &pool,
        &[
            r#"DO $drop$ DECLARE r record; BEGIN
                FOR r IN SELECT conname FROM pg_constraint
                    WHERE conrelid = '"UserOnCallLogTimeline"'::regclass AND contype = 'f' LOOP
                    EXECUTE format('ALTER TABLE "UserOnCallLogTimeline" DROP CONSTRAINT %I', r.conname);
                END LOOP;
            END $drop$"#
                .to_string(),
            timeline(SENDING, "Sending", "Sending the email."),
            timeline(STUCK, "Error", STUCK_NOTIFICATION_STATUS_MESSAGE),
            timeline(FAILED, "Error", "The mail service refused it."),
            timeline(BLANK, "", ""),
            timeline(RACED, "Sending", "Sending the email."),
            // Every write to RACED lands on a row someone changed meanwhile.
            r#"CREATE FUNCTION ab85_skip_raced() RETURNS trigger AS $skip$
                BEGIN
                    IF OLD._id = '77777777-7777-4777-8777-777777777777' THEN RETURN NULL; END IF;
                    RETURN NEW;
                END $skip$ LANGUAGE plpgsql"#
                .to_string(),
            "CREATE TRIGGER ab85_skip_raced BEFORE UPDATE ON \"UserOnCallLogTimeline\" FOR EACH ROW EXECUTE FUNCTION ab85_skip_raced()".to_string(),
        ],
    )
    .await?;
    let store = PgEmailStore::new(service(&pool));
    let status_of = |id: &str| {
        format!("SELECT status || ' / ' || \"statusMessage\" FROM \"UserOnCallLogTimeline\" WHERE _id = '{id}'")
    };

    // Over Sending: written, its message cut to the column's 500 characters.
    let long = "x".repeat(600);
    assert!(store.record_send_result(SENDING, true, &long).await?);
    assert_eq!(
        text(&pool, &status_of(SENDING)).await?,
        Some(format!("Sent / {}", "x".repeat(500)))
    );
    // Once it says Sent, a late result leaves it.
    assert!(
        !store
            .record_send_result(SENDING, false, "Too late.")
            .await?
    );

    // Over the stuck check's verdict: written.
    assert!(store.record_send_result(STUCK, false, "Refused.").await?);
    assert_eq!(
        text(&pool, &status_of(STUCK)).await?,
        Some("Error / Refused.".to_string())
    );

    // Over another error, a blank status, or no row at all: left.
    assert!(!store.record_send_result(FAILED, true, "Sent.").await?);
    assert!(!store.record_send_result(BLANK, true, "Sent.").await?);
    assert!(!store.record_send_result(NOWHERE, true, "Sent.").await?);

    // A row that changes under every try is left after three.
    assert!(!store.record_send_result(RACED, true, "Sent.").await?);
    assert_eq!(
        text(&pool, &status_of(RACED)).await?,
        Some("Sending / Sending the email.".to_string())
    );

    // An id that is no ObjectID is refused.
    let refused = store.record_send_result("not-an-id", true, "Sent.").await;
    assert!(matches!(refused, Err(DbError::BadData(_))), "{refused:?}");
    Ok(())
}

/// Whether a master admin blocked a project, read as Node's `isProjectBlocked` reads it:
/// a deleted project, or one not there, is not blocked.
#[tokio::test]
async fn whether_a_project_is_blocked_is_read_as_node_reads_it() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let blocked = "aaaaaaaa-0000-4000-8000-000000000001";
    let open = "aaaaaaaa-0000-4000-8000-000000000002";
    let deleted = "aaaaaaaa-0000-4000-8000-000000000003";
    execute(
        &pool,
        &[
            format!("INSERT INTO \"Project\" (_id, version, name, slug, \"isBlocked\") VALUES ('{blocked}', 1, 'Blocked', 'blocked', true)"),
            format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{open}', 1, 'Open', 'open')"),
            format!("INSERT INTO \"Project\" (_id, version, name, slug, \"isBlocked\", \"deletedAt\") VALUES ('{deleted}', 1, 'Deleted', 'deleted', true, now())"),
        ],
    )
    .await?;
    let store = PgEmailStore::new(service(&pool));
    assert!(store.is_project_blocked(blocked).await?);
    assert!(store.is_project_blocked(&blocked.to_uppercase()).await?);
    assert!(!store.is_project_blocked(open).await?);
    assert!(!store.is_project_blocked(deleted).await?);
    assert!(!store.is_project_blocked(NOWHERE).await?);
    // Not an id: the read fails, which the check reads as not blocked.
    let refused = store
        .is_project_blocked("project-7")
        .await
        .err()
        .ok_or("read")?;
    assert_eq!(
        refused.to_string(),
        "Invalid id project-7: it is not an ObjectID."
    );
    Ok(())
}

/// Live PostgreSQL test for `#14106`: encrypted `ProjectSMTPConfig` rows across
/// Custom SMTP, SendGrid, Amazon SES, Mailgun, Postmark, and Resend are stored
/// encrypted in Postgres, decrypted by `PgEmailStore::project_smtp_config`, and
/// mapped cleanly by `project_smtp_config_to_email_server`.
#[tokio::test]
async fn project_smtp_config_reads_and_decrypts_every_provider_from_postgres() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    execute(
        &pool,
        &[format!(
            "INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"
        )],
    )
    .await?;

    let svc = service(&pool);
    let store = PgEmailStore::new(svc.clone());
    let table = find_table("ProjectSMTPConfig").ok_or("no ProjectSMTPConfig table")?;

    let smtp_pass = made_up_secret("proj-smtp-pass");
    let sg_key = made_up_secret("proj-sendgrid-key");
    let mg_key = made_up_secret("proj-mailgun-key");
    let pm_tok = made_up_secret("proj-postmark-tok");
    let rs_key = made_up_secret("proj-resend-key");
    let ses_secret = made_up_secret("proj-ses-secret");

    // 1. Custom SMTP
    let smtp_created = svc
        .create(
            table,
            object(json!({
                "projectId": PROJECT,
                "name": "Project SMTP",
                "transportType": "SMTP",
                "hostname": "smtp.acme.example",
                "port": 587,
                "username": "mailer",
                "password": smtp_pass,
                "fromEmail": "alerts@acme.example",
                "fromName": "Acme Alerts",
                "secure": true,
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let smtp_id = smtp_created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing smtp config id")?;

    // Raw DB column is encrypted (not plaintext).
    let raw_pw = text(
        &pool,
        &format!("SELECT \"password\" FROM \"ProjectSMTPConfig\" WHERE _id = '{smtp_id}'"),
    )
    .await?
    .ok_or("missing stored password")?;
    assert_ne!(raw_pw, smtp_pass);

    // Decrypted read maps to MailTransportType::Smtp with plaintext password.
    let smtp_row = store
        .project_smtp_config(smtp_id)
        .await?
        .ok_or("missing smtp row")?;
    let smtp_server = project_smtp_config_to_email_server(&smtp_row)?;
    assert_eq!(smtp_server.transport_type, MailTransportType::Smtp);
    assert_eq!(smtp_server.host.as_deref(), Some("smtp.acme.example"));
    assert_eq!(smtp_server.port, Some(587));
    assert_eq!(smtp_server.password.as_deref(), Some(smtp_pass.as_str()));
    assert_eq!(smtp_server.from_email, "alerts@acme.example");

    // 2. SendGrid
    let sg_created = svc
        .create(
            table,
            object(json!({
                "projectId": PROJECT,
                "name": "Project SendGrid",
                "transportType": "SendGrid",
                "sendgridApiKey": sg_key,
                "fromEmail": "sg@acme.example",
                "fromName": "Acme SG",
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let sg_id = sg_created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing sg id")?;
    let sg_row = store
        .project_smtp_config(sg_id)
        .await?
        .ok_or("missing sg row")?;
    let sg_server = project_smtp_config_to_email_server(&sg_row)?;
    assert_eq!(sg_server.transport_type, MailTransportType::SendGrid);
    assert_eq!(sg_server.api_key.as_deref(), Some(sg_key.as_str()));

    // 3. Mailgun
    let mg_created = svc
        .create(
            table,
            object(json!({
                "projectId": PROJECT,
                "name": "Project Mailgun",
                "transportType": "Mailgun",
                "mailgunApiKey": mg_key,
                "mailgunDomain": "mg.acme.example",
                "mailgunRegion": "eu",
                "fromEmail": "mg@acme.example",
                "fromName": "Acme MG",
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let mg_id = mg_created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing mg id")?;
    let mg_row = store
        .project_smtp_config(mg_id)
        .await?
        .ok_or("missing mg row")?;
    let mg_server = project_smtp_config_to_email_server(&mg_row)?;
    assert_eq!(mg_server.transport_type, MailTransportType::Mailgun);
    assert_eq!(mg_server.api_key.as_deref(), Some(mg_key.as_str()));
    assert_eq!(mg_server.mailgun_domain.as_deref(), Some("mg.acme.example"));

    // 4. Postmark
    let pm_created = svc
        .create(
            table,
            object(json!({
                "projectId": PROJECT,
                "name": "Project Postmark",
                "transportType": "Postmark",
                "postmarkServerToken": pm_tok,
                "fromEmail": "pm@acme.example",
                "fromName": "Acme PM",
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let pm_id = pm_created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing pm id")?;
    let pm_row = store
        .project_smtp_config(pm_id)
        .await?
        .ok_or("missing pm row")?;
    let pm_server = project_smtp_config_to_email_server(&pm_row)?;
    assert_eq!(pm_server.transport_type, MailTransportType::Postmark);
    assert_eq!(pm_server.api_key.as_deref(), Some(pm_tok.as_str()));

    // 5. Resend
    let rs_created = svc
        .create(
            table,
            object(json!({
                "projectId": PROJECT,
                "name": "Project Resend",
                "transportType": "Resend",
                "resendApiKey": rs_key,
                "fromEmail": "rs@acme.example",
                "fromName": "Acme RS",
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let rs_id = rs_created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing rs id")?;
    let rs_row = store
        .project_smtp_config(rs_id)
        .await?
        .ok_or("missing rs row")?;
    let rs_server = project_smtp_config_to_email_server(&rs_row)?;
    assert_eq!(rs_server.transport_type, MailTransportType::Resend);
    assert_eq!(rs_server.api_key.as_deref(), Some(rs_key.as_str()));

    // 6. Amazon SES (access keys)
    let ses_created = svc
        .create(
            table,
            object(json!({
                "projectId": PROJECT,
                "name": "Project SES",
                "transportType": "Amazon SES",
                "amazonSesAccessKeyId": "AKIAEXAMPLE123",
                "amazonSesSecretAccessKey": ses_secret,
                "amazonSesRegion": "us-west-2",
                "fromEmail": "ses@acme.example",
                "fromName": "Acme SES",
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let ses_id = ses_created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing ses id")?;
    let ses_row = store
        .project_smtp_config(ses_id)
        .await?
        .ok_or("missing ses row")?;
    let ses_server = project_smtp_config_to_email_server(&ses_row)?;
    assert_eq!(ses_server.transport_type, MailTransportType::AmazonSes);
    assert_eq!(ses_server.aws_region.as_deref(), Some("us-west-2"));
    assert_eq!(
        ses_server.aws_access_key_id.as_deref(),
        Some("AKIAEXAMPLE123")
    );
    assert_eq!(
        ses_server.aws_secret_access_key.as_deref(),
        Some(ses_secret.as_str())
    );

    assert_eq!(store.project_smtp_config(NOWHERE).await?, None);
    Ok(())
}
