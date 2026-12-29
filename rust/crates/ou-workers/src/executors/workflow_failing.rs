//! Telling a workflow's owners when it starts failing, and when it works again (#14848).
//!
//! How a workflow does is kept on it, and changed by the runs that end ([`note_end_of_run`]):
//!
//! - `Workflow.failingSince` is when a run of it failed for the first time since one went well.
//! - `Workflow.workedAgainAt` is when a run of a failing workflow went well, for as long as its
//!   owners have not been told that it works again: that is [`WORKS_AGAIN_AFTER`] later, unless
//!   it fails before.
//!
//! Its owners - its owner users and the members of its owner teams, or the project's owners when
//! it has none - are told of the first run that failed while both were empty, and of none that
//! fails before both are empty again. So a workflow that fails now and then is told of once, not
//! every time.
//!
//! What the owners are owed is written down with the change it tells of, and has a job of its own
//! ([`crate::owed_notices`]): whoever could not be told is told later, as long as it is still so,
//! and nobody twice.

use std::collections::HashMap;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, DurationRound, Utc};
use ou_db_pg::owed_notices::OwedNotice;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::telephony_config::build_notification_sms;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::catalog::{DomainExecutorRegistry, JobDomain};
use crate::cron::HandlerError;
use crate::executors::owner_notifications::resolve_resource_owners;
use crate::executors::support::{failed, shortened, ExecutorDeps};
use crate::node_dates::{dates_in_timezones, prefers_twelve_hour};
use crate::owed_notices::{self, Notice, Telling};
use crate::owner_words::PUSH_TAG_VAR;
use crate::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService,
};

/// The job that tells a workflow's owners.
pub const WORKFLOW_FAILING_NOTICE_JOB_NAME: &str = "Workflow:TellOwnersItIsFailingOrWorksAgain";

/// The notification setting a workflow's owners turn these notices on and off with
/// (`NotificationSettingEventType.SEND_WORKFLOW_FAILING_OWNER_NOTIFICATION`).
pub const EVENT_WORKFLOW_FAILING_OWNER: &str =
    "Send notification when a workflow I own starts failing or works again";

/// How long no run may fail after one that went well, for a workflow to count as working again.
pub const WORKS_AGAIN_AFTER: Duration = Duration::from_secs(60 * 60);

/// The most characters of what a step said that the email holds. The run has all of it.
const LONGEST_REASON: usize = 500;

/// How a run of a workflow ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunEnd {
    /// It failed, or its time ran out.
    Failed,
    /// It went to its end.
    Worked,
}

/// What a workflow's owners are told of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkflowChange {
    /// It started failing.
    StartedFailing,
    /// It works again.
    WorksAgain,
}

/// How a workflow does, as its row keeps it (see the module).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Standing {
    failing_since: Option<DateTime<Utc>>,
    worked_again_at: Option<DateTime<Utc>>,
}

impl Standing {
    /// As a row with its two columns keeps it.
    fn of(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            failing_since: row.try_get("failingSince")?,
            worked_again_at: row.try_get("workedAgainAt")?,
        })
    }

    /// What a run that ended `at` as `end` makes of it, and what its owners are told, if anything.
    /// `None` when that changes nothing, as with almost every run.
    fn after(self, end: RunEnd, at: DateTime<Utc>) -> Option<(Self, Option<WorkflowChange>)> {
        let failing = Self {
            failing_since: Some(at),
            worked_again_at: None,
        };
        match (end, self.failing_since, self.worked_again_at) {
            (RunEnd::Failed, None, None) => Some((failing, Some(WorkflowChange::StartedFailing))),
            (RunEnd::Failed, None, Some(worked)) if at > worked => {
                let has_worked_since = at - worked >= works_again_after();
                Some((
                    failing,
                    has_worked_since.then_some(WorkflowChange::StartedFailing),
                ))
            }
            (RunEnd::Worked, Some(failing), _) if at > failing => Some((
                Self {
                    failing_since: None,
                    worked_again_at: Some(at),
                },
                Some(WorkflowChange::WorksAgain),
            )),
            _ => None,
        }
    }
}

/// Notes that the run `run_id` of the workflow `workflow_id` ended `at` as `end`. The run is over
/// either way: what goes wrong here is logged.
pub async fn note_end_of_run(
    pool: &PgPool,
    workflow_id: Uuid,
    run_id: Uuid,
    end: RunEnd,
    at: DateTime<Utc>,
) {
    if let Err(error) = change_standing(pool, workflow_id, run_id, end, at).await {
        tracing::error!(
            %error,
            %workflow_id,
            "Whether a workflow is failing could not be noted, so its owners are not told"
        );
    }
}

async fn change_standing(
    pool: &PgPool,
    workflow_id: Uuid,
    run_id: Uuid,
    end: RunEnd,
    at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    // As PostgreSQL keeps it, so that a notice finds what it was written with.
    let at = at
        .duration_trunc(ChronoDuration::milliseconds(1))
        .unwrap_or(at);
    let after = |row: Option<PgRow>| -> Result<_, sqlx::Error> {
        let standing = row.as_ref().map(Standing::of).transpose()?;
        Ok(standing.and_then(|standing| standing.after(end, at)))
    };
    let row = sqlx::query(
        r#"SELECT "failingSince", "workedAgainAt" FROM "Workflow"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(workflow_id)
    .fetch_optional(pool)
    .await?;
    if after(row)?.is_none() {
        return Ok(());
    }

    // Of runs that end at once, each finds what the one before it made of the workflow.
    let mut transaction = pool.begin().await?;
    let row = sqlx::query(
        r#"SELECT "failingSince", "workedAgainAt" FROM "Workflow"
           WHERE "_id" = $1 AND "deletedAt" IS NULL FOR UPDATE"#,
    )
    .bind(workflow_id)
    .fetch_optional(&mut *transaction)
    .await?;
    let Some((standing, change)) = after(row)? else {
        return Ok(());
    };
    sqlx::query(
        r#"UPDATE "Workflow" SET "failingSince" = $2, "workedAgainAt" = $3 WHERE "_id" = $1"#,
    )
    .bind(workflow_id)
    .bind(standing.failing_since)
    .bind(standing.worked_again_at)
    .execute(&mut *transaction)
    .await?;
    if let Some(change) = change {
        let notice = WorkflowNotice {
            workflow_id,
            run_id,
            change,
            since: at,
        };
        notice.written_down().write_on(&mut transaction).await?;
    }
    transaction.commit().await
}

fn works_again_after() -> ChronoDuration {
    ChronoDuration::from_std(WORKS_AGAIN_AFTER).unwrap_or_else(|_| ChronoDuration::hours(1))
}

/// What a workflow's owners are owed: that it started failing, or that it works again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkflowNotice {
    workflow_id: Uuid,
    /// The run that failed, or the first that went well again.
    run_id: Uuid,
    change: WorkflowChange,
    /// When that run ended.
    since: DateTime<Utc>,
}

impl WorkflowNotice {
    fn written_down(&self) -> OwedNotice {
        let (id, since) = (self.workflow_id, self.since.timestamp_millis());
        match self.change {
            WorkflowChange::StartedFailing => {
                let key = format!("workflow-failing:{id}");
                self.owed(format!("{key}:{since}")).unless_owed(key)
            }
            WorkflowChange::WorksAgain => self
                .owed(format!("workflow-works-again:{id}:{since}"))
                .after(WORKS_AGAIN_AFTER),
        }
    }
}

/// A workflow as its owners are told of it.
#[derive(Debug, Clone)]
struct WorkflowRow {
    id: Uuid,
    name: String,
    project_id: Uuid,
    project_name: String,
    standing: Standing,
}

/// The workflow `id`, unless it is gone or archived: nobody is told of one that never runs again.
async fn read_workflow(pool: &PgPool, id: Uuid) -> Result<Option<WorkflowRow>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT w."_id", w."name", w."projectId", p."name" AS "projectName",
                  w."failingSince", w."workedAgainAt"
           FROM "Workflow" w
           INNER JOIN "Project" p ON p."_id" = w."projectId" AND p."deletedAt" IS NULL
           WHERE w."_id" = $1 AND w."deletedAt" IS NULL AND NOT w."isArchived""#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    row.map(|row| {
        Ok(WorkflowRow {
            id: row.try_get("_id")?,
            name: row.try_get("name")?,
            project_id: row.try_get("projectId")?,
            project_name: row
                .try_get::<Option<String>, _>("projectName")?
                .unwrap_or_default(),
            standing: Standing::of(&row)?,
        })
    })
    .transpose()
}

/// Has the workflow start anew, when no run of it failed since the one that went well at `since`.
async fn settle(pool: &PgPool, workflow_id: Uuid, since: DateTime<Utc>) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "Workflow" SET "workedAgainAt" = NULL WHERE "_id" = $1 AND "workedAgainAt" = $2"#,
    )
    .bind(workflow_id)
    .bind(since)
    .execute(pool)
    .await
    .map(|_| ())
}

/// Why a run failed, as its row says it: the step that stopped it, and what that step or the run
/// said.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WhyItFailed {
    /// The step, by its block's name and its id: "Send Message to Slack (slack-1)".
    pub step: Option<String>,
    /// What went wrong.
    pub reason: Option<String>,
}

impl WhyItFailed {
    /// Reads it from `WorkflowLog.stepTrace`: the step that stopped the run, else why the run
    /// stopped when no step says, else the last step that left by its Error output with nothing
    /// connected to it.
    pub fn of(trace: &Value) -> Self {
        let text = |of: &Value, field: &str| {
            let text = of.get(field).and_then(Value::as_str).map(str::trim);
            text.filter(|text| !text.is_empty()).map(str::to_string)
        };
        let of_step = |step: &Value, said: &str| {
            let reason = shortened(&text(step, said)?, LONGEST_REASON);
            let name = match (text(step, "title"), text(step, "componentId")) {
                (Some(title), Some(id)) => Some(format!("{title} ({id})")),
                (title, id) => title.or(id),
            };
            Some(Self {
                step: name,
                reason: Some(reason),
            })
        };
        let steps = trace.get("steps").and_then(Value::as_array);
        let last_that_says = |said: &str| {
            let mut from_the_end = steps.into_iter().flatten().rev();
            from_the_end.find_map(|step| {
                let is_failed = step.get("status").and_then(Value::as_str) == Some("Error");
                is_failed.then(|| of_step(step, said)).flatten()
            })
        };
        last_that_says("errorMessage")
            .or_else(|| {
                text(trace, "runErrorMessage").map(|reason| Self {
                    step: None,
                    reason: Some(shortened(&reason, LONGEST_REASON)),
                })
            })
            .or_else(|| last_that_says("executedPortReason"))
            .unwrap_or_default()
    }
}

/// What a workflow's owners are told of a change: the title, the email's subject, and the sentence
/// every channel opens with.
pub fn notice_words(change: WorkflowChange, workflow: &str) -> (String, String, String) {
    match change {
        WorkflowChange::StartedFailing => (
            format!("{workflow} is failing"),
            format!("[Workflow Failing] {workflow}"),
            format!("A run of the workflow {workflow} failed."),
        ),
        WorkflowChange::WorksAgain => (
            format!("{workflow} works again"),
            format!("[Workflow Works Again] {workflow}"),
            format!("The workflow {workflow} works again. No run has failed for an hour."),
        ),
    }
}

#[async_trait]
impl Notice for WorkflowNotice {
    const JOB: &'static str = WORKFLOW_FAILING_NOTICE_JOB_NAME;
    const DOMAIN: JobDomain = JobDomain::Workflow;

    /// Tells the workflow's owners - or the project's, when it has none - each on every channel
    /// their "Workflow failing" setting has on, which starts with email.
    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        if self.change == WorkflowChange::WorksAgain {
            let settled = settle(&deps.pool, self.workflow_id, self.since).await;
            settled.map_err(failed)?;
        }
        let workflow = read_workflow(&deps.pool, self.workflow_id).await;
        let workflow = workflow.map_err(failed)?;
        let Some(workflow) = workflow.filter(|workflow| self.is_so_of(workflow)) else {
            return Ok(());
        };
        let requests = self.requests_to_owners(deps, &workflow).await;
        let service = UserNotificationService::from_executor_deps(deps);
        telling
            .tell_people(&service, requests.map_err(failed)?, true)
            .await;
        Ok(())
    }
}

impl WorkflowNotice {
    /// Whether it is still so of `workflow`.
    fn is_so_of(&self, workflow: &WorkflowRow) -> bool {
        let has_settled = workflow.standing == Standing::default();
        has_settled == (self.change == WorkflowChange::WorksAgain)
    }

    /// Why the run failed that the notice is about; nothing when its log is gone.
    async fn why_it_failed(&self, pool: &PgPool) -> Result<WhyItFailed, sqlx::Error> {
        if self.change != WorkflowChange::StartedFailing {
            return Ok(WhyItFailed::default());
        }
        let trace: Option<Option<Value>> =
            sqlx::query_scalar(r#"SELECT "stepTrace" FROM "WorkflowLog" WHERE "_id" = $1"#)
                .bind(self.run_id)
                .fetch_optional(pool)
                .await?;
        let trace = trace.flatten();
        let why = trace.map(|trace| WhyItFailed::of(&trace));
        Ok(why.unwrap_or_default())
    }

    /// What each owner of `workflow`, or of its project when it has none, is told.
    async fn requests_to_owners(
        &self,
        deps: &ExecutorDeps,
        workflow: &WorkflowRow,
    ) -> Result<Vec<SendUserNotificationRequest>, sqlx::Error> {
        let project_id = workflow.project_id;
        let (owners, is_project_owners) = resolve_resource_owners(
            &deps.pool,
            project_id,
            "WorkflowOwnerUser",
            "WorkflowOwnerTeam",
            "workflowId",
            workflow.id,
            true,
        )
        .await?;
        let why = self.why_it_failed(&deps.pool).await?;
        // Each owner's time zone and clock.
        let clocks: HashMap<Uuid, (Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "_id", "timezone", "clockFormat" FROM "User" WHERE "_id" = ANY($1)"#,
        )
        .bind(&owners)
        .fetch_all(&deps.pool)
        .await?
        .into_iter()
        .map(
            |(id, timezone, clock): (Uuid, Option<String>, Option<String>)| (id, (timezone, clock)),
        )
        .collect();

        let link = format!(
            "{}/dashboard/{project_id}/workflows/{}/logs",
            deps.public_base_url(),
            workflow.id
        );
        let (title, subject, summary) = notice_words(self.change, &workflow.name);
        let is_failing = self.change == WorkflowChange::StartedFailing;
        let request_to = |user_id: Uuid| {
            let (timezone, clock_format) = clocks.get(&user_id).cloned().unwrap_or_default();
            let since = dates_in_timezones(
                self.since,
                &timezone.as_deref().into_iter().collect::<Vec<_>>(),
                prefers_twelve_hour(clock_format.as_deref()),
            )
            .join("<br/>");
            let mut vars = Map::new();
            let mut set = |key: &str, value: String| {
                vars.insert(key.to_string(), Value::String(value));
            };
            set("title", title.clone());
            set("summary", summary.clone());
            set("workflowName", workflow.name.clone());
            set("projectName", workflow.project_name.clone());
            set("statusChangedAt", since);
            set("viewRunsLink", link.clone());
            if is_failing {
                set("isFailing", "true".to_string());
                set("failedStep", why.step.clone().unwrap_or_default());
                set("reason", why.reason.clone().unwrap_or_default());
            }
            if !is_project_owners {
                set("isOwner", "true".to_string());
            }
            // That it works again takes the place of its failing, not of another workflow's.
            set(PUSH_TAG_VAR, format!("workflow-failing-{}", workflow.id));
            SendUserNotificationRequest {
                project_id,
                user_id,
                event_type: EVENT_WORKFLOW_FAILING_OWNER.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("WorkflowFailing.hbs".to_string()),
                    vars,
                    body: None,
                    language: None,
                },
                sms_message: build_notification_sms(&summary),
                call_message: format!(
                    "This is a message from OneUptime. {summary} To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
                ),
                push_title: title.clone(),
                push_body: format!("{summary} Tap to see its runs."),
                push_url: Some(link.clone()),
                whatsapp: None,
                telegram_html: None,
                workspace_markdown: None,
                about: NotificationAbout {
                    project_id: Some(project_id),
                    user_id: Some(user_id),
                    ..NotificationAbout::default()
                },
            }
        };
        Ok(owners.into_iter().map(request_to).collect())
    }
}

/// Registers the job that tells the owners.
pub fn register_notice(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    owed_notices::register_notice::<WorkflowNotice>(registry, deps);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn why(step: Option<&str>, reason: Option<&str>) -> WhyItFailed {
        WhyItFailed {
            step: step.map(str::to_string),
            reason: reason.map(str::to_string),
        }
    }

    fn at(minute: i64) -> DateTime<Utc> {
        DateTime::<Utc>::UNIX_EPOCH + ChronoDuration::minutes(minute)
    }

    fn standing(failing_since: Option<i64>, worked_again_at: Option<i64>) -> Standing {
        Standing {
            failing_since: failing_since.map(at),
            worked_again_at: worked_again_at.map(at),
        }
    }

    #[test]
    fn a_workflow_that_fails_now_and_then_is_told_of_once() {
        use RunEnd::{Failed, Worked};
        use WorkflowChange::{StartedFailing, WorksAgain};
        let mut now = Standing::default();
        for (minute, end, then, tells) in [
            (1, Worked, None, None),
            (
                2,
                Failed,
                Some(standing(Some(2), None)),
                Some(StartedFailing),
            ),
            (3, Failed, None, None),
            (4, Worked, Some(standing(None, Some(4))), Some(WorksAgain)),
            (5, Worked, None, None),
            // Within the hour: it did not work again after all.
            (63, Failed, Some(standing(Some(63), None)), None),
            (64, Worked, Some(standing(None, Some(64))), Some(WorksAgain)),
            // After it: also when nobody was told yet that it worked again.
            (
                124,
                Failed,
                Some(standing(Some(124), None)),
                Some(StartedFailing),
            ),
        ] {
            let after = now.after(end, at(minute));
            assert_eq!(after, then.map(|then| (then, tells)), "minute {minute}");
            now = then.unwrap_or(now);
        }
    }

    #[test]
    fn a_run_that_ended_before_the_last_change_changes_nothing() {
        let failing = standing(Some(10), None);
        assert_eq!(failing.after(RunEnd::Worked, at(9)), None);
        let worked_again = standing(None, Some(10));
        assert_eq!(worked_again.after(RunEnd::Failed, at(9)), None);
    }

    #[test]
    fn a_run_says_which_step_stopped_it() {
        let stopped = json!({ "steps": [
            { "title": "API Get (JSON)", "componentId": "api-get-1", "status": "Error",
              "executedPortReason": "It answered with 404." },
            { "title": "Send Message to Slack", "componentId": "slack-1", "status": "Error",
              "errorMessage": "The channel ops does not exist." },
        ]});
        assert_eq!(
            WhyItFailed::of(&stopped),
            why(
                Some("Send Message to Slack (slack-1)"),
                Some("The channel ops does not exist.")
            )
        );
    }

    #[test]
    fn a_run_that_no_step_stopped_says_why_itself() {
        let timed_out = json!({
            "steps": [{ "title": "Sleep", "componentId": "sleep-1", "status": "Success" }],
            "runErrorMessage": "The workflow took longer than 2 minutes.",
        });
        assert_eq!(
            WhyItFailed::of(&timed_out),
            why(None, Some("The workflow took longer than 2 minutes."))
        );
    }

    #[test]
    fn a_step_whose_error_went_nowhere_is_named() {
        let unconnected = json!({ "steps": [
            { "title": "API Get (JSON)", "componentId": "api-get-1", "status": "Error",
              "executedPortReason": "It answered with 404." },
            { "title": "Log", "componentId": "log-1", "status": "Success" },
        ]});
        assert_eq!(
            WhyItFailed::of(&unconnected),
            why(
                Some("API Get (JSON) (api-get-1)"),
                Some("It answered with 404.")
            )
        );
    }

    #[test]
    fn a_run_without_a_trace_says_nothing() {
        for trace in [Value::Null, json!({}), json!({ "steps": [] })] {
            assert_eq!(WhyItFailed::of(&trace), WhyItFailed::default());
        }
    }
}
