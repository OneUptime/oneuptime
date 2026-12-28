//! OneUptime AI's investigation of one incident or alert: the runs that investigated it, the
//! latest first, and the root cause analysis the latest finished one posted to its timeline
//! (`Common/Server/Utils/AI/Toolbox/AIMetaTools.ts`, `GetAIInvestigationTool`).
//!
//! As in Node, the incident or the alert is read first as the caller reads it, its privacy
//! included: one they do not see is not found, and nothing of it is read. Its runs are then read
//! as OneUptime, in the caller's project alone: an investigation run names no person, so the
//! caller's own AI runs filter would hide every one, and what is read of it is what the
//! investigation posted to the record's timeline, which the caller reads.

use ou_ai::investigation_card::{investigation_wait, posted_report_of, SubjectKind};
use ou_ai::read_widgets::{Column, ReadWidget};
use ou_ai::setup_actions::words::{list, text as said_as_written, PluralTemplate, Sentence};
use ou_db_pg::{InteractionProps, PgRow};
use ou_sandbox::js::value::number_to_js_string;
use serde_json::{json, Value};
use uuid::Uuid;

use super::args::{iso, Args};
use super::citation::CitationTarget;
use super::error::ToolError;
use super::read::{moment, moment_text, object, pg_table, plain, text, Reader};
use super::serialize::{serialize_rows, serialize_text, Row, Serialized, HIDE_ALL};
use super::shown::{cells_with, counted, named};
use super::ToolOutput;
use crate::caller::js_trim;

/// How many runs one call reads at most (`MAX_INVESTIGATION_RUNS_RETURNED`).
const MAX_RUNS: u32 = 5;

/// What is said when the arguments name no record, or two.
const NOT_ONE_SUBJECT: &str = "Error: pass exactly one of incidentId or alertId \u{2014} an investigation belongs to a single incident OR a single alert.";

const RUNS: PluralTemplate = PluralTemplate {
    one: "{{count}} run",
    other: "{{count}} runs",
};

/// What the Dashboard calls a run's status (`AI_READ_AI_RUN_STATUSES`).
const RUN_STATUSES: [(&str, &str); 8] = [
    ("Queued", "Queued"),
    ("Running", "Running"),
    ("WaitingForApproval", "Waiting for approval"),
    ("Completed", "Completed"),
    ("NoFixFound", "No fix found"),
    ("Error", "Failed"),
    ("Cancelled", "Cancelled"),
    ("Stale", "Timed out"),
];

/// The incident or the alert an investigation is of, as the caller reads it
/// (`AIInvestigationSubject`).
struct Subject {
    kind: SubjectKind,
    id: Uuid,
    /// `#12`, or its id when it has no number.
    reference: String,
}

impl Subject {
    /// `Incident #12`: how a citation names it (`AI_READ_CITATIONS.incident`).
    fn name(&self) -> Sentence {
        let reference = said_as_written(&self.reference);
        match self.kind {
            SubjectKind::Incident => {
                Sentence::of("Incident {{incident}}", vec![("incident", reference)])
            }
            SubjectKind::Alert => Sentence::of("Alert {{alert}}", vec![("alert", reference)]),
        }
    }

    /// The runs that investigated it, in the table under an answer.
    fn table(&self, rows: &[Row]) -> ReadWidget {
        let reference = said_as_written(&self.reference);
        let title = match self.kind {
            SubjectKind::Incident => Sentence::of(
                "AI investigations — Incident {{incident}}",
                vec![("incident", reference)],
            ),
            SubjectKind::Alert => Sentence::of(
                "AI investigations — Alert {{alert}}",
                vec![("alert", reference)],
            ),
        };
        let columns = [
            Column::text("status", "Status"),
            Column::text("analysisTldr", "TL;DR"),
            Column::date("startedAt", "Started"),
            Column::date("completedAt", "Completed"),
        ];
        let cells = cells_with(rows, &columns, |key, value| match key {
            "status" => named(value, &RUN_STATUSES),
            _ => value.into(),
        });
        ReadWidget::table(&title, &columns, cells)
    }

    /// The dashboard's page of the record.
    fn page(&self) -> CitationTarget {
        match self.kind {
            SubjectKind::Incident => {
                CitationTarget::page("IncidentView").with("incidentId", self.id.to_string())
            }
            SubjectKind::Alert => {
                CitationTarget::page("AlertView").with("alertId", self.id.to_string())
            }
        }
    }
}

/// What a tool says when it read nothing, in `label`'s words.
fn said(text: impl Into<String>, label: Sentence, target: Option<CitationTarget>) -> ToolOutput {
    let nothing = Serialized {
        text: text.into(),
        row_count: 0,
        redaction_count: 0,
        is_truncated: false,
    };
    ToolOutput::of(nothing, label, target)
}

/// `get_ai_investigation`: the latest runs that investigated one incident or alert, what state
/// the latest is in, and the analysis the latest finished one posted.
pub(super) async fn get_ai_investigation(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let (kind, key, noun, asked) = match (args.string("incidentId"), args.string("alertId")) {
        (Some(id), None) => (SubjectKind::Incident, "incidentId", "incident", id),
        (None, Some(id)) => (SubjectKind::Alert, "alertId", "alert", id),
        _ => {
            return Ok(said(
                NOT_ONE_SUBJECT,
                Sentence::plain("AI investigation (invalid arguments)"),
                None,
            ))
        }
    };
    let id = Uuid::parse_str(asked).map_err(|_| {
        ToolError::bad_data(format!(
            "{key} \"{asked}\" is not a valid ID: it is a UUID like \"550e8400-e29b-41d4-a716-446655440000\"."
        ))
    })?;
    let Some(subject) = subject(read, kind, id).await? else {
        return Ok(said(
            format!("Error: {noun} not found (or you do not have access to it)."),
            Sentence::plain("AI investigation (subject not found)"),
            None,
        ));
    };

    let runs = runs(read, &subject).await?;
    let Some(latest) = runs.first() else {
        return Ok(said(
            no_run_words(read, &subject).await,
            Sentence::of(
                "AI investigation for {{subject}} (none found)",
                vec![("subject", list(vec![subject.name()]))],
            ),
            Some(subject.page()),
        ));
    };

    // The analysis is what the latest finished run posted to the record's timeline
    // (`PostedRootCause.getForInvestigation`), its single reader.
    let completed = runs
        .iter()
        .find(|run| text(run, "status").as_deref() == Some("Completed"));
    let mut posted: Option<(String, String)> = None;
    if let Some(run) = completed {
        if let Some(run_id) = text(run, "_id").and_then(|id| Uuid::parse_str(&id).ok()) {
            let pool = read.service.primary_pool().ok_or_else(|| {
                ToolError::bad_data("This server has no database to read. Nothing was read.")
            })?;
            let completed_at = plain(run, "completedAt").and_then(moment);
            posted = posted_report_of(pool, subject.kind, subject.id, run_id, completed_at)
                .await
                .map_err(|error| ToolError::bad_data(error.to_string()))?
                .map(|analysis| (run_id.to_string(), analysis));
        }
    }

    let rows: Vec<Row> = runs.iter().map(run_row).collect();
    let mut note = status_note(latest, posted.is_some());
    // An inconclusive analysis is posted to the timeline alone, with no loud notification: the
    // agent is told so, so it repeats the uncertainty rather than the hypothesis as fact.
    let tldr = completed
        .and_then(|run| text(run, "analysisTldr"))
        .unwrap_or_default();
    let analysis = posted
        .as_ref()
        .map_or("", |(_, analysis)| analysis.as_str());
    if is_inconclusive(&format!("{tldr}\n{analysis}")) {
        note.push_str(" NOTE: the investigation reported the evidence was INCONCLUSIVE \u{2014} it was posted in quiet mode (timeline only, no loud workspace notification). Be honest about that uncertainty.");
    }

    let serialized_runs = serialize_rows(&rows, HIDE_ALL);
    let mut parts = vec![note, serialized_runs.text];
    let mut redaction_count = serialized_runs.redaction_count;
    let mut is_truncated = serialized_runs.is_truncated;
    if let Some((run_id, analysis)) = &posted {
        let serialized = serialize_text(analysis, 1);
        redaction_count += serialized.redaction_count;
        is_truncated |= serialized.is_truncated;
        parts.push(format!(
            "--- Posted root cause analysis (run {run_id}) ---\n{}",
            serialized.text
        ));
    }
    let count = serialized_runs.row_count;
    let answer = Serialized {
        text: parts.join("\n\n"),
        row_count: count,
        redaction_count,
        is_truncated,
    };
    let label = Sentence::of(
        "AI investigation for {{subject}} ({{runs}})",
        vec![
            ("subject", list(vec![subject.name()])),
            ("runs", counted(RUNS, count)),
        ],
    );
    Ok(ToolOutput::of(answer, label, subject.page()).showing(Some(subject.table(&rows))))
}

/// The incident or the alert `id`, as the caller reads it (`fetchInvestigationSubject`); none
/// when they do not see it.
async fn subject(
    read: Reader<'_>,
    kind: SubjectKind,
    id: Uuid,
) -> Result<Option<Subject>, ToolError> {
    let (table, number_key) = match kind {
        SubjectKind::Incident => ("Incident", "incidentNumber"),
        SubjectKind::Alert => ("Alert", "alertNumber"),
    };
    let found = read
        .service
        .find_one_by_id(
            pg_table(table)?,
            id,
            Some(&object(json!({ "_id": true, number_key: true }))),
            &read.caller.props,
        )
        .await?;
    Ok(found.map(|record| {
        // A number of 0 is no number, as in Node.
        let number = plain(&record, number_key)
            .and_then(Value::as_f64)
            .filter(|number| *number != 0.0);
        let reference = match number {
            Some(number) => format!("#{}", number_to_js_string(number)),
            None => id.to_string(),
        };
        Subject {
            kind,
            id,
            reference,
        }
    }))
}

/// The latest runs that investigated `subject`, the newest first, read as OneUptime in the
/// caller's project (`buildSubjectRunQuery`).
async fn runs(read: Reader<'_>, subject: &Subject) -> Result<Vec<PgRow>, ToolError> {
    let subject_column = match subject.kind {
        SubjectKind::Incident => "triggeredByIncidentId",
        SubjectKind::Alert => "triggeredByAlertId",
    };
    let found = read
        .service
        .find_by(
            pg_table("AIRun")?,
            object(json!({
                "projectId": read.project_id(),
                "runType": "Investigation",
                subject_column: subject.id.to_string(),
            })),
            Some(&object(json!({
                "_id": true,
                "status": true,
                "analysisTldr": true,
                "codeFixRecommendation": true,
                "humanVerdict": true,
                "autoGrade": true,
                "createdAt": true,
                "startedAt": true,
                "completedAt": true,
                "attemptCount": true,
                "errorMessage": true,
            }))),
            Some(&object(json!({ "createdAt": "DESC" }))),
            0,
            MAX_RUNS,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found.rows)
}

/// A run as the agent reads it.
fn run_row(run: &PgRow) -> Row {
    let value = |key: &str| plain(run, key).cloned().unwrap_or(Value::Null);
    vec![
        ("runId", value("_id")),
        ("status", value("status")),
        ("queuedAt", moment_text(run, "createdAt")),
        ("startedAt", moment_text(run, "startedAt")),
        ("completedAt", moment_text(run, "completedAt")),
        ("attemptCount", value("attemptCount")),
        ("analysisTldr", value("analysisTldr")),
        ("codeFixRecommendation", value("codeFixRecommendation")),
        ("humanVerdict", value("humanVerdict")),
        ("autoGrade", value("autoGrade")),
        ("errorMessage", value("errorMessage")),
    ]
}

/// What state the latest run is in, plainly.
fn status_note(latest: &PgRow, has_analysis: bool) -> String {
    let status = text(latest, "status");
    match status.as_deref() {
        Some("Queued") => "The latest investigation is still QUEUED \u{2014} no worker has claimed it yet. Check again shortly with get_ai_investigation.".to_owned(),
        Some("Running" | "WaitingForApproval") => "The latest investigation is still RUNNING \u{2014} its analysis has not been posted yet. Check again in a minute or two.".to_owned(),
        Some("Completed") if has_analysis => "The latest investigation COMPLETED and posted the root cause analysis below. Use and cite it instead of re-deriving the analysis from raw telemetry (verify against current telemetry only where the user asks you to).".to_owned(),
        Some("Completed") => "The latest investigation COMPLETED, but no posted analysis could be found on the timeline.".to_owned(),
        // Error, Cancelled, Stale: the run's error message says why.
        other => {
            let error = text(latest, "errorMessage").unwrap_or_default();
            js_trim(&format!(
                "The latest investigation did NOT produce an analysis (status: {}). {error}",
                other.unwrap_or("null")
            ))
            .to_owned()
        }
    }
}

/// Whether an analysis says its evidence was inconclusive (`/inconclusive/i`).
fn is_inconclusive(text: &str) -> bool {
    text.to_ascii_lowercase().contains("inconclusive")
}

/// What is said of a record no run investigated: until when an investigation rule makes OneUptime
/// AI wait, or why it may not have started.
async fn no_run_words(read: Reader<'_>, subject: &Subject) -> String {
    let waiting = match (
        read.service.primary_pool(),
        Uuid::parse_str(read.project_id()),
    ) {
        (Some(pool), Ok(project)) => investigation_wait(pool, subject.kind, project, subject.id)
            .await
            .unwrap_or_else(|error| {
                tracing::error!(%error, "AI: could not read whether an investigation waits");
                None
            }),
        _ => None,
    };
    match waiting {
        Some(wait) => format!(
            "No AI investigation has started for {} yet: an AI rule makes OneUptime AI wait {} {} after it was created, and investigate it at {} only if it is still open then. If the user wants the investigation now, offer to start it with start_investigation, which starts it at once.",
            subject.name().english(),
            wait.wait_minutes,
            if wait.wait_minutes == 1 { "minute" } else { "minutes" },
            iso(wait.wait_until),
        ),
        None => format!(
            "No AI investigation runs exist for {}. The automatic gates may have skipped it (severity floor, dedupe window, the project's automatic-investigation setting being off, or the daily AI budget). You can offer to start one with start_investigation.",
            subject.name().english()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(fields: Value) -> PgRow {
        fields.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn the_latest_runs_state_is_said_plainly() {
        let note = |fields: Value, has_analysis: bool| status_note(&run(fields), has_analysis);
        assert!(note(json!({ "status": "Queued" }), false).starts_with(
            "The latest investigation is still QUEUED \u{2014} no worker has claimed it yet."
        ));
        for status in ["Running", "WaitingForApproval"] {
            assert!(note(json!({ "status": status }), false)
                .starts_with("The latest investigation is still RUNNING"));
        }
        assert!(note(json!({ "status": "Completed" }), true).starts_with(
            "The latest investigation COMPLETED and posted the root cause analysis below."
        ));
        assert_eq!(
            note(json!({ "status": "Completed" }), false),
            "The latest investigation COMPLETED, but no posted analysis could be found on the timeline."
        );
        // Error, Cancelled, Stale: why, when the run says; the sentence trimmed as JavaScript
        // trims it.
        assert_eq!(
            note(
                json!({ "status": "Error", "errorMessage": "The model did not answer\n" }),
                false
            ),
            "The latest investigation did NOT produce an analysis (status: Error). The model did not answer"
        );
        assert_eq!(
            note(json!({ "status": "Cancelled", "errorMessage": "" }), false),
            "The latest investigation did NOT produce an analysis (status: Cancelled)."
        );
    }

    #[test]
    fn inconclusive_is_read_in_any_case_of_its_ascii_letters() {
        assert!(is_inconclusive("The evidence was INCONCLUSIVE."));
        assert!(is_inconclusive("tl;dr\nInconclusive: two causes fit"));
        assert!(!is_inconclusive("The evidence was conclusive."));
        // `/inconclusive/i` folds no letter outside ASCII onto one inside it.
        assert!(!is_inconclusive("\u{131}nconclusive"));
    }
}
