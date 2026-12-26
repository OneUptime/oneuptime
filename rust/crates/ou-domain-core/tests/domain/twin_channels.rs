//! A person's notification channels and the server's custom channels, on
//! PostgreSQL through `PgCoreStore` (see `twin.rs`).
//!
//! What a test seeds is written as Node keeps it: a channel a code verifies
//! through the store, with as many rules naming it as its record counts; a
//! Telegram row, a workspace or webhook channel, and a custom channel, by the
//! statements below, a webhook's address and secret encrypted as Node
//! encrypts them.

use super::{sql, TwinStore};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{
    ChannelStore, CustomNotificationChannelRecord, DomainError, FailedAttemptIncrement,
    InMemoryCoreStore, NotificationChannelRecord, NotificationDeletionImpact, PushDeviceChange,
    PushDeviceRecord, TelegramChannelRecord, TestableChannelRecord, VerificationChannelKind,
};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

/// A channel-area record written before the store was next read.
pub(super) enum ChannelSeed {
    Verifiable(NotificationChannelRecord),
    Telegram(TelegramChannelRecord),
    Testable(TestableChannelRecord),
    Custom(CustomNotificationChannelRecord),
}

impl ChannelSeed {
    /// After users and projects, which every channel names.
    pub(super) const fn rank(&self) -> u8 {
        3
    }

    pub(super) fn into_memory(self, memory: &InMemoryCoreStore) {
        match self {
            Self::Verifiable(record) => memory.insert_notification_channel(record),
            Self::Telegram(record) => memory.insert_telegram_channel(record),
            Self::Testable(record) => memory.insert_testable_channel(record),
            Self::Custom(record) => memory.insert_custom_notification_channel(record),
        }
    }

    pub(super) async fn into_postgres(
        self,
        store: &PgCoreStore,
        secret: &str,
    ) -> Result<(), DomainError> {
        match self {
            Self::Verifiable(record) => {
                let (kind, id, rules) = (
                    record.kind,
                    record.id.clone(),
                    record.referenced_by_rules_count,
                );
                store.upsert_notification_channel(record).await?;
                seed_rules(store.pool(), kind, &id, rules).await
            }
            Self::Telegram(record) => seed_telegram(store.pool(), &record).await,
            Self::Testable(record) => seed_testable(store.pool(), &record, secret).await,
            Self::Custom(record) => seed_custom(store.pool(), &record).await,
        }
    }
}

/// A UUID, or a refusal like the store's of a record that names none.
fn uuid(id: &str) -> Result<Uuid, DomainError> {
    Uuid::parse_str(id.trim()).map_err(|e| DomainError::BadData(e.to_string()))
}

/// The table of a channel of `kind`, and the column of a rule naming one;
/// the incoming-call number is named by no rule.
const fn rule_target(kind: VerificationChannelKind) -> Option<(&'static str, &'static str)> {
    match kind {
        VerificationChannelKind::Email => Some(("UserEmail", "userEmailId")),
        VerificationChannelKind::Sms => Some(("UserSMS", "userSmsId")),
        VerificationChannelKind::Call => Some(("UserCall", "userCallId")),
        VerificationChannelKind::WhatsApp => Some(("UserWhatsApp", "userWhatsAppId")),
        VerificationChannelKind::IncomingCallNumber => None,
    }
}

/// Rules of the channel's owner naming channel `id` of `kind`, until there
/// are `count`, as a person's on-call rules name their channels.
async fn seed_rules(
    pool: &PgPool,
    kind: VerificationChannelKind,
    id: &str,
    count: u32,
) -> Result<(), DomainError> {
    let Some((table, column)) = rule_target(kind) else {
        return Ok(());
    };
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "UserNotificationRule" ("projectId", "userId", "{column}", "ruleType",
           "notifyAfterMinutes", "repeatEveryMinutes", "version", "createdAt", "updatedAt")
           SELECT c."projectId", c."userId", c."_id",
           'When incident on-call policy is executed', 0, 0, 1, now(), now()
           FROM "{table}" c, generate_series(1, $2 - (SELECT COUNT(*) FROM "UserNotificationRule"
             r WHERE r."{column}" = $1))
           WHERE c."_id" = $1"#
    )))
    .bind(uuid(id)?)
    .bind(i64::from(count))
    .execute(pool)
    .await
    .map_err(sql)?;
    Ok(())
}

/// A Telegram row as its CRUD writes one, and as the bot leaves it once a chat is linked.
async fn seed_telegram(pool: &PgPool, record: &TelegramChannelRecord) -> Result<(), DomainError> {
    sqlx::query(
        r#"INSERT INTO "UserTelegram" ("_id", "projectId", "userId", "telegramChatId",
           "verificationCode", "isVerified", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, NULLIF($4, ''), $5, $6, 1, now(), now())
           ON CONFLICT ("_id") DO UPDATE SET "telegramChatId" = EXCLUDED."telegramChatId",
           "verificationCode" = EXCLUDED."verificationCode",
           "isVerified" = EXCLUDED."isVerified""#,
    )
    .bind(uuid(&record.id)?)
    .bind(uuid(&record.project_id)?)
    .bind(uuid(&record.user_id)?)
    .bind(&record.chat_id)
    .bind(&record.verification_token)
    .bind(record.is_verified)
    .execute(pool)
    .await
    .map_err(sql)?;
    Ok(())
}

/// A workspace or webhook channel as its CRUD writes one: its target the
/// workspace user, or the webhook's address, encrypted at rest.
async fn seed_testable(
    pool: &PgPool,
    record: &TestableChannelRecord,
    secret: &str,
) -> Result<(), DomainError> {
    let (id, project, user) = (
        uuid(&record.id)?,
        uuid(&record.project_id)?,
        uuid(&record.user_id)?,
    );
    let statement = match record.kind.as_str() {
        "slack" => {
            r#"INSERT INTO "UserSlack" ("_id", "projectId", "userId", "slackUserId",
               "slackUserName", "isVerified", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $4, $6, 1, now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "slackUserId" = EXCLUDED."slackUserId",
               "isVerified" = EXCLUDED."isVerified""#
        }
        "microsoft-teams" => {
            r#"INSERT INTO "UserMicrosoftTeams" ("_id", "projectId", "userId",
               "microsoftTeamsUserId", "microsoftTeamsUserName", "isVerified", "version",
               "createdAt", "updatedAt") VALUES ($1, $2, $3, $4, $4, $6, 1, now(), now())
               ON CONFLICT ("_id") DO UPDATE SET
               "microsoftTeamsUserId" = EXCLUDED."microsoftTeamsUserId",
               "isVerified" = EXCLUDED."isVerified""#
        }
        "mattermost" => {
            r#"INSERT INTO "UserMattermost" ("_id", "projectId", "userId", "mattermostUserId",
               "mattermostUserName", "isVerified", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $4, $6, 1, now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "mattermostUserId" = EXCLUDED."mattermostUserId",
               "isVerified" = EXCLUDED."isVerified""#
        }
        "webhook" => {
            r#"INSERT INTO "UserWebhook" ("_id", "projectId", "userId", "name", "webhookUrl",
               "secret", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, 'Webhook', $5, $7, 1, now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "webhookUrl" = EXCLUDED."webhookUrl",
               "secret" = EXCLUDED."secret""#
        }
        _ => return Err(DomainError::BadData(format!("no {} channels", record.kind))),
    };
    sqlx::query(sqlx::AssertSqlSafe(statement))
        .bind(id)
        .bind(project)
        .bind(user)
        .bind(&record.target)
        .bind(ou_crypto::encrypt(&record.target, secret))
        .bind(record.is_verified)
        .bind(
            record
                .secret
                .as_deref()
                .map(|signing| ou_crypto::encrypt(signing, secret)),
        )
        .execute(pool)
        .await
        .map_err(sql)?;
    Ok(())
}

/// A custom channel as a master admin sets one up: through HTTP, with a
/// secret of its own.
async fn seed_custom(
    pool: &PgPool,
    record: &CustomNotificationChannelRecord,
) -> Result<(), DomainError> {
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel" ("_id", "name", "transport", "webhookUrl",
           "secret", "isEnabled", "pageEveryoneByDefault", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'encrypted-url', 'encrypted-secret', $4, $5, 1,
           clock_timestamp(), clock_timestamp())
           ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
           "transport" = EXCLUDED."transport", "isEnabled" = EXCLUDED."isEnabled",
           "pageEveryoneByDefault" = EXCLUDED."pageEveryoneByDefault""#,
    )
    .bind(uuid(&record.id)?)
    .bind(&record.name)
    .bind(&record.channel_type)
    .bind(record.enabled)
    .bind(record.page_everyone_by_default)
    .execute(pool)
    .await
    .map_err(sql)?;
    Ok(())
}

impl TwinStore {
    pub fn insert_notification_channel(&self, record: NotificationChannelRecord) {
        self.seed(super::Seed::Channels(ChannelSeed::Verifiable(record)));
    }

    pub fn insert_telegram_channel(&self, record: TelegramChannelRecord) {
        self.seed(super::Seed::Channels(ChannelSeed::Telegram(record)));
    }

    pub fn insert_testable_channel(&self, record: TestableChannelRecord) {
        self.seed(super::Seed::Channels(ChannelSeed::Testable(record)));
    }

    pub fn insert_custom_notification_channel(&self, record: CustomNotificationChannelRecord) {
        self.seed(super::Seed::Channels(ChannelSeed::Custom(record)));
    }
}

#[async_trait::async_trait]
impl ChannelStore for TwinStore {
    async fn get_notification_channel(
        &self,
        kind: VerificationChannelKind,
        id: &str,
    ) -> Result<Option<NotificationChannelRecord>, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.get_notification_channel(kind, id).await,
            None => self.memory().get_notification_channel(kind, id).await,
        }
    }

    async fn list_notification_channels_for_user(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Vec<NotificationChannelRecord>, DomainError> {
        match self.pg().await? {
            Some(pg) => {
                pg.list_notification_channels_for_user(project_id, user_id)
                    .await
            }
            None => {
                self.memory()
                    .list_notification_channels_for_user(project_id, user_id)
                    .await
            }
        }
    }

    async fn upsert_notification_channel(
        &self,
        record: NotificationChannelRecord,
    ) -> Result<(), DomainError> {
        match self.pg().await? {
            Some(pg) => pg.upsert_notification_channel(record).await,
            None => self.memory().upsert_notification_channel(record).await,
        }
    }

    async fn delete_notification_channel(
        &self,
        kind: VerificationChannelKind,
        id: &str,
    ) -> Result<bool, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.delete_notification_channel(kind, id).await,
            None => self.memory().delete_notification_channel(kind, id).await,
        }
    }

    async fn atomic_record_failed_verification_attempt(
        &self,
        kind: VerificationChannelKind,
        id: &str,
        max_attempts: u32,
    ) -> Result<FailedAttemptIncrement, DomainError> {
        match self.pg().await? {
            Some(pg) => {
                pg.atomic_record_failed_verification_attempt(kind, id, max_attempts)
                    .await
            }
            None => {
                self.memory()
                    .atomic_record_failed_verification_attempt(kind, id, max_attempts)
                    .await
            }
        }
    }

    async fn take_off_verification_code(
        &self,
        kind: VerificationChannelKind,
        id: &str,
        digest: &str,
    ) -> Result<bool, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.take_off_verification_code(kind, id, digest).await,
            None => {
                self.memory()
                    .take_off_verification_code(kind, id, digest)
                    .await
            }
        }
    }

    async fn get_telegram_channel(
        &self,
        id: &str,
    ) -> Result<Option<TelegramChannelRecord>, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.get_telegram_channel(id).await,
            None => self.memory().get_telegram_channel(id).await,
        }
    }

    async fn replace_telegram_verification_token(
        &self,
        id: &str,
        current: &str,
        new: &str,
    ) -> Result<bool, DomainError> {
        match self.pg().await? {
            Some(pg) => {
                pg.replace_telegram_verification_token(id, current, new)
                    .await
            }
            None => {
                self.memory()
                    .replace_telegram_verification_token(id, current, new)
                    .await
            }
        }
    }

    async fn get_testable_channel(
        &self,
        kind: &str,
        id: &str,
    ) -> Result<Option<TestableChannelRecord>, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.get_testable_channel(kind, id).await,
            None => self.memory().get_testable_channel(kind, id).await,
        }
    }

    async fn get_push_device(&self, id: &str) -> Result<Option<PushDeviceRecord>, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.get_push_device(id).await,
            None => self.memory().get_push_device(id).await,
        }
    }

    async fn list_push_devices_for_user(
        &self,
        user_id: &str,
    ) -> Result<Vec<PushDeviceRecord>, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.list_push_devices_for_user(user_id).await,
            None => self.memory().list_push_devices_for_user(user_id).await,
        }
    }

    async fn upsert_push_device(&self, device: PushDeviceRecord) -> Result<(), DomainError> {
        match self.pg().await? {
            Some(pg) => pg.upsert_push_device(device).await,
            None => self.memory().upsert_push_device(device).await,
        }
    }

    async fn change_push_device(
        &self,
        id: &str,
        change: PushDeviceChange,
    ) -> Result<bool, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.change_push_device(id, change).await,
            None => self.memory().change_push_device(id, change).await,
        }
    }

    async fn delete_push_device(&self, id: &str) -> Result<bool, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.delete_push_device(id).await,
            None => self.memory().delete_push_device(id).await,
        }
    }

    async fn list_custom_notification_channels(
        &self,
    ) -> Result<Vec<CustomNotificationChannelRecord>, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.list_custom_notification_channels().await,
            None => self.memory().list_custom_notification_channels().await,
        }
    }

    async fn create_default_notification_rules_for_channel(
        &self,
        project_id: &str,
        user_id: &str,
        kind: VerificationChannelKind,
        channel_id: &str,
        default_paging_ladder: Option<&Value>,
    ) -> Result<u32, DomainError> {
        match self.pg().await? {
            Some(pg) => {
                pg.create_default_notification_rules_for_channel(
                    project_id,
                    user_id,
                    kind,
                    channel_id,
                    default_paging_ladder,
                )
                .await
            }
            None => {
                self.memory()
                    .create_default_notification_rules_for_channel(
                        project_id,
                        user_id,
                        kind,
                        channel_id,
                        default_paging_ladder,
                    )
                    .await
            }
        }
    }

    async fn verify_matching_call_numbers_for_sms(
        &self,
        project_id: &str,
        user_id: &str,
        phone: &str,
        default_paging_ladder: Option<&Value>,
    ) -> Result<u32, DomainError> {
        match self.pg().await? {
            Some(pg) => {
                pg.verify_matching_call_numbers_for_sms(
                    project_id,
                    user_id,
                    phone,
                    default_paging_ladder,
                )
                .await
            }
            None => {
                self.memory()
                    .verify_matching_call_numbers_for_sms(
                        project_id,
                        user_id,
                        phone,
                        default_paging_ladder,
                    )
                    .await
            }
        }
    }

    async fn get_notification_method_deletion_impact(
        &self,
        project_id: &str,
        user_id: &str,
        kind: VerificationChannelKind,
        channel_id: &str,
    ) -> Result<NotificationDeletionImpact, DomainError> {
        match self.pg().await? {
            Some(pg) => {
                pg.get_notification_method_deletion_impact(project_id, user_id, kind, channel_id)
                    .await
            }
            None => {
                self.memory()
                    .get_notification_method_deletion_impact(project_id, user_id, kind, channel_id)
                    .await
            }
        }
    }
}
