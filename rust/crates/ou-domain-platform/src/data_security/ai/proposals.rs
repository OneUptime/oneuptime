//! Where a proposal of OneUptime AI's changes starts (Node's
//! `Server/Utils/AI/DataSecurity/DataSecurityAiAction.ts` and `DataSecurityAiProposals.propose` at
//! `9d77202ce4e`).
//!
//! An action plans the change it would make ([`PlannedChange`]); the project's AI rules and what
//! the change is decide whether it waits for a person ([`super::plan::without_asking_verdict`]);
//! and [`propose`] records it as a proposal (`DataSecurityAiProposal`) and writes it on the issue's
//! and the store's timelines. The same change proposed for the same thing before (its plan key) is
//! not proposed again, unless that one expired; a plan of the same kind that differs replaces the
//! one still waiting.
//!
//! The changes this server proposes - a store's owners, an owner rule - change who is told, and
//! always wait for a person, whatever a rule says: nothing here makes a change. A person approves,
//! dismisses or undoes one ([`super::proposal_actions`]).

use super::containment_notice::ChangeMadeWithoutAsking;
use super::decision::{DecisionEntry, DecisionReason};
use super::facts::sha256_hex;
use super::finding_verdicts::apply_confirm_findings;
use super::group_fix_actions::apply_fix_group_in_code;
use super::jobs::queue_owner_rule_proposals;
use super::owners::actions::Maker;
use super::plan::{AskReason, ChangeSafety, ProposalKind, WithoutAskingVerdict, WorkDecision};
use super::scrub_action::apply_scrub_telemetry;
use super::telemetry_fixes::apply_telemetry_leak_fix;
use crate::data_security::ai::analysis::PURPLE_500;
use crate::data_security::feed::{DATA_STORE_FEED, GREEN_500, ISSUE_FEED, RED_500};
use crate::data_security::group_fix::GroupFixDesk;
use chrono::{DateTime, Duration, Utc};
use ou_ai::code_task::CodeTaskApiState;
use ou_database_agent::js::utf16_prefix;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{find_table, DbError, InteractionProps};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::{create_feed_item, FeedItem, FeedTable};
use ou_model_hooks::DashboardUrl;
use ou_runtime::again::until_it_works;
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::owed_notices::Notice as _;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// A change an action would make, as a proposal shows it (`DataSecurityAiPlannedChange`).
#[derive(Debug, Clone, PartialEq)]
pub struct PlannedChange {
    /// What it proposes, in a line, as plain text.
    pub title: String,
    /// A preview of the change, a person can read before approving it.
    pub change_markdown: String,
    /// Why, with the facts it rests on.
    pub reason_markdown: String,
    /// How it is proven to have worked: a check, never OneUptime AI's word.
    pub proof_markdown: String,
    /// What Undo does, and what it cannot take back.
    pub undo_markdown: String,
    /// What the action reads to make it: names and ids only.
    pub plan: Value,
    /// What makes it the same change again.
    pub plan_key: String,
    /// What it changes, when not its kind's.
    pub safety: Option<ChangeSafety>,
    /// Whether it proves it is safe enough to run without asking out of the box.
    pub meets_default_conditions: bool,
    /// Whether it may run without asking at all; `None` leaves it to the rules.
    pub can_run_without_asking: Option<bool>,
    /// Whether the deciding rule names this very action.
    pub is_named_by_rule: bool,
}

/// What an action planned for an issue (`DataSecurityAiPlanOutcome`).
#[derive(Debug, Clone, PartialEq)]
pub enum PlanOutcome {
    /// The changes it would make.
    Planned(Vec<PlannedChange>),
    /// Nothing to change, and why, as a short code of lower-case words: what Why AI did not act
    /// says.
    Nothing(String),
}

/// The issue a proposal is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProposalIssue {
    /// Its id.
    pub id: Uuid,
    /// Its risk score: where the proposal waits among the rest, unless given.
    pub risk_score: i64,
}

/// A change to propose (the arguments of `DataSecurityAiProposals.propose`).
#[derive(Debug, Clone, Copy)]
pub struct Proposal<'a> {
    /// The project.
    pub project_id: Uuid,
    /// The issue it is for: none for an owner rule, a group fix, or the owners of a store with no
    /// issue.
    pub issue: Option<ProposalIssue>,
    /// Its store: none for an owner rule or a group fix.
    pub data_store_id: Option<Uuid>,
    /// The group of issues whose cause it fixes, for a group's fix.
    pub group_id: Option<Uuid>,
    /// The kind of change.
    pub kind: ProposalKind,
    /// The change.
    pub change: &'a PlannedChange,
    /// What the kind of work comes to.
    pub work: &'a WorkDecision,
    /// Whether it may be made without asking.
    pub verdict: WithoutAskingVerdict,
    /// Where it waits among the rest: the issue's risk score unless given.
    pub risk_score: Option<i64>,
    /// Now.
    pub now: DateTime<Utc>,
    /// Code tasks state for changes that open a pull request without asking.
    pub code_tasks: Option<&'a CodeTaskApiState>,
    /// Cloud client (not used without asking, kept for symmetry).
    pub clouds: Option<&'a Clouds>,
}

/// `getDataSecurityAiPlanLane`: the text of a plan key before its first ":".
pub fn plan_lane(plan_key: &str) -> &str {
    match plan_key.find(':') {
        Some(colon) if colon > 0 => &plan_key[..colon],
        _ => plan_key,
    }
}

/// `toStableJsonText` of a stored value: every object's keys in order.
pub(crate) fn stable_json_text(value: &Value) -> String {
    match value {
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(stable_json_text)
                .collect::<Vec<_>>()
                .join(",")
        ),
        Value::Object(fields) => {
            let mut keys: Vec<&String> = fields.keys().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            format!(
                "{{{}}}",
                keys.into_iter()
                    .map(|key| format!(
                        "{}:{}",
                        Value::String(key.clone()),
                        stable_json_text(&fields[key])
                    ))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        other => other.to_string(),
    }
}

/// `getDataSecurityAiPlanFingerprint`: what a proposal changes, in sixteen hex digits - its kind
/// and its plan. An approval names the fingerprint of the proposal its person was shown.
pub fn plan_fingerprint(kind: ProposalKind, plan: &Value) -> String {
    let text = stable_json_text(&json!({ "kind": kind.as_str(), "plan": plan }));
    sha256_hex(&text)[..16].to_string()
}

/// `countChangesWithoutAskingThisHour`: the changes OneUptime AI made without asking in the
/// project in the last hour.
pub async fn count_changes_without_asking_this_hour(
    pool: &PgPool,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "DataSecurityAiProposal"
           WHERE "projectId" = $1 AND "appliedAt" >= $2 AND "approvedByUserId" IS NULL
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(now - Duration::hours(1))
    .fetch_one(pool)
    .await
}

/// A proposal as [`propose`] compares it.
#[derive(Debug, Clone)]
struct Earlier {
    id: Uuid,
    status: String,
    plan_key: String,
}

/// `getSameSubjectQuery`: the proposals that are for the same thing as a new one, of its kind -
/// an issue's; a store's owners, whatever issue they hang on; an owner rule's, by the rule it is.
async fn read_same_subject(pool: &PgPool, proposal: &Proposal<'_>) -> Result<Vec<Earlier>, String> {
    let kind = proposal.kind;
    let read = |subject: &str| {
        format!(
            r#"SELECT "_id", "status", "planKey" FROM "DataSecurityAiProposal"
               WHERE "projectId" = $1 AND "kind" = $2 AND "deletedAt" IS NULL AND {subject}
               ORDER BY "createdAt" DESC LIMIT 100"#
        )
    };
    let by_text = |subject: &str, text: String| {
        sqlx::query_as::<_, (Uuid, String, String)>(sqlx::AssertSqlSafe(read(subject)))
            .bind(proposal.project_id)
            .bind(kind.as_str())
            .bind(text)
            .fetch_all(pool)
    };
    let by_id = |subject: &str, id: Uuid| {
        sqlx::query_as::<_, (Uuid, String, String)>(sqlx::AssertSqlSafe(read(subject)))
            .bind(proposal.project_id)
            .bind(kind.as_str())
            .bind(id)
            .fetch_all(pool)
    };
    let rows = match kind {
        ProposalKind::FixIssueGroupInCode | ProposalKind::FixIssueGroupInCloud => {
            let group = proposal
                .group_id
                .ok_or_else(|| "A group's fix proposal is for a group.".to_string())?;
            by_id(r#""dataSecurityIssueGroupId" = $3"#, group).await
        }
        // An owner rule, a change to the scans, or a data type of the project's own: each a thing
        // of its own, by its plan key.
        ProposalKind::CreateOwnerRule
        | ProposalKind::TurnOffDataType
        | ProposalKind::AddScanExclusion
        | ProposalKind::AddDataType => {
            by_text(
                r#""planKey" = $3"#,
                utf16_prefix(&proposal.change.plan_key, 100).to_string(),
            )
            .await
        }
        // A service's telemetry fix in one repository is for the service there: its lane.
        ProposalKind::FixTelemetryLeaksInCode => {
            by_text(
                r#"starts_with("planKey", $3)"#,
                format!("{}:", plan_lane(&proposal.change.plan_key)),
            )
            .await
        }
        ProposalKind::ConfirmFindings | ProposalKind::SetStoreOwners => {
            let store = proposal
                .data_store_id
                .ok_or_else(|| format!("A {} proposal is for a store.", kind.as_str()))?;
            by_id(r#""dataStoreId" = $3"#, store).await
        }
        ProposalKind::ScrubTelemetry => {
            let issue = proposal
                .issue
                .ok_or_else(|| format!("A {} proposal is for an issue.", kind.as_str()))?;
            by_id(r#""dataSecurityIssueId" = $3"#, issue.id).await
        }
    };
    rows.map(|rows| {
        rows.into_iter()
            .map(|(id, status, plan_key)| Earlier {
                id,
                status,
                plan_key,
            })
            .collect()
    })
    .map_err(|error| error.to_string())
}

/// `writeTimelines`: what the issue's and the store's timelines say, once each.
async fn write_timelines(
    deps: &ExecutorDeps,
    proposal: &Proposal<'_>,
    proposal_id: &str,
    event_type: &str,
    color: &str,
    markdown: &str,
    more_information: Option<&str>,
) {
    let line = |feed: FeedTable, record_id: Uuid| FeedItem {
        record_id: record_id.to_string(),
        project_id: proposal.project_id.to_string(),
        event_type: event_type.to_string(),
        feed_info_in_markdown: markdown.to_string(),
        more_information_in_markdown: more_information
            .filter(|more| !more.is_empty())
            .map(str::to_string),
        display_color: Some(color.to_string()),
        extra: if feed.table == ISSUE_FEED.table && !proposal_id.is_empty() {
            // The entry's Undo, Approve or Dismiss reads the proposal by it.
            Map::from_iter([("dataSecurityAiProposalId".to_string(), json!(proposal_id))])
        } else {
            Map::new()
        },
        ..FeedItem::default()
    };
    if let Some(issue) = proposal.issue {
        create_feed_item(&deps.service, ISSUE_FEED, line(ISSUE_FEED, issue.id)).await;
    }
    if let Some(store) = proposal.data_store_id {
        create_feed_item(&deps.service, DATA_STORE_FEED, line(DATA_STORE_FEED, store)).await;
    }
}

fn error_message_of(error: &DbError) -> String {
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

/// `DataSecurityAiProposals.propose`: a change an action planned, recorded as a proposal. What
/// happened is the entry Why AI did not act reads.
pub async fn propose(deps: &ExecutorDeps, proposal: Proposal<'_>) -> Result<DecisionEntry, String> {
    let code_tasks = proposal.code_tasks;
    propose_with_code_tasks(deps, deps.clickhouse.as_ref(), code_tasks, proposal).await
}

/// `DataSecurityAiProposals.propose`, carrying `clickhouse` and `code_tasks` for actions that open
/// pull requests without asking when the project's AI rules allow.
pub async fn propose_with_code_tasks(
    deps: &ExecutorDeps,
    clickhouse: Option<&ClickHouseClient>,
    code_tasks: Option<&CodeTaskApiState>,
    proposal: Proposal<'_>,
) -> Result<DecisionEntry, String> {
    let kind = proposal.kind;
    let entry = |reason: DecisionReason, proposal_id: Option<String>| {
        let mut entry = DecisionEntry::new(
            kind.work(),
            reason,
            proposal.work.rule_id.clone(),
            proposal.work.rule_name.clone(),
        );
        entry.kind = Some(kind);
        entry.proposal_id = proposal_id;
        entry
    };
    let earlier = read_same_subject(&deps.pool, &proposal).await?;
    if let Some(same) = earlier
        .iter()
        .find(|earlier| earlier.plan_key == proposal.change.plan_key && earlier.status != "Expired")
    {
        return Ok(entry(
            DecisionReason::AlreadyProposed,
            Some(same.id.to_string()),
        ));
    }

    // A newer plan of the same kind replaces the one still waiting - but every owner rule, data
    // type to turn off and location to leave out is a thing of its own, and replaces none. A kind
    // that plans in lanes replaces only the waiting one of the same lane.
    let lane = plan_lane(&proposal.change.plan_key);
    let replaces = !matches!(
        kind,
        ProposalKind::CreateOwnerRule
            | ProposalKind::TurnOffDataType
            | ProposalKind::AddScanExclusion
    );
    if replaces {
        for waiting in earlier
            .iter()
            .filter(|earlier| plan_lane(&earlier.plan_key) == lane && earlier.status == "Proposed")
        {
            sqlx::query(
                r#"UPDATE "DataSecurityAiProposal"
                   SET "status" = 'Expired', "expiredAt" = $2, "version" = "version" + 1,
                       "updatedAt" = now()
                   WHERE "_id" = $1 AND "status" IN ('Proposed') AND "deletedAt" IS NULL"#,
            )
            .bind(waiting.id)
            .bind(proposal.now)
            .execute(&deps.pool)
            .await
            .map_err(|error| error.to_string())?;
        }
    }

    let safety = proposal.change.safety.unwrap_or_else(|| kind.safety());
    let title = utf16_prefix(&proposal.change.title, 500).to_string();
    // Why it waits, where OneUptime AI could have made it on its own.
    let ask_reason = proposal.verdict.ask_reason.filter(|reason| {
        !proposal.verdict.run_without_asking && *reason != AskReason::WorkAsksFirst
    });
    let mut row: Map<String, Value> = Map::from_iter([
        (
            "projectId".to_string(),
            json!(proposal.project_id.to_string()),
        ),
        ("kind".to_string(), json!(kind.as_str())),
        ("work".to_string(), json!(kind.work().as_str())),
        ("safety".to_string(), json!(safety.as_str())),
        ("status".to_string(), json!("Proposed")),
        ("title".to_string(), json!(title)),
        (
            "changeMarkdown".to_string(),
            json!(proposal.change.change_markdown),
        ),
        (
            "reasonMarkdown".to_string(),
            json!(proposal.change.reason_markdown),
        ),
        (
            "proofMarkdown".to_string(),
            json!(proposal.change.proof_markdown),
        ),
        (
            "undoMarkdown".to_string(),
            json!(proposal.change.undo_markdown),
        ),
        ("plan".to_string(), proposal.change.plan.clone()),
        (
            "planKey".to_string(),
            json!(utf16_prefix(&proposal.change.plan_key, 100)),
        ),
        (
            "planFingerprint".to_string(),
            json!(plan_fingerprint(kind, &proposal.change.plan)),
        ),
        (
            "riskScore".to_string(),
            json!(proposal
                .risk_score
                .or(proposal.issue.map(|issue| issue.risk_score))
                .unwrap_or(0)),
        ),
        (
            "autonomy".to_string(),
            json!(proposal.work.autonomy.as_str()),
        ),
    ]);
    if let Some(issue) = proposal.issue {
        row.insert(
            "dataSecurityIssueId".to_string(),
            json!(issue.id.to_string()),
        );
    }
    if let Some(store) = proposal.data_store_id {
        row.insert("dataStoreId".to_string(), json!(store.to_string()));
    }
    if let Some(group) = proposal.group_id {
        row.insert(
            "dataSecurityIssueGroupId".to_string(),
            json!(group.to_string()),
        );
    }
    if let Some(reason) = ask_reason {
        row.insert("askReason".to_string(), json!(reason.as_str()));
    }
    if let Some(rule_id) = proposal
        .work
        .rule_id
        .as_deref()
        .filter(|id| super::input::is_valid_uuid(id))
    {
        row.insert("autoRemediationRuleId".to_string(), json!(rule_id));
        row.insert(
            "autoRemediationRuleName".to_string(),
            json!(utf16_prefix(
                proposal.work.rule_name.as_deref().unwrap_or_default(),
                100
            )),
        );
    }
    let table = find_table("DataSecurityAiProposal")
        .ok_or("the schema has no table DataSecurityAiProposal")?;
    let created = deps
        .service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await
        .map_err(|error| error.to_string())?;
    let proposal_id = created
        .record
        .get("_id")
        .and_then(ou_db_pg::relation_id::read)
        .unwrap_or_default();

    // After a store's owners are proposed, the owner rules they may share with others' are
    // looked at, once for all of them. Never fails the proposal.
    if kind == ProposalKind::SetStoreOwners
        && !queue_owner_rule_proposals(&deps.pool, proposal.project_id).await
    {
        tracing::error!("DataSecurity AI: what follows proposal {proposal_id} could not be queued");
    }

    if proposal.verdict.run_without_asking {
        if let Ok(proposal_uuid) = Uuid::parse_str(&proposal_id) {
            if matches!(
                kind,
                ProposalKind::ConfirmFindings
                    | ProposalKind::FixTelemetryLeaksInCode
                    | ProposalKind::ScrubTelemetry
                    | ProposalKind::FixIssueGroupInCode
            ) {
                return make_without_asking(
                    deps,
                    clickhouse,
                    code_tasks,
                    &proposal,
                    proposal_uuid,
                    &title,
                    entry,
                )
                .await;
            }
        }
        // A change that always asks waits for a person even if a caller passes run_without_asking.
        tracing::error!("DataSecurity AI: proposal {proposal_id} of a change that always asks was let run without asking; it waits for a person instead");
    }
    let markdown = FeedMarkdown::template(
        &[
            "OneUptime AI proposes: **",
            "**. It waits for a person to approve or dismiss it in Data Security > AI.",
        ],
        &[MarkdownArg::Text(&title)],
    );
    write_timelines(
        deps,
        &proposal,
        &proposal_id,
        "AiProposed",
        PURPLE_500,
        markdown.as_str(),
        Some(proposal.change.change_markdown.as_str()),
    )
    .await;
    let mut proposed = entry(DecisionReason::Proposed, Some(proposal_id));
    proposed.ask_reason = ask_reason;
    Ok(proposed)
}

/// `DataSecurityAiProposals.makeWithoutAsking`: claims the newly created proposal from `Proposed`,
/// applies it as OneUptime (root), writes timelines and containment notices, or records failure.
async fn make_without_asking<F>(
    deps: &ExecutorDeps,
    clickhouse: Option<&ClickHouseClient>,
    code_tasks: Option<&CodeTaskApiState>,
    proposal: &Proposal<'_>,
    proposal_id: Uuid,
    title: &str,
    entry: F,
) -> Result<DecisionEntry, String>
where
    F: Fn(DecisionReason, Option<String>) -> DecisionEntry,
{
    let pid_str = proposal_id.to_string();
    let now = Utc::now();
    let claimed = sqlx::query(
        r#"UPDATE "DataSecurityAiProposal"
           SET "status" = 'Approved', "approvedAt" = $2, "version" = "version" + 1, "updatedAt" = now()
           WHERE "_id" = $1 AND "status" = 'Proposed' AND "deletedAt" IS NULL"#,
    )
    .bind(proposal_id)
    .bind(now)
    .execute(&deps.pool)
    .await
    .map_err(|error| error.to_string())?
    .rows_affected();
    if claimed == 0 {
        return Ok(entry(DecisionReason::Proposed, Some(pid_str)));
    }

    let root = InteractionProps::root();
    let maker = Maker {
        service: &deps.service,
        pool: &deps.pool,
        project_id: proposal.project_id,
        props: &root,
        user_id: "",
    };
    let effective_code_tasks = code_tasks.or(proposal.code_tasks);
    let applied: Result<(Value, String, Option<String>), String> = match proposal.kind {
        ProposalKind::ConfirmFindings => {
            apply_confirm_findings(&maker, Some(&proposal.change.plan), proposal.now)
                .await
                .map(|made| (made.result, made.summary_markdown, None))
                .map_err(|err| error_message_of(&err))
        }
        ProposalKind::FixTelemetryLeaksInCode => {
            let dashboard = DashboardUrl::from_env(&deps.env);
            apply_telemetry_leak_fix(
                &maker,
                clickhouse,
                effective_code_tasks,
                &dashboard,
                Some(&proposal.change.plan),
                None,
                proposal.now,
            )
            .await
            .map(|made| (made.result, made.summary_markdown, None))
            .map_err(|err| error_message_of(&err))
        }
        ProposalKind::ScrubTelemetry => apply_scrub_telemetry(
            &deps.service,
            &deps.pool,
            proposal.project_id,
            proposal.data_store_id,
            Some(&proposal.change.plan),
            &root,
        )
        .await
        .map(|made| (made.result, made.summary_markdown, made.details_markdown))
        .map_err(|err| error_message_of(&err)),
        ProposalKind::FixIssueGroupInCode => {
            let dashboard = DashboardUrl::from_env(&deps.env);
            let previous = deps.env.previous_encryption_secret();
            let desk = GroupFixDesk {
                service: &deps.service,
                pool: &deps.pool,
                code_tasks: effective_code_tasks,
                clouds: proposal.clouds,
                secrets: (deps.service.encryption_secret(), previous.as_deref()),
                dashboard: &dashboard,
                now: Utc::now(),
            };
            apply_fix_group_in_code(
                &desk,
                proposal.project_id,
                proposal.group_id,
                Some(&proposal.change.plan),
                &root,
                None,
            )
            .await
            .map(|made| (made.result, made.summary_markdown, None))
            .map_err(|err| error_message_of(&err))
        }
        other => Err(format!(
            "{} cannot be applied without asking.",
            other.as_str()
        )),
    };

    match applied {
        Ok((result, summary_markdown, details_markdown)) => {
            let noted = until_it_works("saying that OneUptime AI made a change", || {
                note_made(&deps.pool, proposal, proposal_id, &result)
            });
            if let Err(error) = noted.await {
                tracing::error!(
                    "DataSecurity AI: could not mark autonomous proposal {proposal_id} applied: {error}"
                );
            }
            let opening = FeedMarkdown::template(
                &[
                    "OneUptime AI made this change without asking, as the project's AI rules allow: **",
                    "**.",
                ],
                &[MarkdownArg::Text(title)],
            );
            let markdown = format!(
                "{} {summary_markdown} Undo it here, or from Data Security > AI.",
                opening.as_str()
            );
            write_timelines(
                deps,
                proposal,
                &pid_str,
                "AiChangeMade",
                GREEN_500,
                &markdown,
                details_markdown.as_deref(),
            )
            .await;

            Ok(entry(DecisionReason::AppliedWithoutAsking, Some(pid_str)))
        }
        Err(message) => {
            let trimmed = utf16_prefix(&message, 500).to_string();
            let shown = if trimmed.is_empty() {
                "The change could not be made.".to_string()
            } else {
                trimmed
            };
            tracing::error!(
                "DataSecurity AI: could not make proposal {proposal_id} of project {}: {shown}",
                proposal.project_id
            );
            let noted = until_it_works("saying that a change could not be made", || {
                sqlx::query(
                    r#"UPDATE "DataSecurityAiProposal"
                       SET "status" = 'Failed', "failedAt" = $2, "failureMessage" = $3,
                           "version" = "version" + 1, "updatedAt" = now()
                       WHERE "_id" = $1 AND "status" = 'Approved' AND "deletedAt" IS NULL"#,
                )
                .bind(proposal_id)
                .bind(Utc::now())
                .bind(&shown)
                .execute(&deps.pool)
            });
            if let Err(error) = noted.await {
                tracing::error!(
                    "DataSecurity AI: could not record that proposal {proposal_id} failed: {error}"
                );
            }
            let markdown = FeedMarkdown::template(
                &[
                    "The change OneUptime AI proposed could not be made, and nothing changed: ",
                    "",
                ],
                &[MarkdownArg::Text(&shown)],
            );
            write_timelines(
                deps,
                proposal,
                &pid_str,
                "AiChangeFailed",
                RED_500,
                markdown.as_str(),
                None,
            )
            .await;
            let mut failed_entry = entry(DecisionReason::ApplyFailed, Some(pid_str));
            failed_entry.detail = Some(shown);
            Ok(failed_entry)
        }
    }
}

/// Notes on the proposal that its change was made, and with it what the owners of a store that it
/// hid data in are owed: that OneUptime AI did so without asking. Noted already, it does nothing.
async fn note_made(
    pool: &PgPool,
    proposal: &Proposal<'_>,
    proposal_id: Uuid,
    result: &Value,
) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let noted = sqlx::query(
        r#"UPDATE "DataSecurityAiProposal"
           SET "status" = 'AppliedWithoutAsking', "appliedAt" = $2, "result" = $3,
               "version" = "version" + 1, "updatedAt" = now()
           WHERE "_id" = $1 AND "status" = 'Approved' AND "deletedAt" IS NULL"#,
    )
    .bind(proposal_id)
    .bind(Utc::now())
    .bind(result)
    .execute(&mut *transaction)
    .await?;
    if noted.rows_affected() > 0 && proposal.kind == ProposalKind::ScrubTelemetry {
        let notice = ChangeMadeWithoutAsking {
            project_id: proposal.project_id,
            proposal_id,
        };
        let owed = notice.owed(format!("data-security-ai-change:{proposal_id}"));
        owed.write_on(&mut transaction).await?;
    }
    transaction.commit().await
}

/// `DataSecurityAiProposalService.expireWaitingInLane`: expires all `Proposed` proposals of
/// `kind` in `lane` (`planKey LIKE '<lane>:%'`). Returns the count expired.
pub async fn expire_waiting_in_lane(
    pool: &PgPool,
    project_id: Uuid,
    kind: ProposalKind,
    lane: &str,
    at: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    if lane.is_empty()
        || !lane
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Ok(0);
    }
    let prefix = format!("{lane}:%");
    let res = sqlx::query(
        r#"UPDATE "DataSecurityAiProposal"
           SET "status" = 'Expired', "expiredAt" = $1, "version" = "version" + 1, "updatedAt" = now()
           WHERE "projectId" = $2
             AND "kind" = $3
             AND "planKey" LIKE $4
             AND "status" = 'Proposed'
             AND "deletedAt" IS NULL"#,
    )
    .bind(at)
    .bind(project_id)
    .bind(kind.as_str())
    .bind(prefix)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_is_fingerprinted_by_its_kind_and_its_plan_whatever_the_order_of_its_keys() {
        let a = json!({ "owners": [{ "kind": "Team", "id": "t1" }], "dataStoreId": "s1" });
        let b = json!({ "dataStoreId": "s1", "owners": [{ "id": "t1", "kind": "Team" }] });
        let fingerprint = plan_fingerprint(ProposalKind::SetStoreOwners, &a);
        assert_eq!(
            fingerprint,
            plan_fingerprint(ProposalKind::SetStoreOwners, &b)
        );
        assert_eq!(fingerprint.len(), 16);
        assert_ne!(
            fingerprint,
            plan_fingerprint(ProposalKind::CreateOwnerRule, &a)
        );
        // `{"kind":"SetStoreOwners","plan":{"dataStoreId":"s1","owners":[{"id":"t1","kind":"Team"}]}}`
        assert_eq!(
            stable_json_text(&json!({ "kind": "SetStoreOwners", "plan": a })),
            r#"{"kind":"SetStoreOwners","plan":{"dataStoreId":"s1","owners":[{"id":"t1","kind":"Team"}]}}"#
        );
        assert_eq!(plan_lane("owners:abc"), "owners");
        assert_eq!(plan_lane(":abc"), ":abc");
        assert_eq!(plan_lane("plain"), "plain");
    }
}
