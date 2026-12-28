//! A person approves, dismisses or undoes a proposal of OneUptime AI's (Node's `approve`,
//! `dismiss`, `undo` and `readForPerson` of `Server/Utils/AI/DataSecurity/DataSecurityAiProposals.ts`
//! at `9d77202ce4e`).
//!
//! - The proposal is read as the person: one they may not read, or of another project, is not
//!   found, the same either way.
//! - Approving makes the change as them, with their permissions - or, for a riskier change where
//!   the project asks two people, records their approval and waits for someone else's. A person
//!   may change a store's owners first: what they approve is then what they picked. A change two
//!   people approve is approved as it was proposed. Each press names the plan it was shown and the
//!   step it was offered as, and a plan or a step that changed since does nothing.
//! - Dismissing takes a reason, and the permission to change Data Security issues.
//! - Undoing takes a made change back, as the person; a refusal leaves it as it was.
//!
//! The changes this server makes are a store's owners and an owner rule ([`super::owners::actions`]).
//! A kind of proposal it cannot make - one a Node server proposed - is refused, and nothing is
//! done; any proposal can be dismissed. Every press is claimed from the status it was read in, so
//! two presses at once make the change once.

use super::approval_steps::{
    approval_step, approval_step_changed_message, approvals_needed, is_same_approver, ApprovalStep,
};
use super::data_type_action::{
    add_data_type_approve_refusal, add_data_type_undo_refusal, apply_add_data_type,
    read_add_data_type_changes, undo_add_data_type,
};
use super::facts::sha256_hex;
use super::finding_verdicts::{
    apply_confirm_findings, confirm_findings_approve_refusal, confirm_findings_undo_refusal,
    undo_confirm_findings,
};
use super::group_fix_actions::{
    apply_fix_group_in_cloud, apply_fix_group_in_code, fix_group_in_cloud_approve_refusal,
    fix_group_in_cloud_undo_refusal, fix_group_in_code_approve_refusal,
    fix_group_in_code_undo_refusal, read_fix_group_in_cloud_changes,
    read_fix_group_in_code_changes,
};
use super::group_timelines::on_dismissed as on_group_proposal_dismissed;
use super::owners::actions::{
    apply_owner_rule, apply_store_owners, owner_rule_approve_refusal, owner_rule_undo_refusal,
    read_store_owner_changes, store_owners_approve_refusal, store_owners_undo_refusal,
    undo_owner_rule, undo_store_owners, Maker,
};
use super::owners::proposal::OwnerRef;
use super::plan::ChangeSafety;
use super::proposals::stable_json_text;
use super::scan_tuning::{
    add_scan_exclusion_refusal, apply_add_scan_exclusion, apply_turn_off_data_type,
    turn_off_data_type_refusal, undo_add_scan_exclusion, undo_turn_off_data_type,
};
use super::scrub_action::{
    apply_scrub_telemetry, approve_refusal as scrub_approve_refusal,
    undo_refusal as scrub_undo_refusal, undo_scrub_telemetry,
};
use super::telemetry_fixes::{
    apply_telemetry_leak_fix, read_telemetry_fix_changes, telemetry_fix_approve_refusal,
    telemetry_fix_undo_refusal, undo_telemetry_leak_fix,
};
use crate::caller_guard::caller_holds_any;
use crate::data_security::feed::{
    DATA_STORE_FEED, GRAY_500, GREEN_500, ISSUE_FEED, RED_500, YELLOW_500,
};
use crate::data_security::group_fix::GroupFixDesk;
use chrono::{DateTime, Utc};
use ou_ai::code_task::CodeTaskApiState;
use ou_database_agent::js::{is_js_uuid, utf16_prefix};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::{create_feed_item, FeedItem};
use ou_model_hooks::DashboardUrl;
use ou_runtime::again::until_it_works;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// The longest reason a dismissal keeps (`MAX_DISMISS_REASON_LENGTH`).
pub const MAX_DISMISS_REASON_LENGTH: usize = 500;
/// `PROPOSAL_JUST_ACTED_ON_MESSAGE`: why a press lost to someone else's.
pub const PROPOSAL_JUST_ACTED_ON_MESSAGE: &str =
    "Someone else just acted on this proposal. Refresh to see where it stands.";
/// `PROPOSAL_NOT_FOUND_MESSAGE`.
pub const PROPOSAL_NOT_FOUND_MESSAGE: &str = "This proposal could not be found.";
/// `PROPOSAL_CHANGED_SINCE_SHOWN_MESSAGE`.
pub const PROPOSAL_CHANGED_SINCE_SHOWN_MESSAGE: &str = "This proposal changed since it was shown to you, so nothing was done. Look at what it changes now before you approve.";
/// `PROPOSAL_APPROVER_MUST_BE_A_PERSON_MESSAGE`.
pub const PROPOSAL_APPROVER_MUST_BE_A_PERSON_MESSAGE: &str =
    "A proposal is approved by a person signed in to OneUptime, so nothing was done.";
/// `PROPOSAL_ALREADY_APPROVED_FIRST_MESSAGE`.
pub const PROPOSAL_ALREADY_APPROVED_FIRST_MESSAGE: &str = "You already approved this change. It is a riskier change, and this project asks two people to approve one, so it is made once someone else approves it too.";
/// `PROPOSAL_TAKES_NO_CHANGES_MESSAGE`.
pub const PROPOSAL_TAKES_NO_CHANGES_MESSAGE: &str = "This kind of proposal is approved as OneUptime AI proposed it, so nothing was done. Approve it as it is, or dismiss it.";
/// `PROPOSAL_TWO_APPROVALS_TAKE_NO_CHANGES_MESSAGE`.
pub const PROPOSAL_TWO_APPROVALS_TAKE_NO_CHANGES_MESSAGE: &str = "A change two people approve is approved as it was proposed, so nothing was done. Approve it as it is, or dismiss it.";
/// `DISMISS_REASON_REQUIRED_MESSAGE`.
pub const DISMISS_REASON_REQUIRED_MESSAGE: &str =
    "Say why you are dismissing this proposal, so OneUptime AI and your team know.";
/// `DISMISS_PERMISSION_MESSAGE`.
pub const DISMISS_PERMISSION_MESSAGE: &str =
    "Dismissing a proposal takes the permission to change Data Security issues.";
/// `actionOf`'s refusal of a kind this server cannot make.
pub const KIND_NOT_MADE_MESSAGE: &str =
    "This kind of proposal is not one this version of OneUptime can make, so nothing was done.";
/// `undo`'s refusal of a change that was not made.
pub const NOT_UNDOABLE_MESSAGE: &str =
    "Only a change that was made can be undone, and this one was not, or was undone already.";

/// The proposal a person pressed, as the press reads it.
#[derive(Debug, Clone)]
pub struct PersonProposal {
    /// Its id.
    pub id: Uuid,
    /// Its version: a press is claimed at it.
    pub version: i32,
    /// The issue it is for.
    pub issue_id: Option<Uuid>,
    /// Its store.
    pub data_store_id: Option<Uuid>,
    /// Its group of issues.
    pub group_id: Option<Uuid>,
    /// What kind of change.
    pub kind: String,
    /// What it changes.
    pub safety: String,
    /// Where it stands.
    pub status: String,
    /// What it proposes, in a line.
    pub title: String,
    /// What the change reads.
    pub plan: Option<Value>,
    /// What it made, for Undo.
    pub result: Option<Value>,
    /// The first of two approvals, by whom.
    pub first_approved_by_user_id: Option<Uuid>,
    /// And of what plan.
    pub first_approved_plan_fingerprint: Option<String>,
}

/// What a press answers (`DataSecurityAiProposalActionResult`).
pub fn action_result(proposal_id: Uuid, status: &str, waits_for_second_approval: bool) -> Value {
    json!({
        "proposalId": proposal_id.to_string(),
        "status": status,
        "waitsForSecondApproval": waits_for_second_approval,
    })
}

/// Where a press is made from.
#[derive(Debug, Clone, Copy)]
pub struct Press<'a> {
    /// The records' service, hooks and all.
    pub service: &'a PgService,
    /// The database.
    pub pool: &'a PgPool,
    /// ClickHouse telemetry client, for actions that read telemetry records.
    pub clickhouse: Option<&'a ClickHouseClient>,
    /// The person who pressed.
    pub props: &'a InteractionProps,
    /// The project.
    pub project_id: Uuid,
    /// Now.
    pub now: DateTime<Utc>,
    /// Code task engine, for actions that open pull requests in Code.
    pub code_tasks: Option<&'a CodeTaskApiState>,
    /// Cloud client (for group cloud proposals).
    pub clouds: Option<&'a Clouds>,
    /// Encryption secrets for cloud connections.
    pub secrets: (&'a str, Option<&'a str>),
    /// Dashboard base URL for links in timelines and PR contexts.
    pub dashboard: &'a DashboardUrl,
}

/// A refusal in the person's words: nothing was done.
fn bad(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

fn not_found() -> DbError {
    DbError::NotFound(PROPOSAL_NOT_FOUND_MESSAGE.to_string())
}

fn db(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

/// The person's id, or the refusal of a press no person made.
fn user_of(props: &InteractionProps) -> Result<String, DbError> {
    props
        .user_id
        .clone()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| bad(PROPOSAL_APPROVER_MUST_BE_A_PERSON_MESSAGE))
}

const PROPOSAL_TABLE: &str = "DataSecurityAiProposal";

/// `readForPerson`: the proposal a person pressed, read as them - one they may not read, or of
/// another project, is not found, the same either way.
pub async fn read_for_person(
    press: &Press<'_>,
    proposal_id: &Value,
) -> Result<PersonProposal, DbError> {
    let id = proposal_id
        .as_str()
        .map(str::trim)
        .filter(|id| is_js_uuid(id))
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(not_found)?;
    let table = find_table(PROPOSAL_TABLE).ok_or_else(not_found)?;
    let readable = press
        .service
        .find_by(
            table,
            Map::from_iter([
                ("_id".to_string(), json!(id.to_string())),
                ("projectId".to_string(), json!(press.project_id.to_string())),
            ]),
            Some(&Map::from_iter([("_id".to_string(), json!(true))])),
            None,
            0,
            1,
            press.props,
            false,
        )
        .await?;
    if readable.rows.is_empty() {
        return Err(not_found());
    }
    type Row = (
        Uuid,
        i32,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<Value>,
        Option<Value>,
        Option<Uuid>,
        Option<String>,
    );
    let row: Option<Row> = sqlx::query_as(
        r#"SELECT "_id", "version", "dataSecurityIssueId", "dataStoreId", "dataSecurityIssueGroupId",
                  "kind", "safety", "status", "title", "plan", "result", "firstApprovedByUserId",
                  "firstApprovedPlanFingerprint"
           FROM "DataSecurityAiProposal"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .bind(press.project_id)
    .fetch_optional(press.pool)
    .await
    .map_err(db)?;
    let (
        id,
        version,
        issue_id,
        data_store_id,
        group_id,
        kind,
        safety,
        status,
        title,
        plan,
        result,
        first_approved_by_user_id,
        first_approved_plan_fingerprint,
    ) = row.ok_or_else(not_found)?;
    Ok(PersonProposal {
        id,
        version,
        issue_id,
        data_store_id,
        group_id,
        kind: kind.unwrap_or_default(),
        safety: safety.unwrap_or_default(),
        status: status.unwrap_or_default(),
        title: title.unwrap_or_default(),
        plan,
        result,
        first_approved_by_user_id,
        first_approved_plan_fingerprint,
    })
}

/// `getDataSecurityAiPlanFingerprint` of a stored proposal: its kind and its plan, in sixteen hex
/// digits.
pub fn fingerprint_of(kind: &str, plan: Option<&Value>) -> String {
    let text =
        stable_json_text(&json!({ "kind": kind, "plan": plan.cloned().unwrap_or(Value::Null) }));
    sha256_hex(&text)[..16].to_string()
}

/// The kinds of change this server makes (`actionOf`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    StoreOwners,
    OwnerRule,
    ConfirmFindings,
    TurnOffDataType,
    AddScanExclusion,
    AddDataType,
    FixTelemetryLeaksInCode,
    ScrubTelemetry,
    FixIssueGroupInCode,
    FixIssueGroupInCloud,
}

/// `actionOf`: the action that makes a proposal's change, or the refusal of a kind this server
/// cannot make.
fn action_of(proposal: &PersonProposal) -> Result<Action, DbError> {
    match proposal.kind.as_str() {
        "SetStoreOwners" => Ok(Action::StoreOwners),
        "CreateOwnerRule" => Ok(Action::OwnerRule),
        "ConfirmFindings" => Ok(Action::ConfirmFindings),
        "TurnOffDataType" => Ok(Action::TurnOffDataType),
        "AddScanExclusion" => Ok(Action::AddScanExclusion),
        "AddDataType" => Ok(Action::AddDataType),
        "FixTelemetryLeaksInCode" => Ok(Action::FixTelemetryLeaksInCode),
        "ScrubTelemetry" => Ok(Action::ScrubTelemetry),
        "FixIssueGroupInCode" => Ok(Action::FixIssueGroupInCode),
        "FixIssueGroupInCloud" => Ok(Action::FixIssueGroupInCloud),
        _ => Err(bad(KIND_NOT_MADE_MESSAGE)),
    }
}

/// Validated pre-approval edits for actions that allow changing what is approved.
enum ApprovedChanges {
    Owners(Vec<OwnerRef>),
    AddDataType(Uuid),
    FixTelemetryLeaksInCode(Uuid),
    GroupCodeRepository(String),
    GroupCloudIncludeStores(Vec<String>),
}

/// `attemptTransition`: moves a proposal from one of `from` to what `set` says - at its version,
/// when one is given. How many it moved: none when someone else moved it first.
async fn transition(
    pool: &PgPool,
    proposal_id: Uuid,
    from: &[&str],
    at_version: Option<i32>,
    set: &[(&str, Value)],
) -> Result<u64, DbError> {
    let mut assignments: Vec<String> = Vec::new();
    for (at, (column, _)) in set.iter().enumerate() {
        assignments.push(format!(r#""{column}" = ${}"#, at + 4));
    }
    let sql = format!(
        r#"UPDATE "DataSecurityAiProposal" SET {}, "version" = "version" + 1, "updatedAt" = now()
           WHERE "_id" = $1 AND "status" = ANY($2) AND "deletedAt" IS NULL
             AND ($3::integer IS NULL OR "version" = $3)"#,
        assignments.join(", ")
    );
    let statuses: Vec<String> = from.iter().map(|status| (*status).to_string()).collect();
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(proposal_id)
        .bind(statuses)
        .bind(at_version);
    for (column, value) in set {
        query = match (*column, value) {
            // Ids and times bind as their types, the rest as JSON or text.
            (
                "approvedByUserId"
                | "dismissedByUserId"
                | "undoneByUserId"
                | "firstApprovedByUserId",
                Value::String(id),
            ) => query.bind(Uuid::parse_str(id).ok()),
            (
                "approvedByUserId"
                | "dismissedByUserId"
                | "undoneByUserId"
                | "firstApprovedByUserId",
                _,
            ) => query.bind(None::<Uuid>),
            (
                "approvedAt" | "appliedAt" | "dismissedAt" | "undoneAt" | "failedAt"
                | "firstApprovedAt",
                Value::String(at),
            ) => query.bind(
                DateTime::parse_from_rfc3339(at)
                    .ok()
                    .map(|at| at.with_timezone(&Utc)),
            ),
            (
                "approvedAt" | "appliedAt" | "dismissedAt" | "undoneAt" | "failedAt"
                | "firstApprovedAt",
                _,
            ) => query.bind(None::<DateTime<Utc>>),
            ("result", value) => query.bind(Some(value.clone())),
            (_, Value::String(text)) => query.bind(Some(text.clone())),
            (_, _) => query.bind(None::<String>),
        };
    }
    Ok(query.execute(pool).await.map_err(db)?.rows_affected())
}

/// [`transition`] from `from` to what came of a change. Nothing but this request knows it, so it is
/// written again for about a minute while the database does not answer.
async fn note_outcome(
    press: &Press<'_>,
    proposal_id: Uuid,
    from: &str,
    set: &[(&str, Value)],
) -> Result<(), DbError> {
    let from = [from];
    until_it_works("saying what came of a change of OneUptime AI's", || {
        transition(press.pool, proposal_id, &from, None, set)
    })
    .await
    .map(|_| ())
}

fn iso(at: DateTime<Utc>) -> Value {
    json!(at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

/// `writeTimelines`: what the issue's and the store's timelines say, once each.
async fn write_timelines(
    press: &Press<'_>,
    proposal: &PersonProposal,
    event_type: &str,
    color: &str,
    markdown: &str,
    more_information: Option<&str>,
    user_id: Option<&str>,
) {
    let line = |record_id: Uuid, extra: Map<String, Value>| FeedItem {
        record_id: record_id.to_string(),
        project_id: press.project_id.to_string(),
        event_type: event_type.to_string(),
        feed_info_in_markdown: markdown.to_string(),
        more_information_in_markdown: more_information
            .filter(|more| !more.is_empty())
            .map(str::to_string),
        display_color: Some(color.to_string()),
        user_id: user_id.map(str::to_string),
        extra,
        ..FeedItem::default()
    };
    if let Some(issue_id) = proposal.issue_id {
        // The entry's Undo, Approve or Dismiss reads the proposal by it.
        let extra = Map::from_iter([(
            "dataSecurityAiProposalId".to_string(),
            json!(proposal.id.to_string()),
        )]);
        create_feed_item(press.service, ISSUE_FEED, line(issue_id, extra)).await;
    }
    if let Some(store_id) = proposal.data_store_id {
        create_feed_item(press.service, DATA_STORE_FEED, line(store_id, Map::new())).await;
    }
}

/// The title as a line says it.
fn titled(prefix: &str, title: &str, suffix: &str) -> String {
    FeedMarkdown::template(&[prefix, suffix], &[MarkdownArg::Text(title)])
        .as_str()
        .to_string()
}

/// What a press of Approve carries.
#[derive(Debug, Clone, Default)]
pub struct ApproveAsk {
    /// The proposal.
    pub proposal_id: Value,
    /// The fingerprint of the plan the person was shown.
    pub expected_plan_fingerprint: Option<Value>,
    /// The step the press was offered as.
    pub expected_approval_step: Option<Value>,
    /// The owners the person picked instead.
    pub changes: Option<Value>,
}

async fn parse_approved_changes(
    action: Action,
    maker: &Maker<'_>,
    asked: Option<&Value>,
) -> Result<Option<ApprovedChanges>, DbError> {
    let Some(asked) = asked.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    Ok(Some(match action {
        Action::StoreOwners => {
            ApprovedChanges::Owners(read_store_owner_changes(maker, asked).await?)
        }
        Action::AddDataType => {
            ApprovedChanges::AddDataType(read_add_data_type_changes(maker, asked).await?)
        }
        Action::FixTelemetryLeaksInCode => {
            ApprovedChanges::FixTelemetryLeaksInCode(read_telemetry_fix_changes(asked)?)
        }
        Action::FixIssueGroupInCode => {
            ApprovedChanges::GroupCodeRepository(read_fix_group_in_code_changes(asked)?)
        }
        Action::FixIssueGroupInCloud => {
            ApprovedChanges::GroupCloudIncludeStores(read_fix_group_in_cloud_changes(asked)?)
        }
        Action::OwnerRule
        | Action::ConfirmFindings
        | Action::TurnOffDataType
        | Action::AddScanExclusion
        | Action::ScrubTelemetry => {
            return Err(bad(PROPOSAL_TAKES_NO_CHANGES_MESSAGE));
        }
    }))
}

async fn apply_approved_action(
    press: &Press<'_>,
    maker: &Maker<'_>,
    action: Action,
    proposal: &PersonProposal,
    changes: Option<&ApprovedChanges>,
    owner_changes: Option<&[OwnerRef]>,
    now: DateTime<Utc>,
) -> Result<(Value, String, Option<String>), DbError> {
    let group_desk = GroupFixDesk {
        service: press.service,
        pool: press.pool,
        code_tasks: press.code_tasks,
        clouds: press.clouds,
        secrets: press.secrets,
        dashboard: press.dashboard,
        now,
    };
    match action {
        Action::StoreOwners => apply_store_owners(
            maker,
            proposal.plan.as_ref(),
            proposal.data_store_id,
            owner_changes,
        )
        .await
        .map(|m| (m.result, m.summary_markdown, None)),
        Action::OwnerRule => apply_owner_rule(maker, proposal.plan.as_ref())
            .await
            .map(|m| (m.result, m.summary_markdown, None)),
        Action::ScrubTelemetry => apply_scrub_telemetry(
            press.service,
            press.pool,
            press.project_id,
            proposal.data_store_id,
            proposal.plan.as_ref(),
            press.props,
        )
        .await
        .map(|m| (m.result, m.summary_markdown, m.details_markdown)),
        Action::FixIssueGroupInCode => {
            let repo_override = match changes {
                Some(ApprovedChanges::GroupCodeRepository(id)) => Some(id.as_str()),
                _ => None,
            };
            apply_fix_group_in_code(
                &group_desk,
                press.project_id,
                proposal.group_id,
                proposal.plan.as_ref(),
                press.props,
                repo_override,
            )
            .await
            .map(|m| (m.result, m.summary_markdown, None))
        }
        Action::FixIssueGroupInCloud => {
            let include_stores = match changes {
                Some(ApprovedChanges::GroupCloudIncludeStores(ids)) => ids.clone(),
                _ => Vec::new(),
            };
            apply_fix_group_in_cloud(
                &group_desk,
                press.project_id,
                proposal.group_id,
                proposal.plan.as_ref(),
                press.props,
                include_stores,
            )
            .await
            .map(|m| (m.result, m.summary_markdown, None))
        }
        Action::ConfirmFindings => apply_confirm_findings(maker, proposal.plan.as_ref(), now)
            .await
            .map(|m| (m.result, m.summary_markdown, None)),
        Action::TurnOffDataType => apply_turn_off_data_type(maker, proposal.plan.as_ref())
            .await
            .map(|m| (m.result, m.summary_markdown, None)),
        Action::AddScanExclusion => apply_add_scan_exclusion(maker, proposal.plan.as_ref())
            .await
            .map(|m| (m.result, m.summary_markdown, None)),
        Action::AddDataType => {
            let custom_type_id = match changes {
                Some(ApprovedChanges::AddDataType(id)) => Some(*id),
                _ => None,
            };
            apply_add_data_type(maker, custom_type_id)
                .await
                .map(|m| (m.result, m.summary_markdown, None))
        }
        Action::FixTelemetryLeaksInCode => {
            let picked_repo_id = match changes {
                Some(ApprovedChanges::FixTelemetryLeaksInCode(id)) => Some(*id),
                _ => None,
            };
            apply_telemetry_leak_fix(
                maker,
                press.clickhouse,
                press.code_tasks,
                press.dashboard,
                proposal.plan.as_ref(),
                picked_repo_id,
                now,
            )
            .await
            .map(|m| (m.result, m.summary_markdown, None))
        }
    }
}

/// `approve`.
pub async fn approve(press: &Press<'_>, ask: &ApproveAsk) -> Result<Value, DbError> {
    let proposal = read_for_person(press, &ask.proposal_id).await?;
    let user_id = user_of(press.props)?;
    if proposal.status != "Proposed" {
        return Err(bad(PROPOSAL_JUST_ACTED_ON_MESSAGE));
    }
    let fingerprint = fingerprint_of(&proposal.kind, proposal.plan.as_ref());
    if let Some(expected) = ask
        .expected_plan_fingerprint
        .as_ref()
        .filter(|value| !value.is_null())
    {
        if expected.as_str() != Some(fingerprint.as_str()) {
            return Err(bad(PROPOSAL_CHANGED_SINCE_SHOWN_MESSAGE));
        }
    }
    let action = action_of(&proposal)?;
    let maker = Maker {
        service: press.service,
        pool: press.pool,
        project_id: press.project_id,
        props: press.props,
        user_id: &user_id,
    };
    let changes = parse_approved_changes(action, &maker, ask.changes.as_ref()).await?;
    let owner_changes = match &changes {
        Some(ApprovedChanges::Owners(owners)) => Some(owners.as_slice()),
        _ => None,
    };
    let refusal = match action {
        Action::StoreOwners => {
            store_owners_approve_refusal(press.props, proposal.plan.as_ref(), owner_changes)
        }
        Action::OwnerRule => owner_rule_approve_refusal(press.props, proposal.plan.as_ref()),
        Action::ConfirmFindings => confirm_findings_approve_refusal(press.props),
        Action::TurnOffDataType => turn_off_data_type_refusal(press.props),
        Action::AddScanExclusion => add_scan_exclusion_refusal(press.props),
        Action::AddDataType => add_data_type_approve_refusal(press.props),
        Action::FixTelemetryLeaksInCode => telemetry_fix_approve_refusal(press.props),
        Action::ScrubTelemetry => scrub_approve_refusal(press.props, proposal.plan.as_ref()),
        Action::FixIssueGroupInCode => fix_group_in_code_approve_refusal(press.props),
        Action::FixIssueGroupInCloud => fix_group_in_cloud_approve_refusal(press.props),
    };
    if let Some(refusal) = refusal {
        return Err(DbError::NotAuthorized(refusal));
    }
    let require_two: Option<Option<bool>> = sqlx::query_scalar(
        r#"SELECT "requireTwoApprovalsForRiskierFixes" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(press.project_id)
    .fetch_optional(press.pool)
    .await
    .map_err(db)?;
    let Some(require_two) = require_two else {
        return Err(not_found());
    };
    // The first approval counts only for the plan it approved.
    let first = proposal
        .first_approved_by_user_id
        .filter(|_| {
            proposal.first_approved_plan_fingerprint.as_deref() == Some(fingerprint.as_str())
        })
        .map(|id| id.to_string());
    let step = approval_step(
        approvals_needed(
            require_two == Some(true),
            ChangeSafety::parse(&proposal.safety).unwrap_or(ChangeSafety::ChangesWhoIsTold),
        ),
        first.as_deref(),
    );
    if let Some(offered) = ask.expected_approval_step.as_ref() {
        let offered = offered.as_str().and_then(ApprovalStep::decode);
        if !offered.is_some_and(|offered| offered.is_same(&step)) {
            return Err(bad(approval_step_changed_message(&step)));
        }
    }
    // What two people approve is the plan both were shown.
    if changes.is_some() && step != ApprovalStep::Only {
        return Err(bad(PROPOSAL_TWO_APPROVALS_TAKE_NO_CHANGES_MESSAGE));
    }
    let now = press.now;
    if step == ApprovalStep::First {
        let recorded = transition(
            press.pool,
            proposal.id,
            &["Proposed"],
            Some(proposal.version),
            &[
                ("firstApprovedByUserId", json!(user_id)),
                ("firstApprovedAt", iso(now)),
                ("firstApprovedPlanFingerprint", json!(fingerprint)),
            ],
        )
        .await?;
        if recorded == 0 {
            return Err(bad(PROPOSAL_JUST_ACTED_ON_MESSAGE));
        }
        let markdown = titled(
            "Approved OneUptime AI's proposal **",
            &proposal.title,
            "**. It is a riskier change, so it is made once someone else approves it too.",
        );
        write_timelines(
            press,
            &proposal,
            "AiProposalApproved",
            YELLOW_500,
            &markdown,
            None,
            Some(&user_id),
        )
        .await;
        return Ok(action_result(proposal.id, "Proposed", true));
    }
    if let ApprovalStep::Second(first) = &step {
        if is_same_approver(Some(first), Some(&user_id)) {
            return Err(bad(PROPOSAL_ALREADY_APPROVED_FIRST_MESSAGE));
        }
    }
    let claimed = transition(
        press.pool,
        proposal.id,
        &["Proposed"],
        Some(proposal.version),
        &[
            ("status", json!("Approved")),
            ("approvedByUserId", json!(user_id)),
            ("approvedAt", iso(now)),
        ],
    )
    .await?;
    if claimed == 0 {
        return Err(bad(PROPOSAL_JUST_ACTED_ON_MESSAGE));
    }
    let made = apply_approved_action(
        press,
        &maker,
        action,
        &proposal,
        changes.as_ref(),
        owner_changes,
        now,
    )
    .await;
    let (made_result, summary_markdown, details_markdown) = match made {
        Ok(made) => made,
        Err(DbError::NotAuthorized(refusal)) => {
            // Refused for the person: nothing changed, and it waits again.
            note_outcome(
                press,
                proposal.id,
                "Approved",
                &[
                    ("status", json!("Proposed")),
                    ("approvedByUserId", Value::Null),
                    ("approvedAt", Value::Null),
                ],
            )
            .await?;
            return Err(DbError::NotAuthorized(refusal));
        }
        Err(error) => {
            let message = message_of(&error);
            record_failure(press, &proposal, &message, Some(&user_id)).await;
            return Err(bad(format!(
                "The change could not be made, and nothing changed. {message}"
            )));
        }
    };
    note_outcome(
        press,
        proposal.id,
        "Approved",
        &[
            ("status", json!("Applied")),
            ("appliedAt", iso(Utc::now())),
            ("result", made_result),
        ],
    )
    .await?;
    let opening = if changes.is_some() {
        titled(
            "Approved OneUptime AI's proposal **",
            &proposal.title,
            "** after changing it, and the change was made with this person's permissions.",
        )
    } else {
        titled(
            "Approved OneUptime AI's proposal **",
            &proposal.title,
            "**, and the change was made with this person's permissions.",
        )
    };
    let markdown = format!("{opening} {summary_markdown}");
    write_timelines(
        press,
        &proposal,
        "AiChangeMade",
        GREEN_500,
        &markdown,
        details_markdown.as_deref(),
        Some(&user_id),
    )
    .await;
    Ok(action_result(proposal.id, "Applied", false))
}

/// `messageOf`: as much of what went wrong as the proposal's Why It Failed holds.
fn message_of(error: &DbError) -> String {
    let message = match error {
        DbError::BadData(message)
        | DbError::NotFound(message)
        | DbError::NotAuthorized(message)
        | DbError::Database(message) => message.clone(),
        other => other.to_string(),
    };
    let message = utf16_prefix(&message, 500).to_string();
    if message.is_empty() {
        "The change could not be made.".to_string()
    } else {
        message
    }
}

/// `recordFailure`: a change that could not be made - nothing changed - kept, and said.
async fn record_failure(
    press: &Press<'_>,
    proposal: &PersonProposal,
    message: &str,
    user_id: Option<&str>,
) {
    tracing::error!(
        "DataSecurity AI: could not make proposal {} of project {}: {message}",
        proposal.id,
        press.project_id
    );
    if let Err(error) = note_outcome(
        press,
        proposal.id,
        "Approved",
        &[
            ("status", json!("Failed")),
            ("failedAt", iso(Utc::now())),
            ("failureMessage", json!(message)),
        ],
    )
    .await
    {
        tracing::error!(
            "DataSecurity AI: could not record that proposal {} failed: {error}",
            proposal.id
        );
    }
    let markdown = FeedMarkdown::template(
        &[
            "The change OneUptime AI proposed could not be made, and nothing changed: ",
            "",
        ],
        &[MarkdownArg::Text(message)],
    );
    write_timelines(
        press,
        proposal,
        "AiChangeFailed",
        RED_500,
        markdown.as_str(),
        None,
        user_id,
    )
    .await;
}

/// `DISMISS_PROPOSAL_PERMISSIONS`: whoever may change the issue.
fn dismiss_permissions() -> &'static [&'static str] {
    find_table("DataSecurityIssue").map_or(&[][..], |table| table.update_permissions())
}

/// `dismiss`: a person says no, with a reason - the proposal stays on the record, and OneUptime AI
/// does not propose the same change for the issue again.
pub async fn dismiss(
    press: &Press<'_>,
    proposal_id: &Value,
    reason: Option<&Value>,
) -> Result<Value, DbError> {
    let proposal = read_for_person(press, proposal_id).await?;
    let user_id = user_of(press.props)?;
    let reason = reason
        .and_then(Value::as_str)
        .map(|reason| ou_database_agent::js::js_trim(reason).to_string())
        .unwrap_or_default();
    if !press.props.is_master_admin && !caller_holds_any(press.props, dismiss_permissions()) {
        return Err(DbError::NotAuthorized(
            DISMISS_PERMISSION_MESSAGE.to_string(),
        ));
    }
    if reason.is_empty() {
        return Err(bad(DISMISS_REASON_REQUIRED_MESSAGE));
    }
    if proposal.status != "Proposed" {
        return Err(bad(PROPOSAL_JUST_ACTED_ON_MESSAGE));
    }
    let kept = utf16_prefix(&reason, MAX_DISMISS_REASON_LENGTH).to_string();
    let dismissed = transition(
        press.pool,
        proposal.id,
        &["Proposed"],
        None,
        &[
            ("status", json!("Dismissed")),
            ("dismissedByUserId", json!(user_id)),
            ("dismissedAt", iso(press.now)),
            ("dismissReason", json!(kept)),
        ],
    )
    .await?;
    if dismissed == 0 {
        return Err(bad(PROPOSAL_JUST_ACTED_ON_MESSAGE));
    }
    let markdown = FeedMarkdown::template(
        &["Dismissed OneUptime AI's proposal **", "**: ", ""],
        &[MarkdownArg::Text(&proposal.title), MarkdownArg::Text(&kept)],
    );
    write_timelines(
        press,
        &proposal,
        "AiProposalDismissed",
        GRAY_500,
        markdown.as_str(),
        None,
        Some(&user_id),
    )
    .await;
    if proposal.group_id.is_some() {
        on_group_proposal_dismissed(
            press.service,
            press.pool,
            press.dashboard,
            press.project_id,
            proposal.id,
            proposal.plan.as_ref(),
            proposal.group_id,
            Some(&user_id),
        )
        .await;
    }
    Ok(action_result(proposal.id, "Dismissed", false))
}

/// `undo`: a person takes a made change back, as them; a refusal leaves it as it was.
pub async fn undo(press: &Press<'_>, proposal_id: &Value) -> Result<Value, DbError> {
    let proposal = read_for_person(press, proposal_id).await?;
    let user_id = user_of(press.props)?;
    let before = proposal.status.clone();
    if before != "Applied" && before != "AppliedWithoutAsking" {
        return Err(bad(NOT_UNDOABLE_MESSAGE));
    }
    let action = action_of(&proposal)?;
    let refusal = match action {
        Action::StoreOwners => store_owners_undo_refusal(press.props, proposal.result.as_ref()),
        Action::OwnerRule => owner_rule_undo_refusal(press.props, proposal.result.as_ref()),
        Action::ConfirmFindings => confirm_findings_undo_refusal(press.props),
        Action::TurnOffDataType => turn_off_data_type_refusal(press.props),
        Action::AddScanExclusion => add_scan_exclusion_refusal(press.props),
        Action::AddDataType => add_data_type_undo_refusal(press.props),
        Action::FixTelemetryLeaksInCode => Some(telemetry_fix_undo_refusal()),
        Action::ScrubTelemetry => scrub_undo_refusal(press.props, proposal.result.as_ref()),
        Action::FixIssueGroupInCode => Some(fix_group_in_code_undo_refusal().to_string()),
        Action::FixIssueGroupInCloud => Some(fix_group_in_cloud_undo_refusal().to_string()),
    };
    if let Some(refusal) = refusal {
        return Err(DbError::NotAuthorized(refusal));
    }
    let claimed = transition(
        press.pool,
        proposal.id,
        &[before.as_str()],
        Some(proposal.version),
        &[
            ("status", json!("Undone")),
            ("undoneByUserId", json!(user_id)),
            ("undoneAt", iso(press.now)),
        ],
    )
    .await?;
    if claimed == 0 {
        return Err(bad(PROPOSAL_JUST_ACTED_ON_MESSAGE));
    }
    let maker = Maker {
        service: press.service,
        pool: press.pool,
        project_id: press.project_id,
        props: press.props,
        user_id: &user_id,
    };
    let undone = match action {
        Action::StoreOwners => undo_store_owners(&maker, proposal.result.as_ref()).await,
        Action::OwnerRule => undo_owner_rule(&maker, proposal.result.as_ref()).await,
        Action::ConfirmFindings => undo_confirm_findings(&maker, proposal.result.as_ref()).await,
        Action::TurnOffDataType => undo_turn_off_data_type(&maker, proposal.result.as_ref()).await,
        Action::AddScanExclusion => {
            undo_add_scan_exclusion(&maker, proposal.plan.as_ref(), proposal.result.as_ref()).await
        }
        Action::AddDataType => undo_add_data_type(&maker, proposal.result.as_ref()).await,
        Action::FixTelemetryLeaksInCode => undo_telemetry_leak_fix(),
        Action::ScrubTelemetry => {
            undo_scrub_telemetry(
                press.service,
                press.pool,
                press.project_id,
                proposal.plan.as_ref(),
                proposal.result.as_ref(),
                press.props,
            )
            .await
        }
        Action::FixIssueGroupInCode => Err(bad(
            "A pull request is closed where it was opened: close it in Code, or on its repository.",
        )),
        Action::FixIssueGroupInCloud => Err(bad(
            "Data Security does not change a cloud setting back by itself: set it back in each store's cloud console.",
        )),
    };
    let summary = match undone {
        Ok(summary) => summary,
        Err(error) => {
            // Not undone: the change stands as it was.
            note_outcome(
                press,
                proposal.id,
                "Undone",
                &[
                    ("status", json!(before)),
                    ("undoneByUserId", Value::Null),
                    ("undoneAt", Value::Null),
                ],
            )
            .await?;
            return Err(error);
        }
    };
    let how = if before == "AppliedWithoutAsking" {
        "made without asking"
    } else {
        "proposed"
    };
    let opening = FeedMarkdown::template(
        &["Undid **", "**, which OneUptime AI ", "."],
        &[MarkdownArg::Text(&proposal.title), MarkdownArg::Text(how)],
    );
    let markdown = format!("{} {summary}", opening.as_str());
    write_timelines(
        press,
        &proposal,
        "AiChangeUndone",
        GRAY_500,
        &markdown,
        None,
        Some(&user_id),
    )
    .await;
    Ok(action_result(proposal.id, "Undone", false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stored_plan_is_fingerprinted_as_it_was_proposed() {
        let plan = json!({ "dataStoreId": "s1", "owners": [{ "kind": "Team", "id": "t1" }] });
        assert_eq!(
            fingerprint_of("SetStoreOwners", Some(&plan)),
            super::super::proposals::plan_fingerprint(
                super::super::plan::ProposalKind::SetStoreOwners,
                &plan
            )
        );
        assert_eq!(
            action_result(Uuid::nil(), "Applied", false),
            json!({ "proposalId": Uuid::nil().to_string(), "status": "Applied", "waitsForSecondApproval": false })
        );
    }

    #[test]
    fn a_failure_says_as_much_as_why_it_failed_holds() {
        assert_eq!(message_of(&DbError::BadData("No.".to_string())), "No.");
        assert_eq!(
            message_of(&DbError::BadData(String::new())),
            "The change could not be made."
        );
        assert_eq!(message_of(&DbError::BadData("x".repeat(600))).len(), 500);
    }
}
