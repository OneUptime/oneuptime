//! Hooks for notification log models:
//! - `WorkspaceNotificationLog` (`fitChannelColumns` + `statusMessage` fitting)
//! - `CallLog`, `EmailLog`, `LlmLog`, `PushNotificationLog`, `SmsLog`, `TelegramLog`,
//!   `WebhookLog`, `WhatsAppLog` (`statusMessage` fitting on create/update)
//!
//! Read privacy filtering for all 9 models is already enforced in `ou-db-pg`'s `record_privacy`.

use async_trait::async_trait;
use ou_db_pg::{
    CreateBy, DbError, HookContext, HookRegistryError, ModelHooks, OnCreate, OnUpdate,
    PgHookRegistry, PgRow, UpdateBy,
};
use serde_json::Value;
use std::sync::Arc;

/// Maximum length of `channelId`, `threadId`, `channelName`, and `statusMessage` (`varchar(500)`).
pub const MAX_LOG_VARCHAR_LEN: usize = 500;

/// The 8 non-workspace notification log tables registered with [`NotificationLogHooks`].
pub const NOTIFICATION_LOG_TABLES: &[&str] = &[
    "CallLog",
    "EmailLog",
    "LlmLog",
    "PushNotificationLog",
    "SmsLog",
    "TelegramLog",
    "WebhookLog",
    "WhatsAppLog",
];

/// Registers hooks for `WorkspaceNotificationLog` and the 8 channel notification log tables.
pub fn register_notification_log_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    registry.register(
        "WorkspaceNotificationLog",
        Arc::new(WorkspaceNotificationLogHooks),
    )?;
    let shared: Arc<dyn ModelHooks> = Arc::new(NotificationLogHooks);
    for table in NOTIFICATION_LOG_TABLES {
        registry.register(table, Arc::clone(&shared))?;
    }
    Ok(())
}

/// Truncates `text` to at most `max_chars` Unicode scalar values.
fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn fit_status_message(data: &mut PgRow) {
    let Some(msg) = data.get("statusMessage").and_then(Value::as_str) else {
        return;
    };
    if msg.chars().count() > MAX_LOG_VARCHAR_LEN {
        data.insert(
            "statusMessage".to_string(),
            Value::String(truncate_chars(msg, MAX_LOG_VARCHAR_LEN)),
        );
    }
}

/// Fits `channelId`, `threadId`, `channelName`, and `statusMessage` onto `WorkspaceNotificationLog`
/// matching Node's `WorkspaceNotificationLogService.fitChannelColumns`:
/// - `channelId` > 500 chars -> removed (cannot be truncated without corrupting the identifier)
/// - `threadId` > 500 chars -> removed (same)
/// - `channelName` > 500 chars -> truncated to 500 chars
/// - `statusMessage` > 500 chars -> truncated to 500 chars
fn fit_workspace_channel_columns(data: &mut PgRow) {
    for col in ["channelId", "threadId"] {
        if let Some(val) = data.get(col).and_then(Value::as_str) {
            if val.chars().count() > MAX_LOG_VARCHAR_LEN {
                data.remove(col);
            }
        }
    }

    if let Some(name) = data.get("channelName").and_then(Value::as_str) {
        if name.chars().count() > MAX_LOG_VARCHAR_LEN {
            data.insert(
                "channelName".to_string(),
                Value::String(truncate_chars(name, MAX_LOG_VARCHAR_LEN)),
            );
        }
    }

    fit_status_message(data);
}

/// Model hooks for `WorkspaceNotificationLog`.
#[derive(Debug, Default, Clone, Copy)]
pub struct WorkspaceNotificationLogHooks;

#[async_trait]
impl ModelHooks for WorkspaceNotificationLogHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        fit_workspace_channel_columns(&mut create_by.data);
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        fit_workspace_channel_columns(&mut update_by.data);
        Ok(OnUpdate::new(update_by))
    }
}

/// Model hooks for `CallLog`, `EmailLog`, `LlmLog`, `PushNotificationLog`, `SmsLog`,
/// `TelegramLog`, `WebhookLog`, and `WhatsAppLog`.
#[derive(Debug, Default, Clone, Copy)]
pub struct NotificationLogHooks;

#[async_trait]
impl ModelHooks for NotificationLogHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        fit_status_message(&mut create_by.data);
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        fit_status_message(&mut update_by.data);
        Ok(OnUpdate::new(update_by))
    }
}
