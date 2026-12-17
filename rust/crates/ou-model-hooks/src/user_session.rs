//! Hooks for `UserSession` (Node's `UserSessionService`): a session that ends through the API -
//! deleted, or revoked by an update - ends at once on every server.
//!
//! The server's own revocations (signing out, a changed password, a blocked person, a session
//! past its length) announce themselves where they are made (`ou-auth`); these hooks announce
//! the ones a person makes through the CRUD routes - signing out of another device, say - with
//! the same `SessionsEnded` change (Node's `RealtimeAccessChanges`, `forgetEndedSessions`): every
//! server refuses their access tokens at their next request and closes the live updates opened
//! with them.

use async_trait::async_trait;
use ou_db_pg::{
    AccessChange, AccessChangeAnnouncer, AccessChangeRelay, DbError, HookContext, ModelHooks,
    OnDelete, OnUpdate,
};
use serde_json::Value;
use uuid::Uuid;

/// Model hooks for `UserSession`.
#[derive(Debug, Clone, Default)]
pub struct UserSessionHooks {
    access_changes: AccessChangeRelay,
}

impl UserSessionHooks {
    /// The hooks, announcing ended sessions through `access_changes`.
    pub fn new(access_changes: AccessChangeRelay) -> Self {
        Self { access_changes }
    }

    /// Node's `endSessionsEverywhere`: these sessions have just ended.
    async fn end_sessions_everywhere(&self, session_ids: &[Uuid]) {
        if session_ids.is_empty() {
            return;
        }
        self.access_changes
            .announce(AccessChange::SessionsEnded {
                user_id: None,
                session_ids: Some(session_ids.iter().map(Uuid::to_string).collect()),
            })
            .await;
    }
}

#[async_trait]
impl ModelHooks for UserSessionHooks {
    /// A session revoked by an update ends on every server (Node's `onUpdateSuccess`).
    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if on_update.update_by.data.get("isRevoked") == Some(&Value::Bool(true)) {
            self.end_sessions_everywhere(updated_ids).await;
        }
        Ok(())
    }

    /// A deleted session ends the same way (Node's `onDeleteSuccess`).
    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.end_sessions_everywhere(deleted_ids).await;
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.on_delete_success(ctx, on_delete, deleted_ids).await
    }
}
