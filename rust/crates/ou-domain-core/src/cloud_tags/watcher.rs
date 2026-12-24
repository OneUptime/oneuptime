//! `Cloud:WatchCloudTags` (Node's `CloudTagWatcher`): new cloud resources without a required
//! tag, caught the day they appear. Every 15 minutes, for each project with required tags:
//!
//! 1. New resources - those its accounts' connections listed in the last day, after the
//!    project required its first tag and after each account's first full listing (when the
//!    watcher first saw it listed in full, kept in `CloudTagSetting.watchState`): each that lacks
//!    a required tag of its account is a finding (`CloudTagFinding`), with what it lacks and the
//!    value OneUptime suggests.
//! 2. Open findings are read again: one that carries every tag now, or whose resource is gone,
//!    is closed - nobody is told of a resource that was tagged meanwhile.
//! 3. Who created it: the first create call of its account's change log that names it, and the
//!    member of the project that caller is. A finding waits up to 45 minutes for it - CloudTrail
//!    delivers a call minutes after it is made - then is told without.
//! 4. Telling people: its creator and owners, else the project's owners, in one email an hour
//!    (or one a resource), and an alert per account when the project asks for one.
//! 5. Once a UTC day, each account's resources counted (`CloudTagCoverageDay`): coverage by
//!    resource's trend.
//!
//! A project whose run fails is named in the run's result and run again next time; what it
//! could not do - its watch state included - is done then.

use super::coverage::{count_resources, read_rules, AccountKey};
use super::creators::{find_create_call, find_member, log_ids, read_create_calls};
use super::notifier::{email, raise_alerts, recipients, tags_link, Notice};
use super::rules::{read_tags, rules_for_account, Rule};
use super::suggestions::{
    find_missing, read_missing_list, subjects_by_ids, Subject, SUBJECT_COLUMNS,
};
use super::ISSUE;
use async_trait::async_trait;
use chrono::{DateTime, Duration, NaiveDate, SecondsFormat, Utc};
use ou_code_host::declared_code::managed_as_code;
use ou_db_ch::parse_datetime_str;
use ou_model_hooks::js;
use ou_model_hooks::required_tags::normalize_cloud_tag_key;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::rotation::{order_for_rotation, read_cursor, RotationRun};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

/// The job's name in the catalog.
pub const WATCH_CLOUD_TAGS_JOB: &str = "Cloud:WatchCloudTags";

/// How far back a resource is new, at most (`CLOUD_TAG_NEW_WINDOW_HOURS`).
pub const NEW_WINDOW_HOURS: i64 = 24;

/// The new resources, or the findings, that are read at a time.
const PAGE_SIZE: i64 = 2000;

/// How long a finding waits for who created it before it is told without
/// (`CLOUD_TAG_CREATOR_WAIT_MINUTES`).
pub const CREATOR_WAIT_MINUTES: i64 = 45;

/// How long after it is found a creator is still looked for (`CLOUD_TAG_CREATOR_LOOKUP_HOURS`).
pub const CREATOR_LOOKUP_HOURS: i64 = 6;

/// How far before a resource's listing its create call may be
/// (`CLOUD_TAG_CREATOR_LOOK_BACK_HOURS`).
pub const CREATOR_LOOK_BACK_HOURS: i64 = 3;

/// How often an email of everything new goes out: once an hour
/// (`CLOUD_TAG_DIGEST_EVERY_MINUTES`).
pub const DIGEST_EVERY_MINUTES: i64 = 60;

/// How long the daily counts are kept: as long as the costs are (`CLOUD_COST_HISTORY_DAYS`).
pub const COUNTS_KEPT_DAYS: i64 = 400;

/// The most rows of a read with no other bound (`LIMIT_MAX`).
const LIMIT_MAX: i64 = 10_000;

/// The longest creator a finding keeps.
const CREATOR_MAX_LENGTH: usize = 500;

/// What the watcher keeps in `CloudTagSetting.watchState` (`CloudTagWatchState`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WatchState {
    /// When each account (its row id) was first seen listed in full, as ISO text.
    pub accounts: BTreeMap<String, String>,
    /// When the last email of everything new went out.
    pub last_digest_at: Option<String>,
    /// The last UTC day the resources were counted, "2026-11-24".
    pub last_counted_day: Option<String>,
}

fn is_time(text: &str) -> bool {
    parse_datetime_str(text).is_ok()
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `readCloudTagWatchState`: what was kept, read back with care.
pub fn read_watch_state(value: Option<&Value>) -> WatchState {
    let mut state = WatchState::default();
    let Some(Value::Object(record)) = value else {
        return state;
    };
    if let Some(Value::Object(accounts)) = record.get("accounts") {
        for (id, at) in accounts {
            if let Value::String(at) = at {
                if is_time(at) {
                    state.accounts.insert(id.clone(), at.clone());
                }
            }
        }
    }
    if let Some(Value::String(at)) = record.get("lastDigestAt") {
        if is_time(at) {
            state.last_digest_at = Some(at.clone());
        }
    }
    if let Some(Value::String(day)) = record.get("lastCountedDay") {
        state.last_counted_day = Some(day.clone());
    }
    state
}

impl WatchState {
    /// As it is kept.
    pub fn to_json(&self) -> Value {
        let mut record = Map::new();
        record.insert(
            "accounts".to_string(),
            Value::Object(
                self.accounts
                    .iter()
                    .map(|(id, at)| (id.clone(), Value::String(at.clone())))
                    .collect(),
            ),
        );
        if let Some(at) = &self.last_digest_at {
            record.insert("lastDigestAt".to_string(), json!(at));
        }
        if let Some(day) = &self.last_counted_day {
            record.insert("lastCountedDay".to_string(), json!(day));
        }
        Value::Object(record)
    }
}

/// `isCloudTagDigestDue`: whether an email of everything new is due - never sent, or the last
/// went out an hour ago (five minutes' leeway, so a run that starts a little early does not
/// wait another quarter of an hour).
pub fn is_digest_due(last_digest_at: Option<&str>, now: DateTime<Utc>) -> bool {
    let Some(last) = last_digest_at else {
        return true;
    };
    match parse_datetime_str(last) {
        Ok(last) => now - last >= Duration::minutes(DIGEST_EVERY_MINUTES - 5),
        Err(_) => true,
    }
}

/// `isCloudTagFindingDue`: whether a finding may be told now - its creator is known, or it
/// waited long enough for the change log.
pub fn is_finding_due(
    creator_actor: Option<&str>,
    found_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> bool {
    creator_actor.is_some_and(|actor| !actor.is_empty())
        || now - found_at >= Duration::minutes(CREATOR_WAIT_MINUTES)
}

/// What one project's watch did (`CloudTagWatchResult`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WatchResult {
    /// New findings.
    pub found: u64,
    /// Findings closed.
    pub resolved: u64,
    /// Creators found.
    pub creators_found: u64,
    /// Emails sent.
    pub emails_sent: u64,
    /// Alerts raised.
    pub alerts_raised: u64,
    /// Accounts counted.
    pub days_counted: u64,
}

impl std::ops::AddAssign for WatchResult {
    fn add_assign(&mut self, other: Self) {
        self.found += other.found;
        self.resolved += other.resolved;
        self.creators_found += other.creators_found;
        self.emails_sent += other.emails_sent;
        self.alerts_raised += other.alerts_raised;
        self.days_counted += other.days_counted;
    }
}

/// Why a project could not be watched.
#[derive(Debug, thiserror::Error)]
pub enum WatchError {
    /// A read or write of PostgreSQL failed.
    #[error("{0}")]
    Database(#[from] sqlx::Error),
    /// The change log could not be read.
    #[error("its accounts' change log could not be read: {0}")]
    ChangeLog(#[from] ou_db_ch::ClickHouseError),
    /// The server has no ClickHouse to read the change log from.
    #[error("its accounts' change log could not be read: the server has no ClickHouse")]
    NoClickHouse,
    /// Its settings could not be made.
    #[error("{0}")]
    Settings(String),
}

/// A project's `CloudTagSetting`.
#[derive(Debug, Clone, PartialEq)]
pub struct Setting {
    /// Its row.
    pub id: Uuid,
    /// Whether people are told.
    pub notify_people: bool,
    /// Whether each resource is emailed on its own.
    pub email_each_resource: bool,
    /// Whether an alert is raised.
    pub raise_alert: bool,
    /// The alert's severity.
    pub alert_severity_id: Option<Uuid>,
    /// What the watcher kept.
    pub watch_state: Option<Value>,
}

async fn read_setting(pool: &PgPool, project_id: Uuid) -> Result<Option<Setting>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id", "notifyPeople", "emailEachResource", "raiseAlert", "alertSeverityId", "watchState"
           FROM "CloudTagSetting" WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    row.map(|row| {
        Ok(Setting {
            id: row.try_get("_id")?,
            // `notifyPeople !== false`: told unless switched off.
            notify_people: row
                .try_get::<Option<bool>, _>("notifyPeople")?
                .unwrap_or(true),
            email_each_resource: row
                .try_get::<Option<bool>, _>("emailEachResource")?
                .unwrap_or(false),
            raise_alert: row
                .try_get::<Option<bool>, _>("raiseAlert")?
                .unwrap_or(false),
            alert_severity_id: row.try_get("alertSeverityId")?,
            watch_state: row.try_get("watchState")?,
        })
    })
    .transpose()
}

/// `getOrCreateForProject`: the project's settings, made with their defaults the first time;
/// two callers racing to make them both read the one the unique index kept.
pub async fn setting_of(pool: &PgPool, project_id: Uuid) -> Result<Setting, WatchError> {
    if let Some(setting) = read_setting(pool, project_id).await? {
        return Ok(setting);
    }
    sqlx::query(
        r#"INSERT INTO "CloudTagSetting" ("_id", "version", "projectId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, now(), now())
           ON CONFLICT DO NOTHING"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await?;
    read_setting(pool, project_id).await?.ok_or_else(|| {
        WatchError::Settings(
            "The settings for required tags could not be made for this project. Try again."
                .to_string(),
        )
    })
}

/// An account the watcher watches.
#[derive(Debug, Clone, PartialEq)]
struct WatchedAccount {
    key: AccountKey,
    name: String,
    inventory_listed_at: Option<DateTime<Utc>>,
}

async fn read_accounts(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<WatchedAccount>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "provider", "accountId", "inventoryListedAt" FROM "CloudAccount"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(LIMIT_MAX)
    .fetch_all(pool)
    .await?;
    let mut accounts = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row.try_get("_id")?;
        let account_id = row
            .try_get::<Option<String>, _>("accountId")?
            .unwrap_or_default();
        let provider = row
            .try_get::<Option<String>, _>("provider")?
            .unwrap_or_default();
        if account_id.is_empty() || provider.is_empty() {
            continue;
        }
        accounts.push(WatchedAccount {
            key: AccountKey {
                provider,
                account_id,
                row_id: id.to_string(),
            },
            name: row
                .try_get::<Option<String>, _>("name")?
                .unwrap_or_default(),
            inventory_listed_at: row.try_get("inventoryListedAt")?,
        });
    }
    Ok(accounts)
}

/// `accountOf`: the account a resource is of, among the project's.
fn account_of<'a>(
    accounts: &'a [WatchedAccount],
    provider: &str,
    account_id: &str,
) -> Option<&'a WatchedAccount> {
    accounts.iter().find(|account| {
        account.key.provider == provider
            && account.key.account_id.to_lowercase() == account_id.to_lowercase()
    })
}

/// The rules of the account a resource is of.
fn rules_of_subject(rules: &[Rule], accounts: &[WatchedAccount], subject: &Subject) -> Vec<Rule> {
    rules_for_account(
        rules,
        account_of(accounts, &subject.provider, &subject.account_id)
            .map(|account| account.key.row_id.as_str()),
    )
}

/// The time and id of the last row of a page: the next page is what comes after them.
type Place = (DateTime<Utc>, Uuid);

/// Before every row.
const FROM_THE_FIRST: Place = (DateTime::<Utc>::UNIX_EPOCH, Uuid::nil());

/// The resources of a project (`$1`) listed after a place (`$2`, `$3`).
const NEW_RESOURCES: &str = r#""CloudResource" r
    WHERE r."projectId" = $1 AND r."cloudResourceKind" = 'resource'
      AND r."cloudConnectionId" IS NOT NULL AND r."isArchived" = FALSE
      AND (r."createdAt", r."_id") > ($2, $3) AND r."deletedAt" IS NULL"#;

/// The open findings of a project (`$1`) after a place (`$2`, `$3`).
const OPEN_FINDINGS: &str = r#""CloudTagFinding" f
    WHERE f."projectId" = $1 AND f."resolvedAt" IS NULL AND f."deletedAt" IS NULL
      AND (f."foundAt", f."_id") > ($2, $3)"#;

/// One project's run, with what it reads once.
#[derive(Debug)]
struct ProjectRun<'a> {
    deps: &'a ExecutorDeps,
    deadline: &'a JobDeadline,
    project_id: Uuid,
    rules: Vec<Rule>,
    accounts: Vec<WatchedAccount>,
    now: DateTime<Utc>,
    page_size: i64,
}

/// An open finding as a run reads it again.
type OpenFinding = (Uuid, Uuid, Option<Value>, DateTime<Utc>);

impl ProjectRun<'_> {
    fn pool(&self) -> &PgPool {
        &self.deps.pool
    }

    /// Whether the run's time is up. The log then says how many of `rows` it leaves for the
    /// project's next run.
    async fn stops_before(&self, what: &str, rows: &str, place: Place) -> Result<bool, WatchError> {
        if !self.deadline.has_passed() {
            return Ok(false);
        }
        let sql = format!("SELECT count(*) FROM {rows}");
        let left: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(self.project_id)
            .bind(place.0)
            .bind(place.1)
            .fetch_one(self.pool())
            .await?;
        if left > 0 {
            tracing::warn!(
                project_id = %self.project_id,
                "CloudTagWatcher: {left} {what} are left for the project's next run"
            );
        }
        Ok(true)
    }

    /// Step 1: the new resources that lack a required tag become findings.
    async fn find_new_resources(
        &self,
        state: &WatchState,
        watched_since: DateTime<Utc>,
    ) -> Result<u64, WatchError> {
        let since = watched_since.max(self.now - Duration::hours(NEW_WINDOW_HOURS));
        let sql = format!(
            r#"SELECT {SUBJECT_COLUMNS} FROM {NEW_RESOURCES}
               ORDER BY r."createdAt" ASC, r."_id" ASC LIMIT $4"#
        );
        let mut found = 0;
        // Those made at `since` itself are not new.
        let mut place: Place = (since, Uuid::max());
        while !self
            .stops_before("new resources", NEW_RESOURCES, place)
            .await?
        {
            let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(self.project_id)
                .bind(place.0)
                .bind(place.1)
                .bind(self.page_size)
                .fetch_all(self.pool())
                .await?;
            let resources: Vec<Subject> = rows
                .iter()
                .map(Subject::from_row)
                .collect::<Result<_, _>>()?;
            let Some((created_at, id)) = resources
                .last()
                .and_then(|last| Some((last.created_at?, last.id)))
            else {
                break;
            };
            place = (created_at, id);
            found += self.find_among(resources, state).await?;
        }
        Ok(found)
    }

    /// The new findings among `resources`.
    async fn find_among(
        &self,
        resources: Vec<Subject>,
        state: &WatchState,
    ) -> Result<u64, WatchError> {
        // Only those made after their account's first full listing was seen.
        let candidates: Vec<Subject> = resources
            .into_iter()
            .filter(|resource| {
                let watched_from =
                    account_of(&self.accounts, &resource.provider, &resource.account_id)
                        .and_then(|account| state.accounts.get(&account.key.row_id))
                        .and_then(|at| parse_datetime_str(at).ok());
                match (resource.created_at, watched_from) {
                    (Some(created), Some(from)) => created > from,
                    _ => false,
                }
            })
            .collect();
        if candidates.is_empty() {
            return Ok(0);
        }
        // A resource is new once: one with a finding already is not looked at again.
        let ids: Vec<Uuid> = candidates.iter().map(|resource| resource.id).collect();
        let known: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "cloudResourceId" FROM "CloudTagFinding"
               WHERE "projectId" = $1 AND "cloudResourceId" = ANY($2) AND "deletedAt" IS NULL
               LIMIT $3"#,
        )
        .bind(self.project_id)
        .bind(&ids)
        .bind(LIMIT_MAX)
        .fetch_all(self.pool())
        .await?;
        let subjects: Vec<Subject> = candidates
            .into_iter()
            .filter(|resource| !known.contains(&resource.id))
            .collect();
        let findings = find_missing(self.pool(), self.project_id, subjects, |subject| {
            rules_of_subject(&self.rules, &self.accounts, subject)
        })
        .await?;
        let mut found = 0;
        for entry in findings {
            let account = account_of(
                &self.accounts,
                &entry.subject.provider,
                &entry.subject.account_id,
            )
            .and_then(|account| Uuid::parse_str(&account.key.row_id).ok());
            let kept = sqlx::query(
                r#"INSERT INTO "CloudTagFinding" ("_id", "version", "projectId", "cloudResourceId",
                       "cloudAccountId", "missingTags", "foundAt", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, now(), now())
                   ON CONFLICT DO NOTHING"#,
            )
            .bind(Uuid::new_v4())
            .bind(self.project_id)
            .bind(entry.subject.id)
            .bind(account)
            .bind(entry.missing_json())
            .bind(self.now)
            .execute(self.pool())
            .await;
            match kept {
                Ok(done) if done.rows_affected() > 0 => found += 1,
                // Another worker found it first: its finding stands.
                Ok(_) => tracing::debug!(
                    "CloudTagWatcher: a finding for resource {} was found first by another run",
                    entry.subject.id
                ),
                Err(error) => tracing::debug!(
                    "CloudTagWatcher: a finding for resource {} was not kept: {error}",
                    entry.subject.id
                ),
            }
        }
        Ok(found)
    }

    /// Step 2: every open finding read again - closed when its resource carries every tag now
    /// or is gone, what it lacks brought up to date otherwise.
    async fn read_open_findings_again(&self) -> Result<u64, WatchError> {
        let sql = format!(
            r#"SELECT f."_id", f."cloudResourceId", f."missingTags", f."foundAt" FROM {OPEN_FINDINGS}
               ORDER BY f."foundAt" ASC, f."_id" ASC LIMIT $4"#
        );
        let mut resolved = 0;
        let mut place = FROM_THE_FIRST;
        while !self
            .stops_before("open findings", OPEN_FINDINGS, place)
            .await?
        {
            let open: Vec<OpenFinding> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(self.project_id)
                .bind(place.0)
                .bind(place.1)
                .bind(self.page_size)
                .fetch_all(self.pool())
                .await?;
            let Some((last, _, _, found_at)) = open.last() else {
                break;
            };
            place = (*found_at, *last);
            resolved += self.read_again(&open).await?;
        }
        Ok(resolved)
    }

    /// Closes those of `open` whose resource lacks nothing now or is gone.
    async fn read_again(&self, open: &[OpenFinding]) -> Result<u64, WatchError> {
        let ids: Vec<Uuid> = open.iter().map(|(_, resource, ..)| *resource).collect();
        let live: Vec<Subject> = subjects_by_ids(self.pool(), self.project_id, &ids)
            .await?
            .into_iter()
            .filter(|resource| !resource.is_archived)
            .collect();
        let still_lacking = find_missing(self.pool(), self.project_id, live, |subject| {
            rules_of_subject(&self.rules, &self.accounts, subject)
        })
        .await?;
        let mut resolved = 0;
        for (finding, resource, kept, _) in open {
            let entry = still_lacking
                .iter()
                .find(|entry| entry.subject.id == *resource);
            let written = match entry {
                None => sqlx::query(
                    r#"UPDATE "CloudTagFinding" SET "resolvedAt" = $2, "updatedAt" = now()
                       WHERE "_id" = $1"#,
                )
                .bind(finding)
                .bind(self.now)
                .execute(self.pool())
                .await
                .map(|_| true),
                Some(entry) => {
                    let missing = entry.missing_json();
                    if kept.as_ref() == Some(&missing) {
                        Ok(false)
                    } else {
                        sqlx::query(
                            r#"UPDATE "CloudTagFinding" SET "missingTags" = $2, "updatedAt" = now()
                               WHERE "_id" = $1"#,
                        )
                        .bind(finding)
                        .bind(missing)
                        .execute(self.pool())
                        .await
                        .map(|_| false)
                    }
                }
            };
            match written {
                Ok(true) => resolved += 1,
                Ok(false) => {}
                Err(error) => tracing::error!(
                    "CloudTagWatcher: finding {finding} could not be brought up to date: {error}"
                ),
            }
        }
        Ok(resolved)
    }

    /// Step 3: who created each new resource whose creator is not known yet, from the change
    /// log, and the member of the project they are.
    async fn find_creators(&self) -> Result<u64, WatchError> {
        let looked_since = self.now - Duration::hours(CREATOR_LOOKUP_HOURS);
        let without_creator = format!(r#"{OPEN_FINDINGS} AND f."creatorActor" IS NULL"#);
        let sql = format!(
            r#"SELECT pending.*, r."_id" AS "resourceId", r."cloudProvider", r."providerResourceId",
                      r."createdAt" AS "resourceCreatedAt"
               FROM (SELECT f."_id", f."foundAt", f."cloudResourceId" FROM {without_creator}
                     ORDER BY f."foundAt" ASC, f."_id" ASC LIMIT $4) pending
               LEFT JOIN "CloudResource" r
                    ON r."_id" = pending."cloudResourceId" AND r."deletedAt" IS NULL
               ORDER BY pending."foundAt" ASC, pending."_id" ASC"#
        );
        let mut creators_found = 0;
        let mut place: Place = (looked_since, Uuid::max());
        while !self
            .stops_before("findings without a creator", &without_creator, place)
            .await?
        {
            let pending = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(self.project_id)
                .bind(place.0)
                .bind(place.1)
                .bind(self.page_size)
                .fetch_all(self.pool())
                .await?;
            let Some(last) = pending.last() else {
                break;
            };
            place = (last.try_get("foundAt")?, last.try_get("_id")?);
            creators_found += self.find_creators_of(&pending).await?;
        }
        Ok(creators_found)
    }

    /// The creators of the findings in `pending`.
    async fn find_creators_of(&self, pending: &[PgRow]) -> Result<u64, WatchError> {
        // Each finding with its resource: (finding, resource, its names in the logs).
        let mut waiting: Vec<(Uuid, Uuid, Vec<String>)> = Vec::new();
        let mut row_ids: Vec<String> = Vec::new();
        let mut all_log_ids: Vec<String> = Vec::new();
        let mut earliest = self.now;
        for row in pending {
            let Some(resource) = row.try_get::<Option<Uuid>, _>("resourceId")? else {
                continue;
            };
            let provider = row
                .try_get::<Option<String>, _>("cloudProvider")?
                .unwrap_or_default();
            let provider_resource_id = row
                .try_get::<Option<String>, _>("providerResourceId")?
                .unwrap_or_default();
            let names = log_ids(&provider, &provider_resource_id);
            for name in &names {
                if !all_log_ids.contains(name) {
                    all_log_ids.push(name.clone());
                }
            }
            if let Some(created) = row.try_get::<Option<DateTime<Utc>>, _>("resourceCreatedAt")? {
                earliest = earliest.min(created);
            }
            row_ids.push(resource.to_string());
            waiting.push((row.try_get("_id")?, resource, names));
        }
        if waiting.is_empty() {
            return Ok(0);
        }
        let clickhouse = self
            .deps
            .clickhouse
            .as_ref()
            .ok_or(WatchError::NoClickHouse)?;
        let calls = read_create_calls(
            clickhouse,
            self.project_id,
            earliest - Duration::hours(CREATOR_LOOK_BACK_HOURS),
            self.now,
            &row_ids,
            &all_log_ids,
        )
        .await?;
        let mut creators_found = 0;
        for (finding, resource, names) in waiting {
            let Some(call) = find_create_call(&calls, &resource.to_string(), &names) else {
                continue;
            };
            if call.actor.is_empty() {
                continue;
            }
            let member = find_member(self.pool(), self.project_id, &call.actor).await?;
            let kept = sqlx::query(
                r#"UPDATE "CloudTagFinding"
                   SET "creatorActor" = $2, "creatorUserId" = COALESCE($3, "creatorUserId"), "updatedAt" = now()
                   WHERE "_id" = $1"#,
            )
            .bind(finding)
            .bind(js::slice(&call.actor, CREATOR_MAX_LENGTH))
            .bind(member)
            .execute(self.pool())
            .await;
            match kept {
                Ok(_) => creators_found += 1,
                Err(error) => tracing::error!(
                    "CloudTagWatcher: the creator of finding {finding} could not be kept: {error}"
                ),
            }
        }
        Ok(creators_found)
    }

    /// The on-call policies a project's alert pages.
    async fn read_policies(&self, setting_id: Uuid) -> Result<Vec<Uuid>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT j."onCallDutyPolicyId" FROM "CloudTagSettingOnCallDutyPolicy" j
               JOIN "OnCallDutyPolicy" p ON p."_id" = j."onCallDutyPolicyId" AND p."deletedAt" IS NULL
               WHERE j."cloudTagSettingId" = $1
               ORDER BY j."onCallDutyPolicyId""#,
        )
        .bind(setting_id)
        .fetch_all(self.pool())
        .await
    }

    /// Step 4: telling people of the findings due - by email, once an hour or one a
    /// resource, and by an alert per account when the project asks.
    async fn tell(
        &self,
        setting: &Setting,
        state: &mut WatchState,
    ) -> Result<(u64, u64), WatchError> {
        let email_each_resource = setting.email_each_resource;
        // Everything new goes out once an hour, unless each resource goes alone.
        if !email_each_resource && !is_digest_due(state.last_digest_at.as_deref(), self.now) {
            return Ok((0, 0));
        }
        let open = sqlx::query(
            r#"SELECT f."_id", f."cloudResourceId", f."cloudAccountId", f."missingTags", f."creatorActor",
                      f."creatorUserId", f."foundAt", r."_id" AS "resourceId", r."name", r."cloudProvider",
                      r."cloudResourceType", r."providerResourceId", r."cloudTags"
               FROM "CloudTagFinding" f
               LEFT JOIN "CloudResource" r ON r."_id" = f."cloudResourceId" AND r."deletedAt" IS NULL
               WHERE f."projectId" = $1 AND f."resolvedAt" IS NULL AND f."notifiedAt" IS NULL
                 AND f."deletedAt" IS NULL
               ORDER BY f."foundAt" ASC, f."_id" ASC
               LIMIT $2"#,
        )
        .bind(self.project_id)
        .bind(self.page_size)
        .fetch_all(self.pool())
        .await?;
        let mut notices: Vec<Notice> = Vec::new();
        for row in &open {
            if row.try_get::<Option<Uuid>, _>("resourceId")?.is_none() {
                continue;
            }
            let found_at: DateTime<Utc> = row.try_get("foundAt")?;
            let creator_actor: Option<String> = row.try_get("creatorActor")?;
            if !is_finding_due(creator_actor.as_deref(), found_at, self.now) {
                continue;
            }
            let account_row_id: Option<Uuid> = row.try_get("cloudAccountId")?;
            let account_name = account_row_id
                .and_then(|id| {
                    self.accounts
                        .iter()
                        .find(|account| account.key.row_id == id.to_string())
                })
                .map(|account| {
                    js::trim(if account.name.is_empty() {
                        &account.key.account_id
                    } else {
                        &account.name
                    })
                    .to_string()
                })
                .unwrap_or_default();
            let name = row
                .try_get::<Option<String>, _>("name")?
                .unwrap_or_default();
            let provider_resource_id = row
                .try_get::<Option<String>, _>("providerResourceId")?
                .unwrap_or_default();
            let missing: Option<Value> = row.try_get("missingTags")?;
            let tags: Option<Value> = row.try_get("cloudTags")?;
            notices.push(Notice {
                finding_id: row.try_get("_id")?,
                resource_id: row.try_get("cloudResourceId")?,
                resource_name: js::trim(if name.is_empty() {
                    &provider_resource_id
                } else {
                    &name
                })
                .to_string(),
                provider: row
                    .try_get::<Option<String>, _>("cloudProvider")?
                    .unwrap_or_default(),
                resource_type: row
                    .try_get::<Option<String>, _>("cloudResourceType")?
                    .unwrap_or_default(),
                account_row_id,
                account_name,
                creator_actor: creator_actor.filter(|actor| !actor.is_empty()),
                creator_user_id: row.try_get("creatorUserId")?,
                missing: read_missing_list(missing.as_ref()),
                declared_code: managed_as_code(read_tags(tags.as_ref())),
            });
        }
        if notices.is_empty() {
            return Ok((0, 0));
        }
        let mut emails = 0;
        let mut alerts = 0;
        if setting.notify_people {
            let told = recipients(self.pool(), self.project_id, &notices).await?;
            let link = tags_link(
                &format!("{}/dashboard", self.deps.public_base_url()),
                self.project_id,
            );
            emails = email(
                &self.deps.effective_mail_service(),
                self.project_id,
                &told,
                email_each_resource,
                &self.rules,
                Some(link.as_str()),
            )
            .await;
        }
        if setting.raise_alert {
            let policies = self.read_policies(setting.id).await?;
            alerts = raise_alerts(
                self.deps,
                self.project_id,
                &notices,
                setting.alert_severity_id,
                &policies,
                self.now,
            )
            .await;
        }
        // Told, or nobody to tell: never told again.
        let due: Vec<Uuid> = notices.iter().map(|notice| notice.finding_id).collect();
        sqlx::query(
            r#"UPDATE "CloudTagFinding" SET "notifiedAt" = $3, "updatedAt" = now()
               WHERE "projectId" = $1 AND "_id" = ANY($2)"#,
        )
        .bind(self.project_id)
        .bind(&due)
        .bind(self.now)
        .execute(self.pool())
        .await?;
        if !email_each_resource {
            state.last_digest_at = Some(iso(self.now));
        }
        Ok((emails, alerts))
    }

    /// Step 5: once a UTC day, each account's resources counted - those listed, those carrying
    /// every required tag of the account, and each tag.
    async fn count_day(&self, state: &mut WatchState) -> Result<u64, WatchError> {
        let today: NaiveDate = self.now.date_naive();
        let day_text = today.format("%Y-%m-%d").to_string();
        if state.last_counted_day.as_deref() == Some(day_text.as_str()) || self.accounts.is_empty()
        {
            return Ok(0);
        }
        let day = today
            .and_hms_opt(0, 0, 0)
            .map(|day| day.and_utc())
            .unwrap_or(self.now);
        let keys: Vec<AccountKey> = self
            .accounts
            .iter()
            .map(|account| account.key.clone())
            .collect();
        let rows = count_resources(self.pool(), self.project_id, &keys, &self.rules).await?;
        let mut counted = 0;
        for account in &self.accounts {
            let row = rows.get(&format!(
                "{}|{}",
                account.key.provider,
                account.key.account_id.to_lowercase()
            ));
            let mut key_counts = Map::new();
            for rule in rules_for_account(&self.rules, Some(account.key.row_id.as_str())) {
                let index = self
                    .rules
                    .iter()
                    .position(|candidate| candidate.id == rule.id);
                let count = row
                    .and_then(|row| index.and_then(|index| row.by_rule.get(index)))
                    .copied()
                    .unwrap_or(0);
                key_counts.insert(normalize_cloud_tag_key(&rule.key), json!(count));
            }
            let Ok(account_id) = Uuid::parse_str(&account.key.row_id) else {
                continue;
            };
            let total = row.map_or(0, |row| row.total);
            let covered = row.map_or(0, |row| row.covered);
            let kept = self
                .keep_count(account_id, day, total, covered, Value::Object(key_counts))
                .await;
            match kept {
                Ok(()) => counted += 1,
                Err(error) => tracing::error!(
                    "CloudTagWatcher: account {account_id}'s count could not be kept: {error}"
                ),
            }
        }
        // Kept as long as the costs are.
        sqlx::query(r#"DELETE FROM "CloudTagCoverageDay" WHERE "projectId" = $1 AND "day" < $2"#)
            .bind(self.project_id)
            .bind(day - Duration::days(COUNTS_KEPT_DAYS))
            .execute(self.pool())
            .await?;
        state.last_counted_day = Some(day_text);
        Ok(counted)
    }

    async fn keep_count(
        &self,
        account_id: Uuid,
        day: DateTime<Utc>,
        total: i64,
        covered: i64,
        key_counts: Value,
    ) -> Result<(), sqlx::Error> {
        let existing: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "CloudTagCoverageDay"
               WHERE "cloudAccountId" = $1 AND "day" = $2 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(account_id)
        .bind(day)
        .fetch_optional(self.pool())
        .await?;
        let total = i32::try_from(total).unwrap_or(i32::MAX);
        let covered = i32::try_from(covered).unwrap_or(i32::MAX);
        match existing {
            Some(id) => {
                sqlx::query(
                    r#"UPDATE "CloudTagCoverageDay"
                       SET "resourceCount" = $2, "coveredCount" = $3, "keyCounts" = $4, "updatedAt" = now()
                       WHERE "_id" = $1"#,
                )
                .bind(id)
                .bind(total)
                .bind(covered)
                .bind(key_counts)
                .execute(self.pool())
                .await?;
            }
            None => {
                sqlx::query(
                    r#"INSERT INTO "CloudTagCoverageDay" ("_id", "version", "projectId", "cloudAccountId",
                           "day", "resourceCount", "coveredCount", "keyCounts", "createdAt", "updatedAt")
                       VALUES ($1, 1, $2, $3, $4, $5, $6, $7, now(), now())"#,
                )
                .bind(Uuid::new_v4())
                .bind(self.project_id)
                .bind(account_id)
                .bind(day)
                .bind(total)
                .bind(covered)
                .bind(key_counts)
                .execute(self.pool())
                .await?;
            }
        }
        Ok(())
    }
}

/// `runForProject`: the five steps for one project, its watch state kept after them.
pub async fn run_for_project(
    deps: &ExecutorDeps,
    project_id: Uuid,
    now: DateTime<Utc>,
    deadline: &JobDeadline,
) -> Result<WatchResult, WatchError> {
    let mut result = WatchResult::default();
    let rules = read_rules(&deps.pool, project_id).await?;
    if rules.is_empty() {
        return Ok(result);
    }
    // The project watches from its first required tag on.
    let watched_since: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT MIN("createdAt") FROM "CloudRequiredTag" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(&deps.pool)
    .await?;
    let watched_since = watched_since.unwrap_or(now);
    let setting = setting_of(&deps.pool, project_id).await?;
    let mut state = read_watch_state(setting.watch_state.as_ref());
    let accounts = read_accounts(&deps.pool, project_id).await?;
    // An account is watched from its first full listing seen on.
    for account in &accounts {
        if let Some(listed) = account.inventory_listed_at {
            state
                .accounts
                .entry(account.key.row_id.clone())
                .or_insert_with(|| iso(listed));
        }
    }
    let run = ProjectRun {
        deps,
        deadline,
        project_id,
        rules,
        accounts,
        now,
        page_size: PAGE_SIZE,
    };
    result.found = run.find_new_resources(&state, watched_since).await?;
    result.resolved = run.read_open_findings_again().await?;
    result.creators_found = run.find_creators().await?;
    let (emails, alerts) = run.tell(&setting, &mut state).await?;
    result.emails_sent = emails;
    result.alerts_raised = alerts;
    result.days_counted = run.count_day(&mut state).await?;
    sqlx::query(
        r#"UPDATE "CloudTagSetting" SET "watchState" = $2, "updatedAt" = now() WHERE "_id" = $1"#,
    )
    .bind(setting.id)
    .bind(state.to_json())
    .execute(&deps.pool)
    .await?;
    Ok(result)
}

/// What a run did.
#[derive(Debug, Default)]
pub struct RunReport {
    /// The projects watched.
    pub projects: u64,
    /// What their watches did, together.
    pub done: WatchResult,
    /// The projects the run had no time left for.
    pub left_for_later: u64,
    /// The projects that could not be watched, each with why.
    pub failed: Vec<(Uuid, WatchError)>,
}

/// `runAll`: every project with a required tag, from just after the one the last run started
/// last, until the run's deadline passes.
pub async fn run_all(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
    ctx: &WorkerJobContext,
) -> Result<RunReport, sqlx::Error> {
    let projects: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "projectId" FROM "CloudRequiredTag" WHERE "deletedAt" IS NULL LIMIT $1"#,
    )
    .bind(LIMIT_MAX)
    .fetch_all(&deps.pool)
    .await?;
    let cursor = if projects.is_empty() {
        None
    } else {
        read_cursor(deps.cache.as_ref(), WATCH_CLOUD_TAGS_JOB).await
    };
    let projects = order_for_rotation(projects, |id| Some(id.to_string()), cursor.as_deref());
    let mut rotation = RotationRun::new(deps.cache.as_ref(), WATCH_CLOUD_TAGS_JOB);
    let mut report = RunReport::default();
    for (index, (key, project_id)) in projects.iter().enumerate() {
        if !rotation.begin(key, &ctx.deadline).await {
            report.left_for_later = (projects.len() - index) as u64;
            break;
        }
        match run_for_project(deps, *project_id, now, &ctx.deadline).await {
            Ok(done) => {
                report.projects += 1;
                report.done += done;
            }
            Err(error) => {
                tracing::error!(
                    project_id = %project_id,
                    "CloudTagWatcher: project {project_id} could not be watched: {error}"
                );
                report.failed.push((*project_id, error));
            }
        }
    }
    rotation.finish(projects.len());
    Ok(report)
}

/// The run's outcome: failed, naming each project that could not be watched.
pub fn run_result(report: &RunReport) -> Result<JobExecutionResult, HandlerError> {
    let done = report.done;
    let summary = format!(
        "Watched {} project(s) with required tags: {} new finding(s), {} closed, {} creator(s) found, {} email(s) sent, {} alert(s) raised, {} account(s) counted; {} project(s) left for the next run.",
        report.projects,
        done.found,
        done.resolved,
        done.creators_found,
        done.emails_sent,
        done.alerts_raised,
        done.days_counted,
        report.left_for_later
    );
    if report.failed.is_empty() {
        return Ok(JobExecutionResult {
            records_processed: report.projects,
            summary,
        });
    }
    let failures: Vec<String> = report
        .failed
        .iter()
        .map(|(project, error)| format!("{project}: {error}"))
        .collect();
    Err(HandlerError::Failed(format!(
        "{} project(s) could not be watched and are watched again next run ({ISSUE}). {summary} {}",
        report.failed.len(),
        failures.join(" ")
    )))
}

#[derive(Debug)]
struct WatchCloudTagsExecutor {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for WatchCloudTagsExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let report = run_all(&self.deps, Utc::now(), ctx)
            .await
            .map_err(|error| {
                HandlerError::Failed(format!(
                    "The projects with required tags could not be read: {error}"
                ))
            })?;
        run_result(&report)
    }
}

/// Puts `Cloud:WatchCloudTags` on the worker's executors.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        WATCH_CLOUD_TAGS_JOB,
        Arc::new(WatchCloudTagsExecutor { deps: deps.clone() }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn what_the_watcher_keeps_is_read_back_with_care() {
        let state = read_watch_state(Some(&json!({
            "accounts": {"a": "2026-11-24T10:00:00.000Z", "b": "not a time", "c": 5},
            "lastDigestAt": "2026-11-24T11:00:00.000Z",
            "lastCountedDay": "2026-11-24",
        })));
        assert_eq!(state.accounts.len(), 1);
        assert_eq!(
            state.last_digest_at.as_deref(),
            Some("2026-11-24T11:00:00.000Z")
        );
        assert_eq!(
            read_watch_state(Some(&json!([1, 2]))),
            WatchState::default()
        );
        assert_eq!(read_watch_state(Some(&state.to_json())), state);
        assert_eq!(iso(at("2026-11-24T10:00:00Z")), "2026-11-24T10:00:00.000Z");
    }

    #[test]
    fn an_email_goes_out_once_an_hour_and_a_finding_waits_for_its_creator() {
        let now = at("2026-11-24T12:00:00Z");
        assert!(is_digest_due(None, now));
        assert!(is_digest_due(Some("2026-11-24T11:05:00.000Z"), now));
        assert!(!is_digest_due(Some("2026-11-24T11:06:00.000Z"), now));
        assert!(is_finding_due(Some("alice@example.com"), now, now));
        assert!(!is_finding_due(None, at("2026-11-24T11:16:00Z"), now));
        assert!(is_finding_due(None, at("2026-11-24T11:15:00Z"), now));
        assert!(!is_finding_due(Some(""), now, now));
    }

    #[tokio::test]
    async fn cloud_tags_watcher_pg_coverage_push() -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let aid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, 'TagWatch', $2, 1, NOW(), NOW())"#,
        )
        .bind(pid)
        .bind(format!("tw-{pid}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudAccount" ("_id", "projectId", "name", "provider", "accountId", "inventoryListedAt", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Prod AWS', 'aws', '123456789012', NOW(), 1, NOW(), NOW())"#,
        )
        .bind(aid)
        .bind(pid)
        .execute(&pool)
        .await?;

        let s1 = setting_of(&pool, pid).await.map_err(|e| format!("{e:?}"))?;
        let s2 = setting_of(&pool, pid).await.map_err(|e| format!("{e:?}"))?;
        assert_eq!(s1.id, s2.id);

        let accounts = read_accounts(&pool, pid).await?;
        assert_eq!(accounts.len(), 1);
        assert!(account_of(&accounts, "aws", "123456789012").is_some());
        assert!(account_of(&accounts, "gcp", "123456789012").is_none());

        // Exercise run_result formatting for empty, ok, and failed reports
        let empty_rep = RunReport::default();
        assert!(run_result(&empty_rep).is_ok());
        let mut ok_rep = RunReport {
            projects: 2,
            left_for_later: 1,
            ..RunReport::default()
        };
        assert!(run_result(&ok_rep).is_ok());
        ok_rep
            .failed
            .push((pid, WatchError::Settings("boom".to_string())));
        assert!(run_result(&ok_rep).is_err());

        // Seed CloudRequiredTag + CloudResource + run_all & WatchCloudTagsExecutor -> inserts then updates CloudTagCoverageDay!
        let tag_id = Uuid::new_v4();
        let res_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudRequiredTag" ("_id", "projectId", "tagKey", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'owner', 1, NOW(), NOW())"#,
        )
        .bind(tag_id)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudResource" (
                   "_id", "projectId", "name", "slug", "resourceIdentifier", "providerResourceId",
                   "cloudProvider", "cloudResourceType", "cloudAccountId", "cloudRegion",
                   "cloudTags", "createdAt", "updatedAt", "version"
               ) VALUES (
                   $1, $2, 'untagged-vm', $3, 'arn:aws:ec2:us-east-1:123456789012:instance/i-untagged',
                   'arn:aws:ec2:us-east-1:123456789012:instance/i-untagged', 'aws', 'aws_ec2_instance',
                   '123456789012', 'us-east-1', '{}'::jsonb, NOW(), NOW(), 1
               )"#,
        )
        .bind(res_id)
        .bind(pid)
        .bind(format!("ut-{}", res_id.simple()))
        .execute(&pool)
        .await?;

        let service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let cache: Arc<dyn ou_cache::CacheBackend> =
            Arc::new(ou_cache::LocalCacheBackend::new(100));
        let mut deps = ExecutorDeps::new(pool.clone(), service, cache);
        let ch_guard = ou_db_ch::testing::fresh_clickhouse_tables(&["ChangeEventV1"]).await?;
        if let Some((_, ch)) = &ch_guard {
            deps.clickhouse = Some(ch.clone());
        }
        let mut reg = DomainExecutorRegistry::ported_only();
        register_executors(&mut reg, &deps);

        let spec = ou_workers::catalog::find_job_spec(WATCH_CLOUD_TAGS_JOB, false)
            .or_else(|| ou_workers::catalog::find_job_spec(WATCH_CLOUD_TAGS_JOB, true))
            .ok_or("missing watch cloud tags spec")?;
        let exec = WatchCloudTagsExecutor { deps: deps.clone() };

        // 1. Expired deadline records left_for_later = 1
        let expired =
            ou_workers::execution::JobDeadline::with_timeout(std::time::Duration::from_secs(10));
        expired.end(ou_workers::execution::DeadlineReason::Timeout(
            "test".into(),
        ));
        let exp_ctx = WorkerJobContext::new(
            WATCH_CLOUD_TAGS_JOB,
            ou_workers::queues::QueueName::Worker,
            json!({}),
            expired,
        );
        let exp_rep = run_all(&deps, Utc::now(), &exp_ctx).await?;
        assert_eq!(exp_rep.left_for_later, 1);

        // 2. First live run inserts CloudTagCoverageDay & creates finding
        let ok_ctx = WorkerJobContext::new(
            WATCH_CLOUD_TAGS_JOB,
            ou_workers::queues::QueueName::Worker,
            json!({}),
            ou_workers::execution::JobDeadline::with_timeout(std::time::Duration::from_secs(30)),
        );
        let exec_res = exec.execute(spec, &ok_ctx).await?;
        assert_eq!(exec_res.records_processed, 1);

        // 3. Seed an open CloudTagFinding with stale missingTags + clear lastCountedDay in watchState:
        //    second run updates CloudTagCoverageDay AND updates missingTags (lines 518-525);
        //    third run (after adding the tag) resolves the finding!
        sqlx::query(
            r#"INSERT INTO "CloudTagFinding" (
                   "_id", "projectId", "cloudResourceId", "missingTags", "foundAt",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, '["owner","extra-stale"]'::jsonb, NOW(), NOW(), NOW(), 1)
               ON CONFLICT DO NOTHING"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(res_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"UPDATE "CloudTagSetting" SET "watchState" = '{}'::jsonb WHERE "projectId" = $1"#,
        )
        .bind(pid)
        .execute(&pool)
        .await?;
        let second = run_for_project(&deps, pid, Utc::now(), &JobDeadline::none())
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(second.days_counted, 1);

        // Now add the missing tag to the resource so read_open_findings_again resolves the open finding!
        sqlx::query(
            r#"UPDATE "CloudResource" SET "cloudTags" = '{"owner":"platform"}'::jsonb WHERE "_id" = $1"#,
        )
        .bind(res_id)
        .execute(&pool)
        .await?;
        let third = run_for_project(&deps, pid, Utc::now(), &JobDeadline::none())
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(third.resolved >= 1);
        Ok(())
    }

    /// Two rows are read at a time here. One run comes to a new resource behind those that have
    /// their tags, to an open finding behind those that stay open, and to one whose creator is
    /// known behind those whose creator is not.
    #[tokio::test]
    async fn a_run_looks_at_everything_new_and_everything_open(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let (_ch, clickhouse) = ou_testkit::or_skip!(
            ou_db_ch::testing::fresh_clickhouse_tables(&["ChangeEventV1"]).await?
        );
        let project = Uuid::new_v4();
        let seed = format!(
            r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ('{project}', 1, 'Acme', 'acme');
               INSERT INTO "CloudConnection" (version, "projectId", name, provider, secrets)
               VALUES (1, '{project}', 'AWS', 'aws', 'x');
               INSERT INTO "CloudAccount" (version, "projectId", name, provider, "accountId")
               VALUES (1, '{project}', 'prod', 'aws', '111111111111');
               INSERT INTO "CloudRequiredTag" (version, "projectId", "tagKey")
               VALUES (1, '{project}', 'team');
               INSERT INTO "CloudResource" (version, "projectId", name, slug, "resourceIdentifier",
                   "cloudProvider", "cloudAccountId", "cloudResourceKind", "cloudResourceType",
                   "providerResourceId", "cloudConnectionId", "cloudTags", "createdAt")
               SELECT 1, '{project}', kind || n, kind || n, kind || n, 'aws', '111111111111',
                   'resource', 'AWS::EC2::Instance',
                   'arn:aws:ec2:us-east-1:111111111111:instance/' || kind || n, connection._id,
                   CASE WHEN kind = 'open' AND n < 5 OR kind = 'new' AND n = 5
                        THEN '{{}}'::jsonb ELSE '{{"team": "web"}}' END,
                   now() - age + n * interval '1 second'
               FROM "CloudConnection" connection, generate_series(1, 5) n,
                    (VALUES ('open', interval '10 days'), ('new', interval '1 hour')) of (kind, age);
               INSERT INTO "CloudTagFinding" (version, "projectId", "cloudResourceId", "foundAt")
               SELECT 1, "projectId", _id, "createdAt" + interval '9 days 22 hours'
               FROM "CloudResource" WHERE name LIKE 'open%';"#
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(seed))
            .execute(&pool)
            .await?;
        let now = Utc::now();
        let created = json!({
            "projectId": project, "_id": Uuid::new_v4(), "eventType": "config-change",
            "title": "RunInstances", "time": ou_db_ch::format_clickhouse_datetime64(now - Duration::days(9)),
            "retentionDate": "2099-01-01 00:00:00",
            "attributes": {
                "oneuptime.change.source": "cloud", "oneuptime.change.status": "succeeded",
                "cloud.provider": "aws", "oneuptime.cloud.operation": "ec2:RunInstances",
                "oneuptime.cloud.actor": "alice@example.com", "oneuptime.cloud.resource_ids": "open4",
            },
        });
        clickhouse
            .insert_json_each_row_bytes("ChangeEventV1", format!("{created}\n").as_bytes())
            .await?;

        let service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let cache = Arc::new(ou_cache::LocalCacheBackend::new(100));
        let deps = ExecutorDeps::new(pool.clone(), service, cache).with_clickhouse(clickhouse);
        let deadline = JobDeadline::none();
        let run = ProjectRun {
            deps: &deps,
            deadline: &deadline,
            project_id: project,
            rules: read_rules(&pool, project).await?,
            accounts: read_accounts(&pool, project).await?,
            now,
            page_size: 2,
        };
        let watched_since = now - Duration::days(2);
        let mut state = WatchState::default();
        for account in &run.accounts {
            let account = account.key.row_id.clone();
            state.accounts.insert(account, iso(watched_since));
        }
        assert_eq!(run.find_new_resources(&state, watched_since).await?, 1);
        assert_eq!(run.read_open_findings_again().await?, 1);
        assert_eq!(run.find_creators().await?, 1);
        let findings: Vec<(String, bool, Option<String>)> = sqlx::query_as(
            r#"SELECT r.name, f."resolvedAt" IS NOT NULL, f."creatorActor"
               FROM "CloudTagFinding" f JOIN "CloudResource" r ON r._id = f."cloudResourceId"
               ORDER BY r.name"#,
        )
        .fetch_all(&pool)
        .await?;
        let finding = |name: &str, resolved: bool, creator: Option<&str>| {
            (name.to_string(), resolved, creator.map(str::to_string))
        };
        assert_eq!(
            findings,
            [
                finding("new5", false, None),
                finding("open1", false, None),
                finding("open2", false, None),
                finding("open3", false, None),
                finding("open4", false, Some("alice@example.com")),
                finding("open5", true, None),
            ]
        );

        // A run whose time is up says how many it left.
        deadline.end(ou_workers::execution::DeadlineReason::Timeout(
            "test".into(),
        ));
        let log = ou_testkit::CapturedLog::default();
        let _listening = log.listen();
        assert_eq!(run.read_open_findings_again().await?, 0);
        let left = "5 open findings are left for the project's next run";
        assert!(log.lines().iter().any(|line| line.contains(left)));
        Ok(())
    }
}
