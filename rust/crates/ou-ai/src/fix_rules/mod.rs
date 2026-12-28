//! What a project's AI rules do about an incident or an alert: which of them match, and what
//! each that fixes starts or proposes (Node's `AutoRemediationRuleEngineService`).
//!
//! - A rule that runs runbooks starts them, or proposes them: when it asks first, and when it
//!   started as many in the last hour as it may.
//! - A rule that leaves the fix to OneUptime AI has it pick the runbook that fits - one the
//!   rule names, or any of the project's when it names none - and propose it, or start it when
//!   the rule fixes without asking and names its runbooks ([`crate::auto_remediation::plan_runner`]).
//!   OneUptime AI also works out a fix through the rule's MCP servers - all of the project's
//!   when it names none - whose changes it proposes, or makes when the rule fixes without asking
//!   and names its servers ([`crate::auto_remediation::mcp_fix_runner`]), as well as autonomous
//!   command plans on a Runner, Kubernetes cluster, or host AI agent
//!   ([`crate::auto_remediation::execution_runner`]). With no rule set up, OneUptime AI runs
//!   runbook and MCP proposals for every new record and asks for approval before acting.
//! - A rule acts once on an incident or alert, and one gets at most
//!   [`MAX_SUGGESTIONS_PER_SUBJECT`] fixes.
//!
//! When an investigation of a new record was queued, its rules wait until that is over, so a
//! fix starts from what was found ([`apply_rules_to_new_record`]). What was decided is kept
//! (`AutoRemediationDecision`), and the record's AI card words it.

mod decide_again;
mod decision;
mod hourly_starts;
mod matched;
mod remediation_lanes;
mod rounds;
mod try_again;

pub use decide_again::{decide_again_after_linking, decide_fixes_again};
pub(crate) use matched::FixAllowance;
pub use try_again::{
    get_try_again_refusal, remediation_retry_lock_key, try_again_for_subject,
    RemediationTryAgainOutcome, RemediationTryAgainRefusal, IN_FLIGHT_SUGGESTION_STATUSES,
    REMEDIATION_RETRY_LOCK_NAMESPACE, REMEDIATION_TRY_AGAIN_COOLDOWN_SECONDS,
};

use std::collections::HashSet;

use chrono::{DateTime, Duration, Utc};
use ou_db_pg::server_products::{off_reason_in, product_off_message, OffProduct, ProductKey};
use ou_db_pg::server_service;
use ou_model_hooks::rule_evaluation::{answered, RuleEvaluation};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool, Row};
use uuid::Uuid;

use crate::ai_context::read_ai_context;
use crate::ai_rules::{RuleConditions, RuleEntity, RuleSubject, NAMED_CODE_REPOSITORIES};
use crate::auto_remediation::breakers::{
    MAX_CLUSTER_REMEDIATION_ROUNDS, MAX_RESOURCE_REMEDIATION_ROUNDS,
};
use crate::auto_remediation::command_policy::rule_allowlist;
use crate::auto_remediation::mcp_fix_runner::allowance_of;
use crate::auto_remediation::resource_type::AiResourceType;
use crate::auto_remediation::suggestion::Subject as RemediationSubject;
use crate::auto_remediation::target_access::{
    get_project_gates, get_status_for_cluster, get_status_for_resource,
};
use crate::daily_limits::day_start;
use crate::external_mcp::toolkit::McpServerAllowance;
use crate::governance::{
    AUTONOMOUS_AI_FEATURES, LEGACY_ALERT_LANE_FEATURES, LEGACY_INCIDENT_LANE_FEATURES,
};
use crate::policy_gateway::types::{
    PolicyActionCategory, PolicyEvaluationRequest, PolicyExecutionPlane, PolicyRiskTier,
    PolicyTarget,
};
use crate::policy_gateway::PolicyGateway;
use crate::remediation::{
    post_remediation_feed, start_runbook_execution_in_pg, DEFAULT_VERIFICATION_WINDOW_MINUTES,
    MAX_SUGGESTIONS_PER_SUBJECT,
};
use decision::{entry, Reason};
use hourly_starts::StartsLeft;
use matched::MatchedRules;
use rounds::Target;

/// Why a follow-up round asks first when the fix before it could not be undone.
const UNDO_DID_NOT_COMPLETE: &str =
    "the previous fix's rollback did not complete, so its change may still be applied";

/// What the rules decided about one incident or alert.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleEvaluationOutcome {
    /// The decision's row (`AutoRemediationDecision`).
    pub decision_id: Uuid,
    /// Whether it settles a decision that waited for the record's investigation.
    pub settled_waiting_decision: bool,
    /// What it holds, entry by entry.
    pub entries: Vec<Value>,
    /// The fixes started or proposed (`AutoRemediationSuggestion`).
    pub suggestion_ids: Vec<Uuid>,
    /// The runbooks started (`RunbookExecution`).
    pub started_runbook_execution_ids: Vec<Uuid>,
}

/// Asks the rules about an incident (`applyRulesToIncidentById`).
pub async fn evaluate_rules_for_incident(
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
) -> Result<RuleEvaluationOutcome, String> {
    apply_rules(pool, project_id, RuleEntity::Incident, incident_id).await
}

/// Asks the rules about an alert (`applyRulesToAlertById`).
pub async fn evaluate_rules_for_alert(
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
) -> Result<RuleEvaluationOutcome, String> {
    apply_rules(pool, project_id, RuleEntity::Alert, alert_id).await
}

/// The project's switch for fixes of this kind of record.
pub(super) const fn fixes_switch(entity: RuleEntity) -> &'static str {
    match entity {
        RuleEntity::Incident => r#""enableAutomaticIncidentRemediation""#,
        RuleEntity::Alert => r#""enableAutomaticAlertRemediation""#,
    }
}

/// The column that names the record, on fixes and decisions.
pub(super) const fn subject_column(entity: RuleEntity) -> &'static str {
    match entity {
        RuleEntity::Incident => r#""incidentId""#,
        RuleEntity::Alert => r#""alertId""#,
    }
}

/// The record, as what fixes it names it.
const fn subject_of(entity: RuleEntity, id: Uuid) -> RemediationSubject {
    match entity {
        RuleEntity::Incident => RemediationSubject::Incident(id),
        RuleEntity::Alert => RemediationSubject::Alert(id),
    }
}

/// Whether the server has the product of these records switched off (`isSubjectProductOff`).
/// OneUptime AI decides no fix for one then, and writes nothing: it would write to the record,
/// and could start a runbook or a command for it. A fix already proposed waits for the product to
/// be on again.
pub(crate) async fn is_product_off(pool: &PgPool, entity: RuleEntity) -> bool {
    let product = match entity {
        RuleEntity::Incident => ProductKey::Incidents,
        RuleEntity::Alert => ProductKey::Alerts,
    };
    off_reason_in(pool, product).await.is_some()
}

/// What the rules do with a record that was just created (`onIncidentCreated`,
/// `onAlertCreated`): they are asked now, or - when an investigation of it was queued - once
/// that is over. Until then its AI card says that its fixes wait. A record created already
/// resolved (`StartingStage::Resolved`) is over before it was declared, so nothing is remediated;
/// nor is one of a product that is switched off.
pub async fn apply_rules_to_new_record(
    pool: &PgPool,
    project_id: Uuid,
    entity: RuleEntity,
    id: Uuid,
    is_investigation_queued: bool,
) -> Result<(), String> {
    if is_product_off(pool, entity).await {
        return Ok(());
    }
    let subject = subject_of(entity, id);
    if subject.is_resolved(pool).await.map_err(|error| {
        format!(
            "could not check whether the {} is resolved: {error}",
            entity.name()
        )
    })? {
        return Ok(());
    }
    if !is_investigation_queued {
        return apply_rules(pool, project_id, entity, id).await.map(|_| ());
    }
    // A project that fixes nothing by itself has no decision to wait for.
    let sql = format!(
        r#"INSERT INTO "AutoRemediationDecision" ("_id", "version", "projectId", {}, "stage", "entries",
               "createdByActorType")
           SELECT gen_random_uuid(), 1, "_id", $2, 'WaitingForInvestigation', '[]'::jsonb, 'System'
             FROM "Project"
            WHERE "_id" = $1 AND "deletedAt" IS NULL AND COALESCE("enableAi", TRUE) AND {} = TRUE"#,
        subject_column(entity),
        fixes_switch(entity)
    );
    sqlx::query(AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(id)
        .execute(pool)
        .await
        .map(|_| ())
        .map_err(|error| {
            format!("could not record that the fixes wait for the investigation: {error}")
        })
}

/// The incident or alert, and what is decided about it as it goes.
pub(super) struct Subject<'p> {
    pub(super) pool: &'p PgPool,
    pub(super) project_id: Uuid,
    pub(super) entity: RuleEntity,
    pub(super) id: Uuid,
    pub(super) entries: Vec<Value>,
    pub(super) suggestion_ids: Vec<Uuid>,
    pub(super) execution_ids: Vec<Uuid>,
    /// How many more fixes it may get.
    pub(super) budget: i64,
}

/// What the lanes of one decision know of each other (`applyRules`' locals).
pub(super) struct Lanes {
    /// How many rounds of an AI agent on a cluster or host fix the record.
    pub(super) agent_rounds_started: usize,
    /// Whether a pick from any of the project's runbooks was started for the record.
    pub(super) any_runbook_pick_started: bool,
    /// Whether a fix through every one of the project's MCP servers was started for the record:
    /// a second would only ask the same servers the same question.
    pub(super) every_server_mcp_fix_started: bool,
    /// Whether a matching OneUptime AI rule asks before fixing.
    pub(super) another_rule_asks_first: bool,
    /// Whether AI can run, by the LLM provider picked.
    pub(super) ai_available: Vec<(Option<Uuid>, bool)>,
}

/// A rule, as it is applied.
pub(super) struct Rule {
    pub(super) id: Uuid,
    pub(super) name: String,
    is_on: bool,
    pub(super) is_unattended: bool,
    pub(super) fixes: bool,
    /// How it fixes what it matches.
    pub(super) kind: FixKind,
    /// The Runner it picks for OneUptime AI's commands.
    pub(super) runner_id: Option<Uuid>,
    /// Bash allowlist patterns configured on the rule.
    pub(super) command_allowlist: Vec<String>,
    /// The LLM provider it picks.
    pub(super) llm_provider_id: Option<Uuid>,
    /// Its notes for OneUptime AI, when it has any.
    ai_context: Option<String>,
    /// The MCP servers it names; none leaves all of the project's to OneUptime AI.
    pub(super) mcp_servers: Vec<Uuid>,
    /// The code repositories it names, as lower-case ids; none leaves every connected one to it.
    code_repository_ids: Vec<String>,
    pub(super) verification_window_minutes: i64,
    pub(super) resolves_on_recovery: bool,
    pub(super) runbooks: Vec<(Uuid, String)>,
}

/// How a rule fixes what it matches (`AutoRemediationFixKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FixKind {
    /// OneUptime AI fixes: with the rule's runbooks (any when it names none), and with commands
    /// on the rule's Runner when it picks one. What every new rule is.
    OneUptimeAi,
    /// The rule starts every runbook it names, every time ("Run them every time").
    RunbooksEveryTime,
    /// Saved before rules were simplified: OneUptime AI composes commands on Runners, and does
    /// nothing else for it.
    CommandsOnRunners,
    /// Saved before rules were simplified: OneUptime AI picks one of the rule's runbooks (any
    /// when it names none) and proposes it.
    AiPicksRunbook,
}

impl FixKind {
    /// `getAutoRemediationFixKind`: a rule saved without the column reads as OneUptime AI, and
    /// one with both of the old flags composes commands.
    pub(super) fn of(remediation_action: Option<&str>, composes: bool, selects: bool) -> Self {
        if remediation_action == Some("Runbooks") {
            Self::RunbooksEveryTime
        } else if composes {
            Self::CommandsOnRunners
        } else if selects {
            Self::AiPicksRunbook
        } else {
            Self::OneUptimeAi
        }
    }
}

/// What a runbook pick made for no rule carries as its rule's name
/// (`DEFAULT_RUNBOOK_PICK_NAME`).
pub const DEFAULT_RUNBOOK_PICK_NAME: &str = "OneUptime AI";

/// Whether a runbook OneUptime AI picks for a OneUptime AI rule starts at once
/// (`mayAiPickedRunbookStartWithoutAsking`): the rule fixes without asking, names its runbooks -
/// a pick made from text an attacker can write is never started from any of the project's
/// runbooks without a person's approval - no other matching OneUptime AI rule asks first, and
/// no AI agent already fixes the record on a cluster or host.
pub(super) fn may_picked_runbook_start_without_asking(
    is_unattended: bool,
    names_runbooks: bool,
    another_rule_asks_first: bool,
    agent_round_started: bool,
) -> bool {
    is_unattended && names_runbooks && !another_rule_asks_first && !agent_round_started
}

/// Whether the fix through MCP servers OneUptime AI works out for a OneUptime AI rule may make its
/// changes without asking (`mayMcpFixChangeWithoutAsking`): the rule fixes without asking and
/// names its servers - with none named, a change is always proposed, as a runbook picked from all
/// of the project's is - no other matching rule asks first, and no other fix of the record runs
/// on its own: an AI agent's round on a cluster or host, or a runbook the rule's pick starts. Two
/// unattended fixes of one record would verify on top of each other.
pub(super) fn may_mcp_fix_change_without_asking(
    is_unattended: bool,
    names_mcp_servers: bool,
    another_rule_asks_first: bool,
    agent_round_started: bool,
    unattended_pick_started: bool,
) -> bool {
    is_unattended
        && names_mcp_servers
        && !another_rule_asks_first
        && !agent_round_started
        && !unattended_pick_started
}

/// The most fixes through MCP servers one incident or alert gets, its follow-up rounds included
/// (`MAX_MCP_REMEDIATION_ROUNDS_PER_SUBJECT`).
pub const MAX_MCP_REMEDIATION_ROUNDS_PER_SUBJECT: i64 = 2;

/// `applyRules`: the project's switches, the fixes the record already has, the rules that
/// match it, and what each that fixes does.
pub(super) async fn apply_rules(
    pool: &PgPool,
    project_id: Uuid,
    entity: RuleEntity,
    id: Uuid,
) -> Result<RuleEvaluationOutcome, String> {
    match decide_and_record(pool, project_id, entity, id).await? {
        (_, Some(error)) => Err(error),
        (outcome, None) => Ok(outcome),
    }
}

/// [`apply_rules`], with the error that stopped the evaluation, if one did, beside the decision
/// that says so: `Err` only when the record was not read or no decision was written down.
pub(super) async fn decide_and_record(
    pool: &PgPool,
    project_id: Uuid,
    entity: RuleEntity,
    id: Uuid,
) -> Result<(RuleEvaluationOutcome, Option<String>), String> {
    let matched_on = RuleSubject::load(pool, project_id, entity, id)
        .await
        .map_err(|error| format!("could not read the {}: {error}", entity.name()))?
        .ok_or_else(|| format!("{} '{id}' not found in project.", entity.name()))?;
    let mut subject = Subject {
        pool,
        project_id,
        entity,
        id,
        entries: Vec::new(),
        suggestion_ids: Vec::new(),
        execution_ids: Vec::new(),
        budget: MAX_SUGGESTIONS_PER_SUBJECT,
    };
    let stopped_by = subject.decide(&matched_on).await.err();
    if let Some(error) = &stopped_by {
        // What was started before it failed stays in the decision.
        tracing::error!(%project_id, subject_id = %id, "AI: could not apply the AI rules: {error}");
        subject.decided(entry(Reason::EvaluationFailed));
    }
    Ok((subject.record().await?, stopped_by))
}

/// Starts the follow-up round through MCP servers after a fix through them that did not help,
/// once its undo settled (`startFollowUpMcpRemediation`): for the same rule - or for the project,
/// when no rule made the fix - while it is on and fixes, and always proposed for a person's
/// approval, never made on its own: what the first round changed may still stand. An incident or
/// alert gets at most [`MAX_MCP_REMEDIATION_ROUNDS_PER_SUBJECT`] fixes through MCP servers.
/// Whether it started; one that cannot be started says why in the log.
pub async fn start_follow_up_mcp_fix(
    pool: &PgPool,
    project_id: Uuid,
    rule_id: Option<Uuid>,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
) -> bool {
    match follow_up_mcp_fix(pool, project_id, rule_id, incident_id, alert_id).await {
        Ok(started) => started,
        Err(error) => {
            tracing::error!(%project_id, "AI: the follow-up fix through MCP servers failed: {error}");
            false
        }
    }
}

pub(super) async fn follow_up_mcp_fix(
    pool: &PgPool,
    project_id: Uuid,
    rule_id: Option<Uuid>,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
) -> Result<bool, String> {
    let is_ai_on: Option<Option<bool>> = sqlx::query_scalar(
        r#"SELECT "enableAi" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| format!("could not read the project: {error}"))?;
    if !is_ai_on.is_some_and(|on| on != Some(false)) {
        return Ok(false);
    }
    let (entity, id) = match (incident_id, alert_id) {
        (Some(id), _) => (RuleEntity::Incident, id),
        (None, Some(id)) => (RuleEntity::Alert, id),
        (None, None) => return Ok(false),
    };
    let sql = format!(
        r#"SELECT COUNT(*) FROM "AutoRemediationSuggestion"
            WHERE {} = $1 AND "suggestionType" = 'McpToolCalls' AND "deletedAt" IS NULL"#,
        subject_column(entity)
    );
    let rounds: i64 = sqlx::query_scalar(AssertSqlSafe(sql))
        .bind(id)
        .fetch_one(pool)
        .await
        .map_err(|error| format!("could not count the fixes through MCP servers: {error}"))?;
    if rounds >= MAX_MCP_REMEDIATION_ROUNDS_PER_SUBJECT {
        tracing::debug!(%project_id, subject_id = %id, "AI: a record had {rounds} fixes through MCP servers; no follow-up is started.");
        return Ok(false);
    }
    let rule = match rule_id {
        None => None,
        Some(rule_id) => match Rule::that_fixes(pool, project_id, rule_id)
            .await
            .map_err(|error| format!("could not read the AI rule: {error}"))?
        {
            Some(rule) => Some(rule),
            None => return Ok(false),
        },
    };
    let mut subject = Subject {
        pool,
        project_id,
        entity,
        id,
        entries: Vec::new(),
        suggestion_ids: Vec::new(),
        execution_ids: Vec::new(),
        budget: MAX_SUGGESTIONS_PER_SUBJECT,
    };
    let allowance = rule.as_ref().map_or(McpServerAllowance::Every, |rule| {
        allowance_of(rule.mcp_servers.clone())
    });
    if !subject.may_fix_through_mcp_servers(&allowance).await {
        return Ok(false);
    }
    subject.start_mcp_fix(rule.as_ref(), false).await
}

/// Starts a follow-up cluster remediation round after a previous cluster fix failed verification
/// and its rollback settled (`startFollowUpClusterRemediation`).
///
/// Capped at [`MAX_CLUSTER_REMEDIATION_ROUNDS`] rounds per cluster per subject. It runs on its own
/// only under Bypass approval, and asks there too when an AI rule does, and when `force_suggest` is
/// true (e.g. rollback did not complete). None starts once no AI rule lets OneUptime AI fix the
/// subject. It uses the LLM provider of the round before it.
#[allow(clippy::too_many_arguments)]
pub async fn start_follow_up_cluster_remediation(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    force_suggest: bool,
    force_suggest_reason: Option<&str>,
) -> bool {
    match follow_up_cluster_remediation(
        pool,
        project_id,
        cluster_id,
        incident_id,
        alert_id,
        force_suggest,
        force_suggest_reason,
    )
    .await
    {
        Ok(started) => started,
        Err(error) => {
            tracing::error!(
                %project_id,
                %cluster_id,
                "AI: follow-up cluster remediation failed: {error}"
            );
            false
        }
    }
}

pub(super) async fn follow_up_cluster_remediation(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    force_suggest: bool,
    force_suggest_reason: Option<&str>,
) -> Result<bool, String> {
    let gates = get_project_gates(pool, project_id)
        .await
        .map_err(|e| format!("could not read project gates: {e}"))?;
    if !gates.is_ai_enabled || !gates.has_llm_provider {
        return Ok(false);
    }
    let (entity, id) = match (incident_id, alert_id) {
        (Some(id), _) => (RuleEntity::Incident, id),
        (None, Some(id)) => (RuleEntity::Alert, id),
        (None, None) => return Ok(false),
    };
    let sql = format!(
        r#"SELECT COUNT(*) FROM "AutoRemediationSuggestion"
            WHERE "projectId" = $1 AND {} = $2 AND "kubernetesClusterId" = $3
              AND "suggestionType" = 'CommandPlan' AND "deletedAt" IS NULL"#,
        subject_column(entity)
    );
    let existing_rounds: i64 = sqlx::query_scalar(AssertSqlSafe(sql))
        .bind(project_id)
        .bind(id)
        .bind(cluster_id)
        .fetch_one(pool)
        .await
        .map_err(|e| format!("could not count cluster rounds: {e}"))?;
    if existing_rounds >= i64::from(MAX_CLUSTER_REMEDIATION_ROUNDS) {
        return Ok(false);
    }
    let Some(status) = get_status_for_cluster(pool, project_id, cluster_id, Some(&gates))
        .await
        .map_err(|e| format!("could not read cluster status: {e}"))?
    else {
        return Ok(false);
    };
    if !status.is_remediation_ready {
        return Ok(false);
    }
    let next_round = u32::try_from(existing_rounds).unwrap_or(1) + 1;
    let mut subject = Subject {
        pool,
        project_id,
        entity,
        id,
        entries: Vec::new(),
        suggestion_ids: Vec::new(),
        execution_ids: Vec::new(),
        budget: MAX_SUGGESTIONS_PER_SUBJECT,
    };
    let asks_first = force_suggest.then_some(force_suggest_reason.unwrap_or(UNDO_DID_NOT_COMPLETE));
    subject
        .start_next_round(Target::from(&status), next_round, asks_first)
        .await
}

/// Starts a follow-up resource remediation round after a previous resource fix failed verification
/// and its rollback settled (`startFollowUpResourceRemediation`).
///
/// Capped at [`MAX_RESOURCE_REMEDIATION_ROUNDS`] rounds per resource per subject. It runs on its
/// own only under Bypass approval, and asks there too when an AI rule does, and when
/// `force_suggest` is true. None starts once no AI rule lets OneUptime AI fix the subject. It uses
/// the LLM provider of the round before it.
#[allow(clippy::too_many_arguments)]
pub async fn start_follow_up_resource_remediation(
    pool: &PgPool,
    project_id: Uuid,
    resource_type: AiResourceType,
    resource_id: Uuid,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    force_suggest: bool,
    force_suggest_reason: Option<&str>,
) -> bool {
    match follow_up_resource_remediation(
        pool,
        project_id,
        resource_type,
        resource_id,
        incident_id,
        alert_id,
        force_suggest,
        force_suggest_reason,
    )
    .await
    {
        Ok(started) => started,
        Err(error) => {
            tracing::error!(
                %project_id,
                resource_type = resource_type.as_str(),
                %resource_id,
                "AI: follow-up resource remediation failed: {error}"
            );
            false
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn follow_up_resource_remediation(
    pool: &PgPool,
    project_id: Uuid,
    resource_type: AiResourceType,
    resource_id: Uuid,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    force_suggest: bool,
    force_suggest_reason: Option<&str>,
) -> Result<bool, String> {
    let gates = get_project_gates(pool, project_id)
        .await
        .map_err(|e| format!("could not read project gates: {e}"))?;
    if !gates.is_ai_enabled || !gates.has_llm_provider {
        return Ok(false);
    }
    let (entity, id) = match (incident_id, alert_id) {
        (Some(id), _) => (RuleEntity::Incident, id),
        (None, Some(id)) => (RuleEntity::Alert, id),
        (None, None) => return Ok(false),
    };
    let sql = format!(
        r#"SELECT COUNT(*) FROM "AutoRemediationSuggestion"
            WHERE "projectId" = $1 AND {} = $2
              AND "resourceType" = $3 AND "resourceId" = $4
              AND "suggestionType" = 'CommandPlan' AND "deletedAt" IS NULL"#,
        subject_column(entity)
    );
    let existing_rounds: i64 = sqlx::query_scalar(AssertSqlSafe(sql))
        .bind(project_id)
        .bind(id)
        .bind(resource_type.as_str())
        .bind(resource_id)
        .fetch_one(pool)
        .await
        .map_err(|e| format!("could not count resource rounds: {e}"))?;
    if existing_rounds >= i64::from(MAX_RESOURCE_REMEDIATION_ROUNDS) {
        return Ok(false);
    }
    let Some(status) =
        get_status_for_resource(pool, project_id, resource_type, resource_id, Some(&gates))
            .await
            .map_err(|e| format!("could not read resource status: {e}"))?
    else {
        return Ok(false);
    };
    if !status.is_remediation_ready {
        return Ok(false);
    }
    let next_round = u32::try_from(existing_rounds).unwrap_or(1) + 1;
    let mut subject = Subject {
        pool,
        project_id,
        entity,
        id,
        entries: Vec::new(),
        suggestion_ids: Vec::new(),
        execution_ids: Vec::new(),
        budget: MAX_SUGGESTIONS_PER_SUBJECT,
    };
    let asks_first = force_suggest.then_some(force_suggest_reason.unwrap_or(UNDO_DID_NOT_COMPLETE));
    subject
        .start_next_round(Target::from(&status), next_round, asks_first)
        .await
}

impl Subject<'_> {
    pub(super) async fn decide(&mut self, matched_on: &RuleSubject) -> Result<(), String> {
        let sql = format!(
            r#"SELECT COALESCE("enableAi", TRUE) AS "isAiOn", COALESCE({}, FALSE) AS "isFixingOn"
                 FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            fixes_switch(self.entity)
        );
        let project = sqlx::query(AssertSqlSafe(sql.as_str()))
            .bind(self.project_id)
            .fetch_optional(self.pool)
            .await
            .map_err(|error| format!("could not read the project's switches: {error}"))?
            .ok_or("Project not found.")?;
        let is = |name: &str| project.try_get::<bool, _>(name).unwrap_or(false);
        for (is_on, reason) in [
            (is("isAiOn"), Reason::EnableAiOff),
            (is("isFixingOn"), Reason::RemediationOff),
        ] {
            if !is_on {
                self.decided(entry(reason));
                return Ok(());
            }
        }

        let sql = format!(
            r#"SELECT "autoRemediationRuleId", "kubernetesClusterId", "resourceId", "suggestionType"
                 FROM "AutoRemediationSuggestion"
                WHERE "projectId" = $1 AND {} = $2 AND "deletedAt" IS NULL"#,
            subject_column(self.entity)
        );
        type Existing = (Option<Uuid>, Option<Uuid>, Option<Uuid>, Option<String>);
        let existing: Vec<Existing> = sqlx::query_as(AssertSqlSafe(sql.as_str()))
            .bind(self.project_id)
            .bind(self.id)
            .fetch_all(self.pool)
            .await
            .map_err(|error| format!("could not read the fixes it already has: {error}"))?;
        self.budget -= i64::try_from(existing.len()).unwrap_or(i64::MAX);
        if self.budget <= 0 {
            self.decided(entry(Reason::SuggestionLimitReached));
            return Ok(());
        }
        let acted: HashSet<Uuid> = existing.iter().filter_map(|fix| fix.0).collect();
        let existing_cluster_ids: HashSet<Uuid> = existing.iter().filter_map(|fix| fix.1).collect();
        let has_existing_resource_round = existing.iter().any(|fix| fix.2.is_some());

        let mut lanes = Lanes {
            // An AI agent fixes the record on a cluster or host already: a runbook OneUptime AI
            // picks then waits for approval.
            agent_rounds_started: existing
                .iter()
                .filter(|fix| fix.1.is_some() || fix.2.is_some())
                .count(),
            // One pick from any runbook per record (`isDefaultRunbookPick`).
            any_runbook_pick_started: existing.iter().any(|fix| {
                fix.0.is_none()
                    && fix.1.is_none()
                    && fix.2.is_none()
                    && !matches!(fix.3.as_deref(), Some("CommandPlan" | "McpToolCalls"))
            }),
            // One fix through every server per record (`hasMcpFix`).
            every_server_mcp_fix_started: existing
                .iter()
                .any(|fix| fix.3.as_deref() == Some("McpToolCalls")),
            another_rule_asks_first: false,
            ai_available: Vec::new(),
        };

        let rules = MatchedRules::of(self.pool, matched_on).await?;
        let (checked, matching) = (rules.checked, &rules.matching);
        if checked > 0 {
            if matching.is_empty() {
                let mut nothing = entry(Reason::NotMatchedByAnyRule);
                nothing.insert("rulesChecked".to_string(), json!(checked));
                self.decided(nothing);
                return Ok(());
            }
            if !matching.iter().any(|rule| rule.fixes) {
                let mut only_investigate = matching[0].entry(Reason::MatchedRulesDoNotFix);
                only_investigate.insert("rulesChecked".to_string(), json!(matching.len()));
                self.decided(only_investigate);
                return Ok(());
            }
        }

        let fixing: Vec<&Rule> = matching.iter().filter(|rule| rule.fixes).collect();
        let ai_fix_rules: Vec<&Rule> = rules.ai_fix_rules().collect();
        let is_ai_fix_on = checked == 0 || !ai_fix_rules.is_empty();
        if checked > 0 && ai_fix_rules.is_empty() {
            self.decided(entry(Reason::NoAiFixRuleMatched));
        }
        // Of several matching OneUptime AI rules, one that asks before fixing makes the others'
        // fixes ask too (including cluster and resource rounds), and so does one that may match.
        let asking_rule = rules.asking_rule();
        lanes.another_rule_asks_first = asking_rule.is_some();
        let asking_rule = asking_rule.map(|rule| rule.name.as_str());
        let rounds_llm_provider_id = ai_fix_rules.iter().find_map(|rule| rule.llm_provider_id);

        if is_ai_fix_on {
            let has_existing_round = lanes.agent_rounds_started > 0;
            let cluster_rounds = self
                .apply_cluster_level_remediation(
                    &existing_cluster_ids,
                    has_existing_resource_round,
                    asking_rule,
                    rounds_llm_provider_id,
                )
                .await;
            lanes.agent_rounds_started += cluster_rounds;
            if self.budget > 0 {
                lanes.agent_rounds_started += self
                    .apply_resource_level_remediation(
                        cluster_rounds > 0,
                        has_existing_round,
                        asking_rule,
                        rounds_llm_provider_id,
                    )
                    .await;
            } else {
                self.decided(entry(Reason::ResourceSkippedLimit));
            }
            if self.budget <= 0 {
                if !fixing.is_empty() {
                    self.decided(entry(Reason::RulesSkippedLimit));
                }
                return Ok(());
            }
        }

        if fixing.is_empty() {
            // No rule is set up: OneUptime AI fixes every record. It may pick any of the
            // project's runbooks for it, and fix through any of its MCP servers - what it finds
            // is proposed, never started or made on its own.
            if self.budget > 0
                && !lanes.any_runbook_pick_started
                && self.start_default_runbook_pick(&mut lanes).await?
            {
                self.budget -= 1;
            }
            if self.budget > 0
                && !lanes.every_server_mcp_fix_started
                && self.start_default_mcp_fix(&mut lanes).await?
            {
                self.budget -= 1;
            }
            return Ok(());
        }

        for rule in fixing {
            self.apply(rule, &acted, &mut lanes).await?;
        }
        Ok(())
    }

    /// Whether the project has an enabled runbook to pick from - one of `runbook_ids` when it
    /// names some (`hasRunbooksToPick`). While Runbooks is switched off on the server, OneUptime
    /// AI picks no runbook so it never spends a model run on an unapprovable proposal.
    pub(super) async fn has_runbooks_to_pick(&self, runbook_ids: &[Uuid]) -> Result<bool, String> {
        if off_reason_in(self.pool, ProductKey::Runbooks)
            .await
            .is_some()
        {
            return Ok(false);
        }
        sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "Runbook"
                    WHERE "projectId" = $1 AND "isEnabled" = TRUE AND "deletedAt" IS NULL
                      AND (cardinality($2::uuid[]) = 0 OR "_id" = ANY($2::uuid[])))"#,
        )
        .bind(self.project_id)
        .bind(runbook_ids)
        .fetch_one(self.pool)
        .await
        .map_err(|error| format!("could not read the runbooks to pick from: {error}"))
    }

    /// Whether AI can run for a rule that picks `llm_provider_id`: a provider to run on - the
    /// pick, or what it falls back to, the project's default, else a global one
    /// (`LlmProviderChoice.decide`, `getLLMProviderForProject`). Read once per pick.
    pub(super) async fn is_ai_available(
        &self,
        lanes: &mut Lanes,
        llm_provider_id: Option<Uuid>,
    ) -> Result<bool, String> {
        if let Some((_, known)) = lanes
            .ai_available
            .iter()
            .find(|(pick, _)| *pick == llm_provider_id)
        {
            return Ok(*known);
        }
        let is_available: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "LlmProvider" p
                    WHERE p."deletedAt" IS NULL
                      AND (($2::uuid IS NOT NULL AND p."_id" = $2
                             AND (p."projectId" = $1 OR COALESCE(p."isGlobalLlm", FALSE)))
                        OR (p."projectId" = $1 AND COALESCE(p."isDefault", FALSE))
                        OR (p."projectId" IS NULL AND COALESCE(p."isGlobalLlm", FALSE))))"#,
        )
        .bind(self.project_id)
        .bind(llm_provider_id)
        .fetch_one(self.pool)
        .await
        .map_err(|error| format!("could not read the project's LLM providers: {error}"))?;
        lanes.ai_available.push((llm_provider_id, is_available));
        Ok(is_available)
    }

    /// The project's own pick when no rule is set up (`startDefaultRunbookPick`): OneUptime AI
    /// picks any of the project's runbooks, and proposes it. Nothing is started, and nothing is
    /// said, without an enabled runbook or an LLM provider. Whether it said anything.
    pub(super) async fn start_default_runbook_pick(
        &mut self,
        lanes: &mut Lanes,
    ) -> Result<bool, String> {
        if !self.has_runbooks_to_pick(&[]).await? || !self.is_ai_available(lanes, None).await? {
            return Ok(false);
        }
        let is_started = self.start_ai_planning(None, false, false).await?;
        self.decided(entry(if is_started {
            Reason::AiPickingRunbook
        } else {
            Reason::AiRunbookPickNotStarted
        }));
        Ok(true)
    }

    /// One matching rule that fixes; `acted` are the rules that acted on the record before.
    pub(super) async fn apply(
        &mut self,
        rule: &Rule,
        acted: &HashSet<Uuid>,
        lanes: &mut Lanes,
    ) -> Result<(), String> {
        if self.budget <= 0 {
            self.decided(rule.entry(Reason::RuleSkippedLimit));
            return Ok(());
        }
        if acted.contains(&rule.id) {
            self.decided(rule.entry(Reason::RuleAlreadyProposed));
            return Ok(());
        }
        match rule.kind {
            FixKind::OneUptimeAi => return self.apply_ai_fix(rule, lanes).await,
            FixKind::CommandsOnRunners => {
                if !self.is_ai_available(lanes, rule.llm_provider_id).await? {
                    self.decided(rule.entry(Reason::RuleSkippedNoLlmProvider));
                    return Ok(());
                }
                let is_started = self
                    .start_ai_command_run(rule, lanes.another_rule_asks_first)
                    .await?;
                self.decided(rule.entry(if is_started {
                    Reason::RuleAiComposingCommands
                } else {
                    Reason::RuleAiRunNotStarted
                }));
                if is_started {
                    self.budget -= 1;
                }
                return Ok(());
            }
            FixKind::AiPicksRunbook => {
                if !self.is_ai_available(lanes, rule.llm_provider_id).await? {
                    self.decided(rule.entry(Reason::RuleSkippedNoLlmProvider));
                    return Ok(());
                }
                // Saved before rules were simplified: its pick is always proposed.
                let is_started = self.start_ai_planning(Some(rule), false, true).await?;
                self.decided(rule.entry(if is_started {
                    Reason::RuleAiPickingRunbook
                } else {
                    Reason::RuleAiRunNotStarted
                }));
                self.budget -= 1;
                return Ok(());
            }
            FixKind::RunbooksEveryTime => {}
        }
        if rule.runbooks.is_empty() {
            self.decided(rule.entry(Reason::RuleHasNoRunbooks));
            return Ok(());
        }
        // What a rule that fixes without asking still starts this hour.
        let mut starts_left = if rule.is_unattended {
            Some(StartsLeft::of(rule, self.pool).await?)
        } else {
            None
        };
        for (runbook_id, runbook_name) in &rule.runbooks {
            if self.budget <= 0 {
                self.decided(rule.entry(Reason::RuleSkippedLimit));
                break;
            }
            let runbook = Runbook {
                id: *runbook_id,
                name: runbook_name,
            };
            let may_start = match &mut starts_left {
                Some(starts_left) => starts_left.take().await,
                None => false,
            };
            let reason = if may_start {
                if self.start(rule, &runbook).await? {
                    Reason::RuleRunbookStarted
                } else {
                    Reason::RuleRunbookNotStarted
                }
            } else {
                self.propose(rule, &runbook, rule.is_unattended).await?;
                if rule.is_unattended {
                    Reason::RuleRunbookProposedByCircuitBreaker
                } else {
                    Reason::RuleRunbookProposed
                }
            };
            let mut decided = rule.entry(reason);
            decided.insert("runbookId".to_string(), json!(runbook.id.to_string()));
            decided.insert("runbookName".to_string(), json!(runbook.name));
            self.decided(decided);
            self.budget -= 1;
        }
        if let Some(mut starts_left) = starts_left {
            starts_left.end_turn().await;
        }
        Ok(())
    }

    /// Adds `entry` to what is decided.
    pub(super) fn decided(&mut self, entry: Map<String, Value>) {
        self.entries.push(Value::Object(entry));
    }

    pub(super) fn incident_id(&self) -> Option<Uuid> {
        (self.entity == RuleEntity::Incident).then_some(self.id)
    }

    pub(super) fn alert_id(&self) -> Option<Uuid> {
        (self.entity == RuleEntity::Alert).then_some(self.id)
    }

    pub(super) fn remediation_subject(&self) -> RemediationSubject {
        subject_of(self.entity, self.id)
    }

    pub(super) async fn tell(&self, markdown: &str) {
        post_remediation_feed(
            self.pool,
            self.project_id,
            self.incident_id(),
            self.alert_id(),
            None,
            markdown,
            Utc::now(),
        )
        .await;
    }

    /// Proposes a runbook, which starts once someone approves it (`suggestRunbook`).
    pub(super) async fn propose(
        &mut self,
        rule: &Rule,
        runbook: &Runbook<'_>,
        started_too_many: bool,
    ) -> Result<(), String> {
        let rationale = if started_too_many {
            "Proposed by a FullAuto rule that was downgraded to suggest-only by the hourly circuit breaker (too many recent auto-executions). Approve to start the runbook."
        } else {
            "Proposed by a matching AI rule. Approve to start the runbook."
        };
        self.keep_suggestion(rule, runbook, None, rationale).await?;
        self.tell(&format!(
            "⚡ **AI rule \"{}\" proposed runbook \"{}\".** Review and approve it with one click to start remediation.",
            ou_markdown::escape_markdown_inline(&rule.name),
            ou_markdown::escape_markdown_inline(runbook.name)
        ))
        .await;
        Ok(())
    }

    /// Starts a runbook (`autoExecuteRunbook`); whether it started.
    pub(super) async fn start(
        &mut self,
        rule: &Rule,
        runbook: &Runbook<'_>,
    ) -> Result<bool, String> {
        let rule_name = ou_markdown::escape_markdown_inline(&rule.name);
        let runbook_name = ou_markdown::escape_markdown_inline(runbook.name);

        if let Some(reason) = off_reason_in(self.pool, ProductKey::Runbooks).await {
            let off_msg = product_off_message(OffProduct {
                product: ProductKey::Runbooks,
                reason,
            });
            self.tell(&format!(
                "⚡ **AI rule \"{rule_name}\" matched, but runbook \"{runbook_name}\" was not started.** {off_msg}"
            ))
            .await;
            return Ok(false);
        }

        let runbook_policy = PolicyGateway::new(self.pool.clone())
            .evaluate(
                PolicyEvaluationRequest {
                    project_id: self.project_id.to_string(),
                    plane: PolicyExecutionPlane::Runbook,
                    action: "auto_execute_runbook".to_string(),
                    risk_tier: PolicyRiskTier::StandardWrite,
                    category: Some(PolicyActionCategory::ReliabilityFix),
                    is_reliability_fix: Some(true),
                    is_automated: Some(true),
                    actor_user_id: None,
                    approved_by_user_ids: None,
                    target: Some(PolicyTarget {
                        runbook_id: Some(runbook.id.to_string()),
                        resource_type: Some("Runbook".to_string()),
                        resource_id: Some(runbook.id.to_string()),
                        resource_name: (!runbook.name.is_empty()).then(|| runbook.name.to_string()),
                        ..PolicyTarget::default()
                    }),
                    evaluated_at: None,
                    correlation_id: Some(self.id.to_string()),
                    metadata: None,
                },
                None,
            )
            .await
            .decision;
        if runbook_policy.denied {
            self.tell(&format!(
                "⚡ **AI rule \"{rule_name}\" matched, but policy gateway blocked runbook \"{runbook_name}\".** {}",
                ou_markdown::escape_markdown_inline(&runbook_policy.summary)
            ))
            .await;
            return Ok(false);
        }
        if runbook_policy.requires_approval {
            self.propose(rule, runbook, false).await?;
            return Ok(false);
        }

        // The rules hold only a pool: the server's own service tells the audit log of the run.
        let records = server_service();
        let started = match runbook.can_start(self.pool).await? {
            false => None,
            true => start_runbook_execution_in_pg(
                (self.pool, records.as_deref()),
                self.project_id,
                runbook.id,
                self.incident_id(),
                self.alert_id(),
                "AutoRemediation",
                None,
            )
            .await
            .map_err(|error| {
                tracing::error!(rule_id = %rule.id, runbook_id = %runbook.id, "AI: could not start an AI rule's runbook: {error}");
            })
            .ok(),
        };
        let Some(execution_id) = started else {
            self.tell(&format!(
                "⚡ **AI rule \"{rule_name}\" matched, but runbook \"{runbook_name}\" could not be started** (it may be disabled or have no steps)."
            ))
            .await;
            return Ok(false);
        };
        self.execution_ids.push(execution_id);
        self.keep_suggestion(
            rule,
            runbook,
            Some(execution_id),
            "Automatically executed by an AI rule that fixes without asking.",
        )
        .await?;
        self.tell(&format!(
            "⚡ **AI rule \"{rule_name}\" automatically started runbook \"{runbook_name}\".** Follow its progress on the runbook execution page."
        ))
        .await;
        Ok(true)
    }

    /// Keeps a fix: one that runs already, whose verification starts now, or one that waits
    /// for an approval.
    pub(super) async fn keep_suggestion(
        &mut self,
        rule: &Rule,
        runbook: &Runbook<'_>,
        execution_id: Option<Uuid>,
        rationale: &str,
    ) -> Result<(), String> {
        let snapshot = |name: &str, fallback: &str| -> String {
            let name = if name.is_empty() { fallback } else { name };
            name.chars().take(100).collect()
        };
        let id = Uuid::new_v4();
        let (status, mode) = match execution_id {
            Some(_) => ("AutoExecuted", "FullAuto"),
            None => ("Suggested", "Suggest"),
        };
        let deadline: Option<DateTime<Utc>> =
            execution_id.map(|_| Utc::now() + Duration::minutes(rule.verification_window_minutes));
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "version", "projectId", "autoRemediationRuleId", "ruleNameSnapshot",
                   "incidentId", "alertId", "runbookId", "runbookNameSnapshot", "status",
                   "executionMode", "suggestionType", "runbookExecutionId", "verificationStatus",
                   "verificationDeadlineAt", "verificationWindowMinutes", "autoResolveOnRecovery",
                   "rationaleMarkdown", "createdByActorType"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'Runbook', $11, $12, $13, $14, $15, $16,
                       'System')"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(rule.id)
        .bind(snapshot(&rule.name, "AI rule"))
        .bind(self.incident_id())
        .bind(self.alert_id())
        .bind(runbook.id)
        .bind(snapshot(runbook.name, "Runbook"))
        .bind(status)
        .bind(mode)
        .bind(execution_id)
        .bind(execution_id.map(|_| "Pending"))
        .bind(deadline)
        .bind(i32::try_from(rule.verification_window_minutes).unwrap_or(i32::MAX))
        .bind(rule.resolves_on_recovery)
        .bind(rationale)
        .execute(self.pool)
        .await
        .map_err(|error| format!("could not keep a rule's fix: {error}"))?;
        self.suggestion_ids.push(id);
        Ok(())
    }

    /// Keeps the decision: the one that waited for the investigation, settled, else a new one.
    pub(super) async fn record(self) -> Result<RuleEvaluationOutcome, String> {
        let failed =
            |error: sqlx::Error| format!("could not keep what the AI rules decided: {error}");
        let entries = Value::Array(self.entries.clone());
        let column = subject_column(self.entity);
        let sql = format!(
            r#"UPDATE "AutoRemediationDecision"
                  SET "stage" = 'Evaluated', "entries" = $3, "updatedAt" = now(),
                      "version" = "version" + 1
                WHERE "_id" = (
                          SELECT "_id" FROM "AutoRemediationDecision"
                           WHERE "projectId" = $1 AND {column} = $2
                             AND "stage" = 'WaitingForInvestigation' AND "deletedAt" IS NULL
                           ORDER BY "createdAt" DESC LIMIT 1)
                  AND "stage" = 'WaitingForInvestigation'
            RETURNING "_id""#
        );
        let settled: Option<Uuid> = sqlx::query_scalar(AssertSqlSafe(sql.as_str()))
            .bind(self.project_id)
            .bind(self.id)
            .bind(&entries)
            .fetch_optional(self.pool)
            .await
            .map_err(failed)?;
        let decision_id = match settled {
            Some(id) => id,
            None => {
                let sql = format!(
                    r#"INSERT INTO "AutoRemediationDecision" ("_id", "version", "projectId", {column}, "stage", "entries",
                           "createdByActorType")
                       VALUES (gen_random_uuid(), 1, $1, $2, 'Evaluated', $3,
                               'System') RETURNING "_id""#
                );
                sqlx::query_scalar(AssertSqlSafe(sql.as_str()))
                    .bind(self.project_id)
                    .bind(self.id)
                    .bind(&entries)
                    .fetch_one(self.pool)
                    .await
                    .map_err(failed)?
            }
        };
        Ok(RuleEvaluationOutcome {
            decision_id,
            settled_waiting_decision: settled.is_some(),
            entries: self.entries,
            suggestion_ids: self.suggestion_ids,
            started_runbook_execution_ids: self.execution_ids,
        })
    }
}

/// What a rule is read with, as `r`, beside [`NAMED_CODE_REPOSITORIES`].
const RULE_COLUMNS: &str = r#"r."_id", r."name", r."fixes", r."executionMode", r."remediationAction",
       COALESCE(r."isEnabled", TRUE) AS "isEnabled",
       r."aiComposesCommands", r."aiSelectsRunbook", r."runnerId", r."commandAllowlist",
       r."llmProviderId", r."aiContext", r."verificationWindowMinutes",
       r."autoResolveOnVerifiedRecovery",
       ARRAY(SELECT b."_id" FROM "AutoRemediationRuleRunbook" j
               JOIN "Runbook" b ON b."_id" = j."runbookId"
              WHERE j."autoRemediationRuleId" = r."_id" AND b."projectId" = r."projectId"
                AND b."deletedAt" IS NULL
              ORDER BY b."name", b."_id") AS "runbookIds",
       ARRAY(SELECT COALESCE(b."name", '') FROM "AutoRemediationRuleRunbook" j
               JOIN "Runbook" b ON b."_id" = j."runbookId"
              WHERE j."autoRemediationRuleId" = r."_id" AND b."projectId" = r."projectId"
                AND b."deletedAt" IS NULL
              ORDER BY b."name", b."_id") AS "runbookNames",
       ARRAY(SELECT j."externalMcpServerId" FROM "AutoRemediationRuleExternalMcpServer" j
               JOIN "ExternalMcpServer" m ON m."_id" = j."externalMcpServerId"
                                         AND m."deletedAt" IS NULL
              WHERE j."autoRemediationRuleId" = r."_id"
              ORDER BY j."externalMcpServerId") AS "mcpServerIds""#;

impl Rule {
    /// The project's enabled rules for records of `entity`, by name.
    async fn of_project(
        pool: &PgPool,
        project_id: Uuid,
        entity: RuleEntity,
    ) -> Result<Vec<Self>, String> {
        let failed = |error: sqlx::Error| format!("could not read the AI rules: {error}");
        let sql = format!(
            r#"SELECT {RULE_COLUMNS}, {NAMED_CODE_REPOSITORIES}
                 FROM "AutoRemediationRule" r
                WHERE r."projectId" = $1 AND r."triggerEntityType" = $2
                  AND COALESCE(r."isEnabled", TRUE) AND r."deletedAt" IS NULL
                ORDER BY r."name", r."_id""#
        );
        let rows = sqlx::query(AssertSqlSafe(sql))
            .bind(project_id)
            .bind(entity.name())
            .fetch_all(pool)
            .await
            .map_err(failed)?;
        rows.iter()
            .map(Self::of_row)
            .collect::<Result<_, sqlx::Error>>()
            .map_err(failed)
    }

    /// The rule `row` holds, read with [`RULE_COLUMNS`].
    fn of_row(row: &sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        let text = |name: &str| row.try_get::<Option<String>, _>(name);
        let flag = |name: &str| row.try_get::<Option<bool>, _>(name);
        let ids: Vec<Uuid> = row.try_get("runbookIds")?;
        let names: Vec<String> = row.try_get("runbookNames")?;
        Ok(Self {
            id: row.try_get("_id")?,
            name: text("name")?.unwrap_or_default(),
            is_on: row.try_get("isEnabled")?,
            is_unattended: text("executionMode")?.as_deref() == Some("FullAuto"),
            fixes: flag("fixes")? != Some(false),
            kind: FixKind::of(
                text("remediationAction")?.as_deref(),
                flag("aiComposesCommands")? == Some(true),
                flag("aiSelectsRunbook")? == Some(true),
            ),
            runner_id: row.try_get("runnerId")?,
            command_allowlist: rule_allowlist(row.try_get("commandAllowlist")?),
            llm_provider_id: row.try_get("llmProviderId")?,
            ai_context: read_ai_context(text("aiContext")?.as_deref()).map(str::to_string),
            mcp_servers: row.try_get("mcpServerIds")?,
            code_repository_ids: row
                .try_get::<Vec<Uuid>, _>("codeRepositoryIds")?
                .iter()
                .map(ToString::to_string)
                .collect(),
            verification_window_minutes: row
                .try_get::<Option<i32>, _>("verificationWindowMinutes")?
                .map(i64::from)
                .filter(|minutes| *minutes > 0)
                .unwrap_or(DEFAULT_VERIFICATION_WINDOW_MINUTES),
            resolves_on_recovery: flag("autoResolveOnVerifiedRecovery")? == Some(true),
            runbooks: ids.into_iter().zip(names).collect(),
        })
    }

    /// The project's rule `id`, on or off; none once it is deleted.
    async fn load(pool: &PgPool, project_id: Uuid, id: Uuid) -> Result<Option<Self>, sqlx::Error> {
        let sql = format!(
            r#"SELECT {RULE_COLUMNS}, {NAMED_CODE_REPOSITORIES} FROM "AutoRemediationRule" r
                WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#
        );
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(id)
            .bind(project_id)
            .fetch_optional(pool)
            .await?;
        row.as_ref().map(Self::of_row).transpose()
    }

    /// The project's rule `id`, when it is on and fixes what it matches.
    pub(super) async fn that_fixes(
        pool: &PgPool,
        project_id: Uuid,
        id: Uuid,
    ) -> Result<Option<Self>, sqlx::Error> {
        let rule = Self::load(pool, project_id, id).await?;
        Ok(rule.filter(|rule| rule.is_on && rule.fixes))
    }

    /// Whether the rule matches the record; `None` when it may, as its patterns gave no answer. A
    /// fix changes things, so conditions that cannot be read match nothing.
    async fn matches(
        &self,
        evaluation: &RuleEvaluation<'_>,
        pool: &PgPool,
        subject: &RuleSubject,
    ) -> Option<bool> {
        match RuleConditions::load(pool, subject.entity, self.id).await {
            Ok(conditions) => evaluation.ask(|| {
                answered(|| conditions.is_some_and(|conditions| conditions.matches(subject)))
            }),
            Err(error) => {
                tracing::error!(rule_id = %self.id, "AI: could not read what an AI rule matches on; it fixes nothing this time: {error}");
                Some(false)
            }
        }
    }

    pub(super) async fn started_in_the_last_hour(&self, pool: &PgPool) -> Result<i64, String> {
        sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "AutoRemediationSuggestion"
                WHERE "autoRemediationRuleId" = $1 AND "status" = 'AutoExecuted'
                  AND "createdAt" > $2 AND "deletedAt" IS NULL"#,
        )
        .bind(self.id)
        .bind(Utc::now() - Duration::hours(1))
        .fetch_one(pool)
        .await
        .map_err(|error| format!("could not count what the rule started in the last hour: {error}"))
    }
}

/// A runbook a rule names.
pub(super) struct Runbook<'n> {
    pub(super) id: Uuid,
    pub(super) name: &'n str,
}

impl Runbook<'_> {
    /// Whether it is turned on and has a step to run.
    pub(super) async fn can_start(&self, pool: &PgPool) -> Result<bool, String> {
        sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "Runbook"
                    WHERE "_id" = $1 AND COALESCE("isEnabled", TRUE) AND "deletedAt" IS NULL
                      AND jsonb_typeof("steps") = 'array' AND jsonb_array_length("steps") > 0)"#,
        )
        .bind(self.id)
        .fetch_one(pool)
        .await
        .map_err(|error| format!("could not read an AI rule's runbook: {error}"))
    }
}

/// Checks whether the project's lane daily autonomous token budget and project daily token limit
/// still allow queueing an automatic remediation run.
pub(super) async fn is_autonomous_budget_available(
    pool: &PgPool,
    project_id: Uuid,
    entity: RuleEntity,
) -> Result<bool, String> {
    let row = sqlx::query(
        r#"SELECT "incidentAiDailyAutonomousTokenLimit",
                  "alertAiDailyAutonomousTokenLimit",
                  "aiDailyTokenLimit"
             FROM "Project"
            WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("could not read project AI token limits: {e}"))?;

    let Some(row) = row else {
        return Ok(false);
    };
    let lane_limit: Option<i32> = match entity {
        RuleEntity::Incident => row
            .try_get("incidentAiDailyAutonomousTokenLimit")
            .map_err(|e| e.to_string())?,
        RuleEntity::Alert => row
            .try_get("alertAiDailyAutonomousTokenLimit")
            .map_err(|e| e.to_string())?,
    };
    let project_token_limit: Option<i32> = row
        .try_get("aiDailyTokenLimit")
        .map_err(|e| e.to_string())?;

    if lane_limit.is_none() && project_token_limit.is_none() {
        return Ok(true);
    }
    if lane_limit.is_some_and(|l| l <= 0) || project_token_limit.is_some_and(|l| l <= 0) {
        return Ok(false);
    }

    let since = day_start(Utc::now());
    if let Some(limit) = project_token_limit {
        let used: i64 = sqlx::query_scalar(
            r#"SELECT COALESCE(SUM(COALESCE("totalTokens", 0)), 0)::bigint
                 FROM "LlmLog"
                WHERE "projectId" = $1 AND "createdAt" >= $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(since)
        .fetch_one(pool)
        .await
        .map_err(|e| format!("could not sum project daily tokens: {e}"))?;
        if used >= i64::from(limit) {
            return Ok(false);
        }
    }

    if let Some(limit) = lane_limit {
        let auto_features: Vec<String> = AUTONOMOUS_AI_FEATURES
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let legacy_features: Vec<String> = match entity {
            RuleEntity::Incident => LEGACY_INCIDENT_LANE_FEATURES
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            RuleEntity::Alert => LEGACY_ALERT_LANE_FEATURES
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        };
        let used: i64 = match entity {
            RuleEntity::Incident => {
                sqlx::query_scalar(
                    r#"SELECT COALESCE(SUM(COALESCE("totalTokens", 0)), 0)::bigint
                         FROM "LlmLog"
                        WHERE "projectId" = $1 AND "createdAt" >= $2 AND "deletedAt" IS NULL
                          AND "feature" = ANY($3)
                          AND ("incidentId" IS NOT NULL
                               OR ("incidentId" IS NULL AND "alertId" IS NULL AND "feature" = ANY($4)))"#,
                )
                .bind(project_id)
                .bind(since)
                .bind(&auto_features)
                .bind(&legacy_features)
                .fetch_one(pool)
                .await
            }
            RuleEntity::Alert => {
                sqlx::query_scalar(
                    r#"SELECT COALESCE(SUM(COALESCE("totalTokens", 0)), 0)::bigint
                         FROM "LlmLog"
                        WHERE "projectId" = $1 AND "createdAt" >= $2 AND "deletedAt" IS NULL
                          AND "feature" = ANY($3)
                          AND ("alertId" IS NOT NULL
                               OR ("incidentId" IS NULL AND "alertId" IS NULL AND "feature" = ANY($4)))"#,
                )
                .bind(project_id)
                .bind(since)
                .bind(&auto_features)
                .bind(&legacy_features)
                .fetch_one(pool)
                .await
            }
        }
        .map_err(|e| format!("could not sum lane daily autonomous tokens: {e}"))?;
        if used >= i64::from(limit) {
            return Ok(false);
        }
    }

    Ok(true)
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod coverage_tests;
