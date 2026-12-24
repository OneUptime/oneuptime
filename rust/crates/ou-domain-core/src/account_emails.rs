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
//! Each is written in its reader's language and time zone. Nothing here fails the write, which is
//! saved and answered before an email goes: one that is not sent is logged by the account's id,
//! never by an address.

use crate::hooks::{build_hook_mail_service, hook_home_url};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_auth::account_mail::PRODUCT_NAME;
use ou_auth::default_notification_settings::seed_default_notification_settings_for_user_all_projects;
use ou_config::EnvSource;
use ou_db_pg::{
    find_table, relation_id, CarryForward, DbError, FindBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnUpdate, PgRow, PgService, UpdateBy,
};
use ou_i18n::ServerTranslator;
use ou_markdown::escape::safe_html_escape;
use ou_notifications::email_service::{EmailSendOptions, MailService, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::operator_slack::{OperatorSlackWebhooks, UserCreatedNotice};
use ou_notifications::telephony_config::format_time_in_user_preference;
use serde_json::{json, Map, Value};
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

/// What stands for the part of an address an email leaves out (`MASKED_ADDRESS_PART`).
const MASKED: &str = "•••";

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

    /// `at`, as this account's person reads a time.
    fn time(&self, at: DateTime<Utc>) -> String {
        format_time_in_user_preference(at, self.timezone.as_deref(), self.clock_format.as_deref())
    }
}

/// The accounts a write may tell of, as they were before it.
struct Before(Vec<Account>);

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

/// An address as the email to the old one names it (`maskEmailAddress`): the first character of
/// its name and of its domain, and the domain's last label, so its owner knows it and a stranger
/// cannot write to it.
pub fn mask_email_address(address: &str) -> String {
    let Some((name, domain)) = address.trim().rsplit_once('@') else {
        return MASKED.to_string();
    };
    let mut labels = domain.split('.').filter(|label| !label.is_empty());
    let (Some(name), Some(host)) = (
        name.chars().next(),
        labels.next().and_then(|label| label.chars().next()),
    ) else {
        return MASKED.to_string();
    };
    let top_level = labels
        .next_back()
        .map(|label| format!(".{label}"))
        .unwrap_or_default();
    format!("{name}{MASKED}@{host}{MASKED}{top_level}")
}

/// Where OneUptime's own write of an address names who it is for: a key of the update's
/// `misc_data_props`, under which SCIM names the identity provider. Read on a root write only: a
/// request's `miscDataProps` are its caller's to write.
pub const EMAIL_ADDRESS_CHANGED_BY_KEY: &str = "emailAddressChangedBy";

/// What a write names there when the organization's identity provider made the change.
pub const EMAIL_ADDRESS_CHANGED_BY_IDENTITY_PROVIDER: &str = "IdentityProvider";

/// Who changed an account's address, as its emails name them: by role, never by name
/// (`EmailAddressChangedBy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AddressChanger {
    /// The account's own person.
    AccountOwner,
    /// A server admin, changing somebody else's address.
    ServerAdmin,
    /// The organization's identity provider, through SCIM.
    IdentityProvider,
    /// OneUptime itself: said without a role.
    OneUptime,
}

impl AddressChanger {
    /// The changer a write names, or none when it names no such one (`isEmailAddressChangedBy`).
    fn named(name: &Value) -> Option<Self> {
        match name.as_str()? {
            "AccountOwner" => Some(Self::AccountOwner),
            "ServerAdmin" => Some(Self::ServerAdmin),
            EMAIL_ADDRESS_CHANGED_BY_IDENTITY_PROVIDER => Some(Self::IdentityProvider),
            "OneUptime" => Some(Self::OneUptime),
            _ => None,
        }
    }

    /// Who changed the address of `account`, from the write that did (`getEmailAddressChanger`):
    /// OneUptime's own write says so itself, or names nobody; a request's write of its caller's
    /// own account is the account's own change; and one of somebody else's a server admin's, the
    /// only callers who may write another account's address.
    fn of(update_by: &UpdateBy, account: &str) -> Self {
        let props = &update_by.props;
        if props.is_root {
            return update_by
                .misc_data_props
                .get(EMAIL_ADDRESS_CHANGED_BY_KEY)
                .and_then(Self::named)
                .unwrap_or(Self::OneUptime);
        }
        let is_own = props
            .user_id
            .as_deref()
            .is_some_and(|user| user.trim().eq_ignore_ascii_case(account));
        match (is_own, props.is_master_admin) {
            (true, _) => Self::AccountOwner,
            (false, true) => Self::ServerAdmin,
            (false, false) => Self::OneUptime,
        }
    }

    /// The one variable the emails' templates read them by (`getEmailAddressChangerVariables`).
    fn variable(self) -> &'static str {
        match self {
            Self::AccountOwner => "changedByAccountOwner",
            Self::ServerAdmin => "changedByServerAdmin",
            Self::IdentityProvider => "changedByIdentityProvider",
            Self::OneUptime => "changedByOneUptime",
        }
    }
}

/// Where an account's emails link to, and what sends them.
#[derive(Clone)]
struct Sender {
    mail: Arc<MailService>,
    home_url: String,
}

/// One email of an account's.
struct AccountEmail {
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
    fn send_later(&self, account: &str, email: AccountEmail) {
        let (sender, account) = (self.clone(), account.to_string());
        tokio::spawn(async move {
            if let Err(error) = sender.send(email).await {
                tracing::error!(user_id = %account, %error, "an email about an account's change was not sent");
            }
        });
    }

    async fn send(
        &self,
        email: AccountEmail,
    ) -> Result<(), ou_notifications::email_service::EmailSendError> {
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
        let outgoing = OutgoingEmail {
            to_email: email.to,
            envelope: EmailEnvelope {
                subject,
                is_subject_literal: true,
                template_type: Some(email.template.to_string()),
                vars,
                language: email.language,
                ..EmailEnvelope::default()
            },
            ..OutgoingEmail::default()
        };
        self.mail
            .send(&outgoing, &EmailSendOptions::default())
            .await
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
        address: &str,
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
            Some(token) => AccountEmail {
                to: address.to_string(),
                template: "ConfirmEmailChange.hbs",
                subject: "Confirm your new {{product}} email address",
                language: account.language.clone(),
                vars: vec![
                    (
                        "tokenVerifyUrl",
                        sender.accounts_url(&format!("verify-email/{token}")),
                    ),
                    ("expiresInHours", "24".to_string()),
                    ("requestedAt", account.time(now)),
                ],
            },
            None => {
                let columns = ["_id", "language", "timezone", "clockFormat"];
                let query = json!({ "email": address });
                let holder = read_one(ctx.service, "User", query, &columns, false).await?;
                let Some(holder) = holder.as_ref().and_then(Account::of) else {
                    return Ok(());
                };
                AccountEmail {
                    to: address.to_string(),
                    template: "EmailChangeAddressTaken.hbs",
                    subject: "This address already has a {{product}} account",
                    vars: vec![
                        ("signInLink", sender.accounts_url("login")),
                        ("requestedAt", holder.time(now)),
                    ],
                    language: holder.language,
                }
            }
        };
        sender.send_later(&account.id, email);
        Ok(())
    }

    /// An address written straight away: a link that verifies it, and the account's address
    /// unverified until it is opened.
    async fn verify_written_address(
        &self,
        ctx: HookContext<'_>,
        sender: &Sender,
        account: &Account,
        (address, changer): (&str, &'static str),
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
        sender.send_later(
            &account.id,
            AccountEmail {
                to: address.to_string(),
                template: "EmailChanged.hbs",
                subject: "Verify the new email address of your {{product}} account",
                language: account.language.clone(),
                vars: vec![
                    (
                        "tokenVerifyUrl",
                        sender.accounts_url(&format!("verify-email/{token}")),
                    ),
                    ("changedAt", account.time(now)),
                    (changer, "true".to_string()),
                ],
            },
        );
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

    async fn tell(
        &self,
        ctx: HookContext<'_>,
        update_by: &UpdateBy,
        accounts: &[Account],
    ) -> Result<(), DbError> {
        let (data, props) = (&update_by.data, &update_by.props);
        let Some(sender) = Sender::of(self, ctx.service) else {
            return Ok(());
        };
        let now = Utc::now();
        let pending = data.get(PENDING_EMAIL).and_then(text_of);
        let written = data.get("email").and_then(text_of);
        let is_proven = data.get("isEmailVerified") == Some(&Value::Bool(true));
        for account in accounts {
            if let Some(address) = pending.as_deref().filter(|_| !props.is_root) {
                self.tell_pending_address(ctx, &sender, account, address)
                    .await?;
            }
            let moved = written.as_deref().filter(|address| {
                account
                    .email
                    .as_deref()
                    .is_some_and(|before| !is_same_address(before, address))
            });
            if let (Some(address), Some(left)) = (moved, &account.email) {
                let changer = AddressChanger::of(update_by, &account.id).variable();
                if !is_proven {
                    self.verify_written_address(ctx, &sender, account, (address, changer))
                        .await?;
                }
                sender.send_later(
                    &account.id,
                    AccountEmail {
                        to: left.clone(),
                        template: "EmailAddressChanged.hbs",
                        subject: "Your {{product}} email address was changed",
                        language: account.language.clone(),
                        vars: vec![
                            ("changedAt", account.time(now)),
                            ("newEmailAddress", mask_email_address(address)),
                            (changer, "true".to_string()),
                        ],
                    },
                );
            }
            let has_new_password = data.get("password").is_some_and(|value| !value.is_null());
            if let (true, true, Some(to)) = (has_new_password, account.has_password, &account.email)
            {
                sender.send_later(
                    &account.id,
                    AccountEmail {
                        to: to.clone(),
                        template: "PasswordChanged.hbs",
                        subject: "Password Changed.",
                        language: None,
                        vars: vec![
                            ("forgotPasswordUrl", sender.accounts_url("forgot-password")),
                            ("requestedAt", account.time(now)),
                        ],
                    },
                );
            }
            self.tell_changed_profile(ctx, &sender, (data, props), account)
                .await;
        }
        Ok(())
    }

    /// A master admin's change to somebody else's profile.
    async fn tell_changed_profile(
        &self,
        ctx: HookContext<'_>,
        sender: &Sender,
        (data, props): (&PgRow, &InteractionProps),
        account: &Account,
    ) {
        let is_own = props
            .user_id
            .as_deref()
            .is_some_and(|admin| admin.trim().eq_ignore_ascii_case(&account.id));
        if !props.is_master_admin || props.is_root || is_own {
            return;
        }
        let changed: Vec<&str> = PROFILE_FIELDS
            .iter()
            .filter(|(column, _)| {
                data.get(*column).is_some_and(|value| {
                    Some(&text_of(value).unwrap_or_default()) != account.profile.get(column)
                })
            })
            .map(|(_, title)| *title)
            .collect();
        let (Some(to), false) = (&account.email, changed.is_empty()) else {
            return;
        };
        let admin = self.describe_admin(ctx.service, props).await;
        let (subject, message) =
            admin_profile_updated_email_content(&admin, &changed, &sender.home_url);
        sender.send_later(
            &account.id,
            AccountEmail {
                to: to.clone(),
                template: "SimpleMessage.hbs",
                subject,
                language: None,
                vars: vec![("subject", subject.to_string()), ("message", message)],
            },
        );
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
        let before = Before(rows.iter().filter_map(Account::of).collect());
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
        let Some(Before(accounts)) = on_update.carry_forward.take() else {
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
        if let Err(error) = self.tell(ctx, &on_update.update_by, &changed).await {
            tracing::error!(%error, "the emails about an account's change could not be written");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_masked_to_what_its_owner_knows() {
        for (address, masked) in [
            ("rosa@news.example.com", "r•••@n•••.com"),
            ("é@localhost", "é•••@l•••"),
            ("not an address", "•••"),
            ("@example.com", "•••"),
            ("rosa@", "•••"),
        ] {
            assert_eq!(mask_email_address(address), masked, "{address}");
        }
    }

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
                AddressChanger::AccountOwner,
                "changedByAccountOwner",
            ),
            (
                json!("ServerAdmin"),
                AddressChanger::ServerAdmin,
                "changedByServerAdmin",
            ),
            (
                json!("IdentityProvider"),
                AddressChanger::IdentityProvider,
                "changedByIdentityProvider",
            ),
            (
                json!("OneUptime"),
                AddressChanger::OneUptime,
                "changedByOneUptime",
            ),
            // What names no such changer names nobody.
            (
                json!("identityProvider"),
                AddressChanger::OneUptime,
                "changedByOneUptime",
            ),
            (json!(""), AddressChanger::OneUptime, "changedByOneUptime"),
            (json!(3), AddressChanger::OneUptime, "changedByOneUptime"),
            (json!({}), AddressChanger::OneUptime, "changedByOneUptime"),
            (json!(null), AddressChanger::OneUptime, "changedByOneUptime"),
        ] {
            let write = write_naming(InteractionProps::root(), Some(name.clone()));
            let said = AddressChanger::of(&write, ACCOUNT);
            assert_eq!((said, said.variable()), (changer, variable), "{name}");
        }
        let unnamed = write_naming(InteractionProps::root(), None);
        assert_eq!(
            AddressChanger::of(&unnamed, ACCOUNT),
            AddressChanger::OneUptime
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
                    AddressChanger::AccountOwner,
                ),
                (
                    InteractionProps::master_admin(Some(ACCOUNT.to_uppercase())),
                    AddressChanger::AccountOwner,
                ),
                (
                    InteractionProps::master_admin(Some(somebody)),
                    AddressChanger::ServerAdmin,
                ),
                (
                    InteractionProps::for_user(somebody, None::<String>),
                    AddressChanger::OneUptime,
                ),
            ] {
                let write = write_naming(caller, named.clone());
                assert_eq!(AddressChanger::of(&write, ACCOUNT), changer, "{named:?}");
            }
        }
    }
}
