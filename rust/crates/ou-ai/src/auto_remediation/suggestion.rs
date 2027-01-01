//! A fix's row (`AutoRemediationSuggestion`) as the jobs over fixes read it, and the writes that
//! settle it once (Node's `AutoRemediationSuggestionService`).
//!
//! A fix is settled by one conditional UPDATE whose WHERE names the status it leaves
//! ([`attempt_status_transition`]). Of a sweep, the run that is still finishing and a person who
//! acts on it, exactly one wins, and the others write and say nothing.

use chrono::{DateTime, Utc};
use ou_db_pg::{one_of_many, StoredJson};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::breakers::{MAX_CLUSTER_REMEDIATION_ROUNDS, MAX_RESOURCE_REMEDIATION_ROUNDS};
use super::round_name::parse_round_number;

/// How long a fix's verification waits for the service to recover when the fix does not say
/// (`DEFAULT_VERIFICATION_WINDOW_MINUTES`).
pub const DEFAULT_VERIFICATION_WINDOW_MINUTES: i32 = 15;

stored_names! {
    /// Where a fix stands (`AutoRemediationSuggestionStatus`).
    pub enum SuggestionStatus {
        /// An AI run is working it out.
        Planning = "Planning",
        /// It waits for a person to approve it.
        Suggested = "Suggested",
        /// A person approved it, and it runs or ran.
        Approved = "Approved",
        /// It ran without asking.
        AutoExecuted = "AutoExecuted",
        /// A person turned it down.
        Dismissed = "Dismissed",
        /// No fix applies, or none was worked out.
        NoneApplicable = "NoneApplicable",
    }
}

stored_names! {
    /// What a fix is (`AutoRemediationSuggestionType`).
    pub enum SuggestionType {
        /// A runbook.
        Runbook = "Runbook",
        /// Commands OneUptime AI composed.
        CommandPlan = "CommandPlan",
        /// Changes through the project's external MCP servers.
        McpToolCalls = "McpToolCalls",
    }
}

stored_names! {
    /// Whether a fix that ran helped (`AutoRemediationVerificationStatus`).
    pub enum VerificationStatus {
        /// It is being watched.
        Pending = "Pending",
        /// The service recovered.
        Verified = "Verified",
        /// It failed, or the service did not recover in time.
        Failed = "Failed",
        /// There was nothing to tell it by.
        Skipped = "Skipped",
    }
}

/// The incident or alert a fix is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Subject {
    /// An incident.
    Incident(Uuid),
    /// An alert.
    Alert(Uuid),
}

/// The columns [`Suggestion`] reads.
pub const COLUMNS: &str = r#"s."_id", s."projectId", s."incidentId", s."alertId",
    s."aiRunId", s."autoRemediationRuleId", s."ruleNameSnapshot", s."suggestionType",
    s."commandPlan", s."mcpToolCallPlan", s."verificationWindowMinutes", s."resourceType",
    s."resourceId", s."kubernetesClusterId", s."createdAt", s."updatedAt", s."approvedAt",
    s."runbookId", s."runbookNameSnapshot", s."runbookExecutionId", s."runbookTrackRecord",
    s."verificationDeadlineAt", s."verificationNote", s."autoResolveOnRecovery""#;

/// A fix, as the jobs read its row.
#[derive(Debug, Clone, PartialEq)]
pub struct Suggestion {
    /// Its id.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// The incident it is for.
    pub incident_id: Option<Uuid>,
    /// The alert it is for.
    pub alert_id: Option<Uuid>,
    /// The AI run that works it out.
    pub ai_run_id: Option<Uuid>,
    /// The rule it is for; none for the project's own, and for a cluster's or a resource's.
    pub auto_remediation_rule_id: Option<Uuid>,
    /// What the rule, or the round, was called then.
    pub rule_name_snapshot: Option<String>,
    /// What it is.
    pub suggestion_type: SuggestionType,
    /// Its commands, as stored.
    pub command_plan: Option<Value>,
    /// Its changes through MCP servers, as stored.
    pub mcp_tool_call_plan: Option<Value>,
    /// How long its verification waits for the service to recover.
    pub verification_window_minutes: Option<i32>,
    /// The kind of resource its round is on.
    pub resource_type: Option<String>,
    /// That resource.
    pub resource_id: Option<Uuid>,
    /// The cluster its round is on.
    pub kubernetes_cluster_id: Option<Uuid>,
    /// When it was made.
    pub created_at: Option<DateTime<Utc>>,
    /// When it last changed.
    pub updated_at: Option<DateTime<Utc>>,
    /// When a person approved it.
    pub approved_at: Option<DateTime<Utc>>,
    /// The runbook it is.
    pub runbook_id: Option<Uuid>,
    /// What that was called then.
    pub runbook_name_snapshot: Option<String>,
    /// The run of it.
    pub runbook_execution_id: Option<Uuid>,
    /// How that runbook went before, and the runbook that undoes it, as stored.
    pub runbook_track_record: Option<Value>,
    /// When its verification gives up on the service recovering.
    pub verification_deadline_at: Option<DateTime<Utc>>,
    /// What its verification found.
    pub verification_note: Option<String>,
    /// Whether its incident or alert is resolved once it helped.
    pub auto_resolve_on_recovery: bool,
}

impl Suggestion {
    /// The fix `row` holds, read with [`COLUMNS`].
    pub fn of_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        let suggestion_type: Option<String> = row.try_get("suggestionType")?;
        // What a model gives to a tool is any JSON.
        let plan = |column: &str| -> Result<Option<Value>, sqlx::Error> {
            let plan: Option<StoredJson> = row.try_get(column)?;
            Ok(plan.map(|StoredJson(plan)| plan))
        };
        Ok(Self {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            incident_id: row.try_get("incidentId")?,
            alert_id: row.try_get("alertId")?,
            ai_run_id: row.try_get("aiRunId")?,
            auto_remediation_rule_id: row.try_get("autoRemediationRuleId")?,
            rule_name_snapshot: row.try_get("ruleNameSnapshot")?,
            // A fix made before there were other kinds is a runbook.
            suggestion_type: suggestion_type
                .as_deref()
                .and_then(SuggestionType::from_value)
                .unwrap_or(SuggestionType::Runbook),
            command_plan: plan("commandPlan")?,
            mcp_tool_call_plan: plan("mcpToolCallPlan")?,
            verification_window_minutes: row.try_get("verificationWindowMinutes")?,
            resource_type: row.try_get("resourceType")?,
            resource_id: row.try_get("resourceId")?,
            kubernetes_cluster_id: row.try_get("kubernetesClusterId")?,
            created_at: row.try_get("createdAt")?,
            updated_at: row.try_get("updatedAt")?,
            approved_at: row.try_get("approvedAt")?,
            runbook_id: row.try_get("runbookId")?,
            runbook_name_snapshot: row.try_get("runbookNameSnapshot")?,
            runbook_execution_id: row.try_get("runbookExecutionId")?,
            runbook_track_record: row.try_get("runbookTrackRecord")?,
            verification_deadline_at: row.try_get("verificationDeadlineAt")?,
            verification_note: row.try_get("verificationNote")?,
            auto_resolve_on_recovery: row
                .try_get::<Option<bool>, _>("autoResolveOnRecovery")?
                .unwrap_or(false),
        })
    }

    /// The fix `row` holds, read with those of other projects. One that cannot be read is logged
    /// and left out, and the others have their turn.
    pub fn of_one_row(row: &PgRow) -> Option<Self> {
        one_of_many("AI fix", row.try_get("_id").ok(), Self::of_row(row))
    }

    /// The incident it is for, else the alert.
    pub fn subject(&self) -> Option<Subject> {
        self.incident_id
            .map(Subject::Incident)
            .or_else(|| self.alert_id.map(Subject::Alert))
    }

    /// Which round of its incident or alert on its cluster or resource it is; 1 for a fix that is
    /// not such a round. A rule can be named like one.
    pub fn round(&self) -> u32 {
        if self.kubernetes_cluster_id.is_none() && self.resource_id.is_none() {
            return 1;
        }
        parse_round_number(self.rule_name_snapshot.as_deref())
    }

    /// Whether another round follows when its fix does not help: one on a cluster or a resource,
    /// until its incident or alert had as many there as it may.
    pub fn can_be_followed_up(&self) -> bool {
        let most = if self.kubernetes_cluster_id.is_some() {
            MAX_CLUSTER_REMEDIATION_ROUNDS
        } else if self.resource_id.is_some() {
            MAX_RESOURCE_REMEDIATION_ROUNDS
        } else {
            return false;
        };
        self.round() < most
    }

    /// What its runbook is called.
    pub fn runbook_name(&self) -> &str {
        self.runbook_name_snapshot
            .as_deref()
            .filter(|name| !name.is_empty())
            .unwrap_or("Runbook")
    }

    /// Whether its verification's window is over at `now`.
    pub fn is_past_deadline(&self, now: DateTime<Utc>) -> bool {
        self.verification_deadline_at.is_some_and(|at| at < now)
    }

    /// When a verification that starts at `now` gives up on the service recovering.
    pub fn verification_deadline(&self, now: DateTime<Utc>) -> DateTime<Utc> {
        let minutes = self
            .verification_window_minutes
            .filter(|minutes| *minutes != 0)
            .unwrap_or(DEFAULT_VERIFICATION_WINDOW_MINUTES);
        now + chrono::Duration::minutes(i64::from(minutes))
    }
}

/// What settling a fix writes (`SuggestionTransitionSet`); what is none stays as it was.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StatusTransition {
    /// What the fix says of itself.
    pub rationale_markdown: Option<String>,
    /// Its commands, with how they went.
    pub command_plan: Option<Value>,
    /// Its changes through MCP servers, with how they went.
    pub mcp_tool_call_plan: Option<Value>,
    /// Starts its verification, to end at this time.
    pub verify_until: Option<DateTime<Utc>>,
}

/// Moves the fix `id` from `from` to `to`, writing `set`: whether this call moved it
/// (`attemptStatusTransition`). Somebody else did when it was no longer `from`.
pub async fn attempt_status_transition(
    pool: &PgPool,
    id: Uuid,
    from: SuggestionStatus,
    to: SuggestionStatus,
    set: &StatusTransition,
) -> Result<bool, sqlx::Error> {
    let moved = sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion"
           SET "status" = $3,
               "rationaleMarkdown" = COALESCE($4, "rationaleMarkdown"),
               "commandPlan" = COALESCE($5, "commandPlan"),
               "verificationStatus" = CASE WHEN $6::timestamptz IS NULL
                                           THEN "verificationStatus" ELSE $7 END,
               "verificationDeadlineAt" = COALESCE($6, "verificationDeadlineAt"),
               "mcpToolCallPlan" = COALESCE($8, "mcpToolCallPlan"),
               "updatedAt" = now(),
               "version" = "version" + 1
           WHERE "_id" = $1 AND "status" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .bind(from.as_str())
    .bind(to.as_str())
    .bind(set.rationale_markdown.as_deref())
    .bind(set.command_plan.as_ref())
    .bind(set.verify_until)
    .bind(VerificationStatus::Pending.as_str())
    .bind(set.mcp_tool_call_plan.as_ref())
    .execute(pool)
    .await?;
    Ok(moved.rows_affected() > 0)
}
