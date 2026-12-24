//! Push notifications turned off for the whole server (`GlobalConfig.disablePushNotifications`).
//!
//! A master admin turns them off where nothing may leave the network through Expo, the push
//! relay or a browser's push service. Whatever asks one of them looks here first, each time.

use ou_db_pg::DbError;
use sqlx::PgPool;
use uuid::Uuid;

/// What a person reads wherever a push would have been (`PUSH_NOTIFICATIONS_TURNED_OFF_MESSAGE`).
pub const PUSH_TURNED_OFF_MESSAGE: &str = "Push notifications are turned off on this server. Your administrator can turn them on in the Admin Dashboard, under Settings > Push Notifications.";

/// Whether push is turned off now.
pub(crate) async fn is_push_turned_off(pool: &PgPool) -> Result<bool, DbError> {
    let is_off: Option<Option<bool>> = sqlx::query_scalar(
        r#"SELECT "disablePushNotifications" FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(Uuid::nil())
    .fetch_optional(pool)
    .await
    .map_err(|error| DbError::Database(error.to_string()))?;
    Ok(is_off.flatten().unwrap_or(false))
}

/// Why no push may be sent now, or `None` when it may. A switch that cannot be read holds a push
/// back too: a failed read is never taken for "on" where the rules let nothing out.
pub async fn push_refusal(pool: &PgPool) -> Option<String> {
    let why = match is_push_turned_off(pool).await {
        Ok(false) => return None,
        Ok(true) => PUSH_TURNED_OFF_MESSAGE,
        Err(error) => {
            tracing::error!(%error, "A push is not sent: whether push notifications are turned off on this server could not be read");
            "OneUptime could not read whether push notifications are turned off on this server."
        }
    };
    Some(format!("Push notification not sent: {why}"))
}
