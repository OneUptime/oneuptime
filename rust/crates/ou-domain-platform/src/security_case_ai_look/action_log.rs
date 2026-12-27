//! OneUptime AI's log of a case it works (`SecurityCaseAiAction`): what it did, asked of a person
//! and left to one, each a row. A row is written before what it says is started, so a look that
//! was cut short reads how it went instead of starting it again. What the engine carries out, and
//! what a person decides there, is read back from the engine's runs ([`CaseLog::settle`]).

use super::limits::{ActionKind, ActionReason, ActionStatus, Mode, StoredWord};
use super::planner::{Intent, LogRow};
use super::track_record::TrackRecord;
use crate::security_case_ai_hold::EVENT_AI_RESPONSE;
use crate::security_case_step_checks::response_plan::ResponseStep;
use crate::security_case_step_checks::types::SentenceTemplate;
use crate::security_data_hooks::common::table;
use crate::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem,
};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_pg::{InteractionProps, PgService, RecordChange, UpdateBy};
use ou_markdown::{FeedMarkdown, MarkdownText};
use ou_model_hooks::feed::GREEN_500;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use uuid::Uuid;

/// The most rows of a case's log a look reads, the newest.
const MAX_ROWS: i64 = 200;
/// How long what OneUptime AI set out to do may stand without anything carrying it out
/// (`SECURITY_CASE_AI_INTERRUPTED_MINUTES`).
const INTERRUPTED_MINUTES: i64 = 10;
/// The longest error, and the longest name of what is acted on, a row keeps.
const MAX_TEXT_LENGTH: usize = 500;
/// The longest key of a step a row keeps.
const MAX_STEP_KEY_LENGTH: usize = 100;

/// One case's log, and its timeline with it.
#[derive(Debug, Clone, Copy)]
pub(super) struct CaseLog<'a> {
    pub(super) pool: &'a PgPool,
    pub(super) service: &'a PgService,
    pub(super) project_id: Uuid,
    pub(super) case_id: Uuid,
    /// The name OneUptime AI goes by on this server.
    pub(super) ai_name: &'a str,
    pub(super) now: DateTime<Utc>,
}

/// What a row is written from.
#[derive(Debug, Clone)]
pub(super) struct Entry<'a> {
    pub(super) intent: &'a Intent,
    /// The step it is about, where the plan has one.
    pub(super) step: Option<&'a ResponseStep>,
    /// The look's run; none for what follows a close.
    pub(super) ai_run_id: Option<Uuid>,
    /// How the same step went on cases like this one.
    pub(super) track_record: Option<TrackRecord>,
    /// The report of a close.
    pub(super) report: Option<String>,
    /// How it stands as it is written.
    pub(super) state: Change,
}

impl Entry<'_> {
    /// What OneUptime AI went by: figures, codes and what OneUptime's own checks wrote, never a
    /// word of a model's (`SecurityCaseAiActionEvidence`).
    pub(super) fn evidence(&self) -> Map<String, Value> {
        let mut evidence = Map::new();
        if let Some(step) = self.step {
            let template = match &step.text.template {
                SentenceTemplate::Single(template) => template.as_str(),
                SentenceTemplate::Plural { .. } => "",
            };
            let mut words = json!({ "template": template, "values": step.text.values });
            if let Some(text) = &step.rule_text {
                words["ruleText"] = json!(text);
            }
            evidence.insert("step".to_string(), words);
        }
        if let Some(check) = &self.intent.check {
            let check = json!({ "state": check.state.as_str(), "evidence": check.evidence });
            evidence.insert("check".to_string(), check);
        }
        if let Some(track_record) = self.track_record {
            let TrackRecord { similar, held } = track_record;
            let track_record = json!({ "similar": similar, "held": held });
            evidence.insert("trackRecord".to_string(), track_record);
        }
        let others = [
            ("verdict", self.intent.verdict.map(|verdict| json!(verdict))),
            ("priorityId", self.intent.priority_id.map(|id| json!(id))),
            (
                "entity",
                self.intent.entity.as_ref().map(|entity| json!(entity)),
            ),
        ];
        for (key, value) in others {
            evidence.extend(value.map(|value| (key.to_string(), value)));
        }
        evidence
    }
}

/// A row of the log.
#[derive(Debug, Clone)]
pub(super) struct ActionRow {
    pub(super) id: Uuid,
    /// The row, as a plan reads it.
    pub(super) log: LogRow,
    pub(super) target: Option<String>,
    /// The engine's run that carries it out.
    pub(super) run_id: Option<Uuid>,
    /// The report of a close.
    pub(super) report: Option<String>,
    pub(super) evidence: Option<Value>,
    pub(super) asked_at: Option<DateTime<Utc>>,
    /// When it was last written.
    pub(super) changed_at: DateTime<Utc>,
}

impl ActionRow {
    /// A row whose words do not read is none.
    fn of(row: &PgRow) -> Option<Self> {
        let text = |column: &str| row.try_get::<Option<String>, _>(column).ok().flatten();
        let at = |column: &str| {
            let at: Option<Option<DateTime<Utc>>> = row.try_get(column).ok();
            at.flatten()
        };
        let created_at = at("createdAt")?;
        Some(Self {
            id: row.try_get("_id").ok()?,
            log: LogRow {
                kind: ActionKind::parse(&text("kind")?)?,
                status: ActionStatus::parse(&text("status")?)?,
                reason: ActionReason::parse(&text("reason")?)?,
                mode: text("mode").and_then(|mode| Mode::parse(&mode)),
                step_key: text("stepKey").filter(|key| !key.is_empty()),
                created_at,
                done_at: at("doneAt"),
            },
            target: text("target").filter(|target| !target.is_empty()),
            run_id: row.try_get("securityPlaybookRunId").ok().flatten(),
            report: text("report").filter(|report| !report.is_empty()),
            evidence: row.try_get("evidence").ok().flatten(),
            asked_at: at("askedAt"),
            changed_at: at("updatedAt").unwrap_or(created_at),
        })
    }

    /// Whether it waits for the engine or for a person.
    fn is_open(&self) -> bool {
        matches!(self.log.status, ActionStatus::Doing | ActionStatus::Asked)
    }
}

/// How a run of the engine stands, for the row it carries out: it is of one step.
#[derive(Debug, Clone, Default)]
struct EngineRun {
    status: String,
    /// What became of the step, as the run stores it.
    result: Value,
    error: Option<String>,
    completed_at: Option<DateTime<Utc>>,
}

impl EngineRun {
    fn result_text(&self, key: &str) -> Option<&str> {
        self.result.get(key).and_then(Value::as_str)
    }

    /// What the step acts on that is in `state`, if anything.
    fn target_in(&self, state: &str) -> Option<&Value> {
        let targets = self.result.get("targets").and_then(Value::as_array)?;
        targets
            .iter()
            .find(|target| target.get("state").and_then(Value::as_str) == Some(state))
    }

    /// Who answered the step's question, and when.
    fn decision(&self) -> Option<(Option<DateTime<Utc>>, Option<Uuid>)> {
        let approval = self
            .result
            .get("approval")
            .filter(|value| value.is_object())?;
        Some((
            moment(approval.get("decidedAt")),
            person(approval.get("decidedByUserId")),
        ))
    }
}

fn moment(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let at = DateTime::parse_from_rfc3339(value?.as_str()?).ok()?;
    Some(at.with_timezone(&Utc))
}

fn person(value: Option<&Value>) -> Option<Uuid> {
    Uuid::parse_str(value?.as_str()?).ok()
}

/// What a row is written with, beside what it was.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Change {
    pub(super) status: Option<ActionStatus>,
    pub(super) reason: Option<ActionReason>,
    pub(super) run_id: Option<Uuid>,
    pub(super) asked_at: Option<DateTime<Utc>>,
    pub(super) done_at: Option<DateTime<Utc>>,
    pub(super) decided_at: Option<DateTime<Utc>>,
    pub(super) decided_by: Option<Uuid>,
    pub(super) undone_at: Option<DateTime<Utc>>,
    pub(super) undone_by: Option<Uuid>,
    /// What the engine said when the step did not do what was asked.
    pub(super) error: Option<String>,
}

impl Change {
    /// It is `status` now, because of `reason`.
    pub(super) fn to(status: ActionStatus, reason: ActionReason) -> Self {
        Self {
            status: Some(status),
            reason: Some(reason),
            ..Self::default()
        }
    }

    fn columns(&self, evidence: Option<&Value>) -> Map<String, Value> {
        let time = |at: DateTime<Utc>| json!(at.to_rfc3339_opts(SecondsFormat::Millis, true));
        let words = [
            ("status", self.status.map(ActionStatus::as_str)),
            ("reason", self.reason.map(ActionReason::as_str)),
        ];
        let times = [
            ("askedAt", self.asked_at),
            ("doneAt", self.done_at),
            ("decidedAt", self.decided_at),
            ("undoneAt", self.undone_at),
        ];
        let ids = [
            ("securityPlaybookRunId", self.run_id),
            ("decidedByUserId", self.decided_by),
            ("undoneByUserId", self.undone_by),
        ];
        let mut columns = Map::new();
        for (column, word) in words {
            columns.extend(word.map(|word| (column.to_string(), json!(word))));
        }
        for (column, at) in times {
            columns.extend(at.map(|at| (column.to_string(), time(at))));
        }
        for (column, id) in ids {
            columns.extend(id.map(|id| (column.to_string(), json!(id))));
        }
        if let Some(error) = &self.error {
            let mut evidence = match evidence {
                Some(Value::Object(evidence)) => evidence.clone(),
                _ => Map::new(),
            };
            let error: String = error.chars().take(MAX_TEXT_LENGTH).collect();
            evidence.insert("error".to_string(), json!(error));
            columns.insert("evidence".to_string(), Value::Object(evidence));
        }
        columns
    }
}

/// How `row` stands now, by its `run`; `None` when nothing changed (`settleRow`).
fn settled(row: &ActionRow, run: Option<&EngineRun>, now: DateTime<Utc>) -> Option<Change> {
    let Some(run) = run else {
        // Nothing carries it out: a look, or a person's answer, that was cut short. What waits for
        // a person's answer on the case's own card has no run either.
        let is_on_its_card = row.run_id.is_none() && row.log.status == ActionStatus::Asked;
        let is_cut_short = now - row.changed_at > Duration::minutes(INTERRUPTED_MINUTES);
        return (row.is_open() && !is_on_its_card && is_cut_short)
            .then(|| Change::to(ActionStatus::Failed, ActionReason::EngineFailed));
    };
    if row.log.status == ActionStatus::Done {
        // A person took it back, from the case's run.
        let undone = run.target_in("Undone")?;
        return Some(Change {
            undone_at: Some(moment(undone.get("undoneAt")).unwrap_or(now)),
            undone_by: person(undone.get("undoneByUserId")),
            ..Change::to(ActionStatus::Undone, ActionReason::UndoneByPerson)
        });
    }
    if !row.is_open() {
        return None;
    }
    let decision = run.decision();
    let decided = |change: Change| Change {
        decided_at: decision.map(|(at, _)| at.unwrap_or(now)),
        decided_by: decision.and_then(|(_, by)| by),
        ..change
    };
    let finished_at = run.completed_at.unwrap_or(now);
    let is_skipped = run.result_text("status") == Some("Skipped");
    match run.status.as_str() {
        "Waiting for Approval" if row.log.status != ActionStatus::Asked => Some(Change {
            asked_at: Some(now),
            ..Change::to(ActionStatus::Asked, row.log.reason)
        }),
        "Succeeded" => {
            let left = |reason| Some(decided(Change::to(ActionStatus::Left, reason)));
            if is_skipped && run.target_in("Protected").is_some() {
                return left(ActionReason::ProtectedTarget);
            }
            if is_skipped && row.log.kind == ActionKind::RequestCodeFix {
                return left(ActionReason::NothingToFixInCode);
            }
            let is_block = row.log.kind == ActionKind::BlockAddress;
            if is_skipped && is_block && run.target_in("Already Done").is_some() {
                return left(ActionReason::AlreadyBlocked);
            }
            let was_asked = row.log.status == ActionStatus::Asked || row.asked_at.is_some();
            let reason = if was_asked {
                ActionReason::Approved
            } else {
                ActionReason::OnItsOwn
            };
            Some(decided(Change {
                done_at: Some(finished_at),
                ..Change::to(ActionStatus::Done, reason)
            }))
        }
        "Failed" => {
            let error = run.error.as_deref().or_else(|| run.result_text("error"));
            Some(decided(Change {
                error: Some(error.unwrap_or_default().to_string()),
                ..Change::to(ActionStatus::Failed, ActionReason::EngineFailed)
            }))
        }
        "Cancelled" => {
            let turned_down = Change::to(ActionStatus::Declined, ActionReason::DeclinedByPerson);
            let approval = run.result.pointer("/approval/decision");
            Some(if approval.and_then(Value::as_str) == Some("Rejected") {
                decided(turned_down)
            } else {
                Change {
                    decided_at: Some(finished_at),
                    ..turned_down
                }
            })
        }
        _ => None,
    }
}

impl CaseLog<'_> {
    /// The log since the case was last handed to people, oldest first: a person's Respond with AI
    /// starts it afresh, so what was turned down before is weighed again.
    pub(super) async fn read(&self) -> Result<Vec<ActionRow>, String> {
        let rows = sqlx::query(
            r#"SELECT "_id", "kind", "status", "reason", "mode", "stepKey", "target", "createdAt",
                      "updatedAt", "doneAt", "askedAt", "securityPlaybookRunId", "report", "evidence"
                 FROM "SecurityCaseAiAction"
                WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL
                ORDER BY "createdAt" DESC, "_id" DESC
                LIMIT $3"#,
        )
        .bind(self.project_id)
        .bind(self.case_id)
        .bind(MAX_ROWS)
        .fetch_all(self.pool)
        .await
        .map_err(|error| format!("could not read what OneUptime AI did on the case: {error}"))?;
        let mut rows: Vec<ActionRow> = rows
            .iter()
            .filter_map(ActionRow::of)
            .take_while(|row| row.log.kind != ActionKind::HandToPeople)
            .collect();
        rows.reverse();
        Ok(rows)
    }

    /// The runs that carry out `rows`, by their id.
    async fn read_runs(&self, rows: &[ActionRow]) -> Result<HashMap<Uuid, EngineRun>, sqlx::Error> {
        let ids: Vec<Uuid> = rows
            .iter()
            .filter(|row| row.is_open() || row.log.status == ActionStatus::Done)
            .filter_map(|row| row.run_id)
            .collect();
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let runs = sqlx::query(
            r#"SELECT "_id", "status", "stepResults", "errorMessage", "completedAt"
                 FROM "SecurityPlaybookRun"
                WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(self.project_id)
        .bind(ids)
        .fetch_all(self.pool)
        .await?;
        runs.iter()
            .map(|run| {
                let text = |column: &str| run.try_get::<Option<String>, _>(column);
                let results: Option<Value> = run.try_get("stepResults")?;
                let result = results.as_ref().and_then(|results| results.get(0));
                Ok((
                    run.try_get("_id")?,
                    EngineRun {
                        status: text("status")?.unwrap_or_default(),
                        result: result.cloned().unwrap_or_default(),
                        error: text("errorMessage")?.filter(|error| !error.is_empty()),
                        completed_at: run.try_get("completedAt")?,
                    },
                ))
            })
            .collect()
    }

    /// Brings `rows` up to date with the engine's runs. A close that was done puts its report on
    /// the case (`SecurityCaseResponseLook.reconcile`).
    pub(super) async fn settle(&self, rows: &mut [ActionRow]) -> Result<(), String> {
        let runs = self
            .read_runs(rows)
            .await
            .map_err(|error| format!("could not read how OneUptime AI's steps went: {error}"))?;
        for row in rows {
            let run = row.run_id.and_then(|id| runs.get(&id));
            let Some(change) = settled(row, run, self.now) else {
                continue;
            };
            let is_close = row.log.kind == ActionKind::CloseCase;
            let report = row
                .report
                .clone()
                .filter(|_| is_close && change.status == Some(ActionStatus::Done));
            if let Some(report) = &report {
                self.keep_closing_note(report).await?;
            }
            self.write(row, &change).await?;
            if let Some(report) = &report {
                let info = FeedMarkdown::builder()
                    .lit("📋 **")
                    .text(self.ai_name)
                    .lit("'s closing report.** What happened, the impact, what was done, what was fixed and what to watch.")
                    .build();
                let report = FeedMarkdown::as_markdown(report);
                self.say(&info, Some(&report), GREEN_500).await;
            }
        }
        Ok(())
    }

    /// Keeps the report of a close as the case's closing note, unless a person wrote one. It is
    /// told as any other change of the note is: to the workflows that wait for one, to the open
    /// case and to the audit log.
    async fn keep_closing_note(&self, report: &str) -> Result<(), String> {
        let kept = sqlx::query(
            r#"UPDATE "SecurityCase"
                  SET "closingNote" = $1, "updatedAt" = $2, "version" = "version" + 1
                WHERE "_id" = $3 AND "projectId" = $4 AND "closedAt" IS NOT NULL
                  AND COALESCE("closingNote", '') = '' AND "deletedAt" IS NULL"#,
        )
        .bind(report)
        .bind(self.now)
        .bind(self.case_id)
        .bind(self.project_id)
        .execute(self.pool)
        .await
        .map_err(|error| format!("could not keep the closing report on the case: {error}"))?;
        if kept.rows_affected() == 0 {
            return Ok(());
        }
        self.service
            .announce_update("SecurityCase", &[self.case_id], &["closingNote"])
            .await;
        let cases = table("SecurityCase").map_err(|error| error.to_string())?;
        let note = |text: Value| Map::from_iter([("closingNote".to_string(), text)]);
        let change = RecordChange::new(
            self.case_id,
            Some(self.project_id),
            Some(note(Value::Null)),
            note(json!(report)),
        );
        self.service
            .record_update_in_audit_log(cases, change, &InteractionProps::root())
            .await;
        Ok(())
    }

    /// Adds a row for `entry`, before anything is done about it, and gives back its id.
    pub(super) async fn add(&self, entry: &Entry<'_>) -> Result<Uuid, String> {
        let id = Uuid::new_v4();
        let intent = entry.intent;
        let short = |text: &str, longest| text.chars().take(longest).collect::<String>();
        let mut record = entry.state.columns(None);
        let texts = [
            ("kind", Some(intent.kind.as_str().to_string())),
            ("area", intent.kind.area().map(|area| area.as_str().into())),
            ("mode", intent.decided.mode.map(|mode| mode.as_str().into())),
            (
                "stepKey",
                Some(short(&intent.step_key, MAX_STEP_KEY_LENGTH)),
            ),
            (
                "target",
                intent
                    .target
                    .as_deref()
                    .map(|target| short(target, MAX_TEXT_LENGTH)),
            ),
            ("report", entry.report.clone()),
        ];
        let ids = [
            ("_id", Some(id)),
            ("projectId", Some(self.project_id)),
            ("securityCaseId", Some(self.case_id)),
            ("aiRunId", entry.ai_run_id),
            ("detectionRuleId", intent.detection_rule_id),
        ];
        for (column, text) in texts {
            record.extend(text.map(|text| (column.to_string(), json!(text))));
        }
        for (column, id) in ids {
            record.extend(id.map(|id| (column.to_string(), json!(id))));
        }
        record.insert("evidence".to_string(), Value::Object(entry.evidence()));
        let table = table("SecurityCaseAiAction").map_err(|error| error.to_string())?;
        self.service
            .create(table, record, &InteractionProps::root(), Vec::new())
            .await
            .map_err(|error| {
                format!("could not write down what OneUptime AI is about to do: {error}")
            })?;
        Ok(id)
    }

    /// Writes `change` on `row`, on the record and here.
    async fn write(&self, row: &mut ActionRow, change: &Change) -> Result<(), String> {
        self.change(row.id, change, row.evidence.as_ref()).await?;
        row.log.status = change.status.unwrap_or(row.log.status);
        row.log.reason = change.reason.unwrap_or(row.log.reason);
        row.log.done_at = change.done_at.or(row.log.done_at);
        row.asked_at = change.asked_at.or(row.asked_at);
        Ok(())
    }

    /// Writes `change` on the row `id`, whose evidence is `evidence`.
    pub(super) async fn change(
        &self,
        id: Uuid,
        change: &Change,
        evidence: Option<&Value>,
    ) -> Result<(), String> {
        let table = table("SecurityCaseAiAction").map_err(|error| error.to_string())?;
        let update = UpdateBy::by_id(id, change.columns(evidence), InteractionProps::root());
        self.service
            .update_by(table, update)
            .await
            .map(|_| ())
            .map_err(|error| format!("could not write how OneUptime AI's step went: {error}"))
    }

    /// How many things OneUptime AI did on its own across the project's cases in the last hour
    /// (`countActionsOnItsOwnThisHour`).
    pub(super) async fn count_on_its_own(&self) -> Result<i64, String> {
        sqlx::query_scalar(
            r#"SELECT COUNT(*)
                 FROM "SecurityCaseAiAction"
                WHERE "projectId" = $1 AND "reason" = $2 AND "createdAt" >= $3
                  AND "deletedAt" IS NULL"#,
        )
        .bind(self.project_id)
        .bind(ActionReason::OnItsOwn.as_str())
        .bind(self.now - Duration::hours(1))
        .fetch_one(self.pool)
        .await
        .map_err(|error| format!("could not count what OneUptime AI did on its own: {error}"))
    }

    /// Says `info` on the case's timeline, with `details` to unfold, as OneUptime AI's.
    pub(super) async fn say(
        &self,
        info: &MarkdownText,
        details: Option<&MarkdownText>,
        color: &str,
    ) {
        let entry = SecurityCaseFeedItem {
            project_id: &self.project_id.to_string(),
            security_case_id: &self.case_id.to_string(),
            feed_info_in_markdown: info.as_str(),
            event_type: EVENT_AI_RESPONSE,
            more_information_in_markdown: details.map(MarkdownText::as_str),
            display_color: Some(color),
            user_id: None,
            posted_at: None,
        };
        create_security_case_feed_item(self.service, &entry).await;
    }
}

#[cfg(test)]
#[path = "action_log_tests.rs"]
mod tests;
