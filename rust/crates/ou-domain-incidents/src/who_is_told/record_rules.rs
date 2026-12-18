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

use super::model::RecordKind;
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
}

impl RuleEngine {
    fn table_word(self) -> &'static str {
        match self {
            Self::OnCall => "OnCall",
            Self::Privacy => "Privacy",
            Self::Label => "Label",
            Self::Owner => "Owner",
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
/// applying them reads (`getEnabledRules`, `readEnabledRules`), in the order they were made.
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
    let notify = if engine == RuleEngine::Owner {
        r#", "notifyOwners""#
    } else {
        ""
    };
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id"::text AS "id", "name", "criteria",
                  "{lower}TitlePattern" AS "titlePattern",
                  "{lower}DescriptionPattern" AS "descriptionPattern",
                  "monitorNamePattern", "monitorDescriptionPattern"{extra}{notify}
           FROM "{table}"
           WHERE "projectId" = $1 AND "isEnabled" = true AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC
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
        RuleEngine::OnCall => links("OnCallDutyPolicy", "onCallDutyPolicyId").await?,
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
                },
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
    let has_monitor_criteria = !columns.monitor_labels.is_empty()
        || set(&columns.monitor_name_pattern).is_some()
        || set(&columns.monitor_description_pattern).is_some();
    if has_monitor_criteria {
        let monitor = record.monitor;
        if monitor.id.is_empty() {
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

/// The column a condition on `field` names, for a rule of `kind` (`legacyFields`).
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

/// Whether one condition holds of the record (`matchesLegacyFilter`): one on what the record
/// holds that no column does - who owns an alert - asked of the record; one on a column the
/// rules do not have never holds; a list asked by a rule with its values, all of them or each
/// alone; a text by a rule with the pattern it stands for, turned round for a negated one.
fn condition_holds(kind: RecordKind, filter: &Value, record: &DraftRecord<'_>) -> bool {
    let part = |name: &str| filter.get(name).and_then(Value::as_str).unwrap_or_default();
    let (field, operator) = (part("field"), part("operator"));
    let value = filter.get("value").unwrap_or(&Value::Null);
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
/// they are an empty list - else by its columns.
pub fn rule_matches(rule: &RecordRule, record: &DraftRecord<'_>) -> bool {
    let Some(criteria) = rule.criteria.as_ref() else {
        return matches_columns(&rule.columns, record);
    };
    if validation_error(criteria).is_some() {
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
    let holds = |filter: &Value| condition_holds(record.kind, filter, record);
    if criteria.get("filterCondition").and_then(Value::as_str) == Some("All") {
        filters.iter().all(holds)
    } else {
        filters.iter().any(holds)
    }
}

/// The on-call rules that match the record and page a policy, in the order they were read
/// (`getMatchingRules`).
pub fn matching_on_call_rules<'a>(
    rules: &'a [RecordRule],
    record: &DraftRecord<'_>,
) -> Vec<&'a RecordRule> {
    rules
        .iter()
        .filter(|rule| !rule.policy_ids.is_empty())
        .filter(|rule| rule_matches(rule, record))
        .collect()
}

/// The rules that match the record, in the order they were read (`planRules`).
pub fn matching_rules<'a>(
    rules: &'a [RecordRule],
    record: &DraftRecord<'_>,
) -> Vec<&'a RecordRule> {
    rules
        .iter()
        .filter(|rule| rule_matches(rule, record))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn monitor() -> RuleMonitor {
        RuleMonitor {
            id: "m1".to_string(),
            name: "Checkout API".to_string(),
            description: "Payments".to_string(),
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

    #[test]
    fn a_rule_without_conditions_matches_by_its_columns() {
        let monitor = monitor();
        let labels = ["db".to_string()];
        let record = incident(&monitor, &labels);
        assert!(rule_matches(&rule(None, RuleColumns::default()), &record));
        let columns = |f: fn(&mut RuleColumns)| {
            let mut columns = RuleColumns::default();
            f(&mut columns);
            rule_matches(&rule(None, columns), &record)
        };
        assert!(columns(|c| c.severities = vec!["critical".to_string()]));
        assert!(!columns(|c| c.severities = vec!["minor".to_string()]));
        assert!(columns(
            |c| c.labels = vec!["db".to_string(), "web".to_string()]
        ));
        assert!(!columns(|c| c.labels = vec!["web".to_string()]));
        assert!(columns(|c| c.monitors = vec!["m1".to_string()]));
        assert!(!columns(|c| c.monitors = vec!["m2".to_string()]));
        assert!(columns(|c| c.monitor_labels = vec!["prod".to_string()]));
        assert!(columns(|c| c.title_pattern = Some("^checkout".to_string())));
        assert!(!columns(|c| c.title_pattern = Some("^payments".to_string())));
        assert!(
            columns(|c| c.title_pattern = Some(String::new())),
            "an empty pattern is none"
        );
        assert!(columns(
            |c| c.monitor_name_pattern = Some("api$".to_string())
        ));
        // An empty description matches no pattern of one.
        assert!(!columns(|c| c.description_pattern = Some(".*".to_string())));
    }

    #[test]
    fn conditions_are_asked_of_their_column_all_or_any_of_them() {
        let monitor = monitor();
        let labels = ["db".to_string()];
        let record = incident(&monitor, &labels);
        let by = |condition: &str, filters: Value| {
            rule_matches(
                &rule(Some(criteria(condition, filters)), RuleColumns::default()),
                &record,
            )
        };
        let title = |operator: &str, value: &str| json!({ "field": "incidentTitlePattern", "operator": operator, "value": value });
        assert!(by("All", json!([title("Contains", "OFFLINE")])));
        assert!(!by("All", json!([title("DoesNotContain", "offline")])));
        assert!(by("All", json!([title("StartsWith", "checkout")])));
        assert!(by("All", json!([title("EndsWith", "offline")])));
        assert!(!by("All", json!([title("Equals", "checkout")])));
        assert!(by("All", json!([title("NotEquals", "checkout")])));
        assert!(by("All", json!([title("MatchesPattern", "*API*")])));
        let severity = |operator: &str, values: Value| json!({ "field": "incidentSeverities", "operator": operator, "value": values });
        assert!(by(
            "All",
            json!([severity("HasAnyOf", json!(["minor", "critical"]))])
        ));
        assert!(!by(
            "All",
            json!([severity("HasAllOf", json!(["minor", "critical"]))])
        ));
        assert!(by("All", json!([severity("HasNoneOf", json!(["minor"]))])));
        // All of them, or any.
        let both = json!([
            title("Contains", "offline"),
            severity("HasAnyOf", json!(["minor"]))
        ]);
        assert!(!by("All", both.clone()));
        assert!(by("Any", both));
        // A condition on a column incident rules do not have never holds.
        assert!(!by(
            "All",
            json!([{ "field": "alertOwners", "operator": "HasAnyOf", "value": ["ana"] }])
        ));
        // An empty list of conditions matches every incident; invalid conditions match none.
        assert!(by("All", json!([])));
        assert!(!rule_matches(
            &rule(
                Some(json!({ "filterCondition": "All", "filters": [] })),
                RuleColumns::default()
            ),
            &record
        ));
    }

    #[test]
    fn an_alert_owner_condition_is_asked_of_who_will_own_the_alert() {
        let monitor = monitor();
        let owners = ["ANA".to_string(), "team-1".to_string()];
        let record = DraftRecord {
            kind: RecordKind::Alert,
            owner_ids: Some(&owners),
            ..incident(&monitor, &[])
        };
        let owned = |operator: &str, values: Value| {
            rule_matches(
                &rule(
                    Some(criteria(
                        "All",
                        json!([{ "field": "alertOwners", "operator": operator, "value": values }]),
                    )),
                    RuleColumns::default(),
                ),
                &record,
            )
        };
        assert!(owned("HasAnyOf", json!(["ana", "bob"])));
        assert!(!owned("HasAllOf", json!(["ana", "bob"])));
        assert!(owned("HasAllOf", json!(["ana", "TEAM-1"])));
        assert!(owned("HasNoneOf", json!(["bob"])));
        assert!(!owned("HasNoneOf", json!(["ana"])));
        // Only an alert's on-call rules ask who owns it.
        let unasked = DraftRecord {
            owner_ids: None,
            ..record
        };
        assert!(!rule_matches(
            &rule(
                Some(criteria(
                    "All",
                    json!([{ "field": "alertOwners", "operator": "HasNoneOf", "value": ["bob"] }]),
                )),
                RuleColumns::default(),
            ),
            &unasked,
        ));
    }

    #[test]
    fn only_a_rule_that_pages_a_policy_is_matched() {
        let monitor = monitor();
        let record = incident(&monitor, &[]);
        let silent = RecordRule {
            policy_ids: Vec::new(),
            ..rule(None, RuleColumns::default())
        };
        let paging = rule(None, RuleColumns::default());
        let rules = [silent, paging.clone()];
        assert_eq!(matching_on_call_rules(&rules, &record), vec![&paging]);
        assert_eq!(
            matching_rules(&rules, &record).len(),
            2,
            "other engines match any rule"
        );
    }
}
