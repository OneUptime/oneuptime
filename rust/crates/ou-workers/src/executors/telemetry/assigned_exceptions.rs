//! Tells people that an exception was assigned to them (Node's
//! `ExceptionAssignmentNotifications`): the person, or who is on the team, of those who are in the
//! project and may read the exception themselves. Never the one who assigned it, and nobody once
//! it is assigned to somebody else.
//!
//! Each assignment is owed to its people as it is noted as told ([`AssignedExceptionNotice`]):
//! whoever nothing reached is told by a later run.

use super::BATCH_LIMIT;
use crate::catalog::JobDomain;
use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::support::{failed, may_read, ExecutorDeps};
use crate::owed_notices::{Notice, Telling};
use crate::owner_words::{call, sms, OwnerPush};
use crate::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService, EVENT_EXCEPTION_ASSIGNED,
};
use async_trait::async_trait;
use ou_config::escape::escape_html;
use ou_config::js;
use ou_db_pg::owed_notices::change_owing;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_notifications::email_templates::EmailEnvelope;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map};
use sqlx::postgres::PgRow;
use sqlx::{FromRow, Row};
use uuid::Uuid;

/// The longest name of an exception a message carries (`EXCEPTION_NAME_MAX_LENGTH`).
const LONGEST_NAME: usize = 120;

/// An entry of an exception's activity: it was assigned to a person, or else to a team, by a
/// person or an API key.
#[derive(Debug, Clone)]
pub(super) struct Assignment {
    pub(super) project_id: Uuid,
    pub(super) telemetry_exception_id: Uuid,
    pub(super) user_id: Option<Uuid>,
    pub(super) api_key_name: Option<String>,
    pub(super) assignee_user_id: Option<Uuid>,
    pub(super) assignee_team_id: Option<Uuid>,
}

impl<'r> FromRow<'r, PgRow> for Assignment {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            project_id: row.try_get("projectId")?,
            telemetry_exception_id: row.try_get("telemetryExceptionId")?,
            user_id: row.try_get("userId")?,
            api_key_name: row.try_get("apiKeyName")?,
            assignee_user_id: row.try_get("assigneeUserId")?,
            assignee_team_id: row.try_get("assigneeTeamId")?,
        })
    }
}

/// What the messages about an assignment say.
#[derive(Debug, Clone, Default)]
pub(super) struct Facts {
    pub(super) exception_type: Option<String>,
    pub(super) message: Option<String>,
    pub(super) project_name: Option<String>,
    pub(super) team_name: Option<String>,
    /// The person who assigned it, by name or else by address.
    pub(super) assigned_by: Option<String>,
}

impl<'r> FromRow<'r, PgRow> for Facts {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            exception_type: row.try_get("exceptionType")?,
            message: row.try_get("message")?,
            project_name: row.try_get("projectName")?,
            team_name: row.try_get("teamName")?,
            assigned_by: row.try_get("assignedBy")?,
        })
    }
}

/// The people an exception was assigned to are to be told, by the entry of its activity that says
/// so.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct AssignedExceptionNotice {
    entry: Uuid,
}

#[async_trait]
impl Notice for AssignedExceptionNotice {
    const JOB: &'static str = "TelemetryException:TellAssignees";
    const DOMAIN: JobDomain = JobDomain::Telemetry;

    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let assignment: Option<Assignment> = sqlx::query_as(
            r#"SELECT "projectId", "telemetryExceptionId", "userId", "apiKeyName",
                      "assigneeUserId", "assigneeTeamId"
               FROM "TelemetryExceptionActivity" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(self.entry)
        .fetch_optional(&deps.pool)
        .await
        .map_err(failed)?;
        let Some(assignment) = assignment else {
            return Ok(());
        };
        let messages = messages(deps, &assignment).await?;
        // The event is newer than most members, and one without a setting would be told nothing.
        let service = UserNotificationService::from_executor_deps(deps);
        telling.tell_people(&service, messages, true).await;
        Ok(())
    }
}

/// Notes the assignments nobody was told of yet as told, the oldest first, and owes each to its
/// people: how many it took.
pub(super) async fn send_assigned_exception_notifications(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let entries: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "TelemetryExceptionActivity"
           WHERE "activityType" = 'Assigned' AND NOT "isAssigneeNotified"
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT $1"#,
    )
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;
    let mut taken = 0;
    for entry in entries {
        if deadline.has_passed() {
            break;
        }
        let owed = AssignedExceptionNotice { entry }.owed(format!("exception-assigned:{entry}"));
        let mark = sqlx::query(
            r#"UPDATE "TelemetryExceptionActivity"
               SET "isAssigneeNotified" = TRUE, "updatedAt" = NOW()
               WHERE "_id" = $1 AND NOT "isAssigneeNotified" AND "deletedAt" IS NULL"#,
        )
        .bind(entry);
        // Another worker may have taken it first.
        let is_taken = change_owing(&deps.pool, mark, Some(&owed)).await;
        taken += u64::from(is_taken.map_err(failed)?);
    }
    Ok(taken)
}

/// What everybody is told that `assignment` is told to.
async fn messages(
    deps: &ExecutorDeps,
    assignment: &Assignment,
) -> Result<Vec<SendUserNotificationRequest>, HandlerError> {
    let Some(facts) = facts_if_still_theirs(deps, assignment).await? else {
        return Ok(Vec::new());
    };
    let base_url = deps.public_base_url();
    let mut messages = Vec::new();
    for person in assignees(deps, assignment).await? {
        if is_told(deps, assignment, person).await? {
            messages.push(message_to(person, assignment, &facts, &base_url));
        }
    }
    Ok(messages)
}

/// What the messages say, unless the exception is gone or assigned to somebody else by now: they
/// are told by an entry of their own.
async fn facts_if_still_theirs(
    deps: &ExecutorDeps,
    assignment: &Assignment,
) -> Result<Option<Facts>, HandlerError> {
    // A message can be megabytes long, and a name takes no more than this of it.
    sqlx::query_as(
        r#"SELECT LEFT(e."exceptionType", 240) AS "exceptionType",
                  LEFT(e."message", 240) AS "message",
                  p."name" AS "projectName", t."name" AS "teamName",
                  COALESCE(NULLIF(TRIM(u."name"), ''), u."email") AS "assignedBy"
           FROM "TelemetryException" e
           JOIN "Project" p ON p."_id" = e."projectId" AND p."deletedAt" IS NULL
           LEFT JOIN "Team" t ON t."_id" = $4 AND t."deletedAt" IS NULL
           LEFT JOIN "User" u ON u."_id" = $5 AND u."deletedAt" IS NULL
           WHERE e."_id" = $1 AND e."projectId" = $2 AND e."deletedAt" IS NULL
             AND CASE WHEN $3::uuid IS NOT NULL THEN e."assignToUserId" = $3
                      ELSE e."assignToTeamId" = $4 END"#,
    )
    .bind(assignment.telemetry_exception_id)
    .bind(assignment.project_id)
    .bind(assignment.assignee_user_id)
    .bind(assignment.assignee_team_id)
    .bind(assignment.user_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(failed)
}

/// The person it was assigned to, or else who is on the team.
async fn assignees(
    deps: &ExecutorDeps,
    assignment: &Assignment,
) -> Result<Vec<Uuid>, HandlerError> {
    if let Some(person) = assignment.assignee_user_id {
        return Ok(vec![person]);
    }
    sqlx::query_scalar(
        r#"SELECT DISTINCT "userId" FROM "TeamMember"
           WHERE "teamId" = $1 AND "projectId" = $2 AND "hasAcceptedInvitation" = TRUE
             AND "userId" IS NOT NULL AND "deletedAt" IS NULL"#,
    )
    .bind(assignment.assignee_team_id)
    .bind(assignment.project_id)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)
}

/// Whether `person` is told: not the one who assigned it, and nobody who may not read it.
async fn is_told(
    deps: &ExecutorDeps,
    assignment: &Assignment,
    person: Uuid,
) -> Result<bool, HandlerError> {
    if assignment.user_id == Some(person) {
        return Ok(false);
    }
    let (exception, project) = (assignment.telemetry_exception_id, assignment.project_id);
    may_read(deps, person, "TelemetryException", exception, project)
        .await
        .map_err(failed)
}

/// "TypeError: x is undefined": the type and the first line of the message, cut to what a message
/// holds (`getExceptionNameForMessage`).
pub(super) fn exception_name(exception_type: &str, message: &str) -> String {
    let exception_type = js::trim(exception_type);
    let first_line = js::trim(message.split('\n').next().unwrap_or_default());
    let name = match (exception_type.is_empty(), first_line.is_empty()) {
        (true, true) => "An exception".to_string(),
        (false, false) => format!("{exception_type}: {first_line}"),
        _ => format!("{exception_type}{first_line}"),
    };
    if js::utf16_len(&name) <= LONGEST_NAME {
        return name;
    }
    let start = js::substring(&name, LONGEST_NAME - 1);
    format!("{}…", js::trim_end(&start))
}

/// What `person` is told, one message for each channel (`buildMessages`). Nothing goes out by
/// WhatsApp, which takes approved templates alone and has none for this.
pub(super) fn message_to(
    person: Uuid,
    assignment: &Assignment,
    facts: &Facts,
    base_url: &str,
) -> SendUserNotificationRequest {
    let text = |value: &Option<String>| value.clone().filter(|value| !value.trim().is_empty());
    let project = text(&facts.project_name).unwrap_or_else(|| "OneUptime".to_string());
    let name = exception_name(
        facts.exception_type.as_deref().unwrap_or_default(),
        facts.message.as_deref().unwrap_or_default(),
    );
    let assigned_by = text(&facts.assigned_by)
        .or_else(|| text(&assignment.api_key_name).map(|key| format!("The API key {key}")))
        .unwrap_or_else(|| "OneUptime".to_string());
    let team_id = match assignment.assignee_user_id {
        Some(_) => None,
        None => assignment.assignee_team_id,
    };
    let (title, to_whom, short) = match team_id {
        Some(_) => {
            let team = text(&facts.team_name).unwrap_or_else(|| "your team".to_string());
            (
                format!("Exception assigned to {team}"),
                format!("to the team {team}, which you are on"),
                format!("An exception was assigned to your team {team}: {name}."),
            )
        }
        None => (
            "Exception assigned to you".to_string(),
            "to you".to_string(),
            format!("An exception was assigned to you: {name}."),
        ),
    };
    let subject = format!("{title}: {name}");
    let said =
        format!("{assigned_by} assigned the exception {name} {to_whom}, in the project {project}.");
    let url = format!(
        "{}/dashboard/{}/exceptions/{}",
        base_url.trim_end_matches('/'),
        assignment.project_id,
        assignment.telemetry_exception_id
    );
    let link = escape_html(&url);
    let push = OwnerPush::generic(title, format!("{name}. Click to view it."), Some(&url))
        .with_tag(format!(
            "exception-assigned-{}-{person}",
            assignment.telemetry_exception_id
        ));
    // The name came from outside: a page that failed can put anything in it.
    let email = format!(
        r#"{} You can view it here: <a href="{link}">{link}</a>"#,
        escape_html(&said)
    );
    let mut vars = Map::from_iter([
        ("subject".to_string(), json!(subject)),
        ("message".to_string(), json!(email)),
    ]);
    push.carry_data_in(&mut vars);
    let view = FeedMarkdown::link(MarkdownArg::Text("View the exception"), &url);
    let chat = FeedMarkdown::builder()
        .lit("🔔 **")
        .text(&subject)
        .lit("**\n\n")
        .text(&said)
        .lit(" ")
        .markdown(&view)
        .build();
    SendUserNotificationRequest {
        project_id: assignment.project_id,
        user_id: person,
        event_type: EVENT_EXCEPTION_ASSIGNED.to_string(),
        channels: NotificationChannelsScope::All,
        sms_message: sms(&short),
        call_message: call(&format!(
            "{assigned_by} assigned an exception {to_whom}, in the project {project}."
        )),
        push_title: push.title,
        push_body: push.body,
        push_url: push.url,
        whatsapp: None,
        telegram_html: Some(format!(
            "🔔 <b>{}</b>\n\n{} {link}",
            escape_html(&subject),
            escape_html(&said)
        )),
        workspace_markdown: Some(chat.into_string()),
        about: NotificationAbout {
            project_id: Some(assignment.project_id),
            user_id: Some(person),
            team_id,
            ..NotificationAbout::default()
        },
        email_envelope: EmailEnvelope {
            subject,
            is_subject_literal: true,
            template_type: Some("SimpleMessage.hbs".to_string()),
            vars,
            body: None,
            language: None,
        },
    }
}
