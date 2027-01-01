//! THE CREDENTIALS THE UPGRADE LEFT AS WRITTEN, ENCRYPTED A DAY LATER (Node's
//! `CredentialsAtRest`, `EncryptColumnInPlace` and `MaskWebhookAddressesInLogs`, #9266).
//!
//! A project's mail, chat and webhook credentials, the webhook addresses, the SNMP credentials,
//! the certificate keys, the server's own credentials and the Twilio tokens are each kept
//! encrypted at rest: the service encrypts them on every write and decrypts them on every read,
//! and hands back a value stored before as it is. The values stored before are encrypted in
//! place - but not at the upgrade. A server of the release before, still running while an
//! upgrade rolls out, reads each column as it is stored: it would sign in to the mail server,
//! post to a webhook, or hand a probe its community string, with a ciphertext. A page sent so is
//! lost.
//!
//! So each group of them has a data migration that changed nothing at the upgrade
//! ([`CredentialsAtRestGroup::migration`]), and when it ran starts the wait. A day later
//! ([`SETTLE_PERIOD`]), long past any rolling upgrade, `CredentialsAtRest:EncryptInPlace`
//! encrypts each value still stored as written, those that server saved meanwhile too. Once a
//! pass over a group finds nothing left, it records the group's marker ([`protected_marker`]),
//! and does nothing for it again. A new installation's migrations are recorded as it is made,
//! so its passes come a day later, and find nothing.
//!
//! The webhook logs were masked at the upgrade, which no server of the release before minds: it
//! only shows them. What it logged meanwhile is masked by their group's pass over the rows
//! logged since.
//!
//! One group is no credential: an earlier build of this server kept the email that started a
//! workflow's run as it came (#18672). Only the runs of workflows that emails start are looked at,
//! as a server may keep millions of others.
//!
//! How a value is encrypted in place:
//!
//! - A page at a time, in raw SQL, deleted rows included: a key a row kept is a key whether the
//!   row is deleted or not.
//! - Each is written only while the row still holds the value read, so a value replaced
//!   meanwhile stays as its write stored it, and two runs at once encrypt it once.
//! - A value that is our ciphertext is never encrypted again. In a JSON column the fields it
//!   keeps encrypted are, and its shape stays (`ou_db_pg::encrypted_json`).
//! - A page that cannot be read ends its column's pass, and a row that cannot be read or written
//!   costs the others nothing. Each says so in the log with the row's id, never with the value.
//!
//! Every reader reads the same value before, during and after. Bounded by the run's deadline:
//! what is left waits for the next run.

use ou_runtime::job_failures::one_failed;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_crypto::{encrypt, ENCRYPTED_VALUE_PREFIX};
use ou_db_pg::encrypted_json::{encrypt_json, encrypted_fields, plaintexts_of};
use ou_db_pg::whole_json;
use ou_notifications::webhook_address::{mask_webhook_address, mask_webhook_address_in};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::data_migration_markers::{read_markers, record_marker};
use crate::executors::support::ExecutorDeps;

/// What the job is called, in its log lines and in each group's marker
/// (`CREDENTIALS_AT_REST_JOB_NAME`).
pub const CREDENTIALS_AT_REST_JOB_NAME: &str = "CredentialsAtRest:EncryptInPlace";

/// How long after the upgrade the values are encrypted: long past any rolling upgrade, so no
/// server of the release before can still be reading them (`SETTLE_PERIOD_MS`).
pub const SETTLE_PERIOD: Duration = Duration::from_secs(24 * 60 * 60);

/// Rows read per query: a private key is a few kilobytes (`EncryptColumnInPlace.PAGE_SIZE`).
pub const PAGE_SIZE: usize = 100;

/// Webhook logs read, and written in one statement, per page
/// (`MaskWebhookAddressesInLogs.PAGE_SIZE`).
pub const LOG_PAGE_SIZE: usize = 500;

/// What a page's webhook line says now, with no address (`getSendingWebhookMessage(null)`).
const SENDING_WEBHOOK_MESSAGE: &str = "Sending webhook.";

/// A page's webhook line that names an address, as a PostgreSQL regular expression
/// (`SENDING_LINE_WITH_ADDRESS`).
const SENDING_LINE_WITH_ADDRESS: &str = "^Sending webhook to https?://";

/// One column of one table whose stored values are encrypted in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColumnToEncrypt {
    /// What a row is, for the log: "status page domain".
    pub kind: &'static str,
    /// The table.
    pub table: &'static str,
    /// The column: text encrypted whole, or JSON whose fields are.
    pub column: &'static str,
    /// The rows that are looked at, as a condition in SQL.
    pub of_rows: &'static str,
    /// How many of them are read per query.
    pub page_size: usize,
}

const fn column(kind: &'static str, table: &'static str, column: &'static str) -> ColumnToEncrypt {
    ColumnToEncrypt {
        kind,
        table,
        column,
        of_rows: "TRUE",
        page_size: PAGE_SIZE,
    }
}

/// The emails that runs of workflows started with. One may be a few megabytes.
const EMAILS_OF_RUNS: ColumnToEncrypt = ColumnToEncrypt {
    of_rows: r#""workflowId" IN (SELECT "_id" FROM "Workflow" WHERE "incomingEmailSecretKey" IS NOT NULL)"#,
    page_size: 10,
    ..column("workflow run", "WorkflowLog", "triggerValues")
};

/// What a group's pass goes over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// Credentials, each column encrypted in place.
    Columns(&'static [ColumnToEncrypt]),
    /// The webhook addresses in the notification logs, masked.
    WebhookLogs,
}

/// The values one data migration of the upgrade left as written
/// (`CredentialsAtRestGroup`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CredentialsAtRestGroup {
    /// The data migration recorded at the upgrade: when it ran starts the wait.
    pub migration: &'static str,
    /// What its values are, for the log.
    pub description: &'static str,
    /// Where they are.
    pub kept: Kept,
}

/// Each group, in the order its data migration ran (`CredentialsAtRest.getGroups`).
pub const GROUPS: &[CredentialsAtRestGroup] = &[
    CredentialsAtRestGroup {
        migration: "EncryptProjectCallSMSConfigTwilioAuthToken",
        description: "a project's Twilio auth tokens",
        kept: Kept::Columns(&[column(
            "Twilio config",
            "ProjectCallSMSConfig",
            "twilioAuthToken",
        )]),
    },
    CredentialsAtRestGroup {
        migration: "EncryptGlobalConfigCredentials",
        description: "the server's own SMTP, Twilio, call and SMS gateway, WhatsApp, Telegram, SendGrid and license credentials",
        kept: Kept::Columns(&[
            column("server settings", "GlobalConfig", "smtpPassword"),
            column("server settings", "GlobalConfig", "smtpClientSecret"),
            column("server settings", "GlobalConfig", "twilioAuthToken"),
            column("server settings", "GlobalConfig", "callAndSmsGatewaySecret"),
            column("server settings", "GlobalConfig", "metaWhatsAppAccessToken"),
            column("server settings", "GlobalConfig", "metaWhatsAppAppSecret"),
            column("server settings", "GlobalConfig", "metaWhatsAppWebhookVerifyToken"),
            column("server settings", "GlobalConfig", "telegramBotToken"),
            column("server settings", "GlobalConfig", "telegramWebhookSecretToken"),
            column("server settings", "GlobalConfig", "sendgridApiKey"),
            column("server settings", "GlobalConfig", "enterpriseLicenseKey"),
            column("server settings", "GlobalConfig", "enterpriseLicenseToken"),
        ]),
    },
    CredentialsAtRestGroup {
        migration: "EncryptUploadedCertificateKeys",
        description: "the private keys of uploaded certificates",
        kept: Kept::Columns(&[
            column("status page domain", "StatusPageDomain", "customCertificateKey"),
            column("dashboard domain", "DashboardDomain", "customCertificateKey"),
            column("form domain", "FormDomain", "customCertificateKey"),
        ]),
    },
    CredentialsAtRestGroup {
        migration: "EncryptLetsEncryptKeys",
        description: "the private keys of Let's Encrypt certificates",
        kept: Kept::Columns(&[column(
            "Let's Encrypt certificate",
            "AcmeCertificate",
            "certificateKey",
        )]),
    },
    CredentialsAtRestGroup {
        migration: "EncryptProjectCredentials",
        description: "a project's SMTP passwords and client secrets, chat tokens, code repositories' webhook secrets and webhooks' signing secrets",
        kept: Kept::Columns(&[
            column("SMTP config", "ProjectSMTPConfig", "password"),
            column("SMTP config", "ProjectSMTPConfig", "clientSecret"),
            column("workspace connection", "WorkspaceProjectAuthToken", "authToken"),
            column("workspace account link", "WorkspaceUserAuthToken", "authToken"),
            column("code repository", "CodeRepository", "secretToken"),
            column("webhook notification method", "UserWebhook", "secret"),
        ]),
    },
    CredentialsAtRestGroup {
        migration: "EncryptWebhookAddresses",
        description: "the webhook addresses of status page subscribers, notification methods, OpenStack notices and custom channels",
        kept: Kept::Columns(&[
            column("status page subscriber", "StatusPageSubscriber", "slackIncomingWebhookUrl"),
            column("status page subscriber", "StatusPageSubscriber", "microsoftTeamsIncomingWebhookUrl"),
            column("status page subscriber", "StatusPageSubscriber", "subscriberWebhook"),
            column("webhook notification method", "UserWebhook", "webhookUrl"),
            column("OpenStack project notice", "OpenStackProjectNotice", "webhookUrl"),
            column("OpenStack project notice", "OpenStackProjectNotice", "previewedRecipient"),
            column("custom notification channel", "CustomNotificationChannel", "webhookUrl"),
            column("custom notification channel", "CustomNotificationChannel", "secret"),
        ]),
    },
    CredentialsAtRestGroup {
        migration: "EncryptSnmpCredentials",
        description: "the SNMP credentials of network devices and discovery scans",
        kept: Kept::Columns(&[
            column("network device", "NetworkDevice", "snmpCommunityString"),
            column("network device", "NetworkDevice", "snmpV3AuthKey"),
            column("network device", "NetworkDevice", "snmpV3PrivKey"),
            column("network device", "NetworkDevice", "snmpV3Auth"),
            column("discovery scan", "NetworkDeviceDiscoveryScan", "snmpCommunityString"),
            column("discovery scan", "NetworkDeviceDiscoveryScan", "snmpV3AuthKey"),
            column("discovery scan", "NetworkDeviceDiscoveryScan", "snmpV3PrivKey"),
            column("discovery scan", "NetworkDeviceDiscoveryScan", "snmpConfigs"),
        ]),
    },
    CredentialsAtRestGroup {
        migration: "MaskWebhookAddressesInLogs",
        description: "the webhook addresses in the notification logs",
        kept: Kept::WebhookLogs,
    },
    CredentialsAtRestGroup {
        migration: "Repair:EmailsOfWorkflowRunsAreEncrypted",
        description: "the emails that started the runs of workflows",
        kept: Kept::Columns(&[EMAILS_OF_RUNS]),
    },
    CredentialsAtRestGroup {
        migration: "Repair:UserTotpSecretsAreEncrypted",
        description: "users' TOTP authenticator secrets and setup URLs",
        kept: Kept::Columns(&[
            column("TOTP authenticator", "UserTotpAuth", "twoFactorSecret"),
            column("TOTP authenticator", "UserTotpAuth", "twoFactorOtpUrl"),
        ]),
    },
];

/// Recorded in the `DataMigrations` table once a group's values are all protected:
/// `CredentialsAtRest:EncryptProjectCredentials` (`getProtectedMarkerName`).
pub fn protected_marker(migration: &str) -> String {
    format!("CredentialsAtRest:{migration}")
}

/// The markers only builds of this server before its first release recorded: they encrypted each
/// kind of domain's keys under a marker of its own.
const EARLIER_BUILDS_MARKERS: [&str; 3] = [
    "CredentialsAtRest:EncryptStatusPageUploadedKeys",
    "CredentialsAtRest:EncryptDashboardUploadedKeys",
    "CredentialsAtRest:EncryptFormUploadedKeys",
];

/// The groups those builds recorded as protected without encrypting all of their values: five of
/// the server's credentials, the SNMP credentials inside JSON, and every deleted row's.
const GROUPS_EARLIER_BUILDS_LEFT: [&str; 4] = [
    "CredentialsAtRest:EncryptProjectCallSMSConfigTwilioAuthToken",
    "CredentialsAtRest:EncryptGlobalConfigCredentials",
    "CredentialsAtRest:EncryptLetsEncryptKeys",
    "CredentialsAtRest:EncryptSnmpCredentials",
];

/// Where a run stopped, for one group (`CredentialsAtRestOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialsAtRestOutcome {
    /// Protected already, and recorded so: nothing left to do, ever.
    AlreadyProtected,
    /// Its data migration has not run: the upgrade has not happened.
    NotUpgradedYet,
    /// Within the day after the upgrade: a server of the release before may still be running.
    Waiting,
    /// Every value protected, and recorded so.
    Protected,
    /// Some values protected; the rest wait for the next run.
    NotDoneYet,
}

/// What one pass over a group came to (`CredentialsGroupPass`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GroupPass {
    /// Nothing was left to do, every page was read and every row written.
    is_done: bool,
    /// Values encrypted by this pass.
    written: u64,
}

/// What one pass over one column did (`EncryptColumnPass`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct ColumnPass {
    /// Rows that held a value, or a JSON field, stored as written.
    read: u64,
    /// Rows written back encrypted, each held to the value read.
    written: u64,
    /// Rows that could not be read or written, or pages that could not be read.
    failed: u64,
    /// Whether it stopped at the deadline, with rows left to read.
    is_cut_short: bool,
}

/// One run (`CredentialsAtRest.run`): each group's turn, in order, with where each stopped and
/// how many values it encrypted.
///
/// # Errors
///
/// When the markers cannot be read or written.
pub async fn run(
    pool: &PgPool,
    secret: &str,
    now: DateTime<Utc>,
    deadline: &JobDeadline,
) -> Result<Vec<(&'static str, CredentialsAtRestOutcome, u64)>, HandlerError> {
    forget_what_earlier_builds_recorded(pool).await?;
    let mut runs = Vec::with_capacity(GROUPS.len());
    for group in GROUPS {
        let (outcome, written) = run_group(pool, secret, now, deadline, group).await?;
        runs.push((group.migration, outcome, written));
    }
    Ok(runs)
}

/// One group's turn in a run (`runGroup`).
async fn run_group(
    pool: &PgPool,
    secret: &str,
    now: DateTime<Utc>,
    deadline: &JobDeadline,
    group: &CredentialsAtRestGroup,
) -> Result<(CredentialsAtRestOutcome, u64), HandlerError> {
    let marker = protected_marker(group.migration);
    let names = [marker.clone(), group.migration.to_string()];
    let recorded = read_markers(pool, &names).await.map_err(described)?;
    if recorded.contains_key(&marker) {
        return Ok((CredentialsAtRestOutcome::AlreadyProtected, 0));
    }
    let Some(started_at) = recorded.get(group.migration).copied() else {
        return Ok((CredentialsAtRestOutcome::NotUpgradedYet, 0));
    };
    let has_settled = (now - started_at)
        .to_std()
        .is_ok_and(|waited| waited >= SETTLE_PERIOD);
    if !has_settled {
        return Ok((CredentialsAtRestOutcome::Waiting, 0));
    }
    if deadline.has_passed() {
        return Ok((CredentialsAtRestOutcome::NotDoneYet, 0));
    }
    let pass = match group.kept {
        Kept::Columns(columns) => {
            encrypt_columns(pool, secret, group.migration, columns, deadline).await
        }
        // What was logged since the day before the logs were masked: a server of the release
        // before went on logging addresses whole while the upgrade rolled out, and the mask
        // itself ran a while.
        Kept::WebhookLogs => {
            let since = started_at - SETTLE_PERIOD;
            let are_logs_masked = mask_webhook_logs(pool, Some(since), Some(deadline)).await;
            let are_lines_masked = mask_sending_lines(pool, Some(since), Some(deadline)).await;
            GroupPass {
                is_done: are_logs_masked && are_lines_masked,
                written: 0,
            }
        }
    };
    let description = group.description;
    if !pass.is_done {
        tracing::info!(
            "{CREDENTIALS_AT_REST_JOB_NAME}: {description}: {} encrypted this run; the rest wait for the next run, and keep working meanwhile.",
            pass.written
        );
        return Ok((CredentialsAtRestOutcome::NotDoneYet, pass.written));
    }
    record_marker(pool, &marker, now).await.map_err(described)?;
    tracing::info!(
        "{CREDENTIALS_AT_REST_JOB_NAME}: {description} are now all kept encrypted at rest (#9266)."
    );
    Ok((CredentialsAtRestOutcome::Protected, pass.written))
}

/// Builds of this server before its first release recorded some groups as protected with part of
/// their values left as written: those markers are forgotten, once, so the groups get a pass.
async fn forget_what_earlier_builds_recorded(pool: &PgPool) -> Result<(), HandlerError> {
    let names = |names: &[&str]| names.iter().map(ToString::to_string).collect::<Vec<_>>();
    sqlx::query(
        r#"DELETE FROM "DataMigrations" WHERE "name" = ANY($1::text[] || $2::text[])
           AND EXISTS (SELECT 1 FROM "DataMigrations" WHERE "name" = ANY($1::text[]))"#,
    )
    .bind(names(&EARLIER_BUILDS_MARKERS))
    .bind(names(&GROUPS_EARLIER_BUILDS_LEFT))
    .execute(pool)
    .await
    .map(|_| ())
    .map_err(described)
}

/// A pass over a group of columns (`columnsGroup`). Done once a pass over every column finds
/// nothing left as written, and fails nowhere: the run that encrypts the values is followed by
/// one that finds none, as a row a write was held to may have changed meanwhile.
async fn encrypt_columns(
    pool: &PgPool,
    secret: &str,
    migration: &str,
    columns: &[ColumnToEncrypt],
    deadline: &JobDeadline,
) -> GroupPass {
    let mut group = GroupPass {
        is_done: true,
        written: 0,
    };
    for target in columns {
        let pass = match encrypted_fields(target.table, target.column) {
            Some(fields) => {
                encrypt_json_column(pool, secret, migration, target, fields, deadline).await
            }
            None => encrypt_text_column(pool, secret, migration, target, deadline).await,
        };
        group.written += pass.written;
        if pass.read > 0 || pass.failed > 0 || pass.is_cut_short {
            group.is_done = false;
        }
    }
    group
}

/// One pass over a text column: every value stored as written, encrypted in place
/// (`EncryptColumnInPlace.encrypt`).
async fn encrypt_text_column(
    pool: &PgPool,
    secret: &str,
    migration: &str,
    target: &ColumnToEncrypt,
    deadline: &JobDeadline,
) -> ColumnPass {
    let ColumnToEncrypt {
        table,
        column,
        of_rows,
        page_size,
        ..
    } = *target;
    let select = format!(
        r#"SELECT "_id", "{column}"::text FROM "{table}"
           WHERE {of_rows} AND "{column}" IS NOT NULL AND "{column}" <> ''
             AND "{column}" NOT LIKE $1
             AND ($2::uuid IS NULL OR "_id" > $2) ORDER BY "_id" ASC LIMIT {page_size}"#
    );
    let update =
        format!(r#"UPDATE "{table}" SET "{column}" = $1 WHERE "_id" = $2 AND "{column}" = $3"#);
    let mut pass = ColumnPass::default();
    let mut after: Option<Uuid> = None;
    loop {
        if deadline.has_passed() {
            pass.is_cut_short = true;
            return pass;
        }
        let rows: Vec<(Uuid, String)> = match sqlx::query_as(sqlx::AssertSqlSafe(select.as_str()))
            .bind(format!("{ENCRYPTED_VALUE_PREFIX}%"))
            .bind(after)
            .fetch_all(pool)
            .await
        {
            Ok(rows) => rows,
            Err(error) => return could_not_read(pass, migration, target, &error),
        };
        for (id, plaintext) in &rows {
            pass.read += 1;
            let written = sqlx::query(sqlx::AssertSqlSafe(update.as_str()))
                .bind(encrypt(plaintext, secret))
                .bind(id)
                .bind(plaintext)
                .execute(pool)
                .await;
            count_write(
                &mut pass,
                migration,
                target,
                *id,
                written,
                std::slice::from_ref(plaintext),
            );
        }
        match next_page(&rows, page_size, |(id, _)| *id) {
            Some(last) => after = Some(last),
            None => return pass,
        }
    }
}

/// One pass over a JSON column (`encryptJsonFields`): every row that holds a value is read, as
/// no query can say which hold a field as written, and only a row with one is written, held to
/// the JSON read, which `jsonb` compares by its content.
async fn encrypt_json_column(
    pool: &PgPool,
    secret: &str,
    migration: &str,
    target: &ColumnToEncrypt,
    fields: &[&str],
    deadline: &JobDeadline,
) -> ColumnPass {
    let ColumnToEncrypt {
        table,
        column,
        of_rows,
        page_size,
        ..
    } = *target;
    let select = format!(
        r#"SELECT "_id", "{column}" FROM "{table}" WHERE {of_rows} AND "{column}" IS NOT NULL
             AND ($1::uuid IS NULL OR "_id" > $1) ORDER BY "_id" ASC LIMIT {page_size}"#
    );
    let update =
        format!(r#"UPDATE "{table}" SET "{column}" = $1 WHERE "_id" = $2 AND "{column}" = $3"#);
    let mut pass = ColumnPass::default();
    let mut after: Option<Uuid> = None;
    loop {
        if deadline.has_passed() {
            pass.is_cut_short = true;
            return pass;
        }
        let page = sqlx::query(sqlx::AssertSqlSafe(select.as_str()))
            .bind(after)
            .fetch_all(pool)
            .await;
        let rows: Result<Vec<(Uuid, Option<Value>)>, sqlx::Error> = page.and_then(|page| {
            let rows = page.iter().map(|row| {
                let id = row.try_get("_id")?;
                Ok((id, whole_json(row, column, target.kind, id)))
            });
            rows.collect()
        });
        let rows = match rows {
            Ok(rows) => rows,
            Err(error) => return could_not_read(pass, migration, target, &error),
        };
        for (id, stored) in &rows {
            let Some(stored) = stored else {
                pass.failed += 1;
                one_failed("credentials", &"a row cannot be read");
                continue;
            };
            let plaintexts = plaintexts_of(stored, Some(fields));
            if plaintexts.is_empty() {
                continue;
            }
            pass.read += 1;
            let written = sqlx::query(sqlx::AssertSqlSafe(update.as_str()))
                .bind(encrypt_json(stored, Some(fields), secret))
                .bind(id)
                .bind(stored)
                .execute(pool)
                .await;
            count_write(&mut pass, migration, target, *id, written, &plaintexts);
        }
        match next_page(&rows, page_size, |(id, _)| *id) {
            Some(last) => after = Some(last),
            None => return pass,
        }
    }
}

/// The last row's id of a full page: where the next page starts. `None` after the last page.
fn next_page<T>(rows: &[T], page_size: usize, id_of: impl Fn(&T) -> Uuid) -> Option<Uuid> {
    (rows.len() >= page_size)
        .then(|| rows.last().map(id_of))
        .flatten()
}

fn could_not_read(
    mut pass: ColumnPass,
    migration: &str,
    target: &ColumnToEncrypt,
    error: &sqlx::Error,
) -> ColumnPass {
    pass.failed += 1;
    let error = describe(error, &[]);
    tracing::error!(
        "{CREDENTIALS_AT_REST_JOB_NAME} ({migration}): failed to read the {} rows' {} to encrypt: {error}",
        target.kind,
        target.column
    );
    one_failed("credentials", &error);
    pass
}

fn count_write(
    pass: &mut ColumnPass,
    migration: &str,
    target: &ColumnToEncrypt,
    id: Uuid,
    written: Result<sqlx::postgres::PgQueryResult, sqlx::Error>,
    plaintexts: &[String],
) {
    match written {
        Ok(_) => pass.written += 1,
        Err(error) => {
            pass.failed += 1;
            let error = describe(&error, plaintexts);
            tracing::error!(
                "{CREDENTIALS_AT_REST_JOB_NAME} ({migration}): failed to encrypt the {} of {} {id}: {error}",
                target.column,
                target.kind
            );
            one_failed("credentials", &error);
        }
    }
}

/// What went wrong, for a log line: the database's code and message, with each value it failed
/// on taken out wherever the message quotes it (`describeError`).
fn describe(error: &sqlx::Error, values: &[String]) -> String {
    let code = error
        .as_database_error()
        .and_then(|error| error.code())
        .map(|code| format!("({code}) "))
        .unwrap_or_default();
    let message = values
        .iter()
        .filter(|value| !value.is_empty())
        .fold(error.to_string(), |message, value| {
            message.replace(value.as_str(), "[REDACTED]")
        });
    format!("{code}{message}")
}

/// A run that could not go on: the next one tries again, and every credential keeps working.
fn described(error: sqlx::Error) -> HandlerError {
    HandlerError::failed_because(format!(
        "{CREDENTIALS_AT_REST_JOB_NAME}: encrypting the credentials stored as written failed; the next run tries again, and every credential keeps working meanwhile: {}",
        describe(&error, &[])
    ), &error)
}

/// Masks all webhook addresses logged whole across `"WebhookLog"` and
/// `"UserOnCallLogTimeline"` (`MaskWebhookAddressesInLogs` data migration, `#9013`).
/// Returns `true` when every page was read and written without error.
pub async fn mask_all_webhook_addresses_in_logs(pool: &PgPool) -> bool {
    let are_logs_masked = mask_webhook_logs(pool, None, None).await;
    let are_lines_masked = mask_sending_lines(pool, None, None).await;
    are_logs_masked && are_lines_masked
}

/// Masks the webhook addresses logged whole (all rows when `since` is `None`, or rows written
/// or changed since `since`), each kept by its scheme, host and port, and in an error its
/// status message quotes it in (`maskWebhookLogs`). A page of rows at a time, in one statement,
/// each row held to the values read. Whether every page was read and written: a masked address
/// masks to itself, so a page that failed is masked by the next run.
async fn mask_webhook_logs(
    pool: &PgPool,
    since: Option<DateTime<Utc>>,
    deadline: Option<&JobDeadline>,
) -> bool {
    let select = format!(
        r#"SELECT "_id", "webhookUrl"::text, "statusMessage"::text FROM "WebhookLog"
           WHERE "webhookUrl" IS NOT NULL
             AND ($1::timestamptz IS NULL OR "createdAt" >= $1 OR "updatedAt" >= $1)
             AND ($2::uuid IS NULL OR "_id" > $2)
           ORDER BY "_id" ASC LIMIT {LOG_PAGE_SIZE}"#
    );
    let mut are_all_masked = true;
    let mut after: Option<Uuid> = None;
    loop {
        if deadline.is_some_and(JobDeadline::has_passed) {
            return false;
        }
        let rows: Vec<(Uuid, String, Option<String>)> = match sqlx::query_as(sqlx::AssertSqlSafe(
            select.as_str(),
        ))
        .bind(since)
        .bind(after)
        .fetch_all(pool)
        .await
        {
            Ok(rows) => rows,
            Err(error) => {
                let error = describe(&error, &[]);
                tracing::error!(
                    "{CREDENTIALS_AT_REST_JOB_NAME}: failed to read the webhook logs to mask: {error}"
                );
                one_failed("webhook logs", &error);
                return false;
            }
        };
        let (mut ids, mut urls, mut messages) = (Vec::new(), Vec::new(), Vec::new());
        let (mut were_urls, mut were_messages) = (Vec::new(), Vec::new());
        for (id, url, message) in &rows {
            let masked_url = mask_webhook_address(url);
            let masked_message = message
                .as_deref()
                .map(|message| mask_webhook_address_in(message, url));
            if masked_url != *url || masked_message != *message {
                ids.push(*id);
                urls.push(masked_url);
                messages.push(masked_message);
                were_urls.push(url.clone());
                were_messages.push(message.clone());
            }
        }
        if !ids.is_empty() {
            let written = sqlx::query(
                r#"UPDATE "WebhookLog" AS "log" SET "webhookUrl" = "masked"."url", "statusMessage" = "masked"."message"
                   FROM unnest($1::uuid[], $2::text[], $3::text[], $4::text[], $5::text[])
                     AS "masked"("id", "url", "message", "wasUrl", "wasMessage")
                   WHERE "log"."_id" = "masked"."id" AND "log"."webhookUrl" = "masked"."wasUrl"
                     AND "log"."statusMessage" IS NOT DISTINCT FROM "masked"."wasMessage""#,
            )
            .bind(&ids)
            .bind(&urls)
            .bind(&messages)
            .bind(&were_urls)
            .bind(&were_messages)
            .execute(pool)
            .await;
            if let Err(error) = written {
                // This page stays as it was; the next ones are masked still.
                are_all_masked = false;
                let error = describe(&error, &were_urls);
                tracing::error!(
                    "{CREDENTIALS_AT_REST_JOB_NAME}: failed to mask {} webhook log(s): {error}",
                    ids.len()
                );
                one_failed("webhook logs", &error);
            }
        }
        match rows.last().filter(|_| rows.len() >= LOG_PAGE_SIZE) {
            Some((last, _, _)) => after = Some(*last),
            None => return are_all_masked,
        }
    }
}

/// A page's webhook line that named the address it was sent to (all rows when `since` is `None`,
/// or logged since `since`), says only what it does (`maskSendingLines`). Whether it could be
/// written.
async fn mask_sending_lines(
    pool: &PgPool,
    since: Option<DateTime<Utc>>,
    deadline: Option<&JobDeadline>,
) -> bool {
    if deadline.is_some_and(JobDeadline::has_passed) {
        return false;
    }
    let written = sqlx::query(
        r#"UPDATE "UserOnCallLogTimeline" SET "statusMessage" = $1
           WHERE "statusMessage" ~ $2
             AND ($3::timestamptz IS NULL OR "createdAt" >= $3 OR "updatedAt" >= $3)"#,
    )
    .bind(SENDING_WEBHOOK_MESSAGE)
    .bind(SENDING_LINE_WITH_ADDRESS)
    .bind(since)
    .execute(pool)
    .await;
    if let Err(error) = &written {
        let error = describe(error, &[]);
        tracing::error!(
            "{CREDENTIALS_AT_REST_JOB_NAME}: failed to mask the on-call logs' webhook addresses: {error}"
        );
        one_failed("on-call logs", &error);
    }
    written.is_ok()
}

/// `CredentialsAtRest:EncryptInPlace` (`run_on_startup: true`): [`run`] now, with the server's
/// `ENCRYPTION_SECRET`. How many values it encrypted.
///
/// # Errors
///
/// As [`run`]: the next run tries again.
pub async fn encrypt_credentials_at_rest(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    let secret = deps.env.encryption_secret_or_default();
    let runs = run(&deps.pool, &secret, Utc::now(), deadline).await?;
    Ok(runs.iter().map(|(_, _, written)| written).sum())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::DeadlineReason;
    use crate::test_helpers::seed_row;
    use ou_cache::{CacheBackend, LocalCacheBackend};
    use ou_db_pg::encrypted_json::is_encrypted_json;
    use ou_db_pg::metadata::{find_column, find_table};
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use serde_json::json;
    use std::sync::Arc;
    use std::time::Duration as StdDuration;

    #[test]
    fn every_column_is_one_the_schema_keeps_encrypted() {
        let mut columns = 0;
        for group in GROUPS {
            let Kept::Columns(targets) = group.kept else {
                continue;
            };
            for target in targets {
                columns += 1;
                let name = format!("{}.{}", target.table, target.column);
                let column =
                    find_table(target.table).and_then(|table| find_column(table, target.column));
                assert!(column.is_some_and(|column| column.encrypted), "{name}");
                assert_eq!(
                    column.is_some_and(is_encrypted_json),
                    encrypted_fields(target.table, target.column).is_some(),
                    "{name}"
                );
            }
        }
        assert_eq!(columns, 42);
    }

    #[test]
    fn an_error_s_log_line_carries_no_credential() {
        let error = sqlx::Error::Protocol("value \"hunter2\" is too long: hunter2".to_string());
        let said = describe(&error, &["hunter2".to_string(), String::new()]);
        assert!(!said.contains("hunter2"), "{said}");
        assert!(said.contains("value \"[REDACTED]\" is too long"), "{said}");
        let h_err = described(error);
        assert!(format!("{h_err:?}").contains("CredentialsAtRest:EncryptInPlace"));
    }

    #[tokio::test]
    async fn live_pg_credentials_at_rest_encrypts_columns_json_and_masks_webhook_logs(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let pid_str = pid.to_string();
        seed_row(
            &pool,
            &pid_str,
            "Project",
            json!({ "_id": pid, "name": "Creds", "slug": "creds" }),
        )
        .await?;
        let uid = Uuid::new_v4();
        seed_row(
            &pool,
            &pid_str,
            "User",
            json!({ "_id": uid, "email": "c@example.com", "name": "C" }),
        )
        .await?;

        // 1. Plaintext string column (`GlobalConfig.twilioAuthToken`) + plaintext JSON column (`ProjectSmtpConfig` / `GlobalConfig` / `UserWebhook`).
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "twilioAuthToken" = 'plain-twilio-token'
               WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
        )
        .execute(&pool)
        .await?;

        // 2. WebhookLog with secret path & statusMessage quoting URL + UserOnCallLogTimeline sending line with URL!
        let wh_log_id = Uuid::new_v4();
        seed_row(
            &pool,
            &pid_str,
            "WebhookLog",
            json!({
                "_id": wh_log_id,
                "webhookUrl": "https://hooks.example.com/services/T1/B2/SECRET_TOKEN",
                "status": "Error",
                "statusMessage": "Failed POST https://hooks.example.com/services/T1/B2/SECRET_TOKEN: 500"
            }),
        )
        .await?;
        let policy_id = Uuid::new_v4();
        seed_row(
            &pool,
            &pid_str,
            "OnCallDutyPolicy",
            json!({ "_id": policy_id, "name": "P", "slug": "p" }),
        )
        .await?;
        let rule_id = Uuid::new_v4();
        seed_row(
            &pool,
            &pid_str,
            "OnCallDutyPolicyEscalationRule",
            json!({ "_id": rule_id, "onCallDutyPolicyId": policy_id, "name": "R", "order": 1, "escalateAfterInMinutes": 5 }),
        )
        .await?;
        let exec_log_id = Uuid::new_v4();
        seed_row(
            &pool,
            &pid_str,
            "OnCallDutyPolicyExecutionLog",
            json!({ "_id": exec_log_id, "onCallDutyPolicyId": policy_id, "status": "Started", "statusMessage": "go", "userNotificationEventType": "Incident Created" }),
        )
        .await?;
        let exec_tl_id = Uuid::new_v4();
        seed_row(
            &pool,
            &pid_str,
            "OnCallDutyPolicyExecutionLogTimeline",
            json!({
                "_id": exec_tl_id,
                "onCallDutyPolicyId": policy_id,
                "onCallDutyPolicyEscalationRuleId": rule_id,
                "onCallDutyPolicyExecutionLogId": exec_log_id,
                "status": "Started",
                "statusMessage": "go",
                "userNotificationEventType": "Incident Created"
            }),
        )
        .await?;
        let user_log_id = Uuid::new_v4();
        seed_row(
            &pool,
            &pid_str,
            "UserOnCallLog",
            json!({
                "_id": user_log_id,
                "userId": uid,
                "onCallDutyPolicyId": policy_id,
                "onCallDutyPolicyEscalationRuleId": rule_id,
                "onCallDutyPolicyExecutionLogId": exec_log_id,
                "onCallDutyPolicyExecutionLogTimelineId": exec_tl_id,
                "status": "Executing",
                "statusMessage": "go",
                "userNotificationEventType": "Incident Created"
            }),
        )
        .await?;
        let tl_id = Uuid::new_v4();
        seed_row(
            &pool,
            &pid_str,
            "UserOnCallLogTimeline",
            json!({
                "_id": tl_id,
                "userId": uid,
                "onCallDutyPolicyId": policy_id,
                "onCallDutyPolicyEscalationRuleId": rule_id,
                "onCallDutyPolicyExecutionLogId": exec_log_id,
                "onCallDutyPolicyExecutionLogTimelineId": exec_tl_id,
                "userNotificationLogId": user_log_id,
                "userNotificationEventType": "Incident Created",
                "status": "Executing",
                "statusMessage": "Sending webhook to https://hooks.example.com/secret-path"
            }),
        )
        .await?;

        // Age the baseline DataMigrations timestamps past the 24h SETTLE_PERIOD so a
        // freshly created CI Postgres container does not stay in CredentialsAtRestOutcome::Waiting.
        sqlx::query(r#"UPDATE "DataMigrations" SET "executedAt" = NOW() - INTERVAL '2 days'"#)
            .execute(&pool)
            .await?;

        let pg_service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let deps = ExecutorDeps::new(
            pool.clone(),
            pg_service,
            Arc::new(LocalCacheBackend::new(32)) as Arc<dyn CacheBackend>,
        );

        // Expired deadline cuts short immediately without writing.
        let expired = JobDeadline::with_timeout(StdDuration::from_secs(60));
        expired.end(DeadlineReason::Timeout("expired".into()));
        assert_eq!(encrypt_credentials_at_rest(&deps, &expired).await?, 0);

        // Live run encrypts GlobalConfig.twilioAuthToken AND masks WebhookLog + UserOnCallLogTimeline!
        let written = encrypt_credentials_at_rest(&deps, &JobDeadline::none()).await?;
        assert!(written >= 1);

        let enc_tok: String = sqlx::query_scalar(
            r#"SELECT "twilioAuthToken" FROM "GlobalConfig" WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
        )
        .fetch_one(&pool)
        .await?;
        assert!(enc_tok.starts_with(ENCRYPTED_VALUE_PREFIX));

        let (masked_url, masked_msg): (String, String) = sqlx::query_as(
            r#"SELECT "webhookUrl"::text, "statusMessage" FROM "WebhookLog" WHERE "_id" = $1"#,
        )
        .bind(wh_log_id)
        .fetch_one(&pool)
        .await?;
        assert!(!masked_url.contains("SECRET_TOKEN"), "{masked_url}");
        assert!(!masked_msg.contains("SECRET_TOKEN"), "{masked_msg}");

        let tl_msg: String = sqlx::query_scalar(
            r#"SELECT "statusMessage" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#,
        )
        .bind(tl_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(tl_msg, SENDING_WEBHOOK_MESSAGE);

        // Second run is idempotent (every group already recorded in DataMigrations).
        assert_eq!(
            encrypt_credentials_at_rest(&deps, &JobDeadline::none()).await?,
            0
        );

        // Expired deadline & unreachable pool error paths on mask_webhook_logs, mask_sending_lines, and helpers
        let now = Utc::now();
        let day_ago = now - chrono::Duration::days(1);
        assert!(!mask_webhook_logs(&pool, Some(day_ago), Some(&expired)).await);
        assert!(!mask_sending_lines(&pool, Some(day_ago), Some(&expired)).await);

        let bad_pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(StdDuration::from_millis(100))
            .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
        assert!(!mask_webhook_logs(&bad_pool, Some(day_ago), Some(&JobDeadline::none())).await);
        assert!(!mask_sending_lines(&bad_pool, Some(day_ago), Some(&JobDeadline::none())).await);
        let bad_err = sqlx::query("SELECT 1").execute(&bad_pool).await.err();
        if let Some(err) = bad_err {
            let dummy_target = column("Twilio config", "ProjectCallSMSConfig", "twilioAuthToken");
            let failed_pass =
                could_not_read(ColumnPass::default(), "test-mig", &dummy_target, &err);
            assert_eq!(failed_pass.failed, 1);
            let mut write_pass = ColumnPass::default();
            count_write(
                &mut write_pass,
                "test-mig",
                &dummy_target,
                Uuid::new_v4(),
                Err(err),
                &["secret-val".to_string()],
            );
            assert_eq!(write_pass.failed, 1);
            let err2 = sqlx::query("SELECT 1").execute(&bad_pool).await;
            if let Err(e2) = err2 {
                let h_err = described(e2);
                assert!(h_err.to_string().contains("encrypting the credentials"));
            }
        }
        Ok(())
    }
}
