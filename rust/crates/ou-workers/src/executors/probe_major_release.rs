//! `Probe:NotifyMajorReleaseBehind`: telling a custom probe's owners once when it falls a major
//! release behind the OneUptime it reports to (#9977), as Node's
//! `Workers/Jobs/Probe/NotifyMajorReleaseBehind.ts` did. Once a day, every connected custom
//! probe is read against this OneUptime's release (`APP_VERSION`) by the rules of [`decide`]:
//!
//! - one a major release or more behind, whose owners were not told of OneUptime's major
//!   release yet, has them told - which probe, how far behind it is, what it misses until it is
//!   updated and how to update it - and that release kept on it
//!   (`Probe.majorVersionBehindNotifiedFor`), so it is not told of again the next day;
//! - one that runs OneUptime's major release again has what was told forgotten, so it is told
//!   again when it next falls behind;
//! - nothing at all while this OneUptime runs a test or pre-release build, and never a global
//!   probe.
//!
//! Told are the probe's owners - its owner users, and the members of its owner teams - or, when
//! it has none, the project's owners in their place, each under their "Probe a major release
//! behind" setting, on every channel it has on.
//!
//! Told once, however the worker stops: whom a notice is to tell is written first
//! (`OwnerNotificationDelivery`), then the probe is taken - its major release kept, by a
//! compare-and-set, so of two runs at once only one tells - then each owner is told. A run that
//! stops part way leaves its owners to the next run, which takes them up before anything else.
//! Each notice is the probe's on the day it went out (its occurrence), so a probe that falls
//! behind again after it was forgotten is a notice of its own. A probe whose owners cannot be
//! read, or are nobody, is not taken: it is tried again the next day.

use crate::catalog::JobExecutionResult;
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::owner_notifications::{
    build_whatsapp_payload, resolve_project_owner_user_ids, resolve_resource_owners,
    start_telling_owner, DeliveryRowParams,
};
use crate::executors::support::{failed, ExecutorDeps};
use crate::owner_dispatch::owner_delivery_left_alone_since;
use crate::owner_words::{call, sms, OwnerPush};
use crate::update_check::version::{self, ParsedVersion};
use crate::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService,
};
use chrono::{DateTime, Utc};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::whatsapp_templates::WhatsAppTemplateId;
use ou_runtime::job_failures::one_failed;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::cmp::Ordering;
use std::collections::HashMap;
use uuid::Uuid;

/// The job's name.
pub const PROBE_MAJOR_RELEASE_JOB_NAME: &str = "Probe:NotifyMajorReleaseBehind";

/// The notification setting a probe's owners turn these notices on and off with
/// (`NotificationSettingEventType.SEND_PROBE_MAJOR_RELEASE_BEHIND_OWNER_NOTIFICATION`).
pub const EVENT_PROBE_MAJOR_RELEASE_BEHIND: &str =
    "Send notification when a custom probe I own falls a major release behind OneUptime";

/// `OwnerNotificationKind.ProbeMajorReleaseBehind`.
pub const PROBE_MAJOR_RELEASE_DELIVERY_KIND: &str = "ProbeMajorReleaseBehind";

/// How many probes a page reads (`PROBE_MAJOR_RELEASE_PAGE_SIZE`).
const PAGE_SIZE: i64 = 500;
/// How many notices a stopped run left one run takes up, at most (`TAKEN_UP_PER_RUN_AT_MOST`).
const TAKEN_UP_PER_RUN_AT_MOST: i64 = 100;
/// The docs' Update a probe section, on this installation's own docs.
const UPDATE_A_PROBE_DOCS_PATH: &str = "/docs/probe/custom-probe#update-a-probe";
/// The version every development build reports, which names no release.
const DEVELOPMENT_VERSION: (u64, u64, u64) = (1, 0, 0);
/// The first release a probe says on every request, which came with one-time codes
/// (`FIRST_PROBE_VERSION_THAT_SAYS_ITS_RELEASE`).
const FIRST_PROBE_VERSION_THAT_SAYS_ITS_RELEASE: &str = "17.1.0";
const FIRST_RELEASE_THAT_SAYS_ITSELF: (u64, u64, u64) = (17, 1, 0);

// ============================================================================
// The release a probe runs (Types/Probe/ProbeReportedVersion, ProbeMajorReleaseNotice)
// ============================================================================

/// What a probe does only from some release on: what it misses until it is updated
/// (`ProbeFeature`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeFeature {
    /// The one-time codes of one-time code (TOTP) monitor secrets.
    OneTimeCodes,
    /// An API monitor's request body that is a JSON array, a single value or text.
    AnyRequestBody,
    /// The LDAP answer that a Port monitor needs from a directory.
    LdapAnswer,
}

impl ProbeFeature {
    const ALL: [Self; 3] = [Self::OneTimeCodes, Self::AnyRequestBody, Self::LdapAnswer];

    /// The first release that has it (`PROBE_FEATURE_FIRST_RELEASES`).
    const fn first_release(self) -> (u64, u64, u64) {
        match self {
            Self::OneTimeCodes => FIRST_RELEASE_THAT_SAYS_ITSELF,
            Self::AnyRequestBody => (17, 2, 1),
            Self::LdapAnswer => (18, 8, 0),
        }
    }

    /// What a probe without it misses, as its page says it (`PROBE_MISSED_FEATURE_SENTENCES`).
    const fn missed_sentence(self) -> &'static str {
        match self {
            Self::OneTimeCodes => "Too old to make one-time codes. Monitors that use a one-time code secret fail their check on this probe until it is updated.",
            Self::AnyRequestBody => "Too old to send a request body that is a JSON array, a single value or text. API monitors with such a body fail their check on this probe until it is updated.",
            Self::LdapAnswer => "Too old to ask for an LDAP answer. Port monitors that need one fail their check on this probe until it is updated.",
        }
    }

    /// The monitors that fail on a probe without it (`PROBE_MISSED_FEATURE_MONITORS`).
    const fn missed_monitors(self) -> &'static str {
        match self {
            Self::OneTimeCodes => "monitors that use a one-time code secret",
            Self::AnyRequestBody => "API monitors with a request body other than a JSON object",
            Self::LdapAnswer => "Port monitors that need an LDAP answer",
        }
    }
}

/// What is read of a probe to tell which release it runs (`ProbeReleaseRead`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeRelease<'a> {
    /// Whether it is a global probe.
    pub is_global_probe: bool,
    /// The release it last said it runs (`Probe.reportedVersion`).
    pub reported_version: Option<&'a str>,
    /// Whether it ever connected (`Probe.lastAlive`).
    pub has_connected: bool,
}

/// How many major releases a custom probe is behind the OneUptime it reports to
/// (`ProbeMajorReleaseLag`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MajorReleaseLag {
    /// How many: 1 or more.
    pub major_releases_behind: u64,
    /// Whether that is the least it is behind: a probe that has connected and says no release
    /// is older than the first release that says one, by how much nothing says.
    pub is_at_least: bool,
    /// The major release of the OneUptime it reports to: 18 for 18.2.0.
    pub server_major: u64,
    /// That OneUptime's release, written canonically.
    pub server_release: String,
    /// The probe's release, written canonically; none when it says none.
    pub probe_release: Option<String>,
}

/// What to do for a probe today (`ProbeMajorReleaseNoticeDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoticeDecision {
    /// Tell its owners: it is behind a major release they were not told of.
    Tell(MajorReleaseLag),
    /// Forget what they were told: it runs OneUptime's major release again.
    Forget,
    /// Nothing: told already, never told and not behind, or it cannot be told.
    Nothing,
}

fn numbers(version: &ParsedVersion) -> (u64, u64, u64) {
    (version.major, version.minor, version.patch)
}

/// The release this OneUptime runs, when probes are compared with it: not a test, pre-release
/// or development build.
fn comparable_server_release(server_version: &str) -> Option<ParsedVersion> {
    version::parse(server_version)
        .filter(|server| server.prerelease.is_none() && numbers(server) != DEVELOPMENT_VERSION)
}

impl ProbeRelease<'_> {
    /// What the probe said, trimmed: nothing when it said nothing.
    fn reported(&self) -> Option<&str> {
        self.reported_version
            .map(str::trim)
            .filter(|reported| !reported.is_empty())
    }

    /// How many major releases it is behind (`getMajorReleaseLag`): none when it is not a major
    /// release behind, or that cannot be told - a global probe, a OneUptime that runs no
    /// release, a probe that never connected or runs a build that is no release. An update
    /// within a major release is said on its page, not told.
    pub fn major_release_lag(&self, server_version: &str) -> Option<MajorReleaseLag> {
        if self.is_global_probe {
            return None;
        }
        let server = comparable_server_release(server_version)?;
        let (newest_major, is_at_least, probe_release) = match self.reported() {
            Some(reported) => {
                let probe = version::parse(reported)?;
                // Compared by the release alone: a pre-release build of the server's own
                // release is level with it.
                if numbers(&probe).cmp(&numbers(&server)) != Ordering::Less {
                    return None;
                }
                (probe.major, false, version::canonicalize(reported))
            }
            // Older than the first release that says one, so than any OneUptime from it on: at
            // most of that release's major.
            None if self.has_connected && FIRST_RELEASE_THAT_SAYS_ITSELF <= numbers(&server) => {
                (FIRST_RELEASE_THAT_SAYS_ITSELF.0, true, None)
            }
            None => return None,
        };
        let major_releases_behind = server.major.checked_sub(newest_major)?;
        (major_releases_behind > 0).then(|| MajorReleaseLag {
            major_releases_behind,
            is_at_least,
            server_major: server.major,
            server_release: format!("{}.{}.{}", server.major, server.minor, server.patch),
            probe_release,
        })
    }

    /// What it cannot do until it is updated (`getMissedFeatures`): nothing for a probe whose
    /// release cannot be told.
    pub fn missed_features(&self) -> Vec<ProbeFeature> {
        ProbeFeature::ALL
            .into_iter()
            .filter(|feature| match self.reported() {
                // A test or pre-release build carries the number of the release it leads up to:
                // whether it has a feature cannot be told from it.
                Some(reported) => version::parse(reported).is_some_and(|probe| {
                    probe.prerelease.is_none() && numbers(&probe) < feature.first_release()
                }),
                None => {
                    !self.is_global_probe
                        && self.has_connected
                        && feature.first_release() >= FIRST_RELEASE_THAT_SAYS_ITSELF
                }
            })
            .collect()
    }

    /// Whether it is known to run the major release of the OneUptime it reports to, or a later
    /// one (`isOnServerMajorRelease`): never on a guess.
    pub fn is_on_server_major_release(&self, server_version: &str) -> bool {
        if self.is_global_probe {
            return false;
        }
        let server = version::parse(server_version).filter(|server| server.prerelease.is_none());
        let probe = self.reported().and_then(version::parse);
        matches!((server, probe), (Some(server), Some(probe)) if probe.major >= server.major)
    }
}

/// What to do for a probe today (`ProbeMajorReleaseNoticeUtil.decide`): one told of a major
/// release of OneUptime is told again only of a later one; told of none, of the one it is
/// behind.
pub fn decide(
    probe: &ProbeRelease<'_>,
    notified_for: Option<i32>,
    server_version: &str,
) -> NoticeDecision {
    let notified_for = told_of(notified_for);
    match probe.major_release_lag(server_version) {
        Some(lag) if notified_for.is_some_and(|told| told >= lag.server_major) => {
            NoticeDecision::Nothing
        }
        Some(lag) => NoticeDecision::Tell(lag),
        None if notified_for.is_some() && probe.is_on_server_major_release(server_version) => {
            NoticeDecision::Forget
        }
        None => NoticeDecision::Nothing,
    }
}

/// The major release a probe's owners were last told it is behind (`readNotifiedFor`).
fn told_of(notified_for: Option<i32>) -> Option<u64> {
    notified_for.and_then(|major| u64::try_from(major).ok())
}

// ============================================================================
// What its owners are told (Server/Utils/Probe/ProbeMajorReleaseNotification)
// ============================================================================

/// "1 major release", "2 major releases", "at least 1 major release".
fn major_releases_label(lag: &MajorReleaseLag) -> String {
    format!(
        "{}{} major {}",
        if lag.is_at_least { "at least " } else { "" },
        lag.major_releases_behind,
        if lag.major_releases_behind == 1 {
            "release"
        } else {
            "releases"
        }
    )
}

/// The probe's version, or what is known of it when it says none.
fn probe_version_label(lag: &MajorReleaseLag) -> String {
    lag.probe_release
        .clone()
        .unwrap_or_else(|| format!("older than {FIRST_PROBE_VERSION_THAT_SAYS_ITS_RELEASE}"))
}

/// The probe's version in a sentence: "16.4.0", or "a version older than 17.1.0".
fn probe_version_phrase(lag: &MajorReleaseLag) -> String {
    match &lag.probe_release {
        Some(release) => release.clone(),
        None => format!("a version {}", probe_version_label(lag)),
    }
}

/// "probe-1 is 2 major releases behind OneUptime".
fn notice_title(probe_name: &str, lag: &MajorReleaseLag) -> String {
    format!(
        "{probe_name} is {} behind OneUptime",
        major_releases_label(lag)
    )
}

/// The line every short channel opens with, and what the probe misses: "Probe probe-1 runs
/// 16.4.0, 2 major releases behind OneUptime 18.1.0, which it reports to. Until it is updated,
/// monitors that use a one-time code secret fail their check on it."
fn notice_summary(probe_name: &str, lag: &MajorReleaseLag, missed: &[ProbeFeature]) -> String {
    let lag_sentence = format!(
        "Probe {probe_name} runs {}, {} behind OneUptime {}, which it reports to.",
        probe_version_phrase(lag),
        major_releases_label(lag),
        lag.server_release
    );
    let monitors: Vec<&str> = missed
        .iter()
        .map(|feature| feature.missed_monitors())
        .collect();
    let Some((last, others)) = monitors.split_last() else {
        return lag_sentence;
    };
    let list = if others.is_empty() {
        (*last).to_string()
    } else {
        format!("{} and {last}", others.join(", "))
    };
    format!("{lag_sentence} Until it is updated, {list} fail their check on it.")
}

/// What one owner is told, on every channel.
struct Notice<'a> {
    probe: &'a ProbeRow,
    lag: &'a MajorReleaseLag,
    missed: Vec<ProbeFeature>,
    view_probe_link: String,
    update_probe_docs_url: String,
}

impl Notice<'_> {
    /// `ProbeMajorReleaseNotification.buildContent`, for an owner of the probe, or one of the
    /// project's owners told in their place: the email says which.
    fn request(
        &self,
        project_id: Uuid,
        user_id: Uuid,
        is_owner: bool,
    ) -> SendUserNotificationRequest {
        let probe_name = self.probe.name();
        let title = notice_title(probe_name, self.lag);
        let summary = notice_summary(probe_name, self.lag, &self.missed);
        let phrase = probe_version_phrase(self.lag);
        let releases = major_releases_label(self.lag);
        let mut vars = Map::new();
        for (key, value) in [
            ("probeName", probe_name.to_string()),
            (
                "probeDescription",
                self.probe.description.clone().unwrap_or_default(),
            ),
            ("probeRelease", probe_version_label(self.lag)),
            ("probeVersionPhrase", phrase.clone()),
            ("majorReleasesLabel", releases.clone()),
            ("serverRelease", self.lag.server_release.clone()),
            // The image of that release, which the probe starts from.
            (
                "probeImage",
                format!("oneuptime/probe:{}", self.lag.server_release),
            ),
            (
                "majorReleasesBehind",
                self.lag.major_releases_behind.to_string(),
            ),
            ("projectName", self.probe.project_name().to_string()),
            (
                "hasMissedFeatures",
                if self.missed.is_empty() { "" } else { "true" }.to_string(),
            ),
            ("viewProbeLink", self.view_probe_link.clone()),
            ("updateProbeDocsUrl", self.update_probe_docs_url.clone()),
        ] {
            vars.insert(key.to_string(), Value::String(value));
        }
        vars.insert(
            "missedFeatures".to_string(),
            json!(self
                .missed
                .iter()
                .map(|feature| feature.missed_sentence())
                .collect::<Vec<_>>()),
        );
        if is_owner {
            vars.insert("isOwner".to_string(), json!("true"));
        }
        let push = OwnerPush::generic(
            title,
            format!("{summary} Tap to see the probe."),
            Some(&self.view_probe_link),
        )
        .with_tag("probe-major-release-behind");
        push.carry_data_in(&mut vars);
        // Every brace of the probe's name goes, so it never makes an expression of the subject,
        // which is compiled to name the product as the installation goes by.
        let subject = format!(
            "[Probe Update Available] {}",
            notice_title(&probe_name.replace(['{', '}'], ""), self.lag)
        );
        SendUserNotificationRequest {
            project_id,
            user_id,
            event_type: EVENT_PROBE_MAJOR_RELEASE_BEHIND.to_string(),
            channels: NotificationChannelsScope::All,
            email_envelope: EmailEnvelope {
                subject,
                is_subject_literal: false,
                template_type: Some("ProbeMajorReleaseBehind.hbs".to_string()),
                vars,
                body: None,
                language: None,
            },
            sms_message: sms(&format!(
                "{summary} How to update it: {}",
                self.update_probe_docs_url
            )),
            call_message: call(&format!(
                "{summary} Update the probe to the release OneUptime runs."
            )),
            push_title: push.title,
            push_body: push.body,
            push_url: push.url,
            whatsapp: Some(build_whatsapp_payload(
                WhatsAppTemplateId::ProbeMajorReleaseBehindOwnerNotification,
                &[
                    ("probe_name", probe_name.to_string()),
                    ("probe_version", phrase),
                    ("major_releases_behind", releases),
                    ("server_version", self.lag.server_release.clone()),
                    ("probe_link", self.view_probe_link.clone()),
                ],
            )),
            telegram_html: None,
            workspace_markdown: None,
            about: NotificationAbout {
                project_id: Some(project_id),
                user_id: Some(user_id),
                ..NotificationAbout::default()
            },
        }
    }
}

// ============================================================================
// The run
// ============================================================================

/// A probe, as the job reads it.
#[derive(Debug, Clone)]
struct ProbeRow {
    id: Uuid,
    name: Option<String>,
    description: Option<String>,
    project_id: Option<Uuid>,
    project_name: Option<String>,
    is_global_probe: bool,
    reported_version: Option<String>,
    last_alive: Option<DateTime<Utc>>,
    notified_for: Option<i32>,
}

impl ProbeRow {
    fn name(&self) -> &str {
        self.name
            .as_deref()
            .filter(|name| !name.is_empty())
            .unwrap_or("Probe")
    }

    fn project_name(&self) -> &str {
        self.project_name
            .as_deref()
            .filter(|name| !name.is_empty())
            .unwrap_or("Project")
    }

    fn release(&self) -> ProbeRelease<'_> {
        ProbeRelease {
            is_global_probe: self.is_global_probe,
            reported_version: self.reported_version.as_deref(),
            has_connected: self.last_alive.is_some(),
        }
    }

    fn from_row(row: &sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            name: row.try_get("name")?,
            description: row.try_get("description")?,
            project_id: row.try_get("projectId")?,
            project_name: row.try_get("projectName")?,
            is_global_probe: row
                .try_get::<Option<bool>, _>("isGlobalProbe")?
                .unwrap_or(false),
            reported_version: row.try_get("reportedVersion")?,
            last_alive: row.try_get("lastAlive")?,
            notified_for: row.try_get("majorVersionBehindNotifiedFor")?,
        })
    }
}

/// What a probe is read with: `condition` picks the probes.
fn probes_sql(condition: &str) -> String {
    format!(
        r#"SELECT p."_id", p."name", p."description", p."projectId", pr."name" AS "projectName",
                  p."isGlobalProbe", p."reportedVersion", p."lastAlive",
                  p."majorVersionBehindNotifiedFor"
           FROM "Probe" p
           LEFT JOIN "Project" pr ON pr."_id" = p."projectId" AND pr."deletedAt" IS NULL
           WHERE p."deletedAt" IS NULL AND {condition}"#
    )
}

async fn read_probe(pool: &PgPool, id: Uuid) -> Result<Option<ProbeRow>, sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(probes_sql(r#"p."_id" = $1"#)))
        .bind(id)
        .fetch_optional(pool)
        .await?
        .as_ref()
        .map(ProbeRow::from_row)
        .transpose()
}

/// The connected custom probes after `after`, a page of them, by id.
async fn read_page(pool: &PgPool, after: Option<Uuid>) -> Result<Vec<ProbeRow>, sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(probes_sql(
        r#"p."isGlobalProbe" = FALSE
             AND p."connectionStatus" = 'connected'
             AND ($1::uuid IS NULL OR p."_id" > $1)
           ORDER BY p."_id" ASC
           LIMIT $2"#,
    )))
    .bind(after)
    .bind(PAGE_SIZE)
    .fetch_all(pool)
    .await?
    .iter()
    .map(ProbeRow::from_row)
    .collect()
}

/// Keeps `major` as what the probe's owners were told, only if what is kept is still what was
/// read: false when another run moved it first. `updatedAt` and the probe's hooks are left
/// alone, as nobody changed the probe.
async fn keep_notified_for(
    pool: &PgPool,
    probe: &ProbeRow,
    major: Option<i32>,
) -> Result<bool, sqlx::Error> {
    let kept = sqlx::query(
        r#"UPDATE "Probe" SET "majorVersionBehindNotifiedFor" = $2
           WHERE "_id" = $1 AND "deletedAt" IS NULL
             AND "majorVersionBehindNotifiedFor" IS NOT DISTINCT FROM $3"#,
    )
    .bind(probe.id)
    .bind(major)
    .bind(probe.notified_for)
    .execute(pool)
    .await?;
    Ok(kept.rows_affected() > 0)
}

fn as_column(major: u64) -> Option<i32> {
    i32::try_from(major).ok()
}

/// The project's owners, read once for all its probes in a run.
#[derive(Debug, Default)]
struct ProjectOwners(HashMap<Uuid, Vec<Uuid>>);

impl ProjectOwners {
    async fn of(&mut self, pool: &PgPool, project_id: Uuid) -> Result<Vec<Uuid>, sqlx::Error> {
        if let Some(owners) = self.0.get(&project_id) {
            return Ok(owners.clone());
        }
        let owners = resolve_project_owner_user_ids(pool, project_id).await?;
        self.0.insert(project_id, owners.clone());
        Ok(owners)
    }
}

/// One notice's owners: whom a run is to tell, and whether they are the project's owners, told
/// in the place of a probe with none.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ToTell {
    project_id: Uuid,
    probe_id: Uuid,
    occurrence: i32,
    users: Vec<Uuid>,
    is_project_owners: bool,
}

/// The day a notice goes out, as its occurrence: days since 1970-01-01, UTC
/// (`getNoticeOccurrence`). A probe is told of at most once a day, and each time it falls behind
/// is a notice of its own.
fn notice_occurrence(now: DateTime<Utc>) -> i32 {
    i32::try_from(now.timestamp().div_euclid(24 * 60 * 60)).unwrap_or(i32::MAX)
}

/// Writes whom a notice is to tell, before the probe is taken
/// (`OwnerNotificationDeliveries.planForOwnersOf`): those not told of it yet. None when there is
/// nobody to tell.
async fn plan(
    pool: &PgPool,
    probe_id: Uuid,
    project_id: Uuid,
    now: DateTime<Utc>,
    project_owners: &mut ProjectOwners,
) -> Result<Option<ToTell>, sqlx::Error> {
    let (mut owners, _) = resolve_resource_owners(
        pool,
        project_id,
        "ProbeOwnerUser",
        "ProbeOwnerTeam",
        "probeId",
        probe_id,
        false,
    )
    .await?;
    let is_project_owners = owners.is_empty();
    if is_project_owners {
        owners = project_owners.of(pool, project_id).await?;
    }
    if owners.is_empty() {
        return Ok(None);
    }
    let occurrence = notice_occurrence(now);
    sqlx::query(
        r#"INSERT INTO "OwnerNotificationDelivery"
             ("_id", "version", "projectId", "kind", "resourceId", "eventId", "occurrence",
              "userId", "isProjectOwner", "status", "attempts", "attemptedAt", "feedStatus",
              "createdByActorType", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), 1, $1, $2, $3, $3, $4,
                  owner, $6, 'Pending', 0, $7, 'NotWritten', 'System', $7, $7
           FROM UNNEST($5::uuid[]) AS owner
           ON CONFLICT DO NOTHING"#,
    )
    .bind(project_id)
    .bind(PROBE_MAJOR_RELEASE_DELIVERY_KIND)
    .bind(probe_id)
    .bind(occurrence)
    .bind(&owners)
    .bind(is_project_owners)
    .bind(now)
    .execute(pool)
    .await?;
    let users: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "userId" FROM "OwnerNotificationDelivery"
           WHERE "kind" = $1 AND "eventId" = $2 AND "occurrence" = $3
             AND "userId" = ANY($4) AND "status" = 'Pending' AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC"#,
    )
    .bind(PROBE_MAJOR_RELEASE_DELIVERY_KIND)
    .bind(probe_id)
    .bind(occurrence)
    .bind(&owners)
    .fetch_all(pool)
    .await?;
    Ok(Some(ToTell {
        project_id,
        probe_id,
        occurrence,
        users,
        is_project_owners,
    }))
}

/// Tells a notice's owners of the probe's lag, each once: their setting made first for one who
/// joined before it existed, then handed to every channel it has on. How many it went to; an
/// owner whom none of their channels reached is told again by a later run.
async fn tell(
    deps: &ExecutorDeps,
    service: &UserNotificationService,
    probe: &ProbeRow,
    lag: &MajorReleaseLag,
    to_tell: &ToTell,
    now: DateTime<Utc>,
) -> u64 {
    let base_url = deps.public_base_url();
    let notice = Notice {
        probe,
        lag,
        missed: probe.release().missed_features(),
        view_probe_link: format!(
            "{base_url}/dashboard/{}/monitors/settings/probes/{}",
            to_tell.project_id, probe.id
        ),
        update_probe_docs_url: format!("{base_url}{UPDATE_A_PROBE_DOCS_PATH}"),
    };
    let mut told = 0;
    for user_id in &to_tell.users {
        if let Err(error) = UserNotificationService::ensure_default_email_notification_setting(
            &deps.pool,
            to_tell.project_id,
            *user_id,
            EVENT_PROBE_MAJOR_RELEASE_BEHIND,
        )
        .await
        {
            tracing::error!(
                project_id = %to_tell.project_id,
                user_id = %user_id,
                error = %error,
                "{PROBE_MAJOR_RELEASE_JOB_NAME}: could not make an owner's notification setting; they are told by the next run"
            );
            continue;
        }
        let request = notice.request(to_tell.project_id, *user_id, !to_tell.is_project_owners);
        let params = DeliveryRowParams {
            project_id: to_tell.project_id,
            kind: PROBE_MAJOR_RELEASE_DELIVERY_KIND,
            resource_id: to_tell.probe_id,
            event_id: to_tell.probe_id,
            occurrence: to_tell.occurrence,
            user_id: *user_id,
            is_project_owner: to_tell.is_project_owners,
            writes_feed: false,
            now,
        };
        let being_told = start_telling_owner(&deps.pool, service, &params, &request);
        told += u64::from(being_told.await.is_ok());
    }
    told
}

/// The notices a run that stopped part way left owners of to be told, oldest first.
async fn left_part_way(pool: &PgPool, now: DateTime<Utc>) -> Result<Vec<ToTell>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "projectId", "eventId", "occurrence",
                  BOOL_AND("isProjectOwner") AS "isProjectOwner",
                  ARRAY_AGG("userId" ORDER BY "createdAt", "_id") AS "userIds"
           FROM "OwnerNotificationDelivery"
           WHERE "kind" = $1 AND "status" = 'Pending' AND "attemptedAt" <= $2
             AND "deletedAt" IS NULL
           GROUP BY "projectId", "eventId", "occurrence"
           ORDER BY MIN("attemptedAt") ASC
           LIMIT $3"#,
    )
    .bind(PROBE_MAJOR_RELEASE_DELIVERY_KIND)
    .bind(owner_delivery_left_alone_since(now))
    .bind(TAKEN_UP_PER_RUN_AT_MOST)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(ToTell {
                project_id: row.try_get("projectId")?,
                probe_id: row.try_get("eventId")?,
                occurrence: row.try_get("occurrence")?,
                users: row.try_get("userIds")?,
                is_project_owners: row.try_get("isProjectOwner")?,
            })
        })
        .collect()
}

/// The owners of a notice not told yet are not told: it can no longer reach them
/// (`OwnerNotificationDelivery.giveUp`).
async fn give_up(
    pool: &PgPool,
    left: &ToTell,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    tracing::warn!(
        project_id = %left.project_id,
        "{PROBE_MAJOR_RELEASE_JOB_NAME}: not telling {} owner(s) of probe {}: {reason}.",
        left.users.len(),
        left.probe_id
    );
    sqlx::query(
        r#"UPDATE "OwnerNotificationDelivery"
           SET "status" = 'Failed', "attemptedAt" = $5, "updatedAt" = $5,
               "version" = "version" + 1
           WHERE "kind" = $1 AND "eventId" = $2 AND "occurrence" = $3
             AND "userId" = ANY($4) AND "status" = 'Pending' AND "deletedAt" IS NULL"#,
    )
    .bind(PROBE_MAJOR_RELEASE_DELIVERY_KIND)
    .bind(left.probe_id)
    .bind(left.occurrence)
    .bind(&left.users)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// What one run did (`ProbeMajorReleaseRun`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProbeMajorReleaseRun {
    /// Connected custom probes read.
    pub read: u64,
    /// Probes whose owners this run set out to tell.
    pub told: u64,
    /// Probes whose earlier notice this run forgot: they run OneUptime's major release again.
    pub forgotten: u64,
    /// Owners a run before this one left to be told, told by this one.
    pub taken_up: u64,
    /// Whether this OneUptime runs a release it can compare probes with.
    pub is_server_release: bool,
}

/// Tells the owners a run that stopped part way left untold, exactly them, from the probe as it
/// is now - while it is still a major release behind. How many were told.
async fn take_up(
    deps: &ExecutorDeps,
    service: &UserNotificationService,
    left: &ToTell,
    server_version: &str,
    now: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let probe = read_probe(&deps.pool, left.probe_id)
        .await?
        .filter(|probe| probe.project_id == Some(left.project_id));
    let Some(probe) = probe else {
        give_up(&deps.pool, left, "the probe is gone", now).await?;
        return Ok(0);
    };
    let Some(lag) = probe.release().major_release_lag(server_version) else {
        give_up(
            &deps.pool,
            left,
            "the probe is no longer a major release behind, or that can no longer be told",
            now,
        )
        .await?;
        return Ok(0);
    };
    // Taken by the run that stopped, or taken now.
    if told_of(probe.notified_for).is_none_or(|told| told < lag.server_major) {
        keep_notified_for(&deps.pool, &probe, as_column(lag.server_major)).await?;
    }
    Ok(tell(deps, service, &probe, &lag, left, now).await)
}

/// What one probe is owed today.
async fn read_one(
    deps: &ExecutorDeps,
    service: &UserNotificationService,
    probe: &ProbeRow,
    server_version: &str,
    now: DateTime<Utc>,
    project_owners: &mut ProjectOwners,
    run: &mut ProbeMajorReleaseRun,
) -> Result<(), sqlx::Error> {
    let Some(project_id) = probe.project_id else {
        return Ok(());
    };
    match decide(&probe.release(), probe.notified_for, server_version) {
        NoticeDecision::Tell(lag) => {
            // Nobody to tell: it is read again tomorrow.
            let Some(to_tell) = plan(&deps.pool, probe.id, project_id, now, project_owners).await?
            else {
                tracing::debug!(
                    %project_id,
                    "{PROBE_MAJOR_RELEASE_JOB_NAME}: nobody to tell that probe {} is {} major release(s) behind; it is read again tomorrow.",
                    probe.id,
                    lag.major_releases_behind
                );
                return Ok(());
            };
            // Another run took it first: that run tells its owners.
            if !keep_notified_for(&deps.pool, probe, as_column(lag.server_major)).await? {
                return Ok(());
            }
            tell(deps, service, probe, &lag, &to_tell, now).await;
            run.told += 1;
        }
        NoticeDecision::Forget => {
            if keep_notified_for(&deps.pool, probe, None).await? {
                run.forgotten += 1;
            }
        }
        NoticeDecision::Nothing => {}
    }
    Ok(())
}

/// One run (`notifyProbesMajorReleaseBehind`) of the OneUptime that runs `server_version`: what
/// a stopped run left untold first, then every connected custom probe. A probe that fails costs
/// only itself, and is read again tomorrow.
pub async fn notify_probes_major_release_behind(
    deps: &ExecutorDeps,
    server_version: &str,
    now: DateTime<Utc>,
    deadline: &JobDeadline,
) -> Result<ProbeMajorReleaseRun, sqlx::Error> {
    let service = UserNotificationService::from_executor_deps(deps);
    let mut run = ProbeMajorReleaseRun {
        is_server_release: version::parse(server_version)
            .is_some_and(|server| server.prerelease.is_none()),
        ..ProbeMajorReleaseRun::default()
    };
    for left in left_part_way(&deps.pool, now).await? {
        if deadline.has_passed() {
            return Ok(run);
        }
        match take_up(deps, &service, &left, server_version, now).await {
            Ok(told) => run.taken_up += told,
            Err(error) => {
                tracing::error!(
                    project_id = %left.project_id,
                    error = %error,
                    "{PROBE_MAJOR_RELEASE_JOB_NAME}: telling the owners a stopped run left to be told of probe {} failed; a later run tries again",
                    left.probe_id
                );
                one_failed("probes", &error);
            }
        }
    }
    if !run.is_server_release {
        tracing::debug!(
            "{PROBE_MAJOR_RELEASE_JOB_NAME}: this OneUptime runs {server_version:?}, a build probes are not compared with; nobody is told and nothing is forgotten."
        );
        return Ok(run);
    }
    let mut project_owners = ProjectOwners::default();
    let mut after = None;
    loop {
        let page = read_page(&deps.pool, after).await?;
        let is_last = page.len() < usize::try_from(PAGE_SIZE).unwrap_or(usize::MAX);
        for probe in &page {
            if deadline.has_passed() {
                return Ok(run);
            }
            after = Some(probe.id);
            run.read += 1;
            if let Err(error) = read_one(
                deps,
                &service,
                probe,
                server_version,
                now,
                &mut project_owners,
                &mut run,
            )
            .await
            {
                tracing::error!(
                    project_id = ?probe.project_id,
                    error = %error,
                    "{PROBE_MAJOR_RELEASE_JOB_NAME}: could not tell the owners of probe {} that it is behind",
                    probe.id
                );
                one_failed("probes", &error);
            }
        }
        if is_last {
            return Ok(run);
        }
    }
}

/// The job, for the release this server runs.
pub(crate) async fn run(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<JobExecutionResult, HandlerError> {
    let server_version = deps.env.get_non_empty("APP_VERSION").unwrap_or_default();
    let run = notify_probes_major_release_behind(deps, &server_version, Utc::now(), &ctx.deadline)
        .await
        .map_err(failed)?;
    Ok(JobExecutionResult {
        records_processed: run.read,
        summary: format!(
            "{PROBE_MAJOR_RELEASE_JOB_NAME}: read {} connected custom probe(s), told the owners of {}, forgot the notice of {}, and told {} owner(s) an earlier run left.",
            run.read, run.told, run.forgotten, run.taken_up
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn says(version: &str) -> ProbeRelease<'_> {
        ProbeRelease {
            is_global_probe: false,
            reported_version: Some(version),
            has_connected: true,
        }
    }

    const SILENT: ProbeRelease<'static> = ProbeRelease {
        is_global_probe: false,
        reported_version: None,
        has_connected: true,
    };

    fn lag(behind: u64, is_at_least: bool, probe: Option<&str>) -> MajorReleaseLag {
        MajorReleaseLag {
            major_releases_behind: behind,
            is_at_least,
            server_major: 18,
            server_release: "18.1.0".to_string(),
            probe_release: probe.map(str::to_string),
        }
    }

    /// `getMajorReleaseLag`'s table.
    #[test]
    fn a_probe_is_behind_by_the_majors_between_its_release_and_the_servers() {
        assert_eq!(
            says("16.4.0").major_release_lag("18.1.0"),
            Some(lag(2, false, Some("16.4.0")))
        );
        assert_eq!(
            says(" v17.9.9 ").major_release_lag("v18.1.0"),
            Some(lag(1, false, Some("17.9.9")))
        );
        // Says none, and has connected: older than 17.1.0, by how much nothing says.
        assert_eq!(SILENT.major_release_lag("18.1.0"), Some(lag(1, true, None)));
        assert_eq!(SILENT.major_release_lag("17.4.0"), None);
        assert_eq!(SILENT.major_release_lag("16.0.0"), None);
        // Within the server's major release, level with it or ahead of it.
        for level in ["18.0.0", "18.1.0", "18.1.0-rc.1", "19.0.0"] {
            assert_eq!(says(level).major_release_lag("18.1.0"), None, "{level}");
        }
        // What cannot be told: no release of either, a global probe, one that never connected.
        assert_eq!(says("unknown").major_release_lag("18.1.0"), None);
        for server in ["", "unknown", "1.0.0", "18.1.0-test"] {
            assert_eq!(says("16.4.0").major_release_lag(server), None, "{server}");
        }
        let global = ProbeRelease {
            is_global_probe: true,
            ..says("16.4.0")
        };
        assert_eq!(global.major_release_lag("18.1.0"), None);
        let never = ProbeRelease {
            has_connected: false,
            ..SILENT
        };
        assert_eq!(never.major_release_lag("18.1.0"), None);
    }

    /// `ProbeMajorReleaseNoticeUtil.decide`: told once of each major release, forgotten once the
    /// probe runs OneUptime's major release again.
    #[test]
    fn a_probe_is_told_of_once_for_each_major_release_and_forgotten_once_updated() {
        let behind = says("16.4.0");
        assert!(matches!(
            decide(&behind, None, "18.1.0"),
            NoticeDecision::Tell(_)
        ));
        assert_eq!(decide(&behind, Some(18), "18.2.0"), NoticeDecision::Nothing);
        assert!(matches!(
            decide(&behind, Some(17), "18.1.0"),
            NoticeDecision::Tell(_)
        ));
        assert_eq!(
            decide(&says("18.0.0"), Some(18), "18.1.0"),
            NoticeDecision::Forget
        );
        assert_eq!(
            decide(&says("18.0.0"), None, "18.1.0"),
            NoticeDecision::Nothing
        );
        // Nothing is forgotten on a guess.
        assert_eq!(
            decide(&says("unknown"), Some(18), "18.1.0"),
            NoticeDecision::Nothing
        );
    }

    /// `getMissedFeatures`.
    #[test]
    fn a_probe_misses_what_its_release_does_not_have() {
        use ProbeFeature::{AnyRequestBody, LdapAnswer, OneTimeCodes};
        for (probe, missed) in [
            (
                says("16.4.0"),
                vec![OneTimeCodes, AnyRequestBody, LdapAnswer],
            ),
            (SILENT, vec![OneTimeCodes, AnyRequestBody, LdapAnswer]),
            (says("17.2.0"), vec![AnyRequestBody, LdapAnswer]),
            (says("17.2.1"), vec![LdapAnswer]),
            (says("18.7.6"), vec![LdapAnswer]),
            (says("18.8.0"), vec![]),
            // What a build has that is no release cannot be told.
            (says("16.4.0-test"), vec![]),
        ] {
            let version = probe.reported_version;
            assert_eq!(probe.missed_features(), missed, "{version:?}");
        }
    }

    /// The words of `ProbeMajorReleaseNotification`.
    #[test]
    fn the_notice_says_which_probe_how_far_behind_and_what_it_misses() {
        let two = lag(2, false, Some("16.4.0"));
        assert_eq!(
            notice_title("probe-1", &two),
            "probe-1 is 2 major releases behind OneUptime"
        );
        assert_eq!(
            notice_summary("probe-1", &two, &says("16.4.0").missed_features()),
            "Probe probe-1 runs 16.4.0, 2 major releases behind OneUptime 18.1.0, which it reports to. Until it is updated, monitors that use a one-time code secret, API monitors with a request body other than a JSON object and Port monitors that need an LDAP answer fail their check on it."
        );
        assert!(
            notice_summary("probe-1", &two, &says("18.7.6").missed_features())
                .ends_with("Until it is updated, Port monitors that need an LDAP answer fail their check on it.")
        );
        let silent = lag(1, true, None);
        assert_eq!(
            notice_title("probe-1", &silent),
            "probe-1 is at least 1 major release behind OneUptime"
        );
        assert_eq!(
            notice_summary("probe-1", &silent, &[]),
            "Probe probe-1 runs a version older than 17.1.0, at least 1 major release behind OneUptime 18.1.0, which it reports to."
        );
    }
}
