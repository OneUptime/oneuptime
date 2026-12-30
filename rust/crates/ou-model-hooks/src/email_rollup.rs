//! Hooks for `UserNotificationEmailRollupBatch` and `UserNotificationEmailRollupItem` (Node's
//! `UserNotificationEmailRollupBatchService` and `UserNotificationEmailRollupItemService`), and
//! for `UserNotificationEmailRollupSetting`, a person's one switch for them in a project.
//!
//! The first two tables are the server's own, in every direction: a pending item is what makes a deferred
//! notification email arrive, and a batch row is the claim that wins its rollup, so a caller who
//! could write one could keep a notification from being sent, or have it sent twice. Only
//! OneUptime itself creates, changes or deletes their rows; anyone else - master admins included,
//! whom the tables' empty permissions let through - is refused with Node's words. The server's
//! own writers (the notification write path in `ou-notifications`, the flush sweep and the
//! retention job in `ou-workers`) write them as OneUptime.

use async_trait::async_trait;
use ou_db_pg::{
    relation_id, CreateBy, DbError, DeleteBy, HookContext, InteractionProps, ModelHooks, OnCreate,
    OnDelete, OnUpdate, UpdateBy,
};
use serde_json::{json, Map};

/// What anyone but OneUptime is told who writes an email rollup batch.
pub const EMAIL_ROLLUP_BATCH_REFUSAL: &str =
    "Notification email rollup batches are claimed by the flush worker only.";

/// What anyone but OneUptime is told who writes a queued rollup email.
pub const EMAIL_ROLLUP_ITEM_REFUSAL: &str =
    "Notification email rollup items are written by the notification pipeline only.";

/// The tables only OneUptime writes, each with what anyone else is told.
pub const EMAIL_ROLLUP_TABLES: [(&str, &str); 2] = [
    (
        "UserNotificationEmailRollupBatch",
        EMAIL_ROLLUP_BATCH_REFUSAL,
    ),
    ("UserNotificationEmailRollupItem", EMAIL_ROLLUP_ITEM_REFUSAL),
];

/// Hooks that refuse every create, update and delete not made by OneUptime itself.
#[derive(Debug, Clone, Copy)]
pub struct ServerWritesOnlyHooks {
    refusal: &'static str,
}

impl ServerWritesOnlyHooks {
    /// Hooks refusing writes by anyone but OneUptime with `refusal`.
    pub const fn new(refusal: &'static str) -> Self {
        Self { refusal }
    }

    fn refuse_unless_root(&self, props: &InteractionProps) -> Result<(), DbError> {
        if props.is_root {
            Ok(())
        } else {
            Err(DbError::NotAuthorized(self.refusal.to_string()))
        }
    }
}

#[async_trait]
impl ModelHooks for ServerWritesOnlyHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        self.refuse_unless_root(&create_by.props)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        self.refuse_unless_root(&update_by.props)?;
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        self.refuse_unless_root(&delete_by.props)?;
        Ok(OnDelete::new(delete_by))
    }
}

/// What is said of a person's second rollup setting in a project.
pub const ROLLUP_SETTING_EXISTS_MESSAGE: &str =
    "An email rollup setting already exists for this user in this project.";

/// The hooks of `UserNotificationEmailRollupSetting` (`UserNotificationEmailRollupSettingService`):
/// one a person a project. The settings page makes it on the first toggle, and a double click
/// would otherwise leave two.
#[derive(Debug, Clone, Copy, Default)]
pub struct EmailRollupSettingHooks;

#[async_trait]
impl ModelHooks for EmailRollupSettingHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let mut query = Map::new();
        for column in ["projectId", "userId"] {
            let id = create_by.data.get(column).and_then(relation_id::read);
            let id = id.ok_or_else(|| DbError::BadData(format!("{column} is required")))?;
            query.insert(column.to_string(), json!(id));
        }
        let existing = ctx
            .service
            .count_by(ctx.table, query, Some(1), &InteractionProps::root(), false)
            .await?;
        if existing.count > 0 {
            return Err(DbError::BadData(ROLLUP_SETTING_EXISTS_MESSAGE.to_string()));
        }
        Ok(OnCreate::new(create_by))
    }
}
