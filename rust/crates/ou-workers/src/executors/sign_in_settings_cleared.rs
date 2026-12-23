//! EMAILING THE PEOPLE WHOSE SIGN-IN SETTINGS WERE CLEARED (Node's
//! `SignInSettingsClearedEmail`, issues #9818, #9820 and #9991).
//!
//! A clear - a master admin's of one person or of everyone the server's SSO requirement
//! covers, or a project owner's of their people - queues one job on the Worker queue for
//! each person it removed something from ([`notify`]), and a worker sends it
//! ([`send_sign_in_settings_cleared_email`]): to the address on the person's account read
//! when the email is written, never one a caller names, in the language on their account,
//! with the time of the clear in their own time zone. It says who cleared them by role
//! (never by name), exactly what was removed, and how they sign in now, read from the rule
//! at the moment the email is written: single sign-on and its providers while it manages
//! their sign-in, Forgot password? when nothing does, and both when the rule cannot be
//! read. A clear never waits for the mail service nor fails with it, and a restart loses no
//! email.
//!
//! A job carries no more of the person than it needs: their id, who cleared them by role
//! (and the project's id for an owner's clear), when, and what was removed. Their address,
//! language, time zone and the project's name are read when the email is written.
//!
//! One email, however often it is queued: the job's id is the person's and what the email
//! says ([`SignInSettingsClearedEmail::email_key`]), so the same email queued while it
//! waits is the job already there; and once it went, its key is kept for
//! [`EMAIL_SENT_WINDOW`], and a job that finds it there sends nothing.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use ou_auth::pg_store::PgIdentityStore;
use ou_auth::router::{instance_wide_sso_provider_names, project_sso_provider_names};
use ou_auth::store::IdentityStore;
use ou_auth::{AuthConfig, HttpProtocol};
use ou_i18n::dates::{Clock, DateShape};
use ou_i18n::{to_reader_language, ServerTranslator};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_service::{EmailSendOptions, OutgoingEmail};
use ou_notifications::email_templates::EmailEnvelope;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::cron::{HandlerError, WorkerJobContext};
use crate::executors::support::ExecutorDeps;
use crate::node_dates::{date_in_timezone, prefers_twelve_hour};
use crate::queues::QueueName;

/// The Worker queue's job that sends one email (`SIGN_IN_SETTINGS_CLEARED_EMAIL_JOB`).
pub const SIGN_IN_SETTINGS_CLEARED_EMAIL_JOB: &str = "SignInSettingsCleared:SendEmail";

/// How long one email may take to reach the mail service before it is given up
/// (`EMAIL_HAND_OFF_TIMEOUT_IN_MS`).
pub const EMAIL_HAND_OFF_TIMEOUT: Duration = Duration::from_secs(30);

/// How many times an email is tried, the first included (`EMAIL_JOB_ATTEMPTS`).
pub const EMAIL_JOB_ATTEMPTS: i32 = 6;

/// How long an email waits before its second try (`EMAIL_JOB_BACKOFF_IN_MS`), then twice
/// as long each time: 30 seconds, a minute, two, four and eight - about a quarter of an hour
/// in all, long enough for a mail service that restarts.
pub const EMAIL_JOB_BACKOFF: Duration = Duration::from_secs(30);

/// Where an email's job stands among the Worker queue's: after every job queued without
/// one, so its crons and notifications are never held up behind a clear of thousands of
/// people (Node's `EMAIL_JOB_PRIORITY`; this queue runs higher numbers first).
pub const EMAIL_JOB_PRIORITY: i32 = -10;

/// The longest a clear waits for its emails to be queued (`EMAIL_ENQUEUE_TIMEOUT_IN_MS`):
/// the clear goes on without them then.
pub const EMAIL_ENQUEUE_TIMEOUT: Duration = Duration::from_secs(5);

/// How long an email that went is remembered by what it said
/// (`EMAIL_SENT_WINDOW_IN_SECONDS`): the same email queued again in that time is not sent.
pub const EMAIL_SENT_WINDOW: Duration = Duration::from_secs(15 * 60);

/// Where the emails that went are remembered (`EMAIL_SENT_CACHE_NAMESPACE`), before
/// `-<email key>`.
pub const EMAIL_SENT_CACHE_NAMESPACE: &str = "sign-in-settings-cleared-email-sent";

/// What a sent email's key holds.
const SENT_MARK: &str = "sent";

/// How long an email whose mark cannot be read waits while Valkey is away.
const VALKEY_IS_ASKED_AGAIN_AFTER: Duration = Duration::from_secs(30);

/// The template the email is written with (`EmailTemplateType.SignInSettingsCleared`).
pub const SIGN_IN_SETTINGS_CLEARED_TEMPLATE: &str = "SignInSettingsCleared.hbs";

/// The email's subject, in the reader's language (`getSignInSettingsClearedSubject`).
pub const SIGN_IN_SETTINGS_CLEARED_SUBJECT: &str = "Your {{product}} sign-in settings were cleared";

/// The longest list of providers an email names (`MAX_EMAIL_SSO_PROVIDER_NAMES`).
pub const MAX_EMAIL_SSO_PROVIDER_NAMES: usize = 10;

/// What sets the providers' names apart in the email's row of them
/// (`SSO_PROVIDER_NAME_SEPARATOR`).
pub const SSO_PROVIDER_NAME_SEPARATOR: &str = " \u{b7} ";

/// The most providers, and projects, the rule reads names from (`MAX_SSO_PROVIDER_NAMES`,
/// `MAX_LOCAL_SIGN_IN_PROJECT_NAMES`), and the longest a name is kept
/// (`MAX_SSO_PROVIDER_NAME_LENGTH`).
const MAX_SSO_PROVIDER_NAMES: usize = 10;
const MAX_MANAGING_PROJECTS_READ: usize = 10;
const MAX_SSO_PROVIDER_NAME_LENGTH: usize = 100;

/// The time zone an account that chose none reads its emails in (`DEFAULT_EMAIL_TIMEZONE`).
const DEFAULT_EMAIL_TIMEZONE: &str = "UTC";

/// What one person had saved to sign in with, all of which a clear removed
/// (`LocalSignInSettings`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LocalSignInSettings {
    /// A password.
    pub has_password: bool,
    /// A password reset link that still worked.
    pub has_password_reset_link: bool,
    /// Two-factor authentication, on.
    pub is_two_factor_auth_enabled: bool,
    /// Authenticator apps, set up or not.
    pub authenticator_app_count: u64,
    /// Passkeys and security keys.
    pub passkey_and_security_key_count: u64,
    /// Backup codes not spent yet.
    pub backup_code_count: u64,
}

impl LocalSignInSettings {
    /// Whether anything was saved (`hasLocalSignInSettings`).
    pub fn has_any(&self) -> bool {
        self.has_password
            || self.has_password_reset_link
            || self.is_two_factor_auth_enabled
            || self.authenticator_app_count > 0
            || self.passkey_and_security_key_count > 0
            || self.backup_code_count > 0
    }

    /// As an answer and a job carry it, in Node's order of its fields.
    pub fn to_json(&self) -> Value {
        json!({
            "hasPassword": self.has_password,
            "hasPasswordResetLink": self.has_password_reset_link,
            "isTwoFactorAuthEnabled": self.is_two_factor_auth_enabled,
            "authenticatorAppCount": self.authenticator_app_count,
            "passkeyAndSecurityKeyCount": self.passkey_and_security_key_count,
            "backupCodeCount": self.backup_code_count,
        })
    }

    /// What `value` says was saved, or `None` for anything else (`readLocalSignInSettings`):
    /// a reset link left out is none, as a server from before it answers.
    pub fn read(value: &Value) -> Option<Self> {
        let settings = value.as_object()?;
        let count = |name: &str| settings.get(name).and_then(Value::as_u64);
        let has_password_reset_link = match settings.get("hasPasswordResetLink") {
            None => false,
            Some(value) => value.as_bool()?,
        };
        Some(Self {
            has_password: settings.get("hasPassword")?.as_bool()?,
            has_password_reset_link,
            is_two_factor_auth_enabled: settings.get("isTwoFactorAuthEnabled")?.as_bool()?,
            authenticator_app_count: count("authenticatorAppCount")?,
            passkey_and_security_key_count: count("passkeyAndSecurityKeyCount")?,
            backup_code_count: count("backupCodeCount")?,
        })
    }

    /// What it says, in the order the email's key reads it (`CLEARED_FIELDS_IN_KEY_ORDER`).
    fn said(&self) -> [Value; 6] {
        [
            json!(self.has_password),
            json!(self.has_password_reset_link),
            json!(self.is_two_factor_auth_enabled),
            json!(self.authenticator_app_count),
            json!(self.passkey_and_security_key_count),
            json!(self.backup_code_count),
        ]
    }
}

/// Who cleared the settings, as the email names them: by role, never by name
/// (`SignInSettingsClearedBy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignInSettingsClearedBy {
    /// A master admin, in the Admin Dashboard: for one person, or for everyone.
    ServerAdmin,
    /// An owner of every project the person is in, from this project (#9820).
    ProjectOwner {
        /// The project they cleared them from: its name is read when the email is written.
        project_id: Uuid,
    },
}

impl SignInSettingsClearedBy {
    fn name(self) -> &'static str {
        match self {
            Self::ServerAdmin => "ServerAdmin",
            Self::ProjectOwner { .. } => "ProjectOwner",
        }
    }

    fn project_id(self) -> Option<Uuid> {
        match self {
            Self::ServerAdmin => None,
            Self::ProjectOwner { project_id } => Some(project_id),
        }
    }
}

/// One person's email: whose settings were cleared, by whom, when, and what was removed
/// (`SignInSettingsClearedEmailEvent`, and the job that carries it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignInSettingsClearedEmail {
    /// The person.
    pub user_id: Uuid,
    /// Who cleared them.
    pub cleared_by: SignInSettingsClearedBy,
    /// When.
    pub cleared_at: DateTime<Utc>,
    /// What was removed.
    pub cleared: LocalSignInSettings,
}

impl SignInSettingsClearedEmail {
    /// What its job carries (`toJobData`): ids, the clearer's role, when, and what was
    /// removed.
    pub fn to_job_data(&self) -> Value {
        let mut data = json!({
            "userId": self.user_id.to_string(),
            "clearedBy": self.cleared_by.name(),
            "clearedAt": self.cleared_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            "cleared": self.cleared.to_json(),
        });
        if let Some(project_id) = self.cleared_by.project_id() {
            data["projectId"] = json!(project_id.to_string());
        }
        data
    }

    /// A job's data, as [`Self::to_job_data`] wrote it, or `None` for anything else
    /// (`readJobData`): a job that names nobody, or names them wrongly, is never sent.
    pub fn read_job_data(data: &Value) -> Option<Self> {
        let job = data.as_object()?;
        let id_of = |name: &str| {
            job.get(name)
                .and_then(Value::as_str)
                .filter(|id| is_uuid(id))
                .and_then(|id| Uuid::parse_str(id).ok())
        };
        let user_id = id_of("userId")?;
        let cleared = LocalSignInSettings::read(job.get("cleared")?)?;
        let cleared_at = job
            .get("clearedAt")
            .and_then(Value::as_str)
            .and_then(|at| DateTime::parse_from_rfc3339(at.trim()).ok())?
            .with_timezone(&Utc);
        let cleared_by = match job.get("clearedBy").and_then(Value::as_str)? {
            "ServerAdmin" => SignInSettingsClearedBy::ServerAdmin,
            // An owner's clear names its project: it is the one the email names.
            "ProjectOwner" => SignInSettingsClearedBy::ProjectOwner {
                project_id: id_of("projectId")?,
            },
            _ => return None,
        };
        Some(Self {
            user_id,
            cleared_by,
            cleared_at,
            cleared,
        })
    }

    /// What sets one email apart from another (`getEmailKey`): the person, and what it
    /// says - who cleared them, from which project, and what was removed - never when, so
    /// two clears that read the same settings at once are one email. A hash, so the key
    /// holds no count or name of anything.
    pub fn email_key(&self) -> String {
        let mut said = vec![
            json!(self.cleared_by.name()),
            json!(self
                .cleared_by
                .project_id()
                .map(|id| id.to_string())
                .unwrap_or_default()),
        ];
        said.extend(self.cleared.said());
        let digest = hex::encode(Sha256::digest(Value::Array(said).to_string().as_bytes()));
        format!("{}-{}", self.user_id, &digest[..32])
    }

    /// The id of the job that sends this email: one job for one email (`getJobId`).
    pub fn job_id(&self) -> String {
        format!("{SIGN_IN_SETTINGS_CLEARED_EMAIL_JOB}-{}", self.email_key())
    }
}

/// Queues an email for each person whose clear removed something (`notify`): never fails,
/// and never waits longer than [`EMAIL_ENQUEUE_TIMEOUT`], so a clear is never blocked or
/// failed by an email. An email that could not be queued is logged by the person's id.
pub async fn notify(pool: &PgPool, emails: &[SignInSettingsClearedEmail]) {
    let to_send: Vec<&SignInSettingsClearedEmail> = emails
        .iter()
        .filter(|email| email.cleared.has_any())
        .collect();
    if to_send.is_empty() {
        return;
    }
    let queue = PgJobQueue::new(pool.clone());
    let queued = async {
        for email in &to_send {
            enqueue(&queue, email).await;
        }
    };
    if tokio::time::timeout(EMAIL_ENQUEUE_TIMEOUT, queued)
        .await
        .is_err()
    {
        tracing::error!(
            "The emails saying their sign-in settings were cleared were not all queued within {} ms ({} people). The clear went on.",
            EMAIL_ENQUEUE_TIMEOUT.as_millis(),
            to_send.len()
        );
    }
}

async fn enqueue(queue: &PgJobQueue, email: &SignInSettingsClearedEmail) {
    let mut payload = json!({
        "jobName": SIGN_IN_SETTINGS_CLEARED_EMAIL_JOB,
        "isScheduledRun": false,
        "dueAt": Utc::now().to_rfc3339(),
        "data": email.to_job_data(),
    });
    payload[crate::JOB_BACKOFF_DELAY_FIELD] =
        json!(u64::try_from(EMAIL_JOB_BACKOFF.as_millis()).unwrap_or(30_000));
    let mut job = EnqueueJob::new(QueueName::Worker.as_str(), payload);
    job.priority = EMAIL_JOB_PRIORITY;
    job.max_attempts = EMAIL_JOB_ATTEMPTS;
    // The same email queued while its job still waits is that job, never a second one.
    job.idempotency_key = Some(email.job_id());
    if let Err(error) = queue.enqueue(&job).await {
        tracing::error!(
            %error,
            "The email saying their sign-in settings were cleared could not be queued for user {}.",
            email.user_id
        );
    }
}

/// How one email went (`SignInSettingsClearedEmailOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignInSettingsClearedEmailOutcome {
    /// The mail service took it.
    Sent,
    /// No account any more, or no address on it: nothing to try again.
    NobodyToEmail,
    /// The mail service failed or refused it, or a read failed: try again.
    NotSent,
}

/// `SignInSettingsCleared:SendEmail` (`runJob`): sends the email its data describes, once.
/// Done when it went, when there is nothing to send, and when the same email already went;
/// failed when it was not sent, so the queue tries again - until its last attempt, which is
/// logged as given up.
///
/// # Errors
///
/// When the email was not sent, or whether it already went cannot be read.
pub async fn send_sign_in_settings_cleared_email(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    let Some(job) = SignInSettingsClearedEmail::read_job_data(data) else {
        tracing::error!(
            "A {SIGN_IN_SETTINGS_CLEARED_EMAIL_JOB} job that names nobody to email was dropped."
        );
        return Ok(0);
    };
    if !job.cleared.has_any() {
        return Ok(0);
    }
    let key = format!("{EMAIL_SENT_CACHE_NAMESPACE}-{}", job.email_key());
    // A cache that cannot be read is tried again, rather than risk a second email: while Valkey
    // is away for as long as it takes, and otherwise until the last attempt.
    let mark = deps.cache.get(&key).await.map_err(|error| {
        if error.is_away() {
            HandlerError::NotItsTurn {
                wait: VALKEY_IS_ASKED_AGAIN_AFTER,
                reason: error.to_string(),
            }
        } else {
            HandlerError::Failed(error.to_string())
        }
    })?;
    let was_sent = mark.is_some_and(|mark| mark == SENT_MARK);
    if was_sent {
        tracing::info!(
            "The email saying their sign-in settings were cleared already went to user {}; it is not sent again.",
            job.user_id
        );
        return Ok(0);
    }
    match send_to_person(deps, &job).await {
        SignInSettingsClearedEmailOutcome::Sent => {
            // It went: trying the job again would send it twice.
            if let Err(error) = deps
                .cache
                .set(&key, SENT_MARK.to_string(), EMAIL_SENT_WINDOW)
                .await
            {
                tracing::error!(
                    %error,
                    "The email saying their sign-in settings were cleared went to user {}, but could not be remembered as sent.",
                    job.user_id
                );
            }
            Ok(1)
        }
        SignInSettingsClearedEmailOutcome::NobodyToEmail => Ok(0),
        SignInSettingsClearedEmailOutcome::NotSent => {
            let attempt = ctx.attempt.max(1);
            let max_attempts = ctx.max_attempts.max(1);
            if attempt >= max_attempts {
                tracing::error!(
                    "Gave up on the email saying their sign-in settings were cleared, for user {}, after {attempt} attempt(s).",
                    job.user_id
                );
            }
            Err(HandlerError::Failed(format!(
                "The email saying their sign-in settings were cleared was not sent to user {} (attempt {attempt} of {max_attempts}).",
                job.user_id
            )))
        }
    }
}

/// The account an email is written for: where it goes, and how its reader reads.
struct Reader {
    email: String,
    timezone: Option<String>,
    clock_format: Option<String>,
    language: Option<String>,
}

/// One person's email (`sendToPerson`): sent once the mail service took it, nobody to email
/// for an account that is gone or has no address, not sent for a failure - logged by the
/// person's id and never by their address.
pub async fn send_to_person(
    deps: &ExecutorDeps,
    job: &SignInSettingsClearedEmail,
) -> SignInSettingsClearedEmailOutcome {
    let reader = match read_reader(&deps.pool, job.user_id).await {
        Ok(Some(reader)) => reader,
        Ok(None) => return SignInSettingsClearedEmailOutcome::NobodyToEmail,
        Err(error) => {
            tracing::error!(
                %error,
                "The email saying their sign-in settings were cleared was not sent to user {}.",
                job.user_id
            );
            return SignInSettingsClearedEmailOutcome::NotSent;
        }
    };
    // A project's name that cannot be read is tried again.
    let project_name = match job.cleared_by.project_id() {
        Some(project_id) => match read_project_name(&deps.pool, project_id).await {
            Ok(name) => Some(name),
            Err(error) => {
                tracing::error!(
                    %error,
                    "The email saying their sign-in settings were cleared was not sent to user {}.",
                    job.user_id
                );
                return SignInSettingsClearedEmailOutcome::NotSent;
            }
        },
        None => None,
    };
    let sign_in = read_sign_in_now(deps, job.user_id).await;
    let language = to_reader_language(reader.language.as_deref());
    let product_name = deps
        .branding
        .product_name()
        .await
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "OneUptime".to_string());
    let subject = ServerTranslator::for_reader(Some(language)).translate_template(
        SIGN_IN_SETTINGS_CLEARED_SUBJECT,
        &[("product", product_name.as_str())],
    );
    let accounts = format!("{}/accounts", deps.public_base_url());
    // When it was cleared, not when the email went, on the account's own clock and in its
    // language.
    let clock = Clock::twelve_hour(prefers_twelve_hour(reader.clock_format.as_deref()));
    let cleared_at = date_in_timezone(
        job.cleared_at,
        reader
            .timezone
            .as_deref()
            .filter(|zone| !zone.trim().is_empty())
            .unwrap_or(DEFAULT_EMAIL_TIMEZONE),
        DateShape::day_and_time(clock),
        language,
    );
    let vars = email_variables(&EmailWords {
        project_name: project_name.as_deref(),
        is_cleared_by_project_owner: project_name.is_some(),
        cleared: job.cleared,
        sign_in: &sign_in,
        cleared_at: &cleared_at,
        product_name: &product_name,
        sign_in_url: &format!("{accounts}/login"),
        sso_sign_in_url: &format!("{accounts}/sso"),
        forgot_password_url: &format!("{accounts}/forgot-password"),
    });
    let email = OutgoingEmail {
        to_email: reader.email,
        envelope: EmailEnvelope {
            subject,
            is_subject_literal: true,
            template_type: Some(SIGN_IN_SETTINGS_CLEARED_TEMPLATE.to_string()),
            vars,
            body: None,
            language: (language != "en").then(|| language.to_string()),
        },
        ..OutgoingEmail::default()
    };
    let options = EmailSendOptions {
        timeout: Some(EMAIL_HAND_OFF_TIMEOUT),
        about: EmailAbout {
            user_id: Some(job.user_id.to_string()),
            ..EmailAbout::default()
        },
        ..EmailSendOptions::default()
    };
    match deps.effective_mail_service().send(&email, &options).await {
        Ok(()) => SignInSettingsClearedEmailOutcome::Sent,
        Err(error) => {
            tracing::error!(
                %error,
                "The email saying their sign-in settings were cleared was not sent to user {}: the mail service refused it.",
                job.user_id
            );
            SignInSettingsClearedEmailOutcome::NotSent
        }
    }
}

async fn read_reader(pool: &PgPool, user_id: Uuid) -> Result<Option<Reader>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "email", "timezone", "clockFormat", "language" FROM "User"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let email: Option<String> = row.try_get("email")?;
    let Some(email) = email.map(|email| email.trim().to_string()) else {
        return Ok(None);
    };
    if email.is_empty() {
        return Ok(None);
    }
    Ok(Some(Reader {
        email,
        timezone: row.try_get("timezone")?,
        clock_format: row.try_get("clockFormat")?,
        language: row.try_get("language")?,
    }))
}

/// The project an owner cleared them from, by its name as it is now: "" for one deleted
/// since (the email then names no project).
async fn read_project_name(pool: &PgPool, project_id: Uuid) -> Result<String, sqlx::Error> {
    let name: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    Ok(name.flatten().unwrap_or_default().trim().to_string())
}

/// How the person signs in once their settings are gone (`SignInAfterClearing`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInNow {
    /// Single sign-on manages their sign-in, through these providers.
    SingleSignOn {
        /// The providers' names, as the profile names them.
        provider_names: Vec<String>,
    },
    /// Nothing manages it: a new password, set with Forgot password?.
    ForgotPassword,
    /// Which could not be read: the email names both ways.
    Unknown,
}

/// How the person signs in now, by the rule (`readSignInNow` over
/// `SsoManagedSignIn.getSignInManagement`): with single sign-on and its providers while it
/// manages their sign-in - the server's requirement, or every project of theirs requiring
/// SSO and managing sign-in with it - with a new password otherwise. A rule that cannot be
/// read is no reason to hold the email: it then names both ways.
pub async fn read_sign_in_now(deps: &ExecutorDeps, user_id: Uuid) -> SignInNow {
    match read_management(&deps.pool, user_id).await {
        Ok(Management::NotManaged) => SignInNow::ForgotPassword,
        Ok(management) => SignInNow::SingleSignOn {
            provider_names: read_provider_names(deps, &management).await,
        },
        Err(error) => {
            tracing::error!(
                %error,
                "Could not read how user {user_id} signs in for the email saying their sign-in settings were cleared; it names both ways."
            );
            SignInNow::Unknown
        }
    }
}

/// Why someone's sign-in is managed by single sign-on (`SsoManagedBy`), or not.
enum Management {
    NotManaged,
    /// The server requires SSO of everyone but master admins.
    Server,
    /// Every project of theirs requires SSO and manages sign-in with it: these.
    Projects(Vec<Uuid>),
}

async fn read_management(pool: &PgPool, user_id: Uuid) -> Result<Management, sqlx::Error> {
    let is_master_admin: Option<bool> = sqlx::query_scalar(
        r#"SELECT "isMasterAdmin" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await?;
    let Some(is_master_admin) = is_master_admin else {
        return Err(sqlx::Error::RowNotFound);
    };
    if is_master_admin {
        return Ok(Management::NotManaged);
    }
    let is_sso_required: Option<Option<bool>> = sqlx::query_scalar(
        r#"SELECT "requireSsoForLogin" FROM "GlobalConfig" ORDER BY "createdAt" LIMIT 1"#,
    )
    .fetch_optional(pool)
    .await?;
    if is_sso_required.flatten().unwrap_or(false) {
        return Ok(Management::Server);
    }
    // Every project they belong to, an invitation not accepted yet included.
    let rows = sqlx::query(
        r#"SELECT p."_id", p."requireSsoForLogin" AND p."manageSignInWithSso" AS "isManaging"
           FROM "Project" p
           WHERE p."deletedAt" IS NULL AND p."_id" IN (
             SELECT m."projectId" FROM "TeamMember" m
             WHERE m."userId" = $1 AND m."deletedAt" IS NULL)
           ORDER BY p."_id""#,
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    let mut managing = Vec::new();
    let mut others = 0usize;
    for row in &rows {
        let id: Uuid = row.try_get("_id")?;
        let is_managing: Option<bool> = row.try_get("isManaging")?;
        if is_managing.unwrap_or(false) {
            managing.push(id);
        } else {
            others += 1;
        }
    }
    Ok(if !managing.is_empty() && others == 0 {
        Management::Projects(managing)
    } else {
        Management::NotManaged
    })
}

/// The names of the providers that sign them in (`getSignInManagement`'s
/// `ssoProviderNames`): the server's own while it requires SSO, else their projects', each
/// once. A courtesy: a list that cannot be read is logged and left empty.
async fn read_provider_names(deps: &ExecutorDeps, management: &Management) -> Vec<String> {
    let store = identity_store(deps);
    let names = match management {
        Management::NotManaged => Ok(Vec::new()),
        Management::Server => instance_wide_sso_provider_names(store.as_ref()).await,
        Management::Projects(projects) => {
            read_project_provider_names(store.as_ref(), projects).await
        }
    };
    match names {
        Ok(names) => read_names(&names),
        Err(error) => {
            tracing::error!(
                %error,
                "Could not read the SSO providers for a person's email saying their sign-in settings were cleared; it names none."
            );
            Vec::new()
        }
    }
}

/// The providers of these projects, each name once, from as many projects as it takes to
/// name the most a profile names (`readProjectProviderNames`).
async fn read_project_provider_names(
    store: &dyn IdentityStore,
    projects: &[Uuid],
) -> Result<Vec<String>, ou_auth::AuthError> {
    let mut names: Vec<String> = Vec::new();
    for project in projects.iter().take(MAX_MANAGING_PROJECTS_READ) {
        for name in project_sso_provider_names(store, &project.to_string()).await? {
            let key = name.trim().to_lowercase();
            if !key.is_empty() && !names.iter().any(|seen| seen.trim().to_lowercase() == key) {
                names.push(name);
            }
        }
        if names.len() >= MAX_SSO_PROVIDER_NAMES {
            break;
        }
    }
    Ok(names)
}

/// The identity store the providers are read from.
fn identity_store(deps: &ExecutorDeps) -> Arc<dyn IdentityStore> {
    let protocol = if deps
        .env
        .get_non_empty("HTTP_PROTOCOL")
        .is_some_and(|protocol| protocol.trim().eq_ignore_ascii_case("https"))
    {
        HttpProtocol::Https
    } else {
        HttpProtocol::Http
    };
    let config = AuthConfig::new(
        deps.env.get_non_empty("HOST").unwrap_or_default(),
        protocol,
        deps.env
            .get_non_empty("ENCRYPTION_SECRET")
            .unwrap_or_default(),
    );
    Arc::new(PgIdentityStore::new(deps.pool.clone(), &config))
}

/// Providers' names as the profile reads them (`readProviderNames`): trimmed and cut to
/// length, each once, none empty, at most [`MAX_SSO_PROVIDER_NAMES`].
fn read_names(names: &[String]) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for name in names {
        let name: String = name
            .trim()
            .chars()
            .take(MAX_SSO_PROVIDER_NAME_LENGTH)
            .collect();
        if name.is_empty()
            || kept
                .iter()
                .any(|seen| seen.to_lowercase() == name.to_lowercase())
        {
            continue;
        }
        kept.push(name);
        if kept.len() >= MAX_SSO_PROVIDER_NAMES {
            break;
        }
    }
    kept
}

/// The providers' names as the email's row lists them (`getSsoProviderNamesForEmail`):
/// trimmed, each once, none empty, at most [`MAX_EMAIL_SSO_PROVIDER_NAMES`], set apart with
/// a dot. "" for none: the row is left out.
pub fn sso_provider_names_for_email(names: &[String]) -> String {
    let mut kept: Vec<&str> = Vec::new();
    for name in names {
        let trimmed = name.trim();
        if trimmed.is_empty()
            || kept
                .iter()
                .any(|seen| seen.to_lowercase() == trimmed.to_lowercase())
        {
            continue;
        }
        kept.push(trimmed);
        if kept.len() >= MAX_EMAIL_SSO_PROVIDER_NAMES {
            break;
        }
    }
    kept.join(SSO_PROVIDER_NAME_SEPARATOR)
}

/// What the email's template is handed (`SignInSettingsClearedEmailData`).
#[derive(Debug, Clone, Copy)]
pub struct EmailWords<'a> {
    /// Whether an owner of a project cleared them, rather than a server admin.
    pub is_cleared_by_project_owner: bool,
    /// The project's name, as it is now: "" for one deleted since.
    pub project_name: Option<&'a str>,
    /// What was removed.
    pub cleared: LocalSignInSettings,
    /// How they sign in now.
    pub sign_in: &'a SignInNow,
    /// When, already written for the reader.
    pub cleared_at: &'a str,
    /// The product's name.
    pub product_name: &'a str,
    /// Where the buttons go.
    pub sign_in_url: &'a str,
    /// The single sign-on page.
    pub sso_sign_in_url: &'a str,
    /// Forgot password?.
    pub forgot_password_url: &'a str,
}

/// The template's variables (`getSignInSettingsClearedEmailVariables`): a row only for what
/// the person had, and a flag "true" or left out, as the template's `{{#if}}` reads it;
/// counts written out for its plural sentences.
pub fn email_variables(words: &EmailWords<'_>) -> Map<String, Value> {
    let mut vars = Map::new();
    let mut set = |name: &str, value: &str| {
        vars.insert(name.to_string(), Value::String(value.to_string()));
    };
    set("productName", words.product_name);
    set("clearedAt", words.cleared_at);
    set("signInUrl", words.sign_in_url);
    // A project's owner is never called a server admin, and a project whose name cannot
    // be read is named nowhere.
    if words.is_cleared_by_project_owner {
        set("clearedByProjectOwner", "true");
        if let Some(name) = words.project_name.map(str::trim).filter(|n| !n.is_empty()) {
            set("projectName", name);
        }
    } else {
        set("clearedByServerAdmin", "true");
    }
    let cleared = words.cleared;
    if cleared.has_password {
        set("removedPassword", "true");
    } else if cleared.has_password_reset_link {
        // A reset link with no password beside it: its row names it alone.
        set("removedPasswordResetLink", "true");
    }
    if cleared.passkey_and_security_key_count > 0 {
        set(
            "removedPasskeyCount",
            &cleared.passkey_and_security_key_count.to_string(),
        );
    }
    if cleared.authenticator_app_count > 0 {
        set(
            "removedAuthenticatorAppCount",
            &cleared.authenticator_app_count.to_string(),
        );
    }
    if cleared.backup_code_count > 0 {
        set(
            "removedBackupCodeCount",
            &cleared.backup_code_count.to_string(),
        );
    }
    if cleared.is_two_factor_auth_enabled {
        set("turnedOffTwoFactorAuth", "true");
    }
    match words.sign_in {
        SignInNow::SingleSignOn { provider_names } => {
            set("signsInWithSso", "true");
            set("ssoSignInUrl", words.sso_sign_in_url);
            let providers = sso_provider_names_for_email(provider_names);
            if !providers.is_empty() {
                set("ssoProviderNames", &providers);
            }
        }
        SignInNow::ForgotPassword => {
            set("setsNewPassword", "true");
            set("forgotPasswordUrl", words.forgot_password_url);
        }
        SignInNow::Unknown => {
            set("signInWayUnknown", "true");
            set("forgotPasswordUrl", words.forgot_password_url);
        }
    }
    vars
}

/// Whether `text` is a UUID as `ObjectID.isValidUUID` reads one: 8, 4, 4, 4 and 12
/// hexadecimal digits, joined by hyphens, either case.
fn is_uuid(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(group, len)| group.len() == len && group.bytes().all(|b| b.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn email(cleared_by: SignInSettingsClearedBy) -> SignInSettingsClearedEmail {
        SignInSettingsClearedEmail {
            user_id: Uuid::from_u128(0x0f00_0000_0000_4000_8000_0000_0000_00a1),
            cleared_by,
            cleared_at: Utc
                .with_ymd_and_hms(2026, 12, 4, 10, 15, 0)
                .single()
                .unwrap_or_default(),
            cleared: LocalSignInSettings {
                has_password: true,
                has_password_reset_link: false,
                is_two_factor_auth_enabled: true,
                authenticator_app_count: 1,
                passkey_and_security_key_count: 2,
                backup_code_count: 8,
            },
        }
    }

    #[test]
    fn a_job_carries_what_node_s_job_carries_and_reads_back() {
        let owner = SignInSettingsClearedBy::ProjectOwner {
            project_id: Uuid::from_u128(0x0f00_0000_0000_4000_8000_0000_0000_00b1),
        };
        let job = email(owner);
        assert_eq!(
            job.to_job_data(),
            json!({
                "userId": "0f000000-0000-4000-8000-0000000000a1",
                "clearedBy": "ProjectOwner",
                "projectId": "0f000000-0000-4000-8000-0000000000b1",
                "clearedAt": "2026-12-04T10:15:00.000Z",
                "cleared": {
                    "hasPassword": true,
                    "hasPasswordResetLink": false,
                    "isTwoFactorAuthEnabled": true,
                    "authenticatorAppCount": 1,
                    "passkeyAndSecurityKeyCount": 2,
                    "backupCodeCount": 8,
                },
            })
        );
        assert_eq!(
            SignInSettingsClearedEmail::read_job_data(&job.to_job_data()),
            Some(job)
        );
        // A server admin's names no project.
        let admin = email(SignInSettingsClearedBy::ServerAdmin);
        assert!(admin.to_job_data().get("projectId").is_none());
        // A job that names nobody, or names them wrongly, is never sent.
        for broken in [
            json!(null),
            json!([]),
            json!({ "userId": "not-an-id", "clearedBy": "ServerAdmin", "clearedAt": "2026-12-04T10:15:00.000Z", "cleared": admin.cleared.to_json() }),
            json!({ "userId": "0f000000-0000-4000-8000-0000000000a1", "clearedBy": "ProjectOwner", "clearedAt": "2026-12-04T10:15:00.000Z", "cleared": admin.cleared.to_json() }),
            json!({ "userId": "0f000000-0000-4000-8000-0000000000a1", "clearedBy": "Someone", "clearedAt": "2026-12-04T10:15:00.000Z", "cleared": admin.cleared.to_json() }),
            json!({ "userId": "0f000000-0000-4000-8000-0000000000a1", "clearedBy": "ServerAdmin", "clearedAt": "yesterday", "cleared": admin.cleared.to_json() }),
            json!({ "userId": "0f000000-0000-4000-8000-0000000000a1", "clearedBy": "ServerAdmin", "clearedAt": "2026-12-04T10:15:00.000Z", "cleared": { "hasPassword": "yes" } }),
        ] {
            assert_eq!(
                SignInSettingsClearedEmail::read_job_data(&broken),
                None,
                "{broken}"
            );
        }
    }

    // Node's `getEmailKey` for the same emails (its code at 9d77202ce4e, run in Node).
    #[test]
    fn an_email_s_key_is_node_s() {
        let admin = email(SignInSettingsClearedBy::ServerAdmin);
        assert_eq!(
            admin.email_key(),
            "0f000000-0000-4000-8000-0000000000a1-ef6e9fbf06e6cee76cd42be20d4cecab"
        );
        let owner = email(SignInSettingsClearedBy::ProjectOwner {
            project_id: Uuid::from_u128(0x0f00_0000_0000_4000_8000_0000_0000_00b1),
        });
        assert_eq!(
            owner.email_key(),
            "0f000000-0000-4000-8000-0000000000a1-8634395cf9ca141a617fe55078d15e97"
        );
        assert_eq!(
            owner.job_id(),
            format!("SignInSettingsCleared:SendEmail-{}", owner.email_key())
        );
        // When is no part of it: two clears that read the same thing are one email.
        let later = SignInSettingsClearedEmail {
            cleared_at: admin.cleared_at + chrono::Duration::minutes(3),
            ..admin
        };
        assert_eq!(later.email_key(), admin.email_key());
    }

    #[test]
    fn the_email_s_variables_are_node_s() {
        let sso = SignInNow::SingleSignOn {
            provider_names: vec![
                " Okta ".to_string(),
                "okta".to_string(),
                String::new(),
                "Azure AD".to_string(),
            ],
        };
        let words = EmailWords {
            is_cleared_by_project_owner: true,
            project_name: Some(" Acme "),
            cleared: email(SignInSettingsClearedBy::ServerAdmin).cleared,
            sign_in: &sso,
            cleared_at: "Dec 4, 2026, 10:15 AM UTC",
            product_name: "OneUptime",
            sign_in_url: "https://status.example.com/accounts/login",
            sso_sign_in_url: "https://status.example.com/accounts/sso",
            forgot_password_url: "https://status.example.com/accounts/forgot-password",
        };
        assert_eq!(
            Value::Object(email_variables(&words)),
            json!({
                "productName": "OneUptime",
                "clearedAt": "Dec 4, 2026, 10:15 AM UTC",
                "signInUrl": "https://status.example.com/accounts/login",
                "clearedByProjectOwner": "true",
                "projectName": "Acme",
                "removedPassword": "true",
                "removedPasskeyCount": "2",
                "removedAuthenticatorAppCount": "1",
                "removedBackupCodeCount": "8",
                "turnedOffTwoFactorAuth": "true",
                "signsInWithSso": "true",
                "ssoSignInUrl": "https://status.example.com/accounts/sso",
                "ssoProviderNames": "Okta \u{b7} Azure AD",
            })
        );
        // A server admin's clear, of a reset link alone, read without its rule.
        let unknown = SignInNow::Unknown;
        let only_link = LocalSignInSettings {
            has_password_reset_link: true,
            ..LocalSignInSettings::default()
        };
        let vars = email_variables(&EmailWords {
            is_cleared_by_project_owner: false,
            project_name: None,
            cleared: only_link,
            sign_in: &unknown,
            ..words
        });
        assert_eq!(vars["clearedByServerAdmin"], "true");
        assert_eq!(vars["removedPasswordResetLink"], "true");
        assert_eq!(vars["signInWayUnknown"], "true");
        assert_eq!(
            vars["forgotPasswordUrl"],
            "https://status.example.com/accounts/forgot-password"
        );
        for absent in [
            "clearedByProjectOwner",
            "projectName",
            "removedPassword",
            "removedPasskeyCount",
            "turnedOffTwoFactorAuth",
            "signsInWithSso",
            "setsNewPassword",
        ] {
            assert!(vars.get(absent).is_none(), "{absent}");
        }
        // A project deleted since the clear is named nowhere.
        let forgot = SignInNow::ForgotPassword;
        let vars = email_variables(&EmailWords {
            project_name: Some(""),
            sign_in: &forgot,
            ..words
        });
        assert_eq!(vars["clearedByProjectOwner"], "true");
        assert!(vars.get("projectName").is_none());
        assert_eq!(vars["setsNewPassword"], "true");
    }

    #[test]
    fn a_saved_setting_is_read_as_node_reads_it() {
        let read = LocalSignInSettings::read(&json!({
            "hasPassword": false,
            "isTwoFactorAuthEnabled": false,
            "authenticatorAppCount": 0,
            "passkeyAndSecurityKeyCount": 0,
            "backupCodeCount": 3,
        }));
        assert_eq!(
            read,
            Some(LocalSignInSettings {
                backup_code_count: 3,
                ..LocalSignInSettings::default()
            })
        );
        assert!(read.is_some_and(|settings| settings.has_any()));
        assert!(!LocalSignInSettings::default().has_any());
        assert_eq!(
            LocalSignInSettings::read(&json!({
                "hasPassword": true,
                "hasPasswordResetLink": "no",
                "isTwoFactorAuthEnabled": false,
                "authenticatorAppCount": 0,
                "passkeyAndSecurityKeyCount": 0,
                "backupCodeCount": 0,
            })),
            None
        );
        assert_eq!(
            sso_provider_names_for_email(&(0..12).map(|n| format!("P{n}")).collect::<Vec<_>>()),
            (0..10)
                .map(|n| format!("P{n}"))
                .collect::<Vec<_>>()
                .join(" \u{b7} ")
        );
    }

    /// A cache that is away, as Valkey is during an outage.
    #[derive(Debug)]
    struct Away;

    #[async_trait::async_trait]
    impl ou_cache::CacheBackend for Away {
        async fn get(&self, _key: &str) -> Result<Option<String>, ou_cache::CacheError> {
            Err(ou_cache::CacheError::Away("not connected".to_string()))
        }
        async fn set(
            &self,
            _key: &str,
            _value: String,
            _ttl: Duration,
        ) -> Result<(), ou_cache::CacheError> {
            Err(ou_cache::CacheError::Away("not connected".to_string()))
        }
        async fn delete(&self, _key: &str) -> Result<(), ou_cache::CacheError> {
            Err(ou_cache::CacheError::Away("not connected".to_string()))
        }
    }

    /// Its attempts would be over after a quarter of an hour, and the email lost.
    #[tokio::test]
    async fn the_email_waits_for_valkey_without_using_up_an_attempt(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Nothing is read of the database before.
        let pool = PgPool::connect_lazy("postgres://127.0.0.1:1/none")?;
        let service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let deps = ExecutorDeps::new(pool, service, Arc::new(Away));
        let ctx = WorkerJobContext::new(
            SIGN_IN_SETTINGS_CLEARED_EMAIL_JOB,
            QueueName::Worker,
            email(SignInSettingsClearedBy::ServerAdmin).to_job_data(),
            crate::execution::JobDeadline::none(),
        );
        let sent = send_sign_in_settings_cleared_email(&deps, &ctx).await;
        assert!(
            matches!(sent, Err(HandlerError::NotItsTurn { .. })),
            "{sent:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn live_pg_notify_and_send_sign_in_settings_cleared_email_cover_all_flows(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let queue = PgJobQueue::new(pool.clone());
        queue.ensure_schema().await?;

        let pg_service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let cache: Arc<dyn ou_cache::CacheBackend> =
            Arc::new(ou_cache::LocalCacheBackend::new(128));
        let (mail_service, _sent) = crate::test_helpers::capture_mail_service(&pool, false);
        let env = Arc::new(ou_config::EnvSource::from_pairs([
            ("HOST", "status.example.com"),
            ("HTTP_PROTOCOL", "https"),
            ("ENCRYPTION_SECRET", "test-secret"),
        ]));
        let deps = ExecutorDeps::new(pool.clone(), Arc::clone(&pg_service), Arc::clone(&cache))
            .with_env(env)
            .with_mail_service(mail_service);

        let project_id = Uuid::new_v4();
        let member_id = Uuid::new_v4();
        let master_id = Uuid::new_v4();
        let team_id = Uuid::new_v4();
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "Project",
            json!({
                "_id": project_id,
                "name": "Acme Corp",
                "slug": "acme-corp",
                "requireSsoForLogin": true,
                "manageSignInWithSso": true,
            }),
        )
        .await?;
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "User",
            json!({
                "_id": member_id,
                "email": "alice@acme.test",
                "name": "Alice",
                "slug": "alice-acme",
                "timezone": "America/New_York",
                "clockFormat": "12-hour",
                "language": "de",
                "isMasterAdmin": false,
            }),
        )
        .await?;
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "User",
            json!({
                "_id": master_id,
                "email": "boss@acme.test",
                "name": "Boss",
                "slug": "boss-acme",
                "isMasterAdmin": true,
            }),
        )
        .await?;
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "Team",
            json!({ "_id": team_id, "projectId": project_id, "name": "Ops", "slug": "ops" }),
        )
        .await?;
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "TeamMember",
            json!({
                "_id": Uuid::new_v4(),
                "projectId": project_id,
                "teamId": team_id,
                "userId": member_id,
                "hasAcceptedInvitation": true,
            }),
        )
        .await?;
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "ProjectSSO",
            json!({
                "_id": Uuid::new_v4(),
                "projectId": project_id,
                "name": "Okta SSO",
                "description": "Okta SSO",
                "signOnURL": "https://okta.example.com/sso",
                "issuerURL": "https://okta.example.com",
                "publicCertificate": "cert",
                "signatureMethod": "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256",
                "digestMethod": "http://www.w3.org/2001/04/xmlenc#sha256",
                "isEnabled": true,
            }),
        )
        .await?;

        // 1. notify() skips empty-cleared emails and queues non-empty ones with idempotency key.
        let empty_job = SignInSettingsClearedEmail {
            user_id: member_id,
            cleared_by: SignInSettingsClearedBy::ServerAdmin,
            cleared_at: Utc::now(),
            cleared: LocalSignInSettings::default(),
        };
        notify(&pool, &[empty_job]).await;
        let owner_job = SignInSettingsClearedEmail {
            user_id: member_id,
            cleared_by: SignInSettingsClearedBy::ProjectOwner { project_id },
            cleared_at: Utc::now(),
            cleared: LocalSignInSettings {
                has_password: true,
                ..LocalSignInSettings::default()
            },
        };
        notify(&pool, &[owner_job]).await;
        let queued: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ou_jobs""#)
            .fetch_one(&pool)
            .await?;
        assert_eq!(queued, 1);

        // 2. read_sign_in_now: Project SSO for member, ForgotPassword for master admin, Server SSO when GlobalConfig requires it!
        assert!(matches!(
            read_sign_in_now(&deps, member_id).await,
            SignInNow::SingleSignOn { .. }
        ));
        assert_eq!(
            read_sign_in_now(&deps, master_id).await,
            SignInNow::ForgotPassword
        );
        assert_eq!(
            read_sign_in_now(&deps, Uuid::new_v4()).await,
            SignInNow::Unknown
        );
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "version", "requireSsoForLogin", "createdAt", "updatedAt")
               VALUES ($1, 1, TRUE, NOW(), NOW())
               ON CONFLICT ("_id") DO UPDATE SET "requireSsoForLogin" = TRUE"#,
        )
        .bind(Uuid::nil())
        .execute(&pool)
        .await?;
        assert!(matches!(
            read_sign_in_now(&deps, member_id).await,
            SignInNow::SingleSignOn { .. }
        ));

        // 3. send_sign_in_settings_cleared_email: invalid payload -> Ok(0); empty cleared -> Ok(0);
        // missing user -> Ok(0); valid user -> Sent (Ok(1)) + cached dedupe -> Ok(0)!
        let mk_ctx = |payload: Value| {
            WorkerJobContext::new(
                SIGN_IN_SETTINGS_CLEARED_EMAIL_JOB,
                QueueName::Worker,
                payload,
                crate::execution::JobDeadline::none(),
            )
        };
        assert_eq!(
            send_sign_in_settings_cleared_email(&deps, &mk_ctx(json!({ "bad": true }))).await?,
            0
        );
        assert_eq!(
            send_sign_in_settings_cleared_email(
                &deps,
                &mk_ctx(json!({ "data": empty_job.to_job_data() }))
            )
            .await?,
            0
        );
        let nobody_job = SignInSettingsClearedEmail {
            user_id: Uuid::new_v4(),
            ..owner_job
        };
        assert_eq!(
            send_sign_in_settings_cleared_email(
                &deps,
                &mk_ctx(json!({ "data": nobody_job.to_job_data() }))
            )
            .await?,
            0
        );
        assert_eq!(
            send_sign_in_settings_cleared_email(
                &deps,
                &mk_ctx(json!({ "data": owner_job.to_job_data() }))
            )
            .await?,
            1
        );
        // Second call hits cache dedupe!
        assert_eq!(
            send_sign_in_settings_cleared_email(
                &deps,
                &mk_ctx(json!({ "data": owner_job.to_job_data() }))
            )
            .await?,
            0
        );

        // 4. Mail service unconfigured -> NotSent -> Err on final attempt.
        let no_mail_deps = ExecutorDeps::new(
            pool.clone(),
            pg_service,
            Arc::new(ou_cache::LocalCacheBackend::new(64)),
        );
        let master_job = SignInSettingsClearedEmail {
            user_id: master_id,
            cleared_by: SignInSettingsClearedBy::ServerAdmin,
            cleared_at: Utc::now(),
            cleared: owner_job.cleared,
        };
        let mut final_ctx = mk_ctx(json!({ "data": master_job.to_job_data() }));
        final_ctx.attempt = 6;
        final_ctx.max_attempts = 6;
        assert!(
            send_sign_in_settings_cleared_email(&no_mail_deps, &final_ctx)
                .await
                .is_err()
        );

        // read_names truncation and dedupe.
        let long = "X".repeat(150);
        let kept = read_names(&[
            long,
            "  ".to_string(),
            "Alpha".to_string(),
            "alpha".to_string(),
        ]);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].len(), MAX_SSO_PROVIDER_NAME_LENGTH);
        Ok(())
    }
}
