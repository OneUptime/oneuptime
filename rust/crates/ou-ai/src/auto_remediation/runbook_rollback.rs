//! The runbook that undoes another's fix when that fix did not help (the runbook half of Node's
//! `Types/AutoRemediation/CompensatingAction.ts`, and
//! `RemediationVerifier.executeRunbookCompensatingRollback`).
//!
//! A fix names it in its track record, or its run in what started it
//! (`compensatingRollback.rollbackRunbookId`). It is started once: the fix is claimed for it by
//! one conditional UPDATE, so of two sweeps only one starts it. It is never the runbook it
//! undoes, never another project's, and nothing starts with OneUptime AI turned off. What came
//! of it is kept on the fix, and told on the feed of its incident or alert.

use chrono::{DateTime, Utc};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::{GREEN_500, RED_500};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::feed::{say, FixNote};
use super::runbook_start::{start_runbook, RunbookStart, StartRefusal, StartedRunbook};
use super::suggestion::{Suggestion, VerificationStatus};
use super::{iso_time, RemediationServices};
use crate::redaction::ToolResultSerializer;
use crate::toolbox::AI_COMMANDS_OFF_ENQUEUE_MESSAGE;

/// The most of why a rollback did not run that is kept and told.
const MAX_ERROR_CHARS: usize = 2000;
/// The most of the inputs the rollback runbook is given, as JSON.
const MAX_INPUT_BYTES: usize = 32 * 1024;

stored_names! {
    /// How undoing a fix stands (`CompensatingRollbackStatus`).
    pub enum RollbackRunStatus {
        /// Nothing was undone yet.
        NotAttempted = "NotAttempted",
        /// It is being undone.
        Running = "Running",
        /// It was undone; for a runbook, its undo was started.
        Succeeded = "Succeeded",
        /// Part of it was undone.
        PartialFailure = "PartialFailure",
        /// It was not undone.
        Failed = "Failed",
    }
}

/// The runbook a fix is undone with, and how that went (`RunbookRollbackConfig`).
#[derive(Debug, Clone, PartialEq)]
struct RollbackRunbook {
    runbook_id: String,
    inputs: Option<Map<String, Value>>,
    status: Option<RollbackRunStatus>,
    execution_id: Option<String>,
    rolled_back_at: Option<String>,
    error: Option<String>,
}

impl RollbackRunbook {
    /// The rollback `value` names, under `compensatingRollback`, under `rollback`, or itself
    /// (`parseRunbookRollbackConfig`).
    fn parse(value: Option<&Value>) -> Option<Self> {
        let value = value?.as_object()?;
        let config = ["compensatingRollback", "rollback"]
            .into_iter()
            .find_map(|key| value.get(key).and_then(Value::as_object))
            .unwrap_or(value);
        let text = |key: &str| {
            config
                .get(key)
                .and_then(Value::as_str)
                .map(js::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        Some(Self {
            runbook_id: text("rollbackRunbookId")?,
            inputs: config
                .get("rollbackInputOverrides")
                .and_then(Value::as_object)
                .filter(|inputs| !inputs.is_empty())
                .filter(|inputs| {
                    serde_json::to_string(inputs).is_ok_and(|json| json.len() <= MAX_INPUT_BYTES)
                })
                .cloned(),
            status: text("rollbackStatus")
                .and_then(|status| RollbackRunStatus::from_value(&status)),
            execution_id: text("rollbackExecutionId"),
            rolled_back_at: text("rolledBackAt"),
            error: text("rollbackError"),
        })
    }

    /// `track_record` with this rollback in it, as the fix keeps it
    /// (`mergeRunbookRollbackIntoTrackRecord`).
    fn kept_in(&self, track_record: Option<&Value>) -> Value {
        let mut kept: Map<String, Value> = track_record
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        // Kept once, where it is read from.
        kept.remove("rollbackRunbookId");
        kept.remove("rollbackInputOverrides");
        let fields = [
            ("rollbackRunbookId", Some(json!(self.runbook_id))),
            (
                "rollbackInputOverrides",
                self.inputs.clone().map(Value::Object),
            ),
            (
                "rollbackStatus",
                self.status.map(|status| json!(status.as_str())),
            ),
            (
                "rollbackExecutionId",
                self.execution_id.as_ref().map(|id| json!(id)),
            ),
            (
                "rolledBackAt",
                self.rolled_back_at.as_ref().map(|at| json!(at)),
            ),
            (
                "rollbackError",
                self.error.as_ref().map(|error| json!(error)),
            ),
        ];
        let config: Map<String, Value> = fields
            .into_iter()
            .filter_map(|(key, value)| Some((key.to_string(), value?)))
            .collect();
        kept.insert("compensatingRollback".to_string(), Value::Object(config));
        Value::Object(kept)
    }

    /// The same, that failed at `now` for `reason`.
    fn failed(&self, reason: &str, now: DateTime<Utc>) -> Self {
        Self {
            status: Some(RollbackRunStatus::Failed),
            rolled_back_at: Some(iso_time(now)),
            error: Some(reason.to_string()),
            ..self.clone()
        }
    }

    /// The runbook to start, or why it must not be: it is no id, or the very runbook it undoes
    /// (`validateRunbookRollbackTarget`).
    fn target(&self, undone: Option<Uuid>) -> Result<Uuid, String> {
        let target = Uuid::try_parse(&self.runbook_id)
            .ok()
            .filter(|_| js::length(&self.runbook_id) == uuid::fmt::Hyphenated::LENGTH)
            .ok_or_else(|| {
                format!(
                    "Configured rollback runbook ID \"{}\" is not a valid UUID.",
                    self.runbook_id
                )
            })?;
        if undone == Some(target) {
            return Err("Configured rollback runbook ID matches the remediation runbook itself; self-rollback cycle rejected.".to_string());
        }
        Ok(target)
    }
}

/// The run of a fix's runbook, as undoing it asks about it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ForwardRun {
    /// Which runbook ran.
    pub runbook_id: Option<Uuid>,
    /// What started it.
    pub trigger_details: Option<Value>,
}

/// Starts the runbook that undoes `suggestion`, whose run `run` tells, where one is named:
/// what came of it, in a sentence for the fix's verification note. None when there is none to
/// start, or somebody else started it.
pub async fn roll_back_runbook(
    services: &RemediationServices,
    suggestion: &Suggestion,
    run: Option<&ForwardRun>,
    now: DateTime<Utc>,
) -> Option<String> {
    let rollback = RollbackRunbook::parse(suggestion.runbook_track_record.as_ref())
        .or_else(|| RollbackRunbook::parse(run.and_then(|run| run.trigger_details.as_ref())))?;
    if rollback
        .status
        .is_some_and(|status| status != RollbackRunStatus::NotAttempted)
    {
        return None;
    }
    match start_rollback(services, suggestion, &rollback, run, now).await {
        Ok(told) => told,
        Err(error) => {
            let reason = kept_reason(&error.to_string());
            tracing::error!(
                suggestion_id = %suggestion.id,
                project_id = %suggestion.project_id,
                %error,
                "the runbook that undoes a fix was not started"
            );
            keep(services, suggestion, &rollback.failed(&reason, now)).await;
            tell(services, suggestion, "failed", &reason).await;
            Some(format!("Runbook rollback failed: {reason}"))
        }
    }
}

async fn start_rollback(
    services: &RemediationServices,
    suggestion: &Suggestion,
    rollback: &RollbackRunbook,
    run: Option<&ForwardRun>,
    now: DateTime<Utc>,
) -> Result<Option<String>, sqlx::Error> {
    let undone = suggestion
        .runbook_id
        .or_else(|| run.and_then(|run| run.runbook_id));
    let target = match rollback.target(undone) {
        Ok(target) => target,
        Err(reason) => {
            let reason = kept_reason(&reason);
            if !claim(services, suggestion, &rollback.failed(&reason, now)).await? {
                return Ok(None);
            }
            tell(services, suggestion, "rejected", &reason).await;
            return Ok(Some(format!("Runbook rollback rejected: {reason}")));
        }
    };
    let running = RollbackRunbook {
        runbook_id: target.to_string(),
        status: Some(RollbackRunStatus::Running),
        ..rollback.clone()
    };
    if !claim(services, suggestion, &running).await? {
        return Ok(None);
    }
    // Asked again here: AI turned off since the fix ran starts nothing more.
    if let Some(reason) = ai_is_off(&services.pool, suggestion.project_id).await {
        let reason = kept_reason(&reason);
        keep(services, suggestion, &running.failed(&reason, now)).await;
        tell(services, suggestion, "did not run", &reason).await;
        return Ok(Some(format!("Runbook rollback did not run: {reason}")));
    }
    match start(services, suggestion, target, &running, undone, now).await? {
        Ok(StartedRunbook { execution_id, name }) => {
            let done = RollbackRunbook {
                status: Some(RollbackRunStatus::Succeeded),
                execution_id: Some(execution_id.to_string()),
                rolled_back_at: Some(iso_time(now)),
                error: None,
                ..running
            };
            keep(services, suggestion, &done).await;
            let undone = suggestion
                .runbook_name_snapshot
                .as_deref()
                .filter(|name| !name.is_empty())
                .unwrap_or("Runbook");
            let markdown = FeedMarkdown::template(
                &[
                    "↩️ **Auto-remediation runbook rollback started** — started rollback runbook \"",
                    "\" after \"",
                    "\" failed verification. Escalation continues as normal.",
                ],
                &[MarkdownArg::Text(&name), MarkdownArg::Text(undone)],
            );
            say(
                services,
                suggestion,
                FixNote::told(markdown.into_string()).in_color(GREEN_500),
            )
            .await;
            Ok(Some(format!(
                "Compensating rollback started runbook \"{name}\"."
            )))
        }
        Err(refusal) => {
            let reason = kept_reason(describe(refusal));
            let failed = RollbackRunbook {
                execution_id: refusal.execution_id().map(|id| id.to_string()),
                ..running.failed(&reason, now)
            };
            keep(services, suggestion, &failed).await;
            tell(services, suggestion, "failed", &reason).await;
            Ok(Some(format!("Runbook rollback failed: {reason}")))
        }
    }
}

/// Why `refusal` left the fix as it is, in a sentence (`describeRunbookRollbackRefusal`).
fn describe(refusal: StartRefusal) -> &'static str {
    match refusal {
        StartRefusal::ProjectBlocked => {
            "This project has been blocked. Please contact your administrator."
        }
        StartRefusal::NotFound => "The configured rollback runbook was not found in this project.",
        StartRefusal::TurnedOff => "The configured rollback runbook is disabled.",
        StartRefusal::NoSteps => "The configured rollback runbook has no steps.",
        StartRefusal::ProductSwitchedOff => "Runbooks are currently switched off on this server.",
        StartRefusal::NotQueued => "The rollback runbook execution could not be queued.",
    }
}

/// Starts the runbook `target` of the fix's project for its incident or alert: its run and its
/// name, or why it did not start.
async fn start(
    services: &RemediationServices,
    suggestion: &Suggestion,
    target: Uuid,
    rollback: &RollbackRunbook,
    undone: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<Result<StartedRunbook, StartRefusal>, sqlx::Error> {
    // Nothing here names a rollback: a run that undoes a fix is never undone by another.
    let mut trigger_details = Map::new();
    trigger_details.insert(
        "compensatingRollbackForSuggestionId".to_string(),
        json!(suggestion.id),
    );
    if let Some(undone) = undone {
        trigger_details.insert("originalRunbookId".to_string(), json!(undone));
    }
    if let Some(execution) = suggestion.runbook_execution_id {
        trigger_details.insert("originalRunbookExecutionId".to_string(), json!(execution));
    }
    start_runbook(
        &services.pool,
        services.server_products.as_ref(),
        RunbookStart {
            project_id: suggestion.project_id,
            runbook_id: target,
            incident_id: suggestion.incident_id,
            alert_id: suggestion.alert_id,
            trigger_type: "AutoRemediation",
            trigger_details,
            triggered_by_user_id: None,
            inputs: rollback.inputs.clone().unwrap_or_default(),
            records: Some(&services.db),
        },
        now,
    )
    .await
}

/// Why nothing may be sent for the project any more: OneUptime AI is off, or nobody can tell
/// (`AiCommandKillSwitch.isAiOff`, failing closed).
async fn ai_is_off(pool: &PgPool, project_id: Uuid) -> Option<String> {
    let is_on: Result<Option<bool>, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT COALESCE("enableAi", TRUE) FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await;
    match is_on {
        Ok(Some(true)) => None,
        Ok(_) => Some(AI_COMMANDS_OFF_ENQUEUE_MESSAGE.to_string()),
        Err(error) => {
            tracing::error!(%project_id, %error, "Enable AI could not be read; starting no rollback");
            Some("OneUptime could not confirm that OneUptime AI is enabled for this project, so the rollback runbook was not started.".to_string())
        }
    }
}

/// Claims the fix for this rollback, keeping `rollback` on it: whether this call did. Somebody
/// else did when its verification no longer says it failed, or a rollback was already claimed
/// (`attemptRunbookCompensatingRollbackClaim`).
async fn claim(
    services: &RemediationServices,
    suggestion: &Suggestion,
    rollback: &RollbackRunbook,
) -> Result<bool, sqlx::Error> {
    let claimed = sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion"
           SET "runbookTrackRecord" = $2, "updatedAt" = now(), "version" = "version" + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL AND "verificationStatus" = $3
             AND COALESCE("runbookTrackRecord" -> 'compensatingRollback' ->> 'rollbackStatus', $4) = $4"#,
    )
    .bind(suggestion.id)
    .bind(rollback.kept_in(suggestion.runbook_track_record.as_ref()))
    .bind(VerificationStatus::Failed.as_str())
    .bind(RollbackRunStatus::NotAttempted.as_str())
    .execute(&services.pool)
    .await?;
    Ok(claimed.rows_affected() > 0)
}

/// Keeps how the rollback went on the fix (`persistRunbookRollbackState`): one that cannot be
/// written is logged, and the rollback stays as it went.
async fn keep(services: &RemediationServices, suggestion: &Suggestion, rollback: &RollbackRunbook) {
    let kept = sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion"
           SET "runbookTrackRecord" = $2, "updatedAt" = now(), "version" = "version" + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(suggestion.id)
    .bind(rollback.kept_in(suggestion.runbook_track_record.as_ref()))
    .execute(&services.pool)
    .await;
    if let Err(error) = kept {
        tracing::error!(
            suggestion_id = %suggestion.id,
            %error,
            "how a fix's rollback went was not kept"
        );
    }
}

/// Says on the feed, and in the channels, that the rollback `went` (rejected, did not run,
/// failed), and why: a person may have to look.
async fn tell(services: &RemediationServices, suggestion: &Suggestion, went: &str, reason: &str) {
    let markdown = FeedMarkdown::template(
        &[
            "⚠️ **Auto-remediation runbook rollback ",
            "** — ",
            " Manual intervention may be needed.",
        ],
        &[MarkdownArg::Text(went), MarkdownArg::Text(reason)],
    );
    say(
        services,
        suggestion,
        FixNote::told(markdown.into_string()).in_color(RED_500),
    )
    .await;
}

/// `reason`, with no secret in it, as much of it as is kept.
fn kept_reason(reason: &str) -> String {
    js::slice(&ToolResultSerializer::redact(reason).text, MAX_ERROR_CHARS).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROLLBACK: &str = "0d2c1f6a-0000-4000-8000-00000000000a";

    #[test]
    fn a_rollback_is_read_from_where_it_was_named() {
        let named = json!({ "rollbackRunbookId": ROLLBACK });
        for value in [
            json!({ "compensatingRollback": named.clone() }),
            json!({ "rollback": named.clone(), "other": 1 }),
            named,
        ] {
            let rollback = RollbackRunbook::parse(Some(&value));
            assert_eq!(
                rollback.map(|rollback| rollback.runbook_id),
                Some(ROLLBACK.to_string()),
                "{value}"
            );
        }
        for value in [
            json!(null),
            json!([]),
            json!({}),
            json!({ "rollbackRunbookId": " " }),
        ] {
            assert_eq!(RollbackRunbook::parse(Some(&value)), None, "{value}");
        }
    }

    #[test]
    fn what_the_fix_knew_of_its_runbook_is_kept_beside_its_rollback() {
        let track_record = json!({ "runs": 4, "rollbackRunbookId": ROLLBACK });
        let kept = RollbackRunbook::parse(Some(&track_record)).map(|rollback| {
            RollbackRunbook {
                status: Some(RollbackRunStatus::Running),
                ..rollback
            }
            .kept_in(Some(&track_record))
        });
        assert_eq!(
            kept,
            Some(json!({
                "runs": 4,
                "compensatingRollback": {
                    "rollbackRunbookId": ROLLBACK,
                    "rollbackStatus": "Running"
                }
            }))
        );
    }

    #[test]
    fn a_runbook_is_never_undone_by_itself() {
        let rollback = |id: &str| {
            RollbackRunbook::parse(Some(&json!({ "rollbackRunbookId": id })))
                .map(|rollback| rollback.target(Uuid::try_parse(ROLLBACK).ok()))
        };
        assert!(rollback(&ROLLBACK.to_uppercase())
            .is_some_and(|target| target
                .is_err_and(|reason| reason.contains("self-rollback cycle rejected"))));
        assert!(rollback("restart-it")
            .is_some_and(|target| target.is_err_and(|reason| reason
                == "Configured rollback runbook ID \"restart-it\" is not a valid UUID.")));
        assert!(
            rollback("0d2c1f6a-0000-4000-8000-00000000000b").is_some_and(|target| target.is_ok())
        );
    }
}
