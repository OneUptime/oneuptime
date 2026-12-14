//! Hooks for `UserTotpAuth` (Node's `UserTotpAuthService`).
//!
//! - On create: requires `props.user_id` for non-root, stamps `userId`, looks up `User.email`,
//!   generates a random 20-byte base32 `twoFactorSecret` and `otpauth://totp/...` `twoFactorOtpUrl`,
//!   and forces `isVerified = false`.
//! - On read: strips `twoFactorSecret` for every non-root caller, and strips `twoFactorOtpUrl`
//!   when `isVerified == true`, for API-key callers, or when viewing another user's row.
//! - On update: rejects non-root direct writes to `twoFactorSecret`, `twoFactorOtpUrl`,
//!   `isVerified`, `userId`, and `user`; clears `twoFactorOtpUrl` whenever `isVerified` is set
//!   to `true`.
//! - On delete: prevents non-root callers from deleting a user's last verified second-factor
//!   method when `User.enableTwoFactorAuth` is on or when the user is a master admin and
//!   `GlobalConfig.requireTwoFactorAuthForMasterAdmins` is enabled.

use crate::js;
use async_trait::async_trait;
use data_encoding::BASE32_NOPAD;
use ou_db_pg::relation_id::read_consistent;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, FindBy, HookContext, InteractionProps, ModelHooks,
    OnCreate, OnDelete, OnFind, OnUpdate, PgRow, UpdateBy, UserType,
};
use ou_schema_ir::find_pg_table;
use rand::RngCore;
use serde_json::{Map, Value};
use std::collections::HashMap;
use url::form_urlencoded;

const PROTECTED_UPDATE_COLUMNS: &[&str] = &[
    "twoFactorSecret",
    "twoFactorOtpUrl",
    "isVerified",
    "userId",
    "user",
];

#[derive(Debug, Clone)]
struct TotpFindCarry {
    added_user_id: bool,
    added_is_verified: bool,
}

/// Model hooks for `UserTotpAuth`.
#[derive(Debug, Default, Clone, Copy)]
pub struct UserTotpAuthHooks;

fn root_no_hooks() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
}

fn generate_base32_secret() -> String {
    let mut bytes = [0u8; 20];
    rand::thread_rng().fill_bytes(&mut bytes);
    BASE32_NOPAD.encode(&bytes)
}

fn encode_uri_component(raw: &str) -> String {
    form_urlencoded::byte_serialize(raw.as_bytes()).collect()
}

fn build_otpauth_url(email: &str, secret: &str) -> String {
    let label = encode_uri_component(&format!("OneUptime:{email}"));
    format!("otpauth://totp/{label}?secret={secret}&issuer=OneUptime")
}

fn is_api_key_caller(props: &InteractionProps) -> bool {
    props.user_type == UserType::Api || props.api_key_id.is_some() || props.api_key_name.is_some()
}

async fn is_master_admin_two_factor_required(ctx: HookContext<'_>) -> Result<bool, DbError> {
    let Some(gc_table) = find_pg_table("GlobalConfig") else {
        return Ok(false);
    };
    let select = Map::from_iter([(
        "requireTwoFactorAuthForMasterAdmins".to_string(),
        Value::Bool(true),
    )]);
    let found = ctx
        .service
        .find_by(
            gc_table,
            Map::new(),
            Some(&select),
            None,
            0,
            1,
            &root_no_hooks(),
            false,
        )
        .await?;
    Ok(found
        .rows
        .first()
        .and_then(|row| row.get("requireTwoFactorAuthForMasterAdmins"))
        .and_then(Value::as_bool)
        .unwrap_or(false))
}

async fn count_verified_two_factor_methods(
    ctx: HookContext<'_>,
    user_id: &str,
) -> Result<u64, DbError> {
    let mut query = Map::new();
    query.insert("userId".to_string(), Value::String(user_id.to_string()));
    query.insert("isVerified".to_string(), Value::Bool(true));

    let totp_count = ctx
        .service
        .count_by(ctx.table, query.clone(), None, &root_no_hooks(), false)
        .await?
        .count;

    let webauthn_count = match find_pg_table("UserWebAuthn") {
        Some(webauthn_table) => {
            ctx.service
                .count_by(webauthn_table, query, None, &root_no_hooks(), false)
                .await?
                .count
        }
        None => 0,
    };

    Ok(totp_count + webauthn_count)
}

#[async_trait]
impl ModelHooks for UserTotpAuthHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let user_id = if create_by.props.is_root {
            let from_data = read_consistent(&create_by.data, &["userId", "user"], "User")?;
            from_data
                .or_else(|| {
                    create_by
                        .props
                        .user_id
                        .as_deref()
                        .map(js::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                })
                .ok_or_else(|| {
                    DbError::BadData(
                        "userId is required when creating a UserTotpAuth record.".to_string(),
                    )
                })?
        } else {
            let Some(uid) = create_by
                .props
                .user_id
                .as_deref()
                .map(js::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
            else {
                return Err(DbError::BadData(
                    "User ID is required to create an authenticator app.".to_string(),
                ));
            };
            create_by.data.remove("user");
            uid
        };

        let Some(user_table) = find_pg_table("User") else {
            return Err(DbError::Database(
                "User table metadata missing.".to_string(),
            ));
        };
        let mut user_query = Map::new();
        user_query.insert("_id".to_string(), Value::String(user_id.clone()));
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
            return Err(DbError::BadData("User not found.".to_string()));
        };
        let email = user_row
            .get("email")
            .and_then(Value::as_str)
            .map(js::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| DbError::BadData("User email not found.".to_string()))?;

        let secret = generate_base32_secret();
        let otp_url = build_otpauth_url(email, &secret);

        create_by
            .data
            .insert("userId".to_string(), Value::String(user_id));
        create_by
            .data
            .insert("twoFactorSecret".to_string(), Value::String(secret));
        create_by
            .data
            .insert("twoFactorOtpUrl".to_string(), Value::String(otp_url));
        create_by
            .data
            .insert("isVerified".to_string(), Value::Bool(false));

        Ok(OnCreate::new(create_by))
    }

    async fn on_before_find(
        &self,
        _ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        if find_by.props.is_root {
            return Ok(OnFind::new(find_by));
        }

        find_by.query.remove("twoFactorSecret");

        let mut added_user_id = false;
        let mut added_is_verified = false;
        if let Some(select) = find_by.select.as_mut() {
            select.remove("twoFactorSecret");
            let asks_for_otp_url = select
                .get("twoFactorOtpUrl")
                .is_some_and(|v| !v.is_null() && *v != Value::Bool(false));
            if asks_for_otp_url {
                if !select.contains_key("userId") {
                    select.insert("userId".to_string(), Value::Bool(true));
                    added_user_id = true;
                }
                if !select.contains_key("isVerified") {
                    select.insert("isVerified".to_string(), Value::Bool(true));
                    added_is_verified = true;
                }
            }
        }

        Ok(OnFind::with_carry_forward(
            find_by,
            CarryForward::new(TotpFindCarry {
                added_user_id,
                added_is_verified,
            }),
        ))
    }

    async fn on_find_success(
        &self,
        _ctx: HookContext<'_>,
        on_find: &mut OnFind,
        mut rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        if on_find.find_by.props.is_root {
            return Ok(rows);
        }

        let props = &on_find.find_by.props;
        let caller_user_id = props
            .user_id
            .as_deref()
            .map(js::trim)
            .filter(|s| !s.is_empty());
        let api_key = is_api_key_caller(props);
        let carry = on_find.carry_forward.get::<TotpFindCarry>().cloned();

        for row in &mut rows {
            row.remove("twoFactorSecret");

            let is_verified = row
                .get("isVerified")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let row_user_id = row.get("userId").and_then(Value::as_str);
            let is_owner = match (caller_user_id, row_user_id) {
                (Some(caller), Some(owner)) => caller.eq_ignore_ascii_case(owner),
                _ => false,
            };

            if is_verified || api_key || !is_owner {
                row.remove("twoFactorOtpUrl");
            }

            if let Some(c) = &carry {
                if c.added_user_id {
                    row.remove("userId");
                }
                if c.added_is_verified {
                    row.remove("isVerified");
                }
            }
        }

        Ok(rows)
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.props.is_root {
            for col in PROTECTED_UPDATE_COLUMNS {
                if update_by.data.contains_key(*col) {
                    return Err(DbError::NotAuthorized(
                        "Authenticator app secrets and verification state cannot be updated directly."
                            .to_string(),
                    ));
                }
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if update_by.data.get("isVerified") == Some(&Value::Bool(true)) {
            update_by
                .data
                .insert("twoFactorOtpUrl".to_string(), Value::String(String::new()));
        }
        Ok(())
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

        let mut verified_removed_by_user: HashMap<String, u64> = HashMap::new();
        for row in &rows {
            if row.get("isVerified") != Some(&Value::Bool(true)) {
                continue;
            }
            if let Some(uid) = row
                .get("userId")
                .and_then(Value::as_str)
                .map(|s| s.to_ascii_lowercase())
            {
                *verified_removed_by_user.entry(uid).or_insert(0) += 1;
            }
        }

        if verified_removed_by_user.is_empty() {
            return Ok(OnDelete::new(delete_by));
        }

        let Some(user_table) = find_pg_table("User") else {
            return Ok(OnDelete::new(delete_by));
        };
        let mut master_admin_2fa_required_cache: Option<bool> = None;

        for (user_id, verified_removed) in verified_removed_by_user {
            let mut user_query = Map::new();
            user_query.insert("_id".to_string(), Value::String(user_id.clone()));
            let user_select = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("enableTwoFactorAuth".to_string(), Value::Bool(true)),
                ("isMasterAdmin".to_string(), Value::Bool(true)),
            ]);
            let users = ctx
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
            let Some(user) = users.rows.first() else {
                continue;
            };

            let user_enabled = user
                .get("enableTwoFactorAuth")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let is_master_admin = user
                .get("isMasterAdmin")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            let requires_2fa = if user_enabled {
                true
            } else if is_master_admin {
                match master_admin_2fa_required_cache {
                    Some(v) => v,
                    None => {
                        let v = is_master_admin_two_factor_required(ctx).await?;
                        master_admin_2fa_required_cache = Some(v);
                        v
                    }
                }
            } else {
                false
            };

            if !requires_2fa {
                continue;
            }

            let total_verified = count_verified_two_factor_methods(ctx, &user_id).await?;
            if total_verified.saturating_sub(verified_removed) < 1 {
                return Err(DbError::BadData(
                    "You cannot delete your last verified two-factor authentication method while two-factor authentication is enabled."
                        .to_string(),
                ));
            }
        }

        Ok(OnDelete::new(delete_by))
    }
}
