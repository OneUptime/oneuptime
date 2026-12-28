//! A playbook step that waits for approval, decided (`SecurityPlaybookRunDecision.decide`): the
//! Dashboard's Approve and Reject, and a press of them in Slack or Microsoft Teams
//! (`WorkspaceSecurityPlaybookApprovalActions.press`), make the same decision.
//!
//! The decision is one compare-and-set from Waiting for Approval on the run's status and its step
//! results, so two decisions at once decide once - the second is told the first's - and an undo
//! written while the run waited is never written over. It is recorded on the step (who, when,
//! the targets kept), in the project's audit log, and on the case's timeline with where it was
//! made; an approval queues the run; every copy of the step's approval message is refreshed
//! ([`WorkspaceMessaging::refresh_playbook_approvals`]); and OneUptime AI is nudged to take its
//! next look at the case (`SecurityCaseResponseNudge.lookNow`).
//!
//! Who may decide is part of the decision ([`decide_step`]), so the case's page, a chat, the list
//! of approvals and the API ask the same: whether the person may change this run.
//!
//! A press from chat ([`PlatformPlaybookApprovalPresses`]) is decided only when everything about
//! it holds, as Node held it: the member may change playbook runs and read the case, the step
//! still waits on what the message showed (its id and the digest of what it proposed), and
//! approving takes somebody other than whoever started the run. Everything else is answered
//! with what to do instead.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::workspace_messaging::WorkspaceMessaging;
use ou_db_pg::{
    find_table, DatabaseRequestType, DbError, InteractionProps, PgRow, PgService, RecordChange,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::member_name;
use ou_model_hooks::runbook_access::{is_blocked_from_starting, RUNBOOK_RUN_REFUSED_MESSAGE};
use ou_notifications::chat_members::{read_as_member, ChatRecordKind, ChatRefusal};
use ou_notifications::playbook_approval::{
    action_of, action_title, read_run_approval, target_field, ApprovalAnswer, ApprovalPress,
    ApprovalTargetView, ApprovalWords, ApproveSomeForm, FormTarget, PlaybookApprovalEvidenceReader,
    PlaybookApprovalPresses, PressOutcome, RunApproval, Standing, StoredRun, REJECT,
    SUBMIT_APPROVE_SOME, VIEW_APPROVE_SOME,
};
use ou_notifications::workspace_message_time;
use ou_wire::ExceptionCode;
use ou_workers::executors::owner_notifications::load_user_language;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::caller::principal_of;
use crate::security_case_ai_response::nudge_ai_look_now;
use crate::security_data::SELF_APPROVAL_REFUSED_MESSAGE;
use crate::security_data_hooks::common::{enqueue, worker_job};
use crate::security_data_hooks::network_address_block;
use crate::security_data_hooks::security_case::RUN_PLAYBOOK_JOB_NAME;
use crate::security_protected_addresses::ProtectedAddresses;
use crate::security_threat_intel_lookup::find_active_indicators_by_values;
use crate::PlatformError;

/// `RUN_NOT_FOUND_MESSAGE`.
pub const RUN_NOT_FOUND_MESSAGE: &str = "Playbook run not found.";
/// `RUN_CHANGE_REFUSED_MESSAGE`: caller can see the run, but cannot approve, reject, or undo it.
pub const RUN_CHANGE_REFUSED_MESSAGE: &str =
    "You do not have permission to approve, reject or undo the steps of this playbook run.";
/// What deciding on a run that does not wait is refused with.
pub const NOT_WAITING_MESSAGE: &str =
    "This run is not waiting for an approval: somebody may have decided already.";
/// `APPROVAL_CHANGED_MESSAGE`: a decision asked about another step, or other targets, than the
/// run waits on now.
pub const APPROVAL_CHANGED_MESSAGE: &str = "This step changed after you were asked about it, so nothing was decided. Refresh to see it as it is now.";
/// The compare-and-set lost: somebody decided first.
pub const DECIDED_A_MOMENT_AGO_MESSAGE: &str =
    "Somebody decided on this step a moment ago. Refresh to see what they chose.";
const STEP_MISSING_MESSAGE: &str = "The step waiting for approval is missing.";
const KEEP_AT_LEAST_ONE_MESSAGE: &str =
    "Keep at least one target to approve the step, or reject it.";
/// What a member who may not decide is told, before anything of the approval
/// (`WorkspaceSecurityPlaybookApprovalActions.authorize`).
const MAY_NOT_DECIDE: &str = "It takes a role that can run security playbooks: Project Owner, Project Admin, Security Admin, Security Member, or a role that can edit playbook runs.";

const WAITING_FOR_APPROVAL: &str = "Waiting for Approval";
const PROPOSED: &str = "Proposed";
const LEFT_OUT: &str = "Left Out";
const GREEN_500: &str = "#22c55e";
const RED_500: &str = "#ef4444";

/// One decision on the step a run waits on.
#[derive(Debug, Clone)]
pub struct StepDecision<'a> {
    pub project_id: Uuid,
    pub run_id: Uuid,
    /// Who decides.
    pub user_id: Uuid,
    pub approved: bool,
    /// Why, as they wrote it; empty for none.
    pub comment: &'a str,
    /// Approved: the targets kept. Every target the step proposes when `None`.
    pub targets: Option<&'a [String]>,
    /// What the decision was asked about - a chat's message: the step's id and the digest of what
    /// it proposed. A run that waits on another step, or on other targets, is decided on by
    /// nobody from it.
    pub expected: Option<(&'a str, &'a str)>,
    /// Where it was decided, when not in OneUptime: "Slack", "Microsoft Teams".
    pub from: Option<&'a str>,
    /// Optional hooked `PgService` and caller `InteractionProps` to record the Update in the
    /// project's audit log (`SecurityPlaybookRunDecision.recordInAuditLog`).
    pub audit: Option<(&'a PgService, &'a InteractionProps)>,
}

/// Security-domain evidence reader for Slack/Teams playbook approval messages
/// (`SecurityPlaybookApprovalReader.readThreatIntelValues` & `readNotOwnAddresses`).
#[derive(Clone)]
pub struct PlatformPlaybookApprovalEvidenceReader {
    clickhouse: Option<ClickHouseClient>,
    protected_addresses: Arc<ProtectedAddresses>,
}

impl std::fmt::Debug for PlatformPlaybookApprovalEvidenceReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlatformPlaybookApprovalEvidenceReader")
            .field("has_clickhouse", &self.clickhouse.is_some())
            .finish_non_exhaustive()
    }
}

impl PlatformPlaybookApprovalEvidenceReader {
    /// Builds an evidence reader backed by ClickHouse (for threat intel) and `protected_addresses`
    /// (for checking whether proposed block addresses belong to the project).
    pub fn new(
        clickhouse: Option<ClickHouseClient>,
        protected_addresses: Arc<ProtectedAddresses>,
    ) -> Self {
        Self {
            clickhouse,
            protected_addresses,
        }
    }
}

#[async_trait]
impl PlaybookApprovalEvidenceReader for PlatformPlaybookApprovalEvidenceReader {
    async fn threat_intel_values(
        &self,
        project_id: Uuid,
        entity_values: &[String],
        limit: usize,
    ) -> Vec<String> {
        let Some(ref ch) = self.clickhouse else {
            return Vec::new();
        };
        if entity_values.is_empty() || limit == 0 {
            return Vec::new();
        }
        let lookup_values: Vec<String> = entity_values
            .iter()
            .map(|v| v.trim().to_lowercase())
            .filter(|v| !v.is_empty())
            .collect();
        if lookup_values.is_empty() {
            return Vec::new();
        }
        let indicators = match find_active_indicators_by_values(
            ch,
            &project_id.to_string(),
            &lookup_values,
            Utc::now(),
        )
        .await
        {
            Ok(indicators) => indicators,
            Err(error) => {
                tracing::error!(
                    project_id = %project_id,
                    error = %error,
                    "SecurityPlaybookApprovalReader: could not ask threat intel about a case"
                );
                return Vec::new();
            }
        };
        let known: HashSet<String> = indicators
            .iter()
            .map(|ind| ind.matched_value().trim().to_lowercase())
            .collect();
        entity_values
            .iter()
            .filter(|val| known.contains(&val.trim().to_lowercase()))
            .take(limit)
            .map(|val| val.trim().to_owned())
            .collect()
    }

    async fn not_own_addresses(
        &self,
        project_id: Uuid,
        proposed_values: &[String],
        limit: usize,
    ) -> Vec<String> {
        let mut not_own = Vec::new();
        for value in proposed_values {
            if not_own.len() >= limit {
                break;
            }
            let Some(block) = network_address_block::parse(value) else {
                continue;
            };
            let check = self
                .protected_addresses
                .find_protection(project_id, &block)
                .await;
            if check.protection.is_none() && check.unread_sources.is_empty() {
                not_own.push(value.clone());
            }
        }
        not_own
    }
}

/// What a decision came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepDecided {
    /// The run's status now: Queued, or Cancelled.
    pub status: &'static str,
    /// The targets the step acts on.
    pub kept: Vec<String>,
}

fn internal(error: sqlx::Error) -> PlatformError {
    PlatformError::Internal(error.to_string())
}

/// A list stored as JSON, or as the JSON text of one.
fn stored_list(value: Option<&Value>) -> Vec<Value> {
    match value {
        Some(Value::Array(items)) => items.clone(),
        Some(Value::String(text)) => match serde_json::from_str::<Value>(text.trim()) {
            Ok(Value::Array(items)) => items,
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

fn text_of<'v>(value: &'v Value, key: &str) -> Option<&'v str> {
    value.get(key).and_then(Value::as_str)
}

/// A target's key, as an approver's kept values are read against it (`securityEntityKey`).
fn target_key(target: &Value) -> String {
    text_of(target, "value")
        .unwrap_or_default()
        .trim()
        .to_lowercase()
}

/// The values of the targets in `state`.
fn values_in(targets: Option<&Vec<Value>>, state: &str) -> Vec<String> {
    targets
        .into_iter()
        .flatten()
        .filter(|target| text_of(target, "state") == Some(state))
        .filter_map(|target| text_of(target, "value").map(str::to_owned))
        .collect()
}

/// The step's targets as the approver left them (`keepTargets`): a proposed target not kept is
/// Left Out. An approver only leaves targets out - one the step did not propose is refused - and
/// keeps at least one.
fn keep_targets(
    targets: Option<&Vec<Value>>,
    kept: Option<&[String]>,
) -> Result<Option<Vec<Value>>, PlatformError> {
    let (Some(targets), Some(kept)) = (targets, kept) else {
        return Ok(targets.cloned());
    };
    let proposed: Vec<&Value> = targets
        .iter()
        .filter(|target| text_of(target, "state") == Some(PROPOSED))
        .collect();
    if proposed.is_empty() {
        return Ok(Some(targets.clone()));
    }
    let mut wanted: Vec<String> = Vec::new();
    for value in kept {
        let value = value.trim().to_lowercase();
        if !value.is_empty() && !wanted.contains(&value) {
            wanted.push(value);
        }
    }
    for value in &wanted {
        if !proposed.iter().any(|target| target_key(target) == *value) {
            return Err(PlatformError::BadData(format!(
                "\"{value}\" is not one of this step's targets. An approver can leave targets out, never add one."
            )));
        }
    }
    if wanted.is_empty() {
        return Err(PlatformError::BadData(KEEP_AT_LEAST_ONE_MESSAGE.to_owned()));
    }
    Ok(Some(
        targets
            .iter()
            .map(|target| {
                let mut target = target.clone();
                if text_of(&target, "state") == Some(PROPOSED)
                    && !wanted.contains(&target_key(&target))
                {
                    if let Some(object) = target.as_object_mut() {
                        object.insert("state".to_owned(), json!(LEFT_OUT));
                    }
                }
                target
            })
            .collect(),
    ))
}

/// Entity values as code, one after another (`valueList`).
fn value_list(values: &[String]) -> MarkdownText {
    let codes: Vec<MarkdownText> = values
        .iter()
        .map(|value| FeedMarkdown::code(value))
        .collect();
    let args: Vec<MarkdownArg<'_>> = codes.iter().map(MarkdownArg::from).collect();
    FeedMarkdown::join(&args, ", ")
}

/// The line a decision writes on the case's timeline (`approvalDecidedMarkdown`).
fn approval_decided_markdown(
    playbook_name: &str,
    step_number: usize,
    step_title: &str,
    approved: bool,
    kept: &[String],
    left_out: &[String],
    from: Option<&str>,
) -> String {
    let number = step_number.to_string();
    let from = from
        .map(|from| FeedMarkdown::builder().lit(", from ").text(from).build())
        .unwrap_or_default();
    if !approved {
        return FeedMarkdown::builder()
            .lit("👎 Rejected step ")
            .text(&number)
            .lit(" (")
            .text(step_title)
            .lit(") of playbook **")
            .text(playbook_name)
            .lit("**")
            .markdown(&from)
            .lit(", which ends the run.")
            .build()
            .to_string();
    }
    let for_targets = if kept.is_empty() {
        MarkdownText::default()
    } else {
        let list = value_list(kept);
        FeedMarkdown::builder().lit(" for ").markdown(&list).build()
    };
    let leaving_out = if left_out.is_empty() {
        MarkdownText::default()
    } else {
        let list = value_list(left_out);
        FeedMarkdown::builder()
            .lit(", leaving out ")
            .markdown(&list)
            .build()
    };
    FeedMarkdown::builder()
        .lit("👍 Approved step ")
        .text(&number)
        .lit(" (")
        .text(step_title)
        .lit(") of playbook **")
        .text(playbook_name)
        .lit("**")
        .markdown(&for_targets)
        .markdown(&leaving_out)
        .markdown(&from)
        .lit(".")
        .build()
        .to_string()
}

/// Verifies the caller's `props` may read `run_id` inside `project_id` AND read its linked
/// `SecurityCase` (`SecurityPlaybookRunAPI.readApproval`): a run or case the caller cannot see
/// is refused with 404 [`RUN_NOT_FOUND_MESSAGE`].
pub async fn assert_playbook_run_readable(
    service: &PgService,
    project_id: Uuid,
    run_id: Uuid,
    props: &InteractionProps,
) -> Result<(), PlatformError> {
    let run_table = find_table("SecurityPlaybookRun")
        .ok_or_else(|| PlatformError::Internal("Unknown table: SecurityPlaybookRun".to_string()))?;
    let select = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("projectId".to_string(), Value::Bool(true)),
        ("securityCaseId".to_string(), Value::Bool(true)),
    ]);
    let row = match service
        .find_one_by_id(run_table, run_id, Some(&select), props)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None)
        | Err(
            DbError::NotAuthorized(_)
            | DbError::Forbidden(_)
            | DbError::NotFound(_)
            | DbError::TenantNotFound(_),
        ) => {
            return Err(PlatformError::NotFound(RUN_NOT_FOUND_MESSAGE.to_owned()));
        }
        Err(err) => return Err(crate::dashboards_integrations::map_db_error(err)),
    };
    let row_project = row
        .get("projectId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok());
    if row_project != Some(project_id) {
        return Err(PlatformError::NotFound(RUN_NOT_FOUND_MESSAGE.to_owned()));
    }
    if let Some(case_id) = row
        .get("securityCaseId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
    {
        let case_table = find_table("SecurityCase")
            .ok_or_else(|| PlatformError::Internal("Unknown table: SecurityCase".to_string()))?;
        let case_sel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        let case_visible = match service
            .find_one_by_id(case_table, case_id, Some(&case_sel), props)
            .await
        {
            Ok(Some(case_row)) => {
                case_row
                    .get("projectId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s.trim()).ok())
                    == Some(project_id)
            }
            Ok(None)
            | Err(
                DbError::NotAuthorized(_)
                | DbError::Forbidden(_)
                | DbError::NotFound(_)
                | DbError::TenantNotFound(_),
            ) => false,
            Err(err) => return Err(crate::dashboards_integrations::map_db_error(err)),
        };
        if !case_visible {
            return Err(PlatformError::NotFound(RUN_NOT_FOUND_MESSAGE.to_owned()));
        }
    }
    Ok(())
}

/// The UUID `row` holds in `key`.
fn uuid_of(row: &Map<String, Value>, key: &str) -> Option<Uuid> {
    let text = row.get(key).and_then(Value::as_str)?;
    Uuid::parse_str(text.trim()).ok()
}

/// What a read or a check of the caller's permissions says no with: they reach none of what was
/// asked for.
const fn is_a_no(error: &DbError) -> bool {
    matches!(
        error,
        DbError::NotAuthorized(_)
            | DbError::Forbidden(_)
            | DbError::NotFound(_)
            | DbError::TenantNotFound(_)
    )
}

/// `names` as a select.
fn columns(names: &[&str]) -> Map<String, Value> {
    names
        .iter()
        .map(|name| ((*name).to_string(), Value::Bool(true)))
        .collect()
}

/// Of the security cases `cases` of `project_id`, those the caller's `props` may read.
async fn readable_cases(
    service: &PgService,
    project_id: Uuid,
    cases: &HashSet<Uuid>,
    props: &InteractionProps,
) -> Result<HashSet<Uuid>, PlatformError> {
    if cases.is_empty() {
        return Ok(HashSet::new());
    }
    let table = find_table("SecurityCase")
        .ok_or_else(|| PlatformError::Internal("Unknown table: SecurityCase".to_string()))?;
    let wanted: Vec<String> = cases.iter().map(ToString::to_string).collect();
    let query = Map::from_iter([
        ("projectId".to_string(), json!(project_id.to_string())),
        (
            "_id".to_string(),
            json!({ "_type": "Includes", "value": wanted }),
        ),
    ]);
    let select = columns(&["_id"]);
    let limit = u32::try_from(cases.len()).unwrap_or(u32::MAX);
    let read = service.find_by(table, query, Some(&select), None, 0, limit, props, false);
    match read.await {
        Ok(found) => Ok(found
            .rows
            .iter()
            .filter_map(|case| uuid_of(case, "_id"))
            .collect()),
        Err(error) if is_a_no(&error) => Ok(HashSet::new()),
        Err(error) => Err(crate::dashboards_integrations::map_db_error(error)),
    }
}

/// Of the runs `run_ids` of `project_id`, those whose steps the caller's `props` may approve,
/// reject and undo (`SecurityPlaybookRunDecision.readRun`): the runs an update of theirs would
/// write - the labels and the Owned scope of their roles and the blocks of their teams count, as
/// on the case's page - on a case they may read. A list of runs asks it of all of them at once, a
/// decision of its own run.
pub async fn changeable_playbook_runs(
    service: &PgService,
    project_id: Uuid,
    run_ids: &[Uuid],
    props: &InteractionProps,
) -> Result<HashSet<Uuid>, PlatformError> {
    let table = find_table("SecurityPlaybookRun")
        .ok_or_else(|| PlatformError::Internal("Unknown table: SecurityPlaybookRun".to_string()))?;
    let select = columns(&["_id", "projectId", "securityCaseId"]);
    let found = match service
        .find_updatable_by_ids(table, run_ids, &select, props)
        .await
    {
        Ok(rows) => rows,
        Err(error) if is_a_no(&error) => return Ok(HashSet::new()),
        Err(error) => return Err(crate::dashboards_integrations::map_db_error(error)),
    };
    let runs: Vec<(Uuid, Option<Uuid>)> = found
        .iter()
        .filter(|run| uuid_of(run, "projectId") == Some(project_id))
        .filter_map(|run| Some((uuid_of(run, "_id")?, uuid_of(run, "securityCaseId"))))
        .collect();
    let cases: HashSet<Uuid> = runs.iter().filter_map(|(_, case)| *case).collect();
    let read = readable_cases(service, project_id, &cases, props).await?;
    Ok(runs
        .into_iter()
        .filter(|(_, case)| case.is_none_or(|case| read.contains(&case)))
        .map(|(run, _)| run)
        .collect())
}

/// Refuses a caller whose `props` may not approve, reject or undo the steps of the run `run_id` of
/// `project_id` ([`changeable_playbook_runs`]): with [`RUN_NOT_FOUND_MESSAGE`] when they may not
/// read it or its case, else with [`RUN_CHANGE_REFUSED_MESSAGE`].
pub async fn assert_playbook_run_updatable(
    service: &PgService,
    project_id: Uuid,
    run_id: Uuid,
    props: &InteractionProps,
) -> Result<(), PlatformError> {
    let changeable = changeable_playbook_runs(service, project_id, &[run_id], props).await?;
    if changeable.contains(&run_id) {
        return Ok(());
    }
    assert_playbook_run_readable(service, project_id, run_id, props).await?;
    Err(PlatformError::NotAuthorized(
        RUN_CHANGE_REFUSED_MESSAGE.to_owned(),
    ))
}

/// Decides the step the run waits on (`SecurityPlaybookRunDecision.decide`), on PostgreSQL. The
/// decision itself asks whether whoever makes it may change this run
/// ([`assert_playbook_run_updatable`]), wherever they make it, and one that does not say in
/// `audit` who they are is refused. A run that is not there, or that they may not read, is refused
/// with [`PlatformError::NotFound`], one they may not change with [`PlatformError::NotAuthorized`],
/// and one that cannot be decided so with [`PlatformError::BadData`], in the Dashboard's words.
pub async fn decide_step(
    pool: &PgPool,
    messaging: Option<&Arc<dyn WorkspaceMessaging>>,
    decision: &StepDecision<'_>,
) -> Result<StepDecided, PlatformError> {
    let Some((service, props)) = decision.audit else {
        return Err(PlatformError::NotAuthorized(
            RUN_CHANGE_REFUSED_MESSAGE.to_owned(),
        ));
    };
    assert_playbook_run_updatable(service, decision.project_id, decision.run_id, props).await?;
    let row = sqlx::query(
        r#"SELECT "status", "steps", "stepResults", "currentStepIndex"::bigint AS "current",
                  "triggeredByUserId", "securityCaseId", "playbookName"
           FROM "SecurityPlaybookRun"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(decision.run_id)
    .bind(decision.project_id)
    .fetch_optional(pool)
    .await
    .map_err(internal)?
    .ok_or_else(|| PlatformError::NotFound(RUN_NOT_FOUND_MESSAGE.to_owned()))?;

    let status: Option<String> = row.try_get("status").map_err(internal)?;
    if status.as_deref() != Some(WAITING_FOR_APPROVAL) {
        return Err(PlatformError::BadData(NOT_WAITING_MESSAGE.to_owned()));
    }
    let started_by: Option<Uuid> = row.try_get("triggeredByUserId").map_err(internal)?;
    if decision.approved && started_by == Some(decision.user_id) {
        return Err(PlatformError::BadData(
            SELF_APPROVAL_REFUSED_MESSAGE.to_owned(),
        ));
    }
    let steps_value: Option<Value> = row.try_get("steps").map_err(internal)?;
    let stored_results: Option<Value> = row.try_get("stepResults").map_err(internal)?;
    let current: Option<i64> = row.try_get("current").map_err(internal)?;
    let steps = stored_list(steps_value.as_ref());
    let index = usize::try_from(current.unwrap_or(0).max(0)).unwrap_or(0);
    let Some(step) = steps.get(index) else {
        return Err(PlatformError::BadData(STEP_MISSING_MESSAGE.to_owned()));
    };
    let Some(step_id) = text_of(step, "id") else {
        return Err(PlatformError::BadData(STEP_MISSING_MESSAGE.to_owned()));
    };
    let action = text_of(step, "action").unwrap_or_default();

    // One result per step, in step order, each matched to its step by id (`readStepResults`).
    let stored = stored_list(stored_results.as_ref());
    let mut results: Vec<Value> = steps
        .iter()
        .map(|each| {
            let id = text_of(each, "id").unwrap_or_default();
            stored
                .iter()
                .find(|result| text_of(result, "stepId") == Some(id))
                .cloned()
                .unwrap_or_else(|| {
                    json!({
                        "stepId": id,
                        "action": text_of(each, "action").unwrap_or_default(),
                        "status": "Pending"
                    })
                })
        })
        .collect();
    let Some(result) = results.get(index).cloned() else {
        return Err(PlatformError::BadData(STEP_MISSING_MESSAGE.to_owned()));
    };
    let targets: Option<Vec<Value>> = result.get("targets").and_then(Value::as_array).cloned();

    if let Some((expected_step, expected_digest)) = decision.expected {
        let digest = ou_notifications::playbook_approval::targets_digest(
            action,
            step.pointer("/config/connectionId"),
            targets.as_deref().unwrap_or_default(),
        );
        if step_id != expected_step || digest != expected_digest {
            return Err(PlatformError::BadData(APPROVAL_CHANGED_MESSAGE.to_owned()));
        }
    }
    if decision.approved {
        assert_may_start_runbook_of(step, decision.project_id, service, props).await?;
    }

    let targets = if decision.approved {
        keep_targets(targets.as_ref(), decision.targets)?
    } else {
        targets
    };
    let kept = values_in(targets.as_ref(), PROPOSED);
    let left_out = values_in(targets.as_ref(), LEFT_OUT);
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);

    let mut decided = match result {
        Value::Object(object) => object,
        _ => Map::new(),
    };
    decided.insert(
        "status".to_owned(),
        json!(if decision.approved {
            "Pending"
        } else {
            "Rejected"
        }),
    );
    if !decision.approved {
        decided.insert("completedAt".to_owned(), json!(now));
    }
    if let Some(targets) = &targets {
        decided.insert("targets".to_owned(), json!(targets));
    }
    let mut approval = Map::new();
    approval.insert(
        "decision".to_owned(),
        json!(if decision.approved {
            "Approved"
        } else {
            "Rejected"
        }),
    );
    approval.insert(
        "decidedByUserId".to_owned(),
        json!(decision.user_id.to_string()),
    );
    approval.insert("decidedAt".to_owned(), json!(now));
    if !decision.comment.is_empty() {
        approval.insert("comment".to_owned(), json!(decision.comment));
    }
    if decision.approved && targets.is_some() {
        approval.insert("targets".to_owned(), json!(kept));
    }
    decided.insert("approval".to_owned(), Value::Object(approval));
    if let Some(slot) = results.get_mut(index) {
        *slot = Value::Object(decided);
    }
    let new_status = if decision.approved {
        "Queued"
    } else {
        "Cancelled"
    };

    let results = Value::Array(results);

    // The step results are part of the compare: an undo written while the run waited is never
    // written over with the copy read here.
    let swapped = sqlx::query(
        r#"UPDATE "SecurityPlaybookRun"
           SET "status" = $1,
               "stepResults" = $2,
               "completedAt" = CASE WHEN $3 THEN NOW() ELSE "completedAt" END,
               "version" = COALESCE("version", 0) + 1,
               "updatedAt" = NOW()
           WHERE "_id" = $4 AND "projectId" = $5 AND "deletedAt" IS NULL
             AND "status" = 'Waiting for Approval'
             AND "stepResults" IS NOT DISTINCT FROM $6"#,
    )
    .bind(new_status)
    .bind(&results)
    .bind(!decision.approved)
    .bind(decision.run_id)
    .bind(decision.project_id)
    .bind(&stored_results)
    .execute(pool)
    .await
    .map_err(internal)?
    .rows_affected()
        == 1;
    if !swapped {
        return Err(PlatformError::BadData(
            DECIDED_A_MOMENT_AGO_MESSAGE.to_owned(),
        ));
    }

    if let Some((service, props)) = decision.audit {
        if let Some(table) = find_table("SecurityPlaybookRun") {
            let run = |status: &str, results: Value| {
                PgRow::from_iter([
                    ("status".to_string(), json!(status)),
                    ("stepResults".to_string(), results),
                ])
            };
            let before = run("Waiting for Approval", json!(stored_results));
            let decided = RecordChange::new(
                decision.run_id,
                Some(decision.project_id),
                Some(before),
                run(new_status, results),
            );
            service
                .record_update_in_audit_log(table, decided, props)
                .await;
        }
    }

    let case_id: Option<Uuid> = row.try_get("securityCaseId").map_err(internal)?;
    let playbook_name: Option<String> = row.try_get("playbookName").map_err(internal)?;
    if let Some(case_id) = case_id {
        let line = approval_decided_markdown(
            playbook_name.as_deref().unwrap_or_default(),
            index + 1,
            action_title(action),
            decision.approved,
            if targets.is_some() {
                kept.as_slice()
            } else {
                &[]
            },
            if targets.is_some() {
                left_out.as_slice()
            } else {
                &[]
            },
            decision.from,
        );
        let more = (!decision.comment.is_empty())
            .then(|| FeedMarkdown::multiline_text(decision.comment).to_string());
        if let Err(error) = sqlx::query(
            r#"INSERT INTO "SecurityCaseFeed" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "securityCaseId",
                   "feedInfoInMarkdown", "moreInformationInMarkdown", "securityCaseFeedEventType",
                   "displayColor", "postedAt", "userId", "createdByUserId", "createdByActorType"
               )
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, 'ApprovalDecided', $6, NOW(), $7, $7,
                       'User')"#,
        )
        .bind(Uuid::now_v7())
        .bind(decision.project_id)
        .bind(case_id)
        .bind(&line)
        .bind(more)
        .bind(if decision.approved {
            GREEN_500
        } else {
            RED_500
        })
        .bind(decision.user_id)
        .execute(pool)
        .await
        {
            tracing::error!(run_id = %decision.run_id, error = %error, "SecurityPlaybookRunDecision: the decision could not be written on the case's timeline");
        }
    }

    if decision.approved {
        // Without a key: the job that asked for the approval may not have ended yet. What cannot be
        // queued the recovery sweep queues within a couple of minutes.
        let job = worker_job(
            RUN_PLAYBOOK_JOB_NAME,
            json!({ "projectId": decision.project_id, "runId": decision.run_id }),
            Duration::ZERO,
            None,
        );
        let what = format!(
            "SecurityPlaybookRunDecision: the approved run {} could not be queued:",
            decision.run_id
        );
        enqueue(Some(pool), &job, &what).await;
    }

    // Every copy of the step's approval message says who decided and what came of it, wherever
    // it was decided.
    if let Some(messaging) = messaging {
        let messaging = Arc::clone(messaging);
        let (project_id, run_id) = (decision.project_id.to_string(), decision.run_id.to_string());
        ou_runtime::requests::spawn(async move {
            messaging
                .refresh_playbook_approvals(&project_id, &run_id)
                .await;
        });
    }

    // A step OneUptime AI asked about, decided: nudge it to take its next look now
    // (`SecurityCaseResponseNudge.lookNow`).
    if let Some(case_id) = case_id {
        nudge_ai_look_now(pool, decision.project_id, case_id, Utc::now()).await;
    }

    Ok(StepDecided {
        status: new_status,
        kept,
    })
}

/// Approving a step that runs a runbook starts it, so a block that takes the runbook away from
/// whoever decides refuses it, as it refuses the approval of a fix that starts one.
async fn assert_may_start_runbook_of(
    step: &Value,
    project_id: Uuid,
    service: &PgService,
    props: &InteractionProps,
) -> Result<(), PlatformError> {
    let named = step.pointer("/config/runbookId").and_then(Value::as_str);
    let Some(runbook) = named.and_then(|id| Uuid::parse_str(id.trim()).ok()) else {
        return Ok(());
    };
    let is_blocked = is_blocked_from_starting(service, project_id, runbook, props)
        .await
        .map_err(crate::dashboards_integrations::map_db_error)?;
    if is_blocked {
        return Err(PlatformError::NotAuthorized(
            RUNBOOK_RUN_REFUSED_MESSAGE.to_owned(),
        ));
    }
    Ok(())
}

/// Reads the approval of the step a press is about, as the run stands now.
async fn read_approval(
    pool: &PgPool,
    project_id: Uuid,
    run_id: Uuid,
    step_index: u32,
) -> Result<Option<RunApproval>, sqlx::Error> {
    let Some(row) = sqlx::query(
        r#"SELECT "securityCaseId", "securityPlaybookId", "securityAutomaticResponsePolicyId",
                  "trigger", "status", "steps", "stepResults", "triggeredByUserId", "playbookName"
           FROM "SecurityPlaybookRun"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };
    let status: Option<String> = row.try_get("status")?;
    let trigger: Option<String> = row.try_get("trigger")?;
    let steps: Option<Value> = row.try_get("steps")?;
    let results: Option<Value> = row.try_get("stepResults")?;
    let playbook_name: Option<String> = row.try_get("playbookName")?;
    let null = Value::Null;
    let approval = read_run_approval(
        &StoredRun {
            project_id,
            run_id,
            security_case_id: row.try_get("securityCaseId")?,
            security_playbook_id: row.try_get("securityPlaybookId")?,
            automatic_response_policy_id: row.try_get("securityAutomaticResponsePolicyId")?,
            trigger: trigger.as_deref().unwrap_or_default(),
            status: status.as_deref().unwrap_or_default(),
            steps: steps.as_ref().unwrap_or(&null),
            step_results: results.as_ref().unwrap_or(&null),
            started_by: row.try_get("triggeredByUserId")?,
            playbook_name: playbook_name.as_deref().unwrap_or_default(),
        },
        step_index,
    );
    // A case that is gone: nothing to decide on.
    if let Some(approval) = &approval {
        let case: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "SecurityCase"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(approval.round.security_case_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await?;
        if case.is_none() {
            return Ok(None);
        }
    }
    Ok(approval)
}

/// The presses of a playbook step's approval buttons in Slack and Microsoft Teams, decided by
/// the run's own decision ([`decide_step`]) as the member who pressed.
#[derive(Clone)]
pub struct PlatformPlaybookApprovalPresses {
    pool: PgPool,
    service: Arc<PgService>,
    messaging: Option<Arc<dyn WorkspaceMessaging>>,
}

impl std::fmt::Debug for PlatformPlaybookApprovalPresses {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlatformPlaybookApprovalPresses")
            .finish_non_exhaustive()
    }
}

impl PlatformPlaybookApprovalPresses {
    /// Presses decided on `pool`, the case read through `service` - the hooked service, which
    /// holds a read to the member's permissions, labels and blocks.
    pub fn new(pool: PgPool, service: Arc<PgService>) -> Self {
        Self {
            pool,
            service,
            messaging: None,
        }
    }

    /// Draws every copy of a decided step's message again through `messaging`.
    pub fn with_workspace_messaging(mut self, messaging: Arc<dyn WorkspaceMessaging>) -> Self {
        self.messaging = Some(messaging);
        self
    }

    /// How a message names whoever decided, and when, in UTC.
    async fn decided(
        &self,
        decided_by: Option<Uuid>,
        decided_at: Option<chrono::DateTime<Utc>>,
    ) -> (String, String) {
        let mut person = String::new();
        if let Some(user_id) = decided_by {
            if let Ok(Some(row)) =
                sqlx::query(r#"SELECT "name", "email" FROM "User" WHERE "_id" = $1"#)
                    .bind(user_id)
                    .fetch_optional(&self.pool)
                    .await
            {
                let name: Option<String> = row.try_get("name").ok().flatten();
                let email: Option<String> = row.try_get("email").ok().flatten();
                person = member_name(name.as_deref(), email.as_deref());
            }
        }
        let time = workspace_message_time::to_plain_text(
            workspace_message_time::time(decided_at.unwrap_or_else(Utc::now)).as_ref(),
        );
        (person, time)
    }

    /// What a press that came too late is told: who decided, or that the run stopped waiting
    /// (`getLateKind`).
    async fn late(&self, standing: &Standing) -> ApprovalAnswer {
        match standing {
            Standing::Approved {
                decided_by,
                decided_at,
                ..
            } => {
                let (person, time) = self.decided(*decided_by, *decided_at).await;
                ApprovalAnswer::AlreadyApproved { person, time }
            }
            Standing::Rejected {
                decided_by,
                decided_at,
            } => {
                let (person, time) = self.decided(*decided_by, *decided_at).await;
                ApprovalAnswer::AlreadyRejected { person, time }
            }
            _ => ApprovalAnswer::NoLongerWaiting,
        }
    }
}

#[async_trait]
impl PlaybookApprovalPresses for PlatformPlaybookApprovalPresses {
    async fn press(&self, press: ApprovalPress<'_>) -> PressOutcome {
        let round = press.round;
        let member = press.member;
        // Whoever presses is answered in the language of their account.
        let language = load_user_language(&self.pool, member.user_id).await;
        let words = ApprovalWords::in_language(language.as_deref());
        let refused = |answer: ApprovalAnswer| PressOutcome::Refused(words.answer(&answer));
        let read = match read_approval(&self.pool, round.project_id, round.run_id, round.step_index)
            .await
        {
            Ok(read) => read,
            Err(error) => {
                tracing::error!(run_id = %round.run_id, error = %error, "A chat press on a playbook step could not be read");
                return refused(ApprovalAnswer::CouldNotCheck);
            }
        };
        // The run, its step or its case is gone: nothing to decide on.
        let Some(read) = read.filter(|read| read.round.security_case_id == round.security_case_id)
        else {
            return refused(ApprovalAnswer::NoLongerWaiting);
        };
        let action = action_of(press.action_id);

        // Who may press, before anything about the approval is told them: the run's update
        // permission, as the Dashboard's Approve asks, and a read of the case itself.
        let may_change_runs = member.props.is_master_admin
            || principal_of(&member.props).is_some_and(|principal| {
                principal.may("SecurityPlaybookRun", DatabaseRequestType::Update)
            });
        if !may_change_runs {
            return PressOutcome::Refused(format!(
                "You do not have permission to {action}. {MAY_NOT_DECIDE}"
            ));
        }
        if let Err(refusal) = read_as_member(
            &self.service,
            &self.pool,
            member,
            ChatRecordKind::SecurityCase,
            read.round.security_case_id,
            &[],
            action,
        )
        .await
        {
            return match refusal {
                // What they may not do, or a read that failed and asks them to try again.
                ChatRefusal::Said(text) | ChatRefusal::Unavailable(text) => {
                    PressOutcome::Refused(text)
                }
                ChatRefusal::NotConnected => refused(ApprovalAnswer::CouldNotCheck),
            };
        }
        // Hold the press to the run's own label/team/owned update scope (`readRun`).
        if let Err(error) = assert_playbook_run_updatable(
            &self.service,
            round.project_id,
            round.run_id,
            &member.props,
        )
        .await
        {
            return match error {
                PlatformError::NotFound(_) => refused(ApprovalAnswer::NoLongerWaiting),
                PlatformError::NotAuthorized(msg)
                | PlatformError::Refused {
                    code: ExceptionCode::PaymentRequiredException,
                    message: msg,
                } => PressOutcome::Refused(msg),
                _ => refused(ApprovalAnswer::CouldNotCheck),
            };
        }

        // Somebody got there first, or the run stopped waiting.
        if read.standing != Standing::Waiting {
            return refused(self.late(&read.standing).await);
        }
        // Still waiting - but not on what the message showed.
        if read.round.step_id != round.step_id || read.round.targets_digest != round.targets_digest
        {
            return refused(ApprovalAnswer::Changed);
        }
        let is_reject = press.action_id == REJECT;
        // A run a person started is approved by somebody else.
        if !is_reject && read.started_by == Some(member.user_id) {
            return refused(ApprovalAnswer::StartedTheRun);
        }
        let proposed: Vec<String> = read.proposed().into_iter().map(str::to_owned).collect();
        if press.action_id == VIEW_APPROVE_SOME {
            let connection_name: Option<String> = match read.connection_id {
                Some(conn_id) => sqlx::query_scalar::<_, Option<String>>(
                    r#"SELECT "name" FROM "SecurityEventConnection"
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(conn_id)
                .bind(round.project_id)
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten()
                .flatten()
                .filter(|n| !n.trim().is_empty()),
                None => None,
            };
            let form_targets: Vec<FormTarget> = read
                .targets
                .iter()
                .filter(|t| t.get("state").and_then(Value::as_str) == Some("Proposed"))
                .filter_map(|t| {
                    let value = t.get("value").and_then(Value::as_str)?;
                    let reason = t.get("reason").and_then(Value::as_str);
                    let target = ApprovalTargetView::proposed(value, reason.unwrap_or_default());
                    Some(FormTarget {
                        label: words.target(&target).text,
                        value: target.value,
                    })
                })
                .collect();
            let action = words.action(&read.action, connection_name.as_deref());
            return PressOutcome::ShowForm(ApproveSomeForm {
                round: read.round.clone(),
                words,
                action: FeedMarkdown::as_markdown(&action.markdown),
                targets: form_targets,
            });
        }
        // The boxes left ticked, of the targets the step proposes now - the ones the form
        // listed, which its digest just held to.
        let kept: Option<Vec<String>> = (press.action_id == SUBMIT_APPROVE_SOME).then(|| {
            proposed
                .iter()
                .enumerate()
                .filter(|(index, _)| press.ticked.contains(&target_field(*index)))
                .map(|(_, value)| value.clone())
                .collect()
        });
        if kept.as_ref().is_some_and(Vec::is_empty) {
            return refused(ApprovalAnswer::KeepAtLeastOne);
        }

        let decision = decide_step(
            &self.pool,
            self.messaging.as_ref(),
            &StepDecision {
                project_id: round.project_id,
                run_id: round.run_id,
                user_id: member.user_id,
                approved: !is_reject,
                comment: "",
                targets: kept.as_deref(),
                expected: Some((round.step_id.as_str(), round.targets_digest.as_str())),
                from: Some(press.pressed_in.display_name()),
                audit: Some((self.service.as_ref(), &member.props)),
            },
        )
        .await;
        match decision {
            Ok(_) => PressOutcome::Decided(words.answer(if is_reject {
                &ApprovalAnswer::Rejected
            } else {
                &ApprovalAnswer::Approved
            })),
            Err(PlatformError::NotFound(_)) => refused(ApprovalAnswer::NoLongerWaiting),
            Err(PlatformError::BadData(message)) if message == APPROVAL_CHANGED_MESSAGE => {
                refused(ApprovalAnswer::Changed)
            }
            Err(PlatformError::BadData(message)) => {
                // Read again: somebody may have decided a moment before.
                match read_approval(&self.pool, round.project_id, round.run_id, round.step_index)
                    .await
                {
                    Ok(Some(now)) if now.standing != Standing::Waiting => {
                        refused(self.late(&now.standing).await)
                    }
                    _ => PressOutcome::Refused(message),
                }
            }
            Err(
                PlatformError::NotAuthorized(message)
                | PlatformError::Refused {
                    code: ExceptionCode::PaymentRequiredException,
                    message,
                },
            ) => PressOutcome::Refused(message),
            Err(error) => {
                tracing::error!(run_id = %round.run_id, error = %error, "Could not decide on a playbook step from a chat");
                refused(ApprovalAnswer::CouldNotCheck)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn targets() -> Vec<Value> {
        vec![
            json!({ "type": "User", "value": "alice@acme.com", "state": "Proposed" }),
            json!({ "type": "User", "value": "Bob@Acme.com", "state": "Proposed" }),
            json!({ "type": "User", "value": "ceo@acme.com", "state": "Protected" }),
        ]
    }

    #[test]
    fn an_approver_leaves_targets_out_and_never_adds_one() -> Result<(), PlatformError> {
        let all = targets();
        // None named: every target as it is.
        assert_eq!(keep_targets(Some(&all), None)?, Some(all.clone()));
        let kept = keep_targets(Some(&all), Some(&[" BOB@acme.com".to_owned()]))?;
        let states: Vec<Option<&str>> = kept
            .iter()
            .flatten()
            .map(|target| text_of(target, "state"))
            .collect();
        assert_eq!(
            states,
            vec![Some(LEFT_OUT), Some(PROPOSED), Some("Protected")]
        );
        assert_eq!(values_in(kept.as_ref(), PROPOSED), vec!["Bob@Acme.com"]);

        for (named, refusal) in [
            (
                vec!["mallory@acme.com".to_owned()],
                "\"mallory@acme.com\" is not one of this step's targets. An approver can leave targets out, never add one.",
            ),
            (vec!["ceo@acme.com".to_owned()], "\"ceo@acme.com\" is not one of this step's targets. An approver can leave targets out, never add one."),
            (vec![" ".to_owned()], KEEP_AT_LEAST_ONE_MESSAGE),
            (Vec::new(), KEEP_AT_LEAST_ONE_MESSAGE),
        ] {
            match keep_targets(Some(&all), Some(&named)) {
                Err(PlatformError::BadData(message)) => assert_eq!(message, refusal),
                other => assert!(other.is_err(), "{named:?}: {other:?}"),
            }
        }
        Ok(())
    }

    #[test]
    fn the_timeline_says_what_was_decided_and_where() {
        assert_eq!(
            approval_decided_markdown(
                "Contain account takeover",
                2,
                "Suspend Okta User",
                true,
                &["bob@acme.com".to_owned()],
                &["alice@acme.com".to_owned()],
                Some("Slack"),
            ),
            "👍 Approved step 2 (Suspend Okta User) of playbook **Contain account takeover** for `bob@acme.com`, leaving out `alice@acme.com`, from Slack."
        );
        assert_eq!(
            approval_decided_markdown("Contain", 1, "Block IP", false, &[], &[], None),
            "👎 Rejected step 1 (Block IP) of playbook **Contain**, which ends the run."
        );
    }
}
