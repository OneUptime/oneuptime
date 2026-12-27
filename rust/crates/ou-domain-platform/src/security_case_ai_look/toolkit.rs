//! What OneUptime AI does on a case, asks of a person and leaves to one (Node's
//! `SecurityCaseResponseToolkit`): each thing a look planned, carried out.
//!
//! What changes the case or anything outside it is a step of the playbook engine's, so its
//! approvals, its protected checks, its timeline and its undo hold for it as for any run. Taking
//! the case and marking a step done are writes on the case itself.
//!
//! Whatever was planned, a step is checked once more before it starts: an address has to be one the
//! case's requests came from, nothing protected is touched, and nothing runs on its own past the
//! hour's limit. Each step is on the log before it starts.

use super::action_log::{ActionRow, CaseLog, Change, Entry};
use super::closing_report::{self, step_words, ReportFacts};
use super::limits::{
    ActionKind, ActionReason, ActionStatus, Decision, HandOffReason, Limits,
    ACTIONS_ON_ITS_OWN_PER_HOUR,
};
use super::planner::Intent;
use super::track_record;
use super::words::{action_title, reason_sentence};
use crate::security_automatic_response::decide::worker_protected_addresses;
use crate::security_case_ai_hold::ACTIVE_AI_RESPONSE_STATES;
use crate::security_case_ai_response::tick_response_step;
use crate::security_case_ai_runs::{AiStep, AiStepStarter};
use crate::security_case_context::matches::{
    SecurityCaseMatchedDetectionJson, SecurityCaseMatchesJson,
};
use crate::security_case_matches::{build_case_matches_for_root, is_case_blockable_address};
use crate::security_case_step_checks::case_plan::CaseRecord;
use crate::security_case_step_checks::response_plan::{
    ResponsePlan, HOST_CONTAINMENT_ACTIONS, USER_CONTAINMENT_ACTIONS,
};
use crate::security_case_step_checks::types::word_step_check_sentence_english_utc;
use crate::security_case_values::CaseValues;
use crate::security_data_hooks::security_block::find_covering_block_row;
use crate::security_data_hooks::security_block_rules::{
    checked_value, is_address_type, read_indicator, Action, BlockDuration, Reach,
};
use crate::security_protected_entities::{find_protecting_rule, protected_rules};
use crate::security_signals::entities::{ENTITY_HOST, ENTITY_IP_ADDRESS, ENTITY_USER};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::list_order::in_list_order;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::INDIGO_500;
use ou_security::log_parsers::client_address_trust::canonical_address;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::Row;
use uuid::Uuid;

/// The most playbooks a step that contains an account or a host is looked for in.
const MAX_PLAYBOOKS: i64 = 100;

/// A block the case made that still stands.
#[derive(Debug, Clone)]
pub(super) struct StandingBlock {
    pub(super) id: Uuid,
    pub(super) value: String,
    pub(super) expires_at: Option<DateTime<Utc>>,
}

/// A case, and what it was read with.
#[derive(Debug, Clone, Copy)]
pub(super) struct Toolkit<'a> {
    pub(super) deps: &'a ExecutorDeps,
    pub(super) starter: &'a dyn AiStepStarter,
    pub(super) log: CaseLog<'a>,
    /// The look's run; none for what follows a close.
    pub(super) ai_run_id: Option<Uuid>,
    pub(super) case: &'a CaseRecord,
    pub(super) values: &'a CaseValues,
    pub(super) limits: &'a Limits,
    pub(super) plan: &'a ResponsePlan,
    pub(super) matches: Option<&'a SecurityCaseMatchesJson>,
    pub(super) blocks: &'a [StandingBlock],
}

/// What came of carrying out one intent (`ToolResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Carried {
    pub(super) status: ActionStatus,
    /// The case goes to people, and why.
    pub(super) hand_off: Option<HandOffReason>,
}

impl Carried {
    const fn as_status(status: ActionStatus) -> Self {
        Self {
            status,
            hand_off: None,
        }
    }

    const fn handing_off(status: ActionStatus, reason: HandOffReason) -> Self {
        Self {
            status,
            hand_off: Some(reason),
        }
    }
}

/// A step of the engine's: what it is and what it acts on.
#[derive(Debug)]
struct Built {
    step: Value,
    targets: Option<Vec<Value>>,
}

/// What a step acts on, as a run stores it.
fn target(entity_type: &str, value: &str) -> Value {
    json!({
        "type": entity_type,
        "value": value,
        "reason": "On the Case",
        "state": "Proposed",
    })
}

impl Toolkit<'_> {
    /// Does, asks or leaves `intent`. `rows` is the case's log so far. `Err` when what it goes by
    /// could not be read: nothing was started then, and the look is tried again.
    pub(super) async fn carry_out(
        &self,
        intent: &Intent,
        rows: &[ActionRow],
    ) -> Result<Carried, String> {
        if intent.decided.decision == Decision::Leave {
            return self.leave(intent, intent.decided.reason).await;
        }
        if let Some(refused) = self.refuse(intent).await? {
            return Ok(refused);
        }
        let is_asked = intent.decided.decision == Decision::Ask;
        match intent.kind {
            ActionKind::TakeCase | ActionKind::MarkStepDone | ActionKind::OfferRuleException => {
                if is_asked {
                    self.ask(intent).await
                } else {
                    self.do_directly(intent).await
                }
            }
            ActionKind::StepForPeople | ActionKind::HandToPeople => {
                self.leave(intent, intent.decided.reason).await
            }
            _ => self.start_engine_step(intent, is_asked, rows).await,
        }
    }

    /// What stops `intent` before it starts, whatever was planned: the hour's limit on what is
    /// done with nobody asked, an address that is not the case's or is blocked already, and
    /// anything the project protects.
    async fn refuse(&self, intent: &Intent) -> Result<Option<Carried>, String> {
        if intent.decided.decision == Decision::Do
            && self.log.count_on_its_own().await? >= ACTIONS_ON_ITS_OWN_PER_HOUR
        {
            return Ok(Some(Carried::handing_off(
                ActionStatus::Left,
                HandOffReason::BreakerTripped,
            )));
        }
        let value = intent.target.as_deref().unwrap_or_default();
        let refusal = match intent.kind {
            ActionKind::BlockAddress => self.refuse_address(value).await?,
            ActionKind::ContainAccount => self.refuse_entity(ENTITY_USER, value).await?,
            ActionKind::ContainHost => self.refuse_entity(ENTITY_HOST, value).await?,
            _ => None,
        };
        let Some((reason, hand_off)) = refusal else {
            return Ok(None);
        };
        let left = self.leave(intent, reason).await?;
        Ok(Some(Carried { hand_off, ..left }))
    }

    /// Why `value` is not blocked, if it is not: the reason on the log, and the one the case goes
    /// to people for where only a person can tell.
    async fn refuse_address(
        &self,
        value: &str,
    ) -> Result<Option<(ActionReason, Option<HandOffReason>)>, String> {
        let case = self.case;
        let matches = build_case_matches_for_root(
            &self.deps.pool,
            self.deps.clickhouse.as_ref(),
            case.project_id,
            case.id,
            self.log.now,
        )
        .await?;
        let address = canonical_address(value)
            .filter(|address| {
                is_case_blockable_address(address, &case.entities(), matches.as_ref())
            })
            .filter(|address| checked_value(Some(address), false).is_ok());
        let read = address.as_deref().and_then(read_indicator);
        let Some(read) = read.filter(|read| is_address_type(Some(read.indicator_type.as_str())))
        else {
            return Ok(Some((ActionReason::NeedsJudgement, None)));
        };
        let project = case.project_id.to_string();
        let covering = find_covering_block_row(
            &self.deps.service,
            &project,
            &read,
            Reach::Edge,
            self.log.now,
        );
        let covering = covering
            .await
            .map_err(|error| format!("could not read the project's blocks: {error}"))?;
        if covering.is_some() {
            return Ok(Some((ActionReason::AlreadyBlocked, None)));
        }
        let cannot_tell = (
            ActionReason::NeedsJudgement,
            Some(HandOffReason::CannotTell),
        );
        let Some(block) = read.block.as_ref() else {
            return Ok(Some(cannot_tell));
        };
        let protected = worker_protected_addresses(self.deps);
        let checked = protected.find_protection(case.project_id, block).await;
        Ok(if checked.protection.is_some() {
            Some((
                ActionReason::ProtectedTarget,
                Some(HandOffReason::ProtectedTarget),
            ))
        } else {
            // OneUptime could not tell whether it is one of the project's own: a person decides.
            (!checked.unread_sources.is_empty()).then_some(cannot_tell)
        })
    }

    /// Why the user or host `value` is not contained, if it is not: the project protects it.
    async fn refuse_entity(
        &self,
        entity_type: &str,
        value: &str,
    ) -> Result<Option<(ActionReason, Option<HandOffReason>)>, String> {
        let project = self.case.project_id.to_string();
        let rules = protected_rules(&self.deps.service, &project, entity_type)
            .await
            .map_err(|error| format!("could not read what the project protects: {error}"))?;
        Ok(find_protecting_rule(&rules, entity_type, value).map(|_| {
            (
                ActionReason::ProtectedTarget,
                Some(HandOffReason::ProtectedTarget),
            )
        }))
    }

    /// The detection that opened the case.
    fn opening(&self) -> Option<&SecurityCaseMatchedDetectionJson> {
        let detections = &self.matches?.detections;
        let opening = detections.iter().find(|detection| detection.is_opening);
        opening.or_else(|| detections.first())
    }

    /// What goes on the log for `intent`, standing as `state`.
    fn entry<'e>(&'e self, intent: &'e Intent, state: Change) -> Entry<'e> {
        let step = self
            .plan
            .steps
            .iter()
            .find(|step| step.key == intent.step_key);
        Entry {
            intent,
            step,
            ai_run_id: self.ai_run_id,
            track_record: None,
            report: None,
            state,
        }
    }

    /// Has the engine take `intent`: written down first, with the id its run gets, then started. A
    /// step that is asked waits for a person's approval there.
    async fn start_engine_step(
        &self,
        intent: &Intent,
        is_asked: bool,
        rows: &[ActionRow],
    ) -> Result<Carried, String> {
        let built = match self.build_step(intent, is_asked).await? {
            Ok(built) => built,
            // Nothing to run it with: the step is a person's, and the log says why.
            Err(reason) => return self.leave(intent, reason).await,
        };
        let status = if is_asked {
            ActionStatus::Asked
        } else {
            ActionStatus::Doing
        };
        let run_id = Uuid::new_v4();
        let mut entry = self.entry(
            intent,
            Change {
                run_id: Some(run_id),
                asked_at: is_asked.then_some(self.log.now),
                ..Change::to(status, intent.decided.reason)
            },
        );
        if intent.kind == ActionKind::CloseCase {
            entry.report = Some(self.closing_report(intent, rows));
        }
        let rule = self
            .opening()
            .and_then(|detection| detection.rule.as_ref())
            .and_then(|rule| Uuid::parse_str(&rule.id).ok());
        if let Some(rule_id) = rule {
            let (pool, project_id) = (&self.deps.pool, self.case.project_id);
            entry.track_record =
                track_record::read(pool, project_id, self.case.id, rule_id, intent.kind).await;
        }
        let row_id = self.log.add(&entry).await?;
        let started = self
            .starter
            .start(AiStep {
                run_id,
                project_id: self.case.project_id,
                security_case_id: self.case.id,
                step: built.step.clone(),
                targets: built.targets.clone(),
            })
            .await;
        let Err(error) = started else {
            return Ok(Carried::as_status(status));
        };
        // One of its own waits or runs already for the same: that one is it.
        if let Some(run_id) = self.unfinished_run(&built).await? {
            let change = Change {
                run_id: Some(run_id),
                ..Change::default()
            };
            self.log.change(row_id, &change, None).await?;
            return Ok(Carried::as_status(status));
        }
        let change = Change {
            error: Some(error),
            ..Change::to(ActionStatus::Failed, ActionReason::EngineFailed)
        };
        let evidence = Value::Object(entry.evidence());
        self.log.change(row_id, &change, Some(&evidence)).await?;
        Ok(Carried::handing_off(
            ActionStatus::Failed,
            HandOffReason::StepFailed,
        ))
    }

    /// OneUptime AI's unfinished run on the case of the same action on the same target, if there
    /// is one (matching `ready_ai_step_run`'s trimmed, case-insensitive target comparison).
    async fn unfinished_run(&self, built: &Built) -> Result<Option<Uuid>, String> {
        let runs = sqlx::query(
            r#"SELECT "_id", "steps"->0->>'action' AS "action",
                      "stepResults"->0->'targets' AS "targets"
                 FROM "SecurityPlaybookRun"
                WHERE "projectId" = $1 AND "securityCaseId" = $2 AND "securityPlaybookId" IS NULL
                  AND "trigger" = 'OneUptime AI' AND "deletedAt" IS NULL
                  AND "status" IN ('Queued', 'Running', 'Waiting for Approval',
                                   'Waiting for OneUptime AI')
                ORDER BY "createdAt" DESC
                LIMIT 20"#,
        )
        .bind(self.case.project_id)
        .bind(self.case.id)
        .fetch_all(&self.deps.pool)
        .await
        .map_err(|error| format!("could not read OneUptime AI's own runs: {error}"))?;
        let action = built.step.get("action").and_then(Value::as_str);
        let wanted: Vec<String> = built
            .targets
            .as_deref()
            .unwrap_or_default()
            .iter()
            .filter_map(|target| target.get("value").and_then(Value::as_str))
            .map(|value| value.trim().to_lowercase())
            .collect();
        Ok(runs
            .iter()
            .find(|run| {
                let run_action = run.try_get::<Option<String>, _>("action").ok().flatten();
                if run_action.as_deref() != action {
                    return false;
                }
                let other: Vec<String> = run
                    .try_get::<Option<Value>, _>("targets")
                    .ok()
                    .flatten()
                    .and_then(|value| value.as_array().cloned())
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|target| target.get("value").and_then(Value::as_str))
                    .map(|value| value.trim().to_lowercase())
                    .collect();
                wanted.is_empty()
                    || other.is_empty()
                    || other.iter().any(|value| wanted.contains(value))
            })
            .and_then(|run| run.try_get("_id").ok()))
    }

    /// The engine's step for `intent` and what it acts on, or why there is none to run.
    async fn build_step(
        &self,
        intent: &Intent,
        is_asked: bool,
    ) -> Result<Result<Built, ActionReason>, String> {
        let project_id = self.case.project_id;
        let value = intent.target.as_deref().unwrap_or_default();
        let mut targets = None;
        let mut requires_approval = is_asked;
        let mut contains = false;
        let (action, config) = match intent.kind {
            ActionKind::SetPriority => {
                let Some(priority_id) = intent.priority_id else {
                    return Ok(Err(ActionReason::NeedsJudgement));
                };
                (
                    "Set Case Priority".to_string(),
                    json!({ "priorityId": priority_id }),
                )
            }
            ActionKind::MarkContained | ActionKind::CloseCase => {
                let status = if intent.kind == ActionKind::CloseCase {
                    self.values.closed_status()
                } else {
                    self.values.contained_status()
                };
                let Some(status_id) = status else {
                    return Ok(Err(ActionReason::NoWayToDoIt));
                };
                let mut config = json!({ "statusId": status_id });
                if let Some(verdict) = intent.verdict {
                    config["verdict"] = json!(verdict);
                }
                ("Set Case Status".to_string(), config)
            }
            ActionKind::DeclareIncident => {
                // The most severe there is. An incident pages people: it always waits for one.
                let severity: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    r#"SELECT "_id" FROM "IncidentSeverity"
                        WHERE "projectId" = $1 AND "isArchived" IS NOT TRUE AND "deletedAt" IS NULL
                        ORDER BY {}
                        LIMIT 1"#,
                    in_list_order("IncidentSeverity")
                )))
                .bind(project_id)
                .fetch_optional(&self.deps.pool)
                .await
                .map_err(|error| format!("could not read the incident severities: {error}"))?;
                let Some(severity_id) = severity else {
                    return Ok(Err(ActionReason::NoWayToDoIt));
                };
                requires_approval = true;
                (
                    "Declare Incident".to_string(),
                    json!({ "incidentSeverityId": severity_id }),
                )
            }
            ActionKind::BlockAddress => {
                let address = canonical_address(value).unwrap_or_default();
                targets = Some(vec![target(ENTITY_IP_ADDRESS, &address)]);
                contains = true;
                (
                    "Block Address".to_string(),
                    json!({
                        "blockAction": Action::Block.as_str(),
                        "duration": BlockDuration::OneDay.as_str(),
                    }),
                )
            }
            ActionKind::LiftBlock => {
                let blocks = self.blocks.iter();
                let lifted: Vec<Value> = blocks
                    .filter(|block| intent.block_ids.contains(&block.id))
                    .map(|block| target(ENTITY_IP_ADDRESS, &block.value))
                    .collect();
                if lifted.is_empty() {
                    return Ok(Err(ActionReason::NoWayToDoIt));
                }
                targets = Some(lifted);
                requires_approval = false;
                ("Lift Address Block".to_string(), json!({}))
            }
            ActionKind::RequestCodeFix => ("Fix With AI".to_string(), json!({})),
            ActionKind::ContainAccount | ActionKind::ContainHost => {
                let is_user = intent.kind == ActionKind::ContainAccount;
                let (entity_type, actions) = if is_user {
                    (ENTITY_USER, USER_CONTAINMENT_ACTIONS)
                } else {
                    (ENTITY_HOST, HOST_CONTAINMENT_ACTIONS)
                };
                let Some(found) = self.find_containment(actions).await? else {
                    return Ok(Err(ActionReason::NoWayToDoIt));
                };
                targets = Some(vec![target(entity_type, value)]);
                contains = true;
                found
            }
            ActionKind::TakeCase
            | ActionKind::MarkStepDone
            | ActionKind::OfferRuleException
            | ActionKind::StepForPeople
            | ActionKind::HandToPeople => return Ok(Err(ActionReason::NoWayToDoIt)),
        };
        let mut step = json!({
            "id": Uuid::new_v4(),
            "action": action,
            "config": config,
            "requiresApproval": requires_approval,
            "continueOnFailure": false,
            "onlyIfThreatIntelMatched": false,
        });
        // A step that contains something runs without asking only with who said it may, as one a
        // playbook keeps does.
        if contains && !requires_approval {
            step["approvalTurnedOff"] = self.approval_turned_off(intent.kind);
        }
        Ok(Ok(Built { step, targets }))
    }

    /// Who let OneUptime AI do this kind of thing on its own, and when.
    fn approval_turned_off(&self, kind: ActionKind) -> Value {
        let stamp = kind.area().and_then(|area| self.limits.stamp(area));
        let now = || self.log.now.to_rfc3339_opts(SecondsFormat::Millis, true);
        let mut turned_off = Map::new();
        let at = stamp.as_ref().map_or_else(now, |stamp| stamp.at.clone());
        turned_off.insert("at".to_string(), json!(at));
        if let Some(by) = stamp.and_then(|stamp| stamp.by_user_id) {
            turned_off.insert("byUserId".to_string(), json!(by));
        }
        Value::Object(turned_off)
    }

    /// How the project contains an account or a host: the action and the settings of the first
    /// step of its playbooks that takes one of `actions`, the playbook the triage suggested first.
    /// The product and its connection are the playbook's, never OneUptime AI's to choose.
    async fn find_containment(&self, actions: &[&str]) -> Result<Option<(String, Value)>, String> {
        let playbooks: Vec<Option<Value>> = sqlx::query_scalar(
            r#"SELECT "steps"
                 FROM "SecurityPlaybook"
                WHERE "projectId" = $1 AND "isEnabled" = TRUE AND "deletedAt" IS NULL
                ORDER BY ("_id" IS NOT DISTINCT FROM $2) DESC, "name" ASC, "_id" ASC
                LIMIT $3"#,
        )
        .bind(self.case.project_id)
        .bind(self.case.ai_suggested_playbook_id)
        .bind(MAX_PLAYBOOKS)
        .fetch_all(&self.deps.pool)
        .await
        .map_err(|error| format!("could not read the project's playbooks: {error}"))?;
        let steps = playbooks
            .iter()
            .flatten()
            .filter_map(Value::as_array)
            .flatten();
        Ok(steps
            .filter_map(|step| {
                let action = step.get("action").and_then(Value::as_str)?;
                let config = step.get("config").cloned().unwrap_or_else(|| json!({}));
                Some((action.to_string(), config))
            })
            .find(|(action, _)| actions.contains(&action.as_str())))
    }

    /// The report `intent` closes the case with.
    fn closing_report(&self, intent: &Intent, rows: &[ActionRow]) -> String {
        let case = self.case;
        let opened_by = self.opening().map(|detection| {
            let rule = detection.rule.as_ref().map(|rule| rule.name.as_str());
            rule.filter(|name| !name.is_empty())
                .unwrap_or(&detection.title)
        });
        let blocks: Vec<(String, Option<DateTime<Utc>>)> = self
            .blocks
            .iter()
            .map(|block| (block.value.clone(), block.expires_at))
            .collect();
        closing_report::write(&ReportFacts {
            number: &case.number,
            title: &case.title,
            verdict: intent.verdict.unwrap_or("Undetermined"),
            first_detected_at: case.first_detected_at,
            last_detected_at: case.last_detected_at,
            detection_count: case.detection_count,
            opened_by: opened_by.filter(|name| !name.is_empty()),
            entities: &case.entities(),
            mitre_tactics: &case.mitre_tactics,
            has_incident: case.incident_id.is_some(),
            plan: self.plan,
            log: rows,
            blocks: &blocks,
            ai_name: self.log.ai_name,
        })
    }

    /// Takes the case, or marks a step done, on its own.
    async fn do_directly(&self, intent: &Intent) -> Result<Carried, String> {
        let ai_name = self.log.ai_name;
        let done = Change {
            done_at: Some(self.log.now),
            ..Change::to(ActionStatus::Done, ActionReason::OnItsOwn)
        };
        let (info, details) = match intent.kind {
            ActionKind::TakeCase => {
                let taken = sqlx::query(
                    r#"UPDATE "SecurityCase"
                          SET "aiTookCaseAt" = COALESCE("aiTookCaseAt", $1)
                        WHERE "_id" = $2 AND "projectId" = $3 AND "aiResponseState" = ANY($4)
                          AND "deletedAt" IS NULL"#,
                )
                .bind(self.log.now)
                .bind(self.case.id)
                .bind(self.case.project_id)
                .bind(&ACTIVE_AI_RESPONSE_STATES[..])
                .execute(&self.deps.pool)
                .await
                .map_err(|error| format!("could not take the case: {error}"))?;
                // People have it by now: it is theirs.
                if taken.rows_affected() == 0 {
                    return Ok(Carried::as_status(ActionStatus::Left));
                }
                let info = FeedMarkdown::builder()
                    .lit("🤖 **")
                    .text(ai_name)
                    .lit(" took this case.** It works the case within what your project lets it do on its own, and asks a person for the rest.")
                    .build();
                (info, None)
            }
            _ => {
                let words = self.words_of(intent);
                let (service, pool) = (&self.deps.service, &self.deps.pool);
                let (project_id, case_id) = (self.case.project_id, self.case.id);
                let key = &intent.step_key;
                tick_response_step(service, pool, project_id, case_id, key, &words)
                    .await
                    .map_err(|error| format!("could not mark a step done: {error}"))?;
                let info = FeedMarkdown::builder()
                    .lit("🤖 **")
                    .text(ai_name)
                    .lit(" marked a step done:** ")
                    .text(&words)
                    .build();
                (info, check_details(intent))
            }
        };
        self.log.add(&self.entry(intent, done)).await?;
        self.log.say(&info, details.as_ref(), INDIGO_500).await;
        Ok(Carried::as_status(ActionStatus::Done))
    }

    /// Asks a person for what only OneUptime AI does itself, on the case's own card.
    async fn ask(&self, intent: &Intent) -> Result<Carried, String> {
        let asked = Change {
            asked_at: Some(self.log.now),
            ..Change::to(ActionStatus::Asked, intent.decided.reason)
        };
        self.log.add(&self.entry(intent, asked)).await?;
        let title = action_title(
            intent.kind,
            ActionStatus::Asked,
            intent.target.as_deref(),
            intent.verdict,
        );
        let info = FeedMarkdown::builder()
            .lit("🤖 **")
            .text(self.log.ai_name)
            .lit(" asks a person to approve:** ")
            .text(&title)
            .lit(". ")
            .text(reason_sentence(intent.decided.reason))
            .build();
        self.log.say(&info, None, INDIGO_500).await;
        Ok(Carried::as_status(ActionStatus::Asked))
    }

    /// Leaves `intent` to a person for `reason`, on the log and on the timeline.
    async fn leave(&self, intent: &Intent, reason: ActionReason) -> Result<Carried, String> {
        self.note_left(intent, reason).await?;
        let info = FeedMarkdown::builder()
            .lit("🤖 **")
            .text(self.log.ai_name)
            .lit(" left a step for a person:** ")
            .text(&self.words_of(intent))
            .lit(". ")
            .text(reason_sentence(reason))
            .build();
        self.log.say(&info, None, INDIGO_500).await;
        Ok(Carried::as_status(ActionStatus::Left))
    }

    /// Writes on the log alone that `intent` is left to a person for `reason`: whoever calls says
    /// so on the timeline in words of its own (`recordLeft`).
    pub(super) async fn note_left(
        &self,
        intent: &Intent,
        reason: ActionReason,
    ) -> Result<(), String> {
        let left = Change::to(ActionStatus::Left, reason);
        self.log.add(&self.entry(intent, left)).await.map(|_| ())
    }

    /// The step `intent` is about, as the plan words it; what it is, when it is no step of the
    /// plan.
    fn words_of(&self, intent: &Intent) -> String {
        self.step_words(&intent.step_key).unwrap_or_else(|| {
            let target = intent.target.as_deref();
            action_title(intent.kind, ActionStatus::Left, target, intent.verdict)
        })
    }

    /// The plan's words for its step `key`.
    pub(super) fn step_words(&self, key: &str) -> Option<String> {
        let mut steps = self.plan.steps.iter();
        steps.find(|step| step.key == key).map(step_words)
    }
}

/// What OneUptime's check found of the step, for the timeline to unfold.
fn check_details(intent: &Intent) -> Option<MarkdownText> {
    let evidence = &intent.check.as_ref()?.evidence;
    let found: Vec<String> = std::iter::once(&evidence.sentence)
        .chain(&evidence.facts)
        .map(word_step_check_sentence_english_utc)
        .collect();
    let found: Vec<MarkdownArg<'_>> = found.iter().map(|line| MarkdownArg::Text(line)).collect();
    let found = FeedMarkdown::bullet_list(&found, None);
    let details = FeedMarkdown::builder().lit("What OneUptime found:\n\n");
    Some(details.markdown(&found).build())
}
