//! Hooks for `UserWebAuthn` (Node's `UserWebAuthnService`).
//!
//! - On create: requires `props.user_id`; rejects non-root direct creation so keys and
//!   passkeys are only added through browser registration; when root creates, stamps
//!   `userId`, verifies that `User` and `User.email` exist, and sets `isVerified = true`.
//! - On update: rejects non-root direct writes to credential and ownership fields
//!   (`credentialId`, `publicKey`, `counter`, `transports`, `isPasskey`, `isVerified`,
//!   `userId`, `user`, `challenge`); requires recent reauthentication (`AdminChange`) for
//!   non-root master admins.
//! - On delete: prevents non-root callers from deleting a user's last verified second-factor
//!   method across `UserTotpAuth` and `UserWebAuthn` when `User.enableTwoFactorAuth` is on or
//!   when the user is a master admin and `GlobalConfig.requireTwoFactorAuthForMasterAdmins` is
//!   enabled, and requires recent reauthentication (`OwnSignIn`) whenever any deleted row is
//!   verified.

use crate::deps::HookCache;
use crate::js;
use crate::user_totp_auth::{
    assert_reauthenticated, assert_two_factor_auth_keeps_a_second_step, ReauthenticationPurpose,
};
use async_trait::async_trait;
use ou_db_pg::relation_id;
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, HookContext, InteractionProps, ModelHooks, OnCreate, OnDelete,
    OnUpdate, UpdateBy,
};
use ou_schema_ir::find_pg_table;
use serde_json::{Map, Value};
use std::sync::Arc;

/// Refusal when a non-root caller tries to create a `UserWebAuthn` row directly through the API
/// instead of completing browser WebAuthn registration (`WEBAUTHN_ADDED_BY_REGISTRATION_ONLY_MESSAGE`).
pub const WEBAUTHN_ADDED_BY_REGISTRATION_ONLY_MESSAGE: &str = "A security key or passkey is added by registering it with your browser: POST /api/user-webauthn/generate-registration-options, then /api/user-webauthn/verify-registration.";

const PROTECTED_UPDATE_COLUMNS: &[&str] = &[
    "credentialId",
    "publicKey",
    "counter",
    "transports",
    "isPasskey",
    "isVerified",
    "userId",
    "user",
    "challenge",
];

const IMMUTABLE_CREDENTIAL_FIELDS_MESSAGE: &str =
    "Security key and passkey credential fields cannot be updated directly.";

/// Model hooks for `UserWebAuthn`.
#[derive(Clone, Default)]
pub struct UserWebAuthnHooks {
    cache: Option<Arc<dyn HookCache>>,
}

impl std::fmt::Debug for UserWebAuthnHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserWebAuthnHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl UserWebAuthnHooks {
    /// Creates `UserWebAuthnHooks` backed by an optional shared `cache` for
    /// reauthentication confirmation checks (`reauthentication:confirmed:<sessionId>`).
    pub fn new(cache: Option<Arc<dyn HookCache>>) -> Self {
        Self { cache }
    }
}

fn root_no_hooks() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
}

#[async_trait]
impl ModelHooks for UserWebAuthnHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let user_id = create_by
            .props
            .user_id
            .as_deref()
            .map(js::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .ok_or_else(|| DbError::BadData("User id is required".to_string()))?;

        if !create_by.props.is_root {
            return Err(DbError::BadData(
                WEBAUTHN_ADDED_BY_REGISTRATION_ONLY_MESSAGE.to_string(),
            ));
        }

        relation_id::stamp(&mut create_by.data, &["userId", "user"], Some(&user_id));

        let Some(user_table) = find_pg_table("User") else {
            return Err(DbError::Database(
                "User table metadata missing.".to_string(),
            ));
        };
        let mut user_query = Map::new();
        user_query.insert("_id".to_string(), Value::String(user_id));
        let user_select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("email".to_string(), Value::Bool(true)),
        ]);
        let found_users = ctx
            .service
            .find_by(
                user_table,
                user_query,
                Some(&user_select),
                None,
                0,
                1,
                &root_no_hooks(),
                false,
            )
            .await?;
        let Some(user_row) = found_users.rows.first() else {
            return Err(DbError::BadData("User not found".to_string()));
        };
        let has_email = user_row
            .get("email")
            .and_then(Value::as_str)
            .map(js::trim)
            .is_some_and(|s| !s.is_empty());
        if !has_email {
            return Err(DbError::BadData("User email is required".to_string()));
        }

        create_by
            .data
            .insert("isVerified".to_string(), Value::Bool(true));

        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.props.is_root {
            for col in PROTECTED_UPDATE_COLUMNS {
                if update_by.data.contains_key(*col) {
                    return Err(DbError::BadData(
                        IMMUTABLE_CREDENTIAL_FIELDS_MESSAGE.to_string(),
                    ));
                }
            }

            if update_by.props.is_master_admin {
                assert_reauthenticated(
                    self.cache.as_deref(),
                    &update_by.props,
                    ReauthenticationPurpose::AdminChange,
                )
                .await?;
            }
        }

        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if delete_by.props.is_root {
            return Ok(OnDelete::new(delete_by));
        }

        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("userId".to_string(), Value::Bool(true)),
            ("isVerified".to_string(), Value::Bool(true)),
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;

        let any_verified = assert_two_factor_auth_keeps_a_second_step(ctx, &rows).await?;

        if any_verified {
            assert_reauthenticated(
                self.cache.as_deref(),
                &delete_by.props,
                ReauthenticationPurpose::OwnSignIn,
            )
            .await?;
        }

        Ok(OnDelete::new(delete_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{InMemoryPgExecutor, PgHookRegistry, PgService, PgServiceConfig};
    use serde_json::json;
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn non_root_create_and_protected_updates_are_refused() -> TestResult {
        let cache: Arc<dyn HookCache> = Arc::new(LocalCacheBackend::new(64));
        let hooks = UserWebAuthnHooks::new(Some(Arc::clone(&cache)));
        let mut registry = PgHookRegistry::new();
        registry.register("UserWebAuthn", Arc::new(hooks.clone()))?;
        let service = PgService::new(
            Arc::new(InMemoryPgExecutor::new()),
            PgServiceConfig {
                hooks: registry,
                ..Default::default()
            },
        );
        let table = find_pg_table("UserWebAuthn").ok_or("UserWebAuthn table")?;
        let ctx = HookContext {
            service: &service,
            table,
        };

        // Missing props.user_id is refused even for root.
        let missing_user = hooks
            .on_before_create(ctx, CreateBy::new(Map::new(), InteractionProps::root()))
            .await;
        assert_eq!(
            missing_user.err(),
            Some(DbError::BadData("User id is required".to_string()))
        );

        // Non-root create with user_id is refused with the registration-only message.
        let user_props = InteractionProps::for_user(Uuid::new_v4().to_string(), None::<String>);
        let non_root = hooks
            .on_before_create(ctx, CreateBy::new(Map::new(), user_props.clone()))
            .await;
        assert_eq!(
            non_root.err(),
            Some(DbError::BadData(
                WEBAUTHN_ADDED_BY_REGISTRATION_ONLY_MESSAGE.to_string()
            ))
        );

        // Every protected credential column is refused on non-root update.
        for col in PROTECTED_UPDATE_COLUMNS {
            let mut data = Map::new();
            data.insert((*col).to_string(), json!("tampered"));
            let res = hooks
                .on_before_update(
                    ctx,
                    UpdateBy::by_id(Uuid::new_v4(), data, user_props.clone()),
                )
                .await;
            assert_eq!(
                res.err(),
                Some(DbError::BadData(
                    IMMUTABLE_CREDENTIAL_FIELDS_MESSAGE.to_string()
                )),
                "expected refusal for column {col}"
            );
        }

        // Updating `name` as a regular user passes on_before_update.
        let mut rename = Map::new();
        rename.insert("name".to_string(), json!("YubiKey 5"));
        hooks
            .on_before_update(ctx, UpdateBy::by_id(Uuid::new_v4(), rename, user_props))
            .await?;

        Ok(())
    }
}
