//! Hooks for `UserTotpAuth` (Node's `UserTotpAuthService`).
//!
//! - On create: requires `props.user_id`, a sign-in that single sign-on does not manage and a
//!   recent reauthentication (`OwnSignIn`) for non-root, stamps `userId`, looks up `User.email`,
//!   generates a random 20-byte base32 `twoFactorSecret` and `otpauth://totp/...`
//!   `twoFactorOtpUrl`, and forces `isVerified = false`.
//! - On read: strips `twoFactorSecret` for every non-root caller, and strips `twoFactorOtpUrl`
//!   when `isVerified == true`, for API-key callers, or when viewing another user's row.
//! - On update: rejects non-root direct writes to `twoFactorSecret`, `twoFactorOtpUrl`,
//!   `isVerified`, `userId`, and `user`; requires recent reauthentication (`AdminChange`) for
//!   non-root master admins; clears `twoFactorOtpUrl` whenever `isVerified` is set to `true`.
//! - On delete: prevents non-root callers from deleting a user's last verified second-factor
//!   method when `User.enableTwoFactorAuth` is on or when the user is a master admin and
//!   `GlobalConfig.requireTwoFactorAuthForMasterAdmins` is enabled, and requires recent
//!   reauthentication (`OwnSignIn`) whenever any deleted row is verified.

use crate::account_writes::assert_may_change_local_sign_in;
use crate::deps::HookCache;
use crate::js;
use async_trait::async_trait;
use chrono::Utc;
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
use std::sync::Arc;
use url::form_urlencoded;

const PROTECTED_UPDATE_COLUMNS: &[&str] = &[
    "twoFactorSecret",
    "twoFactorOtpUrl",
    "isVerified",
    "userId",
    "user",
];

/// Cache key prefix matching `ou-domain-core::reauthentication` (`CONFIRMED_KEY_PREFIX`).
const REAUTHENTICATION_CONFIRMED_KEY_PREFIX: &str = "reauthentication:confirmed:";

/// How long a confirmation holds (`REAUTHENTICATION_WINDOW_IN_MINUTES = 10`).
const REAUTHENTICATION_WINDOW_MS: i64 = 10 * 60 * 1000;

/// Returned when the confirmation cache cannot be reached (`REAUTHENTICATION_MESSAGES.unavailable`).
const REAUTHENTICATION_UNAVAILABLE_MESSAGE: &str =
    "We could not confirm it's you right now. Try again in a minute.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReauthenticationPurpose {
    OwnSignIn,
    DeleteAccount,
    AdminChange,
}

impl ReauthenticationPurpose {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::OwnSignIn => "OwnSignIn",
            Self::DeleteAccount => "DeleteAccount",
            Self::AdminChange => "AdminChange",
        }
    }

    pub(crate) const fn required_message(self) -> &'static str {
        match self {
            Self::OwnSignIn => {
                "Confirm it's you before you change how you sign in, then try again."
            }
            Self::DeleteAccount => {
                "Confirm it's you before you delete your account, then try again."
            }
            Self::AdminChange => "Confirm it's you before you make this change, then try again.",
        }
    }

    pub(crate) const fn not_from_a_session_message(self) -> &'static str {
        match self {
            Self::OwnSignIn => {
                "How you sign in can only be changed from a session you signed in to, after you confirm it's you."
            }
            Self::DeleteAccount => {
                "An account can only be deleted from a session its person signed in to, after they confirm it's them."
            }
            Self::AdminChange => {
                "This change can only be made from a session you signed in to, after you confirm it's you. An API key cannot make it."
            }
        }
    }
}

#[derive(Debug, Clone)]
struct TotpFindCarry {
    added_user_id: bool,
    added_is_verified: bool,
}

/// Model hooks for `UserTotpAuth`.
#[derive(Clone, Default)]
pub struct UserTotpAuthHooks {
    cache: Option<Arc<dyn HookCache>>,
}

impl std::fmt::Debug for UserTotpAuthHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserTotpAuthHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl UserTotpAuthHooks {
    /// Creates `UserTotpAuthHooks` backed by an optional shared `cache` for
    /// reauthentication confirmation checks (`reauthentication:confirmed:<sessionId>`).
    pub fn new(cache: Option<Arc<dyn HookCache>>) -> Self {
        Self { cache }
    }

    async fn assert_reauthenticated(
        &self,
        props: &InteractionProps,
        purpose: ReauthenticationPurpose,
    ) -> Result<(), DbError> {
        assert_reauthenticated(self.cache.as_deref(), props, purpose).await
    }
}

/// Checks that a non-root caller comes from an interactive session whose recent
/// reauthentication confirmation is present and unexpired in `cache`.
pub(crate) async fn assert_reauthenticated(
    cache: Option<&dyn HookCache>,
    props: &InteractionProps,
    purpose: ReauthenticationPurpose,
) -> Result<(), DbError> {
    if props.is_root {
        return Ok(());
    }
    let user_id = props
        .user_id
        .as_deref()
        .map(js::trim)
        .filter(|s| !s.is_empty());
    let session_id = props
        .session_id
        .as_deref()
        .map(js::trim)
        .filter(|s| !s.is_empty());
    let (Some(user_id), Some(session_id)) = (user_id, session_id) else {
        return Err(DbError::BadData(
            purpose.not_from_a_session_message().to_string(),
        ));
    };
    let Some(cache) = cache else {
        return Err(DbError::ReauthenticationRequired {
            message: purpose.required_message().to_string(),
            purpose: purpose.as_str().to_string(),
        });
    };
    let key = format!(
        "{REAUTHENTICATION_CONFIRMED_KEY_PREFIX}{}",
        session_id.to_ascii_lowercase()
    );
    let raw = cache.get(&key).await.map_err(|_| {
        DbError::ServiceUnavailable(REAUTHENTICATION_UNAVAILABLE_MESSAGE.to_string())
    })?;
    let now_ms = Utc::now().timestamp_millis();
    if raw
        .as_deref()
        .is_some_and(|val| is_confirmation_valid(val, user_id, now_ms))
    {
        return Ok(());
    }
    Err(DbError::ReauthenticationRequired {
        message: purpose.required_message().to_string(),
        purpose: purpose.as_str().to_string(),
    })
}

/// Checks whether a cached reauthentication JSON payload (`{"userId","confirmedAt"}`)
/// belongs to `user_id` (case-insensitively) and is still within the 10-minute window.
fn is_confirmation_valid(raw: &str, user_id: &str, now_ms: i64) -> bool {
    let Ok(kept) = serde_json::from_str::<Value>(raw) else {
        return false;
    };
    let Some(kept_user_id) = kept.get("userId").and_then(Value::as_str) else {
        return false;
    };
    if !kept_user_id.trim().eq_ignore_ascii_case(user_id.trim()) {
        return false;
    }
    let confirmed_at = kept.get("confirmedAt").and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_f64().filter(|n| n.is_finite()).map(|n| n as i64))
    });
    confirmed_at.is_some_and(|at| at.saturating_add(REAUTHENTICATION_WINDOW_MS) > now_ms)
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

pub(crate) async fn is_master_admin_two_factor_required(
    ctx: HookContext<'_>,
) -> Result<bool, DbError> {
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
            &InteractionProps::root_no_hooks(),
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

pub(crate) async fn count_verified_two_factor_methods(
    ctx: HookContext<'_>,
    user_id: &str,
) -> Result<u64, DbError> {
    let mut query = Map::new();
    query.insert("userId".to_string(), Value::String(user_id.to_string()));
    query.insert("isVerified".to_string(), Value::Bool(true));

    let totp_count = match find_pg_table("UserTotpAuth") {
        Some(totp_table) => {
            ctx.service
                .count_by(
                    totp_table,
                    query.clone(),
                    None,
                    &InteractionProps::root_no_hooks(),
                    false,
                )
                .await?
                .count
        }
        None => 0,
    };

    let webauthn_count = match find_pg_table("UserWebAuthn") {
        Some(webauthn_table) => {
            ctx.service
                .count_by(
                    webauthn_table,
                    query,
                    None,
                    &InteractionProps::root_no_hooks(),
                    false,
                )
                .await?
                .count
        }
        None => 0,
    };

    Ok(totp_count + webauthn_count)
}

/// Enforces the last-second-factor guard across `UserTotpAuth` and `UserWebAuthn` for the
/// rows being deleted, returning `true` if at least one row being deleted is verified.
pub(crate) async fn assert_two_factor_auth_keeps_a_second_step(
    ctx: HookContext<'_>,
    rows: &[PgRow],
) -> Result<bool, DbError> {
    let mut any_verified = false;
    let mut verified_removed_by_user: HashMap<String, u64> = HashMap::new();
    for row in rows {
        if row.get("isVerified") != Some(&Value::Bool(true)) {
            continue;
        }
        any_verified = true;
        if let Some(uid) = row
            .get("userId")
            .and_then(Value::as_str)
            .map(|s| s.to_ascii_lowercase())
        {
            *verified_removed_by_user.entry(uid).or_insert(0) += 1;
        }
    }

    if !any_verified {
        return Ok(false);
    }

    if let Some(user_table) = find_pg_table("User") {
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
                    &InteractionProps::root_no_hooks(),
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
    }

    Ok(true)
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
            // First, so nobody confirms that it's them for an app no sign-in of theirs asks for.
            assert_may_change_local_sign_in(ctx, &uid).await?;
            self.assert_reauthenticated(&create_by.props, ReauthenticationPurpose::OwnSignIn)
                .await?;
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
                &InteractionProps::root_no_hooks(),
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
            if update_by.props.is_master_admin {
                self.assert_reauthenticated(&update_by.props, ReauthenticationPurpose::AdminChange)
                    .await?;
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

        let any_verified = assert_two_factor_auth_keeps_a_second_step(ctx, &rows).await?;

        if !any_verified {
            return Ok(OnDelete::new(delete_by));
        }

        self.assert_reauthenticated(&delete_by.props, ReauthenticationPurpose::OwnSignIn)
            .await?;

        Ok(OnDelete::new(delete_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    use serde_json::json;
    use std::time::Duration;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn confirmation_validity_checks_user_and_window() {
        let now = 1_700_000_000_000_i64;
        let fresh = json!({ "userId": "User-ABC", "confirmedAt": now - 10_000 }).to_string();
        assert!(is_confirmation_valid(&fresh, "user-abc", now));
        assert!(!is_confirmation_valid(&fresh, "other-user", now));

        // Exactly at expiry (confirmedAt + 600_000 == now) is no longer valid.
        let at_edge = json!({
            "userId": "user-abc",
            "confirmedAt": now - REAUTHENTICATION_WINDOW_MS,
        })
        .to_string();
        assert!(!is_confirmation_valid(&at_edge, "user-abc", now));

        // 1ms before expiry is still valid.
        let just_before = json!({
            "userId": "user-abc",
            "confirmedAt": now - REAUTHENTICATION_WINDOW_MS + 1,
        })
        .to_string();
        assert!(is_confirmation_valid(&just_before, "user-abc", now));

        // Malformed JSON or missing fields fail closed.
        assert!(!is_confirmation_valid("not-json", "user-abc", now));
        assert!(!is_confirmation_valid(
            &json!({ "userId": "user-abc" }).to_string(),
            "user-abc",
            now
        ));
    }

    #[tokio::test]
    async fn assert_reauthenticated_enforces_session_cache_and_purpose() -> TestResult {
        let cache: Arc<dyn HookCache> = Arc::new(LocalCacheBackend::new(64));
        let hooks = UserTotpAuthHooks::new(Some(Arc::clone(&cache)));

        // Root always bypasses reauthentication.
        hooks
            .assert_reauthenticated(
                &InteractionProps::root(),
                ReauthenticationPurpose::OwnSignIn,
            )
            .await?;

        // Caller without a session_id is refused with BadData.
        let no_session = InteractionProps::for_user("user-1", None::<String>);
        assert_eq!(
            hooks
                .assert_reauthenticated(&no_session, ReauthenticationPurpose::OwnSignIn)
                .await,
            Err(DbError::BadData(
                ReauthenticationPurpose::OwnSignIn
                    .not_from_a_session_message()
                    .to_string()
            ))
        );
        assert_eq!(
            hooks
                .assert_reauthenticated(&no_session, ReauthenticationPurpose::AdminChange)
                .await,
            Err(DbError::BadData(
                ReauthenticationPurpose::AdminChange
                    .not_from_a_session_message()
                    .to_string()
            ))
        );

        // Caller with session_id but no cache entry gets ReauthenticationRequired.
        let mut with_session = InteractionProps::for_user("User-1", None::<String>);
        with_session.session_id = Some("Session-XYZ".to_string());
        assert_eq!(
            hooks
                .assert_reauthenticated(&with_session, ReauthenticationPurpose::OwnSignIn)
                .await,
            Err(DbError::ReauthenticationRequired {
                message: "Confirm it's you before you change how you sign in, then try again."
                    .to_string(),
                purpose: "OwnSignIn".to_string(),
            })
        );
        assert_eq!(
            hooks
                .assert_reauthenticated(&with_session, ReauthenticationPurpose::AdminChange)
                .await,
            Err(DbError::ReauthenticationRequired {
                message: "Confirm it's you before you make this change, then try again."
                    .to_string(),
                purpose: "AdminChange".to_string(),
            })
        );

        // Seed confirmation under lowercased session key; matches case-insensitively.
        let payload = json!({
            "userId": "user-1",
            "confirmedAt": Utc::now().timestamp_millis(),
        })
        .to_string();
        cache
            .set(
                "reauthentication:confirmed:session-xyz",
                payload,
                Duration::from_secs(600),
            )
            .await?;
        hooks
            .assert_reauthenticated(&with_session, ReauthenticationPurpose::OwnSignIn)
            .await?;
        hooks
            .assert_reauthenticated(&with_session, ReauthenticationPurpose::AdminChange)
            .await?;

        // Different user sharing the same session key is refused.
        let mut other_user = InteractionProps::for_user("user-2", None::<String>);
        other_user.session_id = Some("session-xyz".to_string());
        assert!(matches!(
            hooks
                .assert_reauthenticated(&other_user, ReauthenticationPurpose::OwnSignIn)
                .await,
            Err(DbError::ReauthenticationRequired { purpose, .. }) if purpose == "OwnSignIn"
        ));

        // Without a cache, fails closed with ReauthenticationRequired.
        let no_cache_hooks = UserTotpAuthHooks::new(None);
        assert!(format!("{no_cache_hooks:?}").contains("UserTotpAuthHooks"));
        assert!(matches!(
            no_cache_hooks
                .assert_reauthenticated(&with_session, ReauthenticationPurpose::OwnSignIn)
                .await,
            Err(DbError::ReauthenticationRequired { purpose, .. }) if purpose == "OwnSignIn"
        ));

        // Cover DeleteAccount messages and parse_confirmed_at float / invalid branches.
        assert!(!ReauthenticationPurpose::DeleteAccount
            .required_message()
            .is_empty());
        assert!(!ReauthenticationPurpose::DeleteAccount
            .not_from_a_session_message()
            .is_empty());
        assert!(!ReauthenticationPurpose::OwnSignIn
            .not_from_a_session_message()
            .is_empty());

        Ok(())
    }
}
