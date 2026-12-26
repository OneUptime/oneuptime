//! What an account's person is told, by email, of a change to it, once it is saved (Node's
//! `UserService.onUpdateSuccess`, `EmailChangeConfirmation` and `EmailAddressChangedNotice`).
//!
//! - **An address a person asks to move to** is emailed the link that confirms it; or, when
//!   another account has it, word of that and no link. The page that asked is told neither, so it
//!   says nothing of who has an account.
//! - **An address written straight away** - a master admin's change, or OneUptime's own - is emailed
//!   a link that verifies it, and signs nobody in until then. A server that cannot send email asks
//!   for no such proof.
//! - **The address an account leaves** is told that it did, where to (masked), and whom to ask.
//! - **A changed password** is told to its person. A first one is not: nothing was changed.
//! - **A profile a master admin changed** is told to its person: which fields, never what they say.
//!
//! Each is written in its reader's language and time zone. An email that only tells of a change is
//! queued in the transaction that saves the change, and goes out until it is sent
//! ([`ou_notifications::owed_emails`]). One with a link is sent once the change is saved, and later
//! when it cannot be sent for a moment. One that is refused is logged by the account's id, never by
//! an address.
//!
//! A route that changes an account without that hook tells its person with
//! [`change_account_and_tell`].

use crate::hooks::{build_hook_mail_service, hook_home_url};
use crate::state::{AccountChange, CoreDomainState, UserRecord};
use crate::DomainError;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_auth::account_mail::{
    mask_email_address, AccountSecurityEvent, AccountSecurityMail, BackupCodeUse,
    EmailAddressChanger, PRODUCT_NAME,
};
use ou_auth::default_notification_settings::seed_default_notification_settings_for_user_all_projects;
use ou_auth::request_origin::{EmailReader, RequestOrigin, RequestOriginEmailVars};
use ou_config::EnvSource;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{
    find_table, relation_id, CarryForward, DbError, FindBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnUpdate, PgRow, PgService, UpdateBy,
};
use ou_i18n::ServerTranslator;
use ou_markdown::escape::safe_html_escape;
use ou_notifications::email_service::MailService;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::operator_slack::{OperatorSlackWebhooks, UserCreatedNotice};
use ou_notifications::owed_emails::OwedEmail;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgConnection;
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

/// The column a person's own new address waits in until it is confirmed.
const PENDING_EMAIL: &str = "newUnverifiedTemporaryEmail";

/// The profile's fields a master admin may change of somebody else, as the email names them.
const PROFILE_FIELDS: [(&str, &str); 4] = [
    ("name", "Name"),
    ("companyPhoneNumber", "Phone Number"),
    ("timezone", "Timezone"),
    ("language", "Language"),
];

/// The emails of the changes to `User`, and operator Slack notice on creation (#14691).
#[derive(Debug, Clone, Default)]
pub struct AccountEmailHooks {
    mail: Option<Arc<MailService>>,
    operator_slack: OperatorSlackWebhooks,
}

impl AccountEmailHooks {
    /// The hooks, sending with `mail` instead of with the server's own settings.
    pub fn with_mail_service(mail: Arc<MailService>) -> Self {
        Self {
            mail: Some(mail),
            operator_slack: OperatorSlackWebhooks::default(),
        }
    }

    /// Wires operator Slack webhooks (`NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_USER`, #14691).
    pub fn with_operator_slack(mut self, operator_slack: OperatorSlackWebhooks) -> Self {
        self.operator_slack = operator_slack;
        self
    }
}

/// An account as it was before a write changed it: what its emails are written with.
#[derive(Debug, Clone)]
struct Account {
    id: String,
    email: Option<String>,
    has_password: bool,
    was_email_verified: bool,
    language: Option<String>,
    timezone: Option<String>,
    clock_format: Option<String>,
    profile: BTreeMap<&'static str, String>,
}

impl Account {
    const COLUMNS: [&'static str; 9] = [
        "_id",
        "email",
        "password",
        "isEmailVerified",
        "language",
        "timezone",
        "clockFormat",
        "name",
        "companyPhoneNumber",
    ];

    fn of(row: &PgRow) -> Option<Self> {
        let text = |column: &str| row.get(column).and_then(text_of);
        Some(Self {
            id: row.get("_id").and_then(relation_id::read)?,
            email: text("email"),
            has_password: text("password").is_some(),
            was_email_verified: row
                .get("isEmailVerified")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            language: text("language"),
            timezone: text("timezone"),
            clock_format: text("clockFormat"),
            profile: PROFILE_FIELDS
                .iter()
                .map(|(column, _)| (*column, text(column).unwrap_or_default()))
                .collect(),
        })
    }

    /// What an email in `language` tells this account's person of the request it is about: when,
    /// as they read a time, and from where, when `origin` is one they are told of.
    fn asked(
        &self,
        language: Option<&str>,
        origin: Option<&RequestOrigin>,
        at: DateTime<Utc>,
    ) -> RequestOriginEmailVars {
        let reader = EmailReader {
            timezone: self.timezone.as_deref(),
            clock_format: self.clock_format.as_deref(),
            language,
        };
        RequestOriginEmailVars::written_for(reader, origin, at)
    }
}

/// The variables of an email's template: its own, and what it says of the request it is about.
fn with_origin(
    mut vars: Vec<(&'static str, String)>,
    origin: &RequestOriginEmailVars,
) -> Vec<(&'static str, String)> {
    vars.extend(origin.vars().map(|(name, value)| (name, value.to_string())));
    vars
}

/// The accounts a write may tell of, as they were before it, and what it tells with each.
struct Before {
    accounts: Vec<Account>,
    told: Option<Arc<ChangesTold>>,
}

/// A text a row or a write holds, as sent or in its wire object; none for an empty one.
fn text_of(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.as_str()),
        Value::Object(wire) => wire.get("value").and_then(Value::as_str),
        _ => None,
    }
    .map(str::trim)
    .filter(|text| !text.is_empty())
    .map(str::to_string)
}

/// Whether two addresses are one (`Email`s are compared in lower case).
fn is_same_address(one: &str, other: &str) -> bool {
    one.trim().eq_ignore_ascii_case(other.trim())
}

pub use ou_db_pg::private_user_invitations::{
    EMAIL_ADDRESS_CHANGED_BY_IDENTITY_PROVIDER, EMAIL_ADDRESS_CHANGED_BY_KEY,
};

/// The changer a write names, or none when it names no such one (`isEmailAddressChangedBy`).
fn named_changer(name: &Value) -> Option<EmailAddressChanger> {
    match name.as_str()? {
        "AccountOwner" => Some(EmailAddressChanger::AccountOwner),
        "ServerAdmin" => Some(EmailAddressChanger::ServerAdmin),
        EMAIL_ADDRESS_CHANGED_BY_IDENTITY_PROVIDER => Some(EmailAddressChanger::IdentityProvider),
        "OneUptime" => Some(EmailAddressChanger::OneUptime),
        _ => None,
    }
}

/// Who changed the address of `account`, from the write that did (`getEmailAddressChanger`):
/// OneUptime's own write says so itself, or names nobody; a request's write of its caller's own
/// account is the account's own change; and one of somebody else's a server admin's, the only
/// callers who may write another account's address.
fn address_changer(update_by: &UpdateBy, account: &str) -> EmailAddressChanger {
    let props = &update_by.props;
    if props.is_root {
        return update_by
            .misc_data_props
            .get(EMAIL_ADDRESS_CHANGED_BY_KEY)
            .and_then(named_changer)
            .unwrap_or(EmailAddressChanger::OneUptime);
    }
    let is_own = props
        .user_id
        .as_deref()
        .is_some_and(|user| user.trim().eq_ignore_ascii_case(account));
    match (is_own, props.is_master_admin) {
        (true, _) => EmailAddressChanger::AccountOwner,
        (false, true) => EmailAddressChanger::ServerAdmin,
        (false, false) => EmailAddressChanger::OneUptime,
    }
}

/// What tells `user`, at the address on their account, that `event` was done with it: when, as
/// they read a time, and from where, when `origin` is one they are told of.
fn owner_mail(
    state: &CoreDomainState,
    user: &UserRecord,
    event: AccountSecurityEvent,
    origin: Option<&RequestOrigin>,
) -> Option<AccountSecurityMail> {
    if user.email.trim().is_empty() {
        return None;
    }
    let now = DateTime::from_timestamp_millis(state.now_ms()).unwrap_or_else(Utc::now);
    let language = user.language.clone();
    let language = language.filter(|_| event.is_in_readers_language());
    let reader = EmailReader {
        language: language.as_deref(),
        ..user.email_reader()
    };
    Some(AccountSecurityMail {
        to: user.email.clone(),
        event,
        origin: RequestOriginEmailVars::written_for(reader, origin, now),
        language,
    })
}

/// Sends `mail` once the request is answered.
fn send_after_answer(state: &CoreDomainState, mail: AccountSecurityMail) {
    let mailer = Arc::clone(&state.account_mailer);
    state
        .after_answer
        .run(async move { mailer.send_security(mail).await });
}

/// Changes of `user`'s account what `change` is about, and tells them of the event it is, if it is
/// one, and of the origin of the request: both, or neither. Whether the account was there.
pub(crate) async fn change_account_and_tell(
    state: &CoreDomainState,
    user: &UserRecord,
    change: AccountChange<'_>,
    (event, origin): (Option<AccountSecurityEvent>, Option<&RequestOrigin>),
) -> Result<bool, DomainError> {
    let mail = event.and_then(|event| owner_mail(state, user, event, origin));
    let job = mail
        .as_ref()
        .and_then(|mail| state.account_mailer.job_of(mail));
    let store = &state.store;
    let is_changed = store
        .change_account_and_tell(&user.id, change, job.as_ref())
        .await?;
    if let Some(mail) = mail.filter(|_| is_changed && job.is_none()) {
        send_after_answer(state, mail);
    }
    Ok(is_changed)
}

/// Spends `user`'s backup code whose hash is `code_hash`, which confirms from `origin` that it is
/// them, and tells them so, and how many are left (`TwoFactorBackupCodeNotification.notifyCodeUsed`):
/// both, or neither. Whether it was one of theirs.
pub(crate) async fn spend_backup_code_and_tell(
    state: &CoreDomainState,
    user: &UserRecord,
    code_hash: &str,
    origin: &RequestOrigin,
) -> Result<bool, DomainError> {
    let mail_of = |left: usize| {
        let event = AccountSecurityEvent::BackupCodeUsed {
            remaining: left,
            used_for: BackupCodeUse::ConfirmItsYou,
        };
        owner_mail(state, user, event, Some(origin))
    };
    let mailer = &state.account_mailer;
    let told = |left: &usize| mailer.job_of(&mail_of(*left)?);
    let store = &state.store;
    let Some(spent) = store.spend_backup_code(&user.id, code_hash, &told).await? else {
        return Ok(false);
    };
    let mail = spent.left.and_then(mail_of);
    if let Some(mail) = mail.filter(|mail| mailer.job_of(mail).is_none()) {
        send_after_answer(state, mail);
    }
    Ok(true)
}

/// How many emails about sessions that were signed out an account's owner gets in a day
/// (`SIGNED_OUT_EMAILS_PER_DAY`): by then they know, and their inbox is not filled.
const SIGNED_OUT_EMAILS_PER_DAY: u64 = 3;

/// How long the job of such an email waits for these emails to be counted.
const COUNTED_WITHIN: std::time::Duration = std::time::Duration::from_secs(60);

/// Whether `user_id` is told of one more session that was signed out. When these emails cannot be
/// counted, they are.
async fn is_told_of_another_session(state: &CoreDomainState, user_id: &str) -> bool {
    let account = user_id.to_ascii_lowercase();
    let key = format!("reauthentication:signed-out-emails:{account}");
    let a_day = std::time::Duration::from_secs(24 * 60 * 60);
    match state.reauthentication.increment(&key, a_day).await {
        Ok(today) if today > SIGNED_OUT_EMAILS_PER_DAY => {
            tracing::info!(%user_id, "The owner of a session that was signed out has had {SIGNED_OUT_EMAILS_PER_DAY} emails about such sessions today, so they get no other.");
            false
        }
        Ok(_) => true,
        Err(error) => {
            tracing::warn!(%user_id, %error, "The emails about sessions that were signed out could not be counted.");
            true
        }
    }
}

/// Ends `user`'s session `session_id`, after too many wrong attempts, the last one from `origin`,
/// to confirm it was them, and tells them (`ReauthenticationSignedOutEmail.notify`): both, or
/// neither. A session that had ended already is told of by what ended it.
pub(crate) async fn end_session_and_tell(
    state: &Arc<CoreDomainState>,
    user: &UserRecord,
    session_id: &str,
    origin: &RequestOrigin,
) -> Result<(), DomainError> {
    let has_password = user.password_hash.is_some() && !user.is_password_generated;
    let event = AccountSecurityEvent::SessionSignedOut { has_password };
    let mail = owner_mail(state, user, event, Some(origin));
    let mut job = mail
        .as_ref()
        .and_then(|mail| state.account_mailer.job_of(mail));
    if let Some(job) = &mut job {
        job.held_for = COUNTED_WITHIN;
    }
    let store = &state.store;
    let is_ended = store
        .revoke_live_session_and_tell(&user.id, session_id, job.as_ref())
        .await?;
    let Some(mail) = mail.filter(|_| is_ended) else {
        return Ok(());
    };
    let (state, user_id) = (Arc::clone(state), user.id.clone());
    let after_answer = state.after_answer.clone();
    after_answer.run(async move {
        let is_told = is_told_of_another_session(&state, &user_id).await;
        let (Some(job), Some(pool)) = (job, state.store.pg_pool()) else {
            if is_told {
                state.account_mailer.send_security(mail).await;
            }
            return;
        };
        let settled = match is_told {
            true => job.let_go(pool).await,
            false => job.take_back(pool).await,
        };
        if let Err(error) = settled {
            tracing::warn!(%user_id, %error, "The email about a session that was signed out goes out a little later.");
        }
    });
    Ok(())
}

/// Where an account's emails link to, and what sends them.
#[derive(Debug, Clone)]
struct Sender {
    mail: Arc<MailService>,
    home_url: String,
}

/// One email of an account's.
struct AccountEmail {
    /// The account.
    about: String,
    to: String,
    template: &'static str,
    /// The subject in English, with `{{product}}` for the product's name.
    subject: &'static str,
    language: Option<String>,
    vars: Vec<(&'static str, String)>,
}

impl Sender {
    fn of(hooks: &AccountEmailHooks, service: &PgService) -> Option<Self> {
        let env = EnvSource::from_process_env().unwrap_or_default();
        let home_url = hook_home_url(&env);
        let mail = match &hooks.mail {
            Some(mail) => mail.clone(),
            None => build_hook_mail_service(
                service.primary_pool()?,
                service.encryption_secret(),
                service.rbac().is_billing_enabled,
                &env,
                &home_url,
            ),
        };
        Some(Self { mail, home_url })
    }

    fn accounts_url(&self, path: &str) -> String {
        format!("{}/accounts/{path}", self.home_url)
    }

    /// Sends `email`, once the request that made the change has gone on: nothing waits for it.
    fn send_later(&self, email: OwedEmail) {
        let mail = Arc::clone(&self.mail);
        ou_runtime::requests::spawn(async move { mail.send_or_owe(&email).await });
    }

    fn written(&self, email: AccountEmail) -> OwedEmail {
        let subject = ServerTranslator::plain(email.language.as_deref())
            .translate_template(email.subject, &[("product", PRODUCT_NAME)]);
        let mut vars = Map::from_iter([
            ("homeURL".to_string(), json!(self.home_url)),
            ("homeUrl".to_string(), json!(self.home_url)),
            ("productName".to_string(), json!(PRODUCT_NAME)),
        ]);
        vars.extend(
            email
                .vars
                .into_iter()
                .map(|(name, value)| (name.to_string(), json!(value))),
        );
        let envelope = EmailEnvelope {
            subject,
            is_subject_literal: true,
            template_type: Some(email.template.to_string()),
            vars,
            language: email.language,
            ..EmailEnvelope::default()
        };
        OwedEmail {
            user_id: Some(email.about),
            ..OwedEmail::new(email.to, envelope)
        }
    }
}

/// What a write of accounts tells with each of them, in the transaction that writes it: the
/// address it leaves, a changed password, and a profile a master admin changed.
#[derive(Debug)]
struct ChangesTold {
    sender: Sender,
    /// The write, without what it writes.
    by: UpdateBy,
    /// The master admin who changes a profile, as the email names them.
    admin: Option<String>,
    /// The emails of a server without a queue, which go once the write is through.
    unqueued: Mutex<Vec<OwedEmail>>,
}

#[async_trait]
impl WritesWithRecord for ChangesTold {
    fn columns(&self) -> &'static [&'static str] {
        &Account::COLUMNS
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError> {
        let (Some(account), Some(now)) = (Account::of(before), Account::of(after)) else {
            return Ok(());
        };
        let is_new_password = before.get("password") != after.get("password");
        for email in self.emails(&account, &now, is_new_password) {
            let email = self.sender.written(email);
            match self.sender.mail.job_of_owed(&email) {
                Some(job) => job
                    .queue_on(connection)
                    .await
                    .map_err(|error| DbError::Database(error.to_string()))?,
                None => self.unqueued.lock().push(email),
            }
        }
        Ok(())
    }
}

impl ChangesTold {
    /// The emails about `account`, which is `now` what it is.
    fn emails(&self, account: &Account, now: &Account, is_new_password: bool) -> Vec<AccountEmail> {
        let origin = self.by.props.request_origin.as_ref();
        let at = Utc::now();
        let mut emails = Vec::new();
        let moved = (account.email.as_deref())
            .zip(now.email.as_deref())
            .filter(|(left, address)| !is_same_address(left, address));
        if let Some((left, address)) = moved {
            let changer = address_changer(&self.by, &account.id);
            // Where a server admin or an identity provider wrote from is nobody's business in
            // the email: only the account's own change says from where.
            let theirs = origin.filter(|_| changer == EmailAddressChanger::AccountOwner);
            let changed = account.asked(account.language.as_deref(), theirs, at);
            let vars = vec![
                ("changedAt", changed.requested_at.clone()),
                ("newEmailAddress", mask_email_address(address)),
                (changer.variable(), "true".to_string()),
            ];
            emails.push(AccountEmail {
                about: account.id.clone(),
                to: left.to_string(),
                template: "EmailAddressChanged.hbs",
                subject: "Your {{product}} email address was changed",
                language: account.language.clone(),
                vars: with_origin(vars, &changed),
            });
        }
        let had_password = account.has_password && now.has_password;
        if let (true, true, Some(to)) = (is_new_password, had_password, &account.email) {
            let forgot = self.sender.accounts_url("forgot-password");
            emails.push(AccountEmail {
                about: account.id.clone(),
                to: to.clone(),
                template: "PasswordChanged.hbs",
                subject: "Password Changed.",
                language: None,
                vars: with_origin(
                    vec![("forgotPasswordUrl", forgot)],
                    &account.asked(None, origin, at),
                ),
            });
        }
        emails.extend(self.changed_profile(account, now));
        emails
    }

    /// A master admin's change to somebody else's profile.
    fn changed_profile(&self, account: &Account, now: &Account) -> Option<AccountEmail> {
        let admin = self.admin.as_deref()?;
        let to = account.email.clone()?;
        let writer = self.by.props.user_id.as_deref().unwrap_or_default();
        let changed: Vec<&str> = PROFILE_FIELDS
            .iter()
            .filter(|(column, _)| account.profile.get(column) != now.profile.get(column))
            .map(|(_, title)| *title)
            .collect();
        if changed.is_empty() || writer.trim().eq_ignore_ascii_case(&account.id) {
            return None;
        }
        let (subject, message) =
            admin_profile_updated_email_content(admin, &changed, &self.sender.home_url);
        Some(AccountEmail {
            about: account.id.clone(),
            to,
            template: "SimpleMessage.hbs",
            subject,
            language: None,
            vars: vec![("subject", subject.to_string()), ("message", message)],
        })
    }
}

/// A read of `table` as OneUptime, running none of its hooks: the first row `query` matches.
async fn read_one(
    service: &PgService,
    table: &str,
    query: Value,
    columns: &[&str],
    newest: bool,
) -> Result<Option<PgRow>, DbError> {
    let table = find_table(table)
        .ok_or_else(|| DbError::Database(format!("No table is named {table}.")))?;
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    let mut find = FindBy::new(query.as_object().cloned().unwrap_or_default(), root);
    find.limit = 1;
    find.select = Some(
        columns
            .iter()
            .map(|column| ((*column).to_string(), Value::Bool(true)))
            .collect(),
    );
    if newest {
        find.sort = Some(Map::from_iter([("createdAt".to_string(), json!("DESC"))]));
    }
    Ok(service
        .find_with(table, find)
        .await?
        .rows
        .into_iter()
        .next())
}

impl AccountEmailHooks {
    /// The address a person asked to move to: the link that confirms it, which the write's own
    /// hooks kept, or - none was kept - word that another account has it.
    async fn tell_pending_address(
        &self,
        ctx: HookContext<'_>,
        sender: &Sender,
        account: &Account,
        (address, origin): (&str, Option<&RequestOrigin>),
    ) -> Result<(), DbError> {
        let now = Utc::now();
        let link = read_one(
            ctx.service,
            "EmailVerificationToken",
            json!({ "userId": account.id, "email": address }),
            &["_id", "token", "expires"],
            true,
        )
        .await?;
        let token = link
            .as_ref()
            .and_then(|link| link.get("token"))
            .and_then(relation_id::read);
        let email = match token {
            Some(token) => {
                let vars = vec![
                    (
                        "tokenVerifyUrl",
                        sender.accounts_url(&format!("verify-email/{token}")),
                    ),
                    ("expiresInHours", "24".to_string()),
                ];
                let asked = account.asked(account.language.as_deref(), origin, now);
                AccountEmail {
                    about: account.id.clone(),
                    to: address.to_string(),
                    template: "ConfirmEmailChange.hbs",
                    subject: "Confirm your new {{product}} email address",
                    language: account.language.clone(),
                    vars: with_origin(vars, &asked),
                }
            }
            None => {
                let columns = ["_id", "language", "timezone", "clockFormat"];
                let query = json!({ "email": address });
                let holder = read_one(ctx.service, "User", query, &columns, false).await?;
                let Some(holder) = holder.as_ref().and_then(Account::of) else {
                    return Ok(());
                };
                let asked = holder.asked(holder.language.as_deref(), origin, now);
                AccountEmail {
                    about: account.id.clone(),
                    to: address.to_string(),
                    template: "EmailChangeAddressTaken.hbs",
                    subject: "This address already has a {{product}} account",
                    vars: with_origin(vec![("signInLink", sender.accounts_url("login"))], &asked),
                    language: holder.language,
                }
            }
        };
        sender.send_later(sender.written(email));
        Ok(())
    }

    /// An address written straight away: a link that verifies it, and the account's address
    /// unverified until it is opened.
    async fn verify_written_address(
        &self,
        ctx: HookContext<'_>,
        sender: &Sender,
        account: &Account,
        (address, changer): (&str, EmailAddressChanger),
    ) -> Result<(), DbError> {
        if !sender.mail.is_server_email_configured().await? {
            return Ok(());
        }
        let now = Utc::now();
        let token = Uuid::new_v4();
        let tokens = find_table("EmailVerificationToken").ok_or_else(|| {
            DbError::Database("No table is named EmailVerificationToken.".to_string())
        })?;
        let row = json!({
            "userId": account.id, "email": address, "token": token.to_string(),
            "expires": (now + Duration::days(1)).to_rfc3339(),
        });
        let row = row.as_object().cloned().unwrap_or_default();
        ctx.service
            .create(tokens, row, &InteractionProps::root(), Vec::new())
            .await?;
        let mut root = InteractionProps::root();
        root.ignore_hooks = true;
        let unverified = Map::from_iter([("isEmailVerified".to_string(), Value::Bool(false))]);
        let only = Map::from_iter([("_id".to_string(), json!(account.id))]);
        ctx.service
            .update_by(ctx.table, UpdateBy::new(only, unverified, root))
            .await?;
        let changed = account.asked(account.language.as_deref(), None, now);
        sender.send_later(sender.written(AccountEmail {
            about: account.id.clone(),
            to: address.to_string(),
            template: "EmailChanged.hbs",
            subject: "Verify the new email address of your {{product}} account",
            language: account.language.clone(),
            vars: vec![
                (
                    "tokenVerifyUrl",
                    sender.accounts_url(&format!("verify-email/{token}")),
                ),
                ("changedAt", changed.requested_at),
                (changer.variable(), "true".to_string()),
            ],
        }));
        Ok(())
    }

    /// Who a master admin is, as the email about a profile they changed names them.
    async fn describe_admin(&self, service: &PgService, props: &InteractionProps) -> String {
        let Some(admin) = props.user_id.as_deref() else {
            return "An administrator".to_string();
        };
        let query = json!({ "_id": admin });
        let read = read_one(service, "User", query, &["_id", "name", "email"], false).await;
        let row = read.ok().flatten().unwrap_or_default();
        let text = |column: &str| row.get(column).and_then(text_of);
        format!(
            "{} ({})",
            text("name").unwrap_or_else(|| "An administrator".to_string()),
            text("email").unwrap_or_else(|| admin.to_string())
        )
    }

    /// What a write by `update_by` tells with each account; `None` for one that tells nothing of
    /// an account but where to confirm an address.
    async fn told_with(
        &self,
        ctx: HookContext<'_>,
        update_by: &UpdateBy,
    ) -> Option<Arc<ChangesTold>> {
        let (data, props) = (&update_by.data, &update_by.props);
        let is_profile_by_admin = props.is_master_admin
            && !props.is_root
            && (PROFILE_FIELDS.iter()).any(|(column, _)| data.contains_key(*column));
        if !is_profile_by_admin && !data.contains_key("email") && !data.contains_key("password") {
            return None;
        }
        let sender = Sender::of(self, ctx.service)?;
        let admin = match is_profile_by_admin {
            true => Some(self.describe_admin(ctx.service, props).await),
            false => None,
        };
        let mut by = update_by.clone();
        by.data.clear();
        by.writes.clear();
        Some(Arc::new(ChangesTold {
            sender,
            by,
            admin,
            unqueued: Mutex::default(),
        }))
    }

    /// Emails the links a write needs: the one that confirms a new address, or verifies it.
    async fn send_links(
        &self,
        ctx: HookContext<'_>,
        update_by: &UpdateBy,
        accounts: &[Account],
    ) -> Result<(), DbError> {
        let (data, props) = (&update_by.data, &update_by.props);
        let Some(sender) = Sender::of(self, ctx.service) else {
            return Ok(());
        };
        let origin = props.request_origin.as_ref();
        let pending = data.get(PENDING_EMAIL).and_then(text_of);
        let written = data.get("email").and_then(text_of);
        let is_proven = data.get("isEmailVerified") == Some(&Value::Bool(true));
        for account in accounts {
            if let Some(address) = pending.as_deref().filter(|_| !props.is_root) {
                self.tell_pending_address(ctx, &sender, account, (address, origin))
                    .await?;
            }
            let moved = written.as_deref().filter(|address| {
                account
                    .email
                    .as_deref()
                    .is_some_and(|before| !is_same_address(before, address))
            });
            if let Some(address) = moved.filter(|_| !is_proven) {
                let changer = address_changer(update_by, &account.id);
                self.verify_written_address(ctx, &sender, account, (address, changer))
                    .await?;
            }
        }
        Ok(())
    }
}

/// Subject and HTML body for Node's `UserService.sendAdminProfileUpdatedEmail`
/// (`SimpleMessage.hbs`), shared between `PUT /api/user/:id` and `POST /api/user/bulk-update-profiles`.
pub(crate) fn admin_profile_updated_email_content(
    admin_description: &str,
    changed_fields: &[&str],
    home_url: &str,
) -> (&'static str, String) {
    const SUBJECT: &str = "Your profile was updated by an administrator";
    let phone_note = if changed_fields.contains(&"Phone Number") {
        "<br/><br/>Any phone number entered by an administrator is marked as added by an administrator and is not automatically verified."
    } else {
        ""
    };
    let fields_html = changed_fields
        .iter()
        .map(|field| safe_html_escape(field))
        .collect::<Vec<_>>()
        .join(", ");
    let profile = safe_html_escape(&format!(
        "{}/dashboard/user-profile",
        home_url.trim_end_matches('/')
    ));
    let message = format!(
        "{} updated the following profile fields on your account: <strong>{}</strong>.{phone_note}<br/><br/>If you were not expecting this change, review your profile or contact your administrator.<br/><br/><a href=\"{profile}\">Review your profile</a>",
        safe_html_escape(admin_description),
        fields_html
    );
    (SUBJECT, message)
}

#[async_trait]
impl ModelHooks for AccountEmailHooks {
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if self.operator_slack.on_created_user.is_some() {
            let text_field = |name: &str| {
                created
                    .get(name)
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .filter(|s| !s.is_empty())
            };
            let user_id = created.get("_id").and_then(relation_id::read);
            let click_ids = created.get("clickIds").and_then(Value::as_object).cloned();
            let notice = UserCreatedNotice {
                email: text_field("email"),
                name: text_field("name"),
                company_phone_number: text_field("companyPhoneNumber"),
                company_name: text_field("companyName"),
                utm_source: text_field("utmSource"),
                utm_medium: text_field("utmMedium"),
                utm_campaign: text_field("utmCampaign"),
                gad_source: text_field("gadSource"),
                gad_campaign_id: text_field("gadCampaignId"),
                click_ids,
            };
            self.operator_slack
                .notify_user_created(&notice, user_id.as_deref());
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let told_of = ["email", "password", PENDING_EMAIL, "isEmailVerified"];
        let is_told = told_of
            .into_iter()
            .chain(
                PROFILE_FIELDS
                    .iter()
                    .map(|(column, _)| *column)
                    .filter(|_| update_by.props.is_master_admin && !update_by.props.is_root),
            )
            .any(|column| update_by.data.contains_key(column));
        if !is_told {
            return Ok(OnUpdate::new(update_by));
        }
        let select: Map<String, Value> = Account::COLUMNS
            .iter()
            .map(|column| ((*column).to_string(), Value::Bool(true)))
            .collect();
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let told = self.told_with(ctx, &update_by).await;
        if let Some(told) = &told {
            let told: Arc<dyn WritesWithRecord> = Arc::clone(told) as _;
            update_by.writes.push(told);
        }
        let before = Before {
            accounts: rows.iter().filter_map(Account::of).collect(),
            told,
        };
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(before),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(Before { accounts, told }) = on_update.carry_forward.take() else {
            return Ok(());
        };
        let changed: Vec<Account> = accounts
            .into_iter()
            .filter(|account| {
                Uuid::parse_str(&account.id).is_ok_and(|id| updated_ids.contains(&id))
            })
            .collect();
        // Seed default notification rules/settings/shift reminders when `isEmailVerified` flips
        // `false -> true` (matching Node `UserService.onUpdateSuccess`, #16132).
        if on_update.update_by.data.get("isEmailVerified") == Some(&Value::Bool(true)) {
            if let Some(pool) = ctx.service.primary_pool() {
                for account in &changed {
                    if !account.was_email_verified {
                        if let Ok(user_id) = Uuid::parse_str(&account.id) {
                            if let Err(error) =
                                seed_default_notification_settings_for_user_all_projects(
                                    pool, user_id,
                                )
                                .await
                            {
                                tracing::warn!(
                                    %error,
                                    %user_id,
                                    "Failed to seed default notification settings after email verification update"
                                );
                            }
                        }
                    }
                }
            }
        }
        // The change is saved: what could not be read or kept for its emails never undoes it.
        if let Err(error) = self.send_links(ctx, &on_update.update_by, &changed).await {
            tracing::error!(%error, "the emails about an account's change could not be written");
        }
        if let Some(told) = told {
            let unqueued = std::mem::take(&mut *told.unqueued.lock());
            for email in unqueued {
                told.sender.send_later(email);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The links of an account's emails, and of an invitation, start with the address people
    /// reach the server at: `https` where `HTTP_PROTOCOL` says exactly that, else `http` (#17390).
    #[test]
    fn a_link_of_an_email_opens_where_people_reach_the_server() {
        for (protocol, home) in [
            (None, "http://oneuptime.example.com"),
            (Some(""), "http://oneuptime.example.com"),
            (Some("http"), "http://oneuptime.example.com"),
            (Some("https"), "https://oneuptime.example.com"),
            (Some("HTTPS"), "http://oneuptime.example.com"),
        ] {
            let mut env = EnvSource::from_pairs([("HOST", "oneuptime.example.com")]);
            if let Some(protocol) = protocol {
                env.set("HTTP_PROTOCOL", protocol);
            }
            assert_eq!(hook_home_url(&env), home, "{protocol:?}");
        }
    }

    const ACCOUNT: &str = "5a000000-0000-4000-8000-00000000000a";

    /// A write of `props` that names `named` as who changed the address of [`ACCOUNT`].
    fn write_naming(props: InteractionProps, named: Option<Value>) -> UpdateBy {
        let mut update_by = UpdateBy::new(Map::new(), PgRow::new(), props);
        update_by.misc_data_props = named
            .map(|name| (EMAIL_ADDRESS_CHANGED_BY_KEY.to_string(), name))
            .into_iter()
            .collect();
        update_by
    }

    #[test]
    fn oneuptimes_own_write_names_who_changed_an_address_or_nobody() {
        for (name, changer, variable) in [
            (
                json!("AccountOwner"),
                EmailAddressChanger::AccountOwner,
                "changedByAccountOwner",
            ),
            (
                json!("ServerAdmin"),
                EmailAddressChanger::ServerAdmin,
                "changedByServerAdmin",
            ),
            (
                json!("IdentityProvider"),
                EmailAddressChanger::IdentityProvider,
                "changedByIdentityProvider",
            ),
            (
                json!("OneUptime"),
                EmailAddressChanger::OneUptime,
                "changedByOneUptime",
            ),
            // What names no such changer names nobody.
            (
                json!("identityProvider"),
                EmailAddressChanger::OneUptime,
                "changedByOneUptime",
            ),
            (
                json!(""),
                EmailAddressChanger::OneUptime,
                "changedByOneUptime",
            ),
            (
                json!(3),
                EmailAddressChanger::OneUptime,
                "changedByOneUptime",
            ),
            (
                json!({}),
                EmailAddressChanger::OneUptime,
                "changedByOneUptime",
            ),
            (
                json!(null),
                EmailAddressChanger::OneUptime,
                "changedByOneUptime",
            ),
        ] {
            let write = write_naming(InteractionProps::root(), Some(name.clone()));
            let said = address_changer(&write, ACCOUNT);
            assert_eq!((said, said.variable()), (changer, variable), "{name}");
        }
        let unnamed = write_naming(InteractionProps::root(), None);
        assert_eq!(
            address_changer(&unnamed, ACCOUNT),
            EmailAddressChanger::OneUptime
        );
    }

    #[test]
    fn a_requests_write_is_its_callers_whoever_it_names() {
        let somebody = "5a000000-0000-4000-8000-000000000002";
        let names_nobody = None;
        let blames_the_identity_provider = Some(json!(EMAIL_ADDRESS_CHANGED_BY_IDENTITY_PROVIDER));
        for named in [names_nobody, blames_the_identity_provider] {
            for (caller, changer) in [
                (
                    InteractionProps::for_user(ACCOUNT.to_uppercase(), None::<String>),
                    EmailAddressChanger::AccountOwner,
                ),
                (
                    InteractionProps::master_admin(Some(ACCOUNT.to_uppercase())),
                    EmailAddressChanger::AccountOwner,
                ),
                (
                    InteractionProps::master_admin(Some(somebody)),
                    EmailAddressChanger::ServerAdmin,
                ),
                (
                    InteractionProps::for_user(somebody, None::<String>),
                    EmailAddressChanger::OneUptime,
                ),
            ] {
                let write = write_naming(caller, named.clone());
                assert_eq!(address_changer(&write, ACCOUNT), changer, "{named:?}");
            }
        }
    }
}
