//! Starting an investigation of an incident or an alert that somebody asks for, through the
//! queue every investigation goes through: one at a time for a record, and none that its rules'
//! wait or a daily limit would only keep queued without a word.
//!
//! What it finds is written to the record's timeline, so the person has to be one who may
//! change that record. The run itself is OneUptime's, for everyone who can see the record.

use chrono::{Duration, Utc};
use serde_json::{json, Map, Value};
use sqlx::AssertSqlSafe;
use uuid::Uuid;

use super::subject::{Record, Subject};
use super::{answer, bad_data, optional_id};
use crate::investigation_card::{start_asked_for, INVESTIGATION_NOT_QUEUED};
use crate::investigation_report::TERMINAL_RUN_STATUSES;
use crate::investigation_start::InvestigationStarter;
use crate::setup_actions::cards::{ActionCard, LinePart};
use crate::setup_actions::words::{list, text, Sentence};
use crate::setup_actions::{ActionFailure, ActionResult, SetupActionContext};

/// How recent an investigation of the record is when it is read instead of starting another.
const RECENT_MINUTES: i64 = 30;

const IN_PROGRESS: &str = "Investigation already in progress for {{subject}}";

/// The record as the answer names it.
struct Named {
    record: Record,
    /// `#12`, or its ID when it has no number.
    reference: String,
}

impl Named {
    fn of(record: Record) -> Self {
        let reference = match record.number() {
            Some(number) if number != 0 => format!("#{number}"),
            _ => record.id.to_string(),
        };
        Self { record, reference }
    }

    /// `Incident #12`.
    fn label(&self) -> String {
        format!("{} {}", self.record.subject.info().table, self.reference)
    }

    /// A chip's sentence about it.
    fn citation(&self, template: &'static str) -> Sentence {
        let info = self.record.subject.info();
        let named = Sentence::of(
            info.citation,
            vec![(info.noun, text(self.reference.as_str()))],
        );
        Sentence::of(template, vec![("subject", list(vec![named]))])
    }

    fn view(&self) -> Value {
        self.record.subject.view(self.record.id)
    }

    /// An answer that started nothing, and says why.
    fn not_started(&self, told: String, template: &'static str) -> ActionResult {
        ActionResult {
            text_for_llm: told,
            row_count: 0,
            citation: self.citation(template),
            citation_target: Some(self.view()),
            card: None,
            record_seen: None,
        }
    }

    /// The number, then the title when it has one.
    fn heading(&self) -> String {
        let number = self.record.shown_number();
        match self.record.title().trim() {
            "" => number,
            title => format!("{number} · {title}"),
        }
    }
}

/// The record a call names: an incident or an alert, never both.
fn named_in(args: &Map<String, Value>) -> Result<(Subject, Uuid), ActionFailure> {
    match (
        optional_id(args, "incidentId")?,
        optional_id(args, "alertId")?,
    ) {
        (Some(id), None) => Ok((Subject::Incident, id)),
        (None, Some(id)) => Ok((Subject::Alert, id)),
        _ => Err(bad_data(
            "Pass exactly one of incidentId or alertId — an investigation belongs to a single incident OR a single alert.",
        )),
    }
}

/// Whether the record has an investigation that is not over, and one started lately.
async fn runs_of(record: &Record, ctx: &SetupActionContext) -> Result<(bool, bool), ActionFailure> {
    let column = match record.subject {
        Subject::Incident => "triggeredByIncidentId",
        Subject::Alert => "triggeredByAlertId",
    };
    let sql = format!(
        r#"SELECT COALESCE(bool_or("status" <> ALL($3)), FALSE),
                  COALESCE(bool_or("createdAt" > $4), FALSE)
             FROM "AIRun"
            WHERE "projectId" = $1 AND "{column}" = $2 AND "runType" = 'Investigation'
              AND "deletedAt" IS NULL"#
    );
    sqlx::query_as(AssertSqlSafe(sql.as_str()))
        .bind(ctx.project_id)
        .bind(record.id)
        .bind(&TERMINAL_RUN_STATUSES[..])
        .bind(Utc::now() - Duration::minutes(RECENT_MINUTES))
        .fetch_one(&ctx.pool)
        .await
        .map_err(|error| {
            ActionFailure::Failed(format!(
                "the investigations of the {} could not be read: {error}",
                record.subject.info().noun
            ))
        })
}

pub(super) async fn execute(
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> Result<ActionResult, ActionFailure> {
    let (subject, id) = named_in(args)?;
    let info = subject.info();
    let named = Named::of(subject.read(ctx, id, &[]).await?);
    let label = named.label();
    if !named.record.may_be_changed(ctx).await? {
        return Err(ActionFailure::NotAuthorized(format!(
            "You do not have permission to change {label}, so you cannot start an AI investigation of it."
        )));
    }

    let in_progress = || {
        named.not_started(
            format!("An AI investigation is already queued or running for {label} — not starting another. Follow it with get_ai_investigation."),
            IN_PROGRESS,
        )
    };
    let (is_running, is_recent) = runs_of(&named.record, ctx).await?;
    if is_running {
        return Ok(in_progress());
    }
    if is_recent {
        return Ok(named.not_started(
            format!("A recent AI investigation already exists for {label} (started within the last {RECENT_MINUTES} minutes) — not starting a duplicate. Read it with get_ai_investigation."),
            "Recent investigation exists for {{subject}}",
        ));
    }
    let starter = InvestigationStarter {
        pool: &ctx.pool,
        project_llm: ctx.project_llm.as_deref(),
        server_products: None,
    };
    let run_id = match start_asked_for(&starter, ctx.project_id, subject.kind(), id).await {
        Ok(Some(run_id)) => run_id,
        Ok(None) => return Ok(in_progress()),
        Err(refusal) => {
            let told = if refusal == INVESTIGATION_NOT_QUEUED {
                format!("The investigation for {label} could not be enqueued — the project may have reached its daily AI limit, or the enqueue failed. Try again later.")
            } else {
                format!(
                    "The investigation for {label} could not be started: {}",
                    refusal.message
                )
            };
            return Ok(named.not_started(told, "Investigation not enqueued for {{subject}}"));
        }
    };
    Ok(answer(
        &[format!(
            "Queued AI investigation run {run_id} for {label}. It usually completes within a few minutes and posts a cited root-cause analysis to the {} timeline. Read the result with get_ai_investigation.",
            info.noun
        )],
        &[
            ("runId", json!(run_id.to_string())),
            ("subject", json!(label)),
            ("status", json!("Queued")),
        ],
        named.citation("AI investigation queued for {{subject}}"),
        Some(named.view()),
        ActionCard {
            title: "AI investigation queued",
            heading: named.heading(),
            kind: info.table,
            line: vec![LinePart::Sentence(Sentence::plain(
                "AI investigation queued",
            ))],
            facts: None,
            link: Some(named.view()),
            test_page: None,
        },
    ))
}
