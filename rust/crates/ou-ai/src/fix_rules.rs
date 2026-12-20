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
//!   and names its servers ([`crate::auto_remediation::mcp_fix_runner`]). With no rule set up,
//!   OneUptime AI does both for every new record, and proposes what it finds. The rest of such a
//!   fix - commands on the rule's Runner or through a cluster's or a host's AI agent - starts
//!   nothing on this server yet (#14876, #14877): a rule that gets none of its fix says that its
//!   AI run did not start.
//! - A rule acts once on an incident or alert, and one gets at most
//!   [`MAX_SUGGESTIONS_PER_SUBJECT`] fixes.
//!
//! When an investigation of a new record was queued, its rules wait until that is over, so a
//! fix starts from what was found ([`apply_rules_to_new_record`]). What was decided is kept
//! (`AutoRemediationDecision`), and the record's AI card words it.

use std::collections::HashSet;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool, Row};
use uuid::Uuid;

use crate::ai_rules::{RuleConditions, RuleEntity, RuleSubject};
use crate::auto_remediation::breakers::{
    find_round_holding_cluster, find_round_holding_resource, get_cluster_breaker_state,
    get_resource_breaker_state, get_rule_breaker_state, MAX_CLUSTER_REMEDIATION_ROUNDS,
    MAX_RESOURCE_REMEDIATION_ROUNDS,
};
use crate::auto_remediation::command_policy::normalize_allowlist;
use crate::auto_remediation::mcp_fix_runner::{allowance_of, has_servers_that_may_fix};
use crate::auto_remediation::resource_type::AiResourceType;
use crate::auto_remediation::round_name::{
    cluster_round_name_snapshot, resource_round_name_snapshot,
};
use crate::auto_remediation::suggestion::Subject as RemediationSubject;
use crate::auto_remediation::target_access::{
    get_cluster_statuses_for_subject, get_project_gates, get_resource_statuses_for_subject,
    get_status_for_cluster, get_status_for_resource, ClusterAiAccessStatus, ResourceAiAccessStatus,
    TargetRemediationMode,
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
    MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR, MAX_SUGGESTIONS_PER_SUBJECT,
};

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
const fn fixes_switch(entity: RuleEntity) -> &'static str {
    match entity {
        RuleEntity::Incident => r#""enableAutomaticIncidentRemediation""#,
        RuleEntity::Alert => r#""enableAutomaticAlertRemediation""#,
    }
}

/// The column that names the record, on fixes and decisions.
const fn subject_column(entity: RuleEntity) -> &'static str {
    match entity {
        RuleEntity::Incident => r#""incidentId""#,
        RuleEntity::Alert => r#""alertId""#,
    }
}

/// What the rules do with a record that was just created (`onIncidentCreated`,
/// `onAlertCreated`): they are asked now, or - when an investigation of it was queued - once
/// that is over. Until then its AI card says that its fixes wait.
pub async fn apply_rules_to_new_record(
    pool: &PgPool,
    project_id: Uuid,
    entity: RuleEntity,
    id: Uuid,
    is_investigation_queued: bool,
) -> Result<(), String> {
    if !is_investigation_queued {
        return apply_rules(pool, project_id, entity, id).await.map(|_| ());
    }
    // A project that fixes nothing by itself has no decision to wait for.
    let sql = format!(
        r#"INSERT INTO "AutoRemediationDecision" ("_id", "version", "projectId", {}, "stage", "entries")
           SELECT gen_random_uuid(), 1, "_id", $2, 'WaitingForInvestigation', '[]'::jsonb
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
struct Subject<'p> {
    pool: &'p PgPool,
    project_id: Uuid,
    entity: RuleEntity,
    id: Uuid,
    entries: Vec<Value>,
    suggestion_ids: Vec<Uuid>,
    execution_ids: Vec<Uuid>,
    /// How many more fixes it may get.
    budget: i64,
}

/// What the lanes of one decision know of each other (`applyRules`' locals).
struct Lanes {
    /// How many rounds of an AI agent on a cluster or host fix the record.
    agent_rounds_started: usize,
    /// Whether a pick from any of the project's runbooks was started for the record.
    any_runbook_pick_started: bool,
    /// Whether a fix through every one of the project's MCP servers was started for the record:
    /// a second would only ask the same servers the same question.
    every_server_mcp_fix_started: bool,
    /// Whether a matching OneUptime AI rule asks before fixing.
    another_rule_asks_first: bool,
    /// Whether AI can run, by the LLM provider picked.
    ai_available: Vec<(Option<Uuid>, bool)>,
}

/// A rule, as it is applied.
struct Rule {
    id: Uuid,
    name: String,
    is_unattended: bool,
    fixes: bool,
    /// How it fixes what it matches.
    kind: FixKind,
    /// The Runner it picks for OneUptime AI's commands.
    runner_id: Option<Uuid>,
    /// Bash allowlist patterns configured on the rule.
    command_allowlist: Vec<String>,
    /// The LLM provider it picks.
    llm_provider_id: Option<Uuid>,
    /// The MCP servers it names; none leaves all of the project's to OneUptime AI.
    mcp_servers: Vec<Uuid>,
    verification_window_minutes: i64,
    resolves_on_recovery: bool,
    runbooks: Vec<(Uuid, String)>,
}

/// How a rule fixes what it matches (`AutoRemediationFixKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FixKind {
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
    fn of(remediation_action: Option<&str>, composes: bool, selects: bool) -> Self {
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
fn may_picked_runbook_start_without_asking(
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
fn may_mcp_fix_change_without_asking(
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

/// One entry of a decision (`AutoRemediationDecisionEntry`).
fn entry(lane: &str, reason: &str) -> Map<String, Value> {
    let mut entry = Map::new();
    entry.insert("lane".to_string(), json!(lane));
    entry.insert("reason".to_string(), json!(reason));
    entry
}

/// `applyRules`: the project's switches, the fixes the record already has, the rules that
/// match it, and what each that fixes does.
async fn apply_rules(
    pool: &PgPool,
    project_id: Uuid,
    entity: RuleEntity,
    id: Uuid,
) -> Result<RuleEvaluationOutcome, String> {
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
    if let Err(error) = subject.decide(&matched_on).await {
        // What was started before it failed stays in the decision.
        tracing::error!(%project_id, subject_id = %id, "AI: could not apply the AI rules: {error}");
        subject
            .entries
            .push(Value::Object(entry("Project", "EvaluationFailed")));
        subject.record().await?;
        return Err(error);
    }
    subject.record().await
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

async fn follow_up_mcp_fix(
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
/// Capped at [`MAX_CLUSTER_REMEDIATION_ROUNDS`] rounds per cluster per subject. When
/// `force_suggest` is true (e.g. rollback did not complete), the follow-up always asks for human
/// approval rather than running unattended.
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

async fn follow_up_cluster_remediation(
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
    let (started, _reason) = subject
        .start_cluster_command_run(
            &status,
            next_round,
            force_suggest,
            force_suggest_reason,
            None,
        )
        .await?;
    Ok(started)
}

/// Starts a follow-up resource remediation round after a previous resource fix failed verification
/// and its rollback settled (`startFollowUpResourceRemediation`).
///
/// Capped at [`MAX_RESOURCE_REMEDIATION_ROUNDS`] rounds per resource per subject. When
/// `force_suggest` is true, the follow-up always asks for human approval.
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
async fn follow_up_resource_remediation(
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
    let (started, _reason) = subject
        .start_resource_command_run(
            &status,
            next_round,
            force_suggest,
            force_suggest_reason,
            None,
        )
        .await?;
    Ok(started)
}

impl Subject<'_> {
    async fn decide(&mut self, matched_on: &RuleSubject) -> Result<(), String> {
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
            (is("isAiOn"), "EnableAiOff"),
            (is("isFixingOn"), "RemediationOff"),
        ] {
            if !is_on {
                self.entries.push(Value::Object(entry("Project", reason)));
                return Ok(());
            }
        }

        let sql = format!(
            r#"SELECT "autoRemediationRuleId", "kubernetesClusterId", "resourceType", "resourceId", "suggestionType"
                 FROM "AutoRemediationSuggestion"
                WHERE "projectId" = $1 AND {} = $2 AND "deletedAt" IS NULL"#,
            subject_column(self.entity)
        );
        type Existing = (
            Option<Uuid>,
            Option<Uuid>,
            Option<String>,
            Option<Uuid>,
            Option<String>,
        );
        let existing: Vec<Existing> = sqlx::query_as(AssertSqlSafe(sql.as_str()))
            .bind(self.project_id)
            .bind(self.id)
            .fetch_all(self.pool)
            .await
            .map_err(|error| format!("could not read the fixes it already has: {error}"))?;
        self.budget -= i64::try_from(existing.len()).unwrap_or(i64::MAX);
        if self.budget <= 0 {
            self.entries
                .push(Value::Object(entry("Project", "SuggestionLimitReached")));
            return Ok(());
        }
        let acted: HashSet<Uuid> = existing.iter().filter_map(|fix| fix.0).collect();
        let existing_cluster_ids: HashSet<Uuid> = existing.iter().filter_map(|fix| fix.1).collect();
        let existing_resource_keys: HashSet<(String, Uuid)> = existing
            .iter()
            .filter_map(|fix| Some((fix.2.clone()?, fix.3?)))
            .collect();
        let has_existing_cluster_round = !existing_cluster_ids.is_empty();
        let has_existing_resource_round = !existing_resource_keys.is_empty();

        let mut lanes = Lanes {
            // An AI agent fixes the record on a cluster or host already: a runbook OneUptime AI
            // picks then waits for approval.
            agent_rounds_started: existing
                .iter()
                .filter(|fix| fix.1.is_some() || fix.3.is_some())
                .count(),
            // One pick from any runbook per record (`isDefaultRunbookPick`).
            any_runbook_pick_started: existing.iter().any(|fix| {
                fix.0.is_none()
                    && fix.1.is_none()
                    && fix.3.is_none()
                    && !matches!(fix.4.as_deref(), Some("CommandPlan" | "McpToolCalls"))
            }),
            // One fix through every server per record (`hasMcpFix`).
            every_server_mcp_fix_started: existing
                .iter()
                .any(|fix| fix.4.as_deref() == Some("McpToolCalls")),
            another_rule_asks_first: false,
            ai_available: Vec::new(),
        };

        let rules = self.rules().await?;
        let checked = rules.len();
        let mut matching = Vec::new();
        if !rules.is_empty() {
            for rule in rules {
                if rule.matches(self.pool, self.entity, matched_on).await {
                    matching.push(rule);
                }
            }
            if matching.is_empty() {
                let mut nothing = entry("Rule", "NotMatchedByAnyRule");
                nothing.insert("rulesChecked".to_string(), json!(checked));
                self.entries.push(Value::Object(nothing));
                return Ok(());
            }
            if !matching.iter().any(|rule| rule.fixes) {
                let mut only_investigate = matching[0].entry("MatchedRulesDoNotFix");
                only_investigate.insert("rulesChecked".to_string(), json!(matching.len()));
                self.entries.push(Value::Object(only_investigate));
                return Ok(());
            }
        }

        let fixing: Vec<&Rule> = matching.iter().filter(|rule| rule.fixes).collect();
        let ai_fix_rules: Vec<&&Rule> = fixing
            .iter()
            .filter(|rule| rule.kind == FixKind::OneUptimeAi)
            .collect();
        let is_ai_fix_on = checked == 0 || !ai_fix_rules.is_empty();
        if checked > 0 && ai_fix_rules.is_empty() {
            self.entries
                .push(Value::Object(entry("Rule", "NoAiFixRuleMatched")));
        }
        // Of several matching OneUptime AI rules, one that asks before fixing makes the others'
        // fixes ask too (including cluster and resource rounds).
        lanes.another_rule_asks_first = ai_fix_rules.iter().any(|rule| !rule.is_unattended);
        let rounds_llm_provider_id = ai_fix_rules.iter().find_map(|rule| rule.llm_provider_id);

        if is_ai_fix_on {
            let cluster_rounds = self
                .apply_cluster_level_remediation(
                    &existing_cluster_ids,
                    has_existing_resource_round,
                    lanes.another_rule_asks_first,
                    rounds_llm_provider_id,
                )
                .await?;
            lanes.agent_rounds_started += cluster_rounds;
            if self.budget <= 0 {
                self.entries
                    .push(Value::Object(entry("Resource", "ResourceSkippedLimit")));
                if !fixing.is_empty() {
                    self.entries
                        .push(Value::Object(entry("Rule", "RulesSkippedLimit")));
                }
                return Ok(());
            }

            let resource_rounds = self
                .apply_resource_level_remediation(
                    &existing_resource_keys,
                    has_existing_cluster_round || cluster_rounds > 0,
                    lanes.another_rule_asks_first,
                    rounds_llm_provider_id,
                )
                .await?;
            lanes.agent_rounds_started += resource_rounds;
            if self.budget <= 0 {
                if !fixing.is_empty() {
                    self.entries
                        .push(Value::Object(entry("Rule", "RulesSkippedLimit")));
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
    /// names some (`hasRunbooksToPick`).
    async fn has_runbooks_to_pick(&self, runbook_ids: &[Uuid]) -> Result<bool, String> {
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
    async fn is_ai_available(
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
    async fn start_default_runbook_pick(&mut self, lanes: &mut Lanes) -> Result<bool, String> {
        if !self.has_runbooks_to_pick(&[]).await? || !self.is_ai_available(lanes, None).await? {
            return Ok(false);
        }
        let is_started = self.start_ai_planning(None, false, false).await?;
        self.entries.push(Value::Object(entry(
            "Project",
            if is_started {
                "AiPickingRunbook"
            } else {
                "AiRunbookPickNotStarted"
            },
        )));
        Ok(true)
    }

    /// Cluster-level AI remediation lane (`applyClusterLevelRemediation`).
    async fn apply_cluster_level_remediation(
        &mut self,
        existing_cluster_ids: &HashSet<Uuid>,
        has_existing_resource_round: bool,
        ask_first: bool,
        llm_provider_id: Option<Uuid>,
    ) -> Result<usize, String> {
        let remediation_subject = self.remediation_subject();
        let statuses =
            get_cluster_statuses_for_subject(self.pool, self.project_id, remediation_subject, None)
                .await
                .map_err(|e| format!("could not read linked Kubernetes clusters: {e}"))?;

        if statuses.is_empty() {
            self.entries
                .push(Value::Object(entry("Cluster", "ClusterNoneLinked")));
            return Ok(0);
        }

        let mut started_count = 0usize;
        for status in &statuses {
            let cluster_entry = |reason: &str| {
                let mut e = entry("Cluster", reason);
                e.insert(
                    "clusterId".to_string(),
                    json!(status.cluster_id.to_string()),
                );
                e.insert("clusterName".to_string(), json!(status.cluster_name));
                e
            };

            if has_existing_resource_round {
                self.entries
                    .push(Value::Object(cluster_entry("ClusterSkippedResourceActive")));
                continue;
            }
            if self.budget <= 0 {
                self.entries
                    .push(Value::Object(cluster_entry("ClusterSkippedLimit")));
                continue;
            }
            if existing_cluster_ids.contains(&status.cluster_id) {
                self.entries
                    .push(Value::Object(cluster_entry("ClusterAlreadyActed")));
                continue;
            }
            if status.remediation_mode == TargetRemediationMode::Disabled {
                self.entries
                    .push(Value::Object(cluster_entry("ClusterFixesOff")));
                continue;
            }
            if !status.is_remediation_ready {
                let mut e = cluster_entry("ClusterNotReady");
                e.insert("gaps".to_string(), json!(status.remediation_gap_codes()));
                self.entries.push(Value::Object(e));
                continue;
            }

            let force_reason =
                ask_first.then_some("a matching AI rule asks for human approval before fixing");
            let (started, reason_code) = self
                .start_cluster_command_run(status, 1, ask_first, force_reason, llm_provider_id)
                .await?;
            self.entries.push(Value::Object(cluster_entry(reason_code)));
            if started {
                self.budget -= 1;
                started_count += 1;
            }
        }
        Ok(started_count)
    }

    /// Creates and queues one cluster command remediation round (`startClusterCommandRun`).
    async fn start_cluster_command_run(
        &mut self,
        status: &ClusterAiAccessStatus,
        round: u32,
        force_suggest: bool,
        force_suggest_reason: Option<&str>,
        llm_provider_id: Option<Uuid>,
    ) -> Result<(bool, &'static str), String> {
        let mut is_full_auto = !force_suggest && status.remediation_mode.runs_round_unattended();
        let mut reason_code = if is_full_auto {
            "ClusterRoundStarted"
        } else if force_suggest && status.remediation_mode.runs_round_unattended() {
            "ClusterRoundStartedAsks"
        } else {
            "ClusterRoundStarted"
        };
        let mut downgrade_note: Option<String> =
            if force_suggest && status.remediation_mode.runs_round_unattended() {
                force_suggest_reason.map(str::to_string)
            } else {
                None
            };

        if is_full_auto {
            let breaker = get_cluster_breaker_state(
                self.pool,
                Some(self.project_id),
                status.cluster_id,
                None,
            )
            .await
            .map_err(|e| format!("could not check cluster breaker: {e}"))?;
            if !breaker.has_headroom {
                is_full_auto = false;
                reason_code = "ClusterRoundStartedByBreaker";
                downgrade_note = Some(format!(
                    "cluster \"{}\" reached its hourly auto-execution limit ({}/{})",
                    status.cluster_name,
                    breaker.auto_executed_in_window,
                    MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR
                ));
            } else if let Some(hold) = find_round_holding_cluster(
                self.pool,
                self.project_id,
                status.cluster_id,
                None,
                Some(self.remediation_subject()),
                true,
            )
            .await
            .map_err(|e| format!("could not check cluster hold: {e}"))?
            {
                is_full_auto = false;
                reason_code = "ClusterRoundStartedByHold";
                downgrade_note = Some(format!(
                    "cluster \"{}\" is held by {}",
                    status.cluster_name,
                    hold.describe()
                ));
            }
        }

        // Policy gateway check before starting cluster remediation.
        let policy = PolicyGateway::new(self.pool.clone())
            .evaluate(
                PolicyEvaluationRequest {
                    project_id: self.project_id.to_string(),
                    plane: PolicyExecutionPlane::InfraAgent,
                    action: "start_cluster_remediation".to_string(),
                    risk_tier: PolicyRiskTier::StandardWrite,
                    category: Some(PolicyActionCategory::ReliabilityFix),
                    is_reliability_fix: Some(true),
                    is_automated: Some(is_full_auto),
                    actor_user_id: None,
                    approved_by_user_ids: None,
                    target: Some(PolicyTarget {
                        resource_type: Some("KubernetesCluster".to_string()),
                        resource_id: Some(status.cluster_id.to_string()),
                        resource_name: Some(status.cluster_name.clone()),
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
        if policy.denied {
            self.tell(&format!(
                "⚡ **Policy gateway blocked AI remediation on cluster \"{}\".** {}",
                ou_markdown::escape_markdown_inline(&status.cluster_name),
                ou_markdown::escape_markdown_inline(&policy.summary)
            ))
            .await;
            return Ok((false, "ClusterRoundNotStarted"));
        }
        if policy.requires_approval && is_full_auto {
            is_full_auto = false;
            reason_code = "ClusterRoundStartedAsks";
            downgrade_note = Some(policy.summary);
        }

        let suggestion_id = Uuid::new_v4();
        let round_name: String = cluster_round_name_snapshot(&status.cluster_name, round)
            .chars()
            .take(100)
            .collect();
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "version", "projectId", "ruleNameSnapshot",
                   "incidentId", "alertId", "kubernetesClusterId",
                   "status", "executionMode", "suggestionType",
                   "verificationWindowMinutes", "autoResolveOnRecovery"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Planning', $7, 'CommandPlan', $8, FALSE)"#,
        )
        .bind(suggestion_id)
        .bind(self.project_id)
        .bind(&round_name)
        .bind(self.incident_id())
        .bind(self.alert_id())
        .bind(status.cluster_id)
        .bind(if is_full_auto { "FullAuto" } else { "Suggest" })
        .bind(i32::try_from(DEFAULT_VERIFICATION_WINDOW_MINUTES).unwrap_or(15))
        .execute(self.pool)
        .await
        .map_err(|e| format!("could not create cluster remediation suggestion: {e}"))?;
        self.suggestion_ids.push(suggestion_id);

        if let Err(error) = self
            .queue_fix_run(suggestion_id, "RemediationExecution", llm_provider_id)
            .await
        {
            tracing::error!(%suggestion_id, "AI: could not queue cluster remediation run: {error}");
            self.settle_unqueued(
                suggestion_id,
                "Cluster AI remediation could not be started — the daily autonomous AI budget is exhausted or no run could be queued. Re-enable by raising the budget or waiting for the daily reset.",
            )
            .await?;
            return Ok((false, "ClusterRoundNotStarted"));
        }

        let escaped = ou_markdown::escape_markdown_inline(&status.cluster_name);
        let round_prefix = if round > 1 {
            format!(" (round {round})")
        } else {
            String::new()
        };
        let note_suffix = downgrade_note
            .as_deref()
            .map(|n| format!(" ({n})"))
            .unwrap_or_default();
        if is_full_auto {
            self.tell(&format!(
                "⚡ **OneUptime AI started remediation on cluster \"{escaped}\"{round_prefix}.** It is diagnosing live cluster state and applying safe fixes."
            ))
            .await;
        } else {
            self.tell(&format!(
                "⚡ **OneUptime AI is composing a fix for cluster \"{escaped}\"{round_prefix}**{note_suffix}. Nothing will run until someone approves it."
            ))
            .await;
        }
        Ok((true, reason_code))
    }

    /// Resource-level AI remediation lane (`applyResourceLevelRemediation`).
    async fn apply_resource_level_remediation(
        &mut self,
        existing_resource_keys: &HashSet<(String, Uuid)>,
        cluster_round_active: bool,
        ask_first: bool,
        llm_provider_id: Option<Uuid>,
    ) -> Result<usize, String> {
        let remediation_subject = self.remediation_subject();
        let statuses = get_resource_statuses_for_subject(
            self.pool,
            self.project_id,
            remediation_subject,
            None,
        )
        .await
        .map_err(|e| format!("could not read linked infrastructure resources: {e}"))?;

        if statuses.is_empty() {
            self.entries
                .push(Value::Object(entry("Resource", "ResourceNoneLinked")));
            return Ok(0);
        }

        if cluster_round_active {
            self.entries.push(Value::Object(entry(
                "Resource",
                "ResourceSkippedClusterActive",
            )));
            return Ok(0);
        }

        let mut started_count = 0usize;
        for status in &statuses {
            let res_entry = |reason: &str| {
                let mut e = entry("Resource", reason);
                e.insert(
                    "resourceType".to_string(),
                    json!(status.resource_type.as_str()),
                );
                e.insert(
                    "resourceId".to_string(),
                    json!(status.resource_id.to_string()),
                );
                e.insert("resourceName".to_string(), json!(status.resource_name));
                e
            };

            if started_count > 0 {
                // One signal gets at most one resource lane to avoid competing fixes.
                self.entries
                    .push(Value::Object(res_entry("ResourceNotChosen")));
                continue;
            }
            if self.budget <= 0 {
                self.entries
                    .push(Value::Object(res_entry("ResourceSkippedLimit")));
                continue;
            }
            if existing_resource_keys.contains(&(
                status.resource_type.as_str().to_string(),
                status.resource_id,
            )) {
                self.entries
                    .push(Value::Object(res_entry("ResourceAlreadyActed")));
                continue;
            }
            if status.ai_remediation_mode == TargetRemediationMode::Disabled {
                self.entries
                    .push(Value::Object(res_entry("ResourceFixesOff")));
                continue;
            }
            if !status.is_remediation_ready {
                let mut e = res_entry("ResourceNotReady");
                e.insert("gaps".to_string(), json!(status.remediation_gap_codes()));
                self.entries.push(Value::Object(e));
                continue;
            }

            let force_reason =
                ask_first.then_some("a matching AI rule asks for human approval before fixing");
            let (started, reason_code) = self
                .start_resource_command_run(status, 1, ask_first, force_reason, llm_provider_id)
                .await?;
            self.entries.push(Value::Object(res_entry(reason_code)));
            if started {
                self.budget -= 1;
                started_count += 1;
            }
        }
        Ok(started_count)
    }

    /// Creates and queues one resource command remediation round (`startResourceCommandRun`).
    async fn start_resource_command_run(
        &mut self,
        status: &ResourceAiAccessStatus,
        round: u32,
        force_suggest: bool,
        force_suggest_reason: Option<&str>,
        llm_provider_id: Option<Uuid>,
    ) -> Result<(bool, &'static str), String> {
        let kind = status.resource_type;
        let mut is_full_auto = !force_suggest && status.ai_remediation_mode.runs_round_unattended();
        let mut reason_code = if is_full_auto {
            "ResourceRoundStarted"
        } else if force_suggest && status.ai_remediation_mode.runs_round_unattended() {
            "ResourceRoundStartedAsks"
        } else {
            "ResourceRoundStarted"
        };
        let mut downgrade_note: Option<String> =
            if force_suggest && status.ai_remediation_mode.runs_round_unattended() {
                force_suggest_reason.map(str::to_string)
            } else {
                None
            };

        if is_full_auto {
            let breaker = get_resource_breaker_state(
                self.pool,
                Some(self.project_id),
                kind,
                status.resource_id,
                None,
            )
            .await
            .map_err(|e| format!("could not check resource breaker: {e}"))?;
            if !breaker.has_headroom {
                is_full_auto = false;
                reason_code = "ResourceRoundStartedByBreaker";
                downgrade_note = Some(format!(
                    "{} \"{}\" reached its hourly auto-execution limit ({}/{})",
                    kind.noun(),
                    status.resource_name,
                    breaker.auto_executed_in_window,
                    MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR
                ));
            } else if let Some(hold) = find_round_holding_resource(
                self.pool,
                self.project_id,
                kind,
                status.resource_id,
                None,
                Some(self.remediation_subject()),
                true,
            )
            .await
            .map_err(|e| format!("could not check resource hold: {e}"))?
            {
                is_full_auto = false;
                reason_code = "ResourceRoundStartedByHold";
                downgrade_note = Some(format!(
                    "{} \"{}\" is held by {}",
                    kind.noun(),
                    status.resource_name,
                    hold.describe()
                ));
            }
        }

        // Policy gateway check before starting resource remediation.
        let policy = PolicyGateway::new(self.pool.clone())
            .evaluate(
                PolicyEvaluationRequest {
                    project_id: self.project_id.to_string(),
                    plane: PolicyExecutionPlane::InfraAgent,
                    action: "start_resource_remediation".to_string(),
                    risk_tier: PolicyRiskTier::StandardWrite,
                    category: Some(PolicyActionCategory::ReliabilityFix),
                    is_reliability_fix: Some(true),
                    is_automated: Some(is_full_auto),
                    actor_user_id: None,
                    approved_by_user_ids: None,
                    target: Some(PolicyTarget {
                        resource_type: Some(kind.as_str().to_string()),
                        resource_id: Some(status.resource_id.to_string()),
                        resource_name: Some(status.resource_name.clone()),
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
        if policy.denied {
            self.tell(&format!(
                "⚡ **Policy gateway blocked AI remediation on {} \"{}\".** {}",
                kind.noun(),
                ou_markdown::escape_markdown_inline(&status.resource_name),
                ou_markdown::escape_markdown_inline(&policy.summary)
            ))
            .await;
            return Ok((false, "ResourceRoundNotStarted"));
        }
        if policy.requires_approval && is_full_auto {
            is_full_auto = false;
            reason_code = "ResourceRoundStartedAsks";
            downgrade_note = Some(policy.summary);
        }

        let suggestion_id = Uuid::new_v4();
        let round_name: String = resource_round_name_snapshot(kind, &status.resource_name, round)
            .chars()
            .take(100)
            .collect();
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "version", "projectId", "ruleNameSnapshot",
                   "incidentId", "alertId", "resourceType", "resourceId",
                   "status", "executionMode", "suggestionType",
                   "verificationWindowMinutes", "autoResolveOnRecovery"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'Planning', $8, 'CommandPlan', $9, FALSE)"#,
        )
        .bind(suggestion_id)
        .bind(self.project_id)
        .bind(&round_name)
        .bind(self.incident_id())
        .bind(self.alert_id())
        .bind(kind.as_str())
        .bind(status.resource_id)
        .bind(if is_full_auto { "FullAuto" } else { "Suggest" })
        .bind(i32::try_from(DEFAULT_VERIFICATION_WINDOW_MINUTES).unwrap_or(15))
        .execute(self.pool)
        .await
        .map_err(|e| format!("could not create resource remediation suggestion: {e}"))?;
        self.suggestion_ids.push(suggestion_id);

        if let Err(error) = self
            .queue_fix_run(suggestion_id, "RemediationExecution", llm_provider_id)
            .await
        {
            tracing::error!(%suggestion_id, "AI: could not queue resource remediation run: {error}");
            self.settle_unqueued(
                suggestion_id,
                "Resource AI remediation could not be started — the daily autonomous AI budget is exhausted or no run could be queued. Re-enable by raising the budget or waiting for the daily reset.",
            )
            .await?;
            return Ok((false, "ResourceRoundNotStarted"));
        }

        let escaped = ou_markdown::escape_markdown_inline(&status.resource_name);
        let noun = kind.noun();
        let round_prefix = if round > 1 {
            format!(" (round {round})")
        } else {
            String::new()
        };
        let note_suffix = downgrade_note
            .as_deref()
            .map(|n| format!(" ({n})"))
            .unwrap_or_default();
        if is_full_auto {
            self.tell(&format!(
                "⚡ **OneUptime AI started remediation on {noun} \"{escaped}\"{round_prefix}.** It is diagnosing live state and applying safe fixes."
            ))
            .await;
        } else {
            self.tell(&format!(
                "⚡ **OneUptime AI is composing a fix for {noun} \"{escaped}\"{round_prefix}**{note_suffix}. Nothing will run until someone approves it."
            ))
            .await;
        }
        Ok((true, reason_code))
    }

    /// Starts a rule-driven AI command remediation run (`startAiCommandRun`) for either a
    /// `OneUptimeAI` rule that picks a Runner or a legacy `CommandsOnRunners` rule.
    async fn start_ai_command_run(
        &mut self,
        rule: &Rule,
        another_rule_asks_first: bool,
    ) -> Result<bool, String> {
        let allowlist = normalize_allowlist(&rule.command_allowlist);
        let mut is_full_auto = rule.is_unattended
            && !another_rule_asks_first
            && (!allowlist.is_empty() || rule.kind == FixKind::CommandsOnRunners);

        if is_full_auto {
            let breaker = get_rule_breaker_state(self.pool, rule.id)
                .await
                .map_err(|e| format!("could not check rule breaker: {e}"))?;
            if !breaker.has_headroom {
                is_full_auto = false;
            }
        }

        let policy = PolicyGateway::new(self.pool.clone())
            .evaluate(
                PolicyEvaluationRequest {
                    project_id: self.project_id.to_string(),
                    plane: PolicyExecutionPlane::AutoRemediation,
                    action: "start_ai_command_remediation".to_string(),
                    risk_tier: PolicyRiskTier::StandardWrite,
                    category: Some(PolicyActionCategory::ReliabilityFix),
                    is_reliability_fix: Some(true),
                    is_automated: Some(is_full_auto),
                    actor_user_id: None,
                    approved_by_user_ids: None,
                    target: Some(PolicyTarget {
                        resource_type: Some("AutoRemediationRule".to_string()),
                        resource_id: Some(rule.id.to_string()),
                        resource_name: (!rule.name.is_empty()).then(|| rule.name.clone()),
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
        if policy.denied {
            self.tell(&format!(
                "⚡ **AI rule \"{}\" matched, but policy gateway blocked command remediation.** {}",
                ou_markdown::escape_markdown_inline(&rule.name),
                ou_markdown::escape_markdown_inline(&policy.summary)
            ))
            .await;
            return Ok(false);
        }
        if policy.requires_approval {
            is_full_auto = false;
        }

        let suggestion_id = Uuid::new_v4();
        let rule_name: String = if !rule.name.is_empty() {
            rule.name.chars().take(100).collect()
        } else {
            "AI rule".to_string()
        };
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "version", "projectId", "autoRemediationRuleId", "ruleNameSnapshot",
                   "incidentId", "alertId", "status", "executionMode", "suggestionType",
                   "verificationWindowMinutes", "autoResolveOnRecovery"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Planning', $7, 'CommandPlan', $8, $9)"#,
        )
        .bind(suggestion_id)
        .bind(self.project_id)
        .bind(rule.id)
        .bind(&rule_name)
        .bind(self.incident_id())
        .bind(self.alert_id())
        .bind(if is_full_auto { "FullAuto" } else { "Suggest" })
        .bind(i32::try_from(rule.verification_window_minutes).unwrap_or(i32::MAX))
        .bind(rule.resolves_on_recovery)
        .execute(self.pool)
        .await
        .map_err(|e| format!("could not create AI command remediation suggestion: {e}"))?;
        self.suggestion_ids.push(suggestion_id);

        if let Err(error) = self
            .queue_fix_run(suggestion_id, "RemediationExecution", rule.llm_provider_id)
            .await
        {
            tracing::error!(%suggestion_id, "AI: could not queue command remediation run: {error}");
            self.settle_unqueued(
                suggestion_id,
                "AI command remediation could not be started — the daily autonomous AI budget is exhausted or no run could be queued. Re-enable by raising the budget or waiting for the daily reset.",
            )
            .await?;
            return Ok(false);
        }
        self.tell(&format!(
            "⚡ **AI rule \"{}\" matched.** OneUptime AI is composing remediation commands.",
            ou_markdown::escape_markdown_inline(&rule.name)
        ))
        .await;
        Ok(true)
    }

    /// A OneUptime AI rule's fix: the runbook that fits - one it names, or any of the project's
    /// when it names none - the changes through its MCP servers, and the commands on the Runner
    /// it picks (cluster & resource rounds already ran above).
    async fn apply_ai_fix(&mut self, rule: &Rule, lanes: &mut Lanes) -> Result<(), String> {
        self.entries
            .push(Value::Object(rule.entry(if rule.is_unattended {
                "RuleMatchedAiFix"
            } else {
                "RuleMatchedAiFixAsks"
            })));
        let runbook_ids: Vec<Uuid> = rule.runbooks.iter().map(|(id, _)| *id).collect();
        let names_runbooks = !runbook_ids.is_empty();
        // Whether the rule's runbook pick starts on its own.
        let mut unattended_pick_started = false;
        if (names_runbooks || !lanes.any_runbook_pick_started)
            && self.has_runbooks_to_pick(&runbook_ids).await?
        {
            if !self.is_ai_available(lanes, rule.llm_provider_id).await? {
                self.entries
                    .push(Value::Object(rule.entry("RuleSkippedNoLlmProvider")));
                return Ok(());
            }
            let is_full_auto = may_picked_runbook_start_without_asking(
                rule.is_unattended,
                names_runbooks,
                lanes.another_rule_asks_first,
                lanes.agent_rounds_started > 0,
            );
            let is_started = self
                .start_ai_planning(Some(rule), is_full_auto, false)
                .await?;
            self.entries.push(Value::Object(rule.entry(if is_started {
                "RuleAiPickingRunbook"
            } else {
                "RuleAiRunNotStarted"
            })));
            self.budget -= 1;
            if !names_runbooks {
                lanes.any_runbook_pick_started = true;
            }
            unattended_pick_started = is_started && is_full_auto;
        }
        // The rule's MCP servers - all of the project's when it names none: OneUptime AI works
        // out a fix through them too, the way the rule's Approval says.
        if self.budget > 0 {
            let (is_started, is_every_server) = self
                .start_rule_mcp_fix(rule, lanes, unattended_pick_started)
                .await?;
            if is_started {
                self.budget -= 1;
                if is_every_server {
                    lanes.every_server_mcp_fix_started = true;
                }
            }
        }
        if rule.runner_id.is_some() {
            if self.budget <= 0 {
                self.entries
                    .push(Value::Object(rule.entry("RuleSkippedLimit")));
                return Ok(());
            }
            if !self.is_ai_available(lanes, rule.llm_provider_id).await? {
                self.entries
                    .push(Value::Object(rule.entry("RuleSkippedNoLlmProvider")));
                return Ok(());
            }
            let is_started = self
                .start_ai_command_run(rule, lanes.another_rule_asks_first)
                .await?;
            self.entries.push(Value::Object(rule.entry(if is_started {
                "RuleAiComposingCommands"
            } else {
                "RuleAiRunNotStarted"
            })));
            if is_started {
                self.budget -= 1;
            }
        }
        Ok(())
    }

    /// Whether the project has a server the fix may use with a tool that may change something
    /// (`mayFixThroughMcpServers`). One that cannot be read fixes without them.
    async fn may_fix_through_mcp_servers(&self, allowance: &McpServerAllowance) -> bool {
        match has_servers_that_may_fix(self.pool, self.project_id, allowance).await {
            Ok(may) => may,
            Err(error) => {
                tracing::error!(project_id = %self.project_id, "AI: could not read the external MCP servers; fixing without them: {error}");
                false
            }
        }
    }

    /// The project's own fix through MCP servers when no rule is set up (`startDefaultMcpFix`):
    /// every server, every change proposed for approval. Nothing is started, and nothing is
    /// said, without a server that may fix or an LLM provider. Whether it said anything.
    async fn start_default_mcp_fix(&mut self, lanes: &mut Lanes) -> Result<bool, String> {
        if !self
            .may_fix_through_mcp_servers(&McpServerAllowance::Every)
            .await
            || !self.is_ai_available(lanes, None).await?
        {
            return Ok(false);
        }
        let is_started = self.start_mcp_fix(None, false).await?;
        self.entries.push(Value::Object(entry(
            "Project",
            if is_started {
                "AiFixingThroughMcpServers"
            } else {
                "AiMcpFixNotStarted"
            },
        )));
        Ok(true)
    }

    /// A OneUptime AI rule's fix through its MCP servers (`startRuleMcpFix`): whether it started,
    /// and whether it is through every server, which the record gets once.
    async fn start_rule_mcp_fix(
        &mut self,
        rule: &Rule,
        lanes: &mut Lanes,
        unattended_pick_started: bool,
    ) -> Result<(bool, bool), String> {
        let is_every_server = rule.mcp_servers.is_empty();
        if is_every_server && lanes.every_server_mcp_fix_started {
            return Ok((false, is_every_server));
        }
        let allowance = allowance_of(rule.mcp_servers.clone());
        if !self.may_fix_through_mcp_servers(&allowance).await {
            return Ok((false, is_every_server));
        }
        if !self.is_ai_available(lanes, rule.llm_provider_id).await? {
            self.entries
                .push(Value::Object(rule.entry("RuleSkippedNoLlmProvider")));
            return Ok((false, is_every_server));
        }
        let is_full_auto = may_mcp_fix_change_without_asking(
            rule.is_unattended,
            !is_every_server,
            lanes.another_rule_asks_first,
            lanes.agent_rounds_started > 0,
            unattended_pick_started,
        );
        let is_started = self.start_mcp_fix(Some(rule), is_full_auto).await?;
        self.entries.push(Value::Object(rule.entry(if is_started {
            "RuleAiFixingThroughMcpServers"
        } else {
            "RuleAiRunNotStarted"
        })));
        Ok((is_started, is_every_server))
    }

    /// Makes the fix through MCP servers OneUptime AI works out, and queues its run
    /// (`startMcpFix`): for `rule`, or for the project when no rule is set up. The policy gateway
    /// decides first whether it may start at all, and whether one that would change things
    /// without asking asks instead. Whether the run was queued; a fix whose run could not be is
    /// settled at once, saying so.
    async fn start_mcp_fix(
        &mut self,
        rule: Option<&Rule>,
        is_full_auto: bool,
    ) -> Result<bool, String> {
        let started = PolicyGateway::new(self.pool.clone())
            .evaluate(
                PolicyEvaluationRequest {
                    project_id: self.project_id.to_string(),
                    plane: PolicyExecutionPlane::ExternalMcp,
                    action: "start_mcp_remediation".to_string(),
                    risk_tier: PolicyRiskTier::StandardWrite,
                    category: Some(PolicyActionCategory::ReliabilityFix),
                    is_reliability_fix: Some(true),
                    is_automated: Some(is_full_auto),
                    actor_user_id: None,
                    approved_by_user_ids: None,
                    target: Some(PolicyTarget {
                        resource_type: Some("AutoRemediationRule".to_string()),
                        resource_id: rule.map(|rule| rule.id.to_string()),
                        resource_name: rule
                            .map(|rule| rule.name.clone())
                            .filter(|name| !name.is_empty()),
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
        if started.denied {
            tracing::warn!(project_id = %self.project_id, "AI: the policy gateway blocked a fix through MCP servers from starting: {}", started.summary);
            return Ok(false);
        }
        let is_full_auto = is_full_auto && !started.requires_approval;
        let suggestion_id = Uuid::new_v4();
        let rule_name: String = match rule {
            Some(rule) if !rule.name.is_empty() => rule.name.chars().take(100).collect(),
            Some(_) => "AI rule".to_string(),
            None => DEFAULT_RUNBOOK_PICK_NAME.to_string(),
        };
        let window = rule.map_or(DEFAULT_VERIFICATION_WINDOW_MINUTES, |rule| {
            rule.verification_window_minutes
        });
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "version", "projectId", "autoRemediationRuleId", "ruleNameSnapshot",
                   "incidentId", "alertId", "status", "executionMode", "suggestionType",
                   "verificationWindowMinutes", "autoResolveOnRecovery"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Planning', $7, 'McpToolCalls', $8, $9)"#,
        )
        .bind(suggestion_id)
        .bind(self.project_id)
        .bind(rule.map(|rule| rule.id))
        .bind(&rule_name)
        .bind(self.incident_id())
        .bind(self.alert_id())
        .bind(if is_full_auto { "FullAuto" } else { "Suggest" })
        .bind(i32::try_from(window).unwrap_or(i32::MAX))
        .bind(rule.is_some_and(|rule| rule.resolves_on_recovery))
        .execute(self.pool)
        .await
        .map_err(|error| format!("could not make the fix through MCP servers: {error}"))?;
        self.suggestion_ids.push(suggestion_id);
        let queued = self
            .queue_fix_run(
                suggestion_id,
                "RemediationExecution",
                rule.and_then(|rule| rule.llm_provider_id),
            )
            .await;
        if let Err(error) = queued {
            tracing::error!(%suggestion_id, "AI: could not queue the run of a fix through MCP servers: {error}");
            self.settle_unqueued(suggestion_id, "The fix through MCP servers could not be started — the daily autonomous AI budget is exhausted or no run could be queued. Re-enable by raising the budget or waiting for the daily reset.").await?;
            return Ok(false);
        }
        Ok(true)
    }

    /// Queues the run that works out the fix `suggestion_id`, named on the fix in one go - a fix
    /// never names a run that is not there - and sends it to the workers. Refuses when the
    /// project's lane daily autonomous token budget or project daily token limit is exhausted.
    async fn queue_fix_run(
        &self,
        suggestion_id: Uuid,
        run_type: &str,
        llm_provider_id: Option<Uuid>,
    ) -> Result<Uuid, String> {
        if !is_autonomous_budget_available(self.pool, self.project_id, self.entity).await? {
            return Err("daily autonomous AI budget is exhausted".to_string());
        }
        let run_id = Uuid::new_v4();
        let mut tx = self.pool.begin().await.map_err(|e| e.to_string())?;
        sqlx::query(
            r#"INSERT INTO "AIRun" (
                   "_id", "version", "projectId", "runType", "status", "attemptCount",
                   "handedBackCount", "codeFixRecommendation", "triggeredByIncidentId",
                   "triggeredByAlertId", "triggeredByAutoRemediationSuggestionId", "llmProviderId"
               )
               VALUES ($1, 1, $2, $3, 'Queued', 0, 0, 'NotRecommended', $4, $5, $6, $7)"#,
        )
        .bind(run_id)
        .bind(self.project_id)
        .bind(run_type)
        .bind(self.incident_id())
        .bind(self.alert_id())
        .bind(suggestion_id)
        .bind(llm_provider_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            r#"UPDATE "AutoRemediationSuggestion" SET "aiRunId" = $2, "updatedAt" = now()
                WHERE "_id" = $1"#,
        )
        .bind(suggestion_id)
        .bind(run_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
        // A free worker claims it within seconds; one that cannot be sent is sent again by the
        // queue's poller.
        if let Err(error) =
            crate::run_queue::send_to_workers(self.pool, run_id, self.project_id, run_type).await
        {
            tracing::error!(%run_id, "AI: could not send a fix's run to the workers; the poller sends it again: {error}");
        }
        Ok(run_id)
    }

    /// Settles a fix whose run could not be queued, saying why: it never waits for a run that
    /// does not exist.
    async fn settle_unqueued(&self, suggestion_id: Uuid, why: &str) -> Result<(), String> {
        sqlx::query(
            r#"UPDATE "AutoRemediationSuggestion"
                  SET "status" = 'NoneApplicable', "rationaleMarkdown" = $2,
                      "updatedAt" = now(), "version" = "version" + 1
                WHERE "_id" = $1 AND "status" = 'Planning'"#,
        )
        .bind(suggestion_id)
        .bind(why)
        .execute(self.pool)
        .await
        .map(|_| ())
        .map_err(|error| format!("could not settle a fix whose run was not queued: {error}"))
    }

    /// Makes the fix OneUptime AI picks a runbook for, and queues its run (`startAiPlanning`):
    /// for `rule`, or for the project when no rule is set up. `is_full_auto`: the runbook picked
    /// starts at once, once the run reads the rule and its breaker again; otherwise it is
    /// proposed. `is_announced`: the feed says the rule matched and AI is picking, as a rule
    /// saved before rules were simplified says. Whether the run was queued; a fix whose run
    /// could not be is settled at once, saying so.
    async fn start_ai_planning(
        &mut self,
        rule: Option<&Rule>,
        is_full_auto: bool,
        is_announced: bool,
    ) -> Result<bool, String> {
        let suggestion_id = Uuid::new_v4();
        let rule_name: String = match rule {
            Some(rule) if !rule.name.is_empty() => rule.name.chars().take(100).collect(),
            Some(_) => "AI rule".to_string(),
            None => DEFAULT_RUNBOOK_PICK_NAME.to_string(),
        };
        let window = rule.map_or(DEFAULT_VERIFICATION_WINDOW_MINUTES, |rule| {
            rule.verification_window_minutes
        });
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "version", "projectId", "autoRemediationRuleId", "ruleNameSnapshot",
                   "incidentId", "alertId", "status", "executionMode", "suggestionType",
                   "verificationWindowMinutes", "autoResolveOnRecovery"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'Planning', $7, 'Runbook', $8, $9)"#,
        )
        .bind(suggestion_id)
        .bind(self.project_id)
        .bind(rule.map(|rule| rule.id))
        .bind(&rule_name)
        .bind(self.incident_id())
        .bind(self.alert_id())
        .bind(if is_full_auto { "FullAuto" } else { "Suggest" })
        .bind(i32::try_from(window).unwrap_or(i32::MAX))
        .bind(rule.is_some_and(|rule| rule.resolves_on_recovery))
        .execute(self.pool)
        .await
        .map_err(|error| {
            format!("could not make the fix OneUptime AI picks a runbook for: {error}")
        })?;
        self.suggestion_ids.push(suggestion_id);

        let queued = self
            .queue_fix_run(
                suggestion_id,
                "RemediationPlan",
                rule.and_then(|rule| rule.llm_provider_id),
            )
            .await;
        if let Err(error) = queued {
            tracing::error!(%suggestion_id, "AI: could not queue the run that picks a fix's runbook: {error}");
            self.settle_unqueued(suggestion_id, "AI planning could not be started — the daily autonomous AI budget is exhausted or no run could be queued. Re-enable by raising the budget or waiting for the daily reset.").await?;
            return Ok(false);
        }
        if let (true, Some(rule)) = (is_announced, rule) {
            self.tell(&format!(
                "⚡ **AI rule \"{}\" matched.** AI is picking the most applicable runbook — a suggestion will appear here shortly.",
                ou_markdown::escape_markdown_inline(&rule.name)
            ))
            .await;
        }
        Ok(true)
    }

    /// The project's enabled rules for this kind of record, by name.
    async fn rules(&self) -> Result<Vec<Rule>, String> {
        let failed = |error: sqlx::Error| format!("could not read the AI rules: {error}");
        let sql = format!(
            r#"SELECT {RULE_COLUMNS}
                 FROM "AutoRemediationRule" r
                WHERE r."projectId" = $1 AND r."triggerEntityType" = $2
                  AND COALESCE(r."isEnabled", TRUE) AND r."deletedAt" IS NULL
                ORDER BY r."name", r."_id""#
        );
        let rows = sqlx::query(AssertSqlSafe(sql))
            .bind(self.project_id)
            .bind(self.entity.name())
            .fetch_all(self.pool)
            .await
            .map_err(failed)?;
        rows.iter()
            .map(Rule::of_row)
            .collect::<Result<_, sqlx::Error>>()
            .map_err(failed)
    }

    /// One matching rule that fixes; `acted` are the rules that acted on the record before.
    async fn apply(
        &mut self,
        rule: &Rule,
        acted: &HashSet<Uuid>,
        lanes: &mut Lanes,
    ) -> Result<(), String> {
        if self.budget <= 0 {
            self.entries
                .push(Value::Object(rule.entry("RuleSkippedLimit")));
            return Ok(());
        }
        if acted.contains(&rule.id) {
            self.entries
                .push(Value::Object(rule.entry("RuleAlreadyProposed")));
            return Ok(());
        }
        match rule.kind {
            FixKind::OneUptimeAi => return self.apply_ai_fix(rule, lanes).await,
            FixKind::CommandsOnRunners => {
                if !self.is_ai_available(lanes, rule.llm_provider_id).await? {
                    self.entries
                        .push(Value::Object(rule.entry("RuleSkippedNoLlmProvider")));
                    return Ok(());
                }
                let is_started = self
                    .start_ai_command_run(rule, lanes.another_rule_asks_first)
                    .await?;
                self.entries.push(Value::Object(rule.entry(if is_started {
                    "RuleAiComposingCommands"
                } else {
                    "RuleAiRunNotStarted"
                })));
                if is_started {
                    self.budget -= 1;
                }
                return Ok(());
            }
            FixKind::AiPicksRunbook => {
                if !self.is_ai_available(lanes, rule.llm_provider_id).await? {
                    self.entries
                        .push(Value::Object(rule.entry("RuleSkippedNoLlmProvider")));
                    return Ok(());
                }
                // Saved before rules were simplified: its pick is always proposed.
                let is_started = self.start_ai_planning(Some(rule), false, true).await?;
                self.entries.push(Value::Object(rule.entry(if is_started {
                    "RuleAiPickingRunbook"
                } else {
                    "RuleAiRunNotStarted"
                })));
                self.budget -= 1;
                return Ok(());
            }
            FixKind::RunbooksEveryTime => {}
        }
        let reason = if rule.runbooks.is_empty() {
            Some("RuleHasNoRunbooks")
        } else {
            None
        };
        if let Some(reason) = reason {
            self.entries.push(Value::Object(rule.entry(reason)));
            return Ok(());
        }
        // Counted once, before the rule's own: what it starts below counts too.
        let mut started_in_hour = if rule.is_unattended {
            rule.started_in_the_last_hour(self.pool).await?
        } else {
            0
        };
        for (runbook_id, runbook_name) in &rule.runbooks {
            if self.budget <= 0 {
                self.entries
                    .push(Value::Object(rule.entry("RuleSkippedLimit")));
                break;
            }
            let runbook = Runbook {
                id: *runbook_id,
                name: runbook_name,
            };
            let reason = if !rule.is_unattended {
                self.propose(rule, &runbook, false).await?;
                "RuleRunbookProposed"
            } else if started_in_hour >= MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR {
                self.propose(rule, &runbook, true).await?;
                "RuleRunbookProposedByCircuitBreaker"
            } else {
                started_in_hour += 1;
                if self.start(rule, &runbook).await? {
                    "RuleRunbookStarted"
                } else {
                    "RuleRunbookNotStarted"
                }
            };
            let mut decided = rule.entry(reason);
            decided.insert("runbookId".to_string(), json!(runbook.id.to_string()));
            decided.insert("runbookName".to_string(), json!(runbook.name));
            self.entries.push(Value::Object(decided));
            self.budget -= 1;
        }
        Ok(())
    }

    fn incident_id(&self) -> Option<Uuid> {
        (self.entity == RuleEntity::Incident).then_some(self.id)
    }

    fn alert_id(&self) -> Option<Uuid> {
        (self.entity == RuleEntity::Alert).then_some(self.id)
    }

    fn remediation_subject(&self) -> RemediationSubject {
        match self.entity {
            RuleEntity::Incident => RemediationSubject::Incident(self.id),
            RuleEntity::Alert => RemediationSubject::Alert(self.id),
        }
    }

    async fn tell(&self, markdown: &str) {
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
    async fn propose(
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
    async fn start(&mut self, rule: &Rule, runbook: &Runbook<'_>) -> Result<bool, String> {
        let rule_name = ou_markdown::escape_markdown_inline(&rule.name);
        let runbook_name = ou_markdown::escape_markdown_inline(runbook.name);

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

        let started = match runbook.can_start(self.pool).await? {
            false => None,
            true => start_runbook_execution_in_pg(
                self.pool,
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
    async fn keep_suggestion(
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
                   "rationaleMarkdown"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'Runbook', $11, $12, $13, $14, $15, $16)"#,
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
    async fn record(self) -> Result<RuleEvaluationOutcome, String> {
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
                    r#"INSERT INTO "AutoRemediationDecision" ("_id", "version", "projectId", {column}, "stage", "entries")
                       VALUES (gen_random_uuid(), 1, $1, $2, 'Evaluated', $3) RETURNING "_id""#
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

/// What a rule is read with, as `r`.
const RULE_COLUMNS: &str = r#"r."_id", r."name", r."fixes", r."executionMode", r."remediationAction",
       COALESCE(r."isEnabled", TRUE) AS "isEnabled",
       r."aiComposesCommands", r."aiSelectsRunbook", r."runnerId", r."commandAllowlist",
       r."llmProviderId", r."verificationWindowMinutes", r."autoResolveOnVerifiedRecovery",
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
    /// The rule `row` holds, read with [`RULE_COLUMNS`].
    fn of_row(row: &sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        let text = |name: &str| row.try_get::<Option<String>, _>(name);
        let flag = |name: &str| row.try_get::<Option<bool>, _>(name);
        let ids: Vec<Uuid> = row.try_get("runbookIds")?;
        let names: Vec<String> = row.try_get("runbookNames")?;
        let allowlist_val: Option<Value> = row.try_get("commandAllowlist")?;
        let command_allowlist = allowlist_val
            .as_ref()
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        Ok(Self {
            id: row.try_get("_id")?,
            name: text("name")?.unwrap_or_default(),
            is_unattended: text("executionMode")?.as_deref() == Some("FullAuto"),
            fixes: flag("fixes")? != Some(false),
            kind: FixKind::of(
                text("remediationAction")?.as_deref(),
                flag("aiComposesCommands")? == Some(true),
                flag("aiSelectsRunbook")? == Some(true),
            ),
            runner_id: row.try_get("runnerId")?,
            command_allowlist,
            llm_provider_id: row.try_get("llmProviderId")?,
            mcp_servers: row.try_get("mcpServerIds")?,
            verification_window_minutes: row
                .try_get::<Option<i32>, _>("verificationWindowMinutes")?
                .map(i64::from)
                .filter(|minutes| *minutes > 0)
                .unwrap_or(DEFAULT_VERIFICATION_WINDOW_MINUTES),
            resolves_on_recovery: flag("autoResolveOnVerifiedRecovery")? == Some(true),
            runbooks: ids.into_iter().zip(names).collect(),
        })
    }

    /// The project's rule `id`, when it is on and fixes what it matches.
    async fn that_fixes(
        pool: &PgPool,
        project_id: Uuid,
        id: Uuid,
    ) -> Result<Option<Self>, sqlx::Error> {
        let sql = format!(
            r#"SELECT {RULE_COLUMNS} FROM "AutoRemediationRule" r
                WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#
        );
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(id)
            .bind(project_id)
            .fetch_optional(pool)
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let is_on: bool = row.try_get("isEnabled")?;
        let rule = Self::of_row(&row)?;
        Ok((is_on && rule.fixes).then_some(rule))
    }

    fn entry(&self, reason: &str) -> Map<String, Value> {
        let mut entry = entry("Rule", reason);
        entry.insert("ruleId".to_string(), json!(self.id.to_string()));
        entry.insert("ruleName".to_string(), json!(self.name));
        entry
    }

    /// Whether the rule matches the record. A fix changes things, so conditions that cannot be
    /// read match nothing.
    async fn matches(&self, pool: &PgPool, entity: RuleEntity, subject: &RuleSubject) -> bool {
        match RuleConditions::load(pool, entity, self.id).await {
            Ok(conditions) => conditions.is_some_and(|conditions| conditions.matches(subject)),
            Err(error) => {
                tracing::error!(rule_id = %self.id, "AI: could not read what an AI rule matches on; it fixes nothing this time: {error}");
                false
            }
        }
    }

    async fn started_in_the_last_hour(&self, pool: &PgPool) -> Result<i64, String> {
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
struct Runbook<'n> {
    id: Uuid,
    name: &'n str,
}

impl Runbook<'_> {
    /// Whether it is turned on and has a step to run.
    async fn can_start(&self, pool: &PgPool) -> Result<bool, String> {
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
async fn is_autonomous_budget_available(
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
