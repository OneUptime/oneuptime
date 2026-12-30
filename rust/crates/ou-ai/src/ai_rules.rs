//! Which incidents and alerts an AI rule speaks for (Node's `IncidentAlertRuleMatcher`,
//! `RuleCriteriaMatcher` and `InvestigationRules`, #14462, #14466).
//!
//! An AI rule (`AutoRemediationRule`) says which incidents, or which alerts, OneUptime AI
//! investigates and which it fixes. What it matches on is either its versioned `criteria`
//! (what the rule form saves) or the columns that came before them: monitors, severities,
//! labels, monitor labels, a title and a description pattern. Both are read here once, so
//! the investigation's gate, the card, the fixing side and the AI context read a condition
//! the same way.
//!
//! - A rule with no condition matches every incident (or alert).
//! - A column that is empty is no condition; the ones that are set must all hold.
//! - Conditions that cannot be read match nothing: a rule never widens by being malformed.
//!
//! The patterns are read as every rule of the server reads them, as Node's
//! `RulePatternMatchUtil` did (`ou_model_hooks::rule_patterns`): JavaScript's regular
//! expressions, without regard to case, on the linear-time matcher, or `*` wildcards. A pattern
//! that is neither matches nothing. A rule whose pattern gave no answer ([`RuleEvaluation`]) does nothing, but for
//! what it may restrict: what it may keep out stays out, and what it may have asked first is.

use std::collections::HashSet;

use ou_code_host::allowance::{
    get_code_repository_allowance, CodeRepositoryAllowance, EVERY_CODE_REPOSITORY,
    NO_CODE_REPOSITORY,
};
use ou_model_hooks::rule_evaluation::{answered, RuleEvaluation};
use ou_model_hooks::rule_patterns::{is_supported_pattern, test_pattern};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::ai_context::{read_ai_context, AiContextRule};
use crate::external_mcp::toolkit::McpServerAllowance;

/// The longest wait a rule may set, in minutes: a day (`MAX_INVESTIGATION_RULE_WAIT_MINUTES`).
const MAX_INVESTIGATION_RULE_WAIT_MINUTES: i32 = 24 * 60;
/// The most rules of one kind one evaluation reads (`MAX_RULES_EVALUATED_PER_PROJECT`).
const MAX_RULES_EVALUATED_PER_PROJECT: i64 = 10_000;
/// The version of the criteria (`RULE_CRITERIA_SCHEMA_VERSION`).
const RULE_CRITERIA_SCHEMA_VERSION: f64 = 1.0;
/// The most conditions a rule holds (`RULE_CRITERIA_MAX_FILTERS`).
const RULE_CRITERIA_MAX_FILTERS: usize = 50;
/// The longest text of a condition, in UTF-16 units (`RULE_CRITERIA_MAX_STRING_LENGTH`).
const RULE_CRITERIA_MAX_STRING_LENGTH: usize = 500;
/// The most records a condition names (`RULE_CRITERIA_MAX_RELATION_VALUES`).
const RULE_CRITERIA_MAX_RELATION_VALUES: usize = 100;

/// What a rule is about (`AutoRemediationTriggerEntity`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleEntity {
    /// Incidents.
    Incident,
    /// Alerts.
    Alert,
}

impl RuleEntity {
    /// The entity a subject's kind names (`"incident"` or `"alert"`, whatever the case).
    pub fn of_kind(kind: &str) -> Option<Self> {
        if kind.eq_ignore_ascii_case("incident") {
            Some(Self::Incident)
        } else if kind.eq_ignore_ascii_case("alert") {
            Some(Self::Alert)
        } else {
            None
        }
    }

    /// As `AutoRemediationRule.triggerEntityType` stores it, which is the table's name too.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
        }
    }

    /// The criteria field, and the rule column, that holds the severities.
    const fn severities_field(self) -> &'static str {
        match self {
            Self::Incident => "incidentSeverities",
            Self::Alert => "alertSeverities",
        }
    }
}

/// A monitor of the incident or alert, with its labels.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubjectMonitor {
    /// The monitor.
    pub id: Uuid,
    /// Its labels.
    pub label_ids: HashSet<Uuid>,
}

/// What an incident or an alert is matched on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleSubject {
    /// Its project.
    pub project_id: Uuid,
    /// Which of the two it is.
    pub entity: RuleEntity,
    /// Its title.
    pub title: String,
    /// Its description.
    pub description: String,
    /// Its severity.
    pub severity_id: Option<Uuid>,
    /// Its labels.
    pub label_ids: HashSet<Uuid>,
    /// Its monitors: any number for an incident, at most one for an alert.
    pub monitors: Vec<SubjectMonitor>,
}

impl RuleSubject {
    /// The incident or alert `id` of the project, or `None` when there is no such record.
    pub async fn load(
        pool: &PgPool,
        project_id: Uuid,
        entity: RuleEntity,
        id: Uuid,
    ) -> Result<Option<Self>, sqlx::Error> {
        let sql = match entity {
            RuleEntity::Incident => {
                r#"SELECT "title", "description", "incidentSeverityId" AS "severityId",
                          ARRAY(SELECT "labelId" FROM "IncidentLabel"
                                 WHERE "incidentId" = r."_id") AS "labelIds",
                          ARRAY(SELECT "monitorId" FROM "IncidentMonitor"
                                 WHERE "incidentId" = r."_id") AS "monitorIds"
                     FROM "Incident" r
                    WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#
            }
            RuleEntity::Alert => {
                r#"SELECT "title", "description", "alertSeverityId" AS "severityId",
                          ARRAY(SELECT "labelId" FROM "AlertLabel"
                                 WHERE "alertId" = r."_id") AS "labelIds",
                          CASE WHEN r."monitorId" IS NULL THEN ARRAY[]::uuid[]
                               ELSE ARRAY[r."monitorId"] END AS "monitorIds"
                     FROM "Alert" r
                    WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#
            }
        };
        let Some(row) = sqlx::query(sql)
            .bind(id)
            .bind(project_id)
            .fetch_optional(pool)
            .await?
        else {
            return Ok(None);
        };
        let monitor_ids: Vec<Uuid> = row.try_get("monitorIds")?;
        let mut monitors = Vec::with_capacity(monitor_ids.len());
        if !monitor_ids.is_empty() {
            let labelled = sqlx::query(
                r#"SELECT m."_id",
                          ARRAY(SELECT "labelId" FROM "MonitorLabel"
                                 WHERE "monitorId" = m."_id") AS "labelIds"
                     FROM "Monitor" m
                    WHERE m."_id" = ANY($1) AND m."deletedAt" IS NULL"#,
            )
            .bind(&monitor_ids)
            .fetch_all(pool)
            .await?;
            for id in monitor_ids {
                let label_ids = labelled
                    .iter()
                    .find(|row| row.try_get::<Uuid, _>("_id").is_ok_and(|found| found == id))
                    .map(|row| row.try_get::<Vec<Uuid>, _>("labelIds"))
                    .transpose()?
                    .unwrap_or_default();
                monitors.push(SubjectMonitor {
                    id,
                    label_ids: label_ids.into_iter().collect(),
                });
            }
        }
        Ok(Some(Self {
            project_id,
            entity,
            title: row
                .try_get::<Option<String>, _>("title")?
                .unwrap_or_default(),
            description: row
                .try_get::<Option<String>, _>("description")?
                .unwrap_or_default(),
            severity_id: row.try_get("severityId")?,
            label_ids: row
                .try_get::<Vec<Uuid>, _>("labelIds")?
                .into_iter()
                .collect(),
            monitors,
        }))
    }
}

/// What a rule matches on: its criteria, or the columns that came before them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RuleConditions {
    /// The versioned criteria, when the rule holds them: then they alone decide.
    pub criteria: Option<Value>,
    /// The monitors it names.
    pub monitor_ids: HashSet<Uuid>,
    /// The severities it names (of incidents, or of alerts).
    pub severity_ids: HashSet<Uuid>,
    /// The labels of the incident or alert it names.
    pub label_ids: HashSet<Uuid>,
    /// The labels of its monitors it names.
    pub monitor_label_ids: HashSet<Uuid>,
    /// The title's pattern.
    pub title_pattern: Option<String>,
    /// The description's pattern.
    pub description_pattern: Option<String>,
}

/// A table of rules about incidents or alerts: its name, which its join tables' names start
/// with, and the column they name a rule by.
#[derive(Debug, Clone, Copy)]
struct RuleTable {
    name: &'static str,
    id: &'static str,
}

const AI_RULES: RuleTable = RuleTable {
    name: "AutoRemediationRule",
    id: "autoRemediationRuleId",
};
const POSTMORTEM_RULES: RuleTable = RuleTable {
    name: "AIPostmortemRule",
    id: "aiPostmortemRuleId",
};

/// The SQL that reads the [`RuleConditions`] of a rule `r` of `table` about `entity`.
fn conditions_sql(table: RuleTable, entity: RuleEntity) -> String {
    let RuleTable { name, id } = table;
    let (severity_table, severity) = match entity {
        RuleEntity::Incident => ("IncidentSeverity", "incidentSeverityId"),
        RuleEntity::Alert => ("AlertSeverity", "alertSeverityId"),
    };
    format!(
        r#"r."criteria", r."titlePattern", r."descriptionPattern",
           ARRAY(SELECT "monitorId" FROM "{name}Monitor" WHERE "{id}" = r."_id") AS "monitorIds",
           ARRAY(SELECT "{severity}" FROM "{name}{severity_table}"
                  WHERE "{id}" = r."_id") AS "severityIds",
           ARRAY(SELECT "labelId" FROM "{name}Label" WHERE "{id}" = r."_id") AS "labelIds",
           ARRAY(SELECT "labelId" FROM "{name}MonitorLabel"
                  WHERE "{id}" = r."_id") AS "monitorLabelIds""#
    )
}

impl RuleConditions {
    /// The conditions of one rule.
    pub async fn load(
        pool: &PgPool,
        entity: RuleEntity,
        rule_id: Uuid,
    ) -> Result<Option<Self>, sqlx::Error> {
        let sql = format!(
            r#"SELECT {} FROM "AutoRemediationRule" r WHERE r."_id" = $1 AND r."deletedAt" IS NULL"#,
            conditions_sql(AI_RULES, entity)
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(rule_id)
            .fetch_optional(pool)
            .await?;
        row.as_ref().map(Self::of_row).transpose()
    }

    fn of_row(row: &sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        let ids = |column: &str| -> Result<HashSet<Uuid>, sqlx::Error> {
            Ok(row
                .try_get::<Vec<Uuid>, _>(column)?
                .into_iter()
                .collect::<HashSet<_>>())
        };
        Ok(Self {
            criteria: row
                .try_get::<Option<Value>, _>("criteria")?
                .filter(|criteria| !criteria.is_null()),
            monitor_ids: ids("monitorIds")?,
            severity_ids: ids("severityIds")?,
            label_ids: ids("labelIds")?,
            monitor_label_ids: ids("monitorLabelIds")?,
            title_pattern: row.try_get("titlePattern")?,
            description_pattern: row.try_get("descriptionPattern")?,
        })
    }

    /// Whether the incident or alert matches (`IncidentAlertRuleMatcher`).
    pub fn matches(&self, subject: &RuleSubject) -> bool {
        match &self.criteria {
            Some(criteria) => matches_criteria(criteria, subject),
            None => self.matches_columns(subject),
        }
    }

    /// The columns that came before the criteria: every one that is set must hold.
    fn matches_columns(&self, subject: &RuleSubject) -> bool {
        let shares = |named: &HashSet<Uuid>, held: &HashSet<Uuid>| {
            named.is_empty() || named.iter().any(|id| held.contains(id))
        };
        if !self.severity_ids.is_empty()
            && !subject
                .severity_id
                .is_some_and(|severity| self.severity_ids.contains(&severity))
        {
            return false;
        }
        if !shares(&self.label_ids, &subject.label_ids) {
            return false;
        }
        // One monitor is among those it names, and has one of the labels.
        let is_meant = |monitor: &SubjectMonitor| {
            (self.monitor_ids.is_empty() || self.monitor_ids.contains(&monitor.id))
                && shares(&self.monitor_label_ids, &monitor.label_ids)
        };
        let names_monitors = !self.monitor_ids.is_empty() || !self.monitor_label_ids.is_empty();
        if names_monitors && !subject.monitors.iter().any(is_meant) {
            return false;
        }
        holds_pattern(self.title_pattern.as_deref(), &subject.title)
            && holds_pattern(self.description_pattern.as_deref(), &subject.description)
    }
}

/// Whether `text` matches the rule's pattern; an empty pattern is no condition, and an empty text
/// matches none.
fn holds_pattern(pattern: Option<&str>, text: &str) -> bool {
    match pattern.filter(|pattern| !pattern.is_empty()) {
        None => true,
        Some(pattern) => !text.is_empty() && test_pattern(pattern, text) == Some(true),
    }
}

/// The operators that compare records (`RELATION_OPERATORS`).
const RELATION_OPERATORS: [&str; 3] = ["HasAnyOf", "HasAllOf", "HasNoneOf"];
/// The operators that compare text, each with whether it holds when the text does not match.
const TEXT_OPERATORS: [(&str, bool); 8] = [
    ("Equals", false),
    ("NotEquals", true),
    ("Contains", false),
    ("DoesNotContain", true),
    ("StartsWith", false),
    ("EndsWith", false),
    ("MatchesPattern", false),
    ("DoesNotMatchPattern", true),
];

/// One condition of a rule, read.
#[derive(Debug, Clone, PartialEq)]
enum Condition<'a> {
    /// A relation's records.
    Records {
        field: &'a str,
        operator: &'a str,
        ids: Vec<&'a str>,
    },
    /// A text, or a number or a boolean read as one.
    Text {
        field: &'a str,
        operator: &'a str,
        is_negated: bool,
        expected: String,
    },
}

impl<'a> Condition<'a> {
    /// Whether it says what one monitor is. That a record has none of some monitors or labels is
    /// about all of its monitors, and that it has several monitors is about the record.
    fn is_of_one_monitor(&self) -> bool {
        match self {
            Self::Records {
                field: "monitors",
                operator,
                ids,
            } => *operator == "HasAnyOf" || (*operator == "HasAllOf" && ids.len() == 1),
            Self::Records {
                field: "monitorLabels",
                operator,
                ..
            } => *operator != "HasNoneOf",
            _ => false,
        }
    }

    /// One filter of the criteria, when it is valid (`getRuleCriteriaFilterValidationError`).
    fn of_filter(filter: &'a Value) -> Option<Self> {
        let filter = filter.as_object()?;
        let is_text = |text: &str| {
            !text.trim().is_empty()
                && text.encode_utf16().count() <= RULE_CRITERIA_MAX_STRING_LENGTH
        };
        let is_known = |key: &String| matches!(key.as_str(), "field" | "operator" | "value");
        if filter.len() != 3 || !filter.keys().all(is_known) {
            return None;
        }
        let field = filter.get("field")?.as_str().filter(|text| is_text(text))?;
        let operator = filter.get("operator")?.as_str()?;
        let value = filter.get("value")?;
        if RELATION_OPERATORS.contains(&operator) {
            let items = value.as_array().filter(|items| {
                !items.is_empty() && items.len() <= RULE_CRITERIA_MAX_RELATION_VALUES
            })?;
            let ids = items
                .iter()
                .map(|item| item.as_str().filter(|text| is_text(text)))
                .collect::<Option<Vec<&str>>>()?;
            return Some(Self::Records {
                field,
                operator,
                ids,
            });
        }
        let (_, is_negated) = TEXT_OPERATORS
            .iter()
            .find(|(known, _)| *known == operator)?;
        let expected = match value {
            Value::String(text) if is_text(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            Value::Bool(flag) => flag.to_string(),
            _ => return None,
        };
        let is_pattern = matches!(operator, "MatchesPattern" | "DoesNotMatchPattern");
        if is_pattern && !(value.is_string() && is_supported_pattern(&expected)) {
            return None;
        }
        Some(Self::Text {
            field,
            operator,
            is_negated: *is_negated,
            expected,
        })
    }
}

/// The conditions of valid criteria and whether all of them must hold, or `None`
/// (`isValidRuleCriteria`).
fn conditions_of(criteria: &Value) -> Option<(Vec<Condition<'_>>, bool)> {
    let criteria: &Map<String, Value> = criteria.as_object()?;
    let is_known = |key: &String| {
        matches!(
            key.as_str(),
            "schemaVersion" | "filterCondition" | "filters" | "isEnabled"
        )
    };
    let version = criteria.get("schemaVersion")?.as_f64()?;
    if (version - RULE_CRITERIA_SCHEMA_VERSION).abs() > f64::EPSILON
        || !criteria.keys().all(is_known)
        || criteria
            .get("isEnabled")
            .is_some_and(|enabled| !enabled.is_boolean())
    {
        return None;
    }
    let needs_all = match criteria.get("filterCondition")?.as_str()? {
        "All" => true,
        "Any" => false,
        _ => return None,
    };
    let filters = criteria
        .get("filters")?
        .as_array()
        .filter(|filters| filters.len() <= RULE_CRITERIA_MAX_FILTERS)?;
    let conditions = filters
        .iter()
        .map(Condition::of_filter)
        .collect::<Option<Vec<_>>>()?;
    Some((conditions, needs_all))
}

/// Whether the incident or alert matches the criteria. What they say of one monitor
/// ([`Condition::is_of_one_monitor`]) must hold of one and the same.
fn matches_criteria(criteria: &Value, subject: &RuleSubject) -> bool {
    let Some((conditions, needs_all)) = conditions_of(criteria) else {
        return false;
    };
    if conditions.is_empty() {
        return true;
    }
    let of_monitor = |condition: &Condition<'_>, monitor: &SubjectMonitor| {
        condition_holds(condition, subject, std::slice::from_ref(monitor))
    };
    if !needs_all {
        return conditions.iter().any(|condition| {
            if condition.is_of_one_monitor() {
                subject
                    .monitors
                    .iter()
                    .any(|monitor| of_monitor(condition, monitor))
            } else {
                condition_holds(condition, subject, &subject.monitors)
            }
        });
    }
    let (of_one_monitor, of_all): (Vec<_>, Vec<_>) = conditions
        .iter()
        .partition(|condition| condition.is_of_one_monitor());
    if !of_all
        .iter()
        .all(|condition| condition_holds(condition, subject, &subject.monitors))
    {
        return false;
    }
    of_one_monitor.is_empty()
        || subject.monitors.iter().any(|monitor| {
            of_one_monitor
                .iter()
                .all(|condition| of_monitor(condition, monitor))
        })
}

/// What a rule's conditions are asked of.
trait Fields {
    /// Whether the records of `field` include `id`, or `None` for a field the rules of this
    /// kind do not have.
    fn holds(&self, field: &str, id: Option<Uuid>) -> Option<bool>;

    /// The text of `field`, or `None` for a field the rules of this kind do not have.
    fn text(&self, field: &str) -> Option<&str>;
}

/// An incident or alert, seen with some of its monitors.
struct SeenWith<'s> {
    subject: &'s RuleSubject,
    monitors: &'s [SubjectMonitor],
}

impl Fields for SeenWith<'_> {
    fn holds(&self, field: &str, id: Option<Uuid>) -> Option<bool> {
        match field {
            "monitors" => Some(self.monitors.iter().any(|monitor| Some(monitor.id) == id)),
            "labels" => Some(id.is_some_and(|id| self.subject.label_ids.contains(&id))),
            "monitorLabels" => Some(id.is_some_and(|id| {
                self.monitors
                    .iter()
                    .any(|monitor| monitor.label_ids.contains(&id))
            })),
            field if field == self.subject.entity.severities_field() => {
                Some(id.is_some() && self.subject.severity_id == id)
            }
            _ => None,
        }
    }

    fn text(&self, field: &str) -> Option<&str> {
        match field {
            "titlePattern" => Some(&self.subject.title),
            "descriptionPattern" => Some(&self.subject.description),
            _ => None,
        }
    }
}

/// Whether one condition holds for the incident or alert, seen with `monitors`.
fn condition_holds(
    condition: &Condition<'_>,
    subject: &RuleSubject,
    monitors: &[SubjectMonitor],
) -> bool {
    holds(condition, &SeenWith { subject, monitors })
}

/// Whether one condition holds; one on a field the rules of this kind do not have cannot.
fn holds(condition: &Condition<'_>, fields: &dyn Fields) -> bool {
    match condition {
        Condition::Records {
            field,
            operator,
            ids,
        } => {
            let held = ids
                .iter()
                .map(|id| fields.holds(field, Uuid::parse_str(id.trim()).ok()))
                .collect::<Option<Vec<bool>>>();
            let Some(held) = held else {
                return false;
            };
            match *operator {
                "HasAnyOf" => held.iter().any(|held| *held),
                "HasAllOf" => held.iter().all(|held| *held),
                _ => !held.iter().any(|held| *held),
            }
        }
        Condition::Text {
            field,
            operator,
            is_negated,
            expected,
        } => {
            let Some(text) = fields.text(field) else {
                return false;
            };
            if text.is_empty() {
                *is_negated
            } else {
                // Without an answer it holds neither way.
                answered(|| text_matches(operator, text, expected))
                    .is_some_and(|matches| matches != *is_negated)
            }
        }
    }
}

/// Whether `text` answers the positive form of a text operator, without regard to case.
fn text_matches(operator: &str, text: &str, expected: &str) -> bool {
    if matches!(operator, "MatchesPattern" | "DoesNotMatchPattern") {
        return test_pattern(expected, text) == Some(true);
    }
    let text = text.to_lowercase();
    let expected = expected.to_lowercase();
    match operator {
        "Equals" | "NotEquals" => text == expected,
        "StartsWith" => text.starts_with(&expected),
        "EndsWith" => text.ends_with(&expected),
        _ => text.contains(&expected),
    }
}

/// What the project's postmortem rules say of a resolved incident (`PostmortemDraftPlan`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PostmortemPlan {
    /// The name of the rule that matched; `None` with no rule set up.
    pub rule_name: Option<String>,
    /// The LLM provider the rule picks.
    pub llm_provider_id: Option<Uuid>,
    /// The postmortem templates the rule names.
    pub template_ids: Vec<Uuid>,
}

/// The postmortem drafted for the incident (`PostmortemRules.getIncidentDraftPlan`): what the
/// first rule that matches it says, in the order people put them, or the project's defaults
/// with no rule set up. `None` when no rule matches it, or it is gone.
pub async fn postmortem_plan(
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
) -> Result<Option<PostmortemPlan>, sqlx::Error> {
    let sql = format!(
        r#"SELECT r."name", r."llmProviderId",
                  ARRAY(SELECT "incidentPostmortemTemplateId"
                          FROM "AIPostmortemRuleIncidentPostmortemTemplate"
                         WHERE "aiPostmortemRuleId" = r."_id") AS "templateIds",
                  {}
             FROM "AIPostmortemRule" r
            WHERE r."projectId" = $1 AND COALESCE(r."isEnabled", TRUE) AND r."deletedAt" IS NULL
            ORDER BY r."order" ASC, r."createdAt" ASC, r."_id" ASC"#,
        conditions_sql(POSTMORTEM_RULES, RuleEntity::Incident)
    );
    let rules = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .fetch_all(pool)
        .await?;
    let Some(incident) =
        RuleSubject::load(pool, project_id, RuleEntity::Incident, incident_id).await?
    else {
        return Ok(None);
    };
    if rules.is_empty() {
        return Ok(Some(PostmortemPlan::default()));
    }
    let evaluation = RuleEvaluation::of(POSTMORTEM_RULES.name, Some(project_id));
    for rule in &rules {
        let conditions = RuleConditions::of_row(rule)?;
        if evaluation.matches(|| conditions.matches(&incident)) {
            return Ok(Some(PostmortemPlan {
                rule_name: Some(rule.try_get("name")?),
                llm_provider_id: rule.try_get("llmProviderId")?,
                template_ids: rule.try_get("templateIds")?,
            }));
        }
    }
    Ok(None)
}

/// The service a problem of its telemetry was found in, as the rules of the Exceptions, Logs,
/// Metrics, Traces and Profiles products match on it. A problem of no known service matches
/// only rules without conditions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuleService {
    /// The service.
    pub id: Option<Uuid>,
    /// Its name.
    pub name: String,
    /// Its labels.
    pub label_ids: HashSet<Uuid>,
}

impl RuleService {
    /// The service that `row` names in `serviceId`, `serviceName` and `labelIds`.
    pub(crate) fn of_row(row: &sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("serviceId")?,
            name: row
                .try_get::<Option<String>, _>("serviceName")?
                .unwrap_or_default(),
            label_ids: row
                .try_get::<Vec<Uuid>, _>("labelIds")?
                .into_iter()
                .collect(),
        })
    }
}

impl Fields for RuleService {
    fn holds(&self, field: &str, id: Option<Uuid>) -> Option<bool> {
        match field {
            "services" => Some(id.is_some() && self.id == id),
            "serviceLabels" => Some(id.is_some_and(|id| self.label_ids.contains(&id))),
            _ => None,
        }
    }

    fn text(&self, field: &str) -> Option<&str> {
        (field == "serviceNamePattern").then_some(self.name.as_str())
    }
}

/// What an AI rule does with what it matches, as its form's Fix question asks it (`AiRuleFix`):
/// stored as `fixes` and `executionMode`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RuleFix {
    /// Investigates, and fixes nothing (`fixes` false).
    #[default]
    DoNotFix,
    /// Every fix waits for a person's approval (`executionMode` Suggest).
    AskFirst,
    /// Fixes without asking (`executionMode` FullAuto).
    WithoutAsking,
}

impl RuleFix {
    /// The answer a rule's columns give (`getAiRuleFix`): a rule fixes unless it was saved as
    /// one that does not (`doesAiRuleFix`), and asks first unless it runs fully on its own.
    pub fn of_columns(fixes: Option<bool>, execution_mode: Option<&str>) -> Self {
        if fixes == Some(false) {
            Self::DoNotFix
        } else if execution_mode == Some("FullAuto") {
            Self::WithoutAsking
        } else {
            Self::AskFirst
        }
    }
}

/// An AI rule about the problems of one product's telemetry (`TelemetryAiRuleFacts`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TelemetryRule {
    /// The rule.
    pub id: Uuid,
    /// Its name.
    pub name: String,
    /// Its project.
    project_id: Uuid,
    /// Whether what it matches is investigated.
    pub investigates: bool,
    /// Whether what it matches is fixed, and how.
    pub fix: RuleFix,
    /// How long a problem must have been there first, in minutes; 0 for not at all.
    pub wait_minutes: i32,
    /// The LLM provider it picks.
    pub llm_provider_id: Option<Uuid>,
    /// The code repositories its fixes may open in, as lower-case ids: none for every one.
    pub code_repository_ids: Vec<String>,
    /// The external MCP servers its investigations may use: none for every one.
    pub external_mcp_server_ids: HashSet<Uuid>,
    /// Its notes for OneUptime AI, when it has any.
    pub ai_context: Option<String>,
    criteria: Option<Value>,
    service_ids: HashSet<Uuid>,
    service_label_ids: HashSet<Uuid>,
    service_name_pattern: Option<String>,
}

impl TelemetryRule {
    /// Whether the rule matches the service (`TelemetryAiRules.doesServiceMatch`).
    fn matches(&self, service: &RuleService) -> bool {
        if let Some(criteria) = &self.criteria {
            return match conditions_of(criteria) {
                None => false,
                Some((conditions, _)) if conditions.is_empty() => true,
                Some((conditions, true)) => conditions.iter().all(|one| holds(one, service)),
                Some((conditions, false)) => conditions.iter().any(|one| holds(one, service)),
            };
        }
        (self.service_ids.is_empty() || service.id.is_some_and(|id| self.service_ids.contains(&id)))
            && (self.service_label_ids.is_empty()
                || !self.service_label_ids.is_disjoint(&service.label_ids))
            && holds_pattern(self.service_name_pattern.as_deref(), &service.name)
    }
}

/// What the rules say of a service's problems (`decideTelemetryAiWork`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryWork {
    /// Whether they are investigated.
    pub investigate: bool,
    /// Whether OneUptime AI fixes them, and how: never while the product's fix switch is off.
    pub fix: RuleFix,
    /// How long one must have been there first, in minutes.
    pub wait_minutes: i32,
    /// The LLM provider picked.
    pub llm_provider_id: Option<Uuid>,
    /// What an investigation may read: the investigating rules' repositories.
    pub investigation_repositories: CodeRepositoryAllowance,
    /// The external MCP servers an investigation may use: the investigating rules'.
    pub mcp_servers: McpServerAllowance,
    /// The notes an investigation reads after the project's: the investigating rules'.
    pub investigation_notes: Vec<AiContextRule>,
    /// Where a fix's pull request may open: the fixing rules' repositories.
    pub repositories: CodeRepositoryAllowance,
    /// The rules that have them fixed, whose notes a fix reads.
    pub fixing_rule_ids: Vec<Uuid>,
}

/// The repositories that rules allow together, given what each of them names
/// (`getCodeRepositoryAllowance`): every connected one where a rule names none, and none
/// without a rule.
pub(crate) fn repositories_named<'r>(
    rules: impl IntoIterator<Item = &'r Vec<String>>,
) -> CodeRepositoryAllowance {
    let named: Vec<Value> = rules
        .into_iter()
        .map(|ids| Value::from(ids.clone()))
        .collect();
    get_code_repository_allowance(true, &named.iter().map(Some).collect::<Vec<_>>())
}

/// The external MCP servers that rules allow together, given what each of them names
/// (`getExternalMcpServerAllowance`): every one of the project's where a rule names none, and
/// none without a rule.
pub(crate) fn mcp_servers_named<'r, S>(rules: impl IntoIterator<Item = S>) -> McpServerAllowance
where
    S: IntoIterator<Item = &'r Uuid>,
{
    let mut named = HashSet::new();
    for servers in rules {
        let mut servers = servers.into_iter().peekable();
        if servers.peek().is_none() {
            return McpServerAllowance::Every;
        }
        named.extend(servers.copied());
    }
    McpServerAllowance::Only(named)
}

/// The code repositories that the rule `r` of a statement names, but for deleted ones.
pub(crate) const NAMED_CODE_REPOSITORIES: &str = r#"ARRAY(SELECT c."_id" FROM "AutoRemediationRuleCodeRepository" j
                          JOIN "CodeRepository" c ON c."_id" = j."codeRepositoryId"
                         WHERE j."autoRemediationRuleId" = r."_id" AND c."deletedAt" IS NULL
                         ORDER BY c."_id") AS "codeRepositoryIds""#;

/// The external MCP servers that the rule `r` of a statement names, but for deleted ones.
const NAMED_MCP_SERVERS: &str = r#"ARRAY(SELECT m."_id" FROM "AutoRemediationRuleExternalMcpServer" j
                          JOIN "ExternalMcpServer" m ON m."_id" = j."externalMcpServerId"
                         WHERE j."autoRemediationRuleId" = r."_id" AND m."deletedAt" IS NULL)
                      AS "externalMcpServerIds""#;

/// The project's enabled rules about `trigger`'s problems (`Exception`, `Log`, ...), by name.
pub async fn telemetry_rules(
    pool: &PgPool,
    project_id: Uuid,
    trigger: &str,
) -> Result<Vec<TelemetryRule>, sqlx::Error> {
    let sql = format!(
        r#"SELECT r."_id", r."name", r."investigates", r."fixes",
                  r."executionMode"::text AS "executionMode",
                  r."onlyIfOpenAfterMinutes", r."llmProviderId", r."aiContext", r."criteria",
                  r."serviceNamePattern",
                  ARRAY(SELECT "serviceId" FROM "AutoRemediationRuleService"
                         WHERE "autoRemediationRuleId" = r."_id") AS "serviceIds",
                  ARRAY(SELECT "labelId" FROM "AutoRemediationRuleServiceLabel"
                         WHERE "autoRemediationRuleId" = r."_id") AS "serviceLabelIds",
                  {NAMED_CODE_REPOSITORIES},
                  {NAMED_MCP_SERVERS}
             FROM "AutoRemediationRule" r
            WHERE r."projectId" = $1 AND r."triggerEntityType" = $2
              AND COALESCE(r."isEnabled", TRUE) AND r."deletedAt" IS NULL
            ORDER BY r."name" ASC, r."_id" ASC"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(trigger)
        .fetch_all(pool)
        .await?;
    rows.iter()
        .map(|row| {
            let ids = |column: &str| -> Result<HashSet<Uuid>, sqlx::Error> {
                Ok(row.try_get::<Vec<Uuid>, _>(column)?.into_iter().collect())
            };
            let ai_context: Option<String> = row.try_get("aiContext")?;
            Ok(TelemetryRule {
                id: row.try_get("_id")?,
                name: row
                    .try_get::<Option<String>, _>("name")?
                    .unwrap_or_default(),
                project_id,
                investigates: row.try_get::<Option<bool>, _>("investigates")? == Some(true),
                fix: RuleFix::of_columns(
                    row.try_get("fixes")?,
                    row.try_get::<Option<String>, _>("executionMode")?
                        .as_deref(),
                ),
                wait_minutes: wait_minutes_of(row.try_get("onlyIfOpenAfterMinutes")?),
                llm_provider_id: row.try_get("llmProviderId")?,
                code_repository_ids: row
                    .try_get::<Vec<Uuid>, _>("codeRepositoryIds")?
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
                external_mcp_server_ids: ids("externalMcpServerIds")?,
                ai_context: read_ai_context(ai_context.as_deref()).map(str::to_string),
                criteria: row
                    .try_get::<Option<Value>, _>("criteria")?
                    .filter(|criteria| !criteria.is_null()),
                service_ids: ids("serviceIds")?,
                service_label_ids: ids("serviceLabelIds")?,
                service_name_pattern: row.try_get("serviceNamePattern")?,
            })
        })
        .collect()
}

/// What `rules` say of the problems of `service`, or `None` when none of them matches it
/// (`decideTelemetryAiWork`). With no rule set up, every problem is investigated at once, and
/// fixed without asking in any repository while the product's fix switch is on (`is_fix_on`).
/// Otherwise the matching rules decide: one that investigates has them investigated, and -
/// only while the switch is on - those that fix have them fixed, asking first when one of them
/// asks, or one that may match. An investigation reads the repositories and uses the MCP servers
/// that the investigating rules name, with their notes; a fix opens in the repositories that the
/// fixing ones name, and reads theirs.
pub fn telemetry_work(
    rules: &[TelemetryRule],
    service: &RuleService,
    is_fix_on: bool,
) -> Option<TelemetryWork> {
    if rules.is_empty() {
        return Some(TelemetryWork {
            investigate: true,
            fix: if is_fix_on {
                RuleFix::WithoutAsking
            } else {
                RuleFix::DoNotFix
            },
            wait_minutes: 0,
            llm_provider_id: None,
            investigation_repositories: EVERY_CODE_REPOSITORY,
            mcp_servers: McpServerAllowance::Every,
            investigation_notes: Vec::new(),
            repositories: if is_fix_on {
                EVERY_CODE_REPOSITORY
            } else {
                NO_CODE_REPOSITORY
            },
            fixing_rule_ids: Vec::new(),
        });
    }
    let project_id = rules.first().map(|rule| rule.project_id);
    let (matching, left_out) = RuleEvaluation::of(AI_RULES.name, project_id)
        .part(rules, |rule| answered(|| rule.matches(service)));
    let fixing: Vec<&TelemetryRule> = matching
        .iter()
        .copied()
        .filter(|rule| is_fix_on && rule.fix != RuleFix::DoNotFix)
        .collect();
    let fix = if fixing.is_empty() {
        RuleFix::DoNotFix
    } else if fixing
        .iter()
        .chain(&left_out)
        .any(|rule| rule.fix == RuleFix::AskFirst)
    {
        RuleFix::AskFirst
    } else {
        RuleFix::WithoutAsking
    };
    let investigating: Vec<&TelemetryRule> = matching
        .iter()
        .copied()
        .filter(|rule| rule.investigates)
        .collect();
    Some(TelemetryWork {
        wait_minutes: matching.iter().map(|rule| rule.wait_minutes).min()?,
        investigate: !investigating.is_empty(),
        fix,
        llm_provider_id: matching.iter().find_map(|rule| rule.llm_provider_id),
        investigation_repositories: repositories_named(
            investigating.iter().map(|rule| &rule.code_repository_ids),
        ),
        mcp_servers: mcp_servers_named(
            investigating
                .iter()
                .map(|rule| &rule.external_mcp_server_ids),
        ),
        investigation_notes: investigating
            .iter()
            .filter_map(|rule| {
                Some(AiContextRule {
                    id: rule.id,
                    name: rule.name.clone(),
                    ai_context: rule.ai_context.clone()?,
                })
            })
            .collect(),
        repositories: repositories_named(fixing.iter().map(|rule| &rule.code_repository_ids)),
        fixing_rule_ids: fixing.iter().map(|rule| rule.id).collect(),
    })
}

/// An AI rule that investigates, with what it says of the incidents or alerts it matches.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InvestigationRule {
    /// The rule.
    pub id: Uuid,
    /// Its name.
    pub name: String,
    /// What it matches on.
    pub conditions: RuleConditions,
    /// How long it waits before it investigates, in minutes; 0 for not at all.
    pub wait_minutes: i32,
    /// The LLM provider it picks.
    pub llm_provider_id: Option<Uuid>,
    /// Its notes for OneUptime AI, when it has any.
    pub ai_context: Option<String>,
    /// The external MCP servers it names; none for all of the project's.
    pub external_mcp_server_ids: HashSet<Uuid>,
    /// The code repositories it names, as lower-case ids; none for every connected one.
    pub code_repository_ids: Vec<String>,
}

/// What a project's AI rules that investigate say of one incident or alert
/// (`InvestigationRuleScope`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InvestigationScope {
    /// Whether OneUptime AI investigates it on its own.
    pub is_in_scope: bool,
    /// How many rules were read (0: none, and everything is in scope).
    pub rules_checked: usize,
    /// The shortest wait of the rules it matches, in minutes; 0 for none.
    pub wait_minutes: i32,
    /// The LLM provider of the first rule by name that it matches and that picks one.
    pub llm_provider_id: Option<Uuid>,
}

impl InvestigationScope {
    /// What holds with no rule set up, or none that could be read: everything is in scope, at
    /// once, on the project's provider.
    pub const fn without_rules() -> Self {
        Self {
            is_in_scope: true,
            rules_checked: 0,
            wait_minutes: 0,
            llm_provider_id: None,
        }
    }
}

/// The order that decides between rules: by name, then by id, as typed in lower case.
fn rule_order(rule: &InvestigationRule) -> (String, String) {
    (rule.name.to_lowercase(), rule.id.to_string())
}

/// A stored wait as a rule keeps it (`getInvestigationRuleWaitMinutes`).
fn wait_minutes_of(stored: Option<i32>) -> i32 {
    stored
        .unwrap_or(0)
        .clamp(0, MAX_INVESTIGATION_RULE_WAIT_MINUTES)
}

/// The project's enabled rules of one kind that investigate (`InvestigationRules.readRules`).
pub async fn investigation_rules(
    pool: &PgPool,
    project_id: Uuid,
    entity: RuleEntity,
) -> Result<Vec<InvestigationRule>, sqlx::Error> {
    let sql = format!(
        r#"SELECT r."_id", r."name", r."onlyIfOpenAfterMinutes", r."llmProviderId",
                  r."aiContext",
                  {NAMED_MCP_SERVERS},
                  {NAMED_CODE_REPOSITORIES},
                  {}
             FROM "AutoRemediationRule" r
            WHERE r."projectId" = $1 AND r."triggerEntityType" = $2
              AND COALESCE(r."isEnabled", TRUE) = TRUE
              AND COALESCE(r."investigates", FALSE) = TRUE
              AND r."deletedAt" IS NULL
            ORDER BY r."createdAt" DESC, r."_id" ASC
            LIMIT $3"#,
        conditions_sql(AI_RULES, entity)
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(entity.name())
        .bind(MAX_RULES_EVALUATED_PER_PROJECT)
        .fetch_all(pool)
        .await?;
    let mut rules = rows
        .iter()
        .map(|row| {
            let ai_context: Option<String> = row.try_get("aiContext")?;
            Ok(InvestigationRule {
                id: row.try_get("_id")?,
                name: row
                    .try_get::<Option<String>, _>("name")?
                    .unwrap_or_default(),
                conditions: RuleConditions::of_row(row)?,
                wait_minutes: wait_minutes_of(row.try_get("onlyIfOpenAfterMinutes")?),
                llm_provider_id: row.try_get("llmProviderId")?,
                ai_context: read_ai_context(ai_context.as_deref()).map(str::to_string),
                external_mcp_server_ids: row
                    .try_get::<Vec<Uuid>, _>("externalMcpServerIds")?
                    .into_iter()
                    .collect(),
                code_repository_ids: row
                    .try_get::<Vec<Uuid>, _>("codeRepositoryIds")?
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    rules.sort_by_cached_key(rule_order);
    Ok(rules)
}

/// Those of `rules` that match the incident or alert, and those that may: their patterns gave no
/// answer.
pub(crate) fn matching_rules<'r>(
    rules: &'r [InvestigationRule],
    subject: &RuleSubject,
) -> (Vec<&'r InvestigationRule>, Vec<&'r InvestigationRule>) {
    RuleEvaluation::of(AI_RULES.name, Some(subject.project_id))
        .part(rules, |rule| answered(|| rule.conditions.matches(subject)))
}

/// What the rules say of the incident or alert (`InvestigationRules.getScope`): with no rule,
/// everything is in scope; else what matches at least one of them is, after the shortest wait
/// of those it matches.
pub fn investigation_scope(
    rules: &[InvestigationRule],
    subject: &RuleSubject,
) -> InvestigationScope {
    if rules.is_empty() {
        return InvestigationScope::without_rules();
    }
    let (matching, _) = matching_rules(rules, subject);
    InvestigationScope {
        is_in_scope: !matching.is_empty(),
        rules_checked: rules.len(),
        wait_minutes: matching
            .iter()
            .map(|rule| rule.wait_minutes)
            .min()
            .unwrap_or(0),
        llm_provider_id: matching.iter().find_map(|rule| rule.llm_provider_id),
    }
}

/// The LLM provider the rules pick for the incident or alert, for a run no rule decided on
/// (`InvestigationRules.getSubjectLlmProviderId`); `None` - the project's provider - when none
/// picks one, or when they cannot be read.
pub async fn picked_llm_provider_id(
    pool: &PgPool,
    project_id: Uuid,
    entity: RuleEntity,
    subject_id: Uuid,
) -> Option<Uuid> {
    let read = async {
        let Some(subject) = RuleSubject::load(pool, project_id, entity, subject_id).await? else {
            return Ok(None);
        };
        let rules = investigation_rules(pool, project_id, entity).await?;
        let evaluation = RuleEvaluation::of(AI_RULES.name, Some(project_id));
        Ok::<_, sqlx::Error>(
            rules
                .iter()
                .filter(|rule| rule.llm_provider_id.is_some())
                .find(|rule| evaluation.matches(|| rule.conditions.matches(&subject)))
                .and_then(|rule| rule.llm_provider_id),
        )
    };
    read.await.unwrap_or_else(|error| {
        tracing::error!(%project_id, "AI: could not read which LLM provider the AI rules pick for an investigation; using the project's provider: {error}");
        None
    })
}

/// The notes of the rules that investigate the incident or alert and match it
/// (`AiContextReader.forIncident` and `forAlert`): what an investigation of it - or a question
/// about one - reads after the project's. None when they cannot be read: notes only add to
/// what a run knows.
pub async fn ai_context_rules(
    pool: &PgPool,
    project_id: Uuid,
    entity: RuleEntity,
    subject_id: Uuid,
) -> Vec<AiContextRule> {
    let read = async {
        let Some(subject) = RuleSubject::load(pool, project_id, entity, subject_id).await? else {
            return Ok(Vec::new());
        };
        let rules = investigation_rules(pool, project_id, entity).await?;
        let evaluation = RuleEvaluation::of(AI_RULES.name, Some(project_id));
        Ok::<_, sqlx::Error>(
            rules
                .into_iter()
                .filter(|rule| rule.ai_context.is_some())
                .filter(|rule| evaluation.matches(|| rule.conditions.matches(&subject)))
                .map(|rule| AiContextRule {
                    id: rule.id,
                    name: rule.name,
                    ai_context: rule.ai_context.unwrap_or_default(),
                })
                .collect(),
        )
    };
    read.await.unwrap_or_else(|error: sqlx::Error| {
        tracing::error!(%project_id, %subject_id, "AI: could not read which AI rules' AI context the subject matches; using the project's AI context alone: {error}");
        Vec::new()
    })
}

/// The external MCP servers an investigation of the incident or alert may use
/// (`getIncidentMcpServerAllowance`): with no rule, no matching rule or a matching one that
/// names none, all of the project's; else those the matching rules name. None when no rule
/// matches and one may: it might keep a server out.
fn mcp_servers_of(rules: &[InvestigationRule], subject: &RuleSubject) -> McpServerAllowance {
    let (matching, left_out) = matching_rules(rules, subject);
    if matching.is_empty() && left_out.is_empty() {
        return McpServerAllowance::Every;
    }
    mcp_servers_named(matching.iter().map(|rule| &rule.external_mcp_server_ids))
}

/// [`mcp_servers_of`] the project's rules, for an incident or alert. Rules that cannot be read
/// allow none: one of them might have kept a server out.
pub async fn mcp_server_allowance(
    pool: &PgPool,
    project_id: Uuid,
    entity: RuleEntity,
    subject_id: Uuid,
) -> McpServerAllowance {
    let read = async {
        let subject = RuleSubject::load(pool, project_id, entity, subject_id).await?;
        let rules = investigation_rules(pool, project_id, entity).await?;
        Ok::<_, sqlx::Error>(subject.map(|subject| mcp_servers_of(&rules, &subject)))
    };
    match read.await {
        Ok(allowance) => allowance.unwrap_or_else(|| McpServerAllowance::Only(HashSet::new())),
        Err(error) => {
            tracing::error!(%project_id, "AI: could not read which MCP servers the AI rules allow; the investigation uses none: {error}");
            McpServerAllowance::Only(HashSet::new())
        }
    }
}

/// What an investigation may use beside OneUptime's own data, and the notes it reads, as its AI
/// rules say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InvestigationAllowance {
    /// The code repositories it may read.
    pub(crate) code_repositories: CodeRepositoryAllowance,
    /// The project's external MCP servers it may use.
    pub(crate) mcp_servers: McpServerAllowance,
    /// The rules whose AI context it reads after the project's.
    pub(crate) ai_context_rules: Vec<AiContextRule>,
}

impl InvestigationAllowance {
    /// No code repository, no MCP server and no rule's notes.
    pub(crate) fn nothing() -> Self {
        Self {
            code_repositories: NO_CODE_REPOSITORY,
            mcp_servers: McpServerAllowance::Only(HashSet::new()),
            ai_context_rules: Vec::new(),
        }
    }
}

/// The code repositories an investigation of the incident or alert may read
/// (`getIncidentCodeRepositoryAllowance`): those the matching rules name, or every connected one
/// where one of them names none. With no rule, and with none that matches - a person started the
/// investigation - every connected one too, but none when a rule may match: it might keep one out.
fn code_repositories_of(
    rules: &[InvestigationRule],
    subject: &RuleSubject,
) -> CodeRepositoryAllowance {
    let (matching, left_out) = matching_rules(rules, subject);
    if matching.is_empty() && left_out.is_empty() {
        return EVERY_CODE_REPOSITORY;
    }
    repositories_named(matching.iter().map(|rule| &rule.code_repository_ids))
}

/// [`code_repositories_of`] the project's rules, for an incident or alert
/// (`InvestigationCodeRepositories`). None when it or the rules cannot be read: one of them
/// might have kept a repository out.
pub async fn code_repository_allowance(
    pool: &PgPool,
    project_id: Uuid,
    entity: RuleEntity,
    subject_id: Uuid,
) -> CodeRepositoryAllowance {
    let read = async {
        let subject = RuleSubject::load(pool, project_id, entity, subject_id).await?;
        let rules = investigation_rules(pool, project_id, entity).await?;
        Ok::<_, sqlx::Error>(subject.map(|subject| code_repositories_of(&rules, &subject)))
    };
    match read.await {
        Ok(allowance) => allowance.unwrap_or(NO_CODE_REPOSITORY),
        Err(error) => {
            tracing::error!(%project_id, %subject_id, "AI: could not read which code repositories the AI rules allow; investigating without code: {error}");
            NO_CODE_REPOSITORY
        }
    }
}

/// An AI rule that fixes what it matches, as the pull requests OneUptime AI opens on its own
/// read it (`RemediationRulePullRequestFacts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PullRequestRule {
    /// The rule.
    pub id: Uuid,
    /// Its name.
    pub name: String,
    /// Whether it opens a fix pull request when an investigation finds the cause in the code
    /// (`openCodeFixPullRequests`).
    pub opens_code_fix_pull_requests: bool,
    /// Whether it opens one for the telemetry an investigation lacked
    /// (`openTelemetryPullRequests`).
    pub opens_telemetry_pull_requests: bool,
    /// The code repositories it names, lower-cased: none is every connected one.
    pub code_repository_ids: Vec<String>,
    /// The LLM provider it picks.
    pub llm_provider_id: Option<Uuid>,
}

/// The project's enabled AI rules of one kind, as the pull requests OneUptime AI opens on its
/// own read them (`AutomaticFixPullRequestRules`): whether it has any, and those that fix the
/// incident or alert and match it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PullRequestRules {
    /// Whether the project has any enabled rule of this kind, investigating or fixing.
    pub rules_set_up: bool,
    /// Those that fix the incident or alert and match it.
    pub matching_rules: Vec<PullRequestRule>,
}

/// `RemediationRulePullRequests.getRulesForSignal`: the project's enabled AI rules about the
/// incident's (or alert's) kind - whether it has any, and the ones that fix it and match it -
/// or `None` when they cannot be read, or the record is gone: a pull request is a fix, and a
/// fix that cannot be checked against the rules that may keep it out is not made.
pub async fn pull_request_rules(
    pool: &PgPool,
    project_id: Uuid,
    entity: RuleEntity,
    subject_id: Uuid,
) -> Option<PullRequestRules> {
    let read = async {
        let sql = format!(
            r#"SELECT r."_id", r."name", r."fixes", r."openCodeFixPullRequests",
                      r."openTelemetryPullRequests", r."llmProviderId",
                      {NAMED_CODE_REPOSITORIES},
                      {}
                 FROM "AutoRemediationRule" r
                WHERE r."projectId" = $1 AND r."triggerEntityType" = $2
                  AND r."isEnabled" = TRUE AND r."deletedAt" IS NULL
                ORDER BY r."createdAt" DESC, r."_id" ASC
                LIMIT $3"#,
            conditions_sql(AI_RULES, entity)
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(project_id)
            .bind(entity.name())
            .bind(MAX_RULES_EVALUATED_PER_PROJECT)
            .fetch_all(pool)
            .await?;
        if rows.is_empty() {
            return Ok(Some(PullRequestRules::default()));
        }
        let Some(subject) = RuleSubject::load(pool, project_id, entity, subject_id).await? else {
            return Ok(None);
        };
        let mut matching_rules = Vec::new();
        let evaluation = RuleEvaluation::of(AI_RULES.name, Some(project_id));
        for row in &rows {
            // A rule fixes unless it was saved as one that does not (`doesAiRuleFix`).
            let fixes = row.try_get::<Option<bool>, _>("fixes")? != Some(false);
            let conditions = RuleConditions::of_row(row)?;
            if !fixes || !evaluation.matches(|| conditions.matches(&subject)) {
                continue;
            }
            matching_rules.push(PullRequestRule {
                id: row.try_get("_id")?,
                name: row
                    .try_get::<Option<String>, _>("name")?
                    .unwrap_or_default(),
                // Strictly true: a value that was not read never opens one.
                opens_code_fix_pull_requests: row
                    .try_get::<Option<bool>, _>("openCodeFixPullRequests")?
                    == Some(true),
                opens_telemetry_pull_requests: row
                    .try_get::<Option<bool>, _>("openTelemetryPullRequests")?
                    == Some(true),
                code_repository_ids: row
                    .try_get::<Vec<Uuid>, _>("codeRepositoryIds")?
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
                llm_provider_id: row.try_get("llmProviderId")?,
            });
        }
        Ok::<_, sqlx::Error>(Some(PullRequestRules {
            rules_set_up: true,
            matching_rules,
        }))
    };
    read.await.unwrap_or_else(|error| {
        tracing::error!(%project_id, "AI: could not read the AI rules for a pull request; none opens: {error}");
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    /// An incident of two monitors: 11 (labels 21, 22) and 12 (label 23).
    fn incident() -> RuleSubject {
        RuleSubject {
            project_id: id(9),
            entity: RuleEntity::Incident,
            title: "Checkout API is down".to_string(),
            description: "5xx from eu-west-1".to_string(),
            severity_id: Some(id(1)),
            label_ids: [id(31), id(32)].into(),
            monitors: vec![
                SubjectMonitor {
                    id: id(11),
                    label_ids: [id(21), id(22)].into(),
                },
                SubjectMonitor {
                    id: id(12),
                    label_ids: [id(23)].into(),
                },
            ],
        }
    }

    fn with_criteria(condition: &str, filters: Value) -> RuleConditions {
        RuleConditions {
            criteria: Some(json!({
                "schemaVersion": 1,
                "filterCondition": condition,
                "filters": filters,
            })),
            ..RuleConditions::default()
        }
    }

    fn filter(field: &str, operator: &str, value: Value) -> Value {
        json!({ "field": field, "operator": operator, "value": value })
    }

    #[test]
    fn a_rule_without_conditions_matches_everything() {
        assert!(RuleConditions::default().matches(&incident()));
        assert!(with_criteria("All", json!([])).matches(&incident()));
    }

    #[test]
    fn every_column_that_is_set_must_hold() {
        let subject = incident();
        let rule = |change: fn(&mut RuleConditions)| {
            let mut conditions = RuleConditions::default();
            change(&mut conditions);
            conditions.matches(&subject)
        };
        assert!(rule(|c| c.monitor_ids = [id(12), id(99)].into()));
        assert!(!rule(|c| c.monitor_ids = [id(99)].into()));
        assert!(rule(|c| c.severity_ids = [id(1)].into()));
        assert!(!rule(|c| c.severity_ids = [id(2)].into()));
        assert!(rule(|c| c.label_ids = [id(32)].into()));
        assert!(!rule(|c| c.label_ids = [id(21)].into()));
        assert!(rule(|c| c.monitor_label_ids = [id(23)].into()));
        assert!(!rule(|c| c.monitor_label_ids = [id(31)].into()));
        assert!(rule(|c| c.title_pattern = Some("^checkout".to_string())));
        assert!(!rule(|c| c.title_pattern = Some("payments".to_string())));
        assert!(!rule(|c| c.title_pattern = Some("[unclosed".to_string())));
        // JavaScript's syntax, as Node read a rule's pattern: an inline flag is no regular
        // expression, `[^]` is any character, and a look-ahead runs.
        assert!(!rule(|c| c.title_pattern = Some("(?i)checkout".to_string())));
        assert!(rule(|c| c.title_pattern = Some("API[^]is".to_string())));
        assert!(rule(
            |c| c.title_pattern = Some("^checkout(?= api)".to_string())
        ));
        assert!(rule(
            |c| c.description_pattern = Some("eu-(west|north)".to_string())
        ));
        // Two that hold and one that does not.
        assert!(!rule(|c| {
            c.severity_ids = [id(1)].into();
            c.label_ids = [id(31)].into();
            c.title_pattern = Some("payments".to_string());
        }));
    }

    #[test]
    fn criteria_decide_alone_and_the_form_saves_them() {
        let subject = incident();
        // The columns are read only without criteria: an old rule's column the form cleared.
        let mut rule = with_criteria(
            "All",
            json!([filter("labels", "HasAnyOf", json!([id(31).to_string()]))]),
        );
        rule.title_pattern = Some("payments".to_string());
        assert!(rule.matches(&subject));
        for (field, operator, value, expected) in [
            ("labels", "HasAnyOf", json!([id(99).to_string()]), false),
            (
                "labels",
                "HasAllOf",
                json!([id(31).to_string(), id(32).to_string()]),
                true,
            ),
            (
                "labels",
                "HasAllOf",
                json!([id(31).to_string(), id(99).to_string()]),
                false,
            ),
            ("labels", "HasNoneOf", json!([id(99).to_string()]), true),
            ("labels", "HasNoneOf", json!([id(32).to_string()]), false),
            ("monitors", "HasAnyOf", json!([id(12).to_string()]), true),
            (
                "incidentSeverities",
                "HasAnyOf",
                json!([id(1).to_string()]),
                true,
            ),
            (
                "incidentSeverities",
                "HasNoneOf",
                json!([id(1).to_string()]),
                false,
            ),
            // An alert's field says nothing of an incident.
            (
                "alertSeverities",
                "HasAnyOf",
                json!([id(1).to_string()]),
                false,
            ),
            (
                "alertSeverities",
                "HasNoneOf",
                json!([id(9).to_string()]),
                false,
            ),
            (
                "titlePattern",
                "Equals",
                json!("checkout api IS down"),
                true,
            ),
            ("titlePattern", "Equals", json!("checkout"), false),
            ("titlePattern", "NotEquals", json!("checkout"), true),
            ("titlePattern", "Contains", json!("API"), true),
            ("titlePattern", "DoesNotContain", json!("api"), false),
            ("titlePattern", "StartsWith", json!("Check"), true),
            ("titlePattern", "EndsWith", json!("DOWN"), true),
            ("titlePattern", "MatchesPattern", json!("api.*down$"), true),
            // A wildcard is one of the whole title, as Node made it a regular expression of it.
            ("titlePattern", "MatchesPattern", json!("*api*down"), true),
            ("titlePattern", "MatchesPattern", json!("*api"), false),
            (
                "titlePattern",
                "DoesNotMatchPattern",
                json!("checkout*"),
                false,
            ),
            ("titlePattern", "MatchesPattern", json!("API[^]is"), true),
            (
                "titlePattern",
                "DoesNotMatchPattern",
                json!("api.*down$"),
                false,
            ),
            ("descriptionPattern", "Contains", json!("eu-west"), true),
            ("somethingElse", "Contains", json!("x"), false),
            ("somethingElse", "DoesNotContain", json!("x"), false),
        ] {
            assert_eq!(
                with_criteria("All", json!([filter(field, operator, value.clone())]))
                    .matches(&subject),
                expected,
                "{field} {operator} {value}"
            );
        }
    }

    #[test]
    fn all_needs_every_condition_and_any_needs_one() {
        let subject = incident();
        let filters = json!([
            filter("titlePattern", "Contains", json!("checkout")),
            filter("labels", "HasAnyOf", json!([id(99).to_string()])),
        ]);
        assert!(!with_criteria("All", filters.clone()).matches(&subject));
        assert!(with_criteria("Any", filters).matches(&subject));
    }

    #[test]
    fn conditions_on_monitors_and_their_labels_are_about_one_monitor() {
        let subject = incident();
        let has = |label: u128| filter("monitorLabels", "HasAnyOf", json!([id(label).to_string()]));
        assert!(with_criteria("All", json!([has(21), has(22)])).matches(&subject));
        // Each label is on one of the monitors, but no monitor carries both.
        assert!(!with_criteria("All", json!([has(21), has(23)])).matches(&subject));
        assert!(with_criteria("Any", json!([has(99), has(23)])).matches(&subject));
        assert!(!with_criteria(
            "All",
            json!([filter(
                "monitorLabels",
                "HasAllOf",
                json!([id(21).to_string(), id(23).to_string()])
            )])
        )
        .matches(&subject));
        // "None of": of every monitor, not of one of them.
        let none = |label: u128| {
            json!([filter(
                "monitorLabels",
                "HasNoneOf",
                json!([id(label).to_string()])
            )])
        };
        assert!(!with_criteria("All", none(23)).matches(&subject));
        assert!(with_criteria("All", none(99)).matches(&subject));
        // Which monitor it is, too: label 23 is on monitor 12 alone.
        let names = |operator: &str, monitors: &[u128]| {
            let ids: Vec<Uuid> = monitors.iter().map(|monitor| id(*monitor)).collect();
            filter("monitors", operator, json!(ids))
        };
        for (named, expected) in [
            (names("HasAnyOf", &[12]), true),
            (names("HasAnyOf", &[11]), false),
            (names("HasAllOf", &[11]), false),
            // The incident has both, and one of its monitors has the label.
            (names("HasAllOf", &[11, 12]), true),
        ] {
            let rule = with_criteria("All", json!([named, has(23)]));
            assert_eq!(rule.matches(&subject), expected, "{named}");
        }
        for (monitor, expected) in [(12, true), (11, false)] {
            let rule = RuleConditions {
                monitor_ids: [id(monitor)].into(),
                monitor_label_ids: [id(23)].into(),
                ..RuleConditions::default()
            };
            assert_eq!(rule.matches(&subject), expected, "{monitor}");
        }
    }

    #[test]
    fn malformed_criteria_match_nothing() {
        let subject = incident();
        for criteria in [
            json!("x"),
            json!({}),
            json!({ "schemaVersion": 2, "filterCondition": "All", "filters": [] }),
            json!({ "schemaVersion": 1, "filterCondition": "Some", "filters": [] }),
            json!({ "schemaVersion": 1, "filterCondition": "All", "filters": {} }),
            json!({ "schemaVersion": 1, "filterCondition": "All", "filters": [], "extra": 1 }),
            json!({ "schemaVersion": 1, "filterCondition": "All", "filters": [], "isEnabled": "no" }),
            json!({ "schemaVersion": 1, "filterCondition": "Any", "filters": [
                filter("titlePattern", "Contains", json!("checkout")),
                filter("labels", "HasAnyOf", json!([])),
            ] }),
            json!({ "schemaVersion": 1, "filterCondition": "All", "filters": [
                filter("titlePattern", "MatchesPattern", json!("[unclosed")),
            ] }),
            json!({ "schemaVersion": 1, "filterCondition": "All", "filters": [
                filter("titlePattern", "Sounds", json!("like")),
            ] }),
        ] {
            let rule = RuleConditions {
                criteria: Some(criteria.clone()),
                ..RuleConditions::default()
            };
            assert!(!rule.matches(&subject), "{criteria}");
        }
        // With a logical state, as a rule that names only relations is saved.
        let kept = json!({ "schemaVersion": 1, "filterCondition": "All", "filters": [], "isEnabled": true });
        assert!(RuleConditions {
            criteria: Some(kept),
            ..RuleConditions::default()
        }
        .matches(&subject));
    }

    #[test]
    fn the_rules_decide_the_scope_the_wait_and_the_provider() {
        let subject = incident();
        let rule = |n: u128, name: &str, title: Option<&str>, wait: i32, provider: Option<u128>| {
            InvestigationRule {
                id: id(n),
                name: name.to_string(),
                conditions: RuleConditions {
                    title_pattern: title.map(str::to_string),
                    ..RuleConditions::default()
                },
                wait_minutes: wait,
                llm_provider_id: provider.map(id),
                ai_context: None,
                external_mcp_server_ids: HashSet::new(),
                code_repository_ids: Vec::new(),
            }
        };
        assert_eq!(
            investigation_scope(&[], &subject),
            InvestigationScope::without_rules()
        );
        let others = [rule(1, "a", Some("payments"), 0, Some(71))];
        assert_eq!(
            investigation_scope(&others, &subject),
            InvestigationScope {
                is_in_scope: false,
                rules_checked: 1,
                wait_minutes: 0,
                llm_provider_id: None,
            }
        );
        let rules = [
            rule(1, "a", Some("payments"), 0, Some(71)),
            rule(2, "b", Some("checkout"), 30, None),
            rule(3, "c", None, 10, Some(73)),
            rule(4, "d", None, 20, Some(74)),
        ];
        assert_eq!(
            investigation_scope(&rules, &subject),
            InvestigationScope {
                is_in_scope: true,
                rules_checked: 4,
                wait_minutes: 10,
                llm_provider_id: Some(id(73)),
            }
        );
    }

    #[test]
    fn the_matching_rules_name_the_mcp_servers() {
        let subject = incident();
        let rule = |title: &str, servers: &[u128]| InvestigationRule {
            conditions: RuleConditions {
                title_pattern: Some(title.to_string()),
                ..RuleConditions::default()
            },
            external_mcp_server_ids: servers.iter().map(|n| id(*n)).collect(),
            ..InvestigationRule::default()
        };
        assert_eq!(mcp_servers_of(&[], &subject), McpServerAllowance::Every);
        assert_eq!(
            mcp_servers_of(&[rule("payments", &[81])], &subject),
            McpServerAllowance::Every
        );
        assert_eq!(
            mcp_servers_of(
                &[
                    rule("payments", &[81]),
                    rule("checkout", &[82]),
                    rule("down", &[83])
                ],
                &subject
            ),
            McpServerAllowance::Only([id(82), id(83)].into())
        );
        assert_eq!(
            mcp_servers_of(&[rule("checkout", &[82]), rule("down", &[])], &subject),
            McpServerAllowance::Every
        );
    }

    #[test]
    fn the_matching_rules_name_the_code_repositories() {
        let subject = incident();
        let rule = |title: &str, repositories: &[&str]| InvestigationRule {
            conditions: RuleConditions {
                title_pattern: Some(title.to_string()),
                ..RuleConditions::default()
            },
            code_repository_ids: repositories.iter().map(ToString::to_string).collect(),
            ..InvestigationRule::default()
        };
        // No rule, or none that matches: only a person starts that investigation.
        assert_eq!(code_repositories_of(&[], &subject), EVERY_CODE_REPOSITORY);
        assert_eq!(
            code_repositories_of(&[rule("payments", &["billing"])], &subject),
            EVERY_CODE_REPOSITORY
        );
        // Those that any matching rule names, each once.
        assert_eq!(
            code_repositories_of(
                &[
                    rule("payments", &["billing"]),
                    rule("checkout", &["shop", "search"]),
                    rule("down", &["shop", "website"]),
                ],
                &subject
            ),
            CodeRepositoryAllowance {
                is_every_repository: false,
                repository_ids: ["shop", "search", "website"].map(String::from).to_vec(),
            }
        );
        // One that names none allows them all.
        assert_eq!(
            code_repositories_of(&[rule("checkout", &["shop"]), rule("down", &[])], &subject),
            EVERY_CODE_REPOSITORY
        );
    }

    /// Such a rule does nothing, but what it may restrict stays restricted.
    #[test]
    fn a_rule_without_an_answer_keeps_out_what_it_may_restrict() {
        // A pattern that takes longer on this text than a pattern may.
        let (slow, text) = ("b(?=a)(?:a?){900}", format!("b{}", "a".repeat(6_000)));
        let subject = RuleSubject {
            description: text.clone(),
            ..incident()
        };
        for operator in ["MatchesPattern", "DoesNotMatchPattern"] {
            let filters = json!([filter("descriptionPattern", operator, json!(slow))]);
            let conditions = with_criteria("All", filters);
            assert!(!conditions.matches(&subject), "{operator}");
        }
        let rules = [InvestigationRule {
            conditions: RuleConditions {
                description_pattern: Some(slow.to_string()),
                ..RuleConditions::default()
            },
            ..InvestigationRule::default()
        }];
        assert!(!investigation_scope(&rules, &subject).is_in_scope);
        assert_eq!(
            mcp_servers_of(&rules, &subject),
            McpServerAllowance::Only(HashSet::new())
        );
        assert_eq!(code_repositories_of(&rules, &subject), NO_CODE_REPOSITORY);

        let service = RuleService {
            id: Some(id(1)),
            name: text,
            label_ids: HashSet::new(),
        };
        let unattended = TelemetryRule {
            fix: RuleFix::WithoutAsking,
            ..TelemetryRule::default()
        };
        let asking = TelemetryRule {
            fix: RuleFix::AskFirst,
            service_name_pattern: Some(slow.to_string()),
            ..TelemetryRule::default()
        };
        let rules = [unattended, asking];
        let fix =
            |rules: &[TelemetryRule]| telemetry_work(rules, &service, true).map(|work| work.fix);
        assert_eq!(fix(&rules[..1]), Some(RuleFix::WithoutAsking));
        assert_eq!(fix(&rules), Some(RuleFix::AskFirst));
        assert_eq!(fix(&rules[1..]), None);
    }

    #[test]
    fn a_stored_wait_is_held_to_a_day() {
        assert_eq!(wait_minutes_of(None), 0);
        assert_eq!(wait_minutes_of(Some(-5)), 0);
        assert_eq!(wait_minutes_of(Some(15)), 15);
        assert_eq!(wait_minutes_of(Some(100_000)), 1_440);
    }

    #[test]
    fn a_rules_fix_is_read_from_its_two_columns() {
        assert_eq!(
            RuleFix::of_columns(Some(false), Some("FullAuto")),
            RuleFix::DoNotFix
        );
        assert_eq!(
            RuleFix::of_columns(Some(true), Some("FullAuto")),
            RuleFix::WithoutAsking
        );
        assert_eq!(
            RuleFix::of_columns(Some(true), Some("Suggest")),
            RuleFix::AskFirst
        );
        // A rule fixes unless saved as one that does not, and asks unless it runs on its own.
        assert_eq!(RuleFix::of_columns(None, None), RuleFix::AskFirst);
    }

    #[test]
    fn a_products_problems_are_fixed_only_while_its_fix_switch_is_on_and_as_its_rules_say() {
        let service = RuleService {
            id: Some(id(1)),
            name: "checkout".to_string(),
            label_ids: HashSet::new(),
        };
        let only = |repositories: &[&str]| CodeRepositoryAllowance {
            is_every_repository: false,
            repository_ids: repositories.iter().map(ToString::to_string).collect(),
        };
        let work =
            |read: CodeRepositoryAllowance, fix: RuleFix, repositories: CodeRepositoryAllowance| {
                Some(TelemetryWork {
                    investigate: read != NO_CODE_REPOSITORY,
                    fix,
                    wait_minutes: 0,
                    llm_provider_id: None,
                    mcp_servers: if read == NO_CODE_REPOSITORY {
                        McpServerAllowance::Only(HashSet::new())
                    } else {
                        McpServerAllowance::Every
                    },
                    investigation_repositories: read,
                    investigation_notes: Vec::new(),
                    repositories,
                    fixing_rule_ids: Vec::new(),
                })
            };
        // Which rules they are is the next test's.
        let decided = |rules: &[TelemetryRule], is_fix_on: bool| {
            telemetry_work(rules, &service, is_fix_on).map(|work| TelemetryWork {
                fixing_rule_ids: Vec::new(),
                ..work
            })
        };
        // No rule: investigated at once, and fixed without asking anywhere while the switch is
        // on.
        assert_eq!(
            decided(&[], true),
            work(
                EVERY_CODE_REPOSITORY,
                RuleFix::WithoutAsking,
                EVERY_CODE_REPOSITORY
            )
        );
        assert_eq!(
            decided(&[], false),
            work(EVERY_CODE_REPOSITORY, RuleFix::DoNotFix, NO_CODE_REPOSITORY)
        );
        let rule = |fix: RuleFix, investigates: bool, repositories: &[&str]| TelemetryRule {
            investigates,
            fix,
            code_repository_ids: repositories.iter().map(ToString::to_string).collect(),
            ..TelemetryRule::default()
        };
        // Rules that fix without asking, in the repositories they name together.
        let fixing = [
            rule(RuleFix::WithoutAsking, false, &["a"]),
            rule(RuleFix::WithoutAsking, false, &["b"]),
        ];
        assert_eq!(
            decided(&fixing, true),
            work(
                NO_CODE_REPOSITORY,
                RuleFix::WithoutAsking,
                only(&["a", "b"])
            )
        );
        // One of them asking first has every fix wait for a person; one naming none allows all.
        let asking = [
            rule(RuleFix::WithoutAsking, true, &["a"]),
            rule(RuleFix::AskFirst, false, &[]),
        ];
        assert_eq!(
            decided(&asking, true),
            work(only(&["a"]), RuleFix::AskFirst, EVERY_CODE_REPOSITORY)
        );
        // An investigation reads what the investigating rules name together, and a fix opens
        // where the fixing ones do.
        let apart = [
            rule(RuleFix::DoNotFix, true, &["a"]),
            rule(RuleFix::DoNotFix, true, &["b"]),
            rule(RuleFix::WithoutAsking, false, &["c"]),
        ];
        assert_eq!(
            decided(&apart, true),
            work(only(&["a", "b"]), RuleFix::WithoutAsking, only(&["c"]))
        );
        // The switch off, the same rules fix nothing.
        assert_eq!(
            decided(&fixing, false),
            work(NO_CODE_REPOSITORY, RuleFix::DoNotFix, NO_CODE_REPOSITORY)
        );
        // Rules set up, none that matches: nothing at all.
        let elsewhere = TelemetryRule {
            service_ids: HashSet::from([id(2)]),
            ..rule(RuleFix::WithoutAsking, true, &[])
        };
        assert_eq!(decided(&[elsewhere], true), None);
    }

    #[test]
    fn a_products_problem_is_worked_on_with_the_notes_of_the_rules_that_have_it_worked_on() {
        let service = RuleService {
            id: Some(id(1)),
            name: "checkout".to_string(),
            label_ids: HashSet::new(),
        };
        let rule = |n: u128, investigates: bool, fix: RuleFix, notes: Option<&str>| TelemetryRule {
            id: id(n),
            name: format!("Rule {n}"),
            investigates,
            fix,
            ai_context: notes.map(str::to_string),
            ..TelemetryRule::default()
        };
        let elsewhere = TelemetryRule {
            service_ids: HashSet::from([id(2)]),
            ..rule(5, true, RuleFix::WithoutAsking, Some("Not this service."))
        };
        let rules = [
            rule(1, true, RuleFix::DoNotFix, Some("Ask the checkout team.")),
            rule(2, true, RuleFix::WithoutAsking, None),
            rule(
                3,
                false,
                RuleFix::WithoutAsking,
                Some("Fix it in the shop."),
            ),
            rule(4, false, RuleFix::DoNotFix, Some("Nothing to do.")),
            elsewhere,
        ];
        let of = |rules: &[TelemetryRule], is_fix_on: bool| {
            telemetry_work(rules, &service, is_fix_on)
                .map(|work| (work.investigation_notes, work.fixing_rule_ids))
        };
        let notes = vec![AiContextRule {
            id: id(1),
            name: "Rule 1".to_string(),
            ai_context: "Ask the checkout team.".to_string(),
        }];
        assert_eq!(of(&rules, true), Some((notes.clone(), vec![id(2), id(3)])));
        // The switch off, none of them has it fixed.
        assert_eq!(of(&rules, false), Some((notes, Vec::new())));
        assert_eq!(of(&[], true), Some((Vec::new(), Vec::new())));
    }

    #[test]
    fn a_products_problem_is_investigated_with_the_mcp_servers_its_rules_name() {
        let service = RuleService {
            id: Some(id(1)),
            name: "checkout".to_string(),
            label_ids: HashSet::new(),
        };
        let rule = |investigates: bool, servers: &[u128]| TelemetryRule {
            investigates,
            external_mcp_server_ids: servers.iter().map(|n| id(*n)).collect(),
            ..TelemetryRule::default()
        };
        let allowed = |rules: &[TelemetryRule]| {
            telemetry_work(rules, &service, true).map(|work| work.mcp_servers)
        };
        let every = Some(McpServerAllowance::Every);
        let only = |servers: &[u128]| {
            let servers = servers.iter().map(|n| id(*n)).collect();
            Some(McpServerAllowance::Only(servers))
        };
        // No rule, or one that names none.
        assert_eq!(allowed(&[]), every);
        assert_eq!(allowed(&[rule(true, &[])]), every);
        // Those of every rule that investigates it, and of no other.
        assert_eq!(allowed(&[rule(true, &[81])]), only(&[81]));
        assert_eq!(
            allowed(&[rule(true, &[81]), rule(true, &[82]), rule(false, &[83])]),
            only(&[81, 82])
        );
        assert_eq!(allowed(&[rule(true, &[81]), rule(true, &[])]), every);
        // With only rules that fix it, nobody investigates it.
        assert_eq!(allowed(&[rule(false, &[81])]), only(&[]));
        assert_eq!(allowed(&[rule(false, &[])]), only(&[]));
    }
}

#[cfg(test)]
#[path = "ai_rules_tests.rs"]
pub(crate) mod coverage_tests;
