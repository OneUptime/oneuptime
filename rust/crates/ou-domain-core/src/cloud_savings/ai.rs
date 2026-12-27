//! OneUptime AI on a project's cloud savings (Node's `Types/Cloud/CloudSavingsAi.ts` and
//! `Server/Utils/CloudSavings/CloudSavingsAiEngine.ts`, #15769):
//!
//! After each read of an account's recommendations (`cloud_costs::savings`), every actionable
//! saving is decided by the project's enabled AI rules for savings (`AutoRemediationRule` with
//! `triggerEntityType = 'CloudSaving'`):
//!
//! - **Off**: left alone.
//! - **Suggest**: proposed to an owner of the resource (`CloudSavingsAction` with
//!   `status = 'Proposed'`, `origin = 'Rule'`, and a `SavingsActionProposed` feed entry).
//! - **WithoutAsking**: queued for the worker (`status = 'Applying'`, `nextStepAt = now`),
//!   only when both environment readings agree the resource is `NonProduction` (labels alone
//!   never suffice), the change can be undone (deleted volumes always take a final snapshot),
//!   monthly savings are within the smallest matching rule's limit (default $500), and fewer
//!   than 10 unattended changes were made in the last hour.
//!
//! With no enabled savings rule, every actionable saving is proposed (`Defaults`). Proposals
//! whose recommendation disappeared expire (`actions::expire_gone`), even when `Project.enableAi`
//! is off.

use super::actions::{
    self, AccountCacheEntry, ConnectionCacheEntry, Recommendation, RuleAttribution,
};
use super::environment::Environment;
use super::plan;
use super::runner::{
    ORIGIN_RULE, STATUS_APPLIED, STATUS_APPLIED_WITHOUT_ASKING, STATUS_APPLYING, STATUS_DISMISSED,
    STATUS_FAILED, STATUS_PROPOSED, STATUS_UNDOING, STATUS_UNDONE,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_pg::PgRow;
use ou_model_hooks::js;
use ou_model_hooks::rule_matching::RuleQuestions;
use ou_runtime::job_failures::one_failed;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Trigger entity value for cloud savings AI rules (`AutoRemediationTriggerEntity.CloudSaving`).
pub const TRIGGER_ENTITY_CLOUD_SAVING: &str = "CloudSaving";

/// Criteria fields a cloud savings AI rule may match on (`CLOUD_SAVINGS_AI_RULE_CRITERIA_FIELDS`).
pub const CLOUD_SAVINGS_AI_RULE_CRITERIA_FIELDS: &[&str] = &[
    "cloudSavingActionGroups",
    "cloudSavingEnvironments",
    "cloudSavingProviders",
];

/// Default monthly limit for a `WithoutAsking` rule with no explicit limit
/// (`CLOUD_SAVINGS_AI_DEFAULT_MONTHLY_LIMIT`).
pub const CLOUD_SAVINGS_AI_DEFAULT_MONTHLY_LIMIT: f64 = 500.0;

/// Maximum unattended changes OneUptime AI may start in one project per hour
/// (`CLOUD_SAVINGS_AI_CHANGES_WITHOUT_ASKING_PER_HOUR`).
pub const CLOUD_SAVINGS_AI_CHANGES_WITHOUT_ASKING_PER_HOUR: usize = 10;

/// Maximum savings evaluated per project in one read (`CLOUD_SAVINGS_AI_SAVINGS_PER_READ`).
pub const CLOUD_SAVINGS_AI_SAVINGS_PER_READ: usize = 200;

/// Quiet window after a saving is dismissed, undone, or fails
/// (`CLOUD_SAVINGS_AI_DISMISSED_QUIET_DAYS`).
pub const CLOUD_SAVINGS_AI_DISMISSED_QUIET_DAYS: i64 = 30;

/// Maximum recommendation rows loaded in one evaluation (`LIMIT_MAX`).
const LIMIT_MAX: i64 = 10_000;

/// Statuses that suppress proposing/acting on the same saving again (`NOT_AGAIN`).
const NOT_AGAIN: &[&str] = &[
    STATUS_PROPOSED,
    STATUS_APPLYING,
    STATUS_UNDOING,
    STATUS_APPLIED,
    STATUS_APPLIED_WITHOUT_ASKING,
    STATUS_DISMISSED,
    STATUS_UNDONE,
    STATUS_FAILED,
];

/// Statuses counted toward the hourly unattended-change circuit breaker.
const COUNTED_WITHOUT_ASKING_STATUSES: &[&str] = &[
    STATUS_APPLYING,
    STATUS_APPLIED_WITHOUT_ASKING,
    STATUS_FAILED,
    STATUS_UNDOING,
    STATUS_UNDONE,
];

// ---------------------------------------------------------------------------------------------
// Pure decision logic (`Types/Cloud/CloudSavingsAi.ts`)
// ---------------------------------------------------------------------------------------------

/// Autonomy answer of a savings AI rule (`CloudSavingsAiAutonomy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SavingsAiAutonomy {
    /// Leave the saving alone.
    Off,
    /// Propose to an owner for approval.
    Suggest,
    /// Make without asking (up to limits and safety guards).
    WithoutAsking,
}

impl SavingsAiAutonomy {
    /// Parses a stored wire value (`isCloudSavingsAiAutonomy`).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "Off" => Some(Self::Off),
            "Suggest" => Some(Self::Suggest),
            "WithoutAsking" => Some(Self::WithoutAsking),
            _ => None,
        }
    }

    /// Stored wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Suggest => "Suggest",
            Self::WithoutAsking => "WithoutAsking",
        }
    }
}

/// Why a saving was proposed, left alone, or made without asking (`CloudSavingsAiReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SavingsAiReason {
    /// No savings rule configured: defaults propose every saving.
    Defaults,
    /// The project has savings rules, and none matches this saving.
    NoMatchingRule,
    /// A matching rule says Off.
    RuleSaysOff,
    /// A matching rule says Suggest.
    RuleSaysSuggest,
    /// Production: a person always approves.
    Production,
    /// Nothing says the resource is not production: a person approves.
    EnvironmentNotKnown,
    /// Only OneUptime labels say non-production: a person approves (#11347).
    OnlyLabelsSayNonProduction,
    /// The change cannot be undone: a person approves.
    CannotBeUndone,
    /// Monthly savings exceed the smallest matching rule's limit.
    OverLimit,
    /// Too many changes were made without asking in the last hour.
    CircuitBreaker,
    /// Made without asking, as an AI rule allows.
    RuleAllows,
}

impl SavingsAiReason {
    /// Sentence written on the action's summary (`CLOUD_SAVINGS_AI_REASON_SENTENCES`).
    pub fn sentence(self) -> &'static str {
        match self {
            Self::Defaults => "Proposed: with no AI rule for savings, OneUptime AI only proposes.",
            Self::NoMatchingRule => "Not proposed: no AI rule for savings covers it.",
            Self::RuleSaysOff => "Not proposed: an AI rule for savings says to leave it.",
            Self::RuleSaysSuggest => "Proposed, as an AI rule for savings says.",
            Self::Production => {
                "Proposed: the resource is production, so a person always approves."
            }
            Self::EnvironmentNotKnown => {
                "Proposed: nothing says the resource is not production, so a person approves."
            }
            Self::OnlyLabelsSayNonProduction => {
                "Proposed: only its OneUptime labels say the resource is not production, so a person approves."
            }
            Self::CannotBeUndone => {
                "Proposed: the change cannot be undone, so a person approves."
            }
            Self::OverLimit => "Proposed: it saves more a month than the AI rule's limit.",
            Self::CircuitBreaker => {
                "Proposed: OneUptime AI already made enough changes on its own this hour."
            }
            Self::RuleAllows => "Made without asking, as an AI rule for savings allows.",
        }
    }
}

/// Fields read off a savings `AutoRemediationRule` (`CloudSavingsAiRuleFacts`).
#[derive(Debug, Clone, Default)]
pub struct SavingsAiRuleFacts {
    /// Rule row ID.
    pub id: Option<Uuid>,
    /// Rule name.
    pub name: String,
    /// Versioned `RuleCriteria` JSON, if present (wins over legacy columns).
    pub criteria: Option<Value>,
    /// `cloudSavingAutonomy` column value.
    pub autonomy: Option<String>,
    /// `cloudSavingActionGroups` JSON array.
    pub action_groups: Option<Value>,
    /// `cloudSavingEnvironments` JSON array.
    pub environments: Option<Value>,
    /// `cloudSavingProviders` JSON array.
    pub providers: Option<Value>,
    /// `cloudSavingMonthlyLimit` value (number or numeric string).
    pub monthly_limit: Option<Value>,
}

impl SavingsAiRuleFacts {
    /// Converts this rule into a [`PgRow`] map for [`RuleQuestions::of`].
    fn to_pg_row(&self) -> PgRow {
        let mut row = Map::new();
        if let Some(id) = self.id {
            row.insert("_id".to_string(), Value::String(id.to_string()));
        }
        row.insert("name".to_string(), Value::String(self.name.clone()));
        if let Some(criteria) = &self.criteria {
            row.insert("criteria".to_string(), criteria.clone());
        }
        if let Some(autonomy) = &self.autonomy {
            row.insert(
                "cloudSavingAutonomy".to_string(),
                Value::String(autonomy.clone()),
            );
        }
        if let Some(groups) = &self.action_groups {
            row.insert("cloudSavingActionGroups".to_string(), groups.clone());
        }
        if let Some(envs) = &self.environments {
            row.insert("cloudSavingEnvironments".to_string(), envs.clone());
        }
        if let Some(providers) = &self.providers {
            row.insert("cloudSavingProviders".to_string(), providers.clone());
        }
        if let Some(limit) = &self.monthly_limit {
            row.insert("cloudSavingMonthlyLimit".to_string(), limit.clone());
        }
        row
    }
}

/// Facts read off an actionable saving (`CloudSavingsAiSaving`).
#[derive(Debug, Clone, Copy)]
pub struct SavingsAiSaving<'a> {
    /// Cloud provider (`aws`, `azure`, `gcp`).
    pub provider: &'a str,
    /// Planned action kind (`StopInstance`, `ResizeInstance`, ...).
    pub kind: &'a str,
    /// Environment reading from all signs including labels (used for rule matching).
    pub environment: &'a str,
    /// Environment reading from cloud tags and account setting only (used for unattended safety).
    pub unattended_environment: &'a str,
    /// Estimated monthly savings.
    pub monthly_savings: f64,
    /// Undo mode (`Undoable`, `FromSnapshot`, `Never`).
    pub undo: &'a str,
}

/// Decision reached for one saving (`CloudSavingsAiDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavingsAiDecision {
    /// What to do: nothing, propose, or make without asking.
    pub autonomy: SavingsAiAutonomy,
    /// Why this decision was made.
    pub reason: SavingsAiReason,
    /// Whether the project's default behavior (no rules) decided it.
    pub from_defaults: bool,
    /// Deciding rule ID, when a rule decided it.
    pub rule_id: Option<Uuid>,
    /// Deciding rule name, when a rule decided it.
    pub rule_name: Option<String>,
}

fn read_list_value(value: &Value) -> String {
    match value {
        Value::String(text) => js::trim(text).to_string(),
        Value::Object(map) => {
            let held = map.get("_id").or_else(|| map.get("id"));
            match held {
                Some(Value::String(text)) => js::trim(text).to_string(),
                Some(Value::Null) | None => String::new(),
                Some(other) => js::trim(&js::to_string(other)).to_string(),
            }
        }
        _ => String::new(),
    }
}

fn read_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(read_list_value)
                .filter(|item| !item.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// A rule's autonomy answer, falling back to `Suggest` for any unknown value
/// (`getCloudSavingsAiRuleAutonomy`).
pub fn rule_autonomy(rule: &SavingsAiRuleFacts) -> SavingsAiAutonomy {
    rule.autonomy
        .as_deref()
        .and_then(SavingsAiAutonomy::parse)
        .unwrap_or(SavingsAiAutonomy::Suggest)
}

/// A rule's monthly limit, or `None` when absent or invalid (`getCloudSavingsAiRuleLimit`).
pub fn rule_limit(rule: &SavingsAiRuleFacts) -> Option<f64> {
    let value = match rule.monthly_limit.as_ref() {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) if !js::trim(s).is_empty() => js::string_to_number(s),
        _ => f64::NAN,
    };
    (value.is_finite() && value >= 0.0).then_some(value)
}

/// Known action groups listed on a rule's column (`getCloudSavingsAiRuleGroups`).
pub fn rule_groups(value: Option<&Value>) -> Vec<String> {
    read_list(value)
        .into_iter()
        .filter(|group| plan::is_action_group(group))
        .collect()
}

/// Whether a rule's legacy column values match `saving` (`doesCloudSavingsAiRuleColumnsMatch`).
pub fn does_rule_columns_match(rule: &PgRow, saving: &SavingsAiSaving<'_>) -> bool {
    let providers: Vec<String> = read_list(rule.get("cloudSavingProviders"))
        .into_iter()
        .map(|p| p.to_lowercase())
        .collect();
    if !providers.is_empty()
        && !providers
            .iter()
            .any(|p| p == &saving.provider.to_lowercase())
    {
        return false;
    }

    let environments: Vec<String> = read_list(rule.get("cloudSavingEnvironments"))
        .into_iter()
        .map(|e| e.to_lowercase())
        .collect();
    if !environments.is_empty()
        && !environments
            .iter()
            .any(|e| e == &saving.environment.to_lowercase())
    {
        return false;
    }

    let groups = rule_groups(rule.get("cloudSavingActionGroups"));
    if groups.is_empty() {
        return true;
    }

    let Some(group) = plan::action_group(saving.kind) else {
        return false;
    };
    groups.iter().any(|g| g == group)
}

/// Whether `rule` covers `saving`: evaluates its versioned `criteria` via
/// [`RuleQuestions::of`] when present, else its legacy columns (`doesCloudSavingsAiRuleMatch`).
pub fn does_rule_match(rule: &SavingsAiRuleFacts, saving: &SavingsAiSaving<'_>) -> bool {
    let row = rule.to_pg_row();
    RuleQuestions::of(&row, CLOUD_SAVINGS_AI_RULE_CRITERIA_FIELDS, true)
        .matches(&|legacy_rule| Some(does_rule_columns_match(legacy_rule, saving)))
        .unwrap_or(false)
}

/// Why a resource's environment prevents making a change without asking, or `None` when both
/// readings agree it is `NonProduction` (`getCloudSavingsAiEnvironmentReason`).
pub fn environment_reason(
    environment: &str,
    unattended_environment: &str,
) -> Option<SavingsAiReason> {
    let prod = Environment::Production.as_str();
    let non_prod = Environment::NonProduction.as_str();
    if environment == prod || unattended_environment == prod {
        return Some(SavingsAiReason::Production);
    }
    if environment == non_prod && unattended_environment == non_prod {
        return None;
    }
    if environment == non_prod {
        Some(SavingsAiReason::OnlyLabelsSayNonProduction)
    } else {
        Some(SavingsAiReason::EnvironmentNotKnown)
    }
}

fn decided_by(
    autonomy: SavingsAiAutonomy,
    reason: SavingsAiReason,
    rule: &SavingsAiRuleFacts,
) -> SavingsAiDecision {
    SavingsAiDecision {
        autonomy,
        reason,
        from_defaults: false,
        rule_id: rule.id,
        rule_name: Some(rule.name.clone()),
    }
}

/// Name comparison matching JS `localeCompare` ordering for ASCII rule names (case-insensitive
/// primary, lowercase before uppercase tie-break).
fn compare_rule_names(a: &str, b: &str) -> Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| b.cmp(a))
}

/// Decides what OneUptime AI does with `saving` given the project's enabled savings rules and
/// how many unattended changes were already made in the last hour (`decideCloudSavingsAi`).
pub fn decide_savings_ai(
    rules: &[SavingsAiRuleFacts],
    saving: &SavingsAiSaving<'_>,
    changes_without_asking_this_hour: usize,
) -> SavingsAiDecision {
    if rules.is_empty() {
        return SavingsAiDecision {
            autonomy: SavingsAiAutonomy::Suggest,
            reason: SavingsAiReason::Defaults,
            from_defaults: true,
            rule_id: None,
            rule_name: None,
        };
    }

    let mut matching: Vec<&SavingsAiRuleFacts> = rules
        .iter()
        .filter(|rule| does_rule_match(rule, saving))
        .collect();
    matching.sort_by(|a, b| compare_rule_names(&a.name, &b.name));

    if matching.is_empty() {
        return SavingsAiDecision {
            autonomy: SavingsAiAutonomy::Off,
            reason: SavingsAiReason::NoMatchingRule,
            from_defaults: false,
            rule_id: None,
            rule_name: None,
        };
    }

    if let Some(off) = matching
        .iter()
        .copied()
        .find(|rule| rule_autonomy(rule) == SavingsAiAutonomy::Off)
    {
        return decided_by(SavingsAiAutonomy::Off, SavingsAiReason::RuleSaysOff, off);
    }

    if let Some(suggest) = matching
        .iter()
        .copied()
        .find(|rule| rule_autonomy(rule) == SavingsAiAutonomy::Suggest)
    {
        return decided_by(
            SavingsAiAutonomy::Suggest,
            SavingsAiReason::RuleSaysSuggest,
            suggest,
        );
    }

    // Every matching rule says WithoutAsking: the first by name decides.
    let Some(&rule) = matching.first() else {
        return SavingsAiDecision {
            autonomy: SavingsAiAutonomy::Off,
            reason: SavingsAiReason::NoMatchingRule,
            from_defaults: false,
            rule_id: None,
            rule_name: None,
        };
    };

    if let Some(reason) = environment_reason(saving.environment, saving.unattended_environment) {
        return decided_by(SavingsAiAutonomy::Suggest, reason, rule);
    }

    if saving.undo == plan::UNDO_NEVER || plan::action_group(saving.kind).is_none() {
        return decided_by(
            SavingsAiAutonomy::Suggest,
            SavingsAiReason::CannotBeUndone,
            rule,
        );
    }

    let limit = matching
        .iter()
        .map(|matched| rule_limit(matched).unwrap_or(CLOUD_SAVINGS_AI_DEFAULT_MONTHLY_LIMIT))
        .fold(f64::INFINITY, f64::min);

    if saving.monthly_savings > limit {
        return decided_by(SavingsAiAutonomy::Suggest, SavingsAiReason::OverLimit, rule);
    }

    if changes_without_asking_this_hour >= CLOUD_SAVINGS_AI_CHANGES_WITHOUT_ASKING_PER_HOUR {
        return decided_by(
            SavingsAiAutonomy::Suggest,
            SavingsAiReason::CircuitBreaker,
            rule,
        );
    }

    decided_by(
        SavingsAiAutonomy::WithoutAsking,
        SavingsAiReason::RuleAllows,
        rule,
    )
}

// ---------------------------------------------------------------------------------------------
// Engine (`Server/Utils/CloudSavings/CloudSavingsAiEngine.ts`)
// ---------------------------------------------------------------------------------------------

/// Earlier action row facts used to decide whether a saving is still quiet.
#[derive(Debug, Clone)]
pub struct QuietAction {
    /// Action status.
    pub status: String,
    /// When dismissed, if applicable.
    pub dismissed_at: Option<DateTime<Utc>>,
    /// When undone, if applicable.
    pub undone_at: Option<DateTime<Utc>>,
    /// When failed, if applicable.
    pub failed_at: Option<DateTime<Utc>>,
}

/// When a dismissed/undone/failed change ended (`getCloudSavingsQuietSince`).
pub fn quiet_since(action: &QuietAction) -> Option<DateTime<Utc>> {
    match action.status.as_str() {
        STATUS_DISMISSED => action.dismissed_at,
        STATUS_UNDONE => action.undone_at,
        STATUS_FAILED => action.failed_at,
        _ => None,
    }
}

/// Whether a saving with these earlier changes should be skipped this read (`isCloudSavingQuiet`).
pub fn is_saving_quiet(earlier: &[QuietAction], now: DateTime<Utc>) -> bool {
    let quiet_cutoff = now - ChronoDuration::days(CLOUD_SAVINGS_AI_DISMISSED_QUIET_DAYS);
    earlier.iter().any(|action| {
        if !matches!(
            action.status.as_str(),
            STATUS_DISMISSED | STATUS_UNDONE | STATUS_FAILED
        ) {
            return true;
        }
        // One with no date is treated as just now so it is never asked again by mistake.
        quiet_since(action).is_none_or(|ended_at| ended_at >= quiet_cutoff)
    })
}

/// Outcome of one [`evaluate_accounts`] pass (`CloudSavingsAiOutcome`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavingsAiOutcome {
    /// Proposals created (`Proposed`).
    pub proposed: usize,
    /// Unattended changes queued (`Applying`).
    pub made_without_asking: usize,
    /// Stale proposals expired (`Expired`).
    pub expired: usize,
}

/// Reads the project's enabled AI rules for savings, or returns `None` on database error so
/// unreadable rules never cause default-propose to bypass an `Off` rule
/// (`CloudSavingsAiEngine.readRules`).
pub async fn read_rules(pool: &PgPool, project_id: Uuid) -> Option<Vec<SavingsAiRuleFacts>> {
    let rows = match sqlx::query(
        r#"SELECT "_id", "name", "criteria", "cloudSavingAutonomy",
                  "cloudSavingActionGroups", "cloudSavingEnvironments",
                  "cloudSavingProviders",
                  "cloudSavingMonthlyLimit"::float8 AS "cloudSavingMonthlyLimit"
           FROM "AutoRemediationRule"
           WHERE "projectId" = $1
             AND "isEnabled" = TRUE
             AND "triggerEntityType" = $2
             AND "deletedAt" IS NULL
           ORDER BY "name" ASC
           LIMIT 100"#,
    )
    .bind(project_id)
    .bind(TRIGGER_ENTITY_CLOUD_SAVING)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                project_id = %project_id,
                "Cloud savings AI: the rules of project {project_id} could not be read: {error}"
            );
            return None;
        }
    };

    let mut rules = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = match row.try_get("_id") {
            Ok(id) => id,
            Err(error) => {
                tracing::error!(
                    project_id = %project_id,
                    "Cloud savings AI: the rules of project {project_id} could not be read: {error}"
                );
                return None;
            }
        };
        let name: String = row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_default();
        let criteria: Option<Value> = row.try_get("criteria").ok().flatten();
        let autonomy: Option<String> = row.try_get("cloudSavingAutonomy").ok().flatten();
        let action_groups: Option<Value> = row.try_get("cloudSavingActionGroups").ok().flatten();
        let environments: Option<Value> = row.try_get("cloudSavingEnvironments").ok().flatten();
        let providers: Option<Value> = row.try_get("cloudSavingProviders").ok().flatten();
        let monthly_limit: Option<Value> = row
            .try_get::<Option<f64>, _>("cloudSavingMonthlyLimit")
            .ok()
            .flatten()
            .filter(|v| v.is_finite())
            .map(js::number_value);

        rules.push(SavingsAiRuleFacts {
            id: Some(id),
            name,
            criteria,
            autonomy,
            action_groups,
            environments,
            providers,
            monthly_limit,
        });
    }
    Some(rules)
}

/// Counts changes OneUptime AI started without asking in `project_id` in the last hour
/// (`CloudSavingsAiEngine.countChangesWithoutAskingThisHour`).
pub async fn count_changes_without_asking_this_hour(
    pool: &PgPool,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<usize, sqlx::Error> {
    let since = now - ChronoDuration::hours(1);
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "CloudSavingsAction"
           WHERE "projectId" = $1
             AND "origin" = $2
             AND "approvedByUserId" IS NULL
             AND "status" = ANY($3)
             AND "createdAt" >= $4
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(ORIGIN_RULE)
    .bind(COUNTED_WITHOUT_ASKING_STATUSES)
    .bind(since)
    .fetch_one(pool)
    .await?;
    Ok(usize::try_from(count).unwrap_or(0))
}

async fn evaluate_accounts_inner(
    pool: &PgPool,
    project_id: Uuid,
    cloud_account_ids: &[Uuid],
    now: DateTime<Utc>,
) -> Result<SavingsAiOutcome, String> {
    let mut outcome = SavingsAiOutcome::default();
    if cloud_account_ids.is_empty() {
        return Ok(outcome);
    }

    let rec_rows = sqlx::query(
        r#"SELECT "_id", "cloudAccountId", "cloudResourceId", "provider", "recommendationId",
                  "region", "resourceId", "resourceType", "resourceName", "kind", "action",
                  "currentConfiguration", "recommendedConfiguration",
                  "monthlySavings"::float8 AS "monthlySavings", "currency"
           FROM "CloudCostRecommendation"
           WHERE "projectId" = $1
             AND "cloudAccountId" = ANY($2)
             AND "deletedAt" IS NULL
           ORDER BY "monthlySavings" DESC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(cloud_account_ids)
    .bind(LIMIT_MAX)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let mut recommendations = Vec::with_capacity(rec_rows.len());
    let mut current_recommendation_ids: HashSet<String> = HashSet::with_capacity(rec_rows.len());
    for row in &rec_rows {
        let rec = Recommendation::from_row(row).map_err(|e| e.to_string())?;
        if !rec.recommendation_id.is_empty() {
            current_recommendation_ids.insert(rec.recommendation_id.clone());
        }
        recommendations.push(rec);
    }

    outcome.expired = actions::expire_gone(
        pool,
        project_id,
        cloud_account_ids,
        &current_recommendation_ids,
        now,
    )
    .await
    .map_err(|e| e.to_string())?;

    let enable_ai: Option<bool> = sqlx::query_scalar(
        r#"SELECT "enableAi" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| e.to_string())?;

    if enable_ai != Some(true) {
        return Ok(outcome);
    }

    let Some(rules) = read_rules(pool, project_id).await else {
        // Rules that could not be read decide nothing: no rule may be kept out.
        return Ok(outcome);
    };

    let mut accounts: HashMap<Uuid, Option<AccountCacheEntry>> = HashMap::new();
    let mut connections: HashMap<Uuid, Option<ConnectionCacheEntry>> = HashMap::new();
    let mut changes_this_hour = count_changes_without_asking_this_hour(pool, project_id, now)
        .await
        .map_err(|e| e.to_string())?;
    let mut decided = 0usize;

    for recommendation in recommendations {
        if decided >= CLOUD_SAVINGS_AI_SAVINGS_PER_READ {
            break;
        }
        if recommendation.recommendation_id.is_empty() {
            continue;
        }
        let rec_account_id = recommendation.cloud_account_id;
        let rec_id = recommendation.recommendation_id.clone();

        let saving = actions::read_saving_of(
            pool,
            project_id,
            recommendation,
            &mut accounts,
            &mut connections,
        )
        .await
        .map_err(|e| e.to_string())?;

        let Ok(plan_spec) = saving.plan.as_ref() else {
            continue;
        };
        if saving.connection_state != "Ready" {
            continue;
        }

        let earlier_rows = sqlx::query(
            r#"SELECT "status", "dismissedAt", "undoneAt", "failedAt"
               FROM "CloudSavingsAction"
               WHERE "projectId" = $1
                 AND "cloudAccountId" = $2
                 AND "recommendationId" = $3
                 AND "status" = ANY($4)
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 5"#,
        )
        .bind(project_id)
        .bind(rec_account_id)
        .bind(&rec_id)
        .bind(NOT_AGAIN)
        .fetch_all(pool)
        .await
        .map_err(|e| e.to_string())?;

        let earlier: Vec<QuietAction> = earlier_rows
            .iter()
            .map(|row| -> Result<QuietAction, sqlx::Error> {
                Ok(QuietAction {
                    status: row.try_get("status")?,
                    dismissed_at: row.try_get("dismissedAt")?,
                    undone_at: row.try_get("undoneAt")?,
                    failed_at: row.try_get("failedAt")?,
                })
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        if is_saving_quiet(&earlier, now) {
            continue;
        }

        decided += 1;

        let saving_facts = SavingsAiSaving {
            provider: &saving.recommendation.provider,
            kind: plan_spec.kind,
            environment: saving.readings.reading.environment.as_str(),
            // A label may say production, never non-production, to a change made without asking (#11347).
            unattended_environment: saving.readings.unattended.environment.as_str(),
            monthly_savings: saving.recommendation.monthly_savings,
            // A rule's delete of a disk always takes its final snapshot first.
            undo: plan::undo_of(plan_spec.kind, true),
        };
        let decision = decide_savings_ai(&rules, &saving_facts, changes_this_hour);
        let rule_attr = RuleAttribution {
            id: decision.rule_id,
            name: decision.rule_name.as_deref(),
        };

        match decision.autonomy {
            SavingsAiAutonomy::Suggest => {
                actions::propose(
                    pool,
                    project_id,
                    &saving,
                    rule_attr,
                    Some(decision.reason.sentence()),
                    now,
                )
                .await
                .map_err(|e| e.to_string())?;
                outcome.proposed += 1;
            }
            SavingsAiAutonomy::WithoutAsking => {
                actions::make_without_asking(pool, project_id, &saving, rule_attr, now)
                    .await
                    .map_err(|e| e.to_string())?;
                outcome.made_without_asking += 1;
                changes_this_hour += 1;
            }
            SavingsAiAutonomy::Off => {}
        }
    }

    Ok(outcome)
}

/// Evaluates all savings kept for `cloud_account_ids`, expiring stale proposals and proposing
/// or queuing actions per the project's AI savings rules (`CloudSavingsAiEngine.evaluateAccounts`).
/// Never fails the surrounding savings read: any error is logged and a zeroed outcome returned.
pub async fn evaluate_accounts(
    pool: &PgPool,
    project_id: Uuid,
    cloud_account_ids: &[Uuid],
    now: DateTime<Utc>,
) -> SavingsAiOutcome {
    match evaluate_accounts_inner(pool, project_id, cloud_account_ids, now).await {
        Ok(outcome) => outcome,
        Err(error) => {
            tracing::error!(
                project_id = %project_id,
                "Cloud savings AI: the savings of project {project_id} could not be decided: {error}"
            );
            one_failed("projects", &error);
            SavingsAiOutcome::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_saving<'a>() -> SavingsAiSaving<'a> {
        SavingsAiSaving {
            provider: "aws",
            kind: plan::STOP_INSTANCE,
            environment: "NonProduction",
            unattended_environment: "NonProduction",
            monthly_savings: 40.0,
            undo: plan::UNDO_UNDOABLE,
        }
    }

    fn sample_rule(name: &str) -> SavingsAiRuleFacts {
        SavingsAiRuleFacts {
            id: Some(Uuid::new_v4()),
            name: name.to_string(),
            criteria: None,
            autonomy: Some("WithoutAsking".to_string()),
            action_groups: Some(json!([])),
            environments: Some(json!([])),
            providers: Some(json!([])),
            monthly_limit: Some(json!(500)),
        }
    }

    #[test]
    fn defaults_propose_everything_without_acting() {
        let d = decide_savings_ai(&[], &sample_saving(), 0);
        assert_eq!(d.autonomy, SavingsAiAutonomy::Suggest);
        assert_eq!(d.reason, SavingsAiReason::Defaults);
        assert!(d.from_defaults);
        assert!(d.rule_id.is_none());
        assert!(d.rule_name.is_none());

        let prod = SavingsAiSaving {
            environment: "Production",
            unattended_environment: "Production",
            monthly_savings: 1_000_000.0,
            ..sample_saving()
        };
        let d_prod = decide_savings_ai(&[], &prod, 0);
        assert_eq!(d_prod.autonomy, SavingsAiAutonomy::Suggest);
        assert_eq!(d_prod.reason, SavingsAiReason::Defaults);
    }

    #[test]
    fn rule_matching_columns_and_criteria_match_node() {
        // Legacy columns: provider case-insensitive, environment, action group.
        let mut azure_only = sample_rule("Azure only");
        azure_only.providers = Some(json!(["Azure"]));
        let d = decide_savings_ai(&[azure_only], &sample_saving(), 0);
        assert_eq!(d.autonomy, SavingsAiAutonomy::Off);
        assert_eq!(d.reason, SavingsAiReason::NoMatchingRule);

        let mut aws_case = sample_rule("AWS");
        aws_case.providers = Some(json!(["AWS"]));
        assert!(does_rule_match(&aws_case, &sample_saving()));

        // Irreversible change matches only a rule naming no groups.
        let release = SavingsAiSaving {
            kind: plan::RELEASE_ADDRESS,
            undo: plan::UNDO_NEVER,
            ..sample_saving()
        };
        assert!(does_rule_match(&sample_rule("All"), &release));
        let mut all_groups = sample_rule("All groups");
        all_groups.action_groups = Some(json!([
            "Stop",
            "ChangeVolumeType",
            "Resize",
            "DeleteVolume"
        ]));
        assert!(!does_rule_match(&all_groups, &release));

        // Versioned criteria win over legacy columns.
        let mut with_criteria = sample_rule("Criteria");
        with_criteria.action_groups = Some(json!(["Resize"]));
        with_criteria.criteria = Some(json!({
            "schemaVersion": 1,
            "filterCondition": "All",
            "filters": [
                { "field": "cloudSavingActionGroups", "operator": "HasAnyOf", "value": ["Stop"] },
                { "field": "cloudSavingEnvironments", "operator": "HasAnyOf", "value": ["NonProduction"] }
            ]
        }));
        assert!(does_rule_match(&with_criteria, &sample_saving()));
        assert!(!does_rule_match(
            &with_criteria,
            &SavingsAiSaving {
                kind: plan::RESIZE_INSTANCE,
                ..sample_saving()
            }
        ));

        // Any condition + HasNoneOf + empty filters + unknown field.
        let mut either = sample_rule("Either");
        either.criteria = Some(json!({
            "schemaVersion": 1,
            "filterCondition": "Any",
            "filters": [
                { "field": "cloudSavingActionGroups", "operator": "HasAnyOf", "value": ["ChangeVolumeType"] },
                { "field": "cloudSavingProviders", "operator": "HasAnyOf", "value": ["gcp"] }
            ]
        }));
        assert!(!does_rule_match(&either, &sample_saving()));
        assert!(does_rule_match(
            &either,
            &SavingsAiSaving {
                provider: "gcp",
                ..sample_saving()
            }
        ));

        let mut not_prod = sample_rule("Not prod");
        not_prod.criteria = Some(json!({
            "schemaVersion": 1,
            "filterCondition": "All",
            "filters": [
                { "field": "cloudSavingEnvironments", "operator": "HasNoneOf", "value": ["Production"] }
            ]
        }));
        assert!(does_rule_match(&not_prod, &sample_saving()));
        assert!(!does_rule_match(
            &not_prod,
            &SavingsAiSaving {
                environment: "Production",
                unattended_environment: "Production",
                ..sample_saving()
            }
        ));

        let mut empty_criteria = sample_rule("Empty");
        empty_criteria.criteria = Some(json!({
            "schemaVersion": 1,
            "filterCondition": "All",
            "filters": []
        }));
        assert!(does_rule_match(&empty_criteria, &release));

        let mut unknown_field = sample_rule("Monitors");
        unknown_field.criteria = Some(json!({
            "schemaVersion": 1,
            "filterCondition": "All",
            "filters": [
                { "field": "monitors", "operator": "HasAnyOf", "value": ["anything"] }
            ]
        }));
        assert!(!does_rule_match(&unknown_field, &sample_saving()));
    }

    #[test]
    fn careful_answer_safety_guards_limits_and_circuit_breaker() {
        let a_acts = sample_rule("A acts");
        let mut b_proposes = sample_rule("B proposes");
        b_proposes.autonomy = Some("Suggest".to_string());
        let mut c_leaves = sample_rule("C leaves");
        c_leaves.autonomy = Some("Off".to_string());

        let d = decide_savings_ai(
            &[a_acts.clone(), b_proposes.clone(), c_leaves.clone()],
            &sample_saving(),
            0,
        );
        assert_eq!(d.autonomy, SavingsAiAutonomy::Off);
        assert_eq!(d.reason, SavingsAiReason::RuleSaysOff);
        assert_eq!(d.rule_name.as_deref(), Some("C leaves"));

        let d2 = decide_savings_ai(&[a_acts.clone(), b_proposes], &sample_saving(), 0);
        assert_eq!(d2.autonomy, SavingsAiAutonomy::Suggest);
        assert_eq!(d2.reason, SavingsAiReason::RuleSaysSuggest);
        assert_eq!(d2.rule_name.as_deref(), Some("B proposes"));

        // Tie-break by name ascending.
        let d3 = decide_savings_ai(
            &[sample_rule("Zeta"), sample_rule("Alpha"), sample_rule("Mu")],
            &sample_saving(),
            0,
        );
        assert_eq!(d3.autonomy, SavingsAiAutonomy::WithoutAsking);
        assert_eq!(d3.rule_name.as_deref(), Some("Alpha"));

        // Production, Unknown, OnlyLabelsSayNonProduction, CannotBeUndone.
        assert_eq!(
            decide_savings_ai(
                std::slice::from_ref(&a_acts),
                &SavingsAiSaving {
                    environment: "Production",
                    unattended_environment: "Production",
                    ..sample_saving()
                },
                0
            )
            .reason,
            SavingsAiReason::Production
        );
        assert_eq!(
            decide_savings_ai(
                std::slice::from_ref(&a_acts),
                &SavingsAiSaving {
                    environment: "Unknown",
                    unattended_environment: "Unknown",
                    ..sample_saving()
                },
                0
            )
            .reason,
            SavingsAiReason::EnvironmentNotKnown
        );
        assert_eq!(
            decide_savings_ai(
                std::slice::from_ref(&a_acts),
                &SavingsAiSaving {
                    environment: "NonProduction",
                    unattended_environment: "Unknown",
                    ..sample_saving()
                },
                0
            )
            .reason,
            SavingsAiReason::OnlyLabelsSayNonProduction
        );
        assert_eq!(
            decide_savings_ai(
                std::slice::from_ref(&a_acts),
                &SavingsAiSaving {
                    kind: plan::RELEASE_ADDRESS,
                    undo: plan::UNDO_NEVER,
                    ..sample_saving()
                },
                0
            )
            .reason,
            SavingsAiReason::CannotBeUndone
        );

        // Smallest limit of matching rules holds, and missing limit defaults to 500.
        let mut generous = sample_rule("Generous");
        generous.monthly_limit = Some(json!(1000));
        let mut careful = sample_rule("Careful");
        careful.monthly_limit = Some(json!("30.50"));
        assert_eq!(
            decide_savings_ai(
                &[generous, careful],
                &SavingsAiSaving {
                    monthly_savings: 31.0,
                    ..sample_saving()
                },
                0
            )
            .reason,
            SavingsAiReason::OverLimit
        );

        let mut no_limit = sample_rule("No limit");
        no_limit.monthly_limit = None;
        assert_eq!(
            decide_savings_ai(
                std::slice::from_ref(&no_limit),
                &SavingsAiSaving {
                    monthly_savings: CLOUD_SAVINGS_AI_DEFAULT_MONTHLY_LIMIT,
                    ..sample_saving()
                },
                0
            )
            .reason,
            SavingsAiReason::RuleAllows
        );
        assert_eq!(
            decide_savings_ai(
                &[no_limit],
                &SavingsAiSaving {
                    monthly_savings: CLOUD_SAVINGS_AI_DEFAULT_MONTHLY_LIMIT + 1.0,
                    ..sample_saving()
                },
                0
            )
            .reason,
            SavingsAiReason::OverLimit
        );

        // Circuit breaker at 10/hour.
        assert_eq!(
            decide_savings_ai(
                std::slice::from_ref(&a_acts),
                &sample_saving(),
                CLOUD_SAVINGS_AI_CHANGES_WITHOUT_ASKING_PER_HOUR - 1
            )
            .autonomy,
            SavingsAiAutonomy::WithoutAsking
        );
        let tripped = decide_savings_ai(
            &[a_acts],
            &sample_saving(),
            CLOUD_SAVINGS_AI_CHANGES_WITHOUT_ASKING_PER_HOUR,
        );
        assert_eq!(tripped.autonomy, SavingsAiAutonomy::Suggest);
        assert_eq!(tripped.reason, SavingsAiReason::CircuitBreaker);
    }

    #[test]
    fn quiet_window_suppresses_open_and_recent_refusals() {
        let now = Utc::now();
        assert!(!is_saving_quiet(&[], now));

        // Open / applied statuses always quiet regardless of dates.
        assert!(is_saving_quiet(
            &[QuietAction {
                status: STATUS_PROPOSED.to_string(),
                dismissed_at: None,
                undone_at: None,
                failed_at: None,
            }],
            now
        ));

        // Dismissed 10 days ago is quiet; dismissed 31 days ago is not.
        assert!(is_saving_quiet(
            &[QuietAction {
                status: STATUS_DISMISSED.to_string(),
                dismissed_at: Some(now - ChronoDuration::days(10)),
                undone_at: None,
                failed_at: None,
            }],
            now
        ));
        assert!(!is_saving_quiet(
            &[QuietAction {
                status: STATUS_DISMISSED.to_string(),
                dismissed_at: Some(now - ChronoDuration::days(31)),
                undone_at: None,
                failed_at: None,
            }],
            now
        ));

        // Dismissed with no timestamp is conservatively treated as quiet.
        assert!(is_saving_quiet(
            &[QuietAction {
                status: STATUS_FAILED.to_string(),
                dismissed_at: None,
                undone_at: None,
                failed_at: None,
            }],
            now
        ));
    }

    #[tokio::test]
    async fn ai_coverage_push_decision_helpers_and_db_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // SavingsAiAutonomy & SavingsAiReason full enum coverage
        assert_eq!(SavingsAiAutonomy::Off.as_str(), "Off");
        assert_eq!(SavingsAiAutonomy::Suggest.as_str(), "Suggest");
        assert_eq!(SavingsAiAutonomy::WithoutAsking.as_str(), "WithoutAsking");
        assert!(SavingsAiAutonomy::parse("Unknown").is_none());
        for reason in [
            SavingsAiReason::Defaults,
            SavingsAiReason::NoMatchingRule,
            SavingsAiReason::RuleSaysOff,
            SavingsAiReason::RuleSaysSuggest,
            SavingsAiReason::Production,
            SavingsAiReason::EnvironmentNotKnown,
            SavingsAiReason::OnlyLabelsSayNonProduction,
            SavingsAiReason::CannotBeUndone,
            SavingsAiReason::OverLimit,
            SavingsAiReason::CircuitBreaker,
            SavingsAiReason::RuleAllows,
        ] {
            assert!(!reason.sentence().is_empty());
        }

        // read_list_value & read_list object/null/number forms + to_pg_row with criteria
        assert_eq!(
            read_list(Some(&json!([
                " a ",
                {"_id": " b "},
                {"id": 42},
                {"id": null},
                123
            ]))),
            vec!["a", "b", "42"]
        );
        let mut r = sample_rule("crit-rule");
        r.criteria = Some(json!({"version": 1, "match": "all", "rules": []}));
        let _ = decide_savings_ai(&[r], &sample_saving(), 0);
        // quiet_since for Undone & unknown status
        let now = Utc::now();
        assert_eq!(
            quiet_since(&QuietAction {
                status: STATUS_UNDONE.into(),
                dismissed_at: None,
                undone_at: Some(now),
                failed_at: None,
            }),
            Some(now)
        );
        assert!(quiet_since(&QuietAction {
            status: STATUS_PROPOSED.into(),
            dismissed_at: None,
            undone_at: None,
            failed_at: None,
        })
        .is_none());

        // Closed pool error paths for read_rules and evaluate_accounts + empty account list
        let closed = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
        closed.close().await;
        assert!(read_rules(&closed, Uuid::new_v4()).await.is_none());
        assert_eq!(
            evaluate_accounts(&closed, Uuid::new_v4(), &[], now).await,
            SavingsAiOutcome::default()
        );
        assert_eq!(
            evaluate_accounts(&closed, Uuid::new_v4(), &[Uuid::new_v4()], now).await,
            SavingsAiOutcome::default()
        );
        Ok(())
    }
}
