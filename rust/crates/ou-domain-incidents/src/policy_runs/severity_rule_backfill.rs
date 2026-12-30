//! `OnCallDutyPolicy:BackfillNotificationRulesForNewSeverities`: the notification rules a
//! severity created later gets (Node's `BackfillNotificationRulesForNewSeverities` job).
//!
//! A responder's default rules are written when they join a project and when they verify a
//! way to be reached, for the severities that exist then. A severity added later had a rule
//! for nobody, so every incident or alert on it paged no one. This job gives each responder
//! rules on a severity created in the last hour, as the paging ladder starts a new card
//! (`getPagingLadderStepsForNewCell`):
//!
//! - someone with rules of the type gets the steps most of their live cards share (their
//!   archived ones when no live card has any), or an opt-out when those cards only opt out;
//! - someone with a verified email and no rule of the type gets the project's default email
//!   steps, or one at once when the project has no default ladder;
//! - someone who already has a rule on it, or who joined after it was created (their own
//!   defaults covered it), is left alone.
//!
//! It writes rules on the new severity only, and never the same rule twice. The severities'
//! create hooks queue it at once ([`queue_backfill`]); it also runs every five minutes over
//! the last hour's severities, under one sweep lock.

use crate::state::DomainError;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::redis_semaphore::{LockRequest, Semaphore, SemaphoreError};
use ou_db_pg::list_order::in_list_order;
use ou_notifications::user_notification_rule_defaults::default_ladder_waits_for_channel;
use ou_runtime::app_metrics::worker::{count_enqueue, Enqueued};
use ou_runtime::job_failures::one_failed;
use ou_runtime::own_telemetry::with_queueing_trace;
use ou_workers::queues::QueueName;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::time::Duration;
use uuid::Uuid;

/// The job's name, as Node's `RunCron` knows it.
pub const JOB_NAME: &str = "OnCallDutyPolicy:BackfillNotificationRulesForNewSeverities";

/// How far back a run looks for new severities (`BACKFILL_LOOKBACK_IN_MINUTES`).
const LOOKBACK_MINUTES: i64 = 60;

/// The sweep lock's namespace and lifetime (`SWEEP_LOCK_NAMESPACE`, `SWEEP_LOCK_TIMEOUT_MS`).
const SWEEP_LOCK_NAMESPACE: &str = "Workers.Cron";
const SWEEP_LOCK_TIMEOUT: Duration = Duration::from_secs(6 * 60);

/// How many severities of a kind are read (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;

/// The rule columns that name a way to be reached, in Node's `ON_CALL_PAGE_CHANNELS` order.
const METHOD_COLUMNS: [&str; 11] = [
    "userCallId",
    "userSmsId",
    "userWhatsAppId",
    "userTelegramId",
    "userPushId",
    "userEmailId",
    "userSlackId",
    "userMicrosoftTeamsId",
    "userMattermostId",
    "userWebhookId",
    "customNotificationChannelId",
];

/// The same columns, gentlest channel first (`GENTLEST_FIRST`): the order of a ladder's steps
/// that wait as long.
const GENTLEST_FIRST: [&str; 11] = [
    "userPushId",
    "userEmailId",
    "userSlackId",
    "userMicrosoftTeamsId",
    "userMattermostId",
    "userTelegramId",
    "userWhatsAppId",
    "userSmsId",
    "userCallId",
    "userWebhookId",
    "customNotificationChannelId",
];

/// The push column, whose steps carry an alert level and a repeat.
const PUSH_COLUMN: &str = "userPushId";

/// The push alert levels, and the one a step without a known level gets
/// (`PUSH_NOTIFICATION_LEVELS`, `DEFAULT_PUSH_NOTIFICATION_LEVEL`).
const PUSH_LEVELS: [&str; 2] = ["Critical", "Standard"];
const DEFAULT_PUSH_LEVEL: &str = "Critical";

/// The repeats a push rule may have, in minutes, 0 for none (`REPEAT_EVERY_MINUTES_OPTIONS`).
const REPEAT_OPTIONS: [i32; 8] = [0, 1, 2, 3, 5, 10, 15, 30];

/// The kind of a severity: its table, the rule column it scopes, and the rule types it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeverityKind {
    /// An `IncidentSeverity`.
    Incident,
    /// An `AlertSeverity`.
    Alert,
}

impl SeverityKind {
    /// The kind of the severities in `table`, if it holds severities.
    pub fn of_table(table: &str) -> Option<Self> {
        match table {
            "IncidentSeverity" => Some(Self::Incident),
            "AlertSeverity" => Some(Self::Alert),
            _ => None,
        }
    }

    const fn table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentSeverity",
            Self::Alert => "AlertSeverity",
        }
    }

    const fn rule_column(self) -> &'static str {
        match self {
            Self::Incident => "incidentSeverityId",
            Self::Alert => "alertSeverityId",
        }
    }

    /// The rule types a severity of this kind scopes (`RULE_TYPES_BY_SEVERITY_KIND`).
    const fn rule_types(self) -> [&'static str; 2] {
        match self {
            Self::Incident => [
                "When incident on-call policy is executed",
                "When incident episode on-call policy is executed",
            ],
            Self::Alert => [
                "When alert on-call policy is executed",
                "When alert episode on-call policy is executed",
            ],
        }
    }
}

/// A severity created in the last hour (`NewSeverity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSeverity {
    /// Its id.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// Incident or alert.
    pub kind: SeverityKind,
    /// When it was created.
    pub created_at: Option<DateTime<Utc>>,
}

/// One step of a ladder: a way to be reached, after a wait (`PagingLadderStep`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LadderStep {
    /// The rule column that names the way to be reached.
    pub column: &'static str,
    /// The way to be reached.
    pub method_id: Uuid,
    /// Minutes after the page starts.
    pub wait: i32,
    /// A push step's alert level and repeat; `None` for every other channel.
    pub push: Option<(String, i32)>,
}

/// A person's rule, as the ladder reads it (`PagingLadderRule`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LadderRule {
    /// The severity it is on, if any.
    pub severity_id: Option<Uuid>,
    /// Its `notifyAfterMinutes`.
    pub wait: i32,
    /// Whether it opts out.
    pub is_opt_out: bool,
    /// Its `pushNotificationLevel`.
    pub push_level: Option<String>,
    /// Its `repeatEveryMinutes`.
    pub repeat: i32,
    /// The ways to be reached it names, by column.
    pub methods: Vec<(&'static str, Uuid)>,
}

/// What a new card starts with (`PagingLadderNewCell`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCell {
    /// Its steps.
    pub steps: Vec<LadderStep>,
    /// Whether it opts out: no steps, and the cards it was made from opted out.
    pub is_muted: bool,
}

/// A wait in whole minutes, never below zero (`readWait`).
fn read_wait(wait: i32) -> i32 {
    wait.max(0)
}

/// A push level Node knows, else the default (`readPushLevel`).
fn read_push_level(level: Option<&str>) -> String {
    level
        .filter(|level| PUSH_LEVELS.contains(level))
        .unwrap_or(DEFAULT_PUSH_LEVEL)
        .to_string()
}

/// A repeat above zero, else none (`readRepeat`).
fn read_repeat(repeat: i32) -> i32 {
    repeat.max(0)
}

/// A repeat a push rule may be written with, else none (`getRepeatEveryMinutes`).
fn writable_repeat(repeat: i32) -> i32 {
    if REPEAT_OPTIONS.contains(&repeat) {
        repeat
    } else {
        0
    }
}

/// A rule's steps: one for each way to be reached it names, none when it opts out
/// (`getPagingLadderStepsFromRule`).
pub fn steps_from_rule(rule: &LadderRule) -> Vec<LadderStep> {
    if rule.is_opt_out {
        return Vec::new();
    }
    METHOD_COLUMNS
        .iter()
        .filter_map(|column| {
            rule.methods
                .iter()
                .find(|(named, _)| named == column)
                .map(|(_, method_id)| LadderStep {
                    column,
                    method_id: *method_id,
                    wait: read_wait(rule.wait),
                    push: (*column == PUSH_COLUMN).then(|| {
                        (
                            read_push_level(rule.push_level.as_deref()),
                            read_repeat(rule.repeat),
                        )
                    }),
                })
        })
        .collect()
}

/// Where a channel comes in the gentlest-first order (`getGentlenessRank`).
fn gentleness_rank(column: &str) -> usize {
    GENTLEST_FIRST
        .iter()
        .position(|gentle| *gentle == column)
        .unwrap_or(GENTLEST_FIRST.len())
}

/// The order of a ladder's steps: by wait, then gentlest channel first, then by the way to be
/// reached (`comparePagingLadderSteps`).
pub fn compare_steps(a: &LadderStep, b: &LadderStep) -> Ordering {
    a.wait
        .cmp(&b.wait)
        .then_with(|| gentleness_rank(a.column).cmp(&gentleness_rank(b.column)))
        .then_with(|| a.method_id.cmp(&b.method_id))
}

/// A step's way to be reached and wait (`getMethodAndWaitKey`).
fn method_and_wait(step: &LadderStep) -> (&'static str, Uuid, i32) {
    (step.column, step.method_id, step.wait)
}

/// A ladder's steps, each way to be reached at one wait once, in order
/// (`normalizePagingLadderSteps`).
fn normalize_steps(steps: Vec<LadderStep>) -> Vec<LadderStep> {
    let mut normalized: Vec<LadderStep> = Vec::new();
    for step in steps {
        let key = method_and_wait(&step);
        if normalized.iter().any(|kept| method_and_wait(kept) == key) {
            continue;
        }
        normalized.push(step);
    }
    normalized.sort_by(compare_steps);
    normalized
}

/// What a new card on severity `new_severity_id` starts with, for a person whose rules of one
/// rule type are `rules`, among the cards `cells` (the type's severities, in order, each with
/// whether it is archived) (`getPagingLadderStepsForNewCell`).
///
/// `None` when they have no rule of the type on another severity. Otherwise the cards their
/// rules are on are read: the live ones that have rules, or, when none has, every other one
/// (archived or gone). Each way to be reached at each wait that one of those cards has becomes
/// a step, with the push settings most of them share (the first card's on a tie). With no step
/// left, the card opts out when one of those cards does.
pub fn steps_for_new_cell(
    cells: &[(Uuid, bool)],
    new_severity_id: Uuid,
    rules: &[LadderRule],
) -> Option<NewCell> {
    let tab_rules: Vec<&LadderRule> = rules
        .iter()
        .filter(|rule| rule.severity_id != Some(new_severity_id))
        .collect();
    if tab_rules.is_empty() {
        return None;
    }

    let mut live_cards: Vec<(Uuid, Vec<&LadderRule>)> = cells
        .iter()
        .filter(|(severity_id, is_archived)| !is_archived && *severity_id != new_severity_id)
        .map(|(severity_id, _)| (*severity_id, Vec::new()))
        .collect();
    let mut other_cards: Vec<(Option<Uuid>, Vec<&LadderRule>)> = Vec::new();
    for rule in tab_rules {
        if let Some(card) = rule.severity_id.and_then(|severity_id| {
            live_cards
                .iter_mut()
                .find(|(live_id, _)| *live_id == severity_id)
        }) {
            card.1.push(rule);
            continue;
        }
        match other_cards
            .iter_mut()
            .find(|(severity_id, _)| *severity_id == rule.severity_id)
        {
            Some(card) => card.1.push(rule),
            None => other_cards.push((rule.severity_id, vec![rule])),
        }
    }

    let mut cards: Vec<Vec<&LadderRule>> = live_cards
        .into_iter()
        .map(|(_, card)| card)
        .filter(|card| !card.is_empty())
        .collect();
    if cards.is_empty() {
        cards = other_cards.into_iter().map(|(_, card)| card).collect();
    }

    // Each way to be reached at each wait, with how many cards have it with which push
    // settings, in the order first seen.
    type Votes = Vec<(LadderStep, usize)>;
    let mut votes: Vec<((&'static str, Uuid, i32), Votes)> = Vec::new();
    for card in &cards {
        let card_steps: Vec<LadderStep> =
            card.iter().flat_map(|rule| steps_from_rule(rule)).collect();
        for step in normalize_steps(card_steps) {
            let key = method_and_wait(&step);
            let index = match votes.iter().position(|(known, _)| *known == key) {
                Some(index) => index,
                None => {
                    votes.push((key, Vec::new()));
                    votes.len() - 1
                }
            };
            let Some((_, step_votes)) = votes.get_mut(index) else {
                continue;
            };
            match step_votes.iter_mut().find(|(known, _)| *known == step) {
                Some((_, count)) => *count += 1,
                None => step_votes.push((step, 1)),
            }
        }
    }

    let mut steps: Vec<LadderStep> = votes
        .into_iter()
        .filter_map(|(_, step_votes)| {
            step_votes
                .into_iter()
                .reduce(|winner, vote| if vote.1 > winner.1 { vote } else { winner })
                .map(|(step, _)| step)
        })
        .collect();
    if !steps.is_empty() {
        steps.sort_by(compare_steps);
        return Some(NewCell {
            steps,
            is_muted: false,
        });
    }
    Some(NewCell {
        steps: Vec::new(),
        is_muted: cards
            .iter()
            .any(|card| card.iter().any(|rule| rule.is_opt_out)),
    })
}

/// Whether someone whose first verified email in the project was added at `joined_at` joined
/// after the severity was created: their own default rules covered it then
/// (`hasJoinedSinceSeverity`).
fn joined_since(severity: &NewSeverity, joined_at: Option<DateTime<Utc>>) -> bool {
    match (severity.created_at, joined_at) {
        (Some(created_at), Some(joined_at)) => joined_at >= created_at,
        _ => false,
    }
}

fn db_err(err: sqlx::Error) -> DomainError {
    tracing::error!(error = %err, job = JOB_NAME, "database error");
    DomainError::ServiceUnavailable(
        "Your request could not be completed right now. Please try again in a few minutes."
            .to_string(),
    )
}

/// The severities created since `since`, incident ones first (`findRecentlyCreatedSeverities`).
async fn recently_created_severities(
    pool: &PgPool,
    since: DateTime<Utc>,
) -> Result<Vec<NewSeverity>, sqlx::Error> {
    let mut severities = Vec::new();
    for kind in [SeverityKind::Incident, SeverityKind::Alert] {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id", "projectId", "createdAt" FROM "{}"
               WHERE "createdAt" >= $1 AND "deletedAt" IS NULL AND "projectId" IS NOT NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
            kind.table()
        )))
        .bind(since)
        .fetch_all(pool)
        .await?;
        for row in rows {
            severities.push(NewSeverity {
                id: row.try_get("_id")?,
                project_id: row.try_get("projectId")?,
                kind,
                created_at: row.try_get("createdAt")?,
            });
        }
    }
    Ok(severities)
}

/// A project's severities of one kind, in order, each with whether it is archived: the cards
/// of the paging ladder (`PagingLadderService.getCells`).
async fn severity_cells(
    pool: &PgPool,
    project_id: Uuid,
    kind: SeverityKind,
) -> Result<Vec<(Uuid, bool)>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", COALESCE("isArchived", FALSE) FROM "{}"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY {}
           LIMIT $2"#,
        kind.table(),
        in_list_order(kind.table())
    )))
    .bind(project_id)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
}

/// The waits of the email steps someone with no rule of a type gets: the project's default
/// ladder's, or one at once when it has none (`getNewSeverityEmailWaits`).
async fn new_severity_email_waits(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<i32>, sqlx::Error> {
    let ladder: Option<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "defaultPagingLadder" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    let ladder = ladder.flatten();
    Ok(default_ladder_waits_for_channel(ladder.as_ref(), "Email")
        .unwrap_or_else(|| vec![0])
        .into_iter()
        .filter_map(|wait| i32::try_from(wait).ok())
        .collect())
}

/// The members with a verified email in the project: the first email, and when the earliest
/// was added (`findVerifiedEmailsInProject`).
async fn verified_emails(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<BTreeMap<Uuid, (Uuid, Option<DateTime<Utc>>)>, sqlx::Error> {
    let rows: Vec<(Uuid, Uuid, Option<DateTime<Utc>>)> = sqlx::query_as(
        r#"SELECT "_id", "userId", "createdAt" FROM "UserEmail"
           WHERE "projectId" = $1 AND "isVerified" = TRUE AND "deletedAt" IS NULL
             AND "userId" IS NOT NULL
           ORDER BY "createdAt" ASC NULLS LAST, "_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let mut emails: BTreeMap<Uuid, (Uuid, Option<DateTime<Utc>>)> = BTreeMap::new();
    for (email_id, user_id, created_at) in rows {
        let known = emails.entry(user_id).or_insert((email_id, created_at));
        if let Some(created_at) = created_at {
            if known.1.is_none_or(|joined_at| created_at < joined_at) {
                known.1 = Some(created_at);
            }
        }
    }
    Ok(emails)
}

/// Each person's rules of `rule_type` in the project, oldest first (`findRulesOfType`).
async fn rules_of_type(
    pool: &PgPool,
    project_id: Uuid,
    rule_type: &str,
    kind: SeverityKind,
) -> Result<BTreeMap<Uuid, Vec<LadderRule>>, sqlx::Error> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "userId", "{severity}" AS "severityId", "notifyAfterMinutes",
                  COALESCE("isOptOut", FALSE) AS "isOptOut", "pushNotificationLevel",
                  "repeatEveryMinutes", {methods}
           FROM "UserNotificationRule"
           WHERE "projectId" = $1 AND "ruleType" = $2 AND "deletedAt" IS NULL
             AND "userId" IS NOT NULL
           ORDER BY "createdAt" ASC, "_id" ASC"#,
        severity = kind.rule_column(),
        methods = METHOD_COLUMNS
            .iter()
            .map(|column| format!(r#""{column}""#))
            .collect::<Vec<_>>()
            .join(", "),
    )))
    .bind(project_id)
    .bind(rule_type)
    .fetch_all(pool)
    .await?;
    let mut rules: BTreeMap<Uuid, Vec<LadderRule>> = BTreeMap::new();
    for row in rows {
        let mut methods = Vec::new();
        for column in METHOD_COLUMNS {
            if let Some(method_id) = row.try_get::<Option<Uuid>, _>(column)? {
                methods.push((column, method_id));
            }
        }
        rules
            .entry(row.try_get("userId")?)
            .or_default()
            .push(LadderRule {
                severity_id: row.try_get("severityId")?,
                wait: row
                    .try_get::<Option<i32>, _>("notifyAfterMinutes")?
                    .unwrap_or(0),
                is_opt_out: row.try_get("isOptOut")?,
                push_level: row.try_get("pushNotificationLevel")?,
                repeat: row
                    .try_get::<Option<i32>, _>("repeatEveryMinutes")?
                    .unwrap_or(0),
                methods,
            });
    }
    Ok(rules)
}

/// Writes one rule on the new severity: a step, or an opt-out when `step` is `None`, unless
/// the person has that rule already (`createRule`). Whether it wrote one.
async fn create_rule(
    pool: &PgPool,
    severity: &NewSeverity,
    rule_type: &str,
    user_id: Uuid,
    step: Option<&LadderStep>,
) -> Result<bool, sqlx::Error> {
    let severity_column = severity.kind.rule_column();
    let existing: Option<i32> = match step {
        Some(step) => {
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT 1 FROM "UserNotificationRule"
                   WHERE "projectId" = $1 AND "userId" = $2 AND "ruleType" = $3
                     AND "{severity_column}" = $4 AND "deletedAt" IS NULL
                     AND "{column}" = $5 AND "notifyAfterMinutes" = $6
                   LIMIT 1"#,
                column = step.column,
            )))
            .bind(severity.project_id)
            .bind(user_id)
            .bind(rule_type)
            .bind(severity.id)
            .bind(step.method_id)
            .bind(step.wait)
            .fetch_optional(pool)
            .await?
        }
        None => {
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT 1 FROM "UserNotificationRule"
                   WHERE "projectId" = $1 AND "userId" = $2 AND "ruleType" = $3
                     AND "{severity_column}" = $4 AND "deletedAt" IS NULL
                     AND "isOptOut" = TRUE
                   LIMIT 1"#
            )))
            .bind(severity.project_id)
            .bind(user_id)
            .bind(rule_type)
            .bind(severity.id)
            .fetch_optional(pool)
            .await?
        }
    };
    if existing.is_some() {
        return Ok(false);
    }

    let (method_column, method_id, wait, is_opt_out) = match step {
        Some(step) => (Some(step.column), Some(step.method_id), step.wait, false),
        None => (None, None, 0, true),
    };
    // A push rule keeps its alert level and repeat; any other is written with the defaults.
    let (push_level, repeat) = match step.and_then(|step| step.push.as_ref()) {
        Some((level, repeat)) => (level.clone(), writable_repeat(*repeat)),
        None => (DEFAULT_PUSH_LEVEL.to_string(), 0),
    };
    let method_insert = method_column
        .map(|column| format!(r#", "{column}""#))
        .unwrap_or_default();
    let method_value = if method_column.is_some() { ", $10" } else { "" };
    let insert = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "UserNotificationRule" (
               "_id", "version", "projectId", "userId", "ruleType", "{severity_column}",
               "notifyAfterMinutes", "isOptOut", "pushNotificationLevel", "repeatEveryMinutes",
               "createdByActorType", "createdAt", "updatedAt"{method_insert}
           ) VALUES (
               $1, 1, $2, $3, $4, $5, $6, $7, $8, $9, 'System', NOW(), NOW(){method_value}
           )"#
    )))
    .bind(Uuid::new_v4())
    .bind(severity.project_id)
    .bind(user_id)
    .bind(rule_type)
    .bind(severity.id)
    .bind(wait)
    .bind(is_opt_out)
    .bind(push_level)
    .bind(repeat);
    let insert = match method_id {
        Some(method_id) => insert.bind(method_id),
        None => insert,
    };
    insert.execute(pool).await?;
    Ok(true)
}

/// Writes one rule, logging a failure and going on as Node did. Whether it wrote one.
async fn create_rule_logged(
    pool: &PgPool,
    severity: &NewSeverity,
    rule_type: &str,
    user_id: Uuid,
    step: Option<&LadderStep>,
) -> bool {
    match create_rule(pool, severity, rule_type, user_id, step).await {
        Ok(created) => created,
        Err(err) => {
            tracing::error!(
                job = JOB_NAME,
                error = %err,
                user_id = %user_id,
                severity_id = %severity.id,
                rule_type,
                "could not create a notification rule on a new severity"
            );
            false
        }
    }
}

/// Gives a new severity's responders their rules (`backfillSeverity`). How many it wrote.
///
/// Reads existing rules for every rule type first, then verified emails — both before writing any
/// rule (`BackfillNotificationRulesForNewSeverities.ts`, `18326c6831e`, #21238). A new project
/// creator or concurrently joining member gets their verified `UserEmail` before their default
/// `UserNotificationRule` rows, so reading rules before emails guarantees that anyone appearing in
/// a rules snapshot already has their email (and join timestamp) in the email snapshot and is
/// skipped by `joined_since` instead of receiving duplicate rules.
pub async fn backfill_severity(pool: &PgPool, severity: &NewSeverity) -> Result<u64, sqlx::Error> {
    let cells = severity_cells(pool, severity.project_id, severity.kind).await?;
    let email_waits = new_severity_email_waits(pool, severity.project_id).await?;
    let mut rules_by_type = Vec::new();
    for rule_type in severity.kind.rule_types() {
        let rules = rules_of_type(pool, severity.project_id, rule_type, severity.kind).await?;
        rules_by_type.push((rule_type, rules));
    }
    let verified = verified_emails(pool, severity.project_id).await?;
    let joined_at = |user_id: &Uuid| verified.get(user_id).and_then(|(_, joined_at)| *joined_at);

    let mut written = 0u64;
    for (rule_type, rules) in rules_by_type {
        for (user_id, user_rules) in &rules {
            if user_rules
                .iter()
                .any(|rule| rule.severity_id == Some(severity.id))
                || joined_since(severity, joined_at(user_id))
            {
                continue;
            }
            let Some(cell) = steps_for_new_cell(&cells, severity.id, user_rules) else {
                continue;
            };
            if !cell.steps.is_empty() {
                for step in &cell.steps {
                    if create_rule_logged(pool, severity, rule_type, *user_id, Some(step)).await {
                        written += 1;
                    }
                }
            } else if cell.is_muted
                && create_rule_logged(pool, severity, rule_type, *user_id, None).await
            {
                written += 1;
            }
        }
        for (user_id, (email_id, _)) in &verified {
            if rules.contains_key(user_id) || joined_since(severity, joined_at(user_id)) {
                continue;
            }
            for wait in &email_waits {
                let step = LadderStep {
                    column: "userEmailId",
                    method_id: *email_id,
                    wait: *wait,
                    push: None,
                };
                if create_rule_logged(pool, severity, rule_type, *user_id, Some(&step)).await {
                    written += 1;
                }
            }
        }
    }
    Ok(written)
}

/// Runs the job: the severities of the last hour get their rules, until the run's deadline,
/// one sweep at a time (Node's `RunCron` body). How many rules it wrote.
pub async fn run_backfill_notification_rules_for_new_severities(
    pool: &PgPool,
    locks: &Semaphore,
    has_passed: &(dyn Fn() -> bool + Send + Sync),
) -> Result<u64, DomainError> {
    let lock = match locks
        .lock(LockRequest {
            lock_timeout: Some(SWEEP_LOCK_TIMEOUT),
            acquire_attempts_limit: Some(1),
            ..LockRequest::new(SWEEP_LOCK_NAMESPACE, JOB_NAME)
        })
        .await
    {
        Ok(lock) => lock,
        Err(SemaphoreError::Timeout { .. }) => {
            tracing::debug!(
                job = JOB_NAME,
                "a sweep is already in flight; skipping this run"
            );
            return Ok(0);
        }
        Err(err) => {
            tracing::error!(job = JOB_NAME, error = %err, "the sweep lock is unavailable");
            return Err(DomainError::ServiceUnavailable(format!(
                "{JOB_NAME} could not take its sweep lock: {err}"
            )));
        }
    };

    let swept = sweep(pool, has_passed).await;
    if let Err(err) = locks.release(&lock).await {
        tracing::error!(job = JOB_NAME, error = %err, "error releasing the sweep lock");
    }
    swept
}

async fn sweep(
    pool: &PgPool,
    has_passed: &(dyn Fn() -> bool + Send + Sync),
) -> Result<u64, DomainError> {
    let since = Utc::now() - ChronoDuration::minutes(LOOKBACK_MINUTES);
    let severities = recently_created_severities(pool, since)
        .await
        .map_err(db_err)?;
    let mut written = 0u64;
    for (reached, severity) in severities.iter().enumerate() {
        if has_passed() {
            tracing::debug!(
                job = JOB_NAME,
                reached,
                total = severities.len(),
                "the run's deadline has passed; the rest are still in the lookback window"
            );
            break;
        }
        match backfill_severity(pool, severity).await {
            Ok(count) => written = written.saturating_add(count),
            Err(err) => {
                tracing::error!(
                    job = JOB_NAME,
                    error = %err,
                    severity_id = %severity.id,
                    "failed to backfill notification rules for a severity"
                );
                one_failed("severities", &err);
            }
        }
    }
    Ok(written)
}

/// Queues the job for a severity just created, as Node's `IncidentSeverityService` and
/// `AlertSeverityService.onCreateSuccess` did: it then runs within seconds rather than at the
/// next five-minute tick. A failure is logged; the next tick picks the severity up anyway.
pub async fn queue_backfill(pool: &PgPool, severity_id: &str) {
    let payload = with_queueing_trace(Cow::Owned(json!({ "jobName": JOB_NAME, "data": {} })));
    let queued = sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "idempotency_key", "available_at")
           VALUES ($1, $2, 'queued', $3, NOW())
           ON CONFLICT DO NOTHING"#,
    )
    .bind(QueueName::Worker.as_str())
    .bind(&*payload)
    .bind(format!("{JOB_NAME}:{severity_id}"))
    .execute(pool)
    .await;
    count_enqueue(
        QueueName::Worker.as_str(),
        Enqueued::of_insert(&queued.as_ref().map(|done| done.rows_affected())),
    );
    if let Err(err) = queued {
        tracing::warn!(
            job = JOB_NAME,
            severity_id,
            error = %err,
            "could not queue the notification rule backfill for a new severity"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn rule(severity: u128, column: &'static str, method: u128, wait: i32) -> LadderRule {
        LadderRule {
            severity_id: Some(id(severity)),
            wait,
            is_opt_out: false,
            push_level: None,
            repeat: 0,
            methods: vec![(column, id(method))],
        }
    }

    fn opt_out(severity: u128) -> LadderRule {
        LadderRule {
            severity_id: Some(id(severity)),
            wait: 0,
            is_opt_out: true,
            push_level: None,
            repeat: 0,
            methods: Vec::new(),
        }
    }

    fn step(column: &'static str, method: u128, wait: i32) -> LadderStep {
        LadderStep {
            column,
            method_id: id(method),
            wait,
            push: None,
        }
    }

    #[test]
    fn no_rule_of_the_type_elsewhere_starts_no_card() {
        let cells = [(id(1), false), (id(9), false)];
        assert_eq!(steps_for_new_cell(&cells, id(9), &[]), None);
        // A rule already on the new severity is not one elsewhere.
        assert_eq!(
            steps_for_new_cell(&cells, id(9), &[rule(9, "userEmailId", 50, 0)]),
            None
        );
    }

    #[test]
    fn a_new_card_takes_the_steps_of_the_live_cards_gentlest_first() {
        let cells = [(id(1), false), (id(2), false), (id(9), false)];
        let rules = [
            rule(1, "userSmsId", 60, 5),
            rule(1, "userEmailId", 50, 0),
            rule(2, "userEmailId", 50, 0),
            rule(2, "userCallId", 70, 5),
        ];
        let cell = steps_for_new_cell(&cells, id(9), &rules);
        assert_eq!(
            cell,
            Some(NewCell {
                steps: vec![
                    step("userEmailId", 50, 0),
                    step("userSmsId", 60, 5),
                    step("userCallId", 70, 5),
                ],
                is_muted: false,
            })
        );
    }

    #[test]
    fn archived_cards_count_only_when_no_live_card_has_rules() {
        let cells = [(id(1), false), (id(2), true), (id(9), false)];
        let live_and_archived = [rule(1, "userEmailId", 50, 0), rule(2, "userCallId", 70, 0)];
        assert_eq!(
            steps_for_new_cell(&cells, id(9), &live_and_archived).map(|cell| cell.steps),
            Some(vec![step("userEmailId", 50, 0)])
        );
        let archived_only = [rule(2, "userCallId", 70, 0)];
        assert_eq!(
            steps_for_new_cell(&cells, id(9), &archived_only).map(|cell| cell.steps),
            Some(vec![step("userCallId", 70, 0)])
        );
    }

    #[test]
    fn push_settings_follow_most_cards_and_the_first_card_on_a_tie() {
        let cells = [
            (id(1), false),
            (id(2), false),
            (id(3), false),
            (id(9), false),
        ];
        let push = |severity: u128, level: &str, repeat: i32| LadderRule {
            push_level: Some(level.to_string()),
            repeat,
            ..rule(severity, "userPushId", 80, 0)
        };
        let most = [
            push(1, "Standard", 5),
            push(2, "Critical", 0),
            push(3, "Critical", 0),
        ];
        assert_eq!(
            steps_for_new_cell(&cells, id(9), &most).map(|cell| cell.steps),
            Some(vec![LadderStep {
                push: Some(("Critical".to_string(), 0)),
                ..step("userPushId", 80, 0)
            }])
        );
        let tie = [push(1, "Standard", 5), push(2, "Critical", 0)];
        assert_eq!(
            steps_for_new_cell(&cells, id(9), &tie).map(|cell| cell.steps),
            Some(vec![LadderStep {
                push: Some(("Standard".to_string(), 5)),
                ..step("userPushId", 80, 0)
            }])
        );
    }

    #[test]
    fn cards_that_only_opt_out_make_a_muted_card() {
        let cells = [(id(1), false), (id(2), false), (id(9), false)];
        assert_eq!(
            steps_for_new_cell(&cells, id(9), &[opt_out(1), opt_out(2)]),
            Some(NewCell {
                steps: Vec::new(),
                is_muted: true,
            })
        );
        // A card with a step outweighs one that opts out.
        assert_eq!(
            steps_for_new_cell(&cells, id(9), &[opt_out(1), rule(2, "userEmailId", 50, 0)]),
            Some(NewCell {
                steps: vec![step("userEmailId", 50, 0)],
                is_muted: false,
            })
        );
    }

    #[test]
    fn unknown_push_levels_and_repeats_are_read_as_node_reads_them() {
        assert_eq!(read_push_level(Some("Loud")), "Critical");
        assert_eq!(read_push_level(Some("Standard")), "Standard");
        assert_eq!(read_push_level(None), "Critical");
        assert_eq!(writable_repeat(7), 0);
        assert_eq!(writable_repeat(15), 15);
        assert_eq!(read_wait(-3), 0);
    }

    #[test]
    fn someone_joined_since_only_with_both_dates() {
        let created = Utc::now();
        let severity = NewSeverity {
            id: id(9),
            project_id: id(100),
            kind: SeverityKind::Incident,
            created_at: Some(created),
        };
        assert!(joined_since(&severity, Some(created)));
        assert!(!joined_since(
            &severity,
            Some(created - ChronoDuration::minutes(1))
        ));
        assert!(!joined_since(&severity, None));
        assert_eq!(
            SeverityKind::of_table("AlertSeverity"),
            Some(SeverityKind::Alert)
        );
        assert_eq!(SeverityKind::of_table("Incident"), None);
    }
}
