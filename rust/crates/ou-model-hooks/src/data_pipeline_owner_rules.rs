//! A data pipeline's owner rules, applied when OneUptime first sees the pipeline (Node's
//! `DataPipelineService.onCreateSuccess` and `DataPipelineOwnerRuleEngineService`, #9527,
//! #14522): every enabled owner rule of its project that matches the pipeline - by a pattern of
//! its job's name and of its namespace, or by its conditions, which take those fields over - adds
//! its people and teams as the pipeline's owners. An owner the pipeline has already is not added
//! twice, a person who is not a member of the project and a team that is not one of its teams
//! are skipped, and a rule's Notify Owners says whether the owners it adds are told
//! (`isOwnerNotified`). The owners are written as OneUptime (`RuleRunWriteProps`), each through
//! the service, so their own hooks, audit log and workflows run as for any owner.
//!
//! Applying the rules never fails the create that saw the pipeline: a rule that cannot be read
//! or applied is logged ([`apply_rules_to_data_pipeline`]). A pipeline has no feed of its own;
//! who added an owner is in the pipeline's audit log.
//!
//! The patterns run as the rest of the workspace runs a project's patterns: on
//! `regex-automata`'s linear-time matcher, case-insensitive, reading Rust's syntax where Node's
//! linear-time matcher read JavaScript's - most patterns match the same names, but `\d` and
//! `\w` take in Unicode here, `.` stops only at `\n`, and a look-around Node ran is a pattern
//! that matches nothing here. A wildcard (`*`) condition is read as Node read it
//! (`toSafeLegacyGlobPattern`).

use crate::feed::{columns, find_by_id, text_of};
use crate::js;
use async_trait::async_trait;
use ou_db_pg::relation_id::read as read_id;
use ou_db_pg::{
    find_table, DbError, HookContext, HookRegistryError, InteractionProps, ModelHooks, OnCreate,
    PgHookRegistry, PgRow, PgService,
};
use ou_wire::LIMIT_PER_PROJECT;
use regex_automata::meta::Regex;
use regex_automata::util::syntax;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::Arc;

/// The tables whose hooks [`register_data_pipeline_hooks`] registers.
pub const DATA_PIPELINE_HOOK_TABLES: [&str; 1] = ["DataPipeline"];

/// `MAX_RULES_EVALUATED_PER_PROJECT`: the most enabled rules of one kind read for a project.
const MAX_RULES_EVALUATED_PER_PROJECT: u32 = LIMIT_PER_PROJECT;

/// The fields a condition of a pipeline owner rule may name: its legacy patterns.
const LEGACY_FIELDS: [&str; 2] = ["nameRegexPattern", "namespaceRegexPattern"];

/// `RULE_CRITERIA_SCHEMA_VERSION`.
const RULE_CRITERIA_SCHEMA_VERSION: f64 = 1.0;
/// `RULE_CRITERIA_MAX_FILTERS`.
const RULE_CRITERIA_MAX_FILTERS: usize = 50;
/// `RULE_CRITERIA_MAX_STRING_LENGTH`, in UTF-16 units.
const RULE_CRITERIA_MAX_STRING_LENGTH: usize = 500;
/// `RULE_CRITERIA_MAX_RELATION_VALUES`.
const RULE_CRITERIA_MAX_RELATION_VALUES: usize = 100;
/// `RULE_CRITERIA_LEGACY_NEVER_MATCH_PATTERN`: a pattern no value matches.
const NEVER_MATCH_PATTERN: &str = "(?!)";

/// The operators a condition may use (`RuleCriteriaOperator`).
const OPERATORS: [&str; 11] = [
    "Equals",
    "NotEquals",
    "Contains",
    "DoesNotContain",
    "StartsWith",
    "EndsWith",
    "MatchesPattern",
    "DoesNotMatchPattern",
    "HasAnyOf",
    "HasAllOf",
    "HasNoneOf",
];

/// The operators that compare lists of ids.
const RELATION_OPERATORS: [&str; 3] = ["HasAnyOf", "HasAllOf", "HasNoneOf"];

/// Registers the hooks of [`DATA_PIPELINE_HOOK_TABLES`], as each table's own.
pub fn register_data_pipeline_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    registry.register("DataPipeline", Arc::new(DataPipelineHooks))
}

/// A data pipeline's hooks (`DataPipelineService`).
#[derive(Debug)]
struct DataPipelineHooks;

#[async_trait]
impl ModelHooks for DataPipelineHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let project_id = created
            .get("projectId")
            .and_then(read_id)
            .unwrap_or_default();
        let pipeline_id = created.get("_id").and_then(read_id).unwrap_or_default();
        if !project_id.is_empty() && !pipeline_id.is_empty() {
            apply_rules_to_data_pipeline(ctx.service, &project_id, &pipeline_id).await;
        }
        Ok(created)
    }
}

/// What became of the owners a pipeline's rules asked for (`OwnersAdded`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnersAdded {
    /// The people made owners.
    pub user_ids: Vec<String>,
    /// The teams made owners.
    pub team_ids: Vec<String>,
    /// The people skipped: not members of the project.
    pub users_not_in_project: Vec<String>,
    /// The teams skipped: not teams of the project.
    pub teams_not_in_project: Vec<String>,
}

/// `DataPipelineOwnerRuleEngineService.applyRulesToDataPipeline`: the project's enabled rules,
/// applied to the pipeline `pipeline_id` OneUptime has just seen. Never fails: what goes wrong
/// is logged, and what was added before it stays. Answers what was added, `None` when nothing
/// was tried.
pub async fn apply_rules_to_data_pipeline(
    service: &PgService,
    project_id: &str,
    pipeline_id: &str,
) -> Option<OwnersAdded> {
    match try_apply_rules(service, project_id, pipeline_id).await {
        Ok(outcome) => outcome,
        Err(error) => {
            tracing::error!(
                "Error applying pipeline owner rules (project {project_id}, data pipeline {pipeline_id}): {error}"
            );
            None
        }
    }
}

/// A pipeline owner rule, as evaluation reads it (`ruleSelect`).
#[derive(Debug, Clone, Default, PartialEq)]
struct PipelineRule {
    criteria: Option<Value>,
    notify_owners: bool,
    name_pattern: Option<String>,
    namespace_pattern: Option<String>,
    owner_user_ids: Vec<String>,
    owner_team_ids: Vec<String>,
}

/// A pipeline, as its rules read it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Pipeline {
    job_name: String,
    job_namespace: String,
}

fn table(name: &str) -> Result<&'static ou_schema_ir::PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::Database(format!("No table is named {name}.")))
}

/// The ids a list column of `row` holds, each once, in order.
fn list_ids(row: &PgRow, column: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for entry in row
        .get(column)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let id = match entry {
            Value::Object(record) => record.get("_id").and_then(read_id),
            other => read_id(other),
        };
        if let Some(id) = id.filter(|id| !id.is_empty() && !ids.contains(id)) {
            ids.push(id);
        }
    }
    ids
}

/// The project's enabled pipeline owner rules, read as OneUptime.
async fn enabled_rules(
    service: &PgService,
    project_id: &str,
) -> Result<Vec<PipelineRule>, DbError> {
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id));
    query.insert("isEnabled".to_string(), json!(true));
    let mut select = columns(&[
        "_id",
        "name",
        "criteria",
        "notifyOwners",
        "nameRegexPattern",
        "namespaceRegexPattern",
    ]);
    select.insert("ownerUsers".to_string(), json!({"_id": true}));
    select.insert("ownerTeams".to_string(), json!({"_id": true}));
    let found = service
        .find_by(
            table("DataPipelineOwnerRule")?,
            query,
            Some(&select),
            None,
            0,
            MAX_RULES_EVALUATED_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    if found.rows.len() >= MAX_RULES_EVALUATED_PER_PROJECT as usize {
        tracing::warn!(
            "DataPipelineOwnerRule: project {project_id} has more enabled rules than are read at once ({MAX_RULES_EVALUATED_PER_PROJECT}); the rest are not applied"
        );
    }
    Ok(found
        .rows
        .iter()
        .map(|row| PipelineRule {
            criteria: row
                .get("criteria")
                .filter(|value| !value.is_null())
                .cloned(),
            notify_owners: row.get("notifyOwners") != Some(&Value::Bool(false)),
            name_pattern: text_of(row, "nameRegexPattern").map(str::to_string),
            namespace_pattern: text_of(row, "namespaceRegexPattern").map(str::to_string),
            owner_user_ids: list_ids(row, "ownerUsers"),
            owner_team_ids: list_ids(row, "ownerTeams"),
        })
        .collect())
}

/// The owners of `column` the pipeline has already, of `ids`.
async fn assigned(
    service: &PgService,
    owner_table: &str,
    column: &str,
    pipeline_id: &str,
    ids: &[String],
) -> Result<HashSet<String>, DbError> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let mut query = Map::new();
    query.insert("dataPipelineId".to_string(), json!(pipeline_id));
    query.insert(
        column.to_string(),
        json!({"_type": "Includes", "value": ids}),
    );
    let found = service
        .find_by(
            table(owner_table)?,
            query,
            Some(&columns(&[column])),
            None,
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found
        .rows
        .iter()
        .filter_map(|row| row.get(column).and_then(read_id))
        .map(|id| id.to_ascii_lowercase())
        .collect())
}

/// `TeamMemberService.isUserMemberOfProject`: the person has accepted a membership of the
/// project.
async fn is_project_member(
    service: &PgService,
    project_id: &str,
    user_id: &str,
) -> Result<bool, DbError> {
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id));
    query.insert("userId".to_string(), json!(user_id));
    query.insert("hasAcceptedInvitation".to_string(), json!(true));
    let members = service
        .count_by(
            table("TeamMember")?,
            query,
            Some(1),
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(members.count > 0)
}

/// What became of one owner `create_owner` was handed (`OwnerAddOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnerAddOutcome {
    Added,
    AlreadyOwner,
    NotProjectMember,
    NotProjectRecord,
}

/// What the project-reference check of an owner row answers for a team or a person that is not
/// the project's (`ProjectScopedReferenceException`).
const NOT_IN_PROJECT: &str = " references records that are not in this project: ";

/// `OwnerRuleAssignment.createOwnerWithOutcome`: the owner row, written as OneUptime - a person
/// who is not a member of the project skipped, a row there already (the unique index turned it
/// away) and a team that is not the project's answered as such. Any other refusal fails.
async fn create_owner(
    service: &PgService,
    owner_table: &str,
    column: &str,
    project_id: &str,
    pipeline_id: &str,
    owner_id: &str,
    notify: bool,
) -> Result<OwnerAddOutcome, DbError> {
    if column == "userId" && !is_project_member(service, project_id, owner_id).await? {
        return Ok(OwnerAddOutcome::NotProjectMember);
    }
    let mut owner = Map::new();
    owner.insert("dataPipelineId".to_string(), json!(pipeline_id));
    owner.insert("projectId".to_string(), json!(project_id));
    owner.insert(column.to_string(), json!(owner_id));
    owner.insert("isOwnerNotified".to_string(), json!(!notify));
    match service
        .create(
            table(owner_table)?,
            owner,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await
    {
        Ok(_) => Ok(OwnerAddOutcome::Added),
        Err(DbError::ValueTaken { .. } | DbError::NameTaken { .. }) => {
            Ok(OwnerAddOutcome::AlreadyOwner)
        }
        Err(DbError::BadData(message)) if message.contains(NOT_IN_PROJECT) => {
            Ok(OwnerAddOutcome::NotProjectRecord)
        }
        Err(error) => Err(error),
    }
}

/// `applyRules` with the project's enabled rules (`applyRulesToDataPipeline`).
async fn try_apply_rules(
    service: &PgService,
    project_id: &str,
    pipeline_id: &str,
) -> Result<Option<OwnersAdded>, DbError> {
    let rules = enabled_rules(service, project_id).await?;
    if rules.is_empty() {
        return Ok(None);
    }
    let Some(row) = find_by_id(
        service,
        "DataPipeline",
        pipeline_id,
        &["jobName", "jobNamespace"],
    )
    .await?
    else {
        return Ok(None);
    };
    let pipeline = Pipeline {
        job_name: text_of(&row, "jobName").unwrap_or_default().to_string(),
        job_namespace: text_of(&row, "jobNamespace")
            .unwrap_or_default()
            .to_string(),
    };

    // The owners each matching rule names, apart by whether they are told.
    let mut users_by_notify: [Vec<String>; 2] = [Vec::new(), Vec::new()];
    let mut teams_by_notify: [Vec<String>; 2] = [Vec::new(), Vec::new()];
    let mut all_users: Vec<String> = Vec::new();
    let mut all_teams: Vec<String> = Vec::new();
    let mut any_rule_matched = false;
    for rule in &rules {
        if !matches_rule(&pipeline, rule) {
            continue;
        }
        any_rule_matched = true;
        let notify = usize::from(!rule.notify_owners);
        for (ids, by_notify, all) in [
            (&rule.owner_user_ids, &mut users_by_notify, &mut all_users),
            (&rule.owner_team_ids, &mut teams_by_notify, &mut all_teams),
        ] {
            for id in ids {
                if !by_notify[notify].contains(id) {
                    by_notify[notify].push(id.clone());
                }
                if !all.contains(id) {
                    all.push(id.clone());
                }
            }
        }
    }
    if !any_rule_matched || (all_users.is_empty() && all_teams.is_empty()) {
        return Ok(None);
    }

    // Owners already on the pipeline are skipped rather than duplicated.
    let users_there = assigned(
        service,
        "DataPipelineOwnerUser",
        "userId",
        pipeline_id,
        &all_users,
    )
    .await?;
    let teams_there = assigned(
        service,
        "DataPipelineOwnerTeam",
        "teamId",
        pipeline_id,
        &all_teams,
    )
    .await?;
    let mut users_to_add: Vec<String> = all_users
        .into_iter()
        .filter(|id| !users_there.contains(&id.to_ascii_lowercase()))
        .collect();
    let mut teams_to_add: Vec<String> = all_teams
        .into_iter()
        .filter(|id| !teams_there.contains(&id.to_ascii_lowercase()))
        .collect();

    // The notifying set goes first, so an owner two matching rules disagree about is added
    // once, and told.
    let mut outcome = OwnersAdded::default();
    for (index, notify) in [(0, true), (1, false)] {
        let users: Vec<String> = users_by_notify[index]
            .iter()
            .filter(|id| take(&mut users_to_add, id))
            .cloned()
            .collect();
        let teams: Vec<String> = teams_by_notify[index]
            .iter()
            .filter(|id| take(&mut teams_to_add, id))
            .cloned()
            .collect();
        for user_id in users {
            match create_owner(
                service,
                "DataPipelineOwnerUser",
                "userId",
                project_id,
                pipeline_id,
                &user_id,
                notify,
            )
            .await?
            {
                OwnerAddOutcome::Added => outcome.user_ids.push(user_id),
                OwnerAddOutcome::AlreadyOwner => {}
                OwnerAddOutcome::NotProjectMember | OwnerAddOutcome::NotProjectRecord => {
                    outcome.users_not_in_project.push(user_id);
                }
            }
        }
        for team_id in teams {
            match create_owner(
                service,
                "DataPipelineOwnerTeam",
                "teamId",
                project_id,
                pipeline_id,
                &team_id,
                notify,
            )
            .await?
            {
                OwnerAddOutcome::Added => outcome.team_ids.push(team_id),
                OwnerAddOutcome::AlreadyOwner => {}
                OwnerAddOutcome::NotProjectMember | OwnerAddOutcome::NotProjectRecord => {
                    outcome.teams_not_in_project.push(team_id);
                }
            }
        }
    }
    if !outcome.users_not_in_project.is_empty() || !outcome.teams_not_in_project.is_empty() {
        tracing::info!(
            "DataPipelineOwnerRuleEngine: data pipeline {pipeline_id} (project {project_id}): skipped owners its rules name that are not the project's: people {:?}, teams {:?}",
            outcome.users_not_in_project,
            outcome.teams_not_in_project
        );
    }
    Ok(Some(outcome))
}

/// Takes `id` out of `ids`: whether it was there (`Set.delete`).
fn take(ids: &mut Vec<String>, id: &str) -> bool {
    match ids.iter().position(|other| other == id) {
        Some(at) => {
            ids.remove(at);
            true
        }
        None => false,
    }
}

/// `doesMatchRule`: by its conditions when it has any (`matchesWithLegacySync`, a rule with
/// none matching every pipeline), else by its patterns.
fn matches_rule(pipeline: &Pipeline, rule: &PipelineRule) -> bool {
    match &rule.criteria {
        None => matches_legacy_rule(
            pipeline,
            rule.name_pattern.as_deref(),
            rule.namespace_pattern.as_deref(),
        ),
        Some(criteria) => matches_criteria(pipeline, criteria),
    }
}

/// `doesMatchLegacyRule`: every pattern the rule sets matches; a rule that sets none matches
/// every pipeline. A pipeline without the value a pattern reads does not match it.
fn matches_legacy_rule(
    pipeline: &Pipeline,
    name_pattern: Option<&str>,
    namespace_pattern: Option<&str>,
) -> bool {
    for (pattern, value) in [
        (name_pattern, pipeline.job_name.as_str()),
        (namespace_pattern, pipeline.job_namespace.as_str()),
    ] {
        let Some(pattern) = pattern.filter(|pattern| !pattern.is_empty()) else {
            continue;
        };
        if value.is_empty() || !test_regex(pattern, value) {
            return false;
        }
    }
    true
}

/// The pattern `pattern` compiled as a rule's (`getLinearRegExp(pattern, "i")`); `None` for
/// one that cannot run.
fn compile(pattern: &str) -> Option<Regex> {
    Regex::builder()
        .syntax(syntax::Config::new().case_insensitive(true))
        .build(pattern)
        .ok()
}

/// `testRegex`: whether `value` matches `pattern`, case-insensitive, anywhere; a pattern that
/// cannot run matches nothing, and is logged.
fn test_regex(pattern: &str, value: &str) -> bool {
    if pattern == NEVER_MATCH_PATTERN {
        return false;
    }
    match compile(pattern) {
        Some(regex) => regex.is_match(value),
        None => {
            tracing::warn!("Invalid regex in pipeline owner rule: {pattern}");
            false
        }
    }
}

/// `RulePatternMatchUtil.isValidRegex`.
fn is_valid_regex(pattern: &str) -> bool {
    pattern == NEVER_MATCH_PATTERN || compile(pattern).is_some()
}

/// Whether `pattern` refers back to what a group matched (`\1`, `\k<name>`): a regular
/// expression the linear-time matcher refuses, and so no wildcard either.
fn refers_back(pattern: &str) -> bool {
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('1'..='9') => return true,
                Some('k') if chars.peek() == Some(&'<') => return true,
                _ => {}
            }
        }
    }
    false
}

/// `RulePatternMatchUtil.isGlobPattern`: a pattern holding a `*` that is not a regular
/// expression the matcher refuses.
fn is_glob_pattern(pattern: &str) -> bool {
    pattern.contains('*') && !refers_back(pattern)
}

/// `RulePatternMatchUtil.isSupportedPattern`: a valid regular expression or a wildcard; blank
/// is no criterion, and supported.
fn is_supported_pattern(pattern: &str) -> bool {
    let trimmed = js::trim(pattern);
    trimmed.is_empty() || is_valid_regex(trimmed) || is_glob_pattern(trimmed)
}

/// `escapeRegExp`: `text` as a pattern that matches it as written.
fn escape_reg_exp(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if "\\^$.*+?()[]{}|".contains(c) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

/// `toSafeLegacyGlobPattern`: a wildcard as the regular expression that matches exactly the
/// values it does - the whole value, each `*` a run of any text.
fn to_safe_legacy_glob_pattern(value: &str) -> String {
    let leading = value.starts_with('*');
    let trailing = value.ends_with('*');
    let literals: Vec<&str> = value
        .split('*')
        .filter(|literal| !literal.is_empty())
        .collect();
    if literals.is_empty() {
        return "^[\\s\\S]{0,}$".to_string();
    }
    let mut pattern = String::from("^");
    let mut index = 0;
    if !leading {
        pattern.push_str(&escape_reg_exp(
            literals.first().copied().unwrap_or_default(),
        ));
        index = 1;
    }
    let suffix_index = if trailing {
        literals.len()
    } else {
        literals.len() - 1
    };
    while index < suffix_index {
        pattern.push_str("[\\s\\S]{0,}?");
        pattern.push_str(&escape_reg_exp(
            literals.get(index).copied().unwrap_or_default(),
        ));
        index += 1;
    }
    if trailing {
        pattern.push_str("[\\s\\S]{0,}$");
    } else {
        pattern.push_str("[\\s\\S]{0,}");
        pattern.push_str(&escape_reg_exp(
            literals.last().copied().unwrap_or_default(),
        ));
        pattern.push('$');
    }
    pattern
}

/// `toLegacyPattern`: a valid regular expression as written, a wildcard as the regular
/// expression it means; `None` for anything else.
fn to_legacy_pattern(value: &str) -> Option<String> {
    if is_valid_regex(value) {
        return Some(value.to_string());
    }
    if is_glob_pattern(value) {
        return Some(to_safe_legacy_glob_pattern(value));
    }
    None
}

/// `toLegacyTextValue`: a text condition as the pattern a legacy rule holds, and whether its
/// answer is turned round; `None` for one that cannot be read.
fn to_legacy_text_value(operator: &str, value: &Value) -> Option<(String, bool)> {
    let value = js::to_string(value);
    let escaped = escape_reg_exp(&value);
    Some(match operator {
        "Equals" => (format!("^{escaped}$"), false),
        "NotEquals" => (format!("^{escaped}$"), true),
        "Contains" => (escaped, false),
        "DoesNotContain" => (escaped, true),
        "StartsWith" => (format!("^{escaped}"), false),
        "EndsWith" => (format!("{escaped}$"), false),
        "MatchesPattern" => (to_legacy_pattern(&value)?, false),
        "DoesNotMatchPattern" => (to_legacy_pattern(&value)?, true),
        _ => (NEVER_MATCH_PATTERN.to_string(), false),
    })
}

/// A text the conditions may hold (`isRuleCriteriaValue` for text): not blank, not too long.
fn is_criteria_text(text: &str) -> bool {
    !js::trim(text).is_empty() && js::length(text) <= RULE_CRITERIA_MAX_STRING_LENGTH
}

/// `isRuleCriteriaValue`.
fn is_criteria_value(value: &Value) -> bool {
    match value {
        Value::String(text) => is_criteria_text(text),
        Value::Number(number) => number.as_f64().is_some_and(f64::is_finite),
        Value::Bool(_) => true,
        Value::Array(items) => {
            !items.is_empty()
                && items.len() <= RULE_CRITERIA_MAX_RELATION_VALUES
                && items
                    .iter()
                    .all(|item| item.as_str().is_some_and(is_criteria_text))
        }
        _ => false,
    }
}

/// `getRuleCriteriaFilterValidationError(filter) === null`.
fn is_valid_filter(filter: &Value) -> bool {
    let Some(filter) = filter.as_object() else {
        return false;
    };
    let field_ok = filter
        .get("field")
        .and_then(Value::as_str)
        .is_some_and(|field| {
            !js::trim(field).is_empty() && js::length(field) <= RULE_CRITERIA_MAX_STRING_LENGTH
        });
    let Some(operator) = filter
        .get("operator")
        .and_then(Value::as_str)
        .filter(|operator| OPERATORS.contains(operator))
    else {
        return false;
    };
    let Some(value) = filter.get("value") else {
        return false;
    };
    if !field_ok || !is_criteria_value(value) {
        return false;
    }
    let is_relation = RELATION_OPERATORS.contains(&operator);
    if is_relation != value.is_array() {
        return false;
    }
    if matches!(operator, "MatchesPattern" | "DoesNotMatchPattern")
        && !value.as_str().is_some_and(is_supported_pattern)
    {
        return false;
    }
    filter.len() == 3
}

/// `isValidRuleCriteria`.
fn is_valid_criteria(criteria: &Value) -> bool {
    let Some(criteria) = criteria.as_object() else {
        return false;
    };
    let version_ok = criteria
        .get("schemaVersion")
        .and_then(Value::as_f64)
        .is_some_and(|version| version == RULE_CRITERIA_SCHEMA_VERSION);
    let condition_ok = matches!(
        criteria.get("filterCondition").and_then(Value::as_str),
        Some("All" | "Any")
    );
    let Some(filters) = criteria.get("filters").and_then(Value::as_array) else {
        return false;
    };
    let keys_ok = criteria.keys().all(|key| {
        ["schemaVersion", "filterCondition", "filters", "isEnabled"].contains(&key.as_str())
    });
    let enabled_ok = criteria.get("isEnabled").is_none_or(Value::is_boolean);
    version_ok
        && condition_ok
        && filters.len() <= RULE_CRITERIA_MAX_FILTERS
        && keys_ok
        && enabled_ok
        && filters.iter().all(is_valid_filter)
}

/// `RuleCriteriaMatcher.matchesSync` over the pipeline's patterns: conditions that cannot be
/// read match nothing; none match every pipeline; else All or Any of them.
fn matches_criteria(pipeline: &Pipeline, criteria: &Value) -> bool {
    if !is_valid_criteria(criteria) {
        return false;
    }
    let filters = criteria
        .get("filters")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    if filters.is_empty() {
        return true;
    }
    let all = criteria.get("filterCondition").and_then(Value::as_str) == Some("All");
    if all {
        filters
            .iter()
            .all(|filter| matches_filter(pipeline, filter))
    } else {
        filters
            .iter()
            .any(|filter| matches_filter(pipeline, filter))
    }
}

/// `matchesLegacyFilterSync`: one condition, as the legacy rule that holds only it - its field
/// set to the pattern the condition means, every other pattern unset.
fn matches_filter(pipeline: &Pipeline, filter: &Value) -> bool {
    let field = filter
        .get("field")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !LEGACY_FIELDS.contains(&field) {
        return false;
    }
    let operator = filter
        .get("operator")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let value = filter.get("value").unwrap_or(&Value::Null);
    if RELATION_OPERATORS.contains(&operator) {
        // A list of ids in place of a pattern is no pattern Node's matcher could run: the rule
        // made of each value matches no pipeline, so none of them is had - and only "has none
        // of" holds (`matchesLegacyRelationFilterSync`).
        return operator == "HasNoneOf";
    }
    let Some((pattern, negate)) = to_legacy_text_value(operator, value) else {
        return false;
    };
    let result = if field == "nameRegexPattern" {
        matches_legacy_rule(pipeline, Some(&pattern), None)
    } else {
        matches_legacy_rule(pipeline, None, Some(&pattern))
    };
    if negate {
        !result
    } else {
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pipeline(name: &str, namespace: &str) -> Pipeline {
        Pipeline {
            job_name: name.to_string(),
            job_namespace: namespace.to_string(),
        }
    }

    fn criteria(condition: &str, filters: Value) -> Value {
        json!({"schemaVersion": 1, "filterCondition": condition, "filters": filters})
    }

    fn rule_of(
        criteria: Option<Value>,
        name: Option<&str>,
        namespace: Option<&str>,
    ) -> PipelineRule {
        PipelineRule {
            criteria,
            notify_owners: true,
            name_pattern: name.map(str::to_string),
            namespace_pattern: namespace.map(str::to_string),
            ..PipelineRule::default()
        }
    }

    #[test]
    fn a_legacy_rule_matches_by_every_pattern_it_sets() {
        let orders = pipeline("Daily_Orders", "airflow://prod");
        assert!(matches_rule(&orders, &rule_of(None, None, None)));
        assert!(matches_rule(&orders, &rule_of(None, Some("orders"), None)));
        assert!(matches_rule(
            &orders,
            &rule_of(None, Some("^daily"), Some("PROD$"))
        ));
        assert!(!matches_rule(
            &orders,
            &rule_of(None, Some("orders"), Some("staging"))
        ));
        assert!(!matches_rule(
            &orders,
            &rule_of(None, Some("(unclosed"), None)
        ));
        assert!(!matches_rule(
            &pipeline("", "x"),
            &rule_of(None, Some("."), None)
        ));
        assert!(matches_rule(&orders, &rule_of(None, Some(""), None)));
    }

    #[test]
    fn conditions_take_the_patterns_over() {
        let orders = pipeline("daily_orders", "airflow://prod");
        let filter = |field: &str, operator: &str, value: Value| json!({"field": field, "operator": operator, "value": value});
        let cases = [
            (
                filter("nameRegexPattern", "Equals", json!("DAILY_ORDERS")),
                true,
            ),
            (filter("nameRegexPattern", "Equals", json!("daily")), false),
            (
                filter("nameRegexPattern", "NotEquals", json!("daily")),
                true,
            ),
            (filter("nameRegexPattern", "Contains", json!("_ord")), true),
            (
                filter("nameRegexPattern", "DoesNotContain", json!("_ord")),
                false,
            ),
            (
                filter("nameRegexPattern", "StartsWith", json!("daily")),
                true,
            ),
            (
                filter("nameRegexPattern", "EndsWith", json!("orders")),
                true,
            ),
            (
                filter("nameRegexPattern", "EndsWith", json!("daily")),
                false,
            ),
            (
                filter("namespaceRegexPattern", "MatchesPattern", json!("^airflow")),
                true,
            ),
            (
                filter("namespaceRegexPattern", "MatchesPattern", json!("*prod")),
                true,
            ),
            (
                filter("namespaceRegexPattern", "MatchesPattern", json!("*stag*")),
                false,
            ),
            (
                filter(
                    "namespaceRegexPattern",
                    "DoesNotMatchPattern",
                    json!("*stag*"),
                ),
                true,
            ),
            (filter("nameRegexPattern", "Contains", json!("a.b")), false),
            (filter("jobName", "Contains", json!("orders")), false),
            (filter("nameRegexPattern", "HasAnyOf", json!(["x"])), false),
            (filter("nameRegexPattern", "HasAllOf", json!(["x"])), false),
            (filter("nameRegexPattern", "HasNoneOf", json!(["x"])), true),
        ];
        for (filter, expected) in cases {
            let rule = rule_of(
                Some(criteria("All", json!([filter.clone()]))),
                Some("never"),
                None,
            );
            assert_eq!(matches_rule(&orders, &rule), expected, "{filter}");
        }
        let any = criteria(
            "Any",
            json!([
                filter("nameRegexPattern", "Equals", json!("x")),
                filter("nameRegexPattern", "Contains", json!("orders"))
            ]),
        );
        assert!(matches_rule(&orders, &rule_of(Some(any), None, None)));
        let all = criteria(
            "All",
            json!([
                filter("nameRegexPattern", "Equals", json!("x")),
                filter("nameRegexPattern", "Contains", json!("orders"))
            ]),
        );
        assert!(!matches_rule(&orders, &rule_of(Some(all), None, None)));
        // None at all matches every pipeline; conditions that cannot be read match none.
        assert!(matches_rule(
            &orders,
            &rule_of(Some(criteria("All", json!([]))), Some("never"), None)
        ));
        for broken in [
            json!({"schemaVersion": 2, "filterCondition": "All", "filters": []}),
            json!({"schemaVersion": 1, "filterCondition": "Some", "filters": []}),
            json!({"schemaVersion": 1, "filterCondition": "All", "filters": [], "extra": 1}),
            json!({"schemaVersion": 1, "filterCondition": "All", "filters": [], "isEnabled": null}),
            criteria(
                "All",
                json!([{"field": "nameRegexPattern", "operator": "Contains", "value": " "}]),
            ),
            criteria(
                "All",
                json!([{"field": "nameRegexPattern", "operator": "HasAnyOf", "value": "x"}]),
            ),
            criteria(
                "All",
                json!([{"field": "nameRegexPattern", "operator": "Contains", "value": ["x"]}]),
            ),
            criteria(
                "All",
                json!([{"field": "nameRegexPattern", "operator": "MatchesPattern", "value": "(x"}]),
            ),
            criteria(
                "All",
                json!([{"field": "nameRegexPattern", "operator": "Contains", "value": "x", "more": 1}]),
            ),
            json!("not criteria"),
        ] {
            assert!(
                !matches_rule(&orders, &rule_of(Some(broken.clone()), None, None)),
                "{broken}"
            );
        }
    }

    #[test]
    fn a_wildcard_is_the_regular_expression_node_made_of_it() {
        assert_eq!(to_safe_legacy_glob_pattern("*"), "^[\\s\\S]{0,}$");
        assert_eq!(to_safe_legacy_glob_pattern("a*b"), "^a[\\s\\S]{0,}b$");
        assert_eq!(
            to_safe_legacy_glob_pattern("*a*"),
            "^[\\s\\S]{0,}?a[\\s\\S]{0,}$"
        );
        assert_eq!(to_safe_legacy_glob_pattern("a.b*"), "^a\\.b[\\s\\S]{0,}$");
        assert_eq!(
            to_safe_legacy_glob_pattern("*a*b"),
            "^[\\s\\S]{0,}?a[\\s\\S]{0,}b$"
        );
        assert_eq!(
            escape_reg_exp("a\\^$.*+?()[]{}|-b"),
            "a\\\\\\^\\$\\.\\*\\+\\?\\(\\)\\[\\]\\{\\}\\|-b"
        );
        assert!(is_glob_pattern("*0664*"));
        assert!(!is_glob_pattern("(\\w)\\1*"));
        assert!(!is_valid_regex("*0664*"));
    }
}
