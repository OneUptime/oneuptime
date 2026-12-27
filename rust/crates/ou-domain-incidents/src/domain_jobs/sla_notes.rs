//! `IncidentSla:SendNoteReminders`: the notes that an SLA's rule asks for, again and again while
//! its incident stays open.

use super::PAGE_SIZE;
use crate::rules::load_state_definitions;
use crate::sla_note_reminder::{
    fill_template, incident_number_text, template_or, NoteFacts, DEFAULT_INTERNAL_NOTE_TEMPLATE,
    DEFAULT_PUBLIC_NOTE_TEMPLATE,
};
use crate::state::is_resolved_among;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::hooks::create_limit::CreateLimit;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{CreateBy, DbError, PostgresErrorTranslator};
use ou_runtime::job_failures::one_failed;
use ou_workers::cron::HandlerError;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::{failed, root, ExecutorDeps};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{AssertSqlSafe, PgConnection, Row};
use std::sync::Arc;
use uuid::Uuid;

const SLA: &str = "IncidentSla";

/// What a create is refused with whose SLA was reminded, or ended, before the note was written.
const NOT_DUE_ANY_MORE: &str =
    "This note is not due any more: it is posted already, or its incident is resolved.";

/// A kind of note that a rule asks for.
#[derive(Debug, Clone, Copy)]
enum Kind {
    Internal,
    Public,
}

impl Kind {
    const fn table(self) -> &'static str {
        match self {
            Self::Internal => "IncidentInternalNote",
            Self::Public => "IncidentPublicNote",
        }
    }

    /// The column of the SLA that says when the last note of this kind was posted.
    const fn posted_at(self) -> &'static str {
        match self {
            Self::Internal => "lastInternalNoteReminderSentAt",
            Self::Public => "lastPublicNoteReminderSentAt",
        }
    }

    const fn default_template(self) -> &'static str {
        match self {
            Self::Internal => DEFAULT_INTERNAL_NOTE_TEMPLATE,
            Self::Public => DEFAULT_PUBLIC_NOTE_TEMPLATE,
        }
    }
}

/// Posts each note that is due: the rule's template, or OneUptime's own, with its placeholders
/// filled. An incident that is resolved gets none, a private one no public note. The notes tell
/// no owner; a public one waits for its approval and tells subscribers as its incident says.
/// Returns how many were posted.
///
/// # Errors
///
/// The SLAs cannot be read.
pub async fn send_sla_note_reminders(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    let now = Utc::now();
    let mut after_id: Option<Uuid> = None;
    let mut posted = 0u64;
    while !deadline.has_passed() {
        let page = open_slas_that_remind(deps, after_id).await?;
        for sla in &page {
            after_id = Some(sla.id);
            if deadline.has_passed() {
                break;
            }
            if let Err(error) = sla.post_what_is_due(deps, now, &mut posted).await {
                tracing::error!(
                    sla_id = %sla.id,
                    incident_id = %sla.incident_id,
                    error = %error,
                    "the notes of an incident's SLA could not be posted; the next run tries again"
                );
                one_failed("incident SLAs", &error);
            }
        }
        if i64::try_from(page.len()).unwrap_or(0) < PAGE_SIZE {
            break;
        }
    }
    Ok(posted)
}

async fn open_slas_that_remind(
    deps: &ExecutorDeps,
    after_id: Option<Uuid>,
) -> Result<Vec<ReminderSla>, HandlerError> {
    let rows = sqlx::query(
        r#"SELECT s."_id", s."projectId", s."incidentId", s."slaStartedAt",
                  s."lastInternalNoteReminderSentAt", s."lastPublicNoteReminderSentAt",
                  s."status" AS "slaStatus", s."responseDeadline", s."resolutionDeadline",
                  s."respondedAt", i."currentIncidentStateId", i."title" AS "incidentTitle",
                  i."incidentNumber", i."incidentNumberWithPrefix",
                  COALESCE(i."isPrivate", FALSE) AS "isPrivate",
                  r."internalNoteReminderIntervalInMinutes",
                  r."publicNoteReminderIntervalInMinutes",
                  r."internalNoteReminderTemplate",
                  r."publicNoteReminderTemplate"
           FROM "IncidentSla" s
           JOIN "Incident" i ON i."_id" = s."incidentId" AND i."deletedAt" IS NULL
           JOIN "IncidentSlaRule" r ON r."_id" = s."incidentSlaRuleId" AND r."deletedAt" IS NULL
           WHERE s."deletedAt" IS NULL
             AND s."status" <> 'Met'
             AND s."resolvedAt" IS NULL
             AND (
                 COALESCE(r."internalNoteReminderIntervalInMinutes", 0) > 0
                 OR COALESCE(r."publicNoteReminderIntervalInMinutes", 0) > 0
             )
             AND ($1::uuid IS NULL OR s."_id" > $1)
           ORDER BY s."_id" ASC
           LIMIT $2"#,
    )
    .bind(after_id)
    .bind(PAGE_SIZE)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;
    rows.iter()
        .map(ReminderSla::of)
        .collect::<Result<_, _>>()
        .map_err(failed)
}

/// What a rule asks for of one kind of note, and when the last one was posted.
#[derive(Debug)]
struct Reminder {
    every_minutes: Option<i32>,
    last: Option<DateTime<Utc>>,
    template: Option<String>,
}

impl Reminder {
    fn is_due(&self, sla_started_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
        let every = self.every_minutes.filter(|minutes| *minutes > 0);
        every.is_some_and(|minutes| {
            let last = self.last.unwrap_or(sla_started_at);
            now >= last + Duration::minutes(i64::from(minutes))
        })
    }
}

/// An SLA of an open incident whose rule asks for notes.
#[derive(Debug)]
struct ReminderSla {
    id: Uuid,
    project_id: Uuid,
    incident_id: Uuid,
    incident_state_id: Option<Uuid>,
    is_private: bool,
    started_at: DateTime<Utc>,
    internal: Reminder,
    public: Reminder,
    /// What the placeholders of an internal note say.
    facts: NoteFacts,
    /// The incident's number in a public note, which has never had its prefix.
    public_number: String,
}

impl ReminderSla {
    fn of(row: &PgRow) -> Result<Self, sqlx::Error> {
        let number: Option<i32> = row.try_get("incidentNumber")?;
        let with_prefix: Option<String> = row.try_get("incidentNumberWithPrefix")?;
        let started_at: DateTime<Utc> = row.try_get("slaStartedAt")?;
        Ok(Self {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            incident_id: row.try_get("incidentId")?,
            incident_state_id: row.try_get("currentIncidentStateId")?,
            is_private: row.try_get("isPrivate")?,
            started_at,
            internal: Reminder {
                every_minutes: row.try_get("internalNoteReminderIntervalInMinutes")?,
                last: row.try_get("lastInternalNoteReminderSentAt")?,
                template: row.try_get("internalNoteReminderTemplate")?,
            },
            public: Reminder {
                every_minutes: row.try_get("publicNoteReminderIntervalInMinutes")?,
                last: row.try_get("lastPublicNoteReminderSentAt")?,
                template: row.try_get("publicNoteReminderTemplate")?,
            },
            facts: NoteFacts {
                incident_title: row.try_get("incidentTitle")?,
                incident_number: incident_number_text(number, with_prefix.as_deref()),
                sla_status: row.try_get("slaStatus")?,
                sla_started_at: Some(started_at),
                response_deadline: row.try_get("responseDeadline")?,
                resolution_deadline: row.try_get("resolutionDeadline")?,
                responded_at: row.try_get("respondedAt")?,
            },
            public_number: incident_number_text(number, None),
        })
    }

    async fn post_what_is_due(
        &self,
        deps: &ExecutorDeps,
        now: DateTime<Utc>,
        posted: &mut u64,
    ) -> Result<(), DbError> {
        let mut due = Vec::new();
        if self.internal.is_due(self.started_at, now) {
            due.push((Kind::Internal, &self.internal, self.facts.clone()));
        }
        if !self.is_private && self.public.is_due(self.started_at, now) {
            let facts = NoteFacts {
                incident_number: self.public_number.clone(),
                ..self.facts.clone()
            };
            due.push((Kind::Public, &self.public, facts));
        }
        if due.is_empty() || self.is_resolved(deps).await? {
            return Ok(());
        }
        for (kind, reminder, facts) in due {
            let template = template_or(reminder.template.as_deref(), kind.default_template());
            let note = fill_template(template, &facts, now);
            if self.post(deps, kind, reminder.last, note, now).await? {
                *posted = posted.saturating_add(1);
            }
        }
        Ok(())
    }

    async fn is_resolved(&self, deps: &ExecutorDeps) -> Result<bool, DbError> {
        let Some(state) = self.incident_state_id else {
            return Ok(false);
        };
        let states = load_state_definitions(&deps.pool, "IncidentState", self.project_id)
            .await
            .map_err(|error| DbError::Failed(error.to_string()))?;
        Ok(is_resolved_among(&states, &state.to_string()))
    }

    /// Whether the note was posted: another server may have been first.
    async fn post(
        &self,
        deps: &ExecutorDeps,
        kind: Kind,
        last: Option<DateTime<Utc>>,
        note: String,
        now: DateTime<Utc>,
    ) -> Result<bool, DbError> {
        let table = find_table(kind.table())
            .ok_or_else(|| DbError::Failed(format!("no table {}", kind.table())))?;
        let note: serde_json::Map<String, Value> = [
            ("projectId", json!(self.project_id)),
            ("incidentId", json!(self.incident_id)),
            ("note", json!(note)),
            // OneUptime posts it itself: its owners are not told.
            ("isOwnerNotified", json!(true)),
        ]
        .into_iter()
        .map(|(column, value)| (column.to_string(), value))
        .collect();
        let mut create = CreateBy::new(note, root());
        create.limits.push(Arc::new(MarkPosted {
            sla: self.id,
            column: kind.posted_at(),
            last,
            now,
            lock_key: format!("incident-sla-notes:{}", self.id),
        }));
        match deps.service.create_with(table, create).await {
            Ok(_) => {}
            Err(DbError::BadData(why)) if why == NOT_DUE_ANY_MORE => return Ok(false),
            Err(error) => return Err(error),
        }
        deps.service
            .announce_update(SLA, &[self.id], &[kind.posted_at()])
            .await;
        Ok(true)
    }
}

/// Marks a note as posted in the transaction that writes it. Both are written or neither is, so a
/// server that stops in between leaves no note that the next run would post again, and of two
/// servers one posts it.
#[derive(Debug)]
struct MarkPosted {
    sla: Uuid,
    column: &'static str,
    /// What the column held when the note was found due.
    last: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    lock_key: String,
}

#[async_trait]
impl CreateLimit for MarkPosted {
    fn lock_key(&self) -> &str {
        &self.lock_key
    }

    async fn check(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        let marked = sqlx::query(AssertSqlSafe(format!(
            r#"UPDATE "{SLA}"
               SET "{column}" = $2, "updatedAt" = NOW()
               WHERE "_id" = $1
                 AND "{column}" IS NOT DISTINCT FROM $3
                 AND "resolvedAt" IS NULL
                 AND "deletedAt" IS NULL"#,
            column = self.column
        )))
        .bind(self.sla)
        .bind(self.now)
        .bind(self.last)
        .execute(connection)
        .await
        .map_err(|error| PostgresErrorTranslator::translate_sqlx(&error, Some(SLA)))?;
        if marked.rows_affected() == 0 {
            return Err(DbError::BadData(NOT_DUE_ANY_MORE.to_string()));
        }
        Ok(())
    }
}
