//! Hooks for `User` (Node's `UserService`): what a write to an account is held to, and what it
//! ends.
//!
//! - A CHANGE TO HOW SOMEONE SIGNS IN, OR TO WHO RUNS THE SERVER, WAITS UNTIL THE SESSION THAT
//!   ASKS CONFIRMS IT'S ITS PERSON'S: a new password or email address, two-factor
//!   authentication turned off, an account deleted, and a master admin made or unmade. A
//!   session says who signed in, not who is asking now. The request that is refused goes
//!   through once they have confirmed; an API key has no session and is refused.
//! - Two-factor authentication is turned on or off by its owner alone, on only with something
//!   set up for it to ask for, and stays on while the server requires it of master admins. A
//!   password is one the rule for new ones takes, and neither is set while single sign-on
//!   manages how its person signs in.
//! - A person's own new address is refused by a server that cannot send the email that confirms
//!   it, before their session is asked to confirm anything.
//! - A new password ends what was given under the old one: every session, and the reset and
//!   sign-in links already sent. A blocked person's sessions end, and so do a new master
//!   admin's signed in without the second step the server requires of them. Two-factor
//!   authentication turned on ends the consents given without it: each project's single
//!   sign-on asks for both. Every server hears of an account blocked, made a master admin, or
//!   deleted, and reads it again.
//! - An account in a project is not deleted.
//! - Whether a password is its person's own, and the links that sign them in, are written by
//!   OneUptime alone.
//!
//! What OneUptime writes itself (root: a reset link, single sign-on, SCIM, the Admin
//! Dashboard's own routes) is not asked to confirm, and ends the same sessions.

use crate::column_writers::column_write_refusal;
use crate::defaults::{PENDING_EMAIL, PENDING_EMAIL_EXPIRES};
use crate::deps::{HookCache, ServerEmailStatus, UserSeatLimitChecker};
use crate::js;
use crate::resource_defaults::validate_new_password;
use crate::user_totp_auth::{
    assert_reauthenticated, count_verified_two_factor_methods, is_master_admin_two_factor_required,
    ReauthenticationPurpose,
};
use async_trait::async_trait;
use ou_db_pg::project_sso_consents::end_consents_of;
use ou_db_pg::{
    find_table, AccessChange, AccessChangeAnnouncer, AccessChangeRelay, CarryForward, CreateBy,
    DatabaseRequestType, DbError, DeleteBy, HookContext, InteractionProps, ModelHooks, OnCreate,
    OnDelete, OnUpdate, PgRow, UpdateBy,
};
use ou_wire::LIMIT_MAX;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

/// The table these hooks are for.
pub const USER_TABLE: &str = "User";

/// `enableTwoFactorAuth` written as anything but true or false.
pub const TWO_FACTOR_AUTH_NOT_BOOLEAN_MESSAGE: &str =
    "Two-factor authentication is turned on or off with true or false (enableTwoFactorAuth).";

/// Node's `TWO_FACTOR_AUTH_OWN_ACCOUNT_ON_MESSAGE`.
pub const TWO_FACTOR_AUTH_OWN_ACCOUNT_ON_MESSAGE: &str =
    "You can only turn on two factor authentication for your own account.";

/// The same, turning it off.
pub const TWO_FACTOR_AUTH_OWN_ACCOUNT_OFF_MESSAGE: &str =
    "You can only turn off two factor authentication for your own account.";

/// Node's `TWO_FACTOR_AUTH_NEEDS_A_METHOD_MESSAGE`.
pub const TWO_FACTOR_AUTH_NEEDS_A_METHOD_MESSAGE: &str = "Set up an authenticator app, a security key or a passkey first, then turn on two factor authentication.";

/// Node's `MASTER_ADMIN_TWO_FACTOR_STAYS_ON_MESSAGE`.
pub const MASTER_ADMIN_TWO_FACTOR_STAYS_ON_MESSAGE: &str = "This server requires two-factor authentication of every master admin, so it stays on for your account. A master admin can stop requiring it in the Admin Dashboard, under Settings > Authentication.";

/// Node's `SSO_MANAGED_SIGN_IN_MESSAGE`.
pub const SSO_MANAGED_SIGN_IN_MESSAGE: &str = "Your organization signs you in with single sign-on (SSO), so your password, passkeys and two-factor authentication are managed by your identity provider, not by OneUptime.";

/// Node's `EMAIL_CHANGE_CANNOT_BE_EMAILED_MESSAGE`.
const EMAIL_CHANGE_CANNOT_BE_EMAILED_MESSAGE: &str = "This server cannot send email yet, so it cannot confirm a new email address. Ask your server's admin to change your email address.";

/// Node's `ACCOUNT_IN_A_PROJECT_MESSAGE`.
pub const ACCOUNT_IN_A_PROJECT_MESSAGE: &str = "You cannot delete your account because you are a member of one or more projects. Please leave all projects before deleting your account.";

/// Node's `SOMEONES_ACCOUNT_IN_A_PROJECT_MESSAGE`.
pub const SOMEONES_ACCOUNT_IN_A_PROJECT_MESSAGE: &str = "This account is a member of one or more projects, so it cannot be deleted. Remove it from each project on its Projects page first, then delete it.";

/// Why a session ended, as `UserSession.revokedReason` keeps it
/// (`SESSION_END_CAUSE_REVOKED_REASONS`).
mod revoked_reason {
    /// `SessionEndCause.PasswordChanged`.
    pub(super) const PASSWORD_CHANGED: &str = "Password changed";
    /// `SessionEndCause.EmailChanged`.
    pub(super) const EMAIL_CHANGED: &str = "Email changed";
    /// `SessionEndCause.AccountBlocked`.
    pub(super) const ACCOUNT_BLOCKED: &str = "User blocked";
    /// `SessionEndCause.MadeMasterAdmin`, as the refresh of a session a project's provider opened
    /// ends it too (`ou-auth`).
    pub(super) const MADE_MASTER_ADMIN: &str = "Made a master admin";
    /// `SessionEndCause.TwoFactorRequired`.
    pub(super) const TWO_FACTOR_REQUIRED: &str = "Two factor auth required by admin";
}

/// What OneUptime keeps of how an account signs in, and writes itself: whether its password was
/// made up for it, and the links that were sent. They decide who is asked for two-factor
/// authentication and who a link signs in, so a master admin sets none of them by hand, where no
/// confirmation is asked.
const SIGN_IN_COLUMNS_ONEUPTIME_WRITES: [&str; 6] = [
    "isPasswordGenerated",
    "passwordSalt",
    "resetPasswordToken",
    "resetPasswordExpires",
    "magicLinkToken",
    "magicLinkExpires",
];

/// Refuses a write by anybody but OneUptime of [`SIGN_IN_COLUMNS_ONEUPTIME_WRITES`].
fn refuse_sign_in_columns_oneuptime_writes(
    write: DatabaseRequestType,
    data: &PgRow,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let named = SIGN_IN_COLUMNS_ONEUPTIME_WRITES
        .into_iter()
        .find(|column| !props.is_root && data.contains_key(*column));
    named.map_or(Ok(()), |column| {
        Err(DbError::BadData(column_write_refusal(
            write,
            USER_TABLE,
            column,
            &[],
        )))
    })
}

/// Where an account's wrong second-step codes are counted (`TwoFactorWrongCodes`).
const WRONG_CODES_KEY_PREFIX: &str = "identity:two-factor-wrong-codes:";

/// The kinds of second-step code, counted apart (`TwoFactorCodeKind`).
const WRONG_CODE_KINDS: [&str; 2] = ["authenticator-code", "backup-code"];

/// Model hooks for `User`.
#[derive(Clone, Default)]
pub struct AccountWriteHooks {
    cache: Option<Arc<dyn HookCache>>,
    access_changes: AccessChangeRelay,
    seat_limit_checker: Option<Arc<dyn UserSeatLimitChecker>>,
    server_email: Option<Arc<dyn ServerEmailStatus>>,
}

impl std::fmt::Debug for AccountWriteHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountWriteHooks")
            .field("cache", &self.cache.is_some())
            .field("seat_limit_checker", &self.seat_limit_checker.is_some())
            .field("server_email", &self.server_email.is_some())
            .finish()
    }
}

impl AccountWriteHooks {
    /// The hooks, reading confirmations in `cache` and announcing through `access_changes`.
    pub fn new(cache: Option<Arc<dyn HookCache>>, access_changes: AccessChangeRelay) -> Self {
        Self {
            cache,
            access_changes,
            seat_limit_checker: None,
            server_email: None,
        }
    }

    /// Attaches an Enterprise seat-limit checker enforced on every `User` create (`#16133`).
    pub fn with_seat_limit_checker(
        mut self,
        checker: Option<Arc<dyn UserSeatLimitChecker>>,
    ) -> Self {
        self.seat_limit_checker = checker;
        self
    }

    /// The same, asking `server_email` whether the server can send email; nobody without it.
    pub(crate) fn with_server_email(
        mut self,
        server_email: Option<Arc<dyn ServerEmailStatus>>,
    ) -> Self {
        self.server_email = server_email;
        self
    }

    async fn confirmed(
        &self,
        ctx: HookContext<'_>,
        props: &InteractionProps,
        purpose: ReauthenticationPurpose,
    ) -> Result<(), DbError> {
        assert_reauthenticated(self.cache.as_deref(), Some(ctx.service), props, purpose).await
    }

    /// Two-factor authentication turned on or off (`UserService.onBeforeUpdate`), by whoever is
    /// not OneUptime: for their own account alone, on with something to ask for, off unless the
    /// server requires it of the master admin they are, and then once they have confirmed.
    async fn assert_two_factor_auth_may_change(
        &self,
        ctx: HookContext<'_>,
        props: &InteractionProps,
        rows: &[PgRow],
        turns_on: bool,
    ) -> Result<(), DbError> {
        let caller = props.user_id.as_deref().unwrap_or_default();
        if caller.is_empty() || rows.iter().any(|row| !is_row_of(row, caller)) {
            return Err(DbError::BadData(
                if turns_on {
                    TWO_FACTOR_AUTH_OWN_ACCOUNT_ON_MESSAGE
                } else {
                    TWO_FACTOR_AUTH_OWN_ACCOUNT_OFF_MESSAGE
                }
                .to_string(),
            ));
        }
        let Some(own) = rows.first() else {
            return Ok(());
        };
        if turns_on {
            assert_may_change_local_sign_in(ctx, caller).await?;
            if count_verified_two_factor_methods(ctx, caller).await? < 1 {
                return Err(DbError::BadData(
                    TWO_FACTOR_AUTH_NEEDS_A_METHOD_MESSAGE.to_string(),
                ));
            }
            return Ok(());
        }
        // The server's requirement covers a master admin with a password of their own.
        if flag(own, "isMasterAdmin")
            && !flag(own, "isPasswordGenerated")
            && is_master_admin_two_factor_required(ctx).await?
        {
            return Err(DbError::BadData(
                MASTER_ADMIN_TWO_FACTOR_STAYS_ON_MESSAGE.to_string(),
            ));
        }
        if flag(own, "enableTwoFactorAuth") {
            self.confirmed(ctx, props, ReauthenticationPurpose::OwnSignIn)
                .await?;
        }
        Ok(())
    }

    /// A new password or address waits until the caller's session has confirmed it's theirs:
    /// for their own account, and for anybody else's, which only a master admin writes
    /// (`UserService.assertSignInChangeIsConfirmed`). Only a change asks: the address an account
    /// has already, which every save of the profile's form sends, does not. A person's own new
    /// address needs a server that can email it: asked first, so nobody confirms for a change
    /// that cannot happen. A master admin's is written straight away.
    async fn assert_sign_in_change_is_confirmed(
        &self,
        ctx: HookContext<'_>,
        props: &InteractionProps,
        rows: &[PgRow],
        changes_password: bool,
        new_email: Option<&str>,
    ) -> Result<(), DbError> {
        let caller = match props.user_id.as_deref() {
            Some(caller) if !props.is_root && !caller.is_empty() => caller,
            _ => return Ok(()),
        };
        // Decided before the wait, so the future holds none of the iterator's closures.
        let purpose = {
            let mut changing = rows
                .iter()
                .filter(|row| changes_password || changes_email(row, new_email))
                .peekable();
            if changing.peek().is_none() {
                return Ok(());
            }
            if changing.any(|row| !is_row_of(row, caller)) {
                ReauthenticationPurpose::AdminChange
            } else {
                ReauthenticationPurpose::OwnSignIn
            }
        };
        let is_own_new_address = matches!(purpose, ReauthenticationPurpose::OwnSignIn)
            && !props.is_master_admin
            && rows.iter().any(|row| changes_email(row, new_email));
        if let Some(server_email) = self.server_email.as_ref().filter(|_| is_own_new_address) {
            if !server_email.can_send_email().await {
                return Err(DbError::BadData(
                    EMAIL_CHANGE_CANNOT_BE_EMAILED_MESSAGE.to_string(),
                ));
            }
        }
        self.confirmed(ctx, props, purpose).await
    }

    /// Forgets the account's wrong second-step codes (`TwoFactorWrongCodes.forget`): whoever
    /// entered them held the old password or a link, and neither signs anybody in now. Never
    /// fails the write.
    async fn forget_wrong_codes(&self, user_id: &str) {
        let Some(cache) = self.cache.as_deref() else {
            return;
        };
        let user_id = user_id.trim().to_ascii_lowercase();
        for kind in WRONG_CODE_KINDS {
            let key = format!("{WRONG_CODES_KEY_PREFIX}{{{user_id}}}:{kind}");
            if let Err(err) = cache.delete(&key).await {
                tracing::warn!(error = %err, "the wrong two-factor codes of an account could not be forgotten");
            }
        }
    }

    /// Every server reads these accounts again: who is blocked and who is a master admin
    /// (`RealtimeAccessChangeKind.AccountChanged`).
    async fn announce_account_changed(&self, user_ids: &[Uuid]) {
        for user_id in user_ids {
            self.access_changes
                .announce(AccessChange::AccountChanged {
                    user_id: user_id.to_string(),
                })
                .await;
        }
    }
}

/// `InteractionProps` of OneUptime itself, whose writes run the hooks of the table written.
fn root() -> InteractionProps {
    InteractionProps::root()
}

fn flag(row: &PgRow, column: &str) -> bool {
    row.get(column).and_then(Value::as_bool) == Some(true)
}

fn id_of(row: &PgRow) -> Option<String> {
    row.get("_id").and_then(ou_db_pg::relation_id::read)
}

fn is_row_of(row: &PgRow, user_id: &str) -> bool {
    id_of(row).is_some_and(|id| id.eq_ignore_ascii_case(user_id.trim()))
}

/// Whether a query's `_id` names `user_id` and nobody else: by its id, or as a write held to
/// the rows it may make names them.
fn names_only(id: Option<&Value>, user_id: &str) -> bool {
    let Some(id) = id else {
        return false;
    };
    let is_theirs = |id: &Value| {
        ou_db_pg::relation_id::read(id).is_some_and(|id| id.eq_ignore_ascii_case(user_id.trim()))
    };
    match id.get("value").and_then(Value::as_array) {
        Some(ids) => !ids.is_empty() && ids.iter().all(is_theirs),
        None => is_theirs(id),
    }
}

/// A column's text, sent plain or as the typed value the clients send.
fn text_of(value: Option<&Value>) -> Option<&str> {
    match value? {
        Value::String(text) => Some(text.as_str()),
        Value::Object(typed) => typed.get("value").and_then(Value::as_str),
        _ => None,
    }
}

/// The address a write gives, as accounts keep one: trimmed, in lower case.
fn written_email(data: &Map<String, Value>) -> Option<String> {
    text_of(data.get("email"))
        .map(|email| js::trim(email).to_lowercase())
        .filter(|email| !email.is_empty())
}

/// Whether `row`'s address is another than `new_email`. An account without one counts as
/// changed.
fn changes_email(row: &PgRow, new_email: Option<&str>) -> bool {
    new_email.is_some_and(|new| {
        !text_of(row.get("email"))
            .unwrap_or_default()
            .trim()
            .eq_ignore_ascii_case(new)
    })
}

/// Supported reader language codes in Node's `READER_LANGUAGE_CODES` order.
const READER_LANGUAGE_CODES: &[&str] = &[
    "en", "de", "fr", "es", "it", "pt", "nl", "da", "no", "sv", "ru", "ja", "ko", "zh-CN", "zh-TW",
    "hi", "fa", "ar",
];

fn unsupported_user_language_message() -> String {
    format!(
        "Language must be one of: {}. Leave it empty for English.",
        READER_LANGUAGE_CODES.join(", ")
    )
}

/// Normalizes a non-empty language tag into a supported server locale code, or `None` when
/// unsupported (`Types/UserLanguage.ts:normalizeUserLanguageToStore`).
fn normalize_user_language_code(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = trimmed.to_ascii_lowercase().replace('_', "-");
    if matches!(normalized.as_str(), "zh-tw" | "zh-hk" | "zh-mo" | "zh-hant")
        || normalized.starts_with("zh-tw-")
        || normalized.starts_with("zh-hk-")
        || normalized.starts_with("zh-mo-")
        || normalized.starts_with("zh-hant-")
    {
        return Some("zh-TW");
    }
    if normalized == "zh" || normalized.starts_with("zh-") {
        return Some("zh-CN");
    }
    if let Some(&exact) = READER_LANGUAGE_CODES
        .iter()
        .find(|&&code| code.eq_ignore_ascii_case(&normalized))
    {
        return Some(exact);
    }
    let base = normalized.split('-').next().unwrap_or_default();
    if matches!(base, "no" | "nb" | "nn") {
        return Some("no");
    }
    READER_LANGUAGE_CODES
        .iter()
        .copied()
        .find(|&code| code.eq_ignore_ascii_case(base))
}

/// Normalizes `data["language"]` on account create/update (`UserService.normalizeLanguage`):
/// empty/null becomes `null`, supported locale variants become their canonical code, and unknown
/// values are refused with 400.
fn normalize_language_in_write(data: &mut Map<String, Value>) -> Result<(), DbError> {
    let Some(raw_val) = data.get("language") else {
        return Ok(());
    };
    if raw_val.is_null() {
        return Ok(());
    }
    let Some(raw_str) = text_of(Some(raw_val)) else {
        return Err(DbError::BadData(unsupported_user_language_message()));
    };
    if raw_str.trim().is_empty() {
        data.insert("language".to_string(), Value::Null);
        return Ok(());
    }
    let Some(canonical) = normalize_user_language_code(raw_str) else {
        return Err(DbError::BadData(unsupported_user_language_message()));
    };
    data.insert("language".to_string(), Value::String(canonical.to_string()));
    Ok(())
}

/// Refuses an explicit empty password (`""` or `{ "_type": "HashedString", "value": "" }`) on
/// non-root `User` writes (`Types/Password.ts`: `"Password is required."`).
fn reject_empty_password_for(value: Option<&Value>, is_root: bool) -> Result<(), DbError> {
    if is_root {
        return Ok(());
    }
    let is_empty = match value {
        Some(Value::String(s)) => s.is_empty(),
        Some(Value::Object(map)) => map
            .get("value")
            .and_then(Value::as_str)
            .is_some_and(str::is_empty),
        _ => false,
    };
    if is_empty {
        return Err(DbError::BadData("Password is required.".to_string()));
    }
    Ok(())
}

/// Whether a write gives an account a password: anything but none, or an empty one, which
/// clears it.
fn writes_password(data: &Map<String, Value>) -> bool {
    match data.get("password") {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(value @ (Value::String(_) | Value::Object(_))) => {
            text_of(Some(value)).is_none_or(|text| !text.is_empty())
        }
        Some(_) => true,
    }
}

/// Refuses a change to how someone signs in while single sign-on manages it
/// (`SsoManagedSignIn.assertMayChangeLocalSignIn`): while the server requires it, or while every
/// project they are in, an invitation not accepted yet included, requires it and manages
/// sign-in with it, and at least one of them is not blocked. Never a master admin.
pub(crate) async fn assert_may_change_local_sign_in(
    ctx: HookContext<'_>,
    user_id: &str,
) -> Result<(), DbError> {
    let Ok(id) = Uuid::parse_str(user_id.trim()) else {
        return Ok(());
    };
    let select = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("isMasterAdmin".to_string(), Value::Bool(true)),
    ]);
    let user = ctx
        .service
        .find_one_by_id(table(USER_TABLE)?, id, Some(&select), &root())
        .await?
        .ok_or_else(|| DbError::NotFound("User not found.".to_string()))?;
    if flag(&user, "isMasterAdmin") {
        return Ok(());
    }
    let config = rows_of(
        ctx,
        "GlobalConfig",
        json!({ "_id": Uuid::nil().to_string() }),
        json!({ "requireSsoForLogin": true }),
        1,
    );
    if config
        .await?
        .first()
        .is_some_and(|config| flag(config, "requireSsoForLogin"))
    {
        return Err(sso_managed());
    }
    let memberships = rows_of(
        ctx,
        "TeamMember",
        json!({ "userId": user_id }),
        json!({ "projectId": true }),
        LIMIT_MAX,
    )
    .await?;
    let projects: HashSet<String> = memberships
        .iter()
        .filter_map(|member| {
            member
                .get("projectId")
                .and_then(ou_db_pg::relation_id::read)
        })
        .map(|id| id.to_ascii_lowercase())
        .collect();
    if projects.is_empty() {
        return Ok(());
    }
    let projects = rows_of(
        ctx,
        "Project",
        json!({ "_id": { "_type": "Includes", "value": projects } }),
        json!({ "requireSsoForLogin": true, "manageSignInWithSso": true, "isBlocked": true }),
        LIMIT_MAX,
    )
    .await?;
    let manages = |project: &PgRow| {
        flag(project, "requireSsoForLogin") && flag(project, "manageSignInWithSso")
    };
    let is_open = |project: &PgRow| !flag(project, "isBlocked");
    if projects.iter().any(is_open) && projects.iter().all(manages) {
        return Err(sso_managed());
    }
    Ok(())
}

fn sso_managed() -> DbError {
    DbError::BadData(SSO_MANAGED_SIGN_IN_MESSAGE.to_string())
}

fn table(name: &str) -> Result<&'static ou_schema_ir::PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::Database(format!("No table is named {name}.")))
}

/// The rows of `table_name` matching `query`, read as OneUptime.
async fn rows_of(
    ctx: HookContext<'_>,
    table_name: &str,
    query: Value,
    select: Value,
    limit: u32,
) -> Result<Vec<PgRow>, DbError> {
    Ok(ctx
        .service
        .find_by(
            table(table_name)?,
            query.as_object().cloned().unwrap_or_default(),
            select.as_object(),
            None,
            0,
            limit,
            &root(),
            false,
        )
        .await?
        .rows)
}

/// Ends every live session of `user_ids` but `except`'s, for `reason`
/// (`UserSessionService.revokeAllSessionsByUserId`): a write of `UserSession`, whose own hooks
/// tell every server.
pub(crate) async fn revoke_sessions_of(
    ctx: HookContext<'_>,
    user_ids: &[String],
    reason: &str,
    except: Option<&str>,
) -> Result<(), DbError> {
    if user_ids.is_empty() {
        return Ok(());
    }
    let mut query = Map::from_iter([
        (
            "userId".to_string(),
            json!({ "_type": "Includes", "value": user_ids }),
        ),
        ("isRevoked".to_string(), Value::Bool(false)),
    ]);
    if let Some(except) = except {
        query.insert(
            "_id".to_string(),
            json!({ "_type": "IncludesNone", "value": [except] }),
        );
    }
    let data = Map::from_iter([
        ("isRevoked".to_string(), Value::Bool(true)),
        (
            "revokedAt".to_string(),
            Value::String(chrono::Utc::now().to_rfc3339()),
        ),
        (
            "revokedReason".to_string(),
            Value::String(reason.to_string()),
        ),
    ]);
    ctx.service
        .update_by(table("UserSession")?, UpdateBy::new(query, data, root()))
        .await?;
    Ok(())
}

/// Signs out the master admins whose own two-factor authentication is off, but for session
/// `except` (`MasterAdminTwoFactorRequirement.endSessionsOfMasterAdminsWithoutIt`): while the
/// server requires it of them, none stays signed in with a password alone.
pub(crate) async fn end_sessions_of_master_admins_without_two_factor(
    ctx: HookContext<'_>,
    except: Option<&str>,
) -> Result<(), DbError> {
    let query = json!({
        "isMasterAdmin": true, "enableTwoFactorAuth": false, "isPasswordGenerated": false,
    });
    let without: Vec<String> = rows_of(ctx, USER_TABLE, query, json!({ "_id": true }), LIMIT_MAX)
        .await?
        .iter()
        .filter_map(id_of)
        .collect();
    revoke_sessions_of(ctx, &without, revoked_reason::TWO_FACTOR_REQUIRED, except).await
}

/// The accounts whose password or email address a write changes, or that it makes master admins,
/// as they were before it, and those it turns two-factor authentication on for.
struct AccountUpdateCarry {
    new_passwords: Vec<String>,
    moved_emails: Vec<String>,
    new_master_admins: Vec<String>,
    second_step_added: Vec<Uuid>,
}

/// What a write of an account's password or address, or of its two-factor authentication, is
/// checked with: the account's standing, and what it has now.
fn account_select() -> Map<String, Value> {
    [
        "_id",
        "email",
        "isMasterAdmin",
        "enableTwoFactorAuth",
        "isPasswordGenerated",
    ]
    .into_iter()
    .map(|column| (column.to_string(), Value::Bool(true)))
    .collect()
}

#[async_trait]
impl ModelHooks for AccountWriteHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let props = &create_by.props;
        refuse_sign_in_columns_oneuptime_writes(
            DatabaseRequestType::Create,
            &create_by.data,
            props,
        )?;
        if !props.is_root
            && props.is_master_admin
            && create_by.data.get("isMasterAdmin") == Some(&Value::Bool(true))
        {
            self.confirmed(ctx, props, ReauthenticationPurpose::AdminChange)
                .await?;
        }
        normalize_language_in_write(&mut create_by.data)?;
        reject_empty_password_for(create_by.data.get("password"), create_by.props.is_root)?;
        validate_new_password(create_by.data.get("password"))?;
        // Enterprise seat limit (`UserService.onBeforeCreate`, #16133): intentionally enforced
        // even for `is_root` writes because team invitations create invited users as root.
        if let Some(checker) = &self.seat_limit_checker {
            checker.assert_seat_available_for_new_user().await?;
        }
        Ok(OnCreate::new(create_by))
    }

    /// Once the caller's own columns have passed their check: the columns only OneUptime writes.
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let create_by = &mut on_create.create_by;
        let has_phone = text_of(create_by.data.get("companyPhoneNumber"))
            .is_some_and(|phone| !phone.trim().is_empty());
        if has_phone && create_by.props.is_master_admin && !create_by.props.is_root {
            create_by.data.insert(
                "isCompanyPhoneNumberAddedByAdmin".to_string(),
                Value::Bool(true),
            );
        }
        Ok(())
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let props = update_by.props.clone();
        refuse_sign_in_columns_oneuptime_writes(
            DatabaseRequestType::Update,
            &update_by.data,
            &props,
        )?;
        let two_factor_auth = match update_by.data.get("enableTwoFactorAuth") {
            None => None,
            Some(Value::Bool(on)) => Some(*on),
            Some(_) => {
                return Err(DbError::BadData(
                    TWO_FACTOR_AUTH_NOT_BOOLEAN_MESSAGE.to_string(),
                ))
            }
        };
        // Asked before anything below reads or writes.
        if !props.is_root && props.is_master_admin && update_by.data.contains_key("isMasterAdmin") {
            self.confirmed(ctx, &props, ReauthenticationPurpose::AdminChange)
                .await?;
        }
        normalize_language_in_write(&mut update_by.data)?;
        reject_empty_password_for(update_by.data.get("password"), update_by.props.is_root)?;
        let changes_password = writes_password(&update_by.data);
        let new_email = written_email(&update_by.data);
        let switches_two_factor_auth = two_factor_auth.filter(|_| !props.is_root);
        let makes_master_admins = update_by.data.get("isMasterAdmin") == Some(&Value::Bool(true));
        let rows = if changes_password
            || new_email.is_some()
            || switches_two_factor_auth.is_some()
            || makes_master_admins
        {
            ctx.service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &account_select())
                .await?
        } else {
            Vec::new()
        };
        if let Some(turns_on) = switches_two_factor_auth {
            self.assert_two_factor_auth_may_change(ctx, &props, &rows, turns_on)
                .await?;
        }
        // Before the rule for a new one, so somebody who cannot set one is not told to make it
        // longer. It is the caller who is asked: a person writes their own account alone, and a
        // master admin is exempt.
        if let Some(caller) = props
            .user_id
            .as_deref()
            .filter(|_| changes_password && !props.is_root)
        {
            assert_may_change_local_sign_in(ctx, caller).await?;
        }
        validate_new_password(update_by.data.get("password"))?;
        self.assert_sign_in_change_is_confirmed(
            ctx,
            &props,
            &rows,
            changes_password,
            new_email.as_deref(),
        )
        .await?;

        // A reset or sign-in link goes with the address it was sent to: whoever reads the old
        // mailbox could otherwise take the account after it has moved. So does another change of
        // the address that still waits for its link. A person's own new address is not written
        // yet, so theirs stay (`UserEmailChangeHooks`). Writing these
        // through `server_set_columns` commits them in the same atomic `UPDATE` statement as the
        // email change so a failed update (e.g. duplicate email) never burns active links (#16132).
        let moved_emails: Vec<String> =
            if new_email.is_some() && (props.is_root || props.is_master_admin) {
                rows.iter()
                    .filter(|row| changes_email(row, new_email.as_deref()))
                    .filter_map(id_of)
                    .collect()
            } else {
                Vec::new()
            };
        if !moved_emails.is_empty() {
            update_by.server_set_columns.extend(no_links());
            update_by.server_set_columns.extend(no_waiting_address());
        }
        let new_passwords: Vec<String> = if changes_password {
            rows.iter().filter_map(id_of).collect()
        } else {
            Vec::new()
        };
        let new_master_admins: Vec<String> = rows
            .iter()
            .filter(|row| makes_master_admins && !flag(row, "isMasterAdmin"))
            .filter_map(id_of)
            .collect();
        let second_step_added: Vec<Uuid> = rows
            .iter()
            .filter(|row| {
                switches_two_factor_auth == Some(true) && !flag(row, "enableTwoFactorAuth")
            })
            .filter_map(|row| Uuid::parse_str(&id_of(row)?).ok())
            .collect();
        if !new_passwords.is_empty()
            || !moved_emails.is_empty()
            || !new_master_admins.is_empty()
            || !second_step_added.is_empty()
        {
            return Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(AccountUpdateCarry {
                    new_passwords,
                    moved_emails,
                    new_master_admins,
                    second_step_added,
                }),
            ));
        }
        Ok(OnUpdate::new(update_by))
    }

    /// Once the caller's own columns have passed their check: the columns only OneUptime
    /// writes, in the same write, so there is no moment at which a new password is stored and a
    /// link sent under the old one works.
    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if let Some(phone) = update_by.data.get("companyPhoneNumber") {
            let is_cleared = text_of(Some(phone)).is_none_or(|phone| phone.trim().is_empty());
            if is_cleared {
                update_by.data.insert(
                    "isCompanyPhoneNumberAddedByAdmin".to_string(),
                    Value::Bool(false),
                );
            } else if !update_by.props.is_root {
                let is_own = update_by
                    .props
                    .user_id
                    .as_deref()
                    .is_some_and(|caller| names_only(update_by.query.get("_id"), caller));
                update_by.data.insert(
                    "isCompanyPhoneNumberAddedByAdmin".to_string(),
                    Value::Bool(update_by.props.is_master_admin && !is_own),
                );
            }
        }
        if update_by.data.contains_key("password") {
            // Only a random password nobody was given is marked generated.
            update_by
                .data
                .insert("isPasswordGenerated".to_string(), Value::Bool(false));
        }
        if writes_password(&update_by.data) {
            update_by.data.extend(no_links());
            // One asked for in this very write waits as any other does.
            if !update_by.data.contains_key(PENDING_EMAIL) {
                update_by.data.extend(no_waiting_address());
            }
        }
        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let data = on_update.update_by.data.clone();
        if data.contains_key("isBlocked") || data.contains_key("isMasterAdmin") {
            self.announce_account_changed(updated_ids).await;
        }
        // Unblocked, they sign in again: the sessions a block ended stay ended.
        if data.get("isBlocked") == Some(&Value::Bool(true)) {
            let blocked: Vec<String> = updated_ids.iter().map(Uuid::to_string).collect();
            revoke_sessions_of(ctx, &blocked, revoked_reason::ACCOUNT_BLOCKED, None).await?;
        }
        if let Some(carry) = on_update.carry_forward.take::<AccountUpdateCarry>() {
            // They sign in again as master admins: the rules for those - a second step where the
            // server requires one, no project's own provider - were not asked of their sessions.
            // Never fails the write, which is saved.
            let ended = revoke_sessions_of(
                ctx,
                &carry.new_master_admins,
                revoked_reason::MADE_MASTER_ADMIN,
                None,
            )
            .await;
            if let Err(err) = ended {
                tracing::error!(error = %err, "accounts were made master admins, but the sessions they had could not be ended");
            }
            if !carry.new_passwords.is_empty() {
                revoke_sessions_of(
                    ctx,
                    &carry.new_passwords,
                    revoked_reason::PASSWORD_CHANGED,
                    None,
                )
                .await?;
                for account in &carry.new_passwords {
                    self.forget_wrong_codes(account).await;
                }
            }
            let email_only: Vec<String> = carry
                .moved_emails
                .into_iter()
                .filter(|id| {
                    !carry
                        .new_passwords
                        .iter()
                        .any(|pw_id| pw_id.eq_ignore_ascii_case(id))
                })
                .collect();
            if !email_only.is_empty() {
                revoke_sessions_of(ctx, &email_only, revoked_reason::EMAIL_CHANGED, None).await?;
            }
            let pool = ctx.service.primary_pool();
            if let Some(pool) = pool.filter(|_| !carry.second_step_added.is_empty()) {
                end_consents_of(pool, &carry.second_step_added)
                    .await
                    .map_err(|e| DbError::Database(e.to_string()))?;
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let props = delete_by.props.clone();
        let caller = props.user_id.as_deref().unwrap_or_default();
        for user_id in rows.iter().filter_map(id_of) {
            let memberships = rows_of(
                ctx,
                "TeamMember",
                json!({ "userId": user_id }),
                json!({ "_id": true }),
                1,
            )
            .await?;
            if !memberships.is_empty() {
                return Err(DbError::BadData(
                    if user_id.eq_ignore_ascii_case(caller) {
                        ACCOUNT_IN_A_PROJECT_MESSAGE
                    } else {
                        SOMEONES_ACCOUNT_IN_A_PROJECT_MESSAGE
                    }
                    .to_string(),
                ));
            }
        }
        // After the rule that it is in no project, so nobody confirms for a delete that cannot
        // happen.
        if !props.is_root && !rows.is_empty() {
            let purpose = if rows.iter().any(|row| is_row_of(row, caller)) {
                ReauthenticationPurpose::DeleteAccount
            } else {
                ReauthenticationPurpose::AdminChange
            };
            self.confirmed(ctx, &props, purpose).await?;
        }
        Ok(OnDelete::new(delete_by))
    }

    /// A deleted account's live updates and requests end at once, on every server.
    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.announce_account_changed(deleted_ids).await;
        let props = &on_delete.delete_by.props;
        for user_id in deleted_ids {
            self.access_changes
                .announce(AccessChange::SessionsEnded {
                    user_id: Some(user_id.to_string()),
                    session_ids: None,
                })
                .await;
            // Recorded for whoever runs the server: an account in no project has no audit log
            // to say it went. Its id and who deleted it, never an address.
            let by = match props.user_id.as_deref().filter(|_| !props.is_root) {
                None => "OneUptime".to_string(),
                Some(caller) if caller.eq_ignore_ascii_case(&user_id.to_string()) => {
                    "its owner".to_string()
                }
                Some(caller) if props.is_master_admin => format!("master admin {caller}"),
                Some(caller) => format!("user {caller}"),
            };
            tracing::info!("Account of user {user_id} deleted by {by}.");
        }
        Ok(())
    }
}

/// The columns of the links an account was sent, cleared.
fn no_links() -> Map<String, Value> {
    cleared(&[
        "resetPasswordToken",
        "resetPasswordExpires",
        "magicLinkToken",
        "magicLinkExpires",
    ])
}

/// The columns of a change of an account's address that waits for its link, cleared.
fn no_waiting_address() -> Map<String, Value> {
    cleared(&[PENDING_EMAIL, PENDING_EMAIL_EXPIRES])
}

fn cleared(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Null))
        .collect()
}

/// What the server alone writes and reads (or writes alone): `EmailVerificationToken` and
/// `UserTwoFactorBackupCode` have no BaseAPI CRUD routes (`TABLES_WITHOUT_ROUTES`), and these
/// hooks enforce that non-root writes (including Master API Key and un-reauthenticated master
/// admin sessions) can never forge verification tokens or mutate/replay/delete 2FA backup codes.
#[derive(Debug, Clone, Copy)]
pub struct ServerOnlyAccountTokenHooks {
    block_non_root_reads: bool,
}

impl ServerOnlyAccountTokenHooks {
    /// Hooks refusing every non-root write; when `block_non_root_reads` is true, non-root reads
    /// are also refused.
    pub const fn new(block_non_root_reads: bool) -> Self {
        Self {
            block_non_root_reads,
        }
    }
}

#[async_trait]
impl ModelHooks for ServerOnlyAccountTokenHooks {
    async fn on_before_find(
        &self,
        ctx: HookContext<'_>,
        find_by: ou_db_pg::FindBy,
    ) -> Result<ou_db_pg::OnFind, DbError> {
        if self.block_non_root_reads && !find_by.props.is_root {
            return Err(DbError::NotAuthorized(format!(
                "Direct API access to {} is not permitted.",
                ctx.table.table_name
            )));
        }
        Ok(ou_db_pg::OnFind::new(find_by))
    }

    async fn on_before_count(
        &self,
        ctx: HookContext<'_>,
        count_by: ou_db_pg::CountBy,
    ) -> Result<ou_db_pg::CountBy, DbError> {
        if self.block_non_root_reads && !count_by.props.is_root {
            return Err(DbError::NotAuthorized(format!(
                "Direct API access to {} is not permitted.",
                ctx.table.table_name
            )));
        }
        Ok(count_by)
    }

    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !create_by.props.is_root {
            return Err(DbError::NotAuthorized(format!(
                "Direct API writes to {} are not permitted.",
                ctx.table.table_name
            )));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.props.is_root {
            return Err(DbError::NotAuthorized(format!(
                "Direct API writes to {} are not permitted.",
                ctx.table.table_name
            )));
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if !delete_by.props.is_root {
            return Err(DbError::NotAuthorized(format!(
                "Direct API writes to {} are not permitted.",
                ctx.table.table_name
            )));
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// A write to the server's own sign-in providers waits until the master admin's session confirms
/// it's theirs (Node's `GlobalSsoService` and `GlobalOidcService.assertChangeIsConfirmed`): such
/// a provider signs anyone in by the address it names.
#[derive(Clone, Default)]
pub struct ConfirmedByMasterAdminHooks {
    cache: Option<Arc<dyn HookCache>>,
}

impl std::fmt::Debug for ConfirmedByMasterAdminHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConfirmedByMasterAdminHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl ConfirmedByMasterAdminHooks {
    /// The hooks, reading confirmations in `cache`.
    pub fn new(cache: Option<Arc<dyn HookCache>>) -> Self {
        Self { cache }
    }

    async fn confirmed(
        &self,
        ctx: HookContext<'_>,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        assert_reauthenticated(
            self.cache.as_deref(),
            Some(ctx.service),
            props,
            ReauthenticationPurpose::AdminChange,
        )
        .await
    }
}

/// The server's own sign-in providers, changed only once a master admin confirmed.
pub const CONFIRMED_BY_MASTER_ADMIN_TABLES: [&str; 2] = ["GlobalSSO", "GlobalOIDC"];

#[async_trait]
impl ModelHooks for ConfirmedByMasterAdminHooks {
    async fn on_create_permitted(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        self.confirmed(ctx, &on_create.create_by.props).await
    }

    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        self.confirmed(ctx, &update_by.props).await
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        self.confirmed(ctx, &delete_by.props).await?;
        Ok(OnDelete::new(delete_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource_defaults::{PrivateUserHooks, PrivateUserTableKind};
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{InMemoryPgExecutor, PgService, PgServiceConfig};
    use ou_schema_ir::find_pg_table;
    use serde_json::json;

    /// A password is held to the rule for a new one whatever it looks like and whoever writes it,
    /// OneUptime for somebody too: it is hashed as it is stored, and never taken for a hash.
    #[tokio::test]
    async fn account_and_private_user_hooks_reject_spoofed_hashed_passwords(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let exec = Arc::new(InMemoryPgExecutor::new());
        let service = PgService::new(exec, PgServiceConfig::default());
        let user_table = find_pg_table("User").ok_or("User")?;
        let sp_user_table =
            find_pg_table("StatusPagePrivateUser").ok_or("StatusPagePrivateUser")?;

        let account_hooks = AccountWriteHooks::new(None, AccessChangeRelay::default());
        let sp_hooks = PrivateUserHooks::new(PrivateUserTableKind::StatusPage);

        let non_root = InteractionProps::for_user(
            "22222222-2222-4222-8222-222222222222",
            Some("11111111-1111-4111-8111-111111111111"),
        );
        let spoofed_values = [
            json!({ "_type": "HashedString", "value": "short", "isHashed": true }),
            json!("scrypt$short"),
            json!("0".repeat(64)),
        ];

        let writers = [&non_root, &InteractionProps::root()];
        for (bad_pw, props) in spoofed_values
            .iter()
            .flat_map(|value| writers.map(|props| (value, props)))
        {
            let mut user_data = PgRow::new();
            user_data.insert("password".to_string(), bad_pw.clone());
            let err = account_hooks
                .on_before_create(
                    HookContext {
                        service: &service,
                        table: user_table,
                    },
                    CreateBy::new(user_data, props.clone()),
                )
                .await;
            assert!(
                matches!(err, Err(DbError::BadData(_))),
                "AccountWriteHooks must reject spoofed password {bad_pw}: {err:?}"
            );

            let mut sp_data = PgRow::new();
            sp_data.insert("email".to_string(), json!("reader@example.com"));
            sp_data.insert("password".to_string(), bad_pw.clone());
            let err = sp_hooks
                .on_before_create(
                    HookContext {
                        service: &service,
                        table: sp_user_table,
                    },
                    CreateBy::new(sp_data, props.clone()),
                )
                .await;
            assert!(
                matches!(err, Err(DbError::BadData(_))),
                "PrivateUserHooks must reject spoofed password {bad_pw}: {err:?}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn account_write_helpers_and_debug_paths_cover_edges() {
        let cache = Arc::new(LocalCacheBackend::new(1_000));
        let hooks = AccountWriteHooks::new(Some(cache.clone()), AccessChangeRelay::default());
        assert!(format!("{hooks:?}").contains("AccountWriteHooks"));
        let sso_hooks = ConfirmedByMasterAdminHooks::new(Some(cache));
        assert!(format!("{sso_hooks:?}").contains("ConfirmedByMasterAdminHooks"));

        hooks.forget_wrong_codes("User-1").await;
        AccountWriteHooks::new(None, AccessChangeRelay::default())
            .forget_wrong_codes("User-1")
            .await;

        assert!(!names_only(None, "u1"));
        assert!(names_only(Some(&json!("U1")), "u1"));
        assert!(names_only(Some(&json!({ "value": ["u1", "U1"] })), "u1"));
        assert!(!names_only(Some(&json!({ "value": ["u1", "u2"] })), "u1"));
        assert!(!names_only(Some(&json!({ "value": [] })), "u1"));

        assert_eq!(text_of(Some(&json!("hello"))), Some("hello"));
        assert_eq!(
            text_of(Some(&json!({ "value": "wrapped" }))),
            Some("wrapped")
        );
        assert_eq!(text_of(Some(&json!(42))), None);

        let email_row = Map::from_iter([("email".to_string(), json!("  Alice@Example.com "))]);
        assert_eq!(
            written_email(&email_row).as_deref(),
            Some("alice@example.com")
        );
        assert!(!changes_email(&email_row, Some("alice@example.com")));
        assert!(changes_email(&email_row, Some("bob@example.com")));

        assert!(!writes_password(&Map::new()));
        assert!(!writes_password(&Map::from_iter([(
            "password".to_string(),
            Value::Null,
        )])));
        assert!(!writes_password(&Map::from_iter([(
            "password".to_string(),
            json!(""),
        )])));
        assert!(writes_password(&Map::from_iter([(
            "password".to_string(),
            json!("secret"),
        )])));
        assert!(writes_password(&Map::from_iter([(
            "password".to_string(),
            json!(12345),
        )])));
    }

    #[tokio::test]
    async fn account_hooks_normalize_validate_language_and_refuse_empty_password(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let exec = Arc::new(InMemoryPgExecutor::new());
        let service = PgService::new(exec, PgServiceConfig::default());
        let user_table = find_pg_table("User").ok_or("User")?;
        let ctx = HookContext {
            service: &service,
            table: user_table,
        };
        let hooks = AccountWriteHooks::new(None, AccessChangeRelay::default());
        let uid = Uuid::new_v4().to_string();

        // Supported codes & variants normalize on create and update; empty becomes null.
        for (input, expected) in [
            (json!("DE"), json!("de")),
            (json!("de-AT"), json!("de")),
            (json!("nb"), json!("no")),
            (json!("zh-HK"), json!("zh-TW")),
            (json!("zh"), json!("zh-CN")),
            (json!(""), Value::Null),
            (json!("   "), Value::Null),
            (Value::Null, Value::Null),
        ] {
            let mut create_data = PgRow::new();
            create_data.insert("language".to_string(), input.clone());
            let on_create = hooks
                .on_before_create(
                    ctx,
                    CreateBy::new(
                        create_data,
                        InteractionProps::for_user(&uid, None::<String>),
                    ),
                )
                .await?;
            assert_eq!(
                on_create.create_by.data.get("language"),
                Some(&expected),
                "create {input}"
            );

            let mut update_data = PgRow::new();
            update_data.insert("language".to_string(), input.clone());
            let on_update = hooks
                .on_before_update(
                    ctx,
                    UpdateBy::by_id(
                        Uuid::parse_str(&uid)?,
                        update_data,
                        InteractionProps::for_user(&uid, None::<String>),
                    ),
                )
                .await?;
            assert_eq!(
                on_update.update_by.data.get("language"),
                Some(&expected),
                "update {input}"
            );
        }

        // Unsupported language values are refused with 400 on create and update.
        for bad in [json!("English"), json!("xx"), json!(123)] {
            let mut create_data = PgRow::new();
            create_data.insert("language".to_string(), bad.clone());
            let err = hooks
                .on_before_create(
                    ctx,
                    CreateBy::new(
                        create_data,
                        InteractionProps::for_user(&uid, None::<String>),
                    ),
                )
                .await
                .err()
                .ok_or("expected bad language refusal on create")?;
            assert!(
                matches!(err, DbError::BadData(ref msg) if msg.starts_with("Language must be one of:")),
                "create {bad}: {err:?}"
            );

            let mut update_data = PgRow::new();
            update_data.insert("language".to_string(), bad.clone());
            let err = hooks
                .on_before_update(
                    ctx,
                    UpdateBy::by_id(
                        Uuid::parse_str(&uid)?,
                        update_data,
                        InteractionProps::for_user(&uid, None::<String>),
                    ),
                )
                .await
                .err()
                .ok_or("expected bad language refusal on update")?;
            assert!(
                matches!(err, DbError::BadData(ref msg) if msg.starts_with("Language must be one of:")),
                "update {bad}: {err:?}"
            );
        }

        // Empty password (plain or typed HashedString) is refused with 400 "Password is required."
        // for both ordinary users and master admins, on create and update.
        let user_props = InteractionProps::for_user(&uid, None::<String>);
        let admin_props = InteractionProps::master_admin(Some(&uid));
        for caller in [&user_props, &admin_props] {
            for empty_pw in [json!(""), json!({ "_type": "HashedString", "value": "" })] {
                let mut create_data = PgRow::new();
                create_data.insert("password".to_string(), empty_pw.clone());
                let err = hooks
                    .on_before_create(ctx, CreateBy::new(create_data, caller.clone()))
                    .await
                    .err()
                    .ok_or("expected empty password refusal on create")?;
                assert_eq!(err, DbError::BadData("Password is required.".to_string()));

                let mut update_data = PgRow::new();
                update_data.insert("password".to_string(), empty_pw.clone());
                let err = hooks
                    .on_before_update(
                        ctx,
                        UpdateBy::by_id(Uuid::parse_str(&uid)?, update_data, caller.clone()),
                    )
                    .await
                    .err()
                    .ok_or("expected empty password refusal on update")?;
                assert_eq!(err, DbError::BadData("Password is required.".to_string()));
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn root_email_change_clears_links_and_revokes_active_sessions(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let exec = Arc::new(InMemoryPgExecutor::new());
        let service = PgService::new(exec.clone(), PgServiceConfig::default());
        let user_table = find_pg_table("User").ok_or("User")?;
        let session_table = find_pg_table("UserSession").ok_or("UserSession")?;
        let uid = Uuid::new_v4();
        let sid = Uuid::new_v4();

        let created_user = service
            .create(
                user_table,
                Map::from_iter([
                    ("_id".to_string(), json!(uid.to_string())),
                    ("email".to_string(), json!("old@example.com")),
                    ("isMasterAdmin".to_string(), json!(false)),
                    ("enableTwoFactorAuth".to_string(), json!(false)),
                    ("isPasswordGenerated".to_string(), json!(false)),
                ]),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        let uid = Uuid::parse_str(
            created_user
                .record
                .get("_id")
                .and_then(Value::as_str)
                .ok_or("created user missing _id")?,
        )?;
        let created_session = service
            .create(
                session_table,
                Map::from_iter([
                    ("_id".to_string(), json!(sid.to_string())),
                    ("userId".to_string(), json!(uid.to_string())),
                    ("isRevoked".to_string(), json!(false)),
                ]),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        let sid = Uuid::parse_str(
            created_session
                .record
                .get("_id")
                .and_then(Value::as_str)
                .ok_or("created session missing _id")?,
        )?;

        let ctx = HookContext {
            service: &service,
            table: user_table,
        };
        let hooks = AccountWriteHooks::new(None, AccessChangeRelay::default());

        // No-op email save (same address) must NOT revoke active sessions.
        let mut same_email = PgRow::new();
        same_email.insert("email".to_string(), json!("OLD@example.com"));
        let mut noop_update = hooks
            .on_before_update(
                ctx,
                UpdateBy::by_id(uid, same_email, InteractionProps::root()),
            )
            .await?;
        hooks
            .on_update_success(ctx, &mut noop_update, &[uid])
            .await?;
        let still_active = service
            .find_one_by_id(session_table, sid, None, &InteractionProps::root())
            .await?
            .ok_or("session missing")?;
        assert_eq!(still_active.get("isRevoked"), Some(&json!(false)));

        // Moving to a new email clears emailed links and revokes active sessions.
        let mut new_email = PgRow::new();
        new_email.insert("email".to_string(), json!("new@example.com"));
        let mut moved_update = hooks
            .on_before_update(
                ctx,
                UpdateBy::by_id(uid, new_email, InteractionProps::root()),
            )
            .await?;
        assert_eq!(
            moved_update
                .update_by
                .server_set_columns
                .get("resetPasswordToken"),
            Some(&Value::Null)
        );
        hooks
            .on_update_success(ctx, &mut moved_update, &[uid])
            .await?;
        let revoked = service
            .find_one_by_id(session_table, sid, None, &InteractionProps::root())
            .await?
            .ok_or("session missing")?;
        assert_eq!(revoked.get("isRevoked"), Some(&json!(true)));
        assert_eq!(
            revoked.get("revokedReason"),
            Some(&json!(revoked_reason::EMAIL_CHANGED))
        );
        Ok(())
    }
}
