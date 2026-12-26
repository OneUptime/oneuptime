//! A person's notification channels, kept in Node's tables: the five a code
//! verifies (`UserEmail`, `UserSMS`, `UserCall`, `UserWhatsApp` and
//! `UserIncomingCallNumber`), Telegram's (`UserTelegram`), the workspace and
//! webhook channels a test message goes to (`UserSlack`,
//! `UserMicrosoftTeams`, `UserMattermost`, `UserWebhook`), push devices
//! (`UserPush`), and the server's custom channels
//! (`CustomNotificationChannel`, which no project owns).
//!
//! How many rules use a channel is counted from the rules that name it
//! (`UserNotificationRule`), as Node counts them; deleting a channel takes
//! them with it, by their foreign keys. A row's `verificationCode` is never
//! null in Node's tables: a row with no live code holds a digest no code
//! makes (`ChannelVerification.getClearedCodeFields`), and has no expiry. So
//! a digest is read only from a row whose code has an expiry, and a record
//! with none is written with a fresh unusable digest. A webhook's address and
//! the secret its requests are signed with are encrypted at rest, as Node
//! encrypts them, and read with the store's encryption secret.
//!
//! Kept in none of them, so read as nothing and never written: why a code
//! last failed to go out (Node tells whoever asked, and keeps nothing).

use super::{
    failed, flag, id_of, ms_of, optional_id, required_id, text, unsigned, uuid_text, PgCoreStore,
    SYSTEM_ACTOR,
};
use crate::state::{
    ChannelStore, CustomNotificationChannelRecord, FailedAttemptIncrement,
    NotificationChannelRecord, NotificationDeletionImpact, PushDeviceChange, PushDeviceRecord,
    TelegramChannelRecord, TestableChannelRecord, VerificationChannelKind,
};
use crate::DomainError;
use async_trait::async_trait;
use ou_auth::way_to_be_paged::WayToBePaged;
use ou_notifications::user_notification_rule_defaults::VerifiedNotificationMethod;
use rand::RngCore;
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Row};
use std::collections::HashSet;
use uuid::Uuid;

/// Every kind of channel a code verifies, in the order a person's channels
/// are listed.
const VERIFIABLE_KINDS: [VerificationChannelKind; 5] = [
    VerificationChannelKind::Email,
    VerificationChannelKind::Sms,
    VerificationChannelKind::Call,
    VerificationChannelKind::WhatsApp,
    VerificationChannelKind::IncomingCallNumber,
];

/// Where one kind of verifiable channel is kept.
struct Verifiable {
    /// Its table.
    table: &'static str,
    /// The column holding its address or number.
    address: &'static str,
    /// The column of a rule naming it; the incoming-call number is named by
    /// no rule.
    rule_column: Option<&'static str>,
    /// Whether the table says an administrator added a row; the
    /// incoming-call number's does not.
    says_added_by_admin: bool,
}

const fn verifiable(kind: VerificationChannelKind) -> Verifiable {
    match kind {
        VerificationChannelKind::Email => Verifiable {
            table: "UserEmail",
            address: "email",
            rule_column: Some("userEmailId"),
            says_added_by_admin: true,
        },
        VerificationChannelKind::Sms => Verifiable {
            table: "UserSMS",
            address: "phone",
            rule_column: Some("userSmsId"),
            says_added_by_admin: true,
        },
        VerificationChannelKind::Call => Verifiable {
            table: "UserCall",
            address: "phone",
            rule_column: Some("userCallId"),
            says_added_by_admin: true,
        },
        VerificationChannelKind::WhatsApp => Verifiable {
            table: "UserWhatsApp",
            address: "phone",
            rule_column: Some("userWhatsAppId"),
            says_added_by_admin: true,
        },
        VerificationChannelKind::IncomingCallNumber => Verifiable {
            table: "UserIncomingCallNumber",
            address: "phone",
            rule_column: None,
            says_added_by_admin: false,
        },
    }
}

/// The rows of `kind` that `filter` picks, oldest first, with how many
/// rules name each.
fn select_verifiable(kind: VerificationChannelKind, filter: &str) -> String {
    let v = verifiable(kind);
    let added = if v.says_added_by_admin {
        r#"c."isAddedByAdmin""#
    } else {
        "false"
    };
    let rules = v.rule_column.map_or_else(
        || "0::bigint".to_string(),
        |column| {
            format!(
                r#"(SELECT COUNT(*) FROM "UserNotificationRule" r
                   WHERE r."{column}" = c."_id" AND r."deletedAt" IS NULL)"#
            )
        },
    );
    format!(
        r#"SELECT c."_id", c."projectId", c."userId", c."{address}" AS "address",
           c."isVerified", {added} AS "isAddedByAdmin", c."verificationCode",
           c."verificationCodeExpiresAt", c."verificationFailedAttempts",
           c."verificationCodeSentAt", {rules} AS "rules"
           FROM "{table}" c WHERE c."deletedAt" IS NULL AND {filter}
           ORDER BY c."createdAt", c."_id""#,
        address = v.address,
        table = v.table,
    )
}

/// A row of `kind` written as given, and nothing when nothing changed. Its
/// code is compared only while it is live: a row with none keeps the
/// unusable digest it holds.
fn upsert_verifiable(kind: VerificationChannelKind) -> String {
    let v = verifiable(kind);
    let (added_column, added_value, added_set, added_old, added_new) = if v.says_added_by_admin {
        (
            r#", "isAddedByAdmin""#,
            ", $11",
            r#", "isAddedByAdmin" = EXCLUDED."isAddedByAdmin""#,
            r#", c."isAddedByAdmin""#,
            r#", EXCLUDED."isAddedByAdmin""#,
        )
    } else {
        ("", "", "", "", "")
    };
    format!(
        r#"INSERT INTO "{table}" AS c ("_id", "projectId", "userId", "{address}", "isVerified",
             "verificationCode", "verificationCodeExpiresAt", "verificationFailedAttempts",
             "verificationCodeSentAt", "createdByActorType", "version", "createdAt",
             "updatedAt"{added_column})
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 1, now(), now(){added_value})
           ON CONFLICT ("_id") DO UPDATE SET "{address}" = EXCLUDED."{address}",
             "isVerified" = EXCLUDED."isVerified", "verificationCode" = EXCLUDED."verificationCode",
             "verificationCodeExpiresAt" = EXCLUDED."verificationCodeExpiresAt",
             "verificationFailedAttempts" = EXCLUDED."verificationFailedAttempts",
             "verificationCodeSentAt" = EXCLUDED."verificationCodeSentAt"{added_set},
             "version" = c."version" + 1, "updatedAt" = now()
           WHERE (c."{address}", c."isVerified", c."verificationCodeExpiresAt",
             c."verificationFailedAttempts", c."verificationCodeSentAt",
             CASE WHEN c."verificationCodeExpiresAt" IS NULL THEN NULL
               ELSE c."verificationCode" END{added_old})
             IS DISTINCT FROM (EXCLUDED."{address}", EXCLUDED."isVerified",
             EXCLUDED."verificationCodeExpiresAt", EXCLUDED."verificationFailedAttempts",
             EXCLUDED."verificationCodeSentAt",
             CASE WHEN EXCLUDED."verificationCodeExpiresAt" IS NULL THEN NULL
               ELSE EXCLUDED."verificationCode" END{added_new})"#,
        table = v.table,
        address = v.address,
    )
}

/// One more failed guess on a row of `kind`, and its code burned - a digest
/// no code makes, and no expiry - on the guess that reaches `$2`
/// (`atomicIncrementColumnValueByOneAndGetValue`, then
/// `getClearedCodeFields`).
fn count_failed_guess(kind: VerificationChannelKind) -> String {
    format!(
        r#"UPDATE "{table}" SET
             "verificationFailedAttempts" = COALESCE("verificationFailedAttempts", 0) + 1,
             "verificationCode" = CASE WHEN COALESCE("verificationFailedAttempts", 0) + 1 >= $2
               THEN $3 ELSE "verificationCode" END,
             "verificationCodeExpiresAt" = CASE
               WHEN COALESCE("verificationFailedAttempts", 0) + 1 >= $2 THEN NULL
               ELSE "verificationCodeExpiresAt" END
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           RETURNING "verificationFailedAttempts""#,
        table = verifiable(kind).table,
    )
}

/// The code `$2` taken off a row of `kind` that still has it: `$3` is a digest no code makes.
fn take_off_code(kind: VerificationChannelKind) -> String {
    format!(
        r#"UPDATE "{table}" SET "verificationCode" = $3, "verificationCodeExpiresAt" = NULL,
             "version" = "version" + 1, "updatedAt" = now()
           WHERE "_id" = $1 AND "deletedAt" IS NULL AND "verificationCode" = $2"#,
        table = verifiable(kind).table,
    )
}

/// A Telegram row's new token in place of the one it has. The bot links a chat with the same
/// condition the other way round, so a chat is never linked with a token that was replaced, and
/// a token is never replaced on a row whose chat was linked.
const REPLACE_TELEGRAM_TOKEN: &str = r#"
    UPDATE "UserTelegram" SET "verificationCode" = $3, "version" = "version" + 1,
      "updatedAt" = now()
    WHERE "_id" = $1 AND "deletedAt" IS NULL AND "isVerified" = false
      AND "verificationCode" = $2"#;

/// A push device's columns.
const PUSH_COLUMNS: &str = r#"SELECT "_id", "projectId", "userId", "deviceToken", "deviceType",
    "deviceName", "isVerified", "isCriticalAlertEnabled", "criticalAlertSound",
    "criticalAlertVolume"
    FROM "UserPush" WHERE "deletedAt" IS NULL AND "#;

/// A push device written as given, and nothing when nothing changed.
const UPSERT_PUSH: &str = r#"
    INSERT INTO "UserPush" AS p ("_id", "projectId", "userId", "deviceToken", "deviceType",
      "deviceName", "isVerified", "isCriticalAlertEnabled", "criticalAlertSound",
      "criticalAlertVolume", "createdByActorType", "version", "createdAt", "updatedAt")
    VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 1, now(), now())
    ON CONFLICT ("_id") DO UPDATE SET "deviceToken" = EXCLUDED."deviceToken",
      "deviceType" = EXCLUDED."deviceType", "deviceName" = EXCLUDED."deviceName",
      "isVerified" = EXCLUDED."isVerified",
      "isCriticalAlertEnabled" = EXCLUDED."isCriticalAlertEnabled",
      "criticalAlertSound" = EXCLUDED."criticalAlertSound",
      "criticalAlertVolume" = EXCLUDED."criticalAlertVolume",
      "version" = p."version" + 1, "updatedAt" = now()
    WHERE (p."deviceToken", p."deviceType", p."deviceName", p."isVerified",
      p."isCriticalAlertEnabled", p."criticalAlertSound", p."criticalAlertVolume")
      IS DISTINCT FROM (EXCLUDED."deviceToken", EXCLUDED."deviceType",
      EXCLUDED."deviceName", EXCLUDED."isVerified", EXCLUDED."isCriticalAlertEnabled",
      EXCLUDED."criticalAlertSound", EXCLUDED."criticalAlertVolume")"#;

/// A change of a push device (`PushDeviceChange`), written only while the device is still as
/// the change asks. `updatedAt` is written with it whatever it changes: it says when the device
/// was last heard from.
const CHANGE_PUSH: &str = r#"
    UPDATE "UserPush" SET "deviceToken" = COALESCE($2, "deviceToken"),
      "deviceType" = COALESCE($3, "deviceType"), "deviceName" = COALESCE($4, "deviceName"),
      "isVerified" = COALESCE($5, "isVerified"),
      "isCriticalAlertEnabled" = COALESCE($6, "isCriticalAlertEnabled"),
      "criticalAlertSound" = COALESCE($7, "criticalAlertSound"),
      "criticalAlertVolume" = COALESCE($8, "criticalAlertVolume"),
      "version" = "version" + 1, "updatedAt" = now()
    WHERE "_id" = $1 AND "deletedAt" IS NULL AND ($9::text IS NULL OR "deviceToken" = $9)
      AND ($10::boolean IS NULL OR "isVerified" = $10)
    RETURNING "projectId", "userId""#;

/// A digest no code makes, for a row with no live code
/// (`VerificationCode.generateUnusableHash`).
fn unusable_digest() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// A count column, as a record keeps one.
fn count_of(row: &PgRow, column: &str) -> Result<u32, sqlx::Error> {
    Ok(u32::try_from(row.try_get::<i64, _>(column)?).unwrap_or(u32::MAX))
}

fn channel_of(
    kind: VerificationChannelKind,
    row: &PgRow,
) -> Result<NotificationChannelRecord, sqlx::Error> {
    let expires_at = ms_of(row, "verificationCodeExpiresAt")?;
    Ok(NotificationChannelRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        kind,
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        user_id: uuid_text(row, "userId")?.unwrap_or_default(),
        address: text(row, "address")?,
        is_verified: flag(row, "isVerified")?,
        is_added_by_admin: flag(row, "isAddedByAdmin")?,
        verification_code_digest: match expires_at {
            Some(_) => Some(text(row, "verificationCode")?),
            None => None,
        },
        verification_code_expires_at_ms: expires_at,
        verification_failed_attempts: u32::try_from(unsigned(row, "verificationFailedAttempts")?)
            .unwrap_or(u32::MAX),
        verification_code_sent_at_ms: ms_of(row, "verificationCodeSentAt")?,
        last_send_error: None,
        referenced_by_rules_count: count_of(row, "rules")?,
    })
}

fn telegram_of(row: &PgRow) -> Result<TelegramChannelRecord, sqlx::Error> {
    Ok(TelegramChannelRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        user_id: uuid_text(row, "userId")?.unwrap_or_default(),
        chat_id: text(row, "telegramChatId")?,
        verification_token: text(row, "verificationCode")?,
        is_verified: flag(row, "isVerified")?,
    })
}

fn push_of(row: &PgRow) -> Result<PushDeviceRecord, sqlx::Error> {
    Ok(PushDeviceRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        user_id: uuid_text(row, "userId")?.unwrap_or_default(),
        device_token: text(row, "deviceToken")?,
        platform: text(row, "deviceType")?,
        device_name: row.try_get("deviceName")?,
        is_verified: flag(row, "isVerified")?,
        critical_alerts_enabled: flag(row, "isCriticalAlertEnabled")?,
        critical_alert_sound: row.try_get("criticalAlertSound")?,
        critical_alert_volume: row.try_get("criticalAlertVolume")?,
    })
}

/// Extracts digits from a phone string for Node's `Phone.isSameNumber`.
fn phone_digits(phone: &str) -> String {
    phone.chars().filter(char::is_ascii_digit).collect()
}

/// Maps a verifiable channel kind to the shared notification-rule method, or
/// `None` for incoming-call numbers (which have no on-call notification rules).
const fn verified_method_for_kind(
    kind: VerificationChannelKind,
    channel_id: Uuid,
) -> Option<VerifiedNotificationMethod> {
    match kind {
        VerificationChannelKind::Email => Some(VerifiedNotificationMethod::Email(channel_id)),
        VerificationChannelKind::Sms => Some(VerifiedNotificationMethod::Sms(channel_id)),
        VerificationChannelKind::Call => Some(VerifiedNotificationMethod::Call(channel_id)),
        VerificationChannelKind::WhatsApp => Some(VerifiedNotificationMethod::WhatsApp(channel_id)),
        VerificationChannelKind::IncomingCallNumber => None,
    }
}

/// The verified channel, if a rule can name one of its kind.
fn verified_channel(
    project_id: &str,
    user_id: &str,
    kind: VerificationChannelKind,
    channel_id: &str,
) -> Option<WayToBePaged> {
    Some(WayToBePaged {
        project_id: id_of(project_id)?,
        user_id: id_of(user_id)?,
        method: verified_method_for_kind(kind, id_of(channel_id)?)?,
    })
}

async fn write_channel(
    conn: &mut PgConnection,
    record: &NotificationChannelRecord,
) -> Result<(), DomainError> {
    let code = record
        .verification_code_digest
        .clone()
        .unwrap_or_else(unusable_digest);
    sqlx::query(sqlx::AssertSqlSafe(upsert_verifiable(record.kind)))
        .bind(required_id(&record.id)?)
        .bind(required_id(&record.project_id)?)
        .bind(optional_id(Some(&record.user_id))?)
        .bind(&record.address)
        .bind(record.is_verified)
        .bind(code)
        .bind(record.verification_code_expires_at_ms.and_then(super::at))
        .bind(i32::try_from(record.verification_failed_attempts).unwrap_or(i32::MAX))
        .bind(record.verification_code_sent_at_ms.and_then(super::at))
        .bind(SYSTEM_ACTOR)
        .bind(record.is_added_by_admin)
        .execute(conn)
        .await
        .map_err(failed)?;
    Ok(())
}

/// The table of a workspace or webhook channel, and what is read of a row for a test: where the
/// message goes, whether the account is proved to be the person's, and the secret a request is
/// signed with. A chat tool sends to an account's id. Its name is what people read, and would
/// reach nobody, or whoever took it since.
const fn testable(kind: &str) -> Option<(&'static str, &'static str)> {
    Some(match kind.as_bytes() {
        b"slack" => (
            "UserSlack",
            r#""slackUserId" AS "target", "isVerified", NULL::text AS "secret""#,
        ),
        b"microsoft-teams" => (
            "UserMicrosoftTeams",
            r#""microsoftTeamsUserId" AS "target", "isVerified", NULL::text AS "secret""#,
        ),
        b"mattermost" => (
            "UserMattermost",
            r#""mattermostUserId" AS "target", "isVerified", NULL::text AS "secret""#,
        ),
        b"webhook" => (
            "UserWebhook",
            r#""webhookUrl" AS "target", true AS "isVerified", "secret""#,
        ),
        _ => return None,
    })
}

impl PgCoreStore {
    /// A value kept encrypted at rest, read with this store's secret, or with
    /// the previous one while it is rotated (Node's `DatabaseService.decrypt`),
    /// and as it is where it was stored before its column was kept encrypted;
    /// empty when there is no secret to read it with.
    fn read_stored(&self, stored: &str) -> String {
        ou_crypto::read_stored_value(
            stored,
            self.encryption_secret.as_deref().unwrap_or_default(),
            self.previous_encryption_secret.as_deref(),
        )
        .unwrap_or_else(|| {
            tracing::warn!("ou-domain-core could not decrypt a value kept encrypted at rest.");
            String::new()
        })
    }
}

#[async_trait]
impl ChannelStore for PgCoreStore {
    async fn get_notification_channel(
        &self,
        kind: VerificationChannelKind,
        id: &str,
    ) -> Result<Option<NotificationChannelRecord>, DomainError> {
        let Some(id) = id_of(id) else {
            return Ok(None);
        };
        let row = sqlx::query(sqlx::AssertSqlSafe(select_verifiable(
            kind,
            r#"c."_id" = $1"#,
        )))
        .bind(id)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        row.map(|row| channel_of(kind, &row))
            .transpose()
            .map_err(failed)
    }

    async fn list_notification_channels_for_user(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Vec<NotificationChannelRecord>, DomainError> {
        let (Some(project), Some(user)) = (id_of(project_id), id_of(user_id)) else {
            return Ok(Vec::new());
        };
        let mut channels = Vec::new();
        for kind in VERIFIABLE_KINDS {
            let rows = sqlx::query(sqlx::AssertSqlSafe(select_verifiable(
                kind,
                r#"c."projectId" = $1 AND c."userId" = $2"#,
            )))
            .bind(project)
            .bind(user)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;
            for row in &rows {
                channels.push(channel_of(kind, row).map_err(failed)?);
            }
        }
        Ok(channels)
    }

    async fn upsert_notification_channel(
        &self,
        record: NotificationChannelRecord,
    ) -> Result<(), DomainError> {
        let mut conn = self.pool().acquire().await.map_err(failed)?;
        write_channel(&mut conn, &record).await
    }

    async fn verify_notification_channel(
        &self,
        record: NotificationChannelRecord,
    ) -> Result<(), DomainError> {
        let mut write = self.pool().begin().await.map_err(failed)?;
        write_channel(&mut write, &record).await?;
        let (project, user) = (&record.project_id, &record.user_id);
        if let Some(verified) = verified_channel(project, user, record.kind, &record.id) {
            verified.queue_on(&mut write).await.map_err(failed)?;
        }
        write.commit().await.map_err(failed)
    }

    async fn delete_notification_channel(
        &self,
        kind: VerificationChannelKind,
        id: &str,
    ) -> Result<bool, DomainError> {
        let Some(id) = id_of(id) else {
            return Ok(false);
        };
        let statement = format!(
            r#"DELETE FROM "{}" WHERE "_id" = $1"#,
            verifiable(kind).table
        );
        let done = sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .bind(id)
            .execute(self.pool())
            .await
            .map_err(failed)?;
        Ok(done.rows_affected() > 0)
    }

    async fn atomic_record_failed_verification_attempt(
        &self,
        kind: VerificationChannelKind,
        id: &str,
        max_attempts: u32,
    ) -> Result<FailedAttemptIncrement, DomainError> {
        let not_found = || DomainError::NotFound("Channel not found.".to_string());
        let id = id_of(id).ok_or_else(not_found)?;
        let attempts: Option<i32> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(count_failed_guess(kind)))
                .bind(id)
                .bind(i32::try_from(max_attempts).unwrap_or(i32::MAX))
                .bind(unusable_digest())
                .fetch_optional(self.pool())
                .await
                .map_err(failed)?;
        let attempts = attempts.ok_or_else(not_found)?;
        let failed_attempts = u32::try_from(attempts).unwrap_or(0);
        Ok(FailedAttemptIncrement {
            failed_attempts,
            challenge_burned: failed_attempts >= max_attempts,
        })
    }

    async fn take_off_verification_code(
        &self,
        kind: VerificationChannelKind,
        id: &str,
        digest: &str,
    ) -> Result<bool, DomainError> {
        let Some(id) = id_of(id) else {
            return Ok(false);
        };
        let done = sqlx::query(sqlx::AssertSqlSafe(take_off_code(kind)))
            .bind(id)
            .bind(digest)
            .bind(unusable_digest())
            .execute(self.pool())
            .await
            .map_err(failed)?;
        Ok(done.rows_affected() > 0)
    }

    async fn get_telegram_channel(
        &self,
        id: &str,
    ) -> Result<Option<TelegramChannelRecord>, DomainError> {
        let Some(id) = id_of(id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "userId", "telegramChatId", "verificationCode",
               "isVerified" FROM "UserTelegram" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        row.as_ref().map(telegram_of).transpose().map_err(failed)
    }

    async fn replace_telegram_verification_token(
        &self,
        id: &str,
        current: &str,
        new: &str,
    ) -> Result<bool, DomainError> {
        let Some(id) = id_of(id) else {
            return Ok(false);
        };
        let done = sqlx::query(REPLACE_TELEGRAM_TOKEN)
            .bind(id)
            .bind(current)
            .bind(new)
            .execute(self.pool())
            .await
            .map_err(failed)?;
        Ok(done.rows_affected() > 0)
    }

    async fn get_testable_channel(
        &self,
        kind: &str,
        id: &str,
    ) -> Result<Option<TestableChannelRecord>, DomainError> {
        let kind = kind.trim().to_ascii_lowercase();
        let (Some((table, columns)), Some(id)) = (testable(&kind), id_of(id)) else {
            return Ok(None);
        };
        let statement = format!(
            r#"SELECT "_id", "projectId", "userId", {columns} FROM "{table}"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .bind(id)
            .fetch_optional(self.pool())
            .await
            .map_err(failed)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let read = || -> Result<TestableChannelRecord, sqlx::Error> {
            let target = text(&row, "target")?;
            Ok(TestableChannelRecord {
                id: row.try_get::<Uuid, _>("_id")?.to_string(),
                kind: kind.clone(),
                project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
                user_id: uuid_text(&row, "userId")?.unwrap_or_default(),
                target: if table == "UserWebhook" {
                    self.read_stored(&target)
                } else {
                    target
                },
                is_verified: flag(&row, "isVerified")?,
                secret: row
                    .try_get::<Option<String>, _>("secret")?
                    .map(|secret| self.read_stored(&secret))
                    .filter(|secret| !secret.is_empty()),
            })
        };
        read().map(Some).map_err(failed)
    }

    async fn get_push_device(&self, id: &str) -> Result<Option<PushDeviceRecord>, DomainError> {
        let Some(id) = id_of(id) else {
            return Ok(None);
        };
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(r#"{PUSH_COLUMNS} "_id" = $1"#)))
            .bind(id)
            .fetch_optional(self.pool())
            .await
            .map_err(failed)?;
        row.as_ref().map(push_of).transpose().map_err(failed)
    }

    async fn list_push_devices_for_user(
        &self,
        user_id: &str,
    ) -> Result<Vec<PushDeviceRecord>, DomainError> {
        let Some(user) = id_of(user_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"{PUSH_COLUMNS} "userId" = $1 ORDER BY "createdAt", "_id""#
        )))
        .bind(user)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;
        rows.iter()
            .map(push_of)
            .collect::<Result<_, _>>()
            .map_err(failed)
    }

    async fn upsert_push_device(&self, device: PushDeviceRecord) -> Result<(), DomainError> {
        let (id, project_id) = (required_id(&device.id)?, required_id(&device.project_id)?);
        let user = optional_id(Some(&device.user_id))?;
        let mut write = self.pool().begin().await.map_err(failed)?;
        sqlx::query(UPSERT_PUSH)
            .bind(id)
            .bind(project_id)
            .bind(user)
            .bind(&device.device_token)
            .bind(&device.platform)
            .bind(&device.device_name)
            .bind(device.is_verified)
            .bind(device.critical_alerts_enabled)
            .bind(&device.critical_alert_sound)
            .bind(device.critical_alert_volume)
            .bind(SYSTEM_ACTOR)
            .execute(&mut *write)
            .await
            .map_err(failed)?;
        if let Some(user_id) = user.filter(|_| device.is_verified) {
            let method = VerifiedNotificationMethod::Push(id);
            let verified = WayToBePaged {
                project_id,
                user_id,
                method,
            };
            verified.queue_on(&mut write).await.map_err(failed)?;
        }
        write.commit().await.map_err(failed)
    }

    async fn change_push_device(
        &self,
        id: &str,
        change: PushDeviceChange,
    ) -> Result<bool, DomainError> {
        let Some(id) = id_of(id) else {
            return Ok(false);
        };
        let mut write = self.pool().begin().await.map_err(failed)?;
        let changed: Option<(Uuid, Option<Uuid>)> = sqlx::query_as(CHANGE_PUSH)
            .bind(id)
            .bind(change.device_token)
            .bind(change.platform)
            .bind(change.device_name)
            .bind(change.is_verified)
            .bind(change.critical_alerts_enabled)
            .bind(change.critical_alert_sound)
            .bind(change.critical_alert_volume)
            .bind(change.only_with_token)
            .bind(change.only_while_verified)
            .fetch_optional(&mut *write)
            .await
            .map_err(failed)?;
        if let (true, Some((project_id, Some(user_id)))) = (change.gives_default_rules, changed) {
            let method = VerifiedNotificationMethod::Push(id);
            let verified = WayToBePaged {
                project_id,
                user_id,
                method,
            };
            verified.queue_on(&mut write).await.map_err(failed)?;
        }
        write.commit().await.map_err(failed)?;
        Ok(changed.is_some())
    }

    async fn delete_push_device(&self, id: &str) -> Result<bool, DomainError> {
        let Some(id) = id_of(id) else {
            return Ok(false);
        };
        let done = sqlx::query(r#"DELETE FROM "UserPush" WHERE "_id" = $1"#)
            .bind(id)
            .execute(self.pool())
            .await
            .map_err(failed)?;
        Ok(done.rows_affected() > 0)
    }

    async fn list_custom_notification_channels(
        &self,
    ) -> Result<Vec<CustomNotificationChannelRecord>, DomainError> {
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "transport", "isEnabled", "pageEveryoneByDefault"
               FROM "CustomNotificationChannel" WHERE "deletedAt" IS NULL
               ORDER BY "createdAt", "_id""#,
        )
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;
        rows.iter()
            .map(|row| {
                Ok(CustomNotificationChannelRecord {
                    id: row.try_get::<Uuid, _>("_id")?.to_string(),
                    name: text(row, "name")?,
                    channel_type: text(row, "transport")?,
                    enabled: flag(row, "isEnabled")?,
                    page_everyone_by_default: flag(row, "pageEveryoneByDefault")?,
                })
            })
            .collect::<Result<_, sqlx::Error>>()
            .map_err(failed)
    }

    async fn create_default_notification_rules_for_channel(
        &self,
        project_id: &str,
        user_id: &str,
        kind: VerificationChannelKind,
        channel_id: &str,
    ) -> Result<u32, DomainError> {
        let Some(verified) = verified_channel(project_id, user_id, kind, channel_id) else {
            return Ok(0);
        };
        verified
            .give_rules(self.pool(), None)
            .await
            .map_err(|err| DomainError::Internal(err.to_string()))
    }

    async fn verify_matching_call_numbers_for_sms(
        &self,
        project_id: &str,
        user_id: &str,
        phone: &str,
    ) -> Result<u32, DomainError> {
        let target_digits = phone_digits(phone);
        if target_digits.is_empty() {
            return Ok(0);
        }
        let (Some(project), Some(user)) = (id_of(project_id), id_of(user_id)) else {
            return Ok(0);
        };
        let rows = sqlx::query(
            r#"SELECT "_id", "phone", "isAddedByAdmin", "createdByUserId"
               FROM "UserCall"
               WHERE "projectId" = $1 AND "userId" = $2
                 AND "isVerified" = false AND "deletedAt" IS NULL"#,
        )
        .bind(project)
        .bind(user)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;

        let mut verified = 0u32;
        for row in rows {
            let call_id: Uuid = row.try_get("_id").map_err(failed)?;
            let call_phone: String = text(&row, "phone").map_err(failed)?;
            let is_added_by_admin = flag(&row, "isAddedByAdmin").map_err(failed)?;
            let created_by: Option<Uuid> = row.try_get("createdByUserId").map_err(failed)?;
            // Self-added check: Node checks createdByUserId == userId; if createdByUserId
            // is NULL (seeded rows), ensure !isAddedByAdmin.
            let is_self_added = match created_by {
                Some(creator) => creator == user && !is_added_by_admin,
                None => !is_added_by_admin,
            };
            if !is_self_added || phone_digits(&call_phone) != target_digits {
                continue;
            }
            let mut write = self.pool().begin().await.map_err(failed)?;
            sqlx::query(
                r#"UPDATE "UserCall" SET
                     "isVerified" = true,
                     "verificationFailedAttempts" = 0,
                     "verificationCode" = $2,
                     "verificationCodeExpiresAt" = NULL,
                     "version" = "version" + 1,
                     "updatedAt" = now()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(call_id)
            .bind(unusable_digest())
            .execute(&mut *write)
            .await
            .map_err(failed)?;
            let number = WayToBePaged {
                project_id: project,
                user_id: user,
                method: VerifiedNotificationMethod::Call(call_id),
            };
            number.queue_on(&mut write).await.map_err(failed)?;
            write.commit().await.map_err(failed)?;
            if let Err(error) = number.give_rules(self.pool(), None).await {
                tracing::error!(%error, %call_id, "The default rules of a call number could not be written; a job does it.");
            }
            verified = verified.saturating_add(1);
        }
        Ok(verified)
    }

    async fn get_notification_method_deletion_impact(
        &self,
        project_id: &str,
        user_id: &str,
        kind: VerificationChannelKind,
        channel_id: &str,
    ) -> Result<NotificationDeletionImpact, DomainError> {
        let not_found = || DomainError::NotFound("Notification method not found.".to_string());
        let (Some(project), Some(user), Some(channel)) =
            (id_of(project_id), id_of(user_id), id_of(channel_id))
        else {
            return Err(not_found());
        };
        let exists = self
            .get_notification_channel(kind, channel_id)
            .await?
            .is_some_and(|c| {
                c.project_id.eq_ignore_ascii_case(project_id)
                    && c.user_id.eq_ignore_ascii_case(user_id)
            });
        if !exists {
            return Err(not_found());
        }

        let disable_fallback: Option<bool> = sqlx::query_scalar(
            r#"SELECT "disableOnCallNotificationFallback" FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        let is_fallback_enabled = !disable_fallback.unwrap_or(false);

        const RULE_LIMIT: i64 = 1000;
        let rule_rows = sqlx::query(
            r#"SELECT "ruleType", "incidentSeverityId", "alertSeverityId",
                      "userEmailId", "userSmsId", "userCallId", "userWhatsAppId"
               FROM "UserNotificationRule"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
               LIMIT $3"#,
        )
        .bind(project)
        .bind(user)
        .bind(RULE_LIMIT + 1)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;
        let is_truncated = i64::try_from(rule_rows.len()).unwrap_or(0) > RULE_LIMIT;

        let mut rules_deleted_count = 0u32;
        let mut deleted_cells: HashSet<(String, Option<Uuid>, Option<Uuid>)> = HashSet::new();
        let mut surviving_cells: HashSet<(String, Option<Uuid>, Option<Uuid>)> = HashSet::new();

        for row in rule_rows.iter().take(RULE_LIMIT as usize) {
            let rule_type: String = text(row, "ruleType").map_err(failed)?;
            let inc_sev: Option<Uuid> = row.try_get("incidentSeverityId").map_err(failed)?;
            let alert_sev: Option<Uuid> = row.try_get("alertSeverityId").map_err(failed)?;
            let matches_deleted = match kind {
                VerificationChannelKind::Email => {
                    row.try_get::<Option<Uuid>, _>("userEmailId")
                        .map_err(failed)?
                        == Some(channel)
                }
                VerificationChannelKind::Sms => {
                    row.try_get::<Option<Uuid>, _>("userSmsId")
                        .map_err(failed)?
                        == Some(channel)
                }
                VerificationChannelKind::Call => {
                    row.try_get::<Option<Uuid>, _>("userCallId")
                        .map_err(failed)?
                        == Some(channel)
                }
                VerificationChannelKind::WhatsApp => {
                    row.try_get::<Option<Uuid>, _>("userWhatsAppId")
                        .map_err(failed)?
                        == Some(channel)
                }
                VerificationChannelKind::IncomingCallNumber => false,
            };
            let is_shift_rule = matches!(
                rule_type.as_str(),
                "When user goes on call" | "When user goes off call"
            );
            let cell = (rule_type, inc_sev, alert_sev);
            if matches_deleted {
                rules_deleted_count = rules_deleted_count.saturating_add(1);
                if !is_shift_rule {
                    deleted_cells.insert(cell);
                }
            } else if !is_shift_rule {
                surviving_cells.insert(cell);
            }
        }

        let coverage_lost_count = deleted_cells
            .iter()
            .filter(|cell| !surviving_cells.contains(*cell))
            .count();

        let allow_unverified: bool = sqlx::query_scalar(
            r#"SELECT COALESCE("allowUnverifiedAdminPhoneNotifications", false)
               FROM "GlobalConfig" WHERE "_id" = $1"#,
        )
        .bind(Uuid::nil())
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?
        .unwrap_or(false);

        let mut remaining_verified = 0u32;
        let mut remaining_free_verified = false;
        let channels = self
            .list_notification_channels_for_user(project_id, user_id)
            .await?;
        for ch in channels {
            if ch.kind == VerificationChannelKind::IncomingCallNumber
                || (ch.kind == kind && ch.id.eq_ignore_ascii_case(channel_id))
            {
                continue;
            }
            let usable = ch.is_verified
                || (allow_unverified
                    && ch.is_added_by_admin
                    && matches!(
                        ch.kind,
                        VerificationChannelKind::Sms | VerificationChannelKind::Call
                    ));
            if usable {
                remaining_verified = remaining_verified.saturating_add(1);
                if ch.kind == VerificationChannelKind::Email {
                    remaining_free_verified = true;
                }
            }
        }

        let extra_free: i64 = sqlx::query_scalar(
            r#"SELECT
                 (SELECT COUNT(*) FROM "UserPush" WHERE "projectId" = $1 AND "userId" = $2 AND "isVerified" = true AND "deletedAt" IS NULL) +
                 (SELECT COUNT(*) FROM "UserSlack" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL) +
                 (SELECT COUNT(*) FROM "UserMicrosoftTeams" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL) +
                 (SELECT COUNT(*) FROM "UserMattermost" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL) +
                 (SELECT COUNT(*) FROM "UserWebhook" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL)"#,
        )
        .bind(project)
        .bind(user)
        .fetch_one(self.pool())
        .await
        .map_err(failed)?;
        if extra_free > 0 {
            remaining_verified =
                remaining_verified.saturating_add(u32::try_from(extra_free).unwrap_or(u32::MAX));
            remaining_free_verified = true;
        }
        let telegram_verified: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "UserTelegram"
               WHERE "projectId" = $1 AND "userId" = $2 AND "isVerified" = true AND "deletedAt" IS NULL"#,
        )
        .bind(project)
        .bind(user)
        .fetch_one(self.pool())
        .await
        .map_err(failed)?;
        if telegram_verified > 0 {
            remaining_verified = remaining_verified
                .saturating_add(u32::try_from(telegram_verified).unwrap_or(u32::MAX));
        }

        let reachability = if remaining_verified == 0 {
            "NotReachable"
        } else if remaining_free_verified {
            "Reachable"
        } else {
            "DependsOnProjectSettings"
        };

        Ok(NotificationDeletionImpact {
            rules_deleted_count,
            coverage_lost_count: u32::try_from(coverage_lost_count).unwrap_or(u32::MAX),
            verified_method_count_after_deletion: remaining_verified,
            reachability: reachability.to_string(),
            is_fallback_enabled,
            is_truncated,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kind_no_test_is_sent_through_has_no_table() {
        assert!(testable("sms").is_none());
        assert_eq!(unusable_digest().len(), 64);
    }
}
