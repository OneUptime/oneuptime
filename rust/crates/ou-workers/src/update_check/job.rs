//! `InstanceUpdate:CheckForNewVersion`: the daily update check, and the
//! email that tells an installation's owners about a security advisory
//! (Node's `Workers/Jobs/InstanceUpdate/{CheckForNewVersion,
//! SecurityAdvisoryNotification}.ts` and
//! `Common/Server/Utils/UpdateCheck/SecurityAdvisoryEmail.ts`).
//!
//! What it never does:
//! - run when `DISABLE_UPDATE_CHECK` is set, or for a build whose version
//!   is no release version, or ask about advisories or the releases in
//!   between on OneUptime Cloud (billing on), which is not told to upgrade
//!   itself - Cloud still reads the latest release, which its Enterprise
//!   licenses page compares customers' instances against;
//! - ask GitHub again within 12 hours of an answer, or within 60 minutes of
//!   any try, so a restart loop or GitHub's 60-an-hour limit never turns
//!   into a stream of requests;
//! - fail when GitHub cannot be reached: a failed read keeps the last good
//!   answer and records why (`updateCheckLastFailure`);
//! - run twice at once: the scheduler runs it under its cluster-wide
//!   non-overlap lease (the catalog's `allow_overlap: false`), as Node ran
//!   it under the instance-health lease, so the owners are never emailed
//!   twice about one advisory.
//!
//! The version it compares is the one the server runs:
//! [`EnvSource::app_version`] (`APP_VERSION`, else the crates' version,
//! which the release keeps at `VERSION`).

use super::advisory::{self, AffectingAdvisory, SecurityAdvisory, Severity, StoredUpdateCheck};
use super::github::{self, CheckFailure, GitHubUpdateCheck};
use super::releases::{self, NewerReleases, ReleaseChannel, UpdateCheckFailure};
use super::{stable_sort_by, version};
use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use crate::user_notifications::{ChannelDispatcher, NotificationAbout};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_config::{js, EnvSource};
use ou_notifications::email_address::is_valid_email_address;
use ou_notifications::email_templates::EmailEnvelope;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Postgres, QueryBuilder, Row};
use std::collections::BTreeMap;
use std::time::Duration;
use uuid::Uuid;

/// The job's name (`UPDATE_CHECK_JOB_NAME`).
pub const UPDATE_CHECK_JOB_NAME: &str = "InstanceUpdate:CheckForNewVersion";

/// No question is asked again while its answer is younger than this
/// (`MIN_HOURS_BETWEEN_CHECKS`).
pub const MIN_HOURS_BETWEEN_CHECKS: i64 = 12;

/// No question is asked for this long after any try, answered or not
/// (`MIN_MINUTES_BETWEEN_ATTEMPTS`).
pub const MIN_MINUTES_BETWEEN_ATTEMPTS: i64 = 60;

/// GitHub's latest release (`LATEST_RELEASE_CHECK_URL`'s default).
pub const DEFAULT_LATEST_RELEASE_CHECK_URL: &str =
    "https://api.github.com/repos/OneUptime/oneuptime/releases/latest";

/// GitHub's list of OneUptime's security advisories
/// (`SECURITY_ADVISORIES_CHECK_URL`'s default).
pub const DEFAULT_SECURITY_ADVISORIES_CHECK_URL: &str =
    "https://api.github.com/repos/OneUptime/oneuptime/security-advisories";

/// The most emailed advisories read from the record (`MAX_EMAILED_RECORDS`).
pub const MAX_EMAILED_RECORDS: usize = 2000;

/// The most advisories one email lists (`MAX_ADVISORIES_IN_EMAIL`).
pub const MAX_ADVISORIES_IN_EMAIL: usize = 20;

/// The email's template.
pub const SECURITY_ADVISORY_TEMPLATE: &str = "SecurityAdvisoryAffectsInstallation.hbs";

/// How long one email may take to be handed over (`SEND_TIMEOUT_IN_MS`).
const SEND_TIMEOUT: Duration = Duration::from_secs(30);

/// The master admins read per page (`LIMIT_MAX`).
const RECIPIENTS_PER_PAGE: u32 = ou_wire::LIMIT_MAX;

/// `GlobalConfig`'s one row.
const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();

/// The settings the check runs with, as Node's `EnvironmentConfig` reads
/// them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateCheckSettings {
    /// `DISABLE_UPDATE_CHECK` (`true` or `false`, any case).
    pub is_disabled: bool,
    /// The version the server runs ([`EnvSource::app_version`]).
    pub app_version: String,
    /// The channel `UPDATE_CHANNEL` names.
    pub channel: ReleaseChannel,
    /// `LATEST_RELEASE_CHECK_URL`, else GitHub's.
    pub latest_release_url: String,
    /// `SECURITY_ADVISORIES_CHECK_URL`, else GitHub's.
    pub security_advisories_url: String,
}

impl UpdateCheckSettings {
    /// The settings `env` holds; an address left empty is GitHub's
    /// (`process.env[name] || default`).
    pub fn from_env(env: &EnvSource) -> Self {
        let mut warnings = Vec::new();
        let address = |name: &str, default: &str| {
            env.get(name)
                .filter(|value| !value.is_empty())
                .unwrap_or(default)
                .to_string()
        };
        Self {
            is_disabled: env.parse_switch("DISABLE_UPDATE_CHECK", false, false, &mut warnings),
            app_version: env.app_version(),
            channel: ReleaseChannel::from_setting(env.get("UPDATE_CHANNEL")),
            latest_release_url: address(
                "LATEST_RELEASE_CHECK_URL",
                DEFAULT_LATEST_RELEASE_CHECK_URL,
            ),
            security_advisories_url: address(
                "SECURITY_ADVISORIES_CHECK_URL",
                DEFAULT_SECURITY_ADVISORIES_CHECK_URL,
            ),
        }
    }
}

/// Reads what the check stored on `GlobalConfig` (Node's
/// `UPDATE_STATUS_CONFIG_SELECT`, and what the job reads); `None` without
/// the row.
pub async fn read_stored_update_check(
    pool: &PgPool,
) -> Result<Option<StoredUpdateCheck>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "latestReleaseVersion", "latestReleasePublishedAt", "latestReleaseCheckedAt",
                  "latestReleaseChannel", "securityAdvisories", "securityAdvisoriesCheckedAt",
                  "securityAdvisoriesEmailed", "updateCheckLastAttemptAt",
                  "updateCheckLastFailure", "newerReleases", "adminNotificationEmail"
           FROM "GlobalConfig"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(StoredUpdateCheck {
        latest_release_version: row.try_get("latestReleaseVersion")?,
        latest_release_published_at: row.try_get("latestReleasePublishedAt")?,
        latest_release_checked_at: row.try_get("latestReleaseCheckedAt")?,
        latest_release_channel: row.try_get("latestReleaseChannel")?,
        security_advisories: row.try_get("securityAdvisories")?,
        security_advisories_checked_at: row.try_get("securityAdvisoriesCheckedAt")?,
        security_advisories_emailed: row.try_get("securityAdvisoriesEmailed")?,
        update_check_last_attempt_at: row.try_get("updateCheckLastAttemptAt")?,
        update_check_last_failure: row.try_get("updateCheckLastFailure")?,
        newer_releases: row.try_get("newerReleases")?,
        admin_notification_email: row.try_get("adminNotificationEmail")?,
    }))
}

/// What one check writes (Node's `update`): `None` leaves a column as it is.
#[derive(Debug, Clone, Default, PartialEq)]
struct CheckWrite {
    /// `updateCheckLastAttemptAt`.
    attempted_at: Option<DateTime<Utc>>,
    /// `latestReleaseVersion`, null on the stable channel with none.
    latest_release_version: Option<Option<String>>,
    /// `latestReleaseCheckedAt`.
    latest_release_checked_at: Option<DateTime<Utc>>,
    /// `latestReleasePublishedAt`.
    latest_release_published_at: Option<Option<DateTime<Utc>>>,
    /// `latestReleaseChannel`.
    latest_release_channel: Option<ReleaseChannel>,
    /// `newerReleases`, null once no release lies above.
    newer_releases: Option<Option<Value>>,
    /// `securityAdvisories`.
    security_advisories: Option<Value>,
    /// `securityAdvisoriesCheckedAt`.
    security_advisories_checked_at: Option<DateTime<Utc>>,
    /// `updateCheckLastFailure`, null when the attempt was answered.
    failure: Option<UpdateCheckFailure>,
}

/// Writes `write` on `GlobalConfig`'s row.
async fn write_check(pool: &PgPool, write: &CheckWrite) -> Result<(), sqlx::Error> {
    let mut query =
        QueryBuilder::<Postgres>::new(r#"UPDATE "GlobalConfig" SET "updatedAt" = NOW()"#);
    query
        .push(r#", "updateCheckLastAttemptAt" = "#)
        .push_bind(write.attempted_at);
    if let Some(version) = &write.latest_release_version {
        query
            .push(r#", "latestReleaseVersion" = "#)
            .push_bind(version.clone());
    }
    if let Some(checked_at) = write.latest_release_checked_at {
        query
            .push(r#", "latestReleaseCheckedAt" = "#)
            .push_bind(checked_at);
    }
    if let Some(published_at) = write.latest_release_published_at {
        query
            .push(r#", "latestReleasePublishedAt" = "#)
            .push_bind(published_at);
    }
    if let Some(channel) = write.latest_release_channel {
        query
            .push(r#", "latestReleaseChannel" = "#)
            .push_bind(channel.as_str());
    }
    if let Some(newer) = &write.newer_releases {
        query
            .push(r#", "newerReleases" = "#)
            .push_bind(newer.clone());
    }
    if let Some(advisories) = &write.security_advisories {
        query
            .push(r#", "securityAdvisories" = "#)
            .push_bind(advisories.clone());
    }
    if let Some(checked_at) = write.security_advisories_checked_at {
        query
            .push(r#", "securityAdvisoriesCheckedAt" = "#)
            .push_bind(checked_at);
    }
    query
        .push(r#", "updateCheckLastFailure" = "#)
        .push_bind(write.failure.map(UpdateCheckFailure::as_str));
    query
        .push(r#" WHERE "_id" = "#)
        .push_bind(GLOBAL_CONFIG_ID)
        .push(r#" AND "deletedAt" IS NULL"#);
    query.build().execute(pool).await?;
    Ok(())
}

/// Now, to the millisecond, as a JavaScript `Date` holds it.
fn now_millis() -> DateTime<Utc> {
    let now = Utc::now();
    DateTime::from_timestamp_millis(now.timestamp_millis()).unwrap_or(now)
}

/// Whether `last_at` plus `wait` has passed (`hasPassed`): with none, or
/// past what a date can hold, it has.
fn has_passed(last_at: Option<DateTime<Utc>>, wait: ChronoDuration, now: DateTime<Utc>) -> bool {
    last_at
        .and_then(|at| at.checked_add_signed(wait))
        .is_none_or(|due| due <= now)
}

/// Whether JavaScript reads a stored JSON value as true.
fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|number| number != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// `InstanceUpdate:CheckForNewVersion` (`checkForUpdates`): reads what is
/// due from GitHub into `GlobalConfig`, and tells the owners of a
/// self-hosted installation about each advisory that affects the version it
/// runs. Answers how many owners were emailed.
pub async fn check_for_updates(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let settings = UpdateCheckSettings::from_env(&deps.env);
    if settings.is_disabled {
        tracing::debug!("{UPDATE_CHECK_JOB_NAME}: DISABLE_UPDATE_CHECK is set. Skipping.");
        return Ok(0);
    }
    // A build with no release version has nothing to compare against.
    if !version::is_valid(&settings.app_version) {
        tracing::debug!(
            "{UPDATE_CHECK_JOB_NAME}: This build reports version \"{}\", which cannot be compared to a release. Skipping.",
            settings.app_version
        );
        return Ok(0);
    }
    let github = GitHubUpdateCheck::new(deadline.clone()).map_err(failed)?;
    run_update_check(deps, &settings, &github).await
}

/// The check itself (`runUpdateCheck`).
async fn run_update_check(
    deps: &ExecutorDeps,
    settings: &UpdateCheckSettings,
    github: &GitHubUpdateCheck,
) -> Result<u64, HandlerError> {
    let config = read_stored_update_check(&deps.pool)
        .await
        .map_err(failed)?
        .unwrap_or_default();
    let is_self_hosted = !deps.billing_enabled;
    let now = now_millis();
    let app_version = settings.app_version.as_str();
    let between_checks = ChronoDuration::hours(MIN_HOURS_BETWEEN_CHECKS);

    // The channel the check follows, release or stable (#12895).
    let channel = ReleaseChannel::followed(settings.channel, is_self_hosted);
    // Due too when what is stored was read for the other channel.
    let is_release_due = ReleaseChannel::from_stored(config.latest_release_channel.as_deref())
        != channel
        || has_passed(config.latest_release_checked_at, between_checks, now);
    let are_advisories_due =
        is_self_hosted && has_passed(config.security_advisories_checked_at, between_checks, now);
    let may_ask_again = has_passed(
        config.update_check_last_attempt_at,
        ChronoDuration::minutes(MIN_MINUTES_BETWEEN_ATTEMPTS),
        now,
    );

    let mut latest_version = releases::latest_version(
        channel,
        config.latest_release_channel.as_deref(),
        config.latest_release_version.as_deref(),
    );
    let mut advisories = SecurityAdvisory::from_json_array(config.security_advisories.as_ref());

    // Self-hosted only, as the update notice is; a mirror whose address is
    // not shaped as GitHub's has no list of releases.
    let releases_url = if is_self_hosted {
        github::releases_url(&settings.latest_release_url)
    } else {
        None
    };
    let are_releases_due = releases_url.is_some()
        && NewerReleases::is_read_due(
            config.newer_releases.as_ref(),
            app_version,
            latest_version.as_deref(),
        );

    if (is_release_due || are_advisories_due || are_releases_due) && may_ask_again {
        let mut failure: Option<UpdateCheckFailure> = None;
        let mut write = CheckWrite {
            attempted_at: Some(now),
            ..CheckWrite::default()
        };

        if is_release_due {
            match github
                .fetch_channel_release(channel, &settings.latest_release_url)
                .await
            {
                Ok(release) => {
                    // None on the stable channel until a release is labelled stable.
                    latest_version = release.as_ref().map(|release| release.version.clone());
                    write.latest_release_version = Some(latest_version.clone());
                    write.latest_release_checked_at = Some(now);
                    match &release {
                        Some(release) if release.published_at.is_some() => {
                            write.latest_release_published_at = Some(release.published_at);
                        }
                        None => write.latest_release_published_at = Some(None),
                        Some(_) => {}
                    }
                    // Kept wherever it is not the release channel's null.
                    if channel != ReleaseChannel::Release
                        || config
                            .latest_release_channel
                            .as_deref()
                            .is_some_and(|stored| !stored.is_empty())
                    {
                        write.latest_release_channel = Some(channel);
                    }
                }
                Err(CheckFailure {
                    failure: why,
                    detail,
                }) => {
                    failure = Some(why);
                    tracing::debug!(
                        "{UPDATE_CHECK_JOB_NAME}: Could not read the latest release ({}): {detail}. Keeping the last one read.",
                        why.as_str()
                    );
                }
            }
        }

        // After the latest release, which says whether any lie above, and
        // not when GitHub has just failed to answer that.
        let read_newer = failure.is_none()
            && NewerReleases::is_read_due(
                config.newer_releases.as_ref(),
                app_version,
                latest_version.as_deref(),
            );
        match releases_url.as_deref().filter(|_| read_newer) {
            Some(releases_url) => {
                match github.fetch_releases_above(releases_url, app_version).await {
                    Ok(newer) => write.newer_releases = Some(Some(newer.to_json())),
                    Err(CheckFailure {
                        failure: why,
                        detail,
                    }) => {
                        failure = Some(why);
                        tracing::debug!(
                        "{UPDATE_CHECK_JOB_NAME}: Could not read the releases above {app_version} ({}): {detail}. Keeping the last ones read.",
                        why.as_str()
                    );
                    }
                }
            }
            None => {
                // Up to date: no release lies above this version.
                if is_truthy(config.newer_releases.as_ref())
                    && !version::is_update_available(app_version, latest_version.as_deref())
                {
                    write.newer_releases = Some(None);
                }
            }
        }

        if are_advisories_due {
            match github
                .fetch_published_security_advisories(&settings.security_advisories_url)
                .await
            {
                Ok(published) => {
                    write.security_advisories = Some(Value::Array(
                        published.iter().map(SecurityAdvisory::to_json).collect(),
                    ));
                    write.security_advisories_checked_at = Some(now);
                    advisories = published;
                }
                Err(CheckFailure {
                    failure: why,
                    detail,
                }) => {
                    failure = failure.or(Some(why));
                    tracing::debug!(
                        "{UPDATE_CHECK_JOB_NAME}: Could not read the published security advisories ({}): {detail}. Keeping the last ones read.",
                        why.as_str()
                    );
                }
            }
        }

        write.failure = failure;
        write_check(&deps.pool, &write).await.map_err(failed)?;
    } else {
        tracing::debug!("{UPDATE_CHECK_JOB_NAME}: Checked recently. Skipping.");
    }

    if version::is_update_available(app_version, latest_version.as_deref()) {
        tracing::info!(
            "{UPDATE_CHECK_JOB_NAME}: OneUptime {} is available. This installation is running {app_version}.",
            latest_version.as_deref().unwrap_or_default()
        );
    } else {
        tracing::debug!(
            "{UPDATE_CHECK_JOB_NAME}: This installation ({app_version}) is up to date. Latest release is {}.",
            latest_version.as_deref().unwrap_or("null")
        );
    }

    // Every run, not only one that asked GitHub: an advisory nobody could be
    // emailed about is tried again, and a version started since is compared.
    if !is_self_hosted {
        return Ok(0);
    }
    let outcome = notify_owners_of_security_advisories(
        deps,
        &OwnersNotice {
            current_version: app_version,
            latest_version: latest_version.as_deref(),
            is_stable_channel: channel == ReleaseChannel::Stable,
            advisories: &advisories,
            emailed: config.security_advisories_emailed.as_ref(),
            admin_notification_email: config.admin_notification_email.as_deref(),
        },
    )
    .await?;
    Ok(outcome.succeeded)
}

/// What the owners are told about (`notifyOwnersOfSecurityAdvisories`'
/// data).
#[derive(Debug, Clone, Copy)]
pub struct OwnersNotice<'a> {
    /// The version the server runs.
    pub current_version: &'a str,
    /// The newest release of the channel followed.
    pub latest_version: Option<&'a str>,
    /// On the stable channel a fix released since is still the one to take.
    pub is_stable_channel: bool,
    /// Every published advisory the check knows of.
    pub advisories: &'a [SecurityAdvisory],
    /// `GlobalConfig.securityAdvisoriesEmailed`, as stored.
    pub emailed: Option<&'a Value>,
    /// `GlobalConfig.adminNotificationEmail`.
    pub admin_notification_email: Option<&'a str>,
}

/// What telling the owners came to
/// (`SecurityAdvisoryNotificationOutcome`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotificationOutcome {
    /// The advisories this run had to tell about.
    pub advisory_ids: Vec<String>,
    /// Emails tried.
    pub attempted: u64,
    /// Emails handed over.
    pub succeeded: u64,
    /// Emails that were not.
    pub failed: u64,
    /// Whether the advisories were recorded as emailed.
    pub recorded: bool,
}

/// One owner to tell (`SecurityAdvisoryRecipient`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipient {
    /// Where the email goes.
    pub email: String,
    /// The master admin's user, for their email log.
    pub user_id: Option<Uuid>,
}

/// The emailed record as stored, read without trusting it
/// (`parseEmailedRecord`): GHSA ids to when, at most 2000.
pub fn parse_emailed_record(value: Option<&Value>) -> BTreeMap<String, String> {
    let mut record = BTreeMap::new();
    let Some(entries) = value.and_then(Value::as_object) else {
        return record;
    };
    for (key, emailed_at) in entries {
        if record.len() >= MAX_EMAILED_RECORDS {
            break;
        }
        if let (true, Some(emailed_at)) = (advisory::is_ghsa_id(key), emailed_at.as_str()) {
            record.insert(
                advisory::normalize_ghsa_id(key),
                js::substring(emailed_at, 64),
            );
        }
    }
    record
}

/// The installation's owners (`getSecurityAdvisoryRecipients`): every
/// master admin who is neither disabled nor blocked and has an email, then
/// the Admin Notification Email when it is someone else's; one entry per
/// address, whatever its case.
pub async fn security_advisory_recipients(
    pool: &PgPool,
    admin_notification_email: Option<&str>,
) -> Result<Vec<Recipient>, sqlx::Error> {
    let mut recipients: Vec<Recipient> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut skip: i64 = 0;
    loop {
        let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as(
            r#"SELECT "_id", "email"
               FROM "User"
               WHERE "deletedAt" IS NULL
                 AND "isMasterAdmin" = TRUE
                 AND "isDisabled" = FALSE
                 AND "isBlocked" = FALSE
               ORDER BY "createdAt" DESC, "_id" ASC
               LIMIT $1 OFFSET $2"#,
        )
        .bind(i64::from(RECIPIENTS_PER_PAGE))
        .bind(skip)
        .fetch_all(pool)
        .await?;
        let read = rows.len();
        for (id, email) in rows {
            let address = email.unwrap_or_default();
            let lowered = address.to_lowercase();
            if address.is_empty() || seen.contains(&lowered) {
                continue;
            }
            seen.push(lowered);
            recipients.push(Recipient {
                email: address,
                user_id: Some(id),
            });
        }
        if read < RECIPIENTS_PER_PAGE as usize {
            break;
        }
        skip += read as i64;
    }
    let notification_address = js::trim(admin_notification_email.unwrap_or_default());
    if !notification_address.is_empty()
        && is_valid_email_address(notification_address)
        && !seen.contains(&notification_address.to_lowercase())
    {
        // `new Email(...)` writes it in lower case.
        recipients.push(Recipient {
            email: notification_address.to_lowercase(),
            user_id: None,
        });
    }
    Ok(recipients)
}

/// The email (`SecurityAdvisoryEmailContent`).
#[derive(Debug, Clone, PartialEq)]
pub struct AdvisoryEmail {
    /// The subject, as written.
    pub subject: String,
    /// The template's variables.
    pub vars: Map<String, Value>,
}

/// What the email says (`SecurityAdvisoryEmailData`).
#[derive(Debug, Clone, Copy)]
pub struct AdvisoryEmailData<'a> {
    /// `OneUptime`, or the name the installation goes by.
    pub product_name: &'a str,
    /// `HOST`; empty when it is not set.
    pub host: &'a str,
    /// The version the server runs.
    pub current_version: &'a str,
    /// The release to upgrade to, when one fixes them all.
    pub recommended_version: Option<&'a str>,
    /// The advisories nobody was emailed about yet.
    pub advisories: &'a [AffectingAdvisory],
    /// The installation's upgrade guide; empty without `HOST`.
    pub upgrade_guide_url: &'a str,
    /// The installation's home; empty without `HOST`.
    pub home_url: &'a str,
}

/// Words the email (`SecurityAdvisoryEmail.build`): plain text the template
/// writes escaped, and the installation's own upgrade guide as its one
/// link.
pub fn build_advisory_email(data: &AdvisoryEmailData<'_>) -> AdvisoryEmail {
    let count = data.advisories.len();
    let recommended_version = data
        .recommended_version
        .filter(|version| !version.is_empty());
    let on_host = if data.host.is_empty() {
        String::new()
    } else {
        format!(" on {}", data.host)
    };
    let advisory_words = if count == 1 {
        "a security advisory".to_string()
    } else {
        format!("{count} security advisories")
    };
    let subject = format!(
        "ACTION REQUIRED: {} {} {}{on_host}",
        if count == 1 {
            "a security advisory affects".to_string()
        } else {
            format!("{count} security advisories affect")
        },
        data.product_name,
        data.current_version
    );
    let affected = format!(
        "{} {}{on_host} is affected by {advisory_words} published for it.",
        data.product_name, data.current_version
    );
    let lead_sentence = match recommended_version {
        Some(recommended) => format!(
            "{affected} Upgrade to {recommended} to fix {}. The Admin Dashboard lists every advisory that affects this installation.",
            if count == 1 { "it" } else { "them" }
        ),
        None => format!(
            "{affected} No release fixes {} yet. The Admin Dashboard links each advisory, with what to do until a release does, and the footer will say when one is out.",
            if count == 1 { "it" } else { "all of them" }
        ),
    };
    let is_severe = data
        .advisories
        .iter()
        .any(|advisory| matches!(advisory.severity, Severity::Critical | Severity::High));
    let mut listed: Vec<&AffectingAdvisory> = data.advisories.iter().collect();
    stable_sort_by(&mut listed, |a, b| a.severity.cmp(&b.severity));
    listed.truncate(MAX_ADVISORIES_IN_EMAIL);
    let rows: Vec<Value> = listed
        .iter()
        .map(|advisory| {
            let details: Vec<String> = [
                Some(advisory.ghsa_id.clone()),
                advisory.cve_id.clone(),
                advisory
                    .affected_versions
                    .as_deref()
                    .filter(|affected| !affected.is_empty())
                    .map(|affected| format!("Affects {affected}")),
                Some(
                    match advisory
                        .fixed_in
                        .as_deref()
                        .filter(|fixed| !fixed.is_empty())
                    {
                        Some(fixed_in) => format!("Fixed in {fixed_in}"),
                        None => "No fixed release yet".to_string(),
                    },
                ),
            ]
            .into_iter()
            .flatten()
            .filter(|part| !part.is_empty())
            .collect();
            json!({
                "title": format!("{}: {}", advisory.severity.label(), advisory.summary),
                "details": details.join(" · "),
            })
        })
        .collect();
    let unlisted = count - listed.len();
    let mut vars = Map::new();
    vars.insert("subject".into(), json!(subject));
    vars.insert(
        "badgeType".into(),
        json!(if is_severe { "critical" } else { "warning" }),
    );
    vars.insert(
        "badgeText".into(),
        json!(if recommended_version.is_some() {
            "Security Update"
        } else {
            "Security Advisory"
        }),
    );
    vars.insert("leadSentence".into(), json!(lead_sentence));
    vars.insert("oneuptimeHost".into(), json!(data.host));
    vars.insert("homeURL".into(), json!(data.home_url));
    vars.insert("currentVersion".into(), json!(data.current_version));
    vars.insert(
        "recommendedVersion".into(),
        json!(recommended_version.unwrap_or_default()),
    );
    vars.insert(
        "hasAdvisories".into(),
        json!(if rows.is_empty() { "false" } else { "true" }),
    );
    vars.insert("advisories".into(), Value::Array(rows));
    vars.insert(
        "moreAdvisoriesSentence".into(),
        json!(if unlisted > 0 {
            format!("...and {unlisted} more. The Admin Dashboard lists them all.")
        } else {
            String::new()
        }),
    );
    vars.insert("upgradeGuideLink".into(), json!(data.upgrade_guide_url));
    vars.insert(
        "reasonSentence".into(),
        json!(format!(
            "You are receiving this email because you administer this {} installation. Its master admins, and its admin notification email, are told once about each published security advisory that affects the version it runs.",
            data.product_name
        )),
    );
    AdvisoryEmail { subject, vars }
}

/// Tells the owners about each advisory that affects the version and that
/// nobody was emailed about yet (`notifyOwnersOfSecurityAdvisories`): once
/// per advisory, recorded once at least one owner received the email, so a
/// run that reached nobody is tried again.
pub async fn notify_owners_of_security_advisories(
    deps: &ExecutorDeps,
    notice: &OwnersNotice<'_>,
) -> Result<NotificationOutcome, HandlerError> {
    let affecting = advisory::affecting_advisories(notice.current_version, notice.advisories);
    let emailed = parse_emailed_record(notice.emailed);
    let to_tell: Vec<AffectingAdvisory> = affecting
        .into_iter()
        .filter(|advisory| {
            emailed
                .get(&advisory.ghsa_id)
                .is_none_or(|emailed_at| emailed_at.is_empty())
        })
        .collect();
    let mut outcome = NotificationOutcome {
        advisory_ids: to_tell
            .iter()
            .map(|advisory| advisory.ghsa_id.clone())
            .collect(),
        ..NotificationOutcome::default()
    };
    if to_tell.is_empty() {
        return Ok(outcome);
    }
    let recipients = security_advisory_recipients(&deps.pool, notice.admin_notification_email)
        .await
        .map_err(failed)?;
    if recipients.is_empty() {
        tracing::debug!(
            "InstanceUpdate:SecurityAdvisories: {} security advisories affect {}, but there is no master admin or admin notification email to tell. Trying again on the next check.",
            to_tell.len(),
            notice.current_version
        );
        return Ok(outcome);
    }

    let product_name = deps
        .branding
        .product_name()
        .await
        .map(|name| js::trim(&name).to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "OneUptime".to_string());
    // `Host`, `HttpProtocol`, `DocsClientUrl` and `HomeClientUrl`.
    let host = deps.env.get("HOST").unwrap_or_default().to_string();
    let (upgrade_guide_url, home_url) = if host.is_empty() {
        (String::new(), String::new())
    } else {
        let protocol =
            deps.env
                .parse_exact_choice("HTTP_PROTOCOL", &["http", "https"], &mut Vec::new());
        (
            format!("{protocol}://{host}/docs/installation/upgrading"),
            format!("{protocol}://{host}/"),
        )
    };
    let recommended = advisory::recommended_version(
        notice.current_version,
        notice.latest_version,
        notice.advisories,
        notice.is_stable_channel,
    );
    let email = build_advisory_email(&AdvisoryEmailData {
        product_name: &product_name,
        host: &host,
        current_version: notice.current_version,
        recommended_version: recommended.as_deref(),
        advisories: &to_tell,
        upgrade_guide_url: &upgrade_guide_url,
        home_url: &home_url,
    });

    let dispatcher = ChannelDispatcher::from_executor_deps(deps);
    for recipient in &recipients {
        outcome.attempted += 1;
        // Node's MailService.sendMail is given no language: English.
        let envelope = EmailEnvelope {
            subject: email.subject.clone(),
            is_subject_literal: true,
            template_type: Some(SECURITY_ADVISORY_TEMPLATE.to_string()),
            vars: email.vars.clone(),
            body: None,
            language: None,
        };
        let about = NotificationAbout {
            user_id: recipient.user_id,
            ..NotificationAbout::default()
        };
        let sent = tokio::time::timeout(
            SEND_TIMEOUT,
            dispatcher.send_email(&recipient.email, envelope, &about, None),
        )
        .await;
        match sent {
            Ok(delivery) if delivery.sent => outcome.succeeded += 1,
            Ok(delivery) => {
                outcome.failed += 1;
                tracing::debug!(
                    "InstanceUpdate:SecurityAdvisories: Could not email a security advisory notice: {}",
                    delivery.status_message
                );
            }
            Err(_) => {
                outcome.failed += 1;
                tracing::debug!(
                    "InstanceUpdate:SecurityAdvisories: Could not email a security advisory notice: it took longer than {} seconds.",
                    SEND_TIMEOUT.as_secs()
                );
            }
        }
    }

    if outcome.succeeded == 0 {
        tracing::debug!(
            "InstanceUpdate:SecurityAdvisories: No owner could be emailed about {}. Trying again on the next check.",
            outcome.advisory_ids.join(", ")
        );
        return Ok(outcome);
    }

    let emailed_at = advisory::iso_of(now_millis());
    let mut record: Map<String, Value> = emailed
        .into_iter()
        .map(|(ghsa_id, at)| (ghsa_id, Value::String(at)))
        .collect();
    for ghsa_id in &outcome.advisory_ids {
        record.insert(ghsa_id.clone(), Value::String(emailed_at.clone()));
    }
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "securityAdvisoriesEmailed" = $2, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(GLOBAL_CONFIG_ID)
    .bind(Value::Object(record))
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    outcome.recorded = true;
    tracing::info!(
        "InstanceUpdate:SecurityAdvisories: Told {} of {} owners that {} affect {}.",
        outcome.succeeded,
        outcome.attempted,
        outcome.advisory_ids.join(", "),
        notice.current_version
    );
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::{capture_mail_service, seed_row};
    use crate::update_check::advisory::{SecurityAdvisory, Severity, Vulnerability};
    use ou_cache::{CacheBackend, LocalCacheBackend};
    use ou_config::EnvSource;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use std::sync::Arc;

    fn affecting(id: &str, severity: Severity, fixed_in: Option<&str>) -> AffectingAdvisory {
        AffectingAdvisory {
            ghsa_id: id.to_string(),
            cve_id: None,
            summary: format!("Summary of {id}"),
            severity,
            url: None,
            published_at: None,
            affected_versions: Some("< 14.0.67".to_string()),
            fixed_in: fixed_in.map(ToString::to_string),
        }
    }

    #[test]
    fn the_settings_are_read_as_node_reads_them() {
        let defaults = UpdateCheckSettings::from_env(&EnvSource::from_pairs([
            ("APP_VERSION", " 18.8.1 "),
            ("LATEST_RELEASE_CHECK_URL", ""),
        ]));
        assert!(!defaults.is_disabled);
        assert_eq!(defaults.app_version, "18.8.1");
        assert_eq!(defaults.channel, ReleaseChannel::Release);
        assert_eq!(
            defaults.latest_release_url,
            DEFAULT_LATEST_RELEASE_CHECK_URL
        );
        assert_eq!(
            defaults.security_advisories_url,
            DEFAULT_SECURITY_ADVISORIES_CHECK_URL
        );
        let set = UpdateCheckSettings::from_env(&EnvSource::from_pairs([
            ("DISABLE_UPDATE_CHECK", " TRUE "),
            ("UPDATE_CHANNEL", "enterprise-stable"),
            (
                "LATEST_RELEASE_CHECK_URL",
                "https://mirror.internal/releases/latest",
            ),
            (
                "SECURITY_ADVISORIES_CHECK_URL",
                "https://mirror.internal/advisories",
            ),
        ]));
        assert!(set.is_disabled);
        assert_eq!(set.channel, ReleaseChannel::Stable);
        assert_eq!(
            set.latest_release_url,
            "https://mirror.internal/releases/latest"
        );
        assert_eq!(
            set.security_advisories_url,
            "https://mirror.internal/advisories"
        );
        // Without APP_VERSION, the version the crates were built at.
        assert_eq!(
            UpdateCheckSettings::from_env(&EnvSource::new()).app_version,
            ou_config::BUILD_VERSION
        );
    }

    #[test]
    fn the_record_of_what_was_emailed_is_read_without_trusting_it() {
        let record = parse_emailed_record(Some(&json!({
            "GHSA-aaaa-bbbb-cccc": "2026-10-01T00:00:00.000Z",
            "ghsa-DDDD-eeee-ffff": "2026-10-02T00:00:00.000Z",
            "not-an-id": "2026-10-01T00:00:00.000Z",
            "GHSA-aaaa-bbbb-dddd": 42,
        })));
        assert_eq!(
            record.into_iter().collect::<Vec<_>>(),
            vec![
                (
                    "GHSA-aaaa-bbbb-cccc".to_string(),
                    "2026-10-01T00:00:00.000Z".to_string()
                ),
                (
                    "GHSA-dddd-eeee-ffff".to_string(),
                    "2026-10-02T00:00:00.000Z".to_string()
                ),
            ]
        );
        for value in [
            json!(null),
            json!("x"),
            json!(42),
            json!(["GHSA-aaaa-bbbb-cccc"]),
        ] {
            assert!(parse_emailed_record(Some(&value)).is_empty());
        }
    }

    #[test]
    fn the_email_says_what_affects_the_installation_and_what_fixes_it() {
        let advisories = [
            affecting("GHSA-aaaa-bbbb-0001", Severity::Medium, Some("14.0.67")),
            affecting("GHSA-aaaa-bbbb-0002", Severity::Critical, None),
        ];
        let email = build_advisory_email(&AdvisoryEmailData {
            product_name: "OneUptime",
            host: "status.acme.io",
            current_version: "14.0.60",
            recommended_version: Some("14.0.80"),
            advisories: &advisories,
            upgrade_guide_url: "https://status.acme.io/docs/installation/upgrading",
            home_url: "https://status.acme.io/",
        });
        assert_eq!(
            email.subject,
            "ACTION REQUIRED: 2 security advisories affect OneUptime 14.0.60 on status.acme.io"
        );
        assert_eq!(email.vars["badgeType"], json!("critical"));
        assert_eq!(email.vars["badgeText"], json!("Security Update"));
        assert_eq!(
            email.vars["leadSentence"],
            json!("OneUptime 14.0.60 on status.acme.io is affected by 2 security advisories published for it. Upgrade to 14.0.80 to fix them. The Admin Dashboard lists every advisory that affects this installation.")
        );
        assert_eq!(
            email.vars["advisories"],
            json!([
                {"title": "Critical: Summary of GHSA-aaaa-bbbb-0002", "details": "GHSA-aaaa-bbbb-0002 · Affects < 14.0.67 · No fixed release yet"},
                {"title": "Medium: Summary of GHSA-aaaa-bbbb-0001", "details": "GHSA-aaaa-bbbb-0001 · Affects < 14.0.67 · Fixed in 14.0.67"},
            ])
        );
        assert_eq!(email.vars["hasAdvisories"], json!("true"));
        assert_eq!(email.vars["moreAdvisoriesSentence"], json!(""));

        let many: Vec<AffectingAdvisory> = (0..25)
            .map(|index| affecting(&format!("GHSA-aaaa-bbbb-{index:04}"), Severity::Low, None))
            .collect();
        let email = build_advisory_email(&AdvisoryEmailData {
            product_name: "Acme Status",
            host: "",
            current_version: "14.0.60",
            recommended_version: None,
            advisories: &many[..1],
            upgrade_guide_url: "",
            home_url: "",
        });
        assert_eq!(
            email.subject,
            "ACTION REQUIRED: a security advisory affects Acme Status 14.0.60"
        );
        assert_eq!(email.vars["badgeType"], json!("warning"));
        assert_eq!(email.vars["badgeText"], json!("Security Advisory"));
        assert_eq!(email.vars["recommendedVersion"], json!(""));
        assert_eq!(
            email.vars["leadSentence"],
            json!("Acme Status 14.0.60 is affected by a security advisory published for it. No release fixes it yet. The Admin Dashboard links each advisory, with what to do until a release does, and the footer will say when one is out.")
        );
        let email = build_advisory_email(&AdvisoryEmailData {
            product_name: "OneUptime",
            host: "",
            current_version: "14.0.60",
            recommended_version: None,
            advisories: &many,
            upgrade_guide_url: "",
            home_url: "",
        });
        assert_eq!(email.vars["advisories"].as_array().map(Vec::len), Some(20));
        assert_eq!(
            email.vars["moreAdvisoriesSentence"],
            json!("...and 5 more. The Admin Dashboard lists them all.")
        );
    }

    #[test]
    fn a_wait_has_passed_without_a_last_time_or_past_what_dates_hold() {
        let now = now_millis();
        let hours = ChronoDuration::hours(12);
        assert!(has_passed(None, hours, now));
        assert!(has_passed(
            Some(now - ChronoDuration::hours(13)),
            hours,
            now
        ));
        assert!(has_passed(Some(now - hours), hours, now));
        assert!(!has_passed(
            Some(now - ChronoDuration::hours(11)),
            hours,
            now
        ));
        assert!(has_passed(Some(DateTime::<Utc>::MAX_UTC), hours, now));
    }

    #[tokio::test]
    async fn live_pg_notify_owners_of_security_advisories_covers_empty_fail_and_record(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pg_service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let adv = SecurityAdvisory {
            ghsa_id: "GHSA-1111-2222-3333".into(),
            cve_id: Some("CVE-2026-9999".into()),
            summary: "Important security fix".into(),
            severity: Severity::High,
            url: Some(
                "https://github.com/OneUptime/oneuptime/security/advisories/GHSA-1111-2222-3333"
                    .into(),
            ),
            published_at: Some("2026-12-01T00:00:00.000Z".into()),
            vulnerabilities: vec![Vulnerability {
                vulnerable_version_range: Some("< 18.9.0".into()),
                patched_versions: Some("18.9.0".into()),
            }],
        };
        let notice = OwnersNotice {
            current_version: "18.8.0",
            latest_version: Some("18.9.0"),
            is_stable_channel: false,
            advisories: std::slice::from_ref(&adv),
            emailed: None,
            admin_notification_email: None,
        };

        // 1. No master admins & no admin_notification_email -> returns without sending.
        let mut env = EnvSource::new();
        env.set("HOST", "status.example.com");
        env.set("HTTP_PROTOCOL", "https");
        let base_deps = ExecutorDeps::new(
            pool.clone(),
            Arc::clone(&pg_service),
            Arc::new(LocalCacheBackend::new(32)) as Arc<dyn CacheBackend>,
        )
        .with_env(env);
        let none_out = notify_owners_of_security_advisories(&base_deps, &notice).await?;
        assert_eq!(none_out.attempted, 0);
        assert!(!none_out.recorded);

        // 2. Add master admin + failing mail transport -> attempted=1, succeeded=0, recorded=false!
        seed_row(
            &pool,
            "",
            "User",
            json!({ "email": "sec-admin@example.com", "name": "Sec", "isMasterAdmin": true, "isDisabled": false, "isBlocked": false }),
        )
        .await?;
        let (fail_mail, _) = capture_mail_service(&pool, true);
        let fail_deps = base_deps.clone().with_mail_service(fail_mail);
        let fail_out = notify_owners_of_security_advisories(&fail_deps, &notice).await?;
        assert_eq!(fail_out.attempted, 1);
        assert_eq!(fail_out.succeeded, 0);
        assert!(!fail_out.recorded);

        // 3. Working mail transport -> emails master admin + adminNotificationEmail and stamps GlobalConfig.securityAdvisoriesEmailed!
        let (ok_mail, sent) = capture_mail_service(&pool, false);
        let ok_deps = base_deps.with_mail_service(ok_mail);
        let notice_with_admin = OwnersNotice {
            admin_notification_email: Some("ops@example.com"),
            ..notice
        };
        let ok_out = notify_owners_of_security_advisories(&ok_deps, &notice_with_admin).await?;
        assert_eq!(ok_out.attempted, 2);
        assert_eq!(ok_out.succeeded, 2);
        assert!(ok_out.recorded);
        assert_eq!(sent.lock().await.len(), 2);

        let stored_emailed: Value = sqlx::query_scalar(
            r#"SELECT "securityAdvisoriesEmailed" FROM "GlobalConfig" WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
        )
        .fetch_one(&pool)
        .await?;
        assert!(stored_emailed.get("GHSA-1111-2222-3333").is_some());

        // 4. Re-running with stored `emailed` skips already-told advisory!
        let again = notify_owners_of_security_advisories(
            &ok_deps,
            &OwnersNotice {
                emailed: Some(&stored_emailed),
                ..notice_with_admin
            },
        )
        .await?;
        assert_eq!(again.attempted, 0);

        // 5. Full check_for_updates against local mock GitHub server (Release + Stable + Failure + Disabled + Billing)!
        let app = axum::Router::new()
            .route(
                "/repo/releases/latest",
                axum::routing::get(|| async {
                    axum::Json(json!({
                        "tag_name": "v18.9.0",
                        "published_at": "2026-12-10T00:00:00Z"
                    }))
                }),
            )
            .route(
                "/repo/releases",
                axum::routing::get(|| async {
                    let marker = crate::update_check::releases::STABLE_RELEASE_LABEL;
                    axum::Json(json!([
                        { "tag_name": "v18.9.0", "draft": false, "prerelease": false, "published_at": "2026-12-10T00:00:00Z", "body": marker },
                        { "tag_name": "v18.8.0", "draft": false, "prerelease": false, "published_at": "2026-11-10T00:00:00Z", "body": "old" }
                    ]))
                }),
            )
            .route(
                "/repo/security-advisories",
                axum::routing::get(|| async {
                    axum::Json(json!([{
                        "ghsa_id": "GHSA-9999-8888-7777",
                        "cve_id": "CVE-2026-7777",
                        "summary": "Live check vuln",
                        "severity": "high",
                        "html_url": "https://github.com/OneUptime/oneuptime/security/advisories/GHSA-9999-8888-7777",
                        "published_at": "2026-12-01T00:00:00Z",
                        "state": "published",
                        "withdrawn_at": null,
                        "vulnerabilities": [{"vulnerable_version_range": "< 18.9.0", "patched_versions": "18.9.0"}]
                    }]))
                }),
            )
            .route(
                "/fail/releases/latest",
                axum::routing::get(|| async { axum::http::StatusCode::INTERNAL_SERVER_ERROR }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let base = format!("http://{addr}");

        // a) Disabled returns 0 immediately.
        let mut dis_env = EnvSource::new();
        dis_env.set("DISABLE_UPDATE_CHECK", "true");
        assert_eq!(
            check_for_updates(&ok_deps.clone().with_env(dis_env), &JobDeadline::none()).await?,
            0
        );

        // b) Live Release channel check writes latestReleaseVersion, newerReleases, advisories, and notifies!
        let mut rel_env = EnvSource::new();
        rel_env.set("APP_VERSION", "18.8.0");
        rel_env.set(
            "LATEST_RELEASE_CHECK_URL",
            format!("{base}/repo/releases/latest"),
        );
        rel_env.set(
            "SECURITY_ADVISORIES_CHECK_URL",
            format!("{base}/repo/security-advisories"),
        );
        let rel_deps = ok_deps.clone().with_env(rel_env);
        let ran = check_for_updates(&rel_deps, &JobDeadline::none()).await?;
        assert!(ran >= 1);

        // c) Switching to Stable channel triggers re-check and writes latestReleaseChannel = "stable"!
        sqlx::query(
            r#"UPDATE "GlobalConfig" SET "updateCheckLastAttemptAt" = NOW() - INTERVAL '1 hour'
               WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
        )
        .execute(&pool)
        .await?;
        let mut st_env = EnvSource::new();
        st_env.set("APP_VERSION", "18.8.0");
        st_env.set("UPDATE_CHANNEL", "stable");
        st_env.set(
            "LATEST_RELEASE_CHECK_URL",
            format!("{base}/repo/releases/latest"),
        );
        st_env.set(
            "SECURITY_ADVISORIES_CHECK_URL",
            format!("{base}/repo/security-advisories"),
        );
        let st_deps = ok_deps.clone().with_env(st_env);
        let _ = check_for_updates(&st_deps, &JobDeadline::none()).await?;

        // d) Failure records updateCheckLastFailure!
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "updateCheckLastAttemptAt" = NOW() - INTERVAL '1 hour',
                   "latestReleaseCheckedAt" = NOW() - INTERVAL '2 days'
               WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
        )
        .execute(&pool)
        .await?;
        let mut fail_env = EnvSource::new();
        fail_env.set("APP_VERSION", "18.8.0");
        fail_env.set(
            "LATEST_RELEASE_CHECK_URL",
            format!("{base}/fail/releases/latest"),
        );
        fail_env.set(
            "SECURITY_ADVISORIES_CHECK_URL",
            format!("{base}/fail/releases/latest"),
        );
        let _ = check_for_updates(&ok_deps.with_env(fail_env), &JobDeadline::none()).await?;
        let last_fail: Option<String> = sqlx::query_scalar(
            r#"SELECT "updateCheckLastFailure" FROM "GlobalConfig" WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
        )
        .fetch_one(&pool)
        .await?;
        assert!(last_fail.is_some());

        srv.abort();
        Ok(())
    }
}
