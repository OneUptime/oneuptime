//! Takes each savings change a step further (Node's `CloudSavingsActionRunner.ts`), every
//! minute (`CloudSavings:StepActions`) and right after a schedule claims one.
//!
//! A change is `Applying` or `Undoing` while it is being made. Each run takes the changes
//! whose next step is due, leases each (its next step moved five minutes on, so one
//! worker steps it), and takes its step in its cloud: done, it is recorded as made or
//! undone; still waiting on the cloud, it is taken again a minute later; failed, it is
//! recorded as failed (an undo that fails goes back to made, saying why). A change half
//! made would be worse than either end, so every change begun is finished.

use super::cloud::{kept_text, CloudError, ConnectionSettings, StepOutcome, MAX_WAITS};
use super::clouds::{Clouds, Run};
use super::environment::{self, HoldReason, Readings};
use super::feed::{self, FeedEvent};
use super::notify;
use super::resize;
use super::starts::{self, KEPT_TRIES_SQL};
use super::target::Target;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_notifications::email_service::MailService;
use ou_runtime::job_failures::one_failed;
use ou_workers::execution::JobDeadline;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

/// Made by a person.
pub const ORIGIN_PERSON: &str = "Person";
/// Made by an AI rule.
pub const ORIGIN_RULE: &str = "Rule";
/// Made by an off-hours schedule.
pub const ORIGIN_SCHEDULE: &str = "Schedule";

/// Waiting for a person who may approve it.
pub const STATUS_PROPOSED: &str = "Proposed";
/// Being made.
pub const STATUS_APPLYING: &str = "Applying";
/// Made, after a person approved it (or by a schedule).
pub const STATUS_APPLIED: &str = "Applied";
/// Made by OneUptime on its own, as an AI rule allows.
pub const STATUS_APPLIED_WITHOUT_ASKING: &str = "AppliedWithoutAsking";
/// Could not be made.
pub const STATUS_FAILED: &str = "Failed";
/// Not to be made: a person said no, and why.
pub const STATUS_DISMISSED: &str = "Dismissed";
/// Being taken back.
pub const STATUS_UNDOING: &str = "Undoing";
/// Taken back.
pub const STATUS_UNDONE: &str = "Undone";
/// No longer to be made: what it would change was already so, or it may not be made now.
pub const STATUS_EXPIRED: &str = "Expired";

/// How long a step's lease is held: a worker that died lets go after it.
pub const STEP_LEASE: ChronoDuration = ChronoDuration::minutes(5);
/// When a step that waits is taken again.
pub const STEP_RETRY: ChronoDuration = ChronoDuration::minutes(1);
/// The changes stepped in one run, at most.
pub const STEPS_PER_RUN: i64 = 25;

/// `ColumnLength.LongText`: what `summary` and `failureMessage` hold.
pub const LONG_TEXT: usize = 500;
/// `ColumnLength.ShortText`.
pub const SHORT_TEXT: usize = 100;

/// Why a schedule's stop was not made: read again as it was about to be made
/// (`CLOUD_OFF_HOURS_STOP_HELD_SUMMARIES`).
pub fn stop_held_summary(reason: HoldReason) -> &'static str {
    match reason {
        HoldReason::Production => "Not stopped: read again as it was about to be stopped, the resource is production, so the schedule leaves it running.",
        HoldReason::OnlyLabelsSayNonProduction => "Not stopped: read again as it was about to be stopped, only its OneUptime labels say the resource is not production, so the schedule leaves it running.",
        HoldReason::EnvironmentNotKnown => "Not stopped: read again as it was about to be stopped, nothing says the resource is not production, so the schedule leaves it running.",
    }
}

/// Why an AI rule's change waits for a person (`CLOUD_SAVINGS_AI_REASON_SENTENCES`).
fn rule_held_summary(reason: HoldReason) -> &'static str {
    match reason {
        HoldReason::Production => {
            "Proposed: the resource is production, so a person always approves."
        }
        HoldReason::OnlyLabelsSayNonProduction => "Proposed: only its OneUptime labels say the resource is not production, so a person approves.",
        HoldReason::EnvironmentNotKnown => {
            "Proposed: nothing says the resource is not production, so a person approves."
        }
    }
}

/// Text as a column holds it (`clampText`).
pub fn clamp_text(value: &str, length: usize) -> String {
    let text = value.trim();
    if text.chars().count() > length {
        let mut clamped: String = text.chars().take(length.saturating_sub(1)).collect();
        clamped.push('…');
        clamped
    } else {
        text.to_string()
    }
}

/// A savings change, as its steps read it.
#[derive(Debug, Clone)]
pub struct ActionRow {
    /// The change.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// The account of the resource.
    pub cloud_account_id: Uuid,
    /// The connection it is made through.
    pub cloud_connection_id: Option<Uuid>,
    /// The resource, when OneUptime holds it.
    pub cloud_resource_id: Option<Uuid>,
    /// The off-hours schedule that made it.
    pub cloud_off_hours_schedule_id: Option<Uuid>,
    /// `aws`, `azure` or `gcp`.
    pub provider: String,
    /// `StopInstance`, ...
    pub kind: String,
    /// Where it is.
    pub status: String,
    /// Who made it.
    pub origin: String,
    /// The resource's id in its cloud.
    pub resource_id: String,
    /// The resource's name.
    pub resource_name: Option<String>,
    /// How it is taken back.
    pub undo: String,
    /// What it saves a month.
    pub monthly_savings: f64,
    /// In what currency.
    pub currency: String,
    /// Where it is made.
    pub target: Option<Value>,
    /// What it becomes: a size, a database class, a volume type.
    pub to_configuration: Option<String>,
    /// A disk: whether a final snapshot is taken before it is deleted.
    pub final_snapshot: bool,
    /// Where the change got to.
    pub progress: Option<Value>,
    /// Where its undo got to.
    pub undo_progress: Option<Value>,
    /// What was done, in a sentence.
    pub summary: Option<String>,
    /// Who asked for it.
    pub requested_by_user_id: Option<Uuid>,
    /// The first of the two approvals a change that cannot be undone takes.
    pub first_approved_by_user_id: Option<Uuid>,
    /// Who approved it.
    pub approved_by_user_id: Option<Uuid>,
    /// Who asked for it to be undone.
    pub undone_by_user_id: Option<Uuid>,
    /// Why a person dismissed it.
    pub dismiss_reason: Option<String>,
    /// The AI rule that made it.
    pub auto_remediation_rule_name: Option<String>,
    /// When it was made.
    pub applied_at: Option<DateTime<Utc>>,
}

const ACTION_COLUMNS: &str = r#""_id", "projectId", "cloudAccountId", "cloudConnectionId",
    "cloudResourceId", "cloudOffHoursScheduleId", "provider", "kind", "status", "origin",
    "resourceId", "resourceName", "undo", "monthlySavings"::float8 AS "monthlySavings",
    "currency", "target", "toConfiguration", "finalSnapshot", "progress", "undoProgress",
    "summary", "requestedByUserId",
    "firstApprovedByUserId", "approvedByUserId", "undoneByUserId", "dismissReason",
    "autoRemediationRuleName", "appliedAt""#;

impl ActionRow {
    fn from_row(row: &sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            cloud_account_id: row.try_get("cloudAccountId")?,
            cloud_connection_id: row.try_get("cloudConnectionId")?,
            cloud_resource_id: row.try_get("cloudResourceId")?,
            cloud_off_hours_schedule_id: row.try_get("cloudOffHoursScheduleId")?,
            provider: row.try_get("provider")?,
            kind: row.try_get("kind")?,
            status: row.try_get("status")?,
            origin: row.try_get("origin")?,
            resource_id: row.try_get("resourceId")?,
            resource_name: row.try_get("resourceName")?,
            undo: row.try_get("undo")?,
            monthly_savings: row
                .try_get::<Option<f64>, _>("monthlySavings")?
                .unwrap_or(0.0),
            currency: row.try_get("currency")?,
            target: row.try_get("target")?,
            to_configuration: row.try_get("toConfiguration")?,
            final_snapshot: row
                .try_get::<Option<bool>, _>("finalSnapshot")?
                .unwrap_or(false),
            progress: row.try_get("progress")?,
            undo_progress: row.try_get("undoProgress")?,
            summary: row.try_get("summary")?,
            requested_by_user_id: row.try_get("requestedByUserId")?,
            first_approved_by_user_id: row.try_get("firstApprovedByUserId")?,
            approved_by_user_id: row.try_get("approvedByUserId")?,
            undone_by_user_id: row.try_get("undoneByUserId")?,
            dismiss_reason: row.try_get("dismissReason")?,
            auto_remediation_rule_name: row.try_get("autoRemediationRuleName")?,
            applied_at: row.try_get("appliedAt")?,
        })
    }

    /// Made with nobody's approval: a schedule's, or an AI rule's made without asking.
    pub fn is_made_by_nobody(&self) -> bool {
        self.origin == ORIGIN_SCHEDULE
            || (self.origin == ORIGIN_RULE && self.approved_by_user_id.is_none())
    }
}

/// The status a change goes back to when its undo fails.
fn status_before_undo(action: &ActionRow) -> &'static str {
    let from = object_of(action.undo_progress.as_ref());
    if from.get("from").and_then(Value::as_str) == Some(STATUS_APPLIED_WITHOUT_ASKING) {
        STATUS_APPLIED_WITHOUT_ASKING
    } else {
        STATUS_APPLIED
    }
}

/// The hours a schedule's stop has stood until `now`.
fn saved_hours(action: &ActionRow, now: DateTime<Utc>) -> f64 {
    let hours = action
        .applied_at
        .map(|at| ((now - at).num_milliseconds().max(0) as f64) / 3_600_000.0)
        .unwrap_or(0.0);
    (hours * 100.0).round() / 100.0
}

fn object_of(value: Option<&Value>) -> Map<String, Value> {
    value
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

/// A connection's choice of what OneUptime may change (`getCloudSavingsActionsAccess`).
pub fn savings_access(config: Option<&Value>) -> &'static str {
    match config
        .and_then(|c| c.get("savingsActions"))
        .and_then(Value::as_str)
    {
        Some("clean-up") => "clean-up",
        Some("resize") => "resize",
        _ => "off",
    }
}

/// Whether a connection's choice lets OneUptime make a change of this kind.
pub fn is_kind_allowed(access: &str, kind: &str) -> bool {
    match access {
        "off" => false,
        _ if matches!(kind, "ResizeInstance" | "ResizeDatabase") => access == "resize",
        _ => true,
    }
}

/// The runner, and what it reaches: the database, the clouds, the mail service.
#[derive(Clone)]
pub struct Engine {
    pub(crate) pool: PgPool,
    pub(crate) clouds: Clouds,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
    mail: Option<Arc<MailService>>,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine").finish_non_exhaustive()
    }
}

impl Engine {
    /// A runner over `pool`, making changes in `clouds`, reading connections' secrets with
    /// the encryption secrets, and telling owners through `mail`.
    pub fn new(
        pool: PgPool,
        clouds: Clouds,
        encryption_secret: String,
        previous_encryption_secret: Option<String>,
        mail: Option<Arc<MailService>>,
    ) -> Self {
        Self {
            pool,
            clouds,
            encryption_secret,
            previous_encryption_secret,
            mail,
        }
    }

    /// The change of `project_id`, as a person's approve, dismiss or undo reads it.
    pub async fn load_in_project(
        pool: &PgPool,
        id: Uuid,
        project_id: Uuid,
    ) -> Result<Option<ActionRow>, sqlx::Error> {
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT {ACTION_COLUMNS} FROM "CloudSavingsAction"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
        )))
        .bind(id)
        .bind(project_id)
        .fetch_optional(pool)
        .await?;
        row.as_ref().map(ActionRow::from_row).transpose()
    }

    /// The change, as its steps read it.
    pub async fn load(&self, id: Uuid) -> Result<Option<ActionRow>, sqlx::Error> {
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT {ACTION_COLUMNS} FROM "CloudSavingsAction"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        )))
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(ActionRow::from_row).transpose()
    }

    /// The status a change is in now.
    pub async fn status_of(&self, id: Uuid) -> Result<Option<(String, String)>, sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT "status", "environment" FROM "CloudSavingsAction"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| Ok((row.try_get("status")?, row.try_get("environment")?)))
            .transpose()
    }

    /// Steps every change whose next step is due, at most [`STEPS_PER_RUN`]. Returns how
    /// many were stepped.
    pub async fn run_due(
        &self,
        now: DateTime<Utc>,
        deadline: Option<&JobDeadline>,
    ) -> Result<u64, sqlx::Error> {
        let due = sqlx::query(
            r#"SELECT "_id", "status" FROM "CloudSavingsAction"
               WHERE "deletedAt" IS NULL
                 AND "status" IN ('Applying', 'Undoing')
                 AND "nextStepAt" <= $1
               ORDER BY "nextStepAt" ASC
               LIMIT $2"#,
        )
        .bind(now)
        .bind(STEPS_PER_RUN)
        .fetch_all(&self.pool)
        .await?;
        let mut stepped = 0u64;
        for row in due {
            if deadline.is_some_and(JobDeadline::has_passed) {
                break;
            }
            let id: Uuid = row.try_get("_id")?;
            let status: String = row.try_get("status")?;
            let leased = sqlx::query(
                r#"UPDATE "CloudSavingsAction"
                   SET "nextStepAt" = $3, "updatedAt" = $4, "version" = "version" + 1
                   WHERE "_id" = $1 AND "status" = $2 AND "deletedAt" IS NULL
                     AND "nextStepAt" <= $4"#,
            )
            .bind(id)
            .bind(&status)
            .bind(now + STEP_LEASE)
            .bind(now)
            .execute(&self.pool)
            .await?
            .rows_affected();
            if leased == 0 {
                continue;
            }
            match self.advance(id, now).await {
                Ok(_) => stepped += 1,
                Err(error) => {
                    tracing::error!("Cloud savings: action {id} could not be stepped: {error}");
                    one_failed("cloud savings actions", &error);
                }
            }
        }
        Ok(stepped)
    }

    /// Takes one step of a change; done, records it. Returns the change as read before.
    pub async fn advance(
        &self,
        id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Option<ActionRow>, sqlx::Error> {
        let Some(action) = self.load(id).await? else {
            return Ok(None);
        };
        if action.status != STATUS_APPLYING && action.status != STATUS_UNDOING {
            return Ok(Some(action));
        }
        let is_undo = action.status == STATUS_UNDOING;
        let progress = object_of(if is_undo {
            action.undo_progress.as_ref()
        } else {
            action.progress.as_ref()
        });
        if !is_undo
            && action.is_made_by_nobody()
            && object_of(action.progress.as_ref()).is_empty()
            && self.hold_if_not_non_production(&action, now).await?
        {
            return Ok(Some(action));
        }
        let stopped_resize = resize::is_stopped_resize(&action.kind, &progress);
        let resource_label = action
            .resource_name
            .as_deref()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(&action.resource_id);
        let outcome = match self.step(&action, is_undo, &progress).await {
            Ok(outcome) => outcome,
            Err(error) => {
                // After a resize stopped a running machine, retry transient errors (e.g. DB
                // hiccup reading the connection or transient sign-in failure) each minute up to
                // MAX_WAITS rather than leaving the machine switched off (#21769).
                if stopped_resize
                    && resize::is_retryable_after_stop(&error)
                    && resize::waits_of(&progress) < MAX_WAITS
                {
                    StepOutcome::waiting(
                        &progress,
                        format!("{} Trying again in a minute.", error.message),
                    )
                } else {
                    let left_stopped = stopped_resize
                        && !starts::is_gone(&error)
                        && !resize::was_restarted(&error);
                    let final_error = if left_stopped {
                        resize::left_stopped_error(error, resource_label)
                    } else {
                        error
                    };
                    self.record_failure(&action, is_undo, &final_error, left_stopped, now)
                        .await?;
                    return Ok(Some(action));
                }
            }
        };
        if !outcome.done
            && outcome.waits() > MAX_WAITS
            && kept_text(&outcome.progress, "step") != "rollback"
        {
            let left_stopped = resize::is_stopped_resize(&action.kind, &outcome.progress);
            let error = CloudError::settings(format!(
                "{} It did not finish within an hour, so OneUptime stopped waiting; check it in your cloud's console.",
                outcome.summary
            ));
            let error = if left_stopped {
                resize::left_stopped_error(error, resource_label)
            } else {
                error
            };
            self.record_failure(&action, is_undo, &error, left_stopped, now)
                .await?;
            return Ok(Some(action));
        }
        if !outcome.done {
            let column = if is_undo { "undoProgress" } else { "progress" };
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "CloudSavingsAction"
                   SET "{column}" = $3, "summary" = $4, "nextStepAt" = $5,
                       "updatedAt" = $6, "version" = "version" + 1
                   WHERE "_id" = $1 AND "status" = $2 AND "deletedAt" IS NULL"#
            )))
            .bind(action.id)
            .bind(&action.status)
            .bind(Value::Object(outcome.progress.clone()))
            .bind(clamp_text(&outcome.summary, LONG_TEXT))
            .bind(now + STEP_RETRY)
            .bind(now)
            .execute(&self.pool)
            .await?;
            return Ok(Some(action));
        }
        if is_undo {
            self.record_undone(&action, &outcome, now).await?;
        } else {
            self.record_applied(&action, &outcome, now).await?;
        }
        Ok(Some(action))
    }

    /// The cloud's step, or why it could not be taken.
    async fn step(
        &self,
        action: &ActionRow,
        is_undo: bool,
        progress: &Map<String, Value>,
    ) -> Result<StepOutcome, CloudError> {
        let settings = self.context(action).await?;
        let target: Target = action
            .target
            .clone()
            .and_then(|t| serde_json::from_value(t).ok())
            .ok_or_else(|| {
                CloudError::settings("The change does not say which resource it changes.")
            })?;
        let action_id = action.id.to_string();
        let applied = object_of(action.progress.as_ref());
        let run = Run {
            action_id: &action_id,
            kind: &action.kind,
            target: &target,
            to: action
                .to_configuration
                .as_deref()
                .filter(|to| !to.is_empty()),
            final_snapshot: action.final_snapshot,
            progress,
            applied: &applied,
        };
        if is_undo {
            self.clouds.undo(&settings, &action.provider, &run).await
        } else {
            self.clouds.apply(&settings, &action.provider, &run).await
        }
    }

    /// The connection the change is made through, if it may make it (Node's `getContext`).
    async fn context(&self, action: &ActionRow) -> Result<ConnectionSettings, CloudError> {
        let gone = || {
            CloudError::settings(
                "The account's cloud connection is gone or turned off, so nothing was changed.",
            )
        };
        let Some(connection_id) = action.cloud_connection_id else {
            return Err(gone());
        };
        let row = sqlx::query(
            r#"SELECT "projectId", "provider", "config", "secrets"::text AS "secretsText",
                      "isEnabled"
               FROM "CloudConnection" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(connection_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| {
            CloudError::not_now(format!(
                "The account's cloud connection could not be read: {e}"
            ))
        })?;
        let Some(row) = row else {
            return Err(gone());
        };
        let enabled: Option<bool> = row.try_get("isEnabled").unwrap_or(Some(true));
        if enabled == Some(false) {
            return Err(gone());
        }
        let config: Option<Value> = row.try_get("config").unwrap_or(None);
        let access = savings_access(config.as_ref());
        if !is_kind_allowed(access, &action.kind) {
            return Err(CloudError::settings(if access == "off" {
                "Savings actions are off on the account's cloud connection, so nothing was changed. Turn them on and run its setup command again."
            } else {
                "The account's cloud connection does not let OneUptime resize. Set its Savings actions to \"Stop, start, clean up and resize\" and run its setup command again."
            }));
        }
        let project_id: Uuid = row.try_get("projectId").unwrap_or(action.project_id);
        let provider: String = row.try_get("provider").unwrap_or_default();
        let secrets_text: Option<String> = row.try_get("secretsText").unwrap_or(None);
        ConnectionSettings::from_row(
            project_id,
            connection_id,
            &provider,
            config.as_ref(),
            secrets_text.as_deref().unwrap_or(""),
            &self.encryption_secret,
            self.previous_encryption_secret.as_deref(),
        )
    }

    /// The environment of the change's resource as it reads now: its tags, its account's
    /// setting and its labels.
    pub async fn read_environment_now(&self, action: &ActionRow) -> Result<Readings, sqlx::Error> {
        let mut tags: Option<Map<String, Value>> = None;
        let mut labels: Vec<String> = Vec::new();
        if let Some(resource_id) = action.cloud_resource_id {
            let found: Option<Option<Value>> = sqlx::query_scalar(
                r#"SELECT "cloudTags" FROM "CloudResource"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(resource_id)
            .bind(action.project_id)
            .fetch_optional(&self.pool)
            .await?;
            if let Some(found) = found {
                tags = found.and_then(|v| v.as_object().cloned());
                labels = sqlx::query_scalar(
                    r#"SELECT l."name" FROM "CloudResourceLabel" crl
                       INNER JOIN "Label" l ON l."_id" = crl."labelId"
                       WHERE crl."cloudResourceId" = $1 AND l."deletedAt" IS NULL"#,
                )
                .bind(resource_id)
                .fetch_all(&self.pool)
                .await?;
            }
        }
        let account: Option<String> = sqlx::query_scalar(
            r#"SELECT "environment" FROM "CloudAccount"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(action.cloud_account_id)
        .bind(action.project_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(environment::readings(
            tags.as_ref(),
            account.as_deref(),
            &labels,
        ))
    }

    /// A change nobody approves is read again before its first step: one that is not
    /// non-production is not made (a schedule's expires, a rule's waits for a person).
    /// Returns whether it was held.
    async fn hold_if_not_non_production(
        &self,
        action: &ActionRow,
        now: DateTime<Utc>,
    ) -> Result<bool, sqlx::Error> {
        let readings = self.read_environment_now(action).await?;
        let Some(reason) = environment::hold_reason(&readings) else {
            return Ok(false);
        };
        let is_schedule = action.origin == ORIGIN_SCHEDULE;
        let claimed = if is_schedule {
            sqlx::query(
                r#"UPDATE "CloudSavingsAction"
                   SET "status" = 'Expired', "expiredAt" = $2, "nextStepAt" = NULL,
                       "environment" = $3, "summary" = $4,
                       "updatedAt" = $2, "version" = "version" + 1
                   WHERE "_id" = $1 AND "status" = 'Applying' AND "deletedAt" IS NULL"#,
            )
            .bind(action.id)
            .bind(now)
            .bind(readings.unattended.environment.as_str())
            .bind(stop_held_summary(reason))
            .execute(&self.pool)
            .await?
            .rows_affected()
        } else {
            sqlx::query(
                r#"UPDATE "CloudSavingsAction"
                   SET "status" = 'Proposed', "nextStepAt" = NULL,
                       "environment" = $3, "summary" = $4,
                       "updatedAt" = $2, "version" = "version" + 1
                   WHERE "_id" = $1 AND "status" = 'Applying' AND "deletedAt" IS NULL"#,
            )
            .bind(action.id)
            .bind(now)
            .bind(readings.reading.environment.as_str())
            .bind(clamp_text(rule_held_summary(reason), LONG_TEXT))
            .execute(&self.pool)
            .await?
            .rows_affected()
        };
        if claimed > 0 && !is_schedule {
            let mut held = action.clone();
            held.status = STATUS_PROPOSED.to_string();
            held.summary = Some(rule_held_summary(reason).to_string());
            feed::write(&self.pool, FeedEvent::Proposed, &held, None, None, now).await;
        }
        Ok(true)
    }

    async fn record_applied(
        &self,
        action: &ActionRow,
        outcome: &StepOutcome,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let is_schedule = action.origin == ORIGIN_SCHEDULE;
        let summary = clamp_text(&outcome.summary, LONG_TEXT);
        if is_schedule && !outcome.changed {
            sqlx::query(
                r#"UPDATE "CloudSavingsAction"
                   SET "status" = 'Expired', "expiredAt" = $2, "nextStepAt" = NULL,
                       "summary" = $3, "updatedAt" = $2, "version" = "version" + 1
                   WHERE "_id" = $1 AND "status" = 'Applying' AND "deletedAt" IS NULL"#,
            )
            .bind(action.id)
            .bind(now)
            .bind(&summary)
            .execute(&self.pool)
            .await?;
            return Ok(());
        }
        let made_without_asking =
            action.origin == ORIGIN_RULE && action.approved_by_user_id.is_none();
        let status = if made_without_asking {
            STATUS_APPLIED_WITHOUT_ASKING
        } else {
            STATUS_APPLIED
        };
        // A schedule's saving is its hours; any other is read against the bill.
        let measurement: Option<&str> = if is_schedule {
            None
        } else if outcome.changed {
            Some("Measuring")
        } else {
            Some("CannotMeasure")
        };
        sqlx::query(
            r#"UPDATE "CloudSavingsAction"
               SET "status" = $2, "appliedAt" = $3, "nextStepAt" = NULL,
                   "failureMessage" = NULL, "progress" = $4, "summary" = $5,
                   "measurement" = $6, "updatedAt" = $3, "version" = "version" + 1
               WHERE "_id" = $1 AND "status" = 'Applying' AND "deletedAt" IS NULL"#,
        )
        .bind(action.id)
        .bind(status)
        .bind(now)
        .bind(Value::Object(outcome.progress.clone()))
        .bind(&summary)
        .bind(measurement)
        .execute(&self.pool)
        .await?;
        let mut made = action.clone();
        made.status = status.to_string();
        made.summary = Some(summary);
        made.applied_at = Some(now);
        feed::write(
            &self.pool,
            FeedEvent::Applied,
            &made,
            Some(&outcome.summary),
            action.approved_by_user_id,
            now,
        )
        .await;
        Ok(())
    }

    async fn record_undone(
        &self,
        action: &ActionRow,
        outcome: &StepOutcome,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let summary = clamp_text(&outcome.summary, LONG_TEXT);
        let schedule_start = action.origin == ORIGIN_SCHEDULE && action.undone_by_user_id.is_none();
        if schedule_start {
            sqlx::query(
                r#"UPDATE "CloudSavingsAction"
                   SET "status" = 'Ended', "endedAt" = $2, "savedHours" = $3,
                       "nextStepAt" = NULL, "failureMessage" = NULL,
                       "undoProgress" = $4, "summary" = $5,
                       "updatedAt" = $2, "version" = "version" + 1
                   WHERE "_id" = $1 AND "status" = 'Undoing' AND "deletedAt" IS NULL"#,
            )
            .bind(action.id)
            .bind(now)
            .bind(saved_hours(action, now))
            .bind(Value::Object(outcome.progress.clone()))
            .bind(&summary)
            .execute(&self.pool)
            .await?;
            return Ok(());
        }
        sqlx::query(
            r#"UPDATE "CloudSavingsAction"
               SET "status" = 'Undone', "undoneAt" = $2, "nextStepAt" = NULL,
                   "failureMessage" = NULL, "undoProgress" = $3, "summary" = $4,
                   "updatedAt" = $2, "version" = "version" + 1
               WHERE "_id" = $1 AND "status" = 'Undoing' AND "deletedAt" IS NULL"#,
        )
        .bind(action.id)
        .bind(now)
        .bind(Value::Object(outcome.progress.clone()))
        .bind(&summary)
        .execute(&self.pool)
        .await?;
        let mut undone = action.clone();
        undone.status = STATUS_UNDONE.to_string();
        undone.summary = Some(summary);
        feed::write(
            &self.pool,
            FeedEvent::Undone,
            &undone,
            Some(&outcome.summary),
            action.undone_by_user_id,
            now,
        )
        .await;
        Ok(())
    }

    async fn record_failure(
        &self,
        action: &ActionRow,
        is_undo: bool,
        error: &CloudError,
        left_stopped: bool,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let message = clamp_text(
            &if is_undo {
                format!("Undo failed: {}", error.message)
            } else {
                error.message.clone()
            },
            LONG_TEXT,
        );
        if is_undo && action.origin == ORIGIN_SCHEDULE {
            return self.record_failed_start(action, error, &message, now).await;
        }
        if is_undo {
            sqlx::query(
                r#"UPDATE "CloudSavingsAction"
                   SET "status" = $2, "undoneByUserId" = NULL, "undoneAt" = NULL,
                       "nextStepAt" = NULL, "failureMessage" = $3,
                       "updatedAt" = $4, "version" = "version" + 1
                   WHERE "_id" = $1 AND "status" = 'Undoing' AND "deletedAt" IS NULL"#,
            )
            .bind(action.id)
            .bind(status_before_undo(action))
            .bind(&message)
            .bind(now)
            .execute(&self.pool)
            .await?;
        } else {
            sqlx::query(
                r#"UPDATE "CloudSavingsAction"
                   SET "status" = 'Failed', "failedAt" = $2, "nextStepAt" = NULL,
                       "failureMessage" = $3, "updatedAt" = $2, "version" = "version" + 1
                   WHERE "_id" = $1 AND "status" = 'Applying' AND "deletedAt" IS NULL"#,
            )
            .bind(action.id)
            .bind(now)
            .bind(&message)
            .execute(&self.pool)
            .await?;
        }
        feed::write(
            &self.pool,
            FeedEvent::Failed,
            action,
            Some(&message),
            None,
            now,
        )
        .await;
        if left_stopped {
            self.tell_owners_resize_left_stopped(action, is_undo, &message, now)
                .await;
        }
        Ok(())
    }

    /// Tells the approver and owners when a resize failed after stopping a running machine and
    /// could not start it again (`#21769`).
    async fn tell_owners_resize_left_stopped(
        &self,
        action: &ActionRow,
        is_undo: bool,
        reason: &str,
        now: DateTime<Utc>,
    ) {
        let Some(mail) = &self.mail else {
            return;
        };
        if let Err(error) =
            notify::tell_owners_resize_left_stopped(&self.pool, mail, action, is_undo, reason, now)
                .await
        {
            tracing::error!(
                "Cloud savings: could not tell the owners that resize action {} left the machine stopped: {error}",
                action.id
            );
        }
    }

    /// What a schedule stopped stands again after a start that failed, to be tried once more by
    /// the schedule's next run. Its owners are told once it takes them, or lasts; what is gone
    /// is not tried again after that.
    async fn record_failed_start(
        &self,
        action: &ActionRow,
        error: &CloudError,
        message: &str,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let before = action.undo_progress.as_ref();
        let failed = starts::failed_starts(before) + 1;
        let status = status_before_undo(action);
        sqlx::query(
            r#"UPDATE "CloudSavingsAction"
               SET "status" = $2, "undoneByUserId" = NULL, "undoneAt" = NULL,
                   "nextStepAt" = NULL, "failureMessage" = $3, "undoProgress" = $4,
                   "updatedAt" = $5, "version" = "version" + 1
               WHERE "_id" = $1 AND "status" = 'Undoing' AND "deletedAt" IS NULL"#,
        )
        .bind(action.id)
        .bind(status)
        .bind(message)
        .bind(starts::after_failed_starts(status, failed, error))
        .bind(now)
        .execute(&self.pool)
        .await?;
        let is_asked_for = action.undone_by_user_id.is_some();
        // The timeline shows a failure once, not every five minutes.
        if is_asked_for || !starts::failed_the_same_way(before, error) {
            feed::write(
                &self.pool,
                FeedEvent::Failed,
                action,
                Some(message),
                None,
                now,
            )
            .await;
        }
        if !starts::is_for_the_owners(error, failed) {
            return Ok(());
        }
        let are_owners_told = self.tell_owners_start_failed(action, error, now).await;
        if is_asked_for || !starts::is_over(error, failed, are_owners_told) {
            return Ok(());
        }
        sqlx::query(
            r#"UPDATE "CloudSavingsAction"
               SET "status" = 'Ended', "endedAt" = $2, "savedHours" = $3,
                   "updatedAt" = $2, "version" = "version" + 1
               WHERE "_id" = $1 AND "status" = $4 AND "deletedAt" IS NULL"#,
        )
        .bind(action.id)
        .bind(now)
        .bind(saved_hours(action, now))
        .bind(status)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Tells the owners that a stop does not start again; what fails is tried again with the
    /// next start. Returns whether each of them knows.
    async fn tell_owners_start_failed(
        &self,
        action: &ActionRow,
        error: &CloudError,
        now: DateTime<Utc>,
    ) -> bool {
        let Some(mail) = &self.mail else {
            return true;
        };
        match notify::tell_owners_start_failed(&self.pool, mail, action, error, now).await {
            Ok(emailed) => emailed.failed == 0,
            Err(error) => {
                tracing::error!(
                    "Cloud savings: could not tell the owners that action {} was not started again: {error}",
                    action.id
                );
                false
            }
        }
    }

    /// Tells those who heard that a resource did not start that it runs again. An email that
    /// could not be sent is tried again for a day.
    pub(super) async fn tell_owners_started_again(
        &self,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let Some(mail) = &self.mail else {
            return Ok(());
        };
        let started = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT {ACTION_COLUMNS} FROM "CloudSavingsAction"
               WHERE "_id" IN (SELECT "eventId" FROM "OwnerNotificationDelivery"
                               WHERE "kind" = $1 AND "status" = 'Sent')
                 AND "status" IN ('Ended', 'Undone') AND "failureMessage" IS NULL
                 AND COALESCE("endedAt", "undoneAt") > $2 AND "deletedAt" IS NULL"#
        )))
        .bind(notify::START_FAILED_KIND)
        .bind(now - ChronoDuration::days(1))
        .fetch_all(&self.pool)
        .await?;
        for row in &started {
            let action = ActionRow::from_row(row)?;
            notify::tell_owners_started_again(&self.pool, mail, &action, now).await?;
        }
        Ok(())
    }

    /// Claims a schedule's stop to be started again: `Applied` to `Undoing`, leased to the
    /// caller, which takes its first step at once (the step job takes it only if the caller
    /// dies before finishing it). Returns whether it was claimed.
    pub async fn claim_start(&self, id: Uuid, now: DateTime<Utc>) -> Result<bool, sqlx::Error> {
        Ok(sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "CloudSavingsAction"
               SET "status" = 'Undoing', "undoProgress" = $2 || {KEPT_TRIES_SQL},
                   "nextStepAt" = $4, "updatedAt" = $3, "version" = "version" + 1
               WHERE "_id" = $1 AND "status" = 'Applied' AND "deletedAt" IS NULL"#
        )))
        .bind(id)
        .bind(json!({ "from": STATUS_APPLIED }))
        .bind(now)
        .bind(now + STEP_LEASE)
        .execute(&self.pool)
        .await?
        .rows_affected()
            > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_clamped_as_a_column_holds_it() {
        assert_eq!(clamp_text("  short  ", 10), "short");
        assert_eq!(clamp_text("abcdefghijk", 5), "abcd…");
    }

    #[test]
    fn access_levels_gate_kinds() {
        let config = json!({"savingsActions": "clean-up"});
        assert_eq!(savings_access(Some(&config)), "clean-up");
        assert!(is_kind_allowed("clean-up", "StopInstance"));
        assert!(!is_kind_allowed("clean-up", "ResizeInstance"));
        assert!(is_kind_allowed("resize", "ResizeDatabase"));
        assert!(!is_kind_allowed("off", "StopInstance"));
        assert_eq!(
            savings_access(Some(&json!({"savingsActions": "on"}))),
            "off"
        );
        assert_eq!(savings_access(None), "off");
    }

    #[tokio::test]
    async fn runner_coverage_push_engine_and_error_paths() -> Result<(), Box<dyn std::error::Error>>
    {
        // 1. All HoldReason summaries + Debug on Engine
        for reason in [
            HoldReason::Production,
            HoldReason::OnlyLabelsSayNonProduction,
            HoldReason::EnvironmentNotKnown,
        ] {
            assert!(!stop_held_summary(reason).is_empty());
            assert!(!rule_held_summary(reason).is_empty());
        }

        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let clouds = Clouds::local(
            "http://127.0.0.1:1",
            super::super::aws::AwsKeys {
                access_key_id: "AKIA".into(),
                secret_access_key: "sec".into(),
                session_token: None,
            },
        )
        .map_err(|e| e.to_string())?;
        let engine = Engine::new(pool.clone(), clouds, "test-secret".into(), None, None);
        assert!(format!("{engine:?}").contains("Engine"));

        let pid = Uuid::new_v4();
        let acc_prod = Uuid::new_v4();
        let acc_nonprod = Uuid::new_v4();
        let conn_disabled = Uuid::new_v4();
        let conn_off = Uuid::new_v4();
        let conn_cleanup = Uuid::new_v4();
        let res_id = Uuid::new_v4();
        let lbl_id = Uuid::new_v4();
        let now = Utc::now();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, 'RunnerCov', $2, 1, NOW(), NOW())"#,
        )
        .bind(pid)
        .bind(format!("runner-cov-{pid}"))
        .execute(&pool)
        .await?;

        for (cid, name, enabled, cfg) in [
            (
                conn_disabled,
                "disabled",
                false,
                json!({"savingsActions": "resize"}),
            ),
            (conn_off, "off", true, json!({"savingsActions": "off"})),
            (
                conn_cleanup,
                "cleanup",
                true,
                json!({"savingsActions": "clean-up"}),
            ),
        ] {
            sqlx::query(
                r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "config", "secrets", "isEnabled", "version", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, 'aws', $4, '{}', $5, 1, NOW(), NOW())"#,
            )
            .bind(cid)
            .bind(pid)
            .bind(name)
            .bind(cfg)
            .bind(enabled)
            .execute(&pool)
            .await?;
        }

        for (aid, name, acct_num, env, cid) in [
            (
                acc_prod,
                "prod-acc",
                "123456789012",
                "Production",
                conn_cleanup,
            ),
            (
                acc_nonprod,
                "dev-acc",
                "999988887777",
                "NonProduction",
                conn_cleanup,
            ),
        ] {
            sqlx::query(
                r#"INSERT INTO "CloudAccount" ("_id", "projectId", "name", "provider", "accountId", "environment", "cloudConnectionId", "version", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, 'aws', $4, $5, $6, 1, NOW(), NOW())"#,
            )
            .bind(aid)
            .bind(pid)
            .bind(name)
            .bind(acct_num)
            .bind(env)
            .bind(cid)
            .execute(&pool)
            .await?;
        }

        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'staging', $3, '#000000', 1, NOW(), NOW())"#,
        )
        .bind(lbl_id)
        .bind(pid)
        .bind(format!("stg-{lbl_id}"))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "CloudResource" ("_id", "projectId", "name", "slug", "resourceIdentifier", "cloudProvider", "cloudResourceType", "cloudAccountId", "cloudRegion", "providerResourceId", "cloudTags", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'vm-1', $3, $3, 'aws', 'AWS::EC2::Instance', '123456789012', 'us-east-1', 'i-1', '{"env":"prod"}'::jsonb, 1, NOW(), NOW())"#,
        )
        .bind(res_id)
        .bind(pid)
        .bind(format!("res-{res_id}"))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "CloudResourceLabel" ("cloudResourceId", "labelId") VALUES ($1, $2)"#,
        )
        .bind(res_id)
        .bind(lbl_id)
        .execute(&pool)
        .await?;

        // Helper closure to insert a CloudSavingsAction
        let insert_action = |id: Uuid,
                             acc: Uuid,
                             conn: Option<Uuid>,
                             res: Option<Uuid>,
                             kind: &'static str,
                             status: &'static str,
                             origin: &'static str,
                             target: Option<Value>,
                             undo_prog: Value| {
            let pool = pool.clone();
            async move {
                sqlx::query(
                    r#"INSERT INTO "CloudSavingsAction" ("_id", "createdAt", "updatedAt", "version",
                           "projectId", "cloudAccountId", "cloudConnectionId", "cloudResourceId",
                           "provider", "kind", "status", "origin", "environment", "resourceId",
                           "resourceName", "undo", "monthlySavings", "currency", "target",
                           "progress", "undoProgress", "nextStepAt", "appliedAt")
                       VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, 'aws', $6, $7, $8,
                               'NonProduction', 'i-1', 'vm-1', 'Undoable', 10, 'USD', $9,
                               '{}'::jsonb, $10, NOW() - INTERVAL '1 minute', NOW() - INTERVAL '2 hours')"#,
                )
                .bind(id)
                .bind(pid)
                .bind(acc)
                .bind(conn)
                .bind(res)
                .bind(kind)
                .bind(status)
                .bind(origin)
                .bind(target)
                .bind(undo_prog)
                .execute(&pool)
                .await
            }
        };

        // Missing action & non-applying action
        assert!(engine.advance(Uuid::new_v4(), now).await?.is_none());
        let a_proposed = Uuid::new_v4();
        insert_action(
            a_proposed,
            acc_nonprod,
            Some(conn_cleanup),
            None,
            "StopInstance",
            STATUS_PROPOSED,
            ORIGIN_PERSON,
            None,
            json!({}),
        )
        .await?;
        assert!(Engine::load_in_project(&pool, a_proposed, pid)
            .await?
            .is_some());
        assert_eq!(
            engine.status_of(a_proposed).await?.map(|s| s.0),
            Some(STATUS_PROPOSED.to_string())
        );
        assert!(engine.advance(a_proposed, now).await?.is_some());

        // Schedule held by Production resource + tags + labels (expires)
        let a_sched_hold = Uuid::new_v4();
        insert_action(
            a_sched_hold,
            acc_prod,
            Some(conn_cleanup),
            Some(res_id),
            "StopInstance",
            STATUS_APPLYING,
            ORIGIN_SCHEDULE,
            None,
            json!({}),
        )
        .await?;
        engine.advance(a_sched_hold, now).await?;
        assert_eq!(
            engine.status_of(a_sched_hold).await?.map(|s| s.0),
            Some(STATUS_EXPIRED.to_string())
        );

        // Rule held by Production resource (moves to Proposed + feed)
        let a_rule_hold = Uuid::new_v4();
        insert_action(
            a_rule_hold,
            acc_prod,
            Some(conn_cleanup),
            Some(res_id),
            "StopInstance",
            STATUS_APPLYING,
            ORIGIN_RULE,
            None,
            json!({}),
        )
        .await?;
        engine.advance(a_rule_hold, now).await?;
        assert_eq!(
            engine.status_of(a_rule_hold).await?.map(|s| s.0),
            Some(STATUS_PROPOSED.to_string())
        );

        // context() errors: no connection, disabled connection, savings off, resize not granted, missing target
        for (conn, kind) in [
            (None, "StopInstance"),
            (Some(conn_disabled), "StopInstance"),
            (Some(conn_off), "StopInstance"),
            (Some(conn_cleanup), "ResizeInstance"),
            (Some(conn_cleanup), "StopInstance"),
        ] {
            let aid = Uuid::new_v4();
            insert_action(
                aid,
                acc_nonprod,
                conn,
                None,
                kind,
                STATUS_APPLYING,
                ORIGIN_PERSON,
                None,
                json!({}),
            )
            .await?;
            engine.advance(aid, now).await?;
            assert_eq!(
                engine.status_of(aid).await?.map(|s| s.0),
                Some(STATUS_FAILED.to_string())
            );
        }

        // Undo failure reverting to AppliedWithoutAsking & Applied
        let a_undo_fail = Uuid::new_v4();
        insert_action(
            a_undo_fail,
            acc_nonprod,
            None,
            None,
            "StopInstance",
            STATUS_UNDOING,
            ORIGIN_SCHEDULE,
            None,
            json!({"from": STATUS_APPLIED_WITHOUT_ASKING}),
        )
        .await?;
        engine.advance(a_undo_fail, now).await?;
        assert_eq!(
            engine.status_of(a_undo_fail).await?.map(|s| s.0),
            Some(STATUS_APPLIED_WITHOUT_ASKING.to_string())
        );

        // claim_start + record_applied (schedule changed=false -> Expired, rule -> AppliedWithoutAsking) + record_undone (schedule -> Ended, person -> Undone)
        let a_claim = Uuid::new_v4();
        insert_action(
            a_claim,
            acc_nonprod,
            Some(conn_cleanup),
            None,
            "StopInstance",
            STATUS_APPLIED,
            ORIGIN_SCHEDULE,
            None,
            json!({}),
        )
        .await?;
        assert!(engine.claim_start(a_claim, now).await?);
        assert!(!engine.claim_start(a_claim, now).await?);
        let row_claim = engine.load(a_claim).await?.ok_or("missing claimed row")?;
        engine
            .record_undone(
                &row_claim,
                &StepOutcome::done(&Map::new(), true, "started"),
                now,
            )
            .await?;

        let a_sched_noop = Uuid::new_v4();
        insert_action(
            a_sched_noop,
            acc_nonprod,
            Some(conn_cleanup),
            None,
            "StopInstance",
            STATUS_APPLYING,
            ORIGIN_SCHEDULE,
            None,
            json!({}),
        )
        .await?;
        let row_noop = engine.load(a_sched_noop).await?.ok_or("missing noop")?;
        engine
            .record_applied(
                &row_noop,
                &StepOutcome::done(&Map::new(), false, "already stopped"),
                now,
            )
            .await?;
        assert_eq!(
            engine.status_of(a_sched_noop).await?.map(|s| s.0),
            Some(STATUS_EXPIRED.to_string())
        );

        let a_rule_ok = Uuid::new_v4();
        insert_action(
            a_rule_ok,
            acc_nonprod,
            Some(conn_cleanup),
            None,
            "StopInstance",
            STATUS_APPLYING,
            ORIGIN_RULE,
            None,
            json!({}),
        )
        .await?;
        let row_rule = engine.load(a_rule_ok).await?.ok_or("missing rule")?;
        engine
            .record_applied(
                &row_rule,
                &StepOutcome::done(&Map::new(), false, "noop"),
                now,
            )
            .await?;
        assert_eq!(
            engine.status_of(a_rule_ok).await?.map(|s| s.0),
            Some(STATUS_APPLIED_WITHOUT_ASKING.to_string())
        );

        let a_person_undo = Uuid::new_v4();
        insert_action(
            a_person_undo,
            acc_nonprod,
            Some(conn_cleanup),
            None,
            "StopInstance",
            STATUS_UNDOING,
            ORIGIN_PERSON,
            None,
            json!({}),
        )
        .await?;
        let row_pundo = engine.load(a_person_undo).await?.ok_or("missing pundo")?;
        engine
            .record_undone(
                &row_pundo,
                &StepOutcome::done(&Map::new(), true, "undone"),
                now,
            )
            .await?;
        assert_eq!(
            engine.status_of(a_person_undo).await?.map(|s| s.0),
            Some(STATUS_UNDONE.to_string())
        );

        // run_due with a due action and expired deadline
        let a_due = Uuid::new_v4();
        insert_action(
            a_due,
            acc_nonprod,
            None,
            None,
            "StopInstance",
            STATUS_APPLYING,
            ORIGIN_PERSON,
            None,
            json!({}),
        )
        .await?;
        let expired = JobDeadline::new(Some(now - ChronoDuration::seconds(1)));
        expired.end(ou_workers::execution::DeadlineReason::Timeout(
            "test timeout".to_string(),
        ));
        assert_eq!(engine.run_due(now, Some(&expired)).await?, 0);
        assert!(engine.run_due(now, None).await? >= 1);

        Ok(())
    }
}
