//! The episode a grouping rule opens for what a criteria would open, and what it is told by
//! (#12124): the rule's own policies, and those of the episode on-call rules that match it -
//! on the title and description the rule's templates give it (`planNewEpisode`,
//! `getEpisodeTexts`), the severity of what opened it, and the labels the rule and the episode
//! label rules give it (`WhoIsToldService.resolveEpisode`, `matchEpisodeWithLabels`) - and whom
//! the episode owner rules that match it add to the owners the rule names (#19183).

use super::model::{RecordKind, Rule};
use super::owners::{owner_rule_additions, OwnerRuleAdditions};
use super::record_rules::{previewed, RecordRule};
use crate::grouping::{EpisodeTemplates, EpisodeTexts, NamedAfter};
use crate::rules::{
    columns_match, draft_rule_subject, texts_meet, DraftRuleRecord, PrivacyRules, RuleRecordKind,
};
use crate::state::{DomainError, EpisodeKind};
use ou_model_hooks::rule_criteria::validation_error;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use uuid::Uuid;

/// How many rules of a kind are read for a project (`MAX_RULES_EVALUATED_PER_PROJECT`).
const MAX_RULES_EVALUATED_PER_PROJECT: i64 = 10_000;

impl From<RecordKind> for EpisodeKind {
    fn from(kind: RecordKind) -> Self {
        match kind {
            RecordKind::Incident => Self::Incident,
            RecordKind::Alert => Self::Alert,
        }
    }
}

/// Which engine's rules about episodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EpisodeRuleEngine {
    /// On-call rules: the policies they run.
    OnCall,
    /// Label rules: the labels they add.
    Label,
    /// Owner rules: the owners they add.
    Owner,
}

/// An episode on-call, label or owner rule as its engine reads it.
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
    /// An owner rule's people and teams to add.
    pub owner_user_ids: Vec<String>,
    pub owner_team_ids: Vec<String>,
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

/// The project's enabled rules of an engine about episodes of a kind, as the engine reads them
/// (`getEnabledRules`).
pub async fn read_episode_rules(
    pool: &PgPool,
    project: Uuid,
    kind: RecordKind,
    engine: EpisodeRuleEngine,
) -> Result<Vec<EpisodeRule>, DomainError> {
    let kind_word = kind.as_str();
    let lower = match kind {
        RecordKind::Incident => "incident",
        RecordKind::Alert => "alert",
    };
    let engine_word = match engine {
        EpisodeRuleEngine::OnCall => "OnCall",
        EpisodeRuleEngine::Label => "Label",
        EpisodeRuleEngine::Owner => "Owner",
    };
    let table = format!("{kind_word}Episode{engine_word}Rule");
    let fk = format!("{lower}Episode{engine_word}RuleId");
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
    let links = |suffix: &str, column: &str| {
        let table = format!("{table}{suffix}");
        let fk = fk.clone();
        let column = column.to_string();
        let ids = ids.clone();
        async move { link_ids(pool, &table, &fk, &column, &ids).await }
    };
    let severities = links(
        &format!("{kind_word}Severity"),
        &format!("{lower}SeverityId"),
    )
    .await?;
    let labels = links("EpisodeLabel", "labelId").await?;
    let empty = HashMap::new;
    let policies = match engine {
        EpisodeRuleEngine::OnCall => links("OnCallDutyPolicy", "onCallDutyPolicyId").await?,
        _ => empty(),
    };
    let labels_to_add = match engine {
        EpisodeRuleEngine::Label => links("LabelToAdd", "labelId").await?,
        _ => empty(),
    };
    let (owner_users, owner_teams) = match engine {
        EpisodeRuleEngine::Owner => (
            links("OwnerUser", "userId").await?,
            links("OwnerTeam", "teamId").await?,
        ),
        _ => (empty(), empty()),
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
                policy_ids: of(&policies),
                labels_to_add: of(&labels_to_add),
                owner_user_ids: of(&owner_users),
                owner_team_ids: of(&owner_teams),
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

/// The episode a grouping rule opens for what would open it, named by the function that names it
/// when it does open ([`EpisodeTexts::of_new`]): with as many records as the rule waits for, the
/// first record's severity, and the rule's episode labels.
pub fn plan_new_episode(
    rule: &RecordRule,
    opened_by: NamedAfter<'_>,
    severity_id: &str,
) -> PlannedEpisode {
    let templates = EpisodeTemplates {
        rule_name: &rule.name,
        title: rule.episode_title_template.as_deref(),
        description: rule.episode_description_template.as_deref(),
    };
    let count = usize::try_from(rule.records_to_open_episode).unwrap_or(1);
    let texts = EpisodeTexts::of_new(templates, opened_by, count.max(1));
    let mut label_ids: Vec<String> = Vec::new();
    for id in &rule.episode_label_ids {
        if !id.is_empty() && !label_ids.iter().any(|known| known.eq_ignore_ascii_case(id)) {
            label_ids.push(id.clone());
        }
    }
    PlannedEpisode {
        title: texts.title,
        description: texts.description.unwrap_or_default(),
        severity_id: severity_id.to_string(),
        label_ids,
    }
}

/// The project's privacy rules about the episodes of `kind`: `None` when it has none.
pub(crate) async fn read_episode_privacy_rules(
    pool: &PgPool,
    project_id: Uuid,
    kind: RecordKind,
) -> Result<Option<PrivacyRules>, DomainError> {
    let about = match kind {
        RecordKind::Incident => RuleRecordKind::IncidentEpisode,
        RecordKind::Alert => RuleRecordKind::AlertEpisode,
    };
    PrivacyRules::read(pool, about, project_id, None).await
}

/// Those of `rules` that make an episode private as its grouping rule opens it: what its create
/// asks them. None leaves it to everybody who may read episodes.
pub(crate) async fn rules_making_private(
    pool: &PgPool,
    project_id: Uuid,
    rules: Option<&PrivacyRules>,
    episode: &PlannedEpisode,
) -> Result<Vec<Rule>, DomainError> {
    let Some(rules) = rules else {
        return Ok(Vec::new());
    };
    let labels = episode.label_ids.iter();
    let draft = DraftRuleRecord {
        project_id,
        title: episode.title.clone(),
        description: episode.description.clone(),
        severity_id: Uuid::parse_str(&episode.severity_id).ok(),
        label_ids: labels.filter_map(|id| Uuid::parse_str(id).ok()).collect(),
        ..DraftRuleRecord::default()
    };
    let subject = draft_rule_subject(pool, draft).await?;
    let making_private = rules.that_apply_to(&subject).into_iter();
    Ok(making_private
        .map(|(id, name)| Rule {
            id: id.to_string(),
            name,
        })
        .collect())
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
    let evaluation = previewed(kind);
    for rule in label_rules {
        if !evaluation.matches(|| episode_rule_matches(kind, rule, episode)) {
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
    let evaluation = previewed(kind);
    on_call_rules
        .iter()
        .filter(|rule| !rule.policy_ids.is_empty())
        .filter(|rule| evaluation.matches(|| episode_rule_matches(kind, rule, episode)))
        .collect()
}

/// Whom the episode owner rules that match an episode add to its owners, and the rules that add
/// anyone. They run before its label rules, so they are matched on the episode as its grouping
/// rule opens it.
pub fn episode_owner_additions(
    kind: RecordKind,
    episode: &PlannedEpisode,
    owner_rules: &[EpisodeRule],
) -> OwnerRuleAdditions {
    let evaluation = previewed(kind);
    let matched: Vec<RecordRule> = owner_rules
        .iter()
        .filter(|rule| evaluation.matches(|| episode_rule_matches(kind, rule, episode)))
        .map(|rule| RecordRule {
            id: rule.id.clone(),
            name: rule.name.clone(),
            owner_user_ids: rule.owner_user_ids.clone(),
            owner_team_ids: rule.owner_team_ids.clone(),
            ..RecordRule::default()
        })
        .collect();
    owner_rule_additions(&matched.iter().collect::<Vec<_>>(), &HashMap::new())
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

    #[test]
    fn an_episode_is_planned_as_the_first_of_its_records_would_open_it() {
        let slow = NamedAfter {
            kind: EpisodeKind::Alert,
            title: "Checkout is slow",
            description: "p95 above 2s",
            is_private: false,
            monitor_name: "Checkout",
            severity_name: "Minor",
        };
        let by_templates = RecordRule {
            records_to_open_episode: 3,
            ..grouping(
                Some("{{monitorName}} ({{alertSeverity}}) x{{alertCount}}"),
                Some("{{alertTitle}}: {{alertDescription}}"),
            )
        };
        assert_eq!(
            plan_new_episode(&by_templates, slow, "minor"),
            PlannedEpisode {
                title: "Checkout (Minor) x3".to_string(),
                description: "Checkout is slow: p95 above 2s".to_string(),
                severity_id: "minor".to_string(),
                label_ids: vec!["ep".to_string()],
            }
        );
        // The rule names it, when neither the monitor nor the record may.
        let private = NamedAfter {
            is_private: true,
            monitor_name: "",
            ..slow
        };
        let planned = plan_new_episode(&grouping(None, None), private, "minor");
        assert_eq!(planned.title, "Checkout outages");
        assert_eq!(planned.description, "");
        let counting = grouping(Some("{{alertTitle}} x{{alertCount}}"), None);
        assert_eq!(
            plan_new_episode(&counting, slow, "").title,
            "Checkout is slow x1"
        );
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

    #[test]
    fn an_episode_s_owner_rules_that_match_it_add_their_people_and_teams() {
        let episode = PlannedEpisode {
            title: "Checkout".to_string(),
            label_ids: vec!["ep".to_string()],
            ..PlannedEpisode::default()
        };
        let ids = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        let adding = |id: &str, labels: &[&str], people: &[&str], teams: &[&str]| EpisodeRule {
            id: id.to_string(),
            labels: ids(labels),
            owner_user_ids: ids(people),
            owner_team_ids: ids(teams),
            ..EpisodeRule::default()
        };
        let additions = episode_owner_additions(
            RecordKind::Alert,
            &episode,
            &[
                adding("labelled", &["ep"], &["ada", "bob"], &[]),
                adding("of another label", &["prod"], &["cat"], &["sales"]),
                adding("of every episode", &[], &["bob"], &["support"]),
                adding("adds nobody", &[], &[], &[]),
            ],
        );
        assert_eq!(additions.user_ids, ["ada", "bob"]);
        assert_eq!(additions.team_ids, ["support"]);
        let rules = additions.rules.iter().map(|addition| &addition.rule.id);
        assert_eq!(
            rules.collect::<Vec<_>>(),
            ["labelled", "of every episode"],
            "the rules that add anyone, in the order they run"
        );
    }
}
