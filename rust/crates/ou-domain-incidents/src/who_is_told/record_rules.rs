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

use super::model::{RecordKind, Rule};
use crate::grouping::GROUPING_RULE_ORDER;
use crate::rules::{
    all, any, columns_match, is_of_monitor_type, set_pattern, texts_meet, wanted_monitor_type,
};
use crate::state::DomainError;
use ou_model_hooks::rule_criteria::validation_error;
use ou_model_hooks::rule_evaluation::RuleEvaluation;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use uuid::Uuid;

/// How many rules of a kind are read for a project (`MAX_RULES_EVALUATED_PER_PROJECT`).
const MAX_RULES_EVALUATED_PER_PROJECT: i64 = 10_000;

/// What a condition of an alert's on-call rule that asks who owns the alert names.
const ALERT_OWNERS_FIELD: &str = "alertOwners";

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
            Self::Grouping => GROUPING_RULE_ORDER,
            Self::AlertIncident => r#""order" ASC, "createdAt" ASC, "_id" ASC"#,
            _ => r#""createdAt" DESC, "_id" ASC"#,
        }
    }

    /// Whether its rules for incidents or alerts match on the monitor's type (`legacyFields`): the
    /// ones that label either, own them and make them private, and the ones that group alerts.
    fn reads_monitor_type(self, kind: RecordKind) -> bool {
        match self {
            Self::Label | Self::Owner | Self::Privacy => true,
            Self::Grouping => kind == RecordKind::Alert,
            Self::OnCall | Self::AlertIncident => false,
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
    /// The type of monitor it is for, where its engine reads one
    /// ([`RecordRule::reads_monitor_type`]).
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
    /// A grouping rule's episode: its title and description templates, its labels, and the people
    /// and teams that own it; the policies it pages are its `policy_ids`.
    pub episode_title_template: Option<String>,
    pub episode_description_template: Option<String>,
    pub episode_label_ids: Vec<String>,
    pub episode_owner_user_ids: Vec<String>,
    pub episode_owner_team_ids: Vec<String>,
    /// How many ongoing records that match a grouping rule it waits for before it opens an
    /// episode; one or less is no wait.
    pub records_to_open_episode: i64,
    /// Whether an alert grouping rule notifies on its episodes instead of each alert in them
    /// (`suppressAlertNotifications`).
    pub notifies_on_episode_only: bool,
    /// Whether an incident grouping rule shows its episodes on status pages
    /// (`showEpisodeOnStatusPage`).
    pub shows_episode_on_status_pages: bool,
    /// An alert incident rule's incident severity.
    pub incident_severity_id: Option<String>,
    /// How many minutes an alert incident rule waits for the alert to be resolved; none, and it
    /// declares right away.
    pub declare_after_in_minutes: i64,
    /// Whether its engine matches on the monitor's type (`legacyFields`): a label, an owner or a
    /// privacy rule's, and an alert grouping rule's.
    pub reads_monitor_type: bool,
}

impl From<&RecordRule> for Rule {
    fn from(rule: &RecordRule) -> Self {
        Self {
            id: rule.id.clone(),
            name: rule.name.clone(),
        }
    }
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
        RuleEngine::Owner => r#", "monitorType", "notifyOwners""#,
        RuleEngine::Label | RuleEngine::Privacy => r#", "monitorType""#,
        RuleEngine::Grouping if kind == RecordKind::Alert => {
            r#", "monitorType", "episodeTitleTemplate", "episodeDescriptionTemplate",
               CASE WHEN "enableMinimumAlertCount" THEN "minimumAlertCount" END AS "waitsFor",
               "suppressAlertNotifications""#
        }
        RuleEngine::Grouping => {
            r#", "episodeTitleTemplate", "episodeDescriptionTemplate",
               CASE WHEN "enableMinimumIncidentCount" THEN "minimumIncidentCount" END
                 AS "waitsFor",
               "showEpisodeOnStatusPage""#
        }
        RuleEngine::AlertIncident => {
            r#", "incidentSeverityId"::text AS "incidentSeverityId",
               "declareAfterInMinutes" AS "waitsFor""#
        }
        RuleEngine::OnCall => "",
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
    // Off where it is unset, and where the engine has no such column.
    let is_on = |row: &sqlx::postgres::PgRow, column: &str| {
        row.try_get::<Option<bool>, _>(column)
            .is_ok_and(|is_on| is_on == Some(true))
    };
    let waits_for = |row: &sqlx::postgres::PgRow, of: RuleEngine| {
        (engine == of)
            .then(|| row.try_get::<Option<i32>, _>("waitsFor").ok().flatten())
            .flatten()
            .map_or(0, i64::from)
            .max(0)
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
    let (episode_labels, episode_users, episode_teams) = match engine {
        RuleEngine::Grouping => (
            links("EpisodeLabel", "labelId").await?,
            links("EpisodeOwnerUser", "userId").await?,
            links("EpisodeOwnerTeam", "teamId").await?,
        ),
        _ => (empty(), empty(), empty()),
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
                reads_monitor_type: engine.reads_monitor_type(kind),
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
                episode_owner_user_ids: of(&episode_users),
                episode_owner_team_ids: of(&episode_teams),
                records_to_open_episode: waits_for(row, RuleEngine::Grouping),
                notifies_on_episode_only: is_on(row, "suppressAlertNotifications"),
                shows_episode_on_status_pages: is_on(row, "showEpisodeOnStatusPage"),
                incident_severity_id: text(row, "incidentSeverityId"),
                declare_after_in_minutes: waits_for(row, RuleEngine::AlertIncident),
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

fn any_of(rule: &[String], record: &[String]) -> bool {
    rule.iter().any(|id| record.contains(id))
}

/// Whether a rule's columns match the record (`doesIncidentMatchLegacyRule`,
/// `doesAlertMatchLegacyRule`); `None` when a pattern without an answer leaves it open.
fn matches_columns(columns: &RuleColumns, record: &DraftRecord<'_>) -> Option<bool> {
    if !columns.monitors.is_empty() && !columns.monitors.contains(&record.monitor.id) {
        return Some(false);
    }
    if !columns.severities.is_empty()
        && (record.severity_id.is_empty()
            || !columns.severities.iter().any(|id| id == record.severity_id))
    {
        return Some(false);
    }
    if !columns.labels.is_empty() && !any_of(&columns.labels, record.label_ids) {
        return Some(false);
    }
    let monitor_type = wanted_monitor_type(columns.monitor_type.as_deref());
    let has_monitor_criteria = !columns.monitor_labels.is_empty()
        || set_pattern(columns.monitor_name_pattern.as_deref()).is_some()
        || set_pattern(columns.monitor_description_pattern.as_deref()).is_some()
        || monitor_type.is_some();
    let mut its_texts_match = Some(true);
    if has_monitor_criteria {
        let monitor = record.monitor;
        if monitor.id.is_empty() {
            return Some(false);
        }
        // The monitor type the rule is for, as its engine compares it.
        if monitor_type.is_some_and(|wanted| !is_of_monitor_type(&monitor.monitor_type, wanted)) {
            return Some(false);
        }
        if !columns.monitor_labels.is_empty()
            && !any_of(&columns.monitor_labels, &monitor.label_ids)
        {
            return Some(false);
        }
        its_texts_match = columns_match([
            (&monitor.name, columns.monitor_name_pattern.as_deref()),
            (
                &monitor.description,
                columns.monitor_description_pattern.as_deref(),
            ),
        ]);
        if its_texts_match == Some(false) {
            return Some(false);
        }
    }
    let texts_match = columns_match([
        (record.title, columns.title_pattern.as_deref()),
        (record.description, columns.description_pattern.as_deref()),
    ]);
    all([its_texts_match, texts_match])
}

/// What a condition asks: the ids of one column of a rule (`cloneRuleForFilter`), or a text of the
/// record - its monitor's only when it has one.
enum Column {
    Ids(fn(&mut RuleColumns) -> &mut Vec<String>),
    Text(for<'r> fn(&DraftRecord<'r>) -> Option<&'r str>),
}

/// A text of the monitor a record is opened on.
fn of_monitor<'r>(record: &DraftRecord<'r>, text: &'r str) -> Option<&'r str> {
    (!record.monitor.id.is_empty()).then_some(text)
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
        "monitorNamePattern" => Column::Text(|r| of_monitor(r, &r.monitor.name)),
        "monitorDescriptionPattern" => Column::Text(|r| of_monitor(r, &r.monitor.description)),
        f if f == severities => Column::Ids(|c| &mut c.severities),
        f if f == labels => Column::Ids(|c| &mut c.labels),
        f if f == title => Column::Text(|r| Some(r.title)),
        f if f == description => Column::Text(|r| Some(r.description)),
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

/// The owners of an alert that make an on-call rule match (`getOwnersMakingRuleMatch`): whom its
/// Alert Owner conditions pick, each once, as the conditions pick them. None for a rule without
/// one, or whose condition is that nobody of a list owns the alert.
pub fn owners_making_rule_match(rule: &RecordRule, owner_ids: &[String]) -> Vec<String> {
    let filters = rule
        .criteria
        .as_ref()
        .and_then(|criteria| criteria.get("filters"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut met: Vec<String> = Vec::new();
    for filter in filters {
        if filter.get("field").and_then(Value::as_str) != Some(ALERT_OWNERS_FIELD) {
            continue;
        }
        let (operator, value) = operator_and_value(filter);
        if !matches!(operator, "HasAnyOf" | "HasAllOf")
            || !matches_owner_condition(operator, value, owner_ids)
        {
            continue;
        }
        for picked in picked_owner_ids(value) {
            let is_owner = owner_ids
                .iter()
                .any(|id| id.trim().eq_ignore_ascii_case(&picked));
            if is_owner && !met.contains(&picked) {
                met.push(picked);
            }
        }
    }
    met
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

/// A condition on the monitor's type of a rule whose engine reads it
/// ([`RecordRule::reads_monitor_type`]), which is asked as the engine asks it: of the type of the
/// monitor the record is opened on, as a text ([`texts_meet`]).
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
/// alone; a text by a rule with the pattern it stands for, turned round for a negated one - `None`
/// when that gave no answer.
fn condition_holds(kind: RecordKind, filter: &Value, record: &DraftRecord<'_>) -> Option<bool> {
    let field = filter
        .get("field")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let (operator, value) = operator_and_value(filter);
    if let (RecordKind::Alert, ALERT_OWNERS_FIELD, Some(owner_ids)) =
        (kind, field, record.owner_ids)
    {
        return Some(matches_owner_condition(operator, value, owner_ids));
    }
    let Some(column) = column_of(kind, field) else {
        return Some(false);
    };
    // A list set on a text column is no pattern a text matches.
    let with_ids = |ids: Vec<String>| match &column {
        Column::Ids(get) => {
            let mut columns = RuleColumns::default();
            *get(&mut columns) = ids;
            matches_columns(&columns, record) == Some(true)
        }
        Column::Text(_) => false,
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
        return Some(match operator {
            "HasAnyOf" => !values.is_empty() && with_ids(values),
            "HasAllOf" => values.into_iter().all(|id| with_ids(vec![id])),
            _ => !values.into_iter().any(|id| with_ids(vec![id])),
        });
    }
    let Column::Text(text_of) = column else {
        // A text asked of a list column: the list is the pattern itself, which no id is.
        return Some(false);
    };
    texts_meet(operator, text_of(record).as_slice(), value)
}

/// Whether a rule matches the record (`doesIncidentMatchRule`, `doesAlertMatchRule`): by its
/// conditions when it has any - valid ones, all or any of them as it says, every record when
/// they are an empty list - else by its columns.
pub fn rule_matches(rule: &RecordRule, record: &DraftRecord<'_>) -> bool {
    ask_rule(rule, record) == Some(true)
}

/// [`rule_matches`], `None` for a rule that may match: one of its patterns gave no answer.
pub(super) fn ask_rule(rule: &RecordRule, record: &DraftRecord<'_>) -> Option<bool> {
    let Some(criteria) = rule.criteria.as_ref() else {
        return matches_columns(&rule.columns, record);
    };
    if validation_error(criteria).is_some() {
        return Some(false);
    }
    let filters = criteria
        .get("filters")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    if filters.is_empty() {
        return Some(true);
    }
    let holds = filters
        .iter()
        .map(|filter| match monitor_type_condition(rule, filter) {
            Some((operator, value)) => {
                let monitor_types: Vec<&str> = if record.monitor.id.is_empty() {
                    Vec::new()
                } else {
                    vec![record.monitor.monitor_type.as_str()]
                };
                texts_meet(operator, &monitor_types, value)
            }
            None => condition_holds(record.kind, filter, record),
        });
    if criteria.get("filterCondition").and_then(Value::as_str) == Some("All") {
        all(holds)
    } else {
        any(holds)
    }
}

/// One evaluation of rules of one kind at a record, or its episode, that nobody has opened yet. It
/// has the time that the rules have once it is opened, and leaves out the same ones.
pub(super) fn previewed(kind: RecordKind) -> RuleEvaluation<'static> {
    let rules = match kind {
        RecordKind::Incident => "a kind of incident rules, in a preview",
        RecordKind::Alert => "a kind of alert rules, in a preview",
    };
    RuleEvaluation::of(rules, None)
}

/// The on-call rules that match the record and page a policy, in the order they were read
/// (`getMatchingRules`).
pub fn matching_on_call_rules<'a>(
    rules: &'a [RecordRule],
    record: &DraftRecord<'_>,
) -> Vec<&'a RecordRule> {
    let evaluation = previewed(record.kind);
    rules
        .iter()
        .filter(|rule| !rule.policy_ids.is_empty())
        .filter(|rule| evaluation.matches(|| rule_matches(rule, record)))
        .collect()
}

/// The first rule that matches the record, in the order they were read: the one that groups
/// it (`findMatchingRule`) or declares an incident from it (`findFirstMatchingRule`).
pub fn first_matching_rule<'a>(
    rules: &'a [RecordRule],
    record: &DraftRecord<'_>,
) -> Option<&'a RecordRule> {
    let evaluation = previewed(record.kind);
    rules
        .iter()
        .find(|rule| evaluation.matches(|| rule_matches(rule, record)))
}

/// The rules that match the record, in the order they were read (`planRules`).
pub fn matching_rules<'a>(
    rules: &'a [RecordRule],
    record: &DraftRecord<'_>,
) -> Vec<&'a RecordRule> {
    let evaluation = previewed(record.kind);
    rules
        .iter()
        .filter(|rule| evaluation.matches(|| rule_matches(rule, record)))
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
            let rule = rule(Some(criteria(condition, filters)), RuleColumns::default());
            rule_matches(&rule, &record)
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
        let invalid = rule(
            Some(json!({ "filterCondition": "All", "filters": [] })),
            RuleColumns::default(),
        );
        assert!(!rule_matches(&invalid, &record));
    }

    #[test]
    fn the_owners_a_condition_picks_make_a_rule_match_each_once_in_its_order() {
        let owned_by =
            |filters: Value| rule(Some(criteria("Any", filters)), RuleColumns::default());
        let owners = ["ANA".to_string(), "ops".to_string(), "eve".to_string()];
        let picks = |operator: &str, value: Value| json!({ "field": "alertOwners", "operator": operator, "value": value });
        let met = |filters: Value| owners_making_rule_match(&owned_by(filters), &owners);
        assert_eq!(
            met(json!([
                picks("HasAnyOf", json!(["ops", "bob", " Ana ", "ops"])),
                picks("HasAllOf", json!(["eve", "ops"])),
            ])),
            vec!["ops", "ana", "eve"]
        );
        // A condition that does not hold names nobody, nor does one that nobody owns it.
        assert_eq!(
            met(json!([
                picks("HasAllOf", json!(["ana", "bob"])),
                picks("HasNoneOf", json!(["bob"])),
                { "field": "alertTitlePattern", "operator": "Contains", "value": "ana" },
            ])),
            Vec::<String>::new()
        );
        // A rule matched by its columns asks nobody.
        let by_columns = rule(None, RuleColumns::default());
        assert_eq!(
            owners_making_rule_match(&by_columns, &owners),
            Vec::<String>::new()
        );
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
        let owned_by = |operator: &str, values: Value| {
            rule(
                Some(criteria(
                    "All",
                    json!([{ "field": "alertOwners", "operator": operator, "value": values }]),
                )),
                RuleColumns::default(),
            )
        };
        let owned =
            |operator: &str, values: Value| rule_matches(&owned_by(operator, values), &record);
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
        let none_of_bob = owned_by("HasNoneOf", json!(["bob"]));
        assert!(!rule_matches(&none_of_bob, &unasked));
    }

    #[test]
    fn an_alert_grouping_rule_asks_the_monitor_s_type_as_its_engine_compares_it() {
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
        let by_column =
            |monitor_type: &str| rule_matches(&grouping(None, Some(monitor_type)), &record);
        assert!(by_column("API"));
        assert!(by_column("api"));
        assert!(by_column(" API "));
        assert!(by_column("  "));
        assert!(!by_column("Website"));
        // A condition on it holds as the engine's does, the type taken as a text in any case:
        // "is API" holds of an API monitor, as it never did in Node (#15374).
        let condition = |operator: &str, value: &str| {
            Some(criteria(
                "All",
                json!([{ "field": "monitorType", "operator": operator, "value": value }]),
            ))
        };
        let by_condition = |operator: &str, value: &str| {
            rule_matches(&grouping(condition(operator, value), None), &record)
        };
        assert!(by_condition("Equals", "API"));
        assert!(by_condition("Equals", "api"));
        assert!(!by_condition("Equals", "Website"));
        assert!(!by_condition("NotEquals", "API"));
        assert!(by_condition("NotEquals", "Website"));
        assert!(by_condition("Contains", "p"));
        assert!(!by_condition("DoesNotContain", "p"));
        assert!(by_condition("StartsWith", "a"));
        assert!(by_condition("EndsWith", "I"));
        // A record with no monitor has no type to hold: only a negated condition does.
        let no_monitor = RuleMonitor::default();
        let unmonitored = DraftRecord {
            monitor: &no_monitor,
            ..record
        };
        let is_api = grouping(condition("Equals", "API"), None);
        assert!(!rule_matches(&is_api, &unmonitored));
        let is_not_api = grouping(condition("NotEquals", "API"), None);
        assert!(rule_matches(&is_not_api, &unmonitored));
        // Any other engine has no such column.
        let other = RecordRule {
            reads_monitor_type: false,
            ..grouping(condition("Equals", "API"), None)
        };
        assert!(!rule_matches(&other, &record));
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
        let first = first_matching_rule(&rules, &record);
        assert_eq!(first.map(|rule| rule.id.as_str()), Some("second"));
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
