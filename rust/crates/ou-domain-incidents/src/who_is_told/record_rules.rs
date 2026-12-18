//! The rules an incident or alert a criteria would open is told by, read once per project and
//! matched on the record held in memory: on-call rules (`getMatchingRules`), privacy rules
//! (`planRules`), label rules and owner rules - each kind's enabled rules (`getEnabledRules`,
//! `readEnabledRules`), each matched by its conditions when it has any - each condition asked
//! of the one column it names, all or any of them (`RuleCriteriaMatcher.matchesWithLegacy`) -
//! else by its columns (`doesIncidentMatchLegacyRule`, `doesAlertMatchLegacyRule`, the same in
//! every engine).
//!
//! What opens has the one monitor it is opened on, so a condition on the monitor's labels, name
//! or description asked of each of the record's monitors on its own (the incident engines'
//! correlation) is asked of that monitor, as it is when asked of the record.
//!
//! An alert grouping rule's monitor type - its column, or a condition on it - is asked as this
//! server's grouping engine asks it ([`crate::rules`]), so the chains group what the engine
//! groups: Node's engine compared the pattern a condition stands for with the type as written,
//! so "Monitor type is Website" never held there (#15374).

use super::model::RecordKind;
use crate::rules::{is_of_monitor_type, monitor_types_meet, wanted_monitor_type};
use crate::state::DomainError;
use ou_model_hooks::rule_criteria::validation_error;
use ou_model_hooks::rule_matching::text_pattern;
use ou_model_hooks::rule_patterns::test_regex;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use uuid::Uuid;

/// How many rules of a kind are read for a project (`MAX_RULES_EVALUATED_PER_PROJECT`).
const MAX_RULES_EVALUATED_PER_PROJECT: i64 = 10_000;

/// Which engine's rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleEngine {
    /// On-call rules: the policies they run.
    OnCall,
    /// Privacy rules: what they make private.
    Privacy,
    /// Label rules: the labels they add.
    Label,
    /// Owner rules: the owners they add.
    Owner,
    /// Grouping rules: the episode they open, by priority.
    Grouping,
    /// Alert incident rules: the incident they declare from an alert, top of the list first.
    AlertIncident,
}

impl RuleEngine {
    fn table_word(self) -> &'static str {
        match self {
            Self::OnCall => "OnCall",
            Self::Privacy => "Privacy",
            Self::Label => "Label",
            Self::Owner => "Owner",
            Self::Grouping => "Grouping",
            Self::AlertIncident => "Incident",
        }
    }

    /// The order the engine reads its rules in (`DatabaseService.getReadSort`): a grouping rule
    /// by priority, the older first at one (`GROUPING_RULE_SORT`, its list order), an alert
    /// incident rule by its place then the older first (`RULE_SORT`); any other asks for no
    /// order, so is read as a list with no order of its own is - the newest first - and every
    /// tie by id.
    fn order_by(self) -> &'static str {
        match self {
            Self::Grouping => r#""priority" ASC, "createdAt" ASC, "_id" ASC"#,
            Self::AlertIncident => r#""order" ASC, "createdAt" ASC, "_id" ASC"#,
            _ => r#""createdAt" DESC, "_id" ASC"#,
        }
    }
}

/// The resources a label or owner rule can inherit from, one switch each, in the form's order
/// (`LabelRuleInheritSource`, `OwnerRuleInheritSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InheritSource {
    Monitors,
    Hosts,
    KubernetesClusters,
    DockerHosts,
    PodmanHosts,
    Services,
}

impl InheritSource {
    /// Every source, in the form's order.
    pub const ALL: [InheritSource; 6] = [
        Self::Monitors,
        Self::Hosts,
        Self::KubernetesClusters,
        Self::DockerHosts,
        Self::PodmanHosts,
        Self::Services,
    ];

    /// The switch's column, after `inheritLabelsFrom` or `inheritOwnersFrom`.
    fn column_suffix(self) -> &'static str {
        match self {
            Self::Monitors => "Monitors",
            Self::Hosts => "Hosts",
            Self::KubernetesClusters => "KubernetesClusters",
            Self::DockerHosts => "DockerHosts",
            Self::PodmanHosts => "PodmanHosts",
            Self::Services => "Services",
        }
    }
}

/// The columns a rule is matched by, as a legacy rule holds them: a list that is not set reads
/// as none, a pattern that is not set or empty as no criterion.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuleColumns {
    pub monitors: Vec<String>,
    pub severities: Vec<String>,
    pub labels: Vec<String>,
    pub monitor_labels: Vec<String>,
    pub title_pattern: Option<String>,
    pub description_pattern: Option<String>,
    pub monitor_name_pattern: Option<String>,
    pub monitor_description_pattern: Option<String>,
    /// An alert grouping rule's monitor type.
    pub monitor_type: Option<String>,
}

/// An incident or alert rule as its engine reads it (`ruleSelect`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RecordRule {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its conditions, when it has any.
    pub criteria: Option<Value>,
    /// Its columns.
    pub columns: RuleColumns,
    /// An on-call rule's policies.
    pub policy_ids: Vec<String>,
    /// A label rule's labels to add.
    pub labels_to_add: Vec<String>,
    /// An owner rule's people and teams to add, and the teams it lists for the creator's team.
    pub owner_user_ids: Vec<String>,
    pub owner_team_ids: Vec<String>,
    pub creator_team_ids: Vec<String>,
    /// Whether an owner rule tells the owners it adds (`notifyOwners`, on unless set off).
    pub notify_owners: Option<bool>,
    /// The resources a label or owner rule inherits from, in the form's order.
    pub inherits_from: Vec<InheritSource>,
    /// A grouping rule's episode: its title and description templates and its labels; the
    /// policies it pages are its `policy_ids`.
    pub episode_title_template: Option<String>,
    pub episode_description_template: Option<String>,
    pub episode_label_ids: Vec<String>,
    /// An alert incident rule's incident severity.
    pub incident_severity_id: Option<String>,
    /// Whether its engine matches on the monitor's type (`legacyFields`): an alert grouping
    /// rule's.
    pub reads_monitor_type: bool,
}

fn failed(what: &'static str) -> impl FnOnce(sqlx::Error) -> DomainError {
    move |error| DomainError::Internal(format!("Who is told could not read {what}: {error}"))
}

/// Each rule's ids of one link table, in the order the table reads them.
async fn link_ids(
    pool: &PgPool,
    table: &str,
    fk: &str,
    column: &str,
    rules: &[Uuid],
) -> Result<HashMap<String, Vec<String>>, DomainError> {
    if rules.is_empty() {
        return Ok(HashMap::new());
    }
    let pairs: Vec<(String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{fk}"::text, "{column}"::text FROM "{table}"
           WHERE "{fk}" = ANY($1) AND "{column}" IS NOT NULL
           ORDER BY "{column}" ASC"#
    )))
    .bind(rules)
    .fetch_all(pool)
    .await
    .map_err(failed("the rules"))?;
    let mut by_rule: HashMap<String, Vec<String>> = HashMap::new();
    for (rule, id) in pairs {
        let ids = by_rule.entry(rule).or_default();
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(by_rule)
}

/// The project's enabled rules of an engine for incidents or alerts, with what matching and
/// applying them reads (`getEnabledRules`, `readEnabledRules`), in the order the engine reads
/// them.
pub async fn read_enabled_rules(
    pool: &PgPool,
    project: Uuid,
    kind: RecordKind,
    engine: RuleEngine,
) -> Result<Vec<RecordRule>, DomainError> {
    let kind_word = kind.as_str();
    let lower = match kind {
        RecordKind::Incident => "incident",
        RecordKind::Alert => "alert",
    };
    let table = format!("{kind_word}{}Rule", engine.table_word());
    let fk = format!("{lower}{}RuleId", engine.table_word());
    let inherit_prefix = match engine {
        RuleEngine::Label => Some("inheritLabelsFrom"),
        RuleEngine::Owner => Some("inheritOwnersFrom"),
        _ => None,
    };
    let extra: String = match inherit_prefix {
        Some(prefix) => InheritSource::ALL
            .iter()
            .map(|source| format!(r#", "{prefix}{}""#, source.column_suffix()))
            .collect(),
        None => String::new(),
    };
    let engine_columns = match engine {
        RuleEngine::Owner => r#", "notifyOwners""#,
        RuleEngine::Grouping if kind == RecordKind::Alert => {
            r#", "monitorType", "episodeTitleTemplate", "episodeDescriptionTemplate""#
        }
        RuleEngine::Grouping => r#", "episodeTitleTemplate", "episodeDescriptionTemplate""#,
        RuleEngine::AlertIncident => r#", "incidentSeverityId"::text AS "incidentSeverityId""#,
        _ => "",
    };
    let order_by = engine.order_by();
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id"::text AS "id", "name", "criteria",
                  "{lower}TitlePattern" AS "titlePattern",
                  "{lower}DescriptionPattern" AS "descriptionPattern",
                  "monitorNamePattern", "monitorDescriptionPattern"{extra}{engine_columns}
           FROM "{table}"
           WHERE "projectId" = $1 AND "isEnabled" = true AND "deletedAt" IS NULL
           ORDER BY {order_by}
           LIMIT $2"#
    )))
    .bind(project)
    .bind(MAX_RULES_EVALUATED_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the rules"))?;
    let text = |row: &sqlx::postgres::PgRow, column: &str| {
        row.try_get::<Option<String>, _>(column).ok().flatten()
    };
    let ids: Vec<Uuid> = rows
        .iter()
        .filter_map(|row| text(row, "id"))
        .filter_map(|id| Uuid::parse_str(&id).ok())
        .collect();
    let links = |suffix: &str, column: &str| {
        let table = format!("{table}{suffix}");
        let fk = fk.clone();
        let column = column.to_string();
        let ids = ids.clone();
        async move { link_ids(pool, &table, &fk, &column, &ids).await }
    };
    let monitors = links("Monitor", "monitorId").await?;
    let severities = links(
        &format!("{kind_word}Severity"),
        &format!("{lower}SeverityId"),
    )
    .await?;
    let labels = links(&format!("{kind_word}Label"), "labelId").await?;
    let monitor_labels = links("MonitorLabel", "labelId").await?;
    let empty = HashMap::new;
    let policies = match engine {
        RuleEngine::OnCall | RuleEngine::Grouping => {
            links("OnCallDutyPolicy", "onCallDutyPolicyId").await?
        }
        _ => empty(),
    };
    let episode_labels = match engine {
        RuleEngine::Grouping => links("EpisodeLabel", "labelId").await?,
        _ => empty(),
    };
    let labels_to_add = match engine {
        RuleEngine::Label => links("LabelToAdd", "labelId").await?,
        _ => empty(),
    };
    let (owner_users, owner_teams, creator_teams) = match engine {
        RuleEngine::Owner => (
            links("OwnerUser", "userId").await?,
            links("OwnerTeam", "teamId").await?,
            links("CreatorTeam", "teamId").await?,
        ),
        _ => (empty(), empty(), empty()),
    };
    Ok(rows
        .iter()
        .filter_map(|row| {
            let id = text(row, "id")?;
            let of = |map: &HashMap<String, Vec<String>>| map.get(&id).cloned().unwrap_or_default();
            let inherits_from = match inherit_prefix {
                Some(prefix) => InheritSource::ALL
                    .iter()
                    .copied()
                    .filter(|source| {
                        row.try_get::<Option<bool>, _>(
                            format!("{prefix}{}", source.column_suffix()).as_str(),
                        )
                        .ok()
                        .flatten()
                            == Some(true)
                    })
                    .collect(),
                None => Vec::new(),
            };
            Some(RecordRule {
                name: text(row, "name").unwrap_or_default(),
                criteria: row
                    .try_get::<Option<Value>, _>("criteria")
                    .ok()
                    .flatten()
                    .filter(|criteria| !criteria.is_null()),
                columns: RuleColumns {
                    monitors: of(&monitors),
                    severities: of(&severities),
                    labels: of(&labels),
                    monitor_labels: of(&monitor_labels),
                    title_pattern: text(row, "titlePattern"),
                    description_pattern: text(row, "descriptionPattern"),
                    monitor_name_pattern: text(row, "monitorNamePattern"),
                    monitor_description_pattern: text(row, "monitorDescriptionPattern"),
                    monitor_type: text(row, "monitorType"),
                },
                reads_monitor_type: engine == RuleEngine::Grouping && kind == RecordKind::Alert,
                policy_ids: of(&policies),
                labels_to_add: of(&labels_to_add),
                owner_user_ids: of(&owner_users),
                owner_team_ids: of(&owner_teams),
                creator_team_ids: of(&creator_teams),
                notify_owners: if engine == RuleEngine::Owner {
                    row.try_get::<Option<bool>, _>("notifyOwners")
                        .ok()
                        .flatten()
                } else {
                    None
                },
                inherits_from,
                episode_title_template: text(row, "episodeTitleTemplate"),
                episode_description_template: text(row, "episodeDescriptionTemplate"),
                episode_label_ids: of(&episode_labels),
                incident_severity_id: text(row, "incidentSeverityId"),
                id,
            })
        })
        .collect())
}

/// The monitor a record is opened on, as matching reads it (`MonitorRuleCriteriaCache`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuleMonitor {
    pub id: String,
    pub name: String,
    pub description: String,
    pub monitor_type: String,
    pub label_ids: Vec<String>,
}

/// An incident or alert held in memory, as its on-call rules are matched on it.
#[derive(Debug, Clone, Copy)]
pub struct DraftRecord<'a> {
    /// An incident or an alert.
    pub kind: RecordKind,
    pub title: &'a str,
    pub description: &'a str,
    pub severity_id: &'a str,
    /// Its labels, by id.
    pub label_ids: &'a [String],
    /// The monitor it is opened on.
    pub monitor: &'a RuleMonitor,
    /// Who will own an alert, people and teams alike, by id, when its on-call rules are matched:
    /// what an Alert Owner condition reads. No other rules ask it (`recordFields`).
    pub owner_ids: Option<&'a [String]>,
}

/// Whether `value` matches `pattern` as a rule's regular expression (`testRegex`): one that
/// cannot run matches nothing.
fn test(pattern: &str, value: &str) -> bool {
    !value.is_empty() && test_regex(pattern, value).unwrap_or(false)
}

/// A pattern a rule sets: one empty is no criterion (`if (rule.monitorNamePattern)`).
fn set(pattern: &Option<String>) -> Option<&str> {
    pattern.as_deref().filter(|pattern| !pattern.is_empty())
}

fn any_of(rule: &[String], record: &[String]) -> bool {
    rule.iter().any(|id| record.contains(id))
}

/// Whether a rule's columns match the record (`doesIncidentMatchLegacyRule`,
/// `doesAlertMatchLegacyRule`).
pub fn matches_columns(columns: &RuleColumns, record: &DraftRecord<'_>) -> bool {
    if !columns.monitors.is_empty() && !columns.monitors.contains(&record.monitor.id) {
        return false;
    }
    if !columns.severities.is_empty()
        && (record.severity_id.is_empty()
            || !columns.severities.iter().any(|id| id == record.severity_id))
    {
        return false;
    }
    if !columns.labels.is_empty() && !any_of(&columns.labels, record.label_ids) {
        return false;
    }
    let monitor_type = wanted_monitor_type(columns.monitor_type.as_deref());
    let has_monitor_criteria = !columns.monitor_labels.is_empty()
        || set(&columns.monitor_name_pattern).is_some()
        || set(&columns.monitor_description_pattern).is_some()
        || monitor_type.is_some();
    if has_monitor_criteria {
        let monitor = record.monitor;
        if monitor.id.is_empty() {
            return false;
        }
        // An alert grouping rule's monitor type, as its engine compares it.
        if monitor_type.is_some_and(|wanted| !is_of_monitor_type(&monitor.monitor_type, wanted)) {
            return false;
        }
        if !columns.monitor_labels.is_empty()
            && !any_of(&columns.monitor_labels, &monitor.label_ids)
        {
            return false;
        }
        if let Some(pattern) = set(&columns.monitor_name_pattern) {
            if !test(pattern, &monitor.name) {
                return false;
            }
        }
        if let Some(pattern) = set(&columns.monitor_description_pattern) {
            if !test(pattern, &monitor.description) {
                return false;
            }
        }
    }
    if let Some(pattern) = set(&columns.title_pattern) {
        if !test(pattern, record.title) {
            return false;
        }
    }
    if let Some(pattern) = set(&columns.description_pattern) {
        if !test(pattern, record.description) {
            return false;
        }
    }
    true
}

/// A legacy rule with one column set, as a condition asks it (`cloneRuleForFilter`).
enum Column {
    Ids(fn(&mut RuleColumns) -> &mut Vec<String>),
    Pattern(fn(&mut RuleColumns) -> &mut Option<String>),
}

/// The column a condition on `field` names, for a rule of `kind` (`legacyFields`). One on the
/// monitor's type is no column's: its engine asks it itself ([`monitor_type_condition`]).
fn column_of(kind: RecordKind, field: &str) -> Option<Column> {
    let (severities, labels, title, description) = match kind {
        RecordKind::Incident => (
            "incidentSeverities",
            "incidentLabels",
            "incidentTitlePattern",
            "incidentDescriptionPattern",
        ),
        RecordKind::Alert => (
            "alertSeverities",
            "alertLabels",
            "alertTitlePattern",
            "alertDescriptionPattern",
        ),
    };
    Some(match field {
        "monitors" => Column::Ids(|c| &mut c.monitors),
        "monitorLabels" => Column::Ids(|c| &mut c.monitor_labels),
        "monitorNamePattern" => Column::Pattern(|c| &mut c.monitor_name_pattern),
        "monitorDescriptionPattern" => Column::Pattern(|c| &mut c.monitor_description_pattern),
        f if f == severities => Column::Ids(|c| &mut c.severities),
        f if f == labels => Column::Ids(|c| &mut c.labels),
        f if f == title => Column::Pattern(|c| &mut c.title_pattern),
        f if f == description => Column::Pattern(|c| &mut c.description_pattern),
        _ => return None,
    })
}

/// The ids an Alert Owner condition picks, as the database writes them (`getPickedOwnerIds`).
fn picked_owner_ids(value: &Value) -> Vec<String> {
    let values: Vec<&Value> = match value {
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    values
        .into_iter()
        .map(|value| match value {
            Value::Null => String::new(),
            Value::String(text) => text.trim().to_lowercase(),
            other => other.to_string().trim().to_lowercase(),
        })
        .filter(|id| !id.is_empty())
        .collect()
}

/// Whether the record's owners meet an Alert Owner condition (`matchesRuleCriteriaOwnerFilter`).
pub fn matches_owner_condition(operator: &str, value: &Value, owner_ids: &[String]) -> bool {
    let picked = picked_owner_ids(value);
    if picked.is_empty() {
        return false;
    }
    let owners: Vec<String> = owner_ids
        .iter()
        .map(|id| id.trim().to_lowercase())
        .collect();
    let is_owner = |id: &String| owners.contains(id);
    match operator {
        "HasAnyOf" => picked.iter().any(is_owner),
        "HasNoneOf" => !picked.iter().any(is_owner),
        "HasAllOf" => picked.iter().all(is_owner),
        _ => false,
    }
}

/// A condition's operator and value, as the engines read them.
fn operator_and_value(filter: &Value) -> (&str, &Value) {
    (
        filter
            .get("operator")
            .and_then(Value::as_str)
            .unwrap_or_default(),
        filter.get("value").unwrap_or(&Value::Null),
    )
}

/// A condition on the monitor's type of a rule whose engine reads it - an alert grouping rule's
/// (`legacyFields`) - which is asked as the engine asks it: of the type of the monitor the record
/// is opened on, as a text ([`monitor_types_meet`]).
fn monitor_type_condition<'v>(
    rule: &RecordRule,
    filter: &'v Value,
) -> Option<(&'v str, &'v Value)> {
    let names_type = filter.get("field").and_then(Value::as_str) == Some("monitorType");
    (rule.reads_monitor_type && names_type).then(|| operator_and_value(filter))
}

/// Whether one condition holds of the record (`matchesLegacyFilter`): one on what the record
/// holds that no column does - who owns an alert - asked of the record; one on a column the
/// rules do not have never holds; a list asked by a rule with its values, all of them or each
/// alone; a text by a rule with the pattern it stands for, turned round for a negated one.
fn condition_holds(kind: RecordKind, filter: &Value, record: &DraftRecord<'_>) -> bool {
    let field = filter
        .get("field")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let (operator, value) = operator_and_value(filter);
    if let (RecordKind::Alert, "alertOwners", Some(owner_ids)) = (kind, field, record.owner_ids) {
        return matches_owner_condition(operator, value, owner_ids);
    }
    let Some(column) = column_of(kind, field) else {
        return false;
    };
    // A list set on a text column is no pattern a text matches.
    let with_ids = |ids: Vec<String>| match &column {
        Column::Ids(get) => {
            let mut columns = RuleColumns::default();
            *get(&mut columns) = ids;
            matches_columns(&columns, record)
        }
        Column::Pattern(_) => false,
    };
    if matches!(operator, "HasAnyOf" | "HasAllOf" | "HasNoneOf") {
        let values: Vec<String> = value
            .as_array()
            .into_iter()
            .flatten()
            .map(|id| {
                id.as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| id.to_string())
            })
            .collect();
        return match operator {
            "HasAnyOf" => !values.is_empty() && with_ids(values),
            "HasAllOf" => values.into_iter().all(|id| with_ids(vec![id])),
            _ => !values.into_iter().any(|id| with_ids(vec![id])),
        };
    }
    let Some((pattern, negated)) = text_pattern(operator, value) else {
        return false;
    };
    let Column::Pattern(get) = column else {
        // A text asked of a list column: the list is the pattern itself, which no id is.
        return false;
    };
    let mut columns = RuleColumns::default();
    *get(&mut columns) = Some(pattern);
    matches_columns(&columns, record) != negated
}

/// Whether a rule matches the record (`doesIncidentMatchRule`, `doesAlertMatchRule`): by its
/// conditions when it has any - valid ones, all or any of them as it says, every record when
/// they are an empty list - else by its columns. A condition on the monitor's type is asked of
/// the database's patterns as the grouping engine asks it, so `pool`.
pub async fn rule_matches(
    pool: &PgPool,
    rule: &RecordRule,
    record: &DraftRecord<'_>,
) -> Result<bool, DomainError> {
    let Some(criteria) = rule.criteria.as_ref() else {
        return Ok(matches_columns(&rule.columns, record));
    };
    if validation_error(criteria).is_some() {
        return Ok(false);
    }
    let filters = criteria
        .get("filters")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    if filters.is_empty() {
        return Ok(true);
    }
    let all = criteria.get("filterCondition").and_then(Value::as_str) == Some("All");
    for filter in filters {
        let holds = match monitor_type_condition(rule, filter) {
            Some((operator, value)) => {
                let monitor_types: Vec<&str> = if record.monitor.id.is_empty() {
                    Vec::new()
                } else {
                    vec![record.monitor.monitor_type.as_str()]
                };
                monitor_types_meet(pool, operator, &monitor_types, value).await?
            }
            None => condition_holds(record.kind, filter, record),
        };
        // One that fails "all of them", or holds for "any of them", decides.
        if holds != all {
            return Ok(holds);
        }
    }
    Ok(all)
}

/// The rules of `rules` that match the record, in the order they were read.
async fn matching<'a>(
    pool: &PgPool,
    rules: impl Iterator<Item = &'a RecordRule>,
    record: &DraftRecord<'_>,
) -> Result<Vec<&'a RecordRule>, DomainError> {
    let mut matched = Vec::new();
    for rule in rules {
        if rule_matches(pool, rule, record).await? {
            matched.push(rule);
        }
    }
    Ok(matched)
}

/// The on-call rules that match the record and page a policy, in the order they were read
/// (`getMatchingRules`).
pub async fn matching_on_call_rules<'a>(
    pool: &PgPool,
    rules: &'a [RecordRule],
    record: &DraftRecord<'_>,
) -> Result<Vec<&'a RecordRule>, DomainError> {
    let paging = rules.iter().filter(|rule| !rule.policy_ids.is_empty());
    matching(pool, paging, record).await
}

/// The first rule that matches the record, in the order they were read: the one that groups
/// it (`findMatchingRule`) or declares an incident from it (`findFirstMatchingRule`).
pub async fn first_matching_rule<'a>(
    pool: &PgPool,
    rules: &'a [RecordRule],
    record: &DraftRecord<'_>,
) -> Result<Option<&'a RecordRule>, DomainError> {
    for rule in rules {
        if rule_matches(pool, rule, record).await? {
            return Ok(Some(rule));
        }
    }
    Ok(None)
}

/// The rules that match the record, in the order they were read (`planRules`).
pub async fn matching_rules<'a>(
    pool: &PgPool,
    rules: &'a [RecordRule],
    record: &DraftRecord<'_>,
) -> Result<Vec<&'a RecordRule>, DomainError> {
    matching(pool, rules.iter(), record).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A pool no test connects to: only a pattern on the monitor's type asks the database.
    fn pool() -> Result<PgPool, sqlx::Error> {
        PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none")
    }

    fn monitor() -> RuleMonitor {
        RuleMonitor {
            id: "m1".to_string(),
            name: "Checkout API".to_string(),
            description: "Payments".to_string(),
            monitor_type: "API".to_string(),
            label_ids: vec!["prod".to_string()],
        }
    }

    fn rule(criteria: Option<Value>, columns: RuleColumns) -> RecordRule {
        RecordRule {
            id: "r".to_string(),
            name: "Rule".to_string(),
            criteria,
            columns,
            policy_ids: vec!["p".to_string()],
            ..RecordRule::default()
        }
    }

    fn criteria(condition: &str, filters: Value) -> Value {
        json!({ "schemaVersion": 1, "filterCondition": condition, "filters": filters })
    }

    fn incident<'a>(monitor: &'a RuleMonitor, labels: &'a [String]) -> DraftRecord<'a> {
        DraftRecord {
            kind: RecordKind::Incident,
            title: "Checkout API is offline",
            description: "",
            severity_id: "critical",
            label_ids: labels,
            monitor,
            owner_ids: None,
        }
    }

    #[tokio::test]
    async fn a_rule_without_conditions_matches_by_its_columns() -> TestResult {
        let pool = pool()?;
        let monitor = monitor();
        let labels = ["db".to_string()];
        let record = incident(&monitor, &labels);
        assert!(rule_matches(&pool, &rule(None, RuleColumns::default()), &record).await?);
        let columns = async |f: fn(&mut RuleColumns)| {
            let mut columns = RuleColumns::default();
            f(&mut columns);
            rule_matches(&pool, &rule(None, columns), &record).await
        };
        assert!(columns(|c| c.severities = vec!["critical".to_string()]).await?);
        assert!(!columns(|c| c.severities = vec!["minor".to_string()]).await?);
        assert!(columns(|c| c.labels = vec!["db".to_string(), "web".to_string()]).await?);
        assert!(!columns(|c| c.labels = vec!["web".to_string()]).await?);
        assert!(columns(|c| c.monitors = vec!["m1".to_string()]).await?);
        assert!(!columns(|c| c.monitors = vec!["m2".to_string()]).await?);
        assert!(columns(|c| c.monitor_labels = vec!["prod".to_string()]).await?);
        assert!(columns(|c| c.title_pattern = Some("^checkout".to_string())).await?);
        assert!(!columns(|c| c.title_pattern = Some("^payments".to_string())).await?);
        assert!(
            columns(|c| c.title_pattern = Some(String::new())).await?,
            "an empty pattern is none"
        );
        assert!(columns(|c| c.monitor_name_pattern = Some("api$".to_string())).await?);
        // An empty description matches no pattern of one.
        assert!(!columns(|c| c.description_pattern = Some(".*".to_string())).await?);
        Ok(())
    }

    #[tokio::test]
    async fn conditions_are_asked_of_their_column_all_or_any_of_them() -> TestResult {
        let pool = pool()?;
        let monitor = monitor();
        let labels = ["db".to_string()];
        let record = incident(&monitor, &labels);
        let by = async |condition: &str, filters: Value| {
            let rule = rule(Some(criteria(condition, filters)), RuleColumns::default());
            rule_matches(&pool, &rule, &record).await
        };
        let title = |operator: &str, value: &str| json!({ "field": "incidentTitlePattern", "operator": operator, "value": value });
        assert!(by("All", json!([title("Contains", "OFFLINE")])).await?);
        assert!(!by("All", json!([title("DoesNotContain", "offline")])).await?);
        assert!(by("All", json!([title("StartsWith", "checkout")])).await?);
        assert!(by("All", json!([title("EndsWith", "offline")])).await?);
        assert!(!by("All", json!([title("Equals", "checkout")])).await?);
        assert!(by("All", json!([title("NotEquals", "checkout")])).await?);
        assert!(by("All", json!([title("MatchesPattern", "*API*")])).await?);
        let severity = |operator: &str, values: Value| json!({ "field": "incidentSeverities", "operator": operator, "value": values });
        assert!(
            by(
                "All",
                json!([severity("HasAnyOf", json!(["minor", "critical"]))])
            )
            .await?
        );
        assert!(
            !by(
                "All",
                json!([severity("HasAllOf", json!(["minor", "critical"]))])
            )
            .await?
        );
        assert!(by("All", json!([severity("HasNoneOf", json!(["minor"]))])).await?);
        // All of them, or any.
        let both = json!([
            title("Contains", "offline"),
            severity("HasAnyOf", json!(["minor"]))
        ]);
        assert!(!by("All", both.clone()).await?);
        assert!(by("Any", both).await?);
        // A condition on a column incident rules do not have never holds.
        assert!(
            !by(
                "All",
                json!([{ "field": "alertOwners", "operator": "HasAnyOf", "value": ["ana"] }])
            )
            .await?
        );
        // An empty list of conditions matches every incident; invalid conditions match none.
        assert!(by("All", json!([])).await?);
        let invalid = rule(
            Some(json!({ "filterCondition": "All", "filters": [] })),
            RuleColumns::default(),
        );
        assert!(!rule_matches(&pool, &invalid, &record).await?);
        Ok(())
    }

    #[tokio::test]
    async fn an_alert_owner_condition_is_asked_of_who_will_own_the_alert() -> TestResult {
        let pool = pool()?;
        let monitor = monitor();
        let owners = ["ANA".to_string(), "team-1".to_string()];
        let record = DraftRecord {
            kind: RecordKind::Alert,
            owner_ids: Some(&owners),
            ..incident(&monitor, &[])
        };
        let owned_by = |operator: &str, values: Value| {
            rule(
                Some(criteria(
                    "All",
                    json!([{ "field": "alertOwners", "operator": operator, "value": values }]),
                )),
                RuleColumns::default(),
            )
        };
        let owned = async |operator: &str, values: Value| {
            rule_matches(&pool, &owned_by(operator, values), &record).await
        };
        assert!(owned("HasAnyOf", json!(["ana", "bob"])).await?);
        assert!(!owned("HasAllOf", json!(["ana", "bob"])).await?);
        assert!(owned("HasAllOf", json!(["ana", "TEAM-1"])).await?);
        assert!(owned("HasNoneOf", json!(["bob"])).await?);
        assert!(!owned("HasNoneOf", json!(["ana"])).await?);
        // Only an alert's on-call rules ask who owns it.
        let unasked = DraftRecord {
            owner_ids: None,
            ..record
        };
        let none_of_bob = owned_by("HasNoneOf", json!(["bob"]));
        assert!(!rule_matches(&pool, &none_of_bob, &unasked).await?);
        Ok(())
    }

    #[tokio::test]
    async fn an_alert_grouping_rule_asks_the_monitor_s_type_as_its_engine_compares_it() -> TestResult
    {
        let pool = pool()?;
        let monitor = monitor();
        let record = DraftRecord {
            kind: RecordKind::Alert,
            ..incident(&monitor, &[])
        };
        let grouping = |criteria: Option<Value>, monitor_type: Option<&str>| RecordRule {
            reads_monitor_type: true,
            columns: RuleColumns {
                monitor_type: monitor_type.map(str::to_string),
                ..RuleColumns::default()
            },
            ..rule(criteria, RuleColumns::default())
        };
        // Its column names the type in any case, trimmed; a blank one names none.
        let by_column = async |monitor_type: &str| {
            rule_matches(&pool, &grouping(None, Some(monitor_type)), &record).await
        };
        assert!(by_column("API").await?);
        assert!(by_column("api").await?);
        assert!(by_column(" API ").await?);
        assert!(by_column("  ").await?);
        assert!(!by_column("Website").await?);
        // A condition on it holds as the engine's does, the type taken as a text in any case:
        // "is API" holds of an API monitor, as it never did in Node (#15374).
        let condition = |operator: &str, value: &str| {
            Some(criteria(
                "All",
                json!([{ "field": "monitorType", "operator": operator, "value": value }]),
            ))
        };
        let by_condition = async |operator: &str, value: &str| {
            rule_matches(&pool, &grouping(condition(operator, value), None), &record).await
        };
        assert!(by_condition("Equals", "API").await?);
        assert!(by_condition("Equals", "api").await?);
        assert!(!by_condition("Equals", "Website").await?);
        assert!(!by_condition("NotEquals", "API").await?);
        assert!(by_condition("NotEquals", "Website").await?);
        assert!(by_condition("Contains", "p").await?);
        assert!(!by_condition("DoesNotContain", "p").await?);
        assert!(by_condition("StartsWith", "a").await?);
        assert!(by_condition("EndsWith", "I").await?);
        // A record with no monitor has no type to hold: only a negated condition does.
        let no_monitor = RuleMonitor::default();
        let unmonitored = DraftRecord {
            monitor: &no_monitor,
            ..record
        };
        let is_api = grouping(condition("Equals", "API"), None);
        assert!(!rule_matches(&pool, &is_api, &unmonitored).await?);
        let is_not_api = grouping(condition("NotEquals", "API"), None);
        assert!(rule_matches(&pool, &is_not_api, &unmonitored).await?);
        // Any other engine has no such column.
        let other = RecordRule {
            reads_monitor_type: false,
            ..grouping(condition("Equals", "API"), None)
        };
        assert!(!rule_matches(&pool, &other, &record).await?);
        // The first rule that matches is the one that groups it.
        let rules = [
            grouping(None, Some("Website")),
            RecordRule {
                id: "second".to_string(),
                ..grouping(condition("Equals", "api"), None)
            },
            RecordRule {
                id: "third".to_string(),
                ..grouping(None, None)
            },
        ];
        let first = first_matching_rule(&pool, &rules, &record).await?;
        assert_eq!(first.map(|rule| rule.id.as_str()), Some("second"));
        Ok(())
    }

    #[tokio::test]
    async fn only_a_rule_that_pages_a_policy_is_matched() -> TestResult {
        let pool = pool()?;
        let monitor = monitor();
        let record = incident(&monitor, &[]);
        let silent = RecordRule {
            policy_ids: Vec::new(),
            ..rule(None, RuleColumns::default())
        };
        let paging = rule(None, RuleColumns::default());
        let rules = [silent, paging.clone()];
        assert_eq!(
            matching_on_call_rules(&pool, &rules, &record).await?,
            vec![&paging]
        );
        assert_eq!(
            matching_rules(&pool, &rules, &record).await?.len(),
            2,
            "other engines match any rule"
        );
        Ok(())
    }
}
