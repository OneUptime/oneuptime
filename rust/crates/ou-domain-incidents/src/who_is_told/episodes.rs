//! The episode a grouping rule opens for what a criteria would open, and what it is told by
//! (#12124): the rule's own policies, and those of the episode on-call rules that match it -
//! on the title and description the rule's templates give it (`planNewEpisode`,
//! `getEpisodeTexts`), the severity of what opened it, and the labels the rule and the episode
//! label rules give it (`WhoIsToldService.resolveEpisode`, `matchEpisodeWithLabels`).

use super::model::{RecordKind, Rule};
use super::record_rules::RecordRule;
use crate::rules::{columns_match, texts_meet};
use crate::state::DomainError;
use ou_model_hooks::rule_criteria::validation_error;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use uuid::Uuid;

/// How many rules of a kind are read for a project (`MAX_RULES_EVALUATED_PER_PROJECT`).
const MAX_RULES_EVALUATED_PER_PROJECT: i64 = 10_000;

/// What stands in an episode's words for a private record's (`PRIVATE_ALERT_TEMPLATE_VALUE`,
/// `PRIVATE_INCIDENT_TEMPLATE_VALUE`).
fn private_value(kind: RecordKind) -> &'static str {
    match kind {
        RecordKind::Incident => "Private incident",
        RecordKind::Alert => "Private alert",
    }
}

/// An episode on-call or label rule as its engine reads it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EpisodeRule {
    pub id: String,
    pub name: String,
    pub criteria: Option<Value>,
    pub severities: Vec<String>,
    pub labels: Vec<String>,
    pub title_pattern: Option<String>,
    pub description_pattern: Option<String>,
    /// An on-call rule's policies.
    pub policy_ids: Vec<String>,
    /// A label rule's labels to add.
    pub labels_to_add: Vec<String>,
}

impl From<&EpisodeRule> for Rule {
    fn from(rule: &EpisodeRule) -> Self {
        Self {
            id: rule.id.clone(),
            name: rule.name.clone(),
        }
    }
}

fn failed(what: &'static str) -> impl FnOnce(sqlx::Error) -> DomainError {
    move |error| DomainError::Internal(format!("Who is told could not read {what}: {error}"))
}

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
    .map_err(failed("the episode rules"))?;
    let mut by_rule: HashMap<String, Vec<String>> = HashMap::new();
    for (rule, id) in pairs {
        let ids = by_rule.entry(rule).or_default();
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(by_rule)
}

/// The project's enabled episode on-call rules (`is_on_call`) or label rules of a kind, as their
/// engines read them (`getEnabledRules`).
pub async fn read_episode_rules(
    pool: &PgPool,
    project: Uuid,
    kind: RecordKind,
    is_on_call: bool,
) -> Result<Vec<EpisodeRule>, DomainError> {
    let kind_word = kind.as_str();
    let lower = match kind {
        RecordKind::Incident => "incident",
        RecordKind::Alert => "alert",
    };
    let engine = if is_on_call { "OnCall" } else { "Label" };
    let table = format!("{kind_word}Episode{engine}Rule");
    let fk = format!("{lower}Episode{engine}RuleId");
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id"::text AS "id", "name", "criteria", "episodeTitlePattern",
                  "episodeDescriptionPattern"
           FROM "{table}"
           WHERE "projectId" = $1 AND "isEnabled" = true AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $2"#
    )))
    .bind(project)
    .bind(MAX_RULES_EVALUATED_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the episode rules"))?;
    let text = |row: &sqlx::postgres::PgRow, column: &str| {
        row.try_get::<Option<String>, _>(column).ok().flatten()
    };
    let ids: Vec<Uuid> = rows
        .iter()
        .filter_map(|row| text(row, "id"))
        .filter_map(|id| Uuid::parse_str(&id).ok())
        .collect();
    let severities = link_ids(
        pool,
        &format!("{table}{kind_word}Severity"),
        &fk,
        &format!("{lower}SeverityId"),
        &ids,
    )
    .await?;
    let labels = link_ids(pool, &format!("{table}EpisodeLabel"), &fk, "labelId", &ids).await?;
    let extra = if is_on_call {
        link_ids(
            pool,
            &format!("{table}OnCallDutyPolicy"),
            &fk,
            "onCallDutyPolicyId",
            &ids,
        )
        .await?
    } else {
        link_ids(pool, &format!("{table}LabelToAdd"), &fk, "labelId", &ids).await?
    };
    Ok(rows
        .iter()
        .filter_map(|row| {
            let id = text(row, "id")?;
            let of = |map: &HashMap<String, Vec<String>>| map.get(&id).cloned().unwrap_or_default();
            Some(EpisodeRule {
                name: text(row, "name").unwrap_or_default(),
                criteria: row
                    .try_get::<Option<Value>, _>("criteria")
                    .ok()
                    .flatten()
                    .filter(|criteria| !criteria.is_null()),
                severities: of(&severities),
                labels: of(&labels),
                title_pattern: text(row, "episodeTitlePattern"),
                description_pattern: text(row, "episodeDescriptionPattern"),
                policy_ids: if is_on_call { of(&extra) } else { Vec::new() },
                labels_to_add: if is_on_call { Vec::new() } else { of(&extra) },
                id,
            })
        })
        .collect())
}

/// An episode held in memory, as its rules are matched on it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlannedEpisode {
    pub title: String,
    pub description: String,
    pub severity_id: String,
    pub label_ids: Vec<String>,
}

/// The columns an episode rule is matched by.
#[derive(Debug, Clone, Default)]
struct EpisodeColumns {
    severities: Vec<String>,
    labels: Vec<String>,
    title_pattern: Option<String>,
    description_pattern: Option<String>,
}

/// Whether an episode rule's columns match the episode (`doesEpisodeMatchLegacyRule`).
fn matches_columns(columns: &EpisodeColumns, episode: &PlannedEpisode) -> bool {
    if !columns.severities.is_empty()
        && (episode.severity_id.is_empty() || !columns.severities.contains(&episode.severity_id))
    {
        return false;
    }
    if !columns.labels.is_empty()
        && !columns
            .labels
            .iter()
            .any(|id| episode.label_ids.contains(id))
    {
        return false;
    }
    fn set(pattern: &Option<String>) -> Option<&str> {
        pattern.as_deref().filter(|pattern| !pattern.is_empty())
    }
    columns_match([
        (&episode.title, set(&columns.title_pattern)),
        (&episode.description, set(&columns.description_pattern)),
    ]) == Some(true)
}

/// Whether one condition holds of the episode (`matchesLegacyFilterSync`).
fn condition_holds(kind: RecordKind, filter: &Value, episode: &PlannedEpisode) -> bool {
    let part = |name: &str| filter.get(name).and_then(Value::as_str).unwrap_or_default();
    let (field, operator) = (part("field"), part("operator"));
    let value = filter.get("value").unwrap_or(&Value::Null);
    let severities = match kind {
        RecordKind::Incident => "incidentSeverities",
        RecordKind::Alert => "alertSeverities",
    };
    let is_list = field == severities || field == "episodeLabels";
    let is_text = field == "episodeTitlePattern" || field == "episodeDescriptionPattern";
    if !is_list && !is_text {
        return false;
    }
    let with_ids = |ids: Vec<String>| {
        if !is_list {
            return false;
        }
        let mut columns = EpisodeColumns::default();
        if field == severities {
            columns.severities = ids;
        } else {
            columns.labels = ids;
        }
        matches_columns(&columns, episode)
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
    let text = if field == "episodeTitlePattern" {
        &episode.title
    } else {
        &episode.description
    };
    is_text && texts_meet(operator, &[text], value) == Some(true)
}

/// Whether an episode rule matches the episode (`doesEpisodeMatchRule`): by its conditions when
/// it has any (`matchesWithLegacySync`), else by its columns.
pub fn episode_rule_matches(
    kind: RecordKind,
    rule: &EpisodeRule,
    episode: &PlannedEpisode,
) -> bool {
    let Some(criteria) = rule.criteria.as_ref() else {
        return matches_columns(
            &EpisodeColumns {
                severities: rule.severities.clone(),
                labels: rule.labels.clone(),
                title_pattern: rule.title_pattern.clone(),
                description_pattern: rule.description_pattern.clone(),
            },
            episode,
        );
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
    let holds = |filter: &Value| condition_holds(kind, filter, episode);
    if criteria.get("filterCondition").and_then(Value::as_str) == Some("All") {
        filters.iter().all(holds)
    } else {
        filters.iter().any(holds)
    }
}

/// What a grouping rule's episode is named after (`EpisodeTemplateValues`): what opened it -
/// "Private alert" or "Private incident" for a private one - and its monitor's name. What
/// opens is held in memory with its severity's id only, so `{{alertSeverity}}` and
/// `{{incidentSeverity}}` are left empty, as its plan leaves them.
#[derive(Debug, Clone, Copy)]
pub struct OpenedBy<'a> {
    pub kind: RecordKind,
    pub title: &'a str,
    pub description: &'a str,
    pub is_private: bool,
    /// The monitor's name, as what opened it holds its monitor: none for an incident an alert
    /// incident rule declares, which holds its monitor by id only (`buildIncident`).
    pub monitor_name: &'a str,
    pub severity_id: &'a str,
}

/// How long an episode's title may be (`ColumnLength.LongText`).
const EPISODE_TITLE_MAX_LENGTH: usize = 500;

/// The count placeholder of an episode of `kind`: the one thing its stored templates leave to
/// fill.
fn count_placeholder(kind: RecordKind) -> &'static str {
    match kind {
        RecordKind::Incident => "{{incidentCount}}",
        RecordKind::Alert => "{{alertCount}}",
    }
}

/// Clears every `{{...}}` of `text` - "{{", one or more characters none of which is a "}",
/// "}}" - and leaves a "{{" that starts none as written, with what follows it up to the next
/// "}" (`clearPlaceholders`, `PLACEHOLDER_OR_UNCLOSED`).
fn clear_placeholders(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let run = after.find('}').unwrap_or(after.len());
        let tail = &after[run..];
        if run > 0 && tail.starts_with("}}") {
            rest = &tail[2..];
        } else {
            out.push_str(&rest[start..start + 2 + run]);
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

/// A template with what opened the episode put in, every other placeholder cleared but the
/// count (`preprocessTemplate`): a value it does not have leaves its placeholder to be cleared.
fn preprocess(kind: RecordKind, values: &OpenedBy<'_>, template: &str) -> String {
    let (title, description) = match kind {
        RecordKind::Incident => ("{{incidentTitle}}", "{{incidentDescription}}"),
        RecordKind::Alert => ("{{alertTitle}}", "{{alertDescription}}"),
    };
    let (title_value, description_value) = if values.is_private {
        (private_value(kind), private_value(kind))
    } else {
        (values.title, values.description)
    };
    let mut result = template.to_string();
    for (placeholder, value) in [
        (title, title_value),
        (description, description_value),
        ("{{monitorName}}", values.monitor_name),
    ] {
        if !value.is_empty() {
            result = result.replace(placeholder, value);
        }
    }
    // `clearPlaceholdersExcept`: the count stays where it is.
    let count = count_placeholder(kind);
    result
        .split(count)
        .map(clear_placeholders)
        .collect::<Vec<_>>()
        .join(count)
}

/// A template rendered for an episode of one record (`replaceTemplatePlaceholders`): the count
/// put in, any placeholder left cleared.
fn render(kind: RecordKind, values: &OpenedBy<'_>, template: &str) -> String {
    let result = preprocess(kind, values, template).replace(count_placeholder(kind), "1");
    clear_placeholders(&result)
}

/// At most `max` UTF-16 units of `text`, as JavaScript's `substring` cuts it - but for half a
/// character, which a Rust string cannot hold.
fn js_substring(text: &str, max: usize) -> String {
    let mut units = 0;
    let mut out = String::new();
    for c in text.chars() {
        units += c.len_utf16();
        if units > max {
            break;
        }
        out.push(c);
    }
    out
}

/// The episode a grouping rule opens for what opened it (`planNewEpisode`, `getEpisodeTexts`):
/// its title from the rule's template - else its monitor's name, the rule's name for a private
/// record, the record's title cut to 50, or "Untitled Episode" - its description from the
/// rule's template, and the record's severity; with the rule's episode labels.
pub fn plan_new_episode(rule: &RecordRule, opened_by: &OpenedBy<'_>) -> PlannedEpisode {
    let kind = opened_by.kind;
    let title = match rule
        .episode_title_template
        .as_deref()
        .filter(|t| !t.is_empty())
    {
        None => {
            if !opened_by.monitor_name.is_empty() {
                opened_by.monitor_name.to_string()
            } else if opened_by.is_private {
                Some(rule.name.clone())
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| "Untitled Episode".to_string())
            } else if !opened_by.title.is_empty() {
                js_substring(opened_by.title, 50)
            } else {
                "Untitled Episode".to_string()
            }
        }
        Some(template) => Some(render(kind, opened_by, template))
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| "Untitled Episode".to_string()),
    };
    let description = rule
        .episode_description_template
        .as_deref()
        .filter(|t| !t.is_empty())
        .map(|template| render(kind, opened_by, template))
        .unwrap_or_default();
    let mut label_ids: Vec<String> = Vec::new();
    for id in &rule.episode_label_ids {
        if !id.is_empty() && !label_ids.iter().any(|known| known.eq_ignore_ascii_case(id)) {
            label_ids.push(id.clone());
        }
    }
    PlannedEpisode {
        title: ou_markdown::fit::fit_text_to_length(&title, EPISODE_TITLE_MAX_LENGTH, "…"),
        description,
        severity_id: opened_by.severity_id.to_string(),
        label_ids,
    }
}

/// Gives an episode the labels its episode label rules add (`matchEpisodeWithLabels`): every rule
/// is matched on the episode as it opens, and the labels they add that it lacked are added. The
/// rules that add one it lacked, in the order they were read.
pub fn add_rule_labels(
    kind: RecordKind,
    episode: &mut PlannedEpisode,
    label_rules: &[EpisodeRule],
) -> Vec<Rule> {
    let had: Vec<String> = episode
        .label_ids
        .iter()
        .map(|id| id.to_lowercase())
        .collect();
    let mut added: Vec<String> = Vec::new();
    let mut adding: Vec<Rule> = Vec::new();
    for rule in label_rules {
        if !episode_rule_matches(kind, rule, episode) {
            continue;
        }
        let mut lacked = rule
            .labels_to_add
            .iter()
            .filter(|id| !id.is_empty() && !had.contains(&id.to_lowercase()))
            .peekable();
        if lacked.peek().is_some() {
            adding.push(Rule::from(rule));
        }
        for id in lacked {
            if !added.contains(id) {
                added.push(id.clone());
            }
        }
    }
    episode.label_ids.extend(added);
    adding
}

/// The episode on-call rules that page a policy and match the episode, in the order they were
/// read (`getMatchingRules`).
pub fn matching_episode_rules<'a>(
    kind: RecordKind,
    episode: &PlannedEpisode,
    on_call_rules: &'a [EpisodeRule],
) -> Vec<&'a EpisodeRule> {
    on_call_rules
        .iter()
        .filter(|rule| !rule.policy_ids.is_empty())
        .filter(|rule| episode_rule_matches(kind, rule, episode))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn grouping(title: Option<&str>, description: Option<&str>) -> RecordRule {
        RecordRule {
            id: "g".to_string(),
            name: "Checkout outages".to_string(),
            episode_title_template: title.map(str::to_string),
            episode_description_template: description.map(str::to_string),
            episode_label_ids: vec!["ep".to_string(), "EP".to_string()],
            ..RecordRule::default()
        }
    }

    fn opened_by<'a>(is_private: bool, monitor_name: &'a str) -> OpenedBy<'a> {
        OpenedBy {
            kind: RecordKind::Alert,
            title: "Checkout is slow and getting slower every minute of the day, really",
            description: "p95 above 2s",
            is_private,
            monitor_name,
            severity_id: "minor",
        }
    }

    #[test]
    fn an_episode_is_titled_by_its_rule_s_template_else_after_what_opened_it() {
        let templated = plan_new_episode(
            &grouping(
                Some("{{alertTitle}} ({{alertCount}}) {{alertSeverity}}"),
                Some("{{monitorName}}: {{alertDescription}}"),
            ),
            &opened_by(false, "Checkout"),
        );
        assert_eq!(
            templated.title,
            "Checkout is slow and getting slower every minute of the day, really (1) "
        );
        assert_eq!(templated.description, "Checkout: p95 above 2s");
        assert_eq!(templated.severity_id, "minor");
        assert_eq!(templated.label_ids, vec!["ep".to_string()]);
        // A private record's words are not the episode's.
        let private = plan_new_episode(
            &grouping(Some("{{alertTitle}}"), None),
            &opened_by(true, ""),
        );
        assert_eq!(private.title, "Private alert");
        // With no template: the monitor's name, the rule's name for a private record, the
        // record's title cut to 50.
        assert_eq!(
            plan_new_episode(&grouping(None, None), &opened_by(false, "Checkout")).title,
            "Checkout"
        );
        assert_eq!(
            plan_new_episode(&grouping(None, None), &opened_by(true, "")).title,
            "Checkout outages"
        );
        assert_eq!(
            plan_new_episode(&grouping(None, None), &opened_by(false, "")).title,
            "Checkout is slow and getting slower every minute o"
        );
    }

    #[test]
    fn a_placeholder_is_cleared_and_braces_that_start_none_are_kept_as_written() {
        assert_eq!(clear_placeholders("a {{x}} b {{y z}}"), "a  b ");
        assert_eq!(
            clear_placeholders("{{a}b}} {{}} {{open"),
            "{{a}b}} {{}} {{open"
        );
        assert_eq!(clear_placeholders("{{a{{b}} c"), " c");
        let values = OpenedBy {
            kind: RecordKind::Alert,
            title: "Slow",
            description: "",
            is_private: false,
            monitor_name: "",
            severity_id: "",
        };
        // What it has no value for is cleared, the count put in.
        assert_eq!(
            render(
                RecordKind::Alert,
                &values,
                "{{alertTitle}} on {{monitorName}} x{{alertCount}} {{incidentCount}}"
            ),
            "Slow on  x1 "
        );
        // A title over what a title holds is cut, with "…" at its end.
        let long = "a".repeat(600);
        let rule = grouping(Some("{{alertTitle}}"), None);
        let title = plan_new_episode(
            &rule,
            &OpenedBy {
                title: &long,
                ..values
            },
        )
        .title;
        assert_eq!(title.chars().count(), 500);
        assert!(title.ends_with('…'));
    }

    fn episode_rule(
        criteria: Option<Value>,
        policies: &[&str],
        labels_to_add: &[&str],
    ) -> EpisodeRule {
        EpisodeRule {
            id: "r".to_string(),
            criteria,
            policy_ids: policies.iter().map(|id| id.to_string()).collect(),
            labels_to_add: labels_to_add.iter().map(|id| id.to_string()).collect(),
            ..EpisodeRule::default()
        }
    }

    #[test]
    fn an_episode_s_on_call_rules_match_once_its_label_rules_added_their_labels() {
        let episode = PlannedEpisode {
            title: "Checkout".to_string(),
            description: String::new(),
            severity_id: "minor".to_string(),
            label_ids: vec!["ep".to_string()],
        };
        let labelling = |id: &str, labels: &[&str]| EpisodeRule {
            id: id.to_string(),
            ..episode_rule(None, &[], labels)
        };
        let by_label = episode_rule(
            Some(
                json!({ "schemaVersion": 1, "filterCondition": "All", "filters": [
                { "field": "episodeLabels", "operator": "HasAnyOf", "value": ["prod"] },
                { "field": "episodeTitlePattern", "operator": "StartsWith", "value": "check" },
                { "field": "alertSeverities", "operator": "HasAnyOf", "value": ["minor"] }
            ] }),
            ),
            &["p"],
            &[],
        );
        let silent = episode_rule(None, &[], &[]);
        let rules = [by_label.clone(), silent];
        let matching = |kind: RecordKind, episode: &PlannedEpisode| {
            matching_episode_rules(kind, episode, &rules).len()
        };
        assert_eq!(matching(RecordKind::Alert, &episode), 0);
        let mut labelled = episode.clone();
        let adding = add_rule_labels(
            RecordKind::Alert,
            &mut labelled,
            &[
                labelling("same", &["EP"]),
                labelling("new", &["ep", "prod"]),
                labelling("again", &["prod"]),
            ],
        );
        assert_eq!(labelled.label_ids, vec!["ep", "prod"]);
        assert_eq!(
            adding
                .iter()
                .map(|rule| rule.id.as_str())
                .collect::<Vec<_>>(),
            vec!["new", "again"],
            "one that brings a label it has adds none"
        );
        assert_eq!(
            matching_episode_rules(RecordKind::Alert, &labelled, &rules),
            vec![&rules[0]]
        );
        // An incident episode's rules ask its incident severities.
        assert_eq!(matching(RecordKind::Incident, &labelled), 0);
    }
}
