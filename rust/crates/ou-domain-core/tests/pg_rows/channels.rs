//! A person's notification channels: rows Node's `UserEmailService`,
//! `UserSmsService`, `UserCallService`, `UserWhatsAppService`,
//! `UserIncomingCallNumberService`, `UserTelegramService`, `UserPushService`,
//! the workspace and webhook channel services, `CustomNotificationChannelService`
//! and `ChannelVerification` write, read by `PgCoreStore`, and what it writes,
//! as they write it.

use super::{node_project, node_user, pool, TestResult, PROJECT, SECRET, USER};
use chrono::{DateTime, Utc};
use ou_domain_core::pg_store::{
    PgCoreStore, NOT_A_UUID_MESSAGE, REFERS_TO_NOTHING_MESSAGE, STORE_UNAVAILABLE_MESSAGE,
};
use ou_domain_core::users::compute_verification_code_digest;
use ou_domain_core::{
    ChannelStore, DomainError, NotificationChannelRecord, PushDeviceChange, PushDeviceRecord,
    VerificationChannelKind,
};
use ou_testkit::or_skip;
use sqlx::{PgPool, Row};
use uuid::Uuid;

const OTHER_USER: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const EMAIL: &str = "5e000000-0000-4000-8000-0000000000e1";
const SMS: &str = "5e000000-0000-4000-8000-0000000000e2";
const CALL: &str = "5e000000-0000-4000-8000-0000000000e3";
const WHATSAPP: &str = "5e000000-0000-4000-8000-0000000000e4";
const INCOMING: &str = "5e000000-0000-4000-8000-0000000000e5";
const OTHERS_EMAIL: &str = "5e000000-0000-4000-8000-0000000000e6";
const TELEGRAM: &str = "5e000000-0000-4000-8000-0000000000f1";
const SLACK: &str = "5e000000-0000-4000-8000-0000000000f2";
const TEAMS: &str = "5e000000-0000-4000-8000-0000000000f3";
const MATTERMOST: &str = "5e000000-0000-4000-8000-0000000000f4";
const WEBHOOK: &str = "5e000000-0000-4000-8000-0000000000f5";
const PLAIN_WEBHOOK: &str = "5e000000-0000-4000-8000-0000000000f6";
const PHONE: &str = "6d000000-0000-4000-8000-0000000000a1";
const TABLET: &str = "6d000000-0000-4000-8000-0000000000a2";
const OTHERS_PHONE: &str = "6d000000-0000-4000-8000-0000000000a3";
const PAGER: &str = "c1000000-0000-4000-8000-0000000000a1";
const BRIDGE: &str = "c1000000-0000-4000-8000-0000000000a2";
const MISSING: &str = "99999999-9999-4999-8999-999999999999";
/// A Telegram token Node minted at 2026-01-01T00:00:00Z.
const TELEGRAM_TOKEN: &str = concat!("00t85s00_", "telegram-token-node-minted-for-the-row-test");

fn id(raw: &str) -> Result<Uuid, uuid::Error> {
    Uuid::parse_str(raw)
}

fn time(raw: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
    Ok(DateTime::parse_from_rfc3339(raw)?.with_timezone(&Utc))
}

fn ms(raw: &str) -> Result<i64, chrono::ParseError> {
    Ok(time(raw)?.timestamp_millis())
}

/// A channel as its service leaves one: `code` issued on it and live until
/// `expires`, or none (`ChannelVerification.getClearedCodeFields`), after
/// two wrong guesses.
struct NodeChannel<'a> {
    table: &'a str,
    address_column: &'a str,
    row: &'a str,
    user: &'a str,
    address: &'a str,
    code: &'a str,
    expires: Option<&'a str>,
    created: &'a str,
}

impl NodeChannel<'_> {
    async fn write(&self, pool: &PgPool) -> TestResult {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("_id", "projectId", "userId", "{address_column}",
               "isVerified", "verificationCode", "verificationCodeExpiresAt",
               "verificationFailedAttempts", "verificationCodeSentAt", "version", "createdAt",
               "updatedAt") VALUES ($1, $2, $3, $4, false, $5, $6, 2, $7, 3, $7, $7)"#,
            table = self.table,
            address_column = self.address_column,
        )))
        .bind(id(self.row)?)
        .bind(id(PROJECT)?)
        .bind(id(self.user)?)
        .bind(self.address)
        .bind(self.code)
        .bind(self.expires.map(time).transpose()?)
        .bind(time(self.created)?)
        .execute(pool)
        .await?;
        Ok(())
    }
}

/// A rule of `USER`'s naming a channel through `column`, as
/// `UserNotificationRuleService` makes one; `deleted` says when it went.
async fn node_rule(pool: &PgPool, column: &str, channel: &str, deleted: bool) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "UserNotificationRule" ("projectId", "userId", "{column}", "ruleType",
           "notifyAfterMinutes", "version", "deletedAt")
           VALUES ($1, $2, $3, 'When incident on-call policy is executed', 5, 1,
           CASE WHEN $4 THEN now() END)"#
    )))
    .bind(id(PROJECT)?)
    .bind(id(USER)?)
    .bind(id(channel)?)
    .bind(deleted)
    .execute(pool)
    .await?;
    Ok(())
}

async fn rule_count(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT COUNT(*) FROM "UserNotificationRule""#)
        .fetch_one(pool)
        .await
}

/// Every table these scenarios write, rows that refer to others first.
const WRITTEN_TABLES: [&str; 15] = [
    "UserNotificationRule",
    "UserEmail",
    "UserSMS",
    "UserCall",
    "UserWhatsApp",
    "UserIncomingCallNumber",
    "UserTelegram",
    "UserSlack",
    "UserMicrosoftTeams",
    "UserMattermost",
    "UserWebhook",
    "UserPush",
    "CustomNotificationChannel",
    "Project",
    "User",
];

/// Empties what a scenario wrote, its foreign keys unchecked.
async fn clear(pool: &PgPool) -> TestResult {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await?;
    for table in WRITTEN_TABLES {
        sqlx::query(sqlx::AssertSqlSafe(format!(r#"DELETE FROM "{table}""#)))
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// The people and the project every scenario's channels belong to.
async fn people(pool: &PgPool) -> TestResult {
    node_user(pool, USER, "owner@acme.test").await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "isEmailVerified", "version")
           VALUES ($1, 'other@acme.test', 'Otto Other', 'otto-other-1234567890', true, 1)"#,
    )
    .bind(id(OTHER_USER)?)
    .execute(pool)
    .await?;
    node_project(pool).await
}

fn store(pool: &PgPool) -> PgCoreStore {
    PgCoreStore::new(pool.clone()).with_encryption_secret(SECRET)
}

/// Every scenario below, in one database: each starts from what the one
/// before wrote cleared away.
#[tokio::test]
async fn channel_rows_are_the_rows_both_releases_read_and_write() -> TestResult {
    let (_db, pool) = or_skip!(pool().await?);
    people(&pool).await?;
    channels_node_wrote_are_read_with_the_rules_naming_them(&pool).await?;
    clear(&pool).await?;
    people(&pool).await?;
    what_rust_writes_of_a_channel_is_what_node_reads(&pool).await?;
    clear(&pool).await?;
    people(&pool).await?;
    wrong_guesses_are_counted_and_the_last_burns_the_code(&pool).await?;
    clear(&pool).await?;
    people(&pool).await?;
    telegram_workspace_and_webhook_channels_are_nodes_rows(&pool).await?;
    clear(&pool).await?;
    people(&pool).await?;
    push_devices_and_custom_channels_are_nodes_rows(&pool).await?;
    a_database_that_cannot_be_reached_is_said_so(&pool).await
}

/// The five channels a code verifies, as their services wrote them, are read
/// with their codes - a code only while it has an expiry - and how many
/// rules, not deleted, name each; a person's are listed kind by kind,
/// oldest first.
async fn channels_node_wrote_are_read_with_the_rules_naming_them(pool: &PgPool) -> TestResult {
    let digest = compute_verification_code_digest(SECRET, EMAIL, "123456");
    NodeChannel {
        table: "UserEmail",
        address_column: "email",
        row: EMAIL,
        user: USER,
        address: "owner@acme.test",
        code: &digest,
        expires: Some("2026-01-01T00:15:00Z"),
        created: "2026-01-01T00:00:00Z",
    }
    .write(pool)
    .await?;
    // Verified: `ChannelVerification.markVerified` leaves no code on it.
    NodeChannel {
        table: "UserSMS",
        address_column: "phone",
        row: SMS,
        user: USER,
        address: "+15551230100",
        code: &"0".repeat(64),
        expires: None,
        created: "2026-01-01T00:01:00Z",
    }
    .write(pool)
    .await?;
    sqlx::query(r#"UPDATE "UserSMS" SET "isVerified" = true, "isAddedByAdmin" = true"#)
        .execute(pool)
        .await?;
    // Written before codes expired: a code in plain text, and no expiry.
    NodeChannel {
        table: "UserCall",
        address_column: "phone",
        row: CALL,
        user: USER,
        address: "+15551230101",
        code: "654321",
        expires: None,
        created: "2026-01-01T00:02:00Z",
    }
    .write(pool)
    .await?;
    NodeChannel {
        table: "UserWhatsApp",
        address_column: "phone",
        row: WHATSAPP,
        user: USER,
        address: "+15551230102",
        code: &digest,
        expires: Some("2026-01-01T00:15:00Z"),
        created: "2026-01-01T00:03:00Z",
    }
    .write(pool)
    .await?;
    NodeChannel {
        table: "UserIncomingCallNumber",
        address_column: "phone",
        row: INCOMING,
        user: USER,
        address: "+15551230103",
        code: &digest,
        expires: Some("2026-01-01T00:15:00Z"),
        created: "2026-01-01T00:04:00Z",
    }
    .write(pool)
    .await?;
    NodeChannel {
        table: "UserEmail",
        address_column: "email",
        row: OTHERS_EMAIL,
        user: OTHER_USER,
        address: "other@acme.test",
        code: &digest,
        expires: None,
        created: "2026-01-01T00:05:00Z",
    }
    .write(pool)
    .await?;
    node_rule(pool, "userEmailId", EMAIL, false).await?;
    node_rule(pool, "userEmailId", EMAIL, false).await?;
    node_rule(pool, "userEmailId", EMAIL, true).await?;
    node_rule(pool, "userSmsId", SMS, false).await?;
    let store = store(pool);

    let email = store
        .get_notification_channel(VerificationChannelKind::Email, EMAIL)
        .await?
        .ok_or("the email is not read")?;
    assert_eq!(
        (
            email.project_id.as_str(),
            email.user_id.as_str(),
            email.address.as_str(),
            email.is_verified,
            email.is_added_by_admin,
            email.verification_code_digest.as_deref(),
            email.verification_code_expires_at_ms,
            email.verification_failed_attempts,
            email.verification_code_sent_at_ms,
            email.last_send_error.as_deref(),
            email.referenced_by_rules_count,
        ),
        (
            PROJECT,
            USER,
            "owner@acme.test",
            false,
            false,
            Some(digest.as_str()),
            Some(ms("2026-01-01T00:15:00Z")?),
            2,
            Some(ms("2026-01-01T00:00:00Z")?),
            None,
            2,
        )
    );
    let sms = store
        .get_notification_channel(VerificationChannelKind::Sms, &SMS.to_uppercase())
        .await?
        .ok_or("the SMS number is not read")?;
    assert_eq!(
        (
            sms.is_verified,
            sms.is_added_by_admin,
            sms.verification_code_digest,
            sms.referenced_by_rules_count
        ),
        (true, true, None, 1)
    );
    let call = store
        .get_notification_channel(VerificationChannelKind::Call, CALL)
        .await?
        .ok_or("the call number is not read")?;
    assert_eq!(
        (
            call.verification_code_digest,
            call.verification_code_expires_at_ms
        ),
        (None, None)
    );
    let incoming = store
        .get_notification_channel(VerificationChannelKind::IncomingCallNumber, INCOMING)
        .await?
        .ok_or("the incoming-call number is not read")?;
    assert_eq!(
        (
            incoming.address.as_str(),
            incoming.is_added_by_admin,
            incoming.referenced_by_rules_count
        ),
        ("+15551230103", false, 0)
    );
    // A row of one kind is not a row of another, and no ID names nothing.
    for (kind, row) in [
        (VerificationChannelKind::Sms, EMAIL),
        (VerificationChannelKind::Email, MISSING),
        (VerificationChannelKind::Email, "not-a-uuid"),
    ] {
        assert!(store.get_notification_channel(kind, row).await?.is_none());
    }

    let listed: Vec<(VerificationChannelKind, String)> = store
        .list_notification_channels_for_user(PROJECT, USER)
        .await?
        .into_iter()
        .map(|c| (c.kind, c.id))
        .collect();
    assert_eq!(
        listed,
        [
            (VerificationChannelKind::Email, EMAIL.to_string()),
            (VerificationChannelKind::Sms, SMS.to_string()),
            (VerificationChannelKind::Call, CALL.to_string()),
            (VerificationChannelKind::WhatsApp, WHATSAPP.to_string()),
            (
                VerificationChannelKind::IncomingCallNumber,
                INCOMING.to_string()
            ),
        ]
    );
    assert!(store
        .list_notification_channels_for_user(MISSING, USER)
        .await?
        .is_empty());
    assert!(store
        .list_notification_channels_for_user(PROJECT, "not-a-uuid")
        .await?
        .is_empty());
    Ok(())
}

async fn email_row(pool: &PgPool) -> Result<sqlx::postgres::PgRow, Box<dyn std::error::Error>> {
    Ok(sqlx::query(
        r#"SELECT "email", "isVerified", "isAddedByAdmin", "verificationCode",
           "verificationCodeExpiresAt", "verificationFailedAttempts", "verificationCodeSentAt",
           "createdByActorType", "version" FROM "UserEmail" WHERE "_id" = $1"#,
    )
    .bind(id(EMAIL)?)
    .fetch_one(pool)
    .await?)
}

fn email_record(row: &str, digest: Option<String>) -> NotificationChannelRecord {
    NotificationChannelRecord {
        id: row.to_string(),
        kind: VerificationChannelKind::Email,
        project_id: PROJECT.to_string(),
        user_id: USER.to_string(),
        address: "alerts@acme.test".to_string(),
        is_verified: false,
        is_added_by_admin: true,
        verification_code_expires_at_ms: digest.as_ref().map(|_| 1_767_226_500_000),
        verification_code_digest: digest,
        verification_failed_attempts: 0,
        verification_code_sent_at_ms: Some(1_767_225_600_000),
        last_send_error: Some("kept nowhere".to_string()),
        referenced_by_rules_count: 9,
    }
}

/// What Rust writes of a channel is the row its service writes: the code's
/// digest and expiry, who added it, made by OneUptime itself; a change
/// counts a version, a write of nothing new does not, and a row with no
/// live code holds a digest no code makes. Deleting a channel takes the
/// rules naming it with it, as Node's foreign keys do.
async fn what_rust_writes_of_a_channel_is_what_node_reads(pool: &PgPool) -> TestResult {
    let store = store(pool);
    let digest = compute_verification_code_digest(SECRET, EMAIL, "123456");
    store
        .upsert_notification_channel(email_record(EMAIL, Some(digest.clone())))
        .await?;
    let row = email_row(pool).await?;
    assert_eq!(row.try_get::<String, _>("email")?, "alerts@acme.test");
    assert!(!row.try_get::<bool, _>("isVerified")?);
    assert!(row.try_get::<bool, _>("isAddedByAdmin")?);
    assert_eq!(row.try_get::<String, _>("verificationCode")?, digest);
    assert_eq!(
        row.try_get::<Option<DateTime<Utc>>, _>("verificationCodeExpiresAt")?,
        Some(time("2026-01-01T00:15:00Z")?)
    );
    assert_eq!(row.try_get::<i32, _>("verificationFailedAttempts")?, 0);
    assert_eq!(
        row.try_get::<Option<DateTime<Utc>>, _>("verificationCodeSentAt")?,
        Some(time("2026-01-01T00:00:00Z")?)
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("createdByActorType")?
            .as_deref(),
        Some("System")
    );
    assert_eq!(row.try_get::<i32, _>("version")?, 1);
    store
        .upsert_notification_channel(email_record(EMAIL, Some(digest.clone())))
        .await?;
    assert_eq!(email_row(pool).await?.try_get::<i32, _>("version")?, 1);

    // Verified: no code left on it, in a column that is never null.
    let mut verified = email_record(EMAIL, None);
    verified.is_verified = true;
    store.upsert_notification_channel(verified.clone()).await?;
    let row = email_row(pool).await?;
    let unusable = row.try_get::<String, _>("verificationCode")?;
    assert_eq!(unusable.len(), 64);
    assert_ne!(unusable, digest);
    assert!(row
        .try_get::<Option<DateTime<Utc>>, _>("verificationCodeExpiresAt")?
        .is_none());
    assert!(row.try_get::<bool, _>("isVerified")?);
    assert_eq!(row.try_get::<i32, _>("version")?, 2);
    store.upsert_notification_channel(verified).await?;
    let row = email_row(pool).await?;
    assert_eq!(row.try_get::<String, _>("verificationCode")?, unusable);
    assert_eq!(row.try_get::<i32, _>("version")?, 2);
    let read = store
        .get_notification_channel(VerificationChannelKind::Email, EMAIL)
        .await?
        .ok_or("the email is gone")?;
    assert_eq!(
        (read.verification_code_digest, read.last_send_error),
        (None, None)
    );

    // The incoming-call number's table says nothing of who added it.
    let mut incoming = email_record(INCOMING, Some(digest.clone()));
    incoming.kind = VerificationChannelKind::IncomingCallNumber;
    incoming.address = "+15551230103".to_string();
    store.upsert_notification_channel(incoming).await?;
    let phone: String =
        sqlx::query_scalar(r#"SELECT "phone" FROM "UserIncomingCallNumber" WHERE "_id" = $1"#)
            .bind(id(INCOMING)?)
            .fetch_one(pool)
            .await?;
    assert_eq!(phone, "+15551230103");

    let not_a_uuid = |result: Result<(), DomainError>| matches!(result, Err(DomainError::BadData(m)) if m == NOT_A_UUID_MESSAGE);
    let mut bad = email_record("not-a-uuid", None);
    assert!(not_a_uuid(
        store.upsert_notification_channel(bad.clone()).await
    ));
    bad.id = OTHERS_EMAIL.to_string();
    bad.project_id = MISSING.to_string();
    assert!(matches!(
        store.upsert_notification_channel(bad).await,
        Err(DomainError::BadData(m)) if m == REFERS_TO_NOTHING_MESSAGE
    ));

    node_rule(pool, "userEmailId", EMAIL, false).await?;
    assert_eq!(rule_count(pool).await?, 1);
    assert!(
        store
            .delete_notification_channel(VerificationChannelKind::Email, EMAIL)
            .await?
    );
    assert_eq!(rule_count(pool).await?, 0);
    assert!(
        !store
            .delete_notification_channel(VerificationChannelKind::Email, EMAIL)
            .await?
    );
    assert!(
        !store
            .delete_notification_channel(VerificationChannelKind::Email, "not-a-uuid")
            .await?
    );
    Ok(())
}

/// Every wrong guess is counted in one statement, as Node's
/// `atomicIncrementColumnValueByOneAndGetValue` counts it; the guess that
/// reaches the limit leaves a digest no code makes and no expiry.
async fn wrong_guesses_are_counted_and_the_last_burns_the_code(pool: &PgPool) -> TestResult {
    let store = store(pool);
    let digest = compute_verification_code_digest(SECRET, SMS, "123456");
    NodeChannel {
        table: "UserSMS",
        address_column: "phone",
        row: SMS,
        user: USER,
        address: "+15551230100",
        code: &digest,
        expires: Some("2026-01-01T00:15:00Z"),
        created: "2026-01-01T00:00:00Z",
    }
    .write(pool)
    .await?;
    // Node's row has two failed guesses on it already.
    let third = store
        .atomic_record_failed_verification_attempt(VerificationChannelKind::Sms, SMS, 5)
        .await?;
    assert_eq!((third.failed_attempts, third.challenge_burned), (3, false));
    let code: (String, Option<DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "verificationCode", "verificationCodeExpiresAt" FROM "UserSMS"
           WHERE "_id" = $1"#,
    )
    .bind(id(SMS)?)
    .fetch_one(pool)
    .await?;
    assert_eq!(code, (digest.clone(), Some(time("2026-01-01T00:15:00Z")?)));
    store
        .atomic_record_failed_verification_attempt(VerificationChannelKind::Sms, SMS, 5)
        .await?;
    let fifth = store
        .atomic_record_failed_verification_attempt(VerificationChannelKind::Sms, SMS, 5)
        .await?;
    assert_eq!((fifth.failed_attempts, fifth.challenge_burned), (5, true));
    let burned: (String, Option<DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "verificationCode", "verificationCodeExpiresAt" FROM "UserSMS"
           WHERE "_id" = $1"#,
    )
    .bind(id(SMS)?)
    .fetch_one(pool)
    .await?;
    assert_ne!(burned.0, digest);
    assert_eq!(burned.0.len(), 64);
    assert!(burned.1.is_none());

    let not_found = |result: Result<ou_domain_core::FailedAttemptIncrement, DomainError>| matches!(result, Err(DomainError::NotFound(m)) if m == "Channel not found.");
    for row in [MISSING, "not-a-uuid"] {
        assert!(not_found(
            store
                .atomic_record_failed_verification_attempt(VerificationChannelKind::Sms, row, 5)
                .await
        ));
    }
    Ok(())
}

/// Telegram's row keeps the token the person sends the bot; a workspace
/// channel's test goes to its workspace user, a webhook's to its address,
/// which Node keeps encrypted.
async fn telegram_workspace_and_webhook_channels_are_nodes_rows(pool: &PgPool) -> TestResult {
    let store = store(pool);
    sqlx::query(
        r#"INSERT INTO "UserTelegram" ("_id", "projectId", "userId", "telegramChatId",
           "telegramUserHandle", "verificationCode", "isVerified", "version")
           VALUES ($1, $2, $3, '424242', '@olive', $4, false, 1)"#,
    )
    .bind(id(TELEGRAM)?)
    .bind(id(PROJECT)?)
    .bind(id(USER)?)
    .bind(TELEGRAM_TOKEN)
    .execute(pool)
    .await?;
    let read = store
        .get_telegram_channel(TELEGRAM)
        .await?
        .ok_or("the Telegram row is not read")?;
    assert_eq!(
        (
            read.chat_id.as_str(),
            read.verification_token.as_str(),
            read.is_verified
        ),
        ("424242", TELEGRAM_TOKEN, false)
    );
    // A new code takes the place of the one it was asked for: a second request that read the
    // same row replaces nothing, and neither does one on a row whose chat was linked since.
    assert!(
        store
            .replace_telegram_verification_token(TELEGRAM, TELEGRAM_TOKEN, "rotated")
            .await?
    );
    assert!(
        !store
            .replace_telegram_verification_token(TELEGRAM, TELEGRAM_TOKEN, "too late")
            .await?
    );
    sqlx::query(r#"UPDATE "UserTelegram" SET "isVerified" = true WHERE "_id" = $1"#)
        .bind(id(TELEGRAM)?)
        .execute(pool)
        .await?;
    assert!(
        !store
            .replace_telegram_verification_token(TELEGRAM, "rotated", "after its chat was linked")
            .await?
    );
    let row: (String, i32, Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "verificationCode", "version", "telegramUserHandle", "telegramChatId"
           FROM "UserTelegram" WHERE "_id" = $1"#,
    )
    .bind(id(TELEGRAM)?)
    .fetch_one(pool)
    .await?;
    assert_eq!(
        row,
        (
            "rotated".to_string(),
            2,
            Some("@olive".to_string()),
            Some("424242".to_string())
        )
    );
    for row in [OTHERS_EMAIL, "not-a-uuid"] {
        assert!(store.get_telegram_channel(row).await?.is_none());
        assert!(
            !store
                .replace_telegram_verification_token(row, "rotated", "a third")
                .await?
        );
    }

    for (table, columns, row, values) in [
        (
            "UserSlack",
            r#""slackUserId", "slackUserName""#,
            SLACK,
            ("U024BE7LH", "olive"),
        ),
        (
            "UserMicrosoftTeams",
            r#""microsoftTeamsUserId", "microsoftTeamsUserName""#,
            TEAMS,
            ("29:1a2b", "Olive"),
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("_id", "projectId", "userId", {columns}, "isVerified",
               "version") VALUES ($1, $2, $3, $4, $5, true, 1)"#
        )))
        .bind(id(row)?)
        .bind(id(PROJECT)?)
        .bind(id(USER)?)
        .bind(values.0)
        .bind(values.1)
        .execute(pool)
        .await?;
    }
    // Added by name, and not found in Mattermost yet: there is no account to send to.
    sqlx::query(
        r#"INSERT INTO "UserMattermost" ("_id", "projectId", "userId", "mattermostUserName",
           "isVerified", "version") VALUES ($1, $2, $3, 'olive', false, 1)"#,
    )
    .bind(id(MATTERMOST)?)
    .bind(id(PROJECT)?)
    .bind(id(USER)?)
    .execute(pool)
    .await?;
    // Encrypted with a salt of the test's own, so that reading it with
    // another secret goes the same way on every run; and a row holding an
    // address that is no ciphertext at all.
    for (row, address) in [
        (
            WEBHOOK,
            ou_crypto::encrypt_with_salt("https://hooks.acme.test/page", SECRET, b"rowtests"),
        ),
        (PLAIN_WEBHOOK, "https://hooks.acme.test/plain".to_string()),
    ] {
        sqlx::query(
            r#"INSERT INTO "UserWebhook" ("_id", "projectId", "userId", "name", "webhookUrl",
               "secret", "version") VALUES ($1, $2, $3, 'On call', $4, $5, 1)"#,
        )
        .bind(id(row)?)
        .bind(id(PROJECT)?)
        .bind(id(USER)?)
        .bind(address)
        .bind((row == WEBHOOK).then(|| ou_crypto::encrypt("sign with this", SECRET)))
        .execute(pool)
        .await?;
    }
    for (kind, row, target, is_verified, secret) in [
        ("slack", SLACK, "U024BE7LH", true, None),
        ("Microsoft-Teams", TEAMS, "29:1a2b", true, None),
        ("mattermost", MATTERMOST, "", false, None),
        (
            "webhook",
            WEBHOOK,
            "https://hooks.acme.test/page",
            true,
            Some("sign with this"),
        ),
        (
            "webhook",
            PLAIN_WEBHOOK,
            "https://hooks.acme.test/plain",
            true,
            None,
        ),
    ] {
        let channel = store
            .get_testable_channel(kind, row)
            .await?
            .ok_or("the channel is not read")?;
        assert_eq!(
            (
                channel.kind,
                channel.project_id.as_str(),
                channel.user_id.as_str(),
                channel.target.as_str()
            ),
            (kind.to_ascii_lowercase(), PROJECT, USER, target)
        );
        assert_eq!(
            (channel.is_verified, channel.secret.as_deref()),
            (is_verified, secret),
            "{kind}"
        );
    }
    for (kind, row) in [
        ("slack", WEBHOOK),
        ("sms", SLACK),
        ("webhook", "not-a-uuid"),
    ] {
        assert!(store.get_testable_channel(kind, row).await?.is_none());
    }
    // A webhook's address reads as nothing without the secret it was
    // encrypted with, and one stored before its column was kept encrypted
    // reads as it is, whatever the secret.
    for (reader, row, address) in [
        (PgCoreStore::new(pool.clone()), WEBHOOK, ""),
        (
            PgCoreStore::new(pool.clone()).with_encryption_secret("another secret"),
            WEBHOOK,
            "",
        ),
        (
            PgCoreStore::new(pool.clone()),
            PLAIN_WEBHOOK,
            "https://hooks.acme.test/plain",
        ),
        (
            store.clone(),
            PLAIN_WEBHOOK,
            "https://hooks.acme.test/plain",
        ),
    ] {
        let channel = reader
            .get_testable_channel("webhook", row)
            .await?
            .ok_or("the webhook is not read")?;
        assert_eq!(channel.target, address, "{row}");
    }
    // While the secret is rotated, an address encrypted with either the
    // current secret or the previous one is read with the one that wrote
    // it; one neither wrote still reads as nothing.
    for (current, previous, address) in [
        (
            "another secret",
            Some(SECRET),
            "https://hooks.acme.test/page",
        ),
        (
            SECRET,
            Some("another secret"),
            "https://hooks.acme.test/page",
        ),
        (SECRET, Some(SECRET), "https://hooks.acme.test/page"),
        (SECRET, Some(""), "https://hooks.acme.test/page"),
        ("another secret", Some("a third secret"), ""),
        ("another secret", None, ""),
    ] {
        let reader = PgCoreStore::new(pool.clone())
            .with_encryption_secret(current)
            .with_previous_encryption_secret(previous);
        let channel = reader
            .get_testable_channel("webhook", WEBHOOK)
            .await?
            .ok_or("the webhook is not read")?;
        assert_eq!(channel.target, address, "{current} after {previous:?}");
    }
    Ok(())
}

fn device(row: &str, user: &str) -> PushDeviceRecord {
    PushDeviceRecord {
        id: row.to_string(),
        project_id: PROJECT.to_string(),
        user_id: user.to_string(),
        device_token: format!("ExponentPushToken[{row}]"),
        platform: "ios".to_string(),
        device_name: None,
        is_verified: true,
        critical_alerts_enabled: false,
        critical_alert_sound: "default".to_string(),
        critical_alert_volume: 100,
    }
}

/// When the device's row was last written.
async fn last_written(
    pool: &PgPool,
    device: &str,
) -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
    Ok(
        sqlx::query_scalar(r#"SELECT "updatedAt" FROM "UserPush" WHERE "_id" = $1"#)
            .bind(id(device)?)
            .fetch_one(pool)
            .await?,
    )
}

/// A push device keeps its critical alerts' sound and whole-percent volume
/// in Node's columns; the server's custom channels are listed oldest first.
async fn push_devices_and_custom_channels_are_nodes_rows(pool: &PgPool) -> TestResult {
    let store = store(pool);
    sqlx::query(
        r#"INSERT INTO "UserPush" ("_id", "projectId", "userId", "deviceToken", "deviceType",
           "deviceName", "isVerified", "isCriticalAlertEnabled", "criticalAlertSound",
           "criticalAlertVolume", "version", "createdAt")
           VALUES ($1, $2, $3, 'fcm-token', 'android', 'Pixel', true, true, 'siren', 40, 1,
           '2026-01-01T00:00:00Z')"#,
    )
    .bind(id(PHONE)?)
    .bind(id(PROJECT)?)
    .bind(id(USER)?)
    .execute(pool)
    .await?;
    let phone = store
        .get_push_device(PHONE)
        .await?
        .ok_or("the device is not read")?;
    assert_eq!(
        (
            phone.device_token.as_str(),
            phone.platform.as_str(),
            phone.device_name.as_deref(),
            phone.is_verified,
            phone.critical_alerts_enabled,
            phone.critical_alert_sound.as_str(),
            phone.critical_alert_volume,
        ),
        (
            "fcm-token",
            "android",
            Some("Pixel"),
            true,
            true,
            "siren",
            40
        )
    );

    store.upsert_push_device(device(TABLET, USER)).await?;
    store
        .upsert_push_device(device(OTHERS_PHONE, OTHER_USER))
        .await?;
    let tablet: (String, i32, String, i32) = sqlx::query_as(
        r#"SELECT "criticalAlertSound", "criticalAlertVolume", "deviceType", "version"
           FROM "UserPush" WHERE "_id" = $1"#,
    )
    .bind(id(TABLET)?)
    .fetch_one(pool)
    .await?;
    assert_eq!(tablet, ("default".to_string(), 100, "ios".to_string(), 1));
    let mut louder = device(TABLET, USER);
    louder.device_name = Some("Olive's iPad".to_string());
    louder.critical_alert_sound = "klaxon".to_string();
    louder.critical_alert_volume = 30;
    store.upsert_push_device(louder.clone()).await?;
    store.upsert_push_device(louder).await?;
    let tablet: (String, i32, Option<String>, i32) = sqlx::query_as(
        r#"SELECT "criticalAlertSound", "criticalAlertVolume", "deviceName", "version"
           FROM "UserPush" WHERE "_id" = $1"#,
    )
    .bind(id(TABLET)?)
    .fetch_one(pool)
    .await?;
    assert_eq!(
        tablet,
        (
            "klaxon".to_string(),
            30,
            Some("Olive's iPad".to_string()),
            2
        )
    );
    // A change writes what it states, and the rest stays. One that states nothing new is
    // written all the same: the device was heard from.
    let before = last_written(pool, TABLET).await?;
    let quieter = PushDeviceChange {
        critical_alert_volume: Some(20),
        ..PushDeviceChange::default()
    };
    assert!(store.change_push_device(TABLET, quieter.clone()).await?);
    let heard_from = last_written(pool, TABLET).await?;
    assert!(heard_from > before);
    assert!(store.change_push_device(TABLET, quieter).await?);
    assert!(last_written(pool, TABLET).await? > heard_from);
    // One that asks how the device is, is written only while it is so.
    let gone = PushDeviceChange {
        is_verified: Some(false),
        only_with_token: Some("another token".to_string()),
        ..PushDeviceChange::default()
    };
    assert!(!store.change_push_device(TABLET, gone).await?);
    let renewed = PushDeviceChange {
        device_token: Some("ExponentPushToken[renewed]".to_string()),
        platform: Some("android".to_string()),
        device_name: Some("Olive's tablet".to_string()),
        critical_alerts_enabled: Some(true),
        critical_alert_sound: Some("rising".to_string()),
        only_with_token: Some(format!("ExponentPushToken[{TABLET}]")),
        only_while_verified: Some(false),
        ..PushDeviceChange::default()
    };
    assert!(!store.change_push_device(TABLET, renewed.clone()).await?);
    let renewed = PushDeviceChange {
        only_while_verified: Some(true),
        ..renewed
    };
    assert!(store.change_push_device(TABLET, renewed).await?);
    let tablet = store
        .get_push_device(TABLET)
        .await?
        .ok_or("the device is not read")?;
    assert_eq!(
        (
            tablet.device_token.as_str(),
            tablet.platform.as_str(),
            tablet.device_name.as_deref(),
            tablet.is_verified,
            tablet.critical_alerts_enabled,
            tablet.critical_alert_sound.as_str(),
            tablet.critical_alert_volume,
        ),
        (
            "ExponentPushToken[renewed]",
            "android",
            Some("Olive's tablet"),
            true,
            true,
            "rising",
            20
        )
    );
    for row in [MISSING, "not-a-uuid"] {
        assert!(
            !store
                .change_push_device(row, PushDeviceChange::default())
                .await?
        );
    }

    let mine: Vec<String> = store
        .list_push_devices_for_user(USER)
        .await?
        .into_iter()
        .map(|d| d.id)
        .collect();
    assert_eq!(mine, [PHONE, TABLET]);
    assert!(store
        .list_push_devices_for_user("not-a-uuid")
        .await?
        .is_empty());
    assert!(store.get_push_device("not-a-uuid").await?.is_none());
    assert!(store.delete_push_device(TABLET).await?);
    assert!(!store.delete_push_device(TABLET).await?);
    assert!(!store.delete_push_device("not-a-uuid").await?);

    for (row, name, transport, enabled, everyone, created) in [
        (
            BRIDGE,
            "Bridge",
            "mqtt",
            true,
            false,
            "2026-01-02T00:00:00Z",
        ),
        (PAGER, "Pager", "http", false, true, "2026-01-01T00:00:00Z"),
    ] {
        sqlx::query(
            r#"INSERT INTO "CustomNotificationChannel" ("_id", "name", "transport", "webhookUrl",
               "secret", "isEnabled", "pageEveryoneByDefault", "version", "createdAt")
               VALUES ($1, $2, $3, 'encrypted', 'encrypted', $4, $5, 1, $6)"#,
        )
        .bind(id(row)?)
        .bind(name)
        .bind(transport)
        .bind(enabled)
        .bind(everyone)
        .bind(time(created)?)
        .execute(pool)
        .await?;
    }
    let channels: Vec<(String, String, String, bool, bool)> = store
        .list_custom_notification_channels()
        .await?
        .into_iter()
        .map(|c| {
            (
                c.id,
                c.name,
                c.channel_type,
                c.enabled,
                c.page_everyone_by_default,
            )
        })
        .collect();
    assert_eq!(
        channels,
        [
            (
                PAGER.to_string(),
                "Pager".to_string(),
                "http".to_string(),
                false,
                true
            ),
            (
                BRIDGE.to_string(),
                "Bridge".to_string(),
                "mqtt".to_string(),
                true,
                false
            ),
        ]
    );
    Ok(())
}

/// A database that cannot be reached is said so, in ou-auth's words.
async fn a_database_that_cannot_be_reached_is_said_so(pool: &PgPool) -> TestResult {
    let store = store(pool);
    pool.close().await;
    let unavailable = |result: Result<(), DomainError>| matches!(result, Err(DomainError::ServiceUnavailable(m)) if m == STORE_UNAVAILABLE_MESSAGE);
    let email = VerificationChannelKind::Email;
    assert!(unavailable(
        store
            .get_notification_channel(email, EMAIL)
            .await
            .map(|_| ())
    ));
    assert!(unavailable(
        store
            .list_notification_channels_for_user(PROJECT, USER)
            .await
            .map(|_| ())
    ));
    assert!(unavailable(
        store
            .upsert_notification_channel(email_record(EMAIL, None))
            .await
    ));
    assert!(unavailable(
        store
            .delete_notification_channel(email, EMAIL)
            .await
            .map(|_| ())
    ));
    assert!(unavailable(
        store
            .atomic_record_failed_verification_attempt(email, EMAIL, 5)
            .await
            .map(|_| ())
    ));
    assert!(unavailable(
        store.get_telegram_channel(TELEGRAM).await.map(|_| ())
    ));
    assert!(unavailable(
        store
            .replace_telegram_verification_token(TELEGRAM, "rotated", TELEGRAM_TOKEN)
            .await
            .map(|_| ())
    ));
    assert!(unavailable(
        store
            .get_testable_channel("webhook", WEBHOOK)
            .await
            .map(|_| ())
    ));
    assert!(unavailable(store.get_push_device(PHONE).await.map(|_| ())));
    assert!(unavailable(
        store.list_push_devices_for_user(USER).await.map(|_| ())
    ));
    assert!(unavailable(
        store.upsert_push_device(device(PHONE, USER)).await
    ));
    assert!(unavailable(
        store
            .change_push_device(PHONE, PushDeviceChange::default())
            .await
            .map(|_| ())
    ));
    assert!(unavailable(
        store.delete_push_device(PHONE).await.map(|_| ())
    ));
    assert!(unavailable(
        store.list_custom_notification_channels().await.map(|_| ())
    ));
    Ok(())
}

/// A code that did not go out is taken off its row, and only that code: a newer one stays, and a
/// row that is gone is not made again.
#[tokio::test]
async fn verification_codes_that_did_not_go_out_are_taken_off_alone() -> TestResult {
    let (_db, pool) = or_skip!(pool().await?);
    people(&pool).await?;
    let store = store(&pool);
    for (kind, table, address_column, row, address) in [
        (
            VerificationChannelKind::Email,
            "UserEmail",
            "email",
            EMAIL,
            "ada@example.com",
        ),
        (
            VerificationChannelKind::Sms,
            "UserSMS",
            "phone",
            SMS,
            "+15551230100",
        ),
        (
            VerificationChannelKind::Call,
            "UserCall",
            "phone",
            CALL,
            "+15551230101",
        ),
        (
            VerificationChannelKind::WhatsApp,
            "UserWhatsApp",
            "phone",
            WHATSAPP,
            "+15551230102",
        ),
        (
            VerificationChannelKind::IncomingCallNumber,
            "UserIncomingCallNumber",
            "phone",
            INCOMING,
            "+15551230103",
        ),
    ] {
        let digest = compute_verification_code_digest(SECRET, row, "123456");
        NodeChannel {
            table,
            address_column,
            row,
            user: USER,
            address,
            code: &digest,
            expires: Some("2026-01-01T00:15:00Z"),
            created: "2026-01-01T00:00:00Z",
        }
        .write(&pool)
        .await?;
        let before = store.get_notification_channel(kind, row).await?;
        let mut expected = before.ok_or("the row that was just written")?;

        let newer = compute_verification_code_digest(SECRET, row, "654321");
        for (row, code) in [(row, &newer), (MISSING, &digest)] {
            assert!(!store.take_off_verification_code(kind, row, code).await?);
        }
        let same = store.get_notification_channel(kind, row).await?;
        assert_eq!(
            serde_json::to_value(&same)?,
            serde_json::to_value(&expected)?
        );

        assert!(store.take_off_verification_code(kind, row, &digest).await?);
        expected.verification_code_digest = None;
        expected.verification_code_expires_at_ms = None;
        let after = store.get_notification_channel(kind, row).await?;
        assert_eq!(
            serde_json::to_value(&after)?,
            serde_json::to_value(&expected)?
        );
        assert!(!store.take_off_verification_code(kind, row, &digest).await?);
    }
    assert!(
        !store
            .take_off_verification_code(VerificationChannelKind::Sms, "not-a-uuid", "a code")
            .await?
    );
    Ok(())
}
