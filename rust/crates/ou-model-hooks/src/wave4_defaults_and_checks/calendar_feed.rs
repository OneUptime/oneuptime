//! `ScheduledMaintenanceCalendarFeed` create hooks
//! (`ScheduledMaintenanceCalendarFeedService`, `#16634`).
//!
//! Enforces a single scheduled-maintenance calendar link per project and mints
//! server-owned `token`, `tokenHash`, `tokenHint`, and `rotatedAt` columns
//! matching `Common/Server/Utils/OnCall/CalendarFeedToken.ts`.

use async_trait::async_trait;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::Utc;
use ou_db_pg::{
    relation_id, CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, PgRow,
};
use rand::RngCore;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// Exact refusal message when a project already has a scheduled maintenance calendar link
/// (`SCHEDULED_MAINTENANCE_CALENDAR_FEED_EXISTS_MESSAGE`).
pub const SCHEDULED_MAINTENANCE_CALENDAR_FEED_EXISTS_MESSAGE: &str =
    "This project already has a calendar link for scheduled maintenance. Regenerate or turn on the existing one instead.";

const CALENDAR_FEED_TOKEN_LENGTH: usize = 43;
const CALENDAR_FEED_TOKEN_HINT_LENGTH: usize = 4;

fn mint_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn token_hash(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

fn token_hint(token: &str) -> String {
    let start = token
        .char_indices()
        .rev()
        .nth(CALENDAR_FEED_TOKEN_HINT_LENGTH - 1)
        .map_or(0, |(at, _)| at);
    token[start..].to_string()
}

fn is_valid_token_shape(token: &str) -> bool {
    token.len() == CALENDAR_FEED_TOKEN_LENGTH
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// Applies `CalendarFeedToken.applyTokenColumnsOnCreate` to a create payload.
pub(super) fn apply_token_columns_on_create(data: &mut PgRow, trust_supplied_token: bool) {
    let supplied = data
        .get("token")
        .and_then(Value::as_str)
        .filter(|tok| trust_supplied_token && is_valid_token_shape(tok))
        .map(str::to_string);
    let token = supplied.unwrap_or_else(mint_token);
    data.insert("tokenHash".to_string(), Value::String(token_hash(&token)));
    data.insert("tokenHint".to_string(), Value::String(token_hint(&token)));
    data.insert("token".to_string(), Value::String(token));
    data.insert(
        "rotatedAt".to_string(),
        Value::String(Utc::now().to_rfc3339()),
    );
    data.remove("previousTokenHash");
    data.remove("previousTokenExpiresAt");
}

#[derive(Debug, Default)]
pub(super) struct ScheduledMaintenanceCalendarFeedHooks;

#[async_trait]
impl ModelHooks for ScheduledMaintenanceCalendarFeedHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let Some(project_id) = create_by
            .data
            .get("projectId")
            .and_then(relation_id::read)
            .or_else(|| create_by.props.normalized_tenant_id())
        else {
            return Err(DbError::BadData("projectId is required".to_string()));
        };

        create_by
            .data
            .insert("projectId".to_string(), Value::String(project_id.clone()));

        let mut root = InteractionProps::root();
        root.ignore_hooks = true;
        let query = Map::from_iter([("projectId".to_string(), Value::String(project_id))]);
        let counted = ctx
            .service
            .count_by(ctx.table, query, None, &root, false)
            .await?;

        if counted.count > 0 {
            return Err(DbError::BadData(
                SCHEDULED_MAINTENANCE_CALENDAR_FEED_EXISTS_MESSAGE.to_string(),
            ));
        }

        apply_token_columns_on_create(&mut create_by.data, create_by.props.is_root);

        Ok(OnCreate::new(create_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn non_root_create_mints_fresh_token_and_discards_caller_secret() {
        let supplied = "a".repeat(43);
        let mut row = Map::from_iter([
            ("token".to_string(), json!(supplied)),
            ("tokenHash".to_string(), json!("forged-hash")),
            ("previousTokenHash".to_string(), json!("stale")),
        ]);
        apply_token_columns_on_create(&mut row, false);
        let minted = row.get("token").and_then(Value::as_str).unwrap_or_default();
        assert_eq!(minted.len(), 43);
        assert!(is_valid_token_shape(minted));
        assert_ne!(minted, supplied);
        assert_eq!(
            row.get("tokenHash").and_then(Value::as_str),
            Some(token_hash(minted).as_str())
        );
        assert_eq!(
            row.get("tokenHint").and_then(Value::as_str),
            Some(token_hint(minted).as_str())
        );
        assert!(row.get("rotatedAt").and_then(Value::as_str).is_some());
        assert!(!row.contains_key("previousTokenHash"));
        assert!(!row.contains_key("previousTokenExpiresAt"));
    }

    #[test]
    fn root_create_keeps_well_formed_supplied_token_and_derives_hash_and_hint() {
        let supplied = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789_-aBcDe";
        assert_eq!(supplied.len(), 43);
        let mut row = Map::from_iter([
            ("token".to_string(), json!(supplied)),
            ("tokenHash".to_string(), json!("wrong-hash")),
        ]);
        apply_token_columns_on_create(&mut row, true);
        assert_eq!(row.get("token").and_then(Value::as_str), Some(supplied));
        assert_eq!(
            row.get("tokenHash").and_then(Value::as_str),
            Some(token_hash(supplied).as_str())
        );
        assert_eq!(row.get("tokenHint").and_then(Value::as_str), Some("BcDe"));
    }
}
