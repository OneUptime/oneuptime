//! The server setup checklist (`GET /global-config/setup-checklist`), read
//! from what the server is, as the Node release read it
//! (`ServerSetupChecklist.readFacts` and `ServerSetupChecklistUtil.evaluate`,
//! #6824): what a new self-hosted server needs, in the order it matters, and
//! where each check stands.
//!
//! - required: email, HTTPS, who can sign up;
//! - recommended: two-factor authentication for every master admin (#12782),
//!   SMS and calls, a global probe that reports, backups, update checks,
//!   outage notifications that reach someone (#12787);
//! - optional: a global Runner that heartbeats, while there is one (#12963),
//!   browser push, the Slack and Microsoft Teams apps (#12944), an LLM
//!   provider, single sign-on.
//!
//! Each is worked out from the server's state on every read. The only things
//! stored for it are what master admins chose (`GlobalConfig.serverSetupChoices`:
//! that the server does without something, that it is backed up some way the
//! server cannot see, and each admin's "Hide" of the card) and the last run of
//! `npm run backup`. A fact that could not be read is taken as none, and named
//! in the answer's `unreadable` (#12759), so OneUptime Health says the
//! checklist was not all read.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_admin::own_work::{read_global_runners, GlobalRunner, RUNNER_ALIVE_WINDOW};
use ou_admin::receiving_history::read_receiving_history;
use ou_admin::server_setup::ServerSetupSource;
use ou_admin::server_setup_backups::{
    evaluate_backups, read_backup_schedule, read_backup_script_run, read_last_backup,
    read_restore_drills, restore_checks_json, with_restore_checks, BackupFacts, BackupsCheck,
    BackupsStatus, BACKUPS_FEATURE,
};
use ou_admin::tls_certificates::{check_served_certificate, ServedCertificateState};
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_notifications::workspace_app_health::{
    summarize, workspace_app_statuses, WorkspaceAppState, WorkspaceAppStatus,
};
use ou_workers::executors::server_alert_test::ServerAlertTests;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::files_settings::{server_channel_statuses, ServerChannelStatuses};
use crate::state::{BrowserPushKeys, CoreDomainConfig, CoreDomainState, CoreStore};
use crate::DomainError;

/// How many master admins without two-factor authentication the check names
/// at most: master admins are few (`MASTER_ADMINS_NAMED_LIMIT`).
pub const MASTER_ADMINS_NAMED_LIMIT: usize = 50;

/// The longest email a check row carries (`User.email`).
const EMAIL_LIMIT: usize = 100;

/// A check's tier (`ServerSetupCheckTier`).
const REQUIRED: &str = "required";
const RECOMMENDED: &str = "recommended";
const OPTIONAL: &str = "optional";

/// What an admin can choose for a check (`ServerSetupChoiceKind`).
const SKIPPED: &str = "skipped";
const CONFIRMED: &str = "confirmed";

/// Every check, in the order it matters (`SERVER_SETUP_CHECKS`): its tier,
/// and the choice an admin may make instead of the server's own answer.
const SERVER_SETUP_CHECKS: [(&str, &str, Option<&str>); 14] = [
    ("email", REQUIRED, None),
    ("https", REQUIRED, None),
    ("signups", REQUIRED, Some(SKIPPED)),
    ("master-admin-two-factor", RECOMMENDED, None),
    ("sms-and-calls", RECOMMENDED, Some(SKIPPED)),
    ("probes", RECOMMENDED, Some(SKIPPED)),
    ("backups", RECOMMENDED, Some(CONFIRMED)),
    ("update-checks", RECOMMENDED, Some(SKIPPED)),
    ("outage-notifications", RECOMMENDED, Some(SKIPPED)),
    ("global-runners", OPTIONAL, None),
    ("browser-push", OPTIONAL, None),
    ("slack-and-microsoft-teams", OPTIONAL, None),
    ("ai-provider", OPTIONAL, None),
    ("single-sign-on", OPTIONAL, None),
];

/// The choice an admin may make for `check_id`: `Some(None)` for a check the
/// catalogue offers none, `None` for no check of it.
pub(crate) fn allowed_setup_choice(check_id: &str) -> Option<Option<&'static str>> {
    SERVER_SETUP_CHECKS
        .iter()
        .find(|(id, _, _)| *id == check_id)
        .map(|(_, _, choice)| *choice)
}

/// A check's tier.
fn tier_of(check_id: &str) -> &'static str {
    SERVER_SETUP_CHECKS
        .iter()
        .find(|(id, _, _)| *id == check_id)
        .map_or(OPTIONAL, |(_, tier, _)| *tier)
}

/// Whether a status finishes its check (`FINISHED_SERVER_SETUP_STATUSES`).
fn is_finished(status: &str) -> bool {
    matches!(status, "done" | "skipped" | "confirmed")
}

/// A date as it was stored, as an ISO date with milliseconds, or `None` when
/// it is not one (`readDate`).
fn read_date(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    DateTime::parse_from_rfc3339(text.trim()).ok().map(|at| {
        at.with_timezone(&Utc)
            .to_rfc3339_opts(SecondsFormat::Millis, true)
    })
}

/// A stored text, trimmed and cut to `limit` characters, or `None` when it
/// says nothing (`readText`).
fn read_text(value: Option<&Value>, limit: usize) -> Option<String> {
    let text = value?.as_str()?.trim();
    (!text.is_empty()).then(|| text.chars().take(limit).collect())
}

/// What master admins chose, read whole (`ServerSetupChecklistUtil.readChoices`):
/// each check's choice, only when it is the one the catalogue allows for it
/// and it is dated, and each admin's "Hide", with the required checks open
/// when they hid the card.
#[derive(Debug, Default)]
struct Choices {
    choices: BTreeMap<String, Value>,
    hidden_by: BTreeMap<String, Vec<String>>,
}

impl Choices {
    fn read(stored: Option<&Value>) -> Self {
        let mut read = Self::default();
        let Some(stored) = stored.and_then(Value::as_object) else {
            return read;
        };
        if let Some(choices) = stored.get("choices").and_then(Value::as_object) {
            for (id, choice) in choices {
                let Some(choice) = choice.as_object() else {
                    continue;
                };
                let (Some(Some(allowed)), Some(at)) =
                    (allowed_setup_choice(id), read_date(choice.get("at")))
                else {
                    continue;
                };
                if choice.get("kind").and_then(Value::as_str) != Some(allowed) {
                    continue;
                }
                read.choices.insert(
                    id.clone(),
                    json!({
                        "kind": allowed,
                        "at": at,
                        "byUserId": read_text(choice.get("byUserId"), 100),
                    }),
                );
            }
        }
        if let Some(hidden_by) = stored.get("hiddenBy").and_then(Value::as_object) {
            for (user_id, hidden) in hidden_by {
                let Some(hidden) = hidden.as_object() else {
                    continue;
                };
                if read_date(hidden.get("at")).is_none() {
                    continue;
                }
                let open_required = hidden
                    .get("openRequired")
                    .and_then(Value::as_array)
                    .map(|ids| {
                        ids.iter()
                            .filter_map(Value::as_str)
                            .filter(|id| allowed_setup_choice(id).is_some())
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                read.hidden_by.insert(user_id.clone(), open_required);
            }
        }
        read
    }

    /// The stored choice of a check.
    fn of(&self, id: &str) -> Option<&Value> {
        self.choices.get(id)
    }

    /// Whether the card stays hidden for an admin (`isHiddenFor`): they hid
    /// it, and every required check open now was open then.
    fn is_hidden_for(&self, user_id: Option<&str>, open_required: &[String]) -> bool {
        let Some(saved) = user_id.and_then(|user_id| self.hidden_by.get(user_id)) else {
            return false;
        };
        open_required.iter().all(|id| saved.contains(id))
    }
}

/// What a check says beside its status (`ServerSetupChecklistUtil.result`'s
/// data).
struct CheckAnswer {
    time: Value,
    sent_through: Option<String>,
    reason: Option<String>,
    /// The reason in words, for the page to say it in its reader's language, where it has them.
    reason_words: Option<Value>,
    is_undelivered: bool,
    is_credentials_refused: bool,
    channels: Vec<Value>,
    tests: Vec<&'static str>,
    /// What else the check says: a setting that leaves it as it stands.
    notes: Vec<String>,
    /// False when the check's choice would change nothing now: SMS and calls
    /// once one of them is set up, backups once the server has made one.
    is_choice_applicable: bool,
}

impl Default for CheckAnswer {
    fn default() -> Self {
        Self {
            time: Value::Null,
            sent_through: None,
            reason: None,
            reason_words: None,
            is_undelivered: false,
            is_credentials_refused: false,
            channels: Vec::new(),
            tests: Vec::new(),
            notes: Vec::new(),
            is_choice_applicable: true,
        }
    }
}

/// The time a failing channel's check says (`getFailingTime`): since when it
/// fails - or, while it fails because its credentials were refused, when they
/// were checked (#12949).
fn failing_time(channel: &Value) -> Value {
    match channel
        .get("credentialsCheckedAt")
        .filter(|at| at.is_string())
    {
        Some(checked_at) if channel["isCredentialsRefused"] == json!(true) => checked_at.clone(),
        _ => channel["failingSince"].clone(),
    }
}

/// A channel's status with what takes it, as a check's `channels` hold it.
fn with_sent_through(channel: &Value, sent_through: Option<&str>) -> Value {
    let mut channel = channel.clone();
    if let Some(entry) = channel.as_object_mut() {
        entry.insert("sentThrough".to_string(), json!(sent_through));
    }
    channel
}

/// A check's status from where one of the server's channels stands
/// (`ServerSetupChecklistUtil.channelStatus`).
fn channel_check_status(channel: &Value) -> &'static str {
    match channel["state"].as_str() {
        Some("not-set-up") => "not-set-up",
        Some("untested") => "untested",
        Some("failing") => "failing",
        _ => "done",
    }
}

/// The email check (`evaluateEmail`): where the server's email stands, with
/// since when it fails or when it last worked, what takes it, and why it fails
/// or what its settings miss.
fn email_check(email: &Value, sent_through: Option<&str>) -> (&'static str, CheckAnswer) {
    let status = channel_check_status(email);
    let text = |key: &str| email[key].as_str().map(str::to_string);
    let check = CheckAnswer {
        time: if status == "failing" {
            failing_time(email)
        } else {
            email["lastWorkedAt"].clone()
        },
        sent_through: sent_through.map(str::to_string),
        reason: match status {
            "failing" => text("lastFailure"),
            "not-set-up" => text("setUpProblem"),
            _ => None,
        },
        reason_words: email.get("setUpProblemWords").cloned(),
        is_credentials_refused: email["isCredentialsRefused"] == json!(true),
        channels: vec![with_sent_through(email, sent_through)],
        tests: if status == "not-set-up" {
            Vec::new()
        } else {
            vec!["email"]
        },
        ..CheckAnswer::default()
    };
    (status, check)
}

/// SMS and calls, as one check (`evaluateSmsAndCalls`): each that is set up
/// has to have worked since its settings were saved. Failing wins, then
/// untested. Nothing set up is open - unless an admin chose to do without
/// them, which applies only while nothing is.
fn sms_and_calls_check(
    sms: &Value,
    call: &Value,
    sent_through: (&str, &str),
    is_skipped: bool,
    notes: &[String],
) -> (&'static str, CheckAnswer) {
    // What is wrong with the call voice's settings (#11064, #11462): said
    // beside SMS and calls whatever they stand at.
    let notes: Vec<String> = notes
        .iter()
        .filter(|note| !note.is_empty())
        .cloned()
        .collect();
    let channels = vec![
        with_sent_through(sms, Some(sent_through.0)),
        with_sent_through(call, Some(sent_through.1)),
    ];
    let set_up: Vec<&Value> = channels
        .iter()
        .filter(|channel| channel["state"] != json!("not-set-up"))
        .collect();
    let tests: Vec<&'static str> = set_up
        .iter()
        .map(|channel| {
            if channel["channel"] == json!("sms") {
                "sms"
            } else {
                "call"
            }
        })
        .collect();
    if set_up.is_empty() {
        let status = if is_skipped { "skipped" } else { "not-set-up" };
        return (
            status,
            CheckAnswer {
                channels,
                notes,
                ..CheckAnswer::default()
            },
        );
    }
    if let Some(first) = set_up
        .iter()
        .find(|channel| channel["state"] == json!("failing"))
    {
        let check = CheckAnswer {
            time: failing_time(first),
            sent_through: first["sentThrough"].as_str().map(str::to_string),
            reason: first["lastFailure"].as_str().map(str::to_string),
            is_undelivered: first["isUndelivered"] == json!(true),
            is_credentials_refused: first["isCredentialsRefused"] == json!(true),
            channels: channels.clone(),
            tests,
            notes,
            is_choice_applicable: false,
            ..CheckAnswer::default()
        };
        return ("failing", check);
    }
    let is_untested = set_up
        .iter()
        .any(|channel| channel["state"] == json!("untested"));
    (
        if is_untested { "untested" } else { "done" },
        CheckAnswer {
            channels: channels.clone(),
            tests,
            notes,
            is_choice_applicable: false,
            ..CheckAnswer::default()
        },
    )
}

/// The Slack and Microsoft Teams check (`evaluateWorkspaceApps`): not set
/// up while neither app is; failing while either is refused, or set up in
/// part, since the first failure began; done once each that is set up has
/// worked with the settings it runs with, and not checked yet until then.
/// Optional: it never brings the Dashboard's card back.
fn workspace_apps_check(apps: &[WorkspaceAppStatus]) -> (&'static str, CheckAnswer) {
    let summary = summarize(apps);
    let status = match summary.state {
        WorkspaceAppState::NotSetUp => "not-set-up",
        WorkspaceAppState::Untested => "untested",
        WorkspaceAppState::Failing => "failing",
        WorkspaceAppState::Working => "done",
    };
    (
        status,
        CheckAnswer {
            time: summary.time.map_or(Value::Null, Value::String),
            ..CheckAnswer::default()
        },
    )
}

/// The global probes, and how many of them report (`ServerGlobalProbesStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GlobalProbesStatus {
    /// Every global probe.
    pub total: i64,
    /// Those connected now.
    pub reporting: i64,
}

impl GlobalProbesStatus {
    /// As the sending status and the checklist answer it.
    pub fn to_json(self) -> Value {
        json!({ "total": self.total, "reporting": self.reporting })
    }
}

/// The global probes (`ServerSendingStatus.getGlobalProbesStatus`): how many
/// there are, and how many are connected; `None` while there is none.
pub async fn read_global_probes(pool: &PgPool) -> Result<Option<GlobalProbesStatus>, sqlx::Error> {
    let (total, reporting): (i64, i64) = sqlx::query_as(
        r#"SELECT COUNT(*),
                  COUNT(*) FILTER (WHERE "connectionStatus" = 'connected')
           FROM "Probe" WHERE "isGlobalProbe" = TRUE AND "deletedAt" IS NULL"#,
    )
    .fetch_one(pool)
    .await?;
    Ok((total > 0).then_some(GlobalProbesStatus { total, reporting }))
}

/// The emails of the master admins without two-factor authentication, as a
/// check row carries them (`readMasterAdminEmails`): trimmed, each once, at
/// most [`MASTER_ADMINS_NAMED_LIMIT`].
fn read_master_admin_emails(emails: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut read: Vec<String> = Vec::new();
    for email in emails {
        let email = email.trim();
        if !email.is_empty()
            && email.chars().count() <= EMAIL_LIMIT
            && !read.iter().any(|kept| kept == email)
            && read.len() < MASTER_ADMINS_NAMED_LIMIT
        {
            read.push(email.to_string());
        }
    }
    read
}

/// The master admins who sign in with a password alone (#12782,
/// `readMasterAdminsWithoutTwoFactor`), by email: two-factor authentication
/// off, a password of their own - not one OneUptime generated for an
/// account single sign-on made - and not blocked.
async fn read_master_admins_without_two_factor(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    let emails: Vec<String> = sqlx::query_scalar(
        r#"SELECT "email" FROM "User"
           WHERE "isMasterAdmin" = TRUE AND "enableTwoFactorAuth" = FALSE
             AND "isPasswordGenerated" = FALSE AND "isBlocked" = FALSE
             AND "deletedAt" IS NULL
           ORDER BY "email" ASC
           LIMIT 50"#,
    )
    .fetch_all(pool)
    .await?;
    Ok(emails)
}

/// Whether a global LLM provider is set up (`hasAiProvider`).
async fn has_ai_provider(pool: &PgPool) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "LlmProvider"
           WHERE "isGlobalLlm" = TRUE AND "deletedAt" IS NULL)"#,
    )
    .fetch_one(pool)
    .await
}

/// Whether a global single sign-on provider is on, SAML or OpenID Connect
/// (`hasSingleSignOn`).
async fn has_single_sign_on(pool: &PgPool) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "GlobalSSO" WHERE "isEnabled" = TRUE AND "deletedAt" IS NULL)
               OR EXISTS (SELECT 1 FROM "GlobalOIDC" WHERE "isEnabled" = TRUE AND "deletedAt" IS NULL)"#,
    )
    .fetch_one(pool)
    .await
}

/// Whether the installation keeps a browser push key pair of its own
/// (`InstanceVapidKey`), which it pushes with while the environment sets
/// neither key.
async fn has_installation_push_keys(pool: &PgPool) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "InstanceVapidKey"
           WHERE "_id" = $1 AND "deletedAt" IS NULL
             AND BTRIM("publicKey") <> '' AND BTRIM("privateKey") <> '')"#,
    )
    .bind(Uuid::nil())
    .fetch_one(pool)
    .await
}

/// The global Runners and since when silence counts
/// (`GlobalRunnerHeartbeatsReader.read`): the alive window, in the time
/// OneUptime was receiving, so a Runner is not held silent for the minutes
/// OneUptime itself was down. None while Runbooks and Code are both
/// switched off on the server.
async fn read_global_runner_heartbeats(
    pool: &PgPool,
    starting_products: &str,
) -> Result<(Vec<GlobalRunner>, DateTime<Utc>), sqlx::Error> {
    let history = read_receiving_history(pool, 1).await?;
    let runners = read_global_runners(pool, starting_products).await?;
    Ok((runners, history.silent_before(RUNNER_ALIVE_WINDOW)))
}

/// What the checklist reads beside the settings row (`ServerSetupFacts`).
#[derive(Debug, Default)]
struct ServerFacts {
    /// Browsers refuse the certificate people get at HOST (#12970).
    is_served_certificate_refused: bool,
    /// The master admins a password alone signs in, by email: `None` where
    /// they are not read, `Some(None)` when they could not be.
    master_admins_without_two_factor: Option<Option<Vec<String>>>,
    /// The global probes: `None` while there is none, or they could not be read.
    global_probes: Option<GlobalProbesStatus>,
    /// The global Runners and since when silence counts: `None` where they
    /// are not read, or could not be.
    global_runners: Option<(Vec<GlobalRunner>, DateTime<Utc>)>,
    /// Whether outage notifications reach someone when the server's email
    /// stops working: `None` when who they reach could not be read.
    outage_reaches_when_email_fails: Option<bool>,
    /// Both VAPID keys, or neither and the installation's own pair (#12843).
    is_browser_push_set_up: bool,
    has_ai_provider: bool,
    has_single_sign_on: bool,
}

/// A fact the checklist read, or none when it could not be read, which
/// `unreadable` then names (`ServerSetupChecklist.orDefault`, #12759).
fn read_or_none<T>(
    read: Result<Option<T>, sqlx::Error>,
    what: &'static str,
    unreadable: &mut Vec<&'static str>,
) -> Option<T> {
    read.unwrap_or_else(|err| {
        tracing::warn!(error = %err, "Server setup checklist could not read {what}.");
        unreadable.push(what);
        None
    })
}

/// What the server setup checklist reads the server through: its store and
/// settings, the time it is answered at, which Enterprise features work,
/// whom outage notifications reach, and the products switched off until an
/// admin saves their own (`SERVER_PRODUCTS`).
pub struct SetupChecklist<'a> {
    /// The store the settings row, the users and the backups are read from.
    pub store: &'a dyn CoreStore,
    /// The server's settings.
    pub config: &'a CoreDomainConfig,
    /// When it is answered, in milliseconds.
    pub now_ms: i64,
    /// Which Enterprise features work now: scheduled backups are read only
    /// while they do.
    pub enterprise_features: &'a dyn EnterpriseFeatures,
    /// Whom outage notifications reach (the Outage Notifications card's answer).
    pub server_alert_tests: &'a dyn ServerAlertTests,
    /// `SERVER_PRODUCTS`: no global Runner is listed while those it works for are off.
    pub server_products: &'a str,
}

impl std::fmt::Debug for SetupChecklist<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SetupChecklist")
            .field("config", self.config)
            .field("now_ms", &self.now_ms)
            .field("server_products", &self.server_products)
            .finish_non_exhaustive()
    }
}

impl CoreDomainState {
    /// The server setup checklist, as this state reads it.
    pub fn setup_checklist(&self) -> SetupChecklist<'_> {
        SetupChecklist {
            store: self.store.as_ref(),
            config: &self.config,
            now_ms: self.now_ms(),
            enterprise_features: self.enterprise_features.as_ref(),
            server_alert_tests: self.server_alert_tests.as_ref(),
            server_products: &self.server_products_env,
        }
    }
}

impl SetupChecklist<'_> {
    fn now(&self) -> DateTime<Utc> {
        DateTime::from_timestamp_millis(self.now_ms).unwrap_or_else(Utc::now)
    }

    /// The whole checklist (Node's `ServerSetupChecklist.getAnswer`,
    /// `ServerSetupChecklistAnswer`: `{ checks, openRequired,
    /// isHiddenForReader, unreadable? }`), for the admin asking, whose "Hide"
    /// it reads, or for nobody in particular (OneUptime Health, the
    /// command line).
    pub async fn answer(&self, reader_user_id: Option<&str>) -> Result<Value, DomainError> {
        let cfg = self.store.get_global_config().await?;
        let stored_update_check = self.store.get_stored_update_check().await?;
        let choices = Choices::read(cfg.server_setup_choices_raw.as_ref());
        let mut unreadable: Vec<&'static str> = Vec::new();
        let facts = self.read_server_facts(&mut unreadable).await;

        let ServerChannelStatuses {
            email,
            sms,
            call,
            push,
        } = server_channel_statuses(&cfg);
        let mut checks: Vec<(Value, bool)> = Vec::new();

        // Email, and SMS and calls, as their channels stand (`evaluateEmail`,
        // `evaluateSmsAndCalls`): what Settings > Emails says of them.
        let (status, check) = email_check(&email, cfg.email_sent_through.as_deref());
        checks.push(result_row("email", status, check, &choices));
        checks.push(self.https_row(&facts, &choices));
        checks.push(yes_no_row(
            "signups",
            cfg.disable_signup,
            &choices,
            Vec::new(),
        ));
        if let Some(row) = master_admin_two_factor_row(
            cfg.require_two_factor_auth_for_master_admins,
            facts.master_admins_without_two_factor.as_ref(),
            &choices,
        ) {
            checks.push(row);
        }
        let (status, check) = sms_and_calls_check(
            &sms,
            &call,
            (
                cfg.sms_sent_through.as_deref().unwrap_or("Twilio"),
                cfg.call_sent_through.as_deref().unwrap_or("Twilio"),
            ),
            choices.of("sms-and-calls").is_some(),
            &self.config.call_voice_problems,
        );
        checks.push(result_row("sms-and-calls", status, check, &choices));
        checks.push(yes_no_row(
            "probes",
            facts
                .global_probes
                .is_some_and(|probes| probes.reporting > 0),
            &choices,
            Vec::new(),
        ));
        // Backups (`evaluateBackups`), with what restoring them proved
        // (`withRestoreChecks`).
        let confirmed_at = choices
            .of("backups")
            .and_then(|choice| choice["at"].as_str())
            .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
            .map(|at| at.with_timezone(&Utc));
        let backup_facts = self
            .backup_facts(
                cfg.backup_script_last_run.as_ref(),
                confirmed_at,
                &mut unreadable,
            )
            .await;
        let now = self.now();
        let backups = with_restore_checks(evaluate_backups(&backup_facts, now), &backup_facts, now);
        checks.push(backups_row(
            &backups,
            &backup_facts,
            self.config,
            choices.of("backups").cloned(),
        ));
        checks.push(update_checks_row(
            self.config.update_check_disabled,
            stored_update_check.as_ref(),
            &choices,
        ));
        checks.push(outage_notifications_row(
            facts.outage_reaches_when_email_fails,
            &choices,
        ));
        if let Some((runners, silent_before)) = facts.global_runners.as_ref() {
            if !runners.is_empty() {
                let is_any_heartbeating = runners
                    .iter()
                    .any(|runner| runner.last_alive.is_some_and(|at| at > *silent_before));
                checks.push(yes_no_row(
                    "global-runners",
                    is_any_heartbeating,
                    &choices,
                    Vec::new(),
                ));
            }
        }
        checks.push(self.push_row(&push, facts.is_browser_push_set_up, &choices));
        // The Slack and Microsoft Teams apps the server runs with, each where it
        // stands (`evaluateWorkspaceApps`, #12944): what the row says under
        // each, and OneUptime Health's findings.
        let workspace_apps = workspace_app_statuses(
            &self.config.slack_app,
            &self.config.microsoft_teams_app,
            cfg.slack_app_health.as_ref(),
            cfg.microsoft_teams_app_health.as_ref(),
        );
        let (status, check) = workspace_apps_check(&workspace_apps);
        let (mut row, finished) = result_row("slack-and-microsoft-teams", status, check, &choices);
        if let Some(row) = row.as_object_mut() {
            row.insert(
                "workspaceApps".to_string(),
                Value::Array(
                    workspace_apps
                        .iter()
                        .map(WorkspaceAppStatus::to_json)
                        .collect(),
                ),
            );
        }
        checks.push((row, finished));
        checks.push(yes_no_row(
            "ai-provider",
            facts.has_ai_provider,
            &choices,
            Vec::new(),
        ));
        checks.push(yes_no_row(
            "single-sign-on",
            facts.has_single_sign_on,
            &choices,
            Vec::new(),
        ));

        let open_required: Vec<String> = checks
            .iter()
            .filter(|(row, finished)| row["tier"] == REQUIRED && !finished)
            .filter_map(|(row, _)| row["id"].as_str().map(str::to_string))
            .collect();
        let mut rows: Vec<Value> = checks.into_iter().map(|(row, _)| row).collect();
        self.name_choosers(&mut rows).await;
        let mut answer = json!({
            "checks": rows,
            "isHiddenForReader": choices.is_hidden_for(reader_user_id, &open_required),
            "openRequired": open_required,
        });
        // The facts that could not be read, taken as not set up (#12759).
        if let (false, Some(answer)) = (unreadable.is_empty(), answer.as_object_mut()) {
            answer.insert("unreadable".to_string(), json!(unreadable));
        }
        Ok(answer)
    }

    /// Every fact beside the settings row, read at once (`readFacts`). What
    /// could not be read is named in `unreadable`, in Node's words, and taken
    /// as none. A store without PostgreSQL reads no probes, Runners, LLM
    /// providers, single sign-on or push keys, and its own master admins.
    async fn read_server_facts(&self, unreadable: &mut Vec<&'static str>) -> ServerFacts {
        let pool = self.store.pg_pool();
        let (
            served_certificate,
            reach,
            master_admins,
            global_probes,
            global_runners,
            ai_provider,
            single_sign_on,
            installation_push_keys,
        ) = tokio::join!(
            check_served_certificate(&self.config.tls_certificates, self.now(), false),
            self.server_alert_tests.read_answer(),
            async {
                match pool {
                    Some(pool) => Some(read_master_admins_without_two_factor(pool).await),
                    None => None,
                }
            },
            async {
                match pool {
                    Some(pool) => read_global_probes(pool).await,
                    None => Ok(None),
                }
            },
            async {
                match pool {
                    Some(pool) => read_global_runner_heartbeats(pool, self.server_products)
                        .await
                        .map(Some),
                    None => Ok(None),
                }
            },
            async {
                match pool {
                    Some(pool) => has_ai_provider(pool).await,
                    None => Ok(false),
                }
            },
            async {
                match pool {
                    Some(pool) => has_single_sign_on(pool).await,
                    None => Ok(false),
                }
            },
            async {
                match (pool, self.config.browser_push_keys) {
                    (Some(pool), BrowserPushKeys::Neither) => {
                        has_installation_push_keys(pool).await
                    }
                    _ => Ok(false),
                }
            },
        );
        let global_probes = read_or_none(global_probes, "the global probes", unreadable);
        let has_ai_provider = read_or_none(
            ai_provider.map(Some),
            "the global LLM providers",
            unreadable,
        )
        .unwrap_or(false);
        let has_single_sign_on =
            read_or_none(single_sign_on.map(Some), "single sign-on", unreadable).unwrap_or(false);
        // Whom outage notifications reach (#12787): not checked when unread.
        let outage_reaches_when_email_fails = reach
            .get("reach")
            .and_then(|reach| reach.get("reachesWhenEmailFails"))
            .and_then(Value::as_bool);
        if outage_reaches_when_email_fails.is_none() {
            unreadable.push("who outage notifications reach");
        }
        let master_admins_without_two_factor = match master_admins {
            Some(Ok(emails)) => Some(Some(read_master_admin_emails(emails))),
            Some(Err(err)) => {
                tracing::warn!(error = %err, "Server setup checklist could not read which master admins have two-factor authentication.");
                unreadable.push("which master admins have two-factor authentication");
                Some(None)
            }
            None => self.master_admins_in_store(unreadable).await,
        };
        let global_runners = read_or_none(global_runners, "the global Runners", unreadable);
        let is_browser_push_set_up = match self.config.browser_push_keys {
            BrowserPushKeys::Both => true,
            BrowserPushKeys::One => false,
            BrowserPushKeys::Neither => installation_push_keys.unwrap_or_else(|err| {
                tracing::warn!(error = %err, "Server setup checklist could not read the installation's browser push keys.");
                false
            }),
        };
        ServerFacts {
            // The certificate people get at HOST (#12970): none over HTTP.
            is_served_certificate_refused: served_certificate.is_some_and(|served| {
                matches!(
                    served.state,
                    ServedCertificateState::Placeholder
                        | ServedCertificateState::Untrusted
                        | ServedCertificateState::WrongName
                        | ServedCertificateState::Expired
                )
            }),
            master_admins_without_two_factor,
            global_probes,
            global_runners,
            outage_reaches_when_email_fails,
            is_browser_push_set_up,
            has_ai_provider,
            has_single_sign_on,
        }
    }

    /// The master admins without two-factor authentication of a store that
    /// is not PostgreSQL, from its users.
    async fn master_admins_in_store(
        &self,
        unreadable: &mut Vec<&'static str>,
    ) -> Option<Option<Vec<String>>> {
        match self.store.list_users().await {
            Ok(users) => {
                let mut emails: Vec<String> = users
                    .into_iter()
                    .filter(|user| {
                        user.is_master_admin
                            && !user.enable_two_factor_auth
                            && !user.is_password_generated
                    })
                    .map(|user| user.email)
                    .collect();
                emails.sort();
                Some(Some(read_master_admin_emails(emails)))
            }
            Err(err) => {
                tracing::warn!(error = %err, "Server setup checklist could not read which master admins have two-factor authentication.");
                unreadable.push("which master admins have two-factor authentication");
                Some(None)
            }
        }
    }

    /// What the Backups step reads (`ServerSetupChecklist.readFacts`): the
    /// last run `npm run backup`, or a Kubernetes install's own backups, told
    /// the server of; the last backup the server made, its schedule and its
    /// restore drills, where it keeps them; and a master admin's
    /// confirmation. What could not be read is added to `unreadable` in
    /// Node's words, and taken as none.
    async fn backup_facts(
        &self,
        backup_script_last_run: Option<&Value>,
        confirmed_at: Option<DateTime<Utc>>,
        unreadable: &mut Vec<&'static str>,
    ) -> BackupFacts {
        let is_enterprise = self.enterprise_features.is_enterprise_edition();
        let is_licensed = self.enterprise_features.is_feature_active(BACKUPS_FEATURE);
        let mut facts = BackupFacts {
            last_script_backup: read_backup_script_run(backup_script_last_run),
            has_scheduled_backups: is_enterprise,
            confirmed_at,
            ..BackupFacts::default()
        };
        let Some(pool) = self.store.pg_pool() else {
            return facts;
        };
        let (last_backup, schedule, restore_drills) = tokio::join!(
            read_last_backup(pool),
            read_backup_schedule(pool, is_enterprise, is_licensed),
            read_restore_drills(pool, is_enterprise, is_licensed),
        );
        facts.last_backup = read_or_none(last_backup, "the last backup", unreadable);
        facts.schedule = read_or_none(schedule, "the backup schedule", unreadable);
        facts.restore_drills = read_or_none(restore_drills, "the restore drills", unreadable);
        facts
    }

    /// HTTPS (`evaluateHttps`): HTTP_PROTOCOL=https, and browsers take the
    /// certificate people get at HOST (#12970) - or it could not be read from
    /// the server, which says nothing against it. One they refuse is failing:
    /// the server's links say https://, and people get a warning.
    fn https_row(&self, facts: &ServerFacts, choices: &Choices) -> (Value, bool) {
        let is_https = self.config.http_protocol == ou_auth::HttpProtocol::Https;
        if is_https && facts.is_served_certificate_refused {
            return result_row("https", "failing", CheckAnswer::default(), choices);
        }
        yes_no_row("https", is_https, choices, Vec::new())
    }

    /// Push (`evaluatePush`): done once browsers can be pushed to (VAPID
    /// keys) - and failing, whatever the keys, while the server's own pushes
    /// fail (#6881), with since when and why. The test push goes to the
    /// admin's own phones and browsers, offered whenever push is not turned
    /// off for the server. Optional still: it never brings the Dashboard's
    /// card back. Where the row's VAPID keys go depends on the install (#12793).
    fn push_row(
        &self,
        push: &Value,
        is_browser_push_set_up: bool,
        choices: &Choices,
    ) -> (Value, bool) {
        let tests = if push["state"]
            .as_str()
            .is_some_and(|state| state != "not-set-up")
        {
            vec!["push"]
        } else {
            Vec::new()
        };
        let (mut row, finished) = if push["state"] == json!("failing") {
            result_row(
                "browser-push",
                "failing",
                CheckAnswer {
                    time: push["failingSince"].clone(),
                    reason: push["lastFailure"].as_str().map(str::to_string),
                    is_undelivered: push["isUndelivered"] == json!(true),
                    tests,
                    ..CheckAnswer::default()
                },
                choices,
            )
        } else {
            yes_no_row("browser-push", is_browser_push_set_up, choices, tests)
        };
        if let Some(row) = row.as_object_mut() {
            row.insert(
                "installKind".to_string(),
                json!(ou_admin::health_catalogue::install_kind_name(
                    self.config.install_kind
                )),
            );
        }
        (row, finished)
    }

    /// Who made each choice shown, by name (`nameChoosers`): the page says
    /// "Chosen by Ada". One who cannot be read is not named.
    async fn name_choosers(&self, rows: &mut [Value]) {
        let ids: BTreeSet<String> = rows
            .iter()
            .filter_map(|row| row["choice"]["byUserId"].as_str())
            .filter(|id| Uuid::parse_str(id).is_ok())
            .map(str::to_string)
            .collect();
        let mut names: BTreeMap<String, String> = BTreeMap::new();
        for id in ids {
            match self.store.get_user(&id).await {
                Ok(Some(user)) if !user.name.trim().is_empty() => {
                    names.insert(id, user.name);
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::warn!(error = %err, "Server setup checklist could not read who made each choice.");
                }
            }
        }
        for row in rows {
            let Some(choice) = row.get_mut("choice").and_then(Value::as_object_mut) else {
                continue;
            };
            let name = choice
                .get("byUserId")
                .and_then(Value::as_str)
                .and_then(|id| names.get(id))
                .cloned();
            if let Some(name) = name {
                choice.insert("byName".to_string(), json!(name));
            }
        }
    }
}

/// The server setup checklist as OneUptime Health reads it
/// (`ou_admin::server_setup::ServerSetupSource`, Node's `readers.serverSetup`):
/// for nobody in particular, through the server's own store, settings and
/// the Outage Notifications card's reader, as
/// `GET /global-config/setup-checklist` answers it.
pub struct HealthServerSetup {
    store: Arc<dyn CoreStore>,
    config: CoreDomainConfig,
    enterprise_features: Arc<dyn EnterpriseFeatures>,
    server_alert_tests: Arc<dyn ServerAlertTests>,
    server_products: String,
}

impl HealthServerSetup {
    /// The checklist of the server `store` holds, with its settings
    /// `config`, which Enterprise features work, whom its outage
    /// notifications reach, and `SERVER_PRODUCTS`.
    pub fn new(
        store: Arc<dyn CoreStore>,
        config: CoreDomainConfig,
        enterprise_features: Arc<dyn EnterpriseFeatures>,
        server_alert_tests: Arc<dyn ServerAlertTests>,
        server_products: &str,
    ) -> Self {
        Self {
            store,
            config,
            enterprise_features,
            server_alert_tests,
            server_products: server_products.to_string(),
        }
    }
}

impl std::fmt::Debug for HealthServerSetup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HealthServerSetup")
            .field("config", &self.config)
            .field("server_products", &self.server_products)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl ServerSetupSource for HealthServerSetup {
    async fn checklist(&self) -> Result<Value, String> {
        SetupChecklist {
            store: self.store.as_ref(),
            config: &self.config,
            now_ms: Utc::now().timestamp_millis(),
            enterprise_features: self.enterprise_features.as_ref(),
            server_alert_tests: self.server_alert_tests.as_ref(),
            server_products: &self.server_products,
        }
        .answer(None)
        .await
        .map_err(|err| err.to_string())
    }
}

/// One check's answer (`ServerSetupCheckResult`), as Node's
/// `ServerSetupChecklistUtil.result` makes it: a choice is shown only while
/// the check stands on it, and offered while the check is open and the
/// choice would count, or to undo it. Whether it finishes the check is said
/// beside it.
fn result_row(
    id: &str,
    status: &'static str,
    check: CheckAnswer,
    choices: &Choices,
) -> (Value, bool) {
    let finished = is_finished(status);
    let choice = choices
        .of(id)
        .filter(|_| matches!(status, "skipped" | "confirmed"))
        .cloned();
    let can_choose = if choice.is_some() || (!finished && check.is_choice_applicable) {
        allowed_setup_choice(id).flatten()
    } else {
        None
    };
    let mut row = Map::new();
    row.insert("id".to_string(), json!(id));
    row.insert("tier".to_string(), json!(tier_of(id)));
    row.insert("status".to_string(), json!(status));
    row.insert("isFinished".to_string(), json!(finished));
    row.insert(
        "time".to_string(),
        check
            .time
            .as_str()
            .filter(|time| !time.is_empty())
            .map_or(Value::Null, |time| json!(time)),
    );
    row.insert(
        "sentThrough".to_string(),
        json!(check.sent_through.filter(|text| !text.is_empty())),
    );
    row.insert(
        "reason".to_string(),
        json!(check.reason.filter(|text| !text.is_empty())),
    );
    if let Some(words) = check.reason_words {
        row.insert("reasonWords".to_string(), words);
    }
    if check.is_undelivered && status == "failing" {
        row.insert("isUndelivered".to_string(), json!(true));
    }
    if check.is_credentials_refused && status == "failing" {
        row.insert("isCredentialsRefused".to_string(), json!(true));
    }
    row.insert("channels".to_string(), Value::Array(check.channels));
    row.insert("choice".to_string(), choice.unwrap_or(Value::Null));
    row.insert("canChoose".to_string(), json!(can_choose));
    row.insert("tests".to_string(), json!(check.tests));
    if !check.notes.is_empty() {
        row.insert("notes".to_string(), json!(check.notes));
    }
    (Value::Object(row), finished)
}

/// A check that is done or not, with the choice to do without it
/// (`evaluateYesNo`).
fn yes_no_row(
    id: &str,
    is_done: bool,
    choices: &Choices,
    tests: Vec<&'static str>,
) -> (Value, bool) {
    let status = if is_done {
        "done"
    } else if allowed_setup_choice(id).flatten() == Some(SKIPPED) && choices.of(id).is_some() {
        "skipped"
    } else {
        "not-set-up"
    };
    result_row(
        id,
        status,
        CheckAnswer {
            tests,
            ..CheckAnswer::default()
        },
        choices,
    )
}

/// Two-factor authentication for master admins (#12782,
/// `evaluateMasterAdminTwoFactor`): done once every master admin who signs
/// in with a password has it on, naming the others; failing while they could
/// not be read, never done for want of an answer; and left out where they
/// are not read. Done, naming nobody, while the server requires it of every
/// master admin (#13125): how many have yet to set it up is kept for
/// OneUptime Health, when they could be read.
fn master_admin_two_factor_row(
    is_required_of_master_admins: bool,
    without_two_factor: Option<&Option<Vec<String>>>,
    choices: &Choices,
) -> Option<(Value, bool)> {
    const ID: &str = "master-admin-two-factor";
    if is_required_of_master_admins {
        let (mut row, finished) = result_row(ID, "done", CheckAnswer::default(), choices);
        if let Some(row) = row.as_object_mut() {
            row.insert("isRequiredOfMasterAdmins".to_string(), json!(true));
            let yet_to_set_up = without_two_factor
                .and_then(Option::as_ref)
                .map_or(0, Vec::len);
            if yet_to_set_up > 0 {
                row.insert(
                    "masterAdminsYetToSetUpCount".to_string(),
                    json!(yet_to_set_up),
                );
            }
        }
        return Some((row, finished));
    }
    let Some(emails) = without_two_factor? else {
        return Some(result_row(ID, "failing", CheckAnswer::default(), choices));
    };
    let status = if emails.is_empty() {
        "done"
    } else {
        "not-set-up"
    };
    let (mut row, finished) = result_row(ID, status, CheckAnswer::default(), choices);
    if let (false, Some(row)) = (emails.is_empty(), row.as_object_mut()) {
        row.insert("masterAdminsWithoutTwoFactor".to_string(), json!(emails));
    }
    Some((row, finished))
}

/// Update checks (`evaluateUpdateChecks`): off while `DISABLE_UPDATE_CHECK`
/// is set; failing while the last attempt could not reach GitHub, with why;
/// done otherwise, with when it last checked. An admin may do without them
/// while they are not done.
fn update_checks_row(
    is_disabled: bool,
    stored: Option<&ou_workers::update_check::StoredUpdateCheck>,
    choices: &Choices,
) -> (Value, bool) {
    const ID: &str = "update-checks";
    let last_failure = stored
        .and_then(|stored| stored.update_check_last_failure.as_deref())
        .filter(|failure| !failure.is_empty());
    let mut status = if is_disabled {
        "not-set-up"
    } else if last_failure.is_some() {
        "failing"
    } else {
        "done"
    };
    if status != "done" && choices.of(ID).is_some() {
        status = "skipped";
    }
    let time = if is_disabled {
        Value::Null
    } else {
        stored
            .and_then(|stored| stored.latest_release_checked_at)
            .map_or(Value::Null, |at| {
                json!(at.to_rfc3339_opts(SecondsFormat::Millis, true))
            })
    };
    result_row(
        ID,
        status,
        CheckAnswer {
            time,
            reason: last_failure
                .filter(|_| status == "failing")
                .map(str::to_string),
            ..CheckAnswer::default()
        },
        choices,
    )
}

/// Outage notifications (#12787, `evaluateOutageNotifications`): done while a
/// master admin is told when the server's email stops working - push reaches
/// a device of theirs, an SMS goes to the number given, or an alert
/// destination elsewhere - and not set up while nobody would be, unless an
/// admin chose to do without. While who they reach could not be read it is
/// not checked (untested), which says nothing either way.
fn outage_notifications_row(
    reaches_when_email_fails: Option<bool>,
    choices: &Choices,
) -> (Value, bool) {
    const ID: &str = "outage-notifications";
    match reaches_when_email_fails {
        Some(reaches) => yes_no_row(ID, reaches, choices, Vec::new()),
        None => result_row(
            ID,
            "untested",
            CheckAnswer {
                is_choice_applicable: false,
                ..CheckAnswer::default()
            },
            choices,
        ),
    }
}

/// The Backups step as the checklist answers it (`result` with
/// `withBackupFacts`): its status, when, why it fails, the choice to confirm
/// the server is backed up while it would count, and what the Admin
/// Dashboard's lines under it read.
fn backups_row(
    check: &BackupsCheck,
    facts: &BackupFacts,
    config: &CoreDomainConfig,
    choice: Option<Value>,
) -> (Value, bool) {
    let status = check.status.as_str();
    let is_finished = check.is_finished();
    // A choice is shown only while the step stands on it, and offered while
    // the step is open and the choice would count, or to undo it.
    let choice = choice.filter(|_| check.status == BackupsStatus::Confirmed);
    let can_choose =
        (choice.is_some() || (!is_finished && check.is_choice_applicable)).then_some(CONFIRMED);
    let mut row = json!({
        "id": "backups",
        "tier": RECOMMENDED,
        "status": status,
        "isFinished": is_finished,
        "time": check.time.map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true)),
        "sentThrough": Value::Null,
        "reason": check.reason.map(str::to_string).or_else(|| check.error.clone()),
        "channels": [],
        "choice": choice,
        "canChoose": can_choose,
        "tests": [],
        "hasScheduledBackups": facts.has_scheduled_backups,
        "installKind": ou_admin::health_catalogue::install_kind_name(config.install_kind),
    });
    if let Some(row) = row.as_object_mut() {
        if let Some(made_by) = check.made_by {
            row.insert("backupMadeBy".to_string(), json!(made_by.as_str()));
        }
        if check.is_refused_for_room {
            row.insert("backupRefused".to_string(), json!("no-room"));
        }
        if let Some(offsite) = check.offsite {
            row.insert("backupOffsite".to_string(), json!(offsite.as_str()));
        }
        if let Some(stop) = check.schedule_stop {
            row.insert("backupScheduleStop".to_string(), json!(stop.as_str()));
        }
        if let Some(next) = check.next_backup_at {
            row.insert(
                "nextBackupAt".to_string(),
                json!(next.to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
        }
        if let Some(said) = check.restore_checks.as_ref().and_then(restore_checks_json) {
            row.insert("restoreChecks".to_string(), said);
        }
        if check.is_restore_unproven {
            row.insert("isRestoreUnproven".to_string(), json!(true));
        }
        if check.is_command_changed {
            row.insert("isBackupCommandChanged".to_string(), json!(true));
        }
    }
    (row, is_finished)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choices(stored: Value) -> Choices {
        Choices::read(Some(&stored))
    }

    #[test]
    fn only_the_choice_the_catalogue_allows_and_a_dated_one_is_read() {
        let read = choices(json!({
            "choices": {
                "signups": { "kind": "skipped", "at": "2026-12-01T10:00:00Z", "byUserId": " u1 " },
                "https": { "kind": "skipped", "at": "2026-12-01T10:00:00Z" },
                "probes": { "kind": "confirmed", "at": "2026-12-01T10:00:00Z" },
                "update-checks": { "kind": "skipped", "at": "not a date" },
                "outage-notifications": { "kind": "skipped", "at": "2026-12-02T10:00:00.000Z" },
                "nothing": { "kind": "skipped", "at": "2026-12-01T10:00:00Z" },
            },
            "hiddenBy": { "u1": { "at": "2026-12-01T10:00:00Z", "openRequired": ["email", "unknown"] } },
        }));
        assert_eq!(
            read.choices.keys().map(String::as_str).collect::<Vec<_>>(),
            ["outage-notifications", "signups"]
        );
        assert_eq!(
            read.of("signups"),
            Some(&json!({ "kind": "skipped", "at": "2026-12-01T10:00:00.000Z", "byUserId": "u1" }))
        );
        assert_eq!(read.hidden_by.get("u1"), Some(&vec!["email".to_string()]));
        // Hidden while every required check open now was open then.
        assert!(read.is_hidden_for(Some("u1"), &["email".to_string()]));
        assert!(!read.is_hidden_for(Some("u1"), &["email".to_string(), "https".to_string()]));
        assert!(!read.is_hidden_for(Some("u2"), &[]));
        assert!(!read.is_hidden_for(None, &[]));
    }

    #[test]
    fn a_yes_no_check_is_skipped_only_by_its_catalogues_choice() {
        let read = choices(json!({ "choices": {
            "probes": { "kind": "skipped", "at": "2026-12-01T10:00:00Z" },
        }}));
        let (probes, finished) = yes_no_row("probes", false, &read, Vec::new());
        assert_eq!(probes["status"], "skipped");
        assert!(finished);
        assert_eq!(probes["choice"]["kind"], "skipped");
        // Offered still, to undo it.
        assert_eq!(probes["canChoose"], "skipped");
        let (done, _) = yes_no_row("probes", true, &read, Vec::new());
        assert_eq!(done["status"], "done");
        assert_eq!(done["choice"], Value::Null);
        assert_eq!(done["canChoose"], Value::Null);
        let (ai, finished) = yes_no_row("ai-provider", false, &read, Vec::new());
        assert_eq!(ai["status"], "not-set-up");
        assert_eq!(ai["tier"], "optional");
        assert!(!finished);
        assert_eq!(ai["canChoose"], Value::Null);
    }

    #[test]
    fn master_admins_without_two_factor_are_named_unless_it_is_required() -> Result<(), String> {
        let none = Choices::default();
        let row_of = |required: bool, read: Option<&Option<Vec<String>>>| {
            master_admin_two_factor_row(required, read, &none).ok_or("no row")
        };
        let named = Some(vec![
            "b@example.com".to_string(),
            "a@example.com".to_string(),
        ]);
        let (row, finished) = row_of(false, Some(&named))?;
        assert_eq!(row["status"], "not-set-up");
        assert_eq!(row["tier"], "recommended");
        assert!(!finished);
        assert_eq!(
            row["masterAdminsWithoutTwoFactor"],
            json!(["b@example.com", "a@example.com"])
        );
        let (required, _) = row_of(true, Some(&named))?;
        assert_eq!(required["status"], "done");
        assert_eq!(required["isRequiredOfMasterAdmins"], true);
        assert_eq!(required["masterAdminsYetToSetUpCount"], 2);
        assert!(required.get("masterAdminsWithoutTwoFactor").is_none());
        let (unread, _) = row_of(false, Some(&None))?;
        assert_eq!(unread["status"], "failing");
        let (done, finished) = row_of(false, Some(&Some(Vec::new())))?;
        assert_eq!(done["status"], "done");
        assert!(finished);
        assert!(done.get("masterAdminsWithoutTwoFactor").is_none());
        assert!(row_of(false, None).is_err());
        Ok(())
    }

    #[test]
    fn sms_and_calls_say_what_is_wrong_with_the_call_voice_whatever_they_stand_at() {
        let not_set_up = json!({ "channel": "sms", "state": "not-set-up" });
        let working = json!({ "channel": "call", "state": "working" });
        let failing = json!({ "channel": "sms", "state": "failing", "lastFailure": "Refused." });
        let notes = vec![
            "GLOBAL_TWILIO_CALL_VOICE: \"x\" is not a voice.".to_string(),
            String::new(),
        ];
        for (sms, call, expected) in [
            (&not_set_up, &not_set_up, "not-set-up"),
            (&not_set_up, &working, "done"),
            (&failing, &working, "failing"),
        ] {
            let (status, check) =
                sms_and_calls_check(sms, call, ("Twilio", "Twilio"), false, &notes);
            assert_eq!(status, expected);
            let (row, _) = result_row("sms-and-calls", status, check, &Choices::default());
            assert_eq!(
                row["notes"],
                json!(["GLOBAL_TWILIO_CALL_VOICE: \"x\" is not a voice."]),
                "{row}"
            );
        }
        let (status, check) =
            sms_and_calls_check(&not_set_up, &working, ("Twilio", "Twilio"), false, &[]);
        let (row, _) = result_row("sms-and-calls", status, check, &Choices::default());
        assert!(row.get("notes").is_none(), "{row}");
    }

    #[test]
    fn emails_are_trimmed_kept_once_and_at_most_fifty() {
        let mut emails: Vec<String> = (0..60)
            .map(|n| format!(" admin{n:02}@example.com "))
            .collect();
        emails.insert(1, "admin00@example.com".to_string());
        emails.insert(2, format!("{}@example.com", "x".repeat(100)));
        let read = read_master_admin_emails(emails);
        assert_eq!(read.len(), MASTER_ADMINS_NAMED_LIMIT);
        assert_eq!(read[0], "admin00@example.com");
        assert_eq!(read[1], "admin01@example.com");
    }

    #[test]
    fn update_checks_are_off_failing_or_done() {
        let none = Choices::default();
        let checked_at = DateTime::parse_from_rfc3339("2026-12-17T08:00:00Z")
            .ok()
            .map(|at| at.with_timezone(&Utc));
        let stored = ou_workers::update_check::StoredUpdateCheck {
            latest_release_checked_at: checked_at,
            update_check_last_failure: Some("GitHub answered 503.".to_string()),
            ..ou_workers::update_check::StoredUpdateCheck::default()
        };
        let (failing, _) = update_checks_row(false, Some(&stored), &none);
        assert_eq!(failing["status"], "failing");
        assert_eq!(failing["reason"], "GitHub answered 503.");
        assert_eq!(failing["time"], "2026-12-17T08:00:00.000Z");
        assert_eq!(failing["canChoose"], "skipped");
        let (off, _) = update_checks_row(true, Some(&stored), &none);
        assert_eq!(off["status"], "not-set-up");
        assert_eq!(off["time"], Value::Null);
        assert_eq!(off["reason"], Value::Null);
        let (done, finished) = update_checks_row(false, None, &none);
        assert_eq!(done["status"], "done");
        assert!(finished);
        let skipped = choices(json!({ "choices": {
            "update-checks": { "kind": "skipped", "at": "2026-12-01T10:00:00Z" },
        }}));
        let (skipped, finished) = update_checks_row(true, None, &skipped);
        assert_eq!(skipped["status"], "skipped");
        assert!(finished);
    }

    #[test]
    fn outage_notifications_unread_are_not_checked_and_offer_no_choice() {
        let none = Choices::default();
        let (unread, finished) = outage_notifications_row(None, &none);
        assert_eq!(unread["status"], "untested");
        assert!(!finished);
        assert_eq!(unread["canChoose"], Value::Null);
        let (nobody, _) = outage_notifications_row(Some(false), &none);
        assert_eq!(nobody["status"], "not-set-up");
        assert_eq!(nobody["canChoose"], "skipped");
        let (reached, finished) = outage_notifications_row(Some(true), &none);
        assert_eq!(reached["status"], "done");
        assert!(finished);
    }

    #[tokio::test]
    async fn setup_checklist_debug_failing_push_row_and_health_server_setup_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let store = Arc::new(crate::state::InMemoryCoreStore::new());
        let auth = Arc::new(ou_base_api::InMemoryAuthResolver::new("sc-secret"));
        let store_dyn: Arc<dyn crate::state::CoreStore> = Arc::clone(&store) as _;
        let state =
            CoreDomainState::with_in_memory_providers(CoreDomainConfig::default(), auth, store_dyn);
        let checklist = state.setup_checklist();
        assert!(format!("{checklist:?}").contains("SetupChecklist"));

        // push_row with failing state & not-set-up state
        let failing_push = json!({
            "state": "failing",
            "failingSince": "2026-12-18T09:00:00Z",
            "lastFailure": "VAPID key mismatch",
            "isUndelivered": true
        });
        let (fail_row, fail_done) = checklist.push_row(&failing_push, true, &Choices::default());
        assert_eq!(fail_row["status"], "failing");
        assert!(!fail_done);
        assert!(fail_row["installKind"].is_string());

        let ok_push = json!({"state": "working"});
        let (ok_row, ok_done) = checklist.push_row(&ok_push, true, &Choices::default());
        assert_eq!(ok_row["status"], "done");
        assert!(ok_done);

        // HealthServerSetup Debug + ServerSetupSource::checklist
        let health = HealthServerSetup::new(
            store,
            state.config.clone(),
            Arc::clone(&state.enterprise_features),
            Arc::clone(&state.server_alert_tests),
            "all",
        );
        assert!(format!("{health:?}").contains("HealthServerSetup"));
        let ans = health.checklist().await?;
        assert!(ans.get("checks").is_some());
        Ok(())
    }
}
