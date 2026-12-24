//! OneUptime AI's investigation, graded when its incident or alert resolves (Node's
//! `InvestigationGrader`): one short model call compares the analysis the investigation posted
//! with the root cause people wrote, and keeps `Match`, `Partial` or `Mismatch` on the run
//! (`AIRun.autoGrade` and `autoGradeAt`), which the investigation's activity and the AI
//! reports read.
//!
//! - It is started off the resolve and never holds it up or fails it ([`grade_on_resolve`]).
//! - The root cause people wrote is the one written as the record was resolved, else the one a
//!   record a person declared holds. A root cause OneUptime wrote itself is never graded
//!   against: a monitor's criteria, or the line that said who opened the record
//!   ([`is_written_by_oneuptime`]). Graded against it, a right analysis reads as a miss.
//! - A run is graded once. A project with AI off, or past its own daily AI limit, is skipped
//!   quietly: that is a setting, not a failure.
//! - The grade uses the LLM provider the run's rule picked, on the provider's fast model.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::code_task::present::utf16_prefix;
use crate::governance::AI_INVESTIGATION_GRADING_FEATURE;
use crate::investigation_card::{posted_report_of, SubjectKind};
use crate::prompt_text::field;
use crate::service::{AiLogRequest, ProjectLlm};
use crate::LLMMessage;

/// How a monitor's root cause begins when its criteria opens an incident or an alert
/// (`MONITOR_ROOT_CAUSE_OPENING`, `MonitorCriteriaEvaluator`), trimmed.
pub const MONITOR_ROOT_CAUSE_OPENING: &str = "**Created because the following criteria was met**";

/// The most of the analysis the call is given (`MAX_ANALYSIS_CHARS`).
const MAX_ANALYSIS_CHARS: usize = 8_000;
/// The most of the root cause the call is given (`MAX_ROOT_CAUSE_CHARS`).
const MAX_ROOT_CAUSE_CHARS: usize = 2_000;
/// The grade is one token; the call is held to a few (`GRADING_MAX_TOKENS`).
pub const GRADING_MAX_TOKENS: u32 = 20;

/// A longer root cause is never one of the lines that said who opened the record
/// (`WhoOpenedItRootCause`'s `MAX_LINE_LENGTH`).
const MAX_WHO_OPENED_IT_LENGTH: usize = 1_000;
/// Each value of such a line: at most this long, on one line (`MAX_VALUE_LENGTH`).
const MAX_VALUE_LENGTH: usize = 500;

/// How an investigation reads against the root cause people wrote (`AIRunAutoGrade`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoGrade {
    /// It found the same root cause.
    Match,
    /// It found part of the cause, or a closely related one.
    Partial,
    /// It pointed somewhere else.
    Mismatch,
}

impl AutoGrade {
    /// Its name, as stored on the run.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Match => "Match",
            Self::Partial => "Partial",
            Self::Mismatch => "Mismatch",
        }
    }
}

/// The record that resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GradedSubject {
    /// An incident.
    Incident(Uuid),
    /// An alert.
    Alert(Uuid),
}

impl GradedSubject {
    const fn id(self) -> Uuid {
        match self {
            Self::Incident(id) | Self::Alert(id) => id,
        }
    }

    const fn kind(self) -> SubjectKind {
        match self {
            Self::Incident(_) => SubjectKind::Incident,
            Self::Alert(_) => SubjectKind::Alert,
        }
    }

    fn describe(self) -> String {
        match self {
            Self::Incident(id) => format!("incident {id}"),
            Self::Alert(id) => format!("alert {id}"),
        }
    }
}

/// What the grading call asks (`getGradingMessages`): the root cause people recorded, the
/// analysis to grade, and one token back.
pub fn grading_messages(root_cause: &str, analysis_markdown: &str) -> Vec<LLMMessage> {
    vec![
        LLMMessage::system(
            [
                "You grade an AI incident investigation against the root cause humans recorded when they resolved the incident.",
                "Respond with EXACTLY one token and nothing else:",
                "MATCH \u{2014} the investigation identified the same root cause.",
                "PARTIAL \u{2014} the investigation identified part of the cause, or a closely related cause.",
                "MISMATCH \u{2014} the investigation pointed somewhere else.",
            ]
            .join("\n"),
        ),
        LLMMessage::user(
            [
                "Human-recorded root cause:",
                "\"\"\"",
                &field(Some(root_cause), MAX_ROOT_CAUSE_CHARS, None),
                "\"\"\"",
                "",
                "AI investigation analysis:",
                "\"\"\"",
                utf16_prefix(analysis_markdown, MAX_ANALYSIS_CHARS),
                "\"\"\"",
                "",
                "One token only: MATCH, PARTIAL, or MISMATCH.",
            ]
            .join("\n"),
        ),
    ]
}

/// Whether a run is graded (`shouldGradeInvestigation`): one that was not graded yet, against
/// a root cause people wrote.
pub fn should_grade(already_graded: bool, root_cause: &str) -> bool {
    !already_graded && !root_cause.trim().is_empty() && !is_written_by_oneuptime(root_cause)
}

/// The root cause a record holds, when people wrote it (`getPeoplesRootCause`): a record a
/// person declared holds their words; one OneUptime opened holds what OneUptime wrote, `""`.
pub fn peoples_root_cause(root_cause: Option<&str>, created_by_user_id: Option<Uuid>) -> String {
    if created_by_user_id.is_none() {
        return String::new();
    }
    root_cause.unwrap_or_default().trim().to_string()
}

/// Whether OneUptime wrote a root cause, not people (`isWrittenByOneUptime`): what a monitor's
/// criteria wrote when it opened the record, or the line that said who opened it.
pub fn is_written_by_oneuptime(root_cause: &str) -> bool {
    let text = root_cause.trim();
    text.starts_with(MONITOR_ROOT_CAUSE_OPENING) || is_who_opened_it_root_cause(text)
}

/// The length JavaScript gives `text`.
fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Whether `text` is a person's link as `mdText` wrote it (`PERSON_LINK_PATTERN`): its text,
/// with `\` escaping one character, between brackets, then its address, without a space or a
/// bracket, between parentheses. Each part on one line and at most [`MAX_VALUE_LENGTH`] long.
fn is_person_link(text: &str) -> bool {
    let Some(rest) = text.strip_prefix('[') else {
        return false;
    };
    let mut characters = rest.char_indices();
    let mut units = 0;
    let mut address = None;
    while let Some((at, character)) = characters.next() {
        match character {
            '\\' => match characters.next() {
                Some((_, escaped)) if escaped != '\n' => units += 1 + escaped.len_utf16(),
                _ => return false,
            },
            ']' => {
                address = Some(&rest[at + 1..]);
                break;
            }
            '\n' => return false,
            _ => units += character.len_utf16(),
        }
        if units > MAX_VALUE_LENGTH {
            return false;
        }
    }
    let Some(address) = address.filter(|_| units > 0) else {
        return false;
    };
    let Some(address) = address
        .strip_prefix('(')
        .and_then(|address| address.strip_suffix(')'))
    else {
        return false;
    };
    !address.is_empty()
        && js_length(address) <= MAX_VALUE_LENGTH
        && !address
            .chars()
            .any(|character| matches!(character, '(' | ')') || character.is_whitespace())
}

/// Whether `text` is a Slack member's handle as Slack sent it (`HANDLE_PATTERN`).
fn is_handle(text: &str) -> bool {
    text.strip_prefix('@').is_some_and(|handle| {
        !handle.is_empty() && js_length(handle) <= MAX_VALUE_LENGTH && !handle.contains('\n')
    })
}

/// Whether a root cause is one of the lines OneUptime used to write to say who opened the
/// record, and nothing else (`isWhoOpenedItRootCause`, `WHO_OPENED_IT_NOTES`).
pub fn is_who_opened_it_root_cause(root_cause: &str) -> bool {
    let text = root_cause.trim();
    if text.is_empty() || js_length(text) > MAX_WHO_OPENED_IT_LENGTH {
        return false;
    }
    if matches!(
        text,
        "Incident created via Microsoft Teams" | "Incident created via the OneUptime AI copilot."
    ) {
        return true;
    }
    if let Some(user) = text
        .strip_prefix("Incident created by ")
        .or_else(|| text.strip_prefix("Alert created by "))
    {
        if is_person_link(user) {
            return true;
        }
    }
    text.strip_prefix("Incident created by ")
        .and_then(|rest| rest.strip_suffix(" on Slack."))
        .is_some_and(is_handle)
}

/// The grade a model's answer gives (`parseAutoGradeToken`): exactly one of the three tokens,
/// each a word of its own, so the MATCH inside MISMATCH is not counted. None, or more than one,
/// is no grade.
pub fn parse_auto_grade(response: &str) -> Option<AutoGrade> {
    let text = response.to_uppercase();
    let has_word = |word: &str| {
        text.match_indices(word).any(|(at, _)| {
            let before = text[..at].chars().next_back();
            let after = text[at + word.len()..].chars().next();
            !before.is_some_and(is_word_character) && !after.is_some_and(is_word_character)
        })
    };
    let found: Vec<AutoGrade> = [
        ("MISMATCH", AutoGrade::Mismatch),
        ("PARTIAL", AutoGrade::Partial),
        ("MATCH", AutoGrade::Match),
    ]
    .into_iter()
    .filter(|(word, _)| has_word(word))
    .map(|(_, grade)| grade)
    .collect();
    match found.as_slice() {
        [grade] => Some(*grade),
        _ => None,
    }
}

/// A character JavaScript's `\b` counts as part of a word.
fn is_word_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '_'
}

/// The latest completed investigation of a record.
struct GradedRun {
    id: Uuid,
    is_graded: bool,
    completed_at: Option<DateTime<Utc>>,
    llm_provider_id: Option<Uuid>,
}

async fn latest_completed_investigation(
    pool: &PgPool,
    subject: GradedSubject,
) -> Result<Option<GradedRun>, sqlx::Error> {
    let column = match subject {
        GradedSubject::Incident(_) => r#""triggeredByIncidentId""#,
        GradedSubject::Alert(_) => r#""triggeredByAlertId""#,
    };
    let sql = format!(
        r#"SELECT "_id", COALESCE(btrim("autoGrade"), '') <> '' AS "isGraded", "completedAt",
                  "llmProviderId"
             FROM "AIRun"
            WHERE {column} = $1 AND "runType" = 'Investigation' AND "status" = 'Completed'
              AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC
            LIMIT 1"#
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(subject.id())
        .fetch_optional(pool)
        .await?;
    row.map(|row| {
        Ok(GradedRun {
            id: row.try_get("_id")?,
            is_graded: row.try_get("isGraded")?,
            completed_at: row.try_get("completedAt")?,
            llm_provider_id: row.try_get("llmProviderId")?,
        })
    })
    .transpose()
}

/// The root cause the record holds, and who declared it.
async fn record_root_cause(
    pool: &PgPool,
    subject: GradedSubject,
) -> Result<Option<(Option<String>, Option<Uuid>)>, sqlx::Error> {
    let table = subject.kind().table();
    let sql = format!(
        r#"SELECT "rootCause", "createdByUserId" FROM "{table}"
            WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(subject.id())
        .fetch_optional(pool)
        .await?;
    row.map(|row| Ok((row.try_get("rootCause")?, row.try_get("createdByUserId")?)))
        .transpose()
}

/// Grades the investigation of `subject`, which just resolved, and keeps the grade on its run
/// (`gradeInvestigationOnResolve`). `written_root_cause` is the root cause written as it was
/// resolved, when one was saved. Never fails: what goes wrong is logged.
pub async fn grade_on_resolve(
    pool: &PgPool,
    llm: &dyn ProjectLlm,
    project_id: Uuid,
    subject: GradedSubject,
    written_root_cause: Option<&str>,
) -> Option<AutoGrade> {
    match grade(pool, llm, project_id, subject, written_root_cause).await {
        Ok(grade) => grade,
        Err(error) => {
            tracing::error!(
                %project_id,
                "AI grading: failed for {}: {error}",
                subject.describe()
            );
            None
        }
    }
}

/// [`grade_on_resolve`] off the resolve, so it never holds it up (fire and forget, as Node's
/// state timelines start it).
pub fn start_grading_on_resolve(
    pool: PgPool,
    llm: Arc<dyn ProjectLlm>,
    project_id: Uuid,
    subject: GradedSubject,
    written_root_cause: Option<String>,
) {
    ou_runtime::requests::spawn(async move {
        grade_on_resolve(
            &pool,
            llm.as_ref(),
            project_id,
            subject,
            written_root_cause.as_deref(),
        )
        .await;
    });
}

async fn grade(
    pool: &PgPool,
    llm: &dyn ProjectLlm,
    project_id: Uuid,
    subject: GradedSubject,
    written_root_cause: Option<&str>,
) -> Result<Option<AutoGrade>, String> {
    let described = subject.describe();
    // A project that switched AI off, or reached its own daily AI limit, is a setting, not a
    // failure: skipped, not logged as an error.
    if !llm.is_project_ai_enabled(project_id).await {
        tracing::debug!(%project_id, "AI grading: AI is disabled for the project, skipping.");
        return Ok(None);
    }
    if llm.reached_project_daily_limit(project_id).await {
        tracing::debug!(
            %project_id,
            "AI grading: the project has reached its own daily AI limit, skipping."
        );
        return Ok(None);
    }
    let Some(run) = latest_completed_investigation(pool, subject)
        .await
        .map_err(|error| error.to_string())?
    else {
        return Ok(None);
    };
    let written = written_root_cause.map(str::trim).unwrap_or_default();
    let root_cause = if written.is_empty() {
        match record_root_cause(pool, subject)
            .await
            .map_err(|error| error.to_string())?
        {
            Some((root_cause, created_by)) => peoples_root_cause(root_cause.as_deref(), created_by),
            None => String::new(),
        }
    } else {
        written.to_string()
    };
    if !should_grade(run.is_graded, &root_cause) {
        return Ok(None);
    }
    // The analysis this very run posted: a newer investigation, or a person's root cause, is
    // never graded as though it came from this one.
    let Some(analysis) =
        posted_report_of(pool, subject.kind(), subject.id(), run.id, run.completed_at)
            .await
            .map_err(|error| error.to_string())?
    else {
        tracing::debug!("AI grading: no posted analysis found for {described}, skipping.");
        return Ok(None);
    };
    // The grade is part of the investigation: the provider its rule picked, when one did.
    let provider = llm
        .decide_llm_provider(project_id, run.llm_provider_id)
        .await;
    let mut request = AiLogRequest::new(
        project_id,
        AI_INVESTIGATION_GRADING_FEATURE,
        grading_messages(&root_cause, &analysis),
    );
    match subject {
        GradedSubject::Incident(id) => request.incident_id = Some(id),
        GradedSubject::Alert(id) => request.alert_id = Some(id),
    }
    request.ai_run_id = Some(run.id);
    request.llm_provider_id = provider.llm_provider_id;
    // Grades are kept on the run; the prompt's start need not be.
    request.store_content_previews = false;
    request.use_fast_model = true;
    request.temperature = Some(0.0);
    request.max_tokens = Some(GRADING_MAX_TOKENS);
    let response = llm
        .execute_with_logging(request)
        .await
        .map_err(|error| error.to_string())?;
    let Some(grade) = parse_auto_grade(&response.content) else {
        tracing::warn!(
            "AI grading: unparseable grade response for {described} (run {}), no grade stored.",
            run.id
        );
        return Ok(None);
    };
    sqlx::query(
        r#"UPDATE "AIRun"
              SET "autoGrade" = $2, "autoGradeAt" = now(), "updatedAt" = now(),
                  "version" = "version" + 1
            WHERE "_id" = $1"#,
    )
    .bind(run.id)
    .bind(grade.as_str())
    .execute(pool)
    .await
    .map_err(|error| error.to_string())?;
    tracing::debug!(
        "AI grading: {described} investigation graded {}.",
        grade.as_str()
    );
    Ok(Some(grade))
}

#[cfg(test)]
#[path = "investigation_grading_tests.rs"]
mod pg_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grade_is_exactly_one_token_of_its_own() {
        assert_eq!(parse_auto_grade("MATCH"), Some(AutoGrade::Match));
        assert_eq!(parse_auto_grade(" partial."), Some(AutoGrade::Partial));
        assert_eq!(parse_auto_grade("Mismatch"), Some(AutoGrade::Mismatch));
        // The MATCH inside MISMATCH is not counted.
        assert_eq!(
            parse_auto_grade("I would say MISMATCH here"),
            Some(AutoGrade::Mismatch)
        );
        assert_eq!(parse_auto_grade("MATCH or PARTIAL"), None);
        assert_eq!(parse_auto_grade("MATCHED"), None);
        assert_eq!(parse_auto_grade(""), None);
    }

    #[test]
    fn only_a_root_cause_people_wrote_is_graded_against() {
        assert!(should_grade(false, "The pool ran out."));
        assert!(!should_grade(true, "The pool ran out."));
        assert!(!should_grade(false, "  "));
        assert!(!should_grade(
            false,
            "\n**Created because the following criteria was met**:\n\n**Criteria Name**: 503"
        ));
        assert!(!should_grade(
            false,
            "Incident created by [Maya Chen](https://oneuptime.example/dashboard/user/1)"
        ));
        let declared = Uuid::new_v4();
        assert_eq!(
            peoples_root_cause(Some(" Bad deploy "), Some(declared)),
            "Bad deploy"
        );
        assert_eq!(peoples_root_cause(Some("Bad deploy"), None), "");
    }

    #[test]
    fn the_lines_that_said_who_opened_a_record_are_known() {
        for line in [
            "Incident created by [Maya Chen](https://oneuptime.example/user/1)",
            "Alert created by [Maya \\] Chen](https://oneuptime.example/user/1)",
            "Incident created by @maya on Slack.",
            "Incident created via Microsoft Teams",
            "  Incident created via the OneUptime AI copilot.  ",
        ] {
            assert!(is_who_opened_it_root_cause(line), "{line}");
        }
        for line in [
            "Incident created by a bad deploy",
            "Incident created by [Maya](a b)",
            "Incident created by [](https://x)",
            "Incident created by @ on Slack.",
            "Incident created via Microsoft Teams, then the pool ran out",
            "Alert created by @maya on Slack.",
        ] {
            assert!(!is_who_opened_it_root_cause(line), "{line}");
        }
        let long = format!("Incident created by [{}](https://x)", "a".repeat(501));
        assert!(!is_who_opened_it_root_cause(&long));
    }

    #[test]
    fn the_call_asks_for_one_token_with_both_texts_bounded() {
        let messages = grading_messages("The pool ran out.", &"x".repeat(9_000));
        assert_eq!(messages.len(), 2);
        assert!(messages[0]
            .content
            .starts_with("You grade an AI incident investigation"));
        assert!(messages[1].content.starts_with(
            "Human-recorded root cause:\n\"\"\"\nThe pool ran out.\n\"\"\"\n\nAI investigation analysis:\n\"\"\"\n"
        ));
        assert!(messages[1]
            .content
            .ends_with("\"\"\"\n\nOne token only: MATCH, PARTIAL, or MISMATCH."));
        assert_eq!(messages[1].content.matches('x').count(), 8_000);
    }
}
