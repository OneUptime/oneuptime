//! The JSON columns whose value names records (Node's `getJsonReferenceColumns`): a cost
//! group's and a budget's rules, an incident grouping rule's role assignments, and a security
//! playbook's steps and detection rules. Each reader is the Node service's `getReferences`.

use crate::project_references::{resolve_reference_id, ProjectScopedReference};
use crate::query::validate_uuid;
use ou_config::each_once;
use ou_config::js::number_to_string as js_number_text;
use serde_json::{Map, Value};
use std::borrow::Cow;

/// Reads the records a JSON column's value names.
pub type JsonReferenceReader = fn(&Value) -> Vec<ProjectScopedReference>;

/// The reader of the JSON column `column` of `table`, if its value names records.
pub fn json_reference_reader(table: &str, column: &str) -> Option<JsonReferenceReader> {
    match (table, column) {
        ("AIAgentTaskPullRequest", "aiRunId") => Some(ai_run_id_reference),
        ("OnCallDutyPolicyTimeLog", "onCallDutyPolicyId") => {
            Some(time_log_on_call_policy_reference)
        }
        ("OnCallDutyPolicyTimeLog", "onCallDutyPolicyEscalationRuleId") => {
            Some(time_log_escalation_rule_reference)
        }
        ("OnCallDutyPolicyTimeLog", "onCallDutyPolicyScheduleId") => {
            Some(time_log_schedule_reference)
        }
        ("OnCallDutyPolicyTimeLog", "teamId") => Some(time_log_team_reference),
        ("CloudCostGroup", "rules") | ("CloudBudget", "filterRules") => {
            Some(cloud_cost_rule_references)
        }
        ("IncidentGroupingRule", "episodeMemberRoleAssignments") => {
            Some(role_assignment_references)
        }
        ("SecurityPlaybook", "steps") => Some(playbook_step_references),
        ("SecurityPlaybook", "detectionRuleIds") => Some(detection_rule_references),
        _ => None,
    }
}

/// JavaScript's `trim()`.
fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

/// `ObjectID.isValidUUID`: a UUID in either case.
fn is_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// A list Node reads with `JSON.parse` when it is text; none when it is not a list.
fn parsed_list(value: &Value) -> Cow<'_, [Value]> {
    match value {
        Value::String(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Array(items)) => Cow::Owned(items),
            _ => Cow::Borrowed(&[]),
        },
        Value::Array(items) => Cow::Borrowed(items),
        _ => Cow::Borrowed(&[]),
    }
}

/// A rule's condition, as Node's `readCloudCostRules` reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudCostRuleCondition {
    /// What it tests (`CloudCostRuleField`).
    pub field: &'static str,
    /// How (`CloudCostRuleOperator`).
    pub operator: &'static str,
    /// The tag's key, for a tag.
    pub key: Option<String>,
    /// The values, an ID field's in lower case, each once.
    pub values: Vec<String>,
}

/// A cost rule: a cost matches when it matches every condition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudCostRule {
    /// Its conditions.
    pub conditions: Vec<CloudCostRuleCondition>,
}

/// `CloudCostRuleField`, in Node's order.
const CLOUD_COST_RULE_FIELDS: [&str; 12] = [
    "account",
    "provider",
    "service",
    "region",
    "resource",
    "tag",
    "ownerTeam",
    "label",
    "environment",
    "app",
    "kubernetesCluster",
    "kubernetesNamespace",
];

/// `CLOUD_COST_ID_FIELDS`, with the record each names (`FIELD_REFERENCES`).
const CLOUD_COST_ID_FIELDS: [(&str, &str, &str); 6] = [
    ("account", "Cloud Account", "CloudAccount"),
    ("ownerTeam", "Team", "Team"),
    ("label", "Label", "Label"),
    ("environment", "App Platforms Environment", "CloudResource"),
    ("app", "App", "CloudApp"),
    (
        "kubernetesCluster",
        "Kubernetes Cluster",
        "KubernetesCluster",
    ),
];

const TEXT_OPERATORS: [&str; 6] = [
    "is",
    "isNot",
    "contains",
    "doesNotContain",
    "startsWith",
    "endsWith",
];
const CHOICE_OPERATORS: [&str; 2] = ["is", "isNot"];
const TAG_OPERATORS: [&str; 8] = [
    "is",
    "isNot",
    "contains",
    "doesNotContain",
    "startsWith",
    "endsWith",
    "exists",
    "doesNotExist",
];
const CLOUD_COST_MAX_RULES_PER_GROUP: usize = 25;
const CLOUD_COST_MAX_CONDITIONS_PER_RULE: usize = 20;
const CLOUD_COST_MAX_VALUES_PER_CONDITION: usize = 200;
const CLOUD_COST_RULE_VALUE_MAX_LENGTH: usize = 1024;
const CLOUD_COST_TAG_KEY_MAX_LENGTH: usize = 128;
const CLOUD_COST_TAG_VALUE_MAX_LENGTH: usize = 256;

/// `CLOUD_COST_FIELD_OPERATORS`: the operators a field takes.
fn field_operators(field: &str) -> &'static [&'static str] {
    match field {
        "service" | "region" | "resource" | "kubernetesNamespace" => &TEXT_OPERATORS,
        "tag" => &TAG_OPERATORS,
        _ => &CHOICE_OPERATORS,
    }
}

/// Node's `readCloudCostRules`: a group's rules as the allocation reads them, or why they are
/// not rules, in Node's words.
pub fn read_cloud_cost_rules(value: &Value) -> Result<Vec<CloudCostRule>, String> {
    let rules = match value {
        Value::Null => return Ok(Vec::new()),
        Value::Array(rules) => rules,
        _ => return Err(
            "A cost group's rules must be a list. Send each rule as an object with its conditions."
                .to_string(),
        ),
    };
    if rules.len() > CLOUD_COST_MAX_RULES_PER_GROUP {
        return Err(format!(
            "A cost group can have at most {CLOUD_COST_MAX_RULES_PER_GROUP} rules. Combine some of them, or split the group in two."
        ));
    }
    rules
        .iter()
        .enumerate()
        .map(|(index, rule)| read_rule(rule, index + 1))
        .collect()
}

fn read_rule(rule: &Value, rule_number: usize) -> Result<CloudCostRule, String> {
    let Some(conditions) = rule
        .as_object()
        .and_then(|rule| rule.get("conditions"))
        .and_then(Value::as_array)
    else {
        return Err(format!(
            "Rule {rule_number} must be an object with a list of conditions."
        ));
    };
    if conditions.is_empty() {
        return Err(format!(
            "Rule {rule_number} has no conditions. Add a condition, or remove the rule."
        ));
    }
    if conditions.len() > CLOUD_COST_MAX_CONDITIONS_PER_RULE {
        return Err(format!(
            "Rule {rule_number} can have at most {CLOUD_COST_MAX_CONDITIONS_PER_RULE} conditions."
        ));
    }
    let conditions = conditions
        .iter()
        .enumerate()
        .map(|(index, condition)| {
            read_condition(
                condition,
                &format!("Rule {rule_number}, condition {}", index + 1),
            )
        })
        .collect::<Result<_, _>>()?;
    Ok(CloudCostRule { conditions })
}

fn read_condition(condition: &Value, prefix: &str) -> Result<CloudCostRuleCondition, String> {
    let Some(condition) = condition.as_object() else {
        return Err(format!(
            "{prefix} must be an object with a field, an operator and values."
        ));
    };
    let field = condition.get("field").and_then(Value::as_str);
    let Some(field) = CLOUD_COST_RULE_FIELDS
        .into_iter()
        .find(|known| Some(*known) == field)
    else {
        return Err(format!(
            "{prefix} has no field OneUptime knows. Use one of: {}.",
            CLOUD_COST_RULE_FIELDS.join(", ")
        ));
    };
    let operators = field_operators(field);
    let operator = condition.get("operator").and_then(Value::as_str);
    let Some(operator) = operators
        .iter()
        .copied()
        .find(|known| Some(*known) == operator)
    else {
        return Err(format!(
            "{prefix} cannot use that operator on {field}. Use one of: {}.",
            operators.join(", ")
        ));
    };
    let key = match field {
        "tag" => Some(read_tag_key(condition, prefix)?),
        _ => None,
    };
    if operator == "exists" || operator == "doesNotExist" {
        return Ok(CloudCostRuleCondition {
            field,
            operator,
            key,
            values: Vec::new(),
        });
    }
    let values = read_values(condition.get("values"), field, prefix)?;
    Ok(CloudCostRuleCondition {
        field,
        operator,
        key,
        values,
    })
}

fn read_tag_key(condition: &Map<String, Value>, prefix: &str) -> Result<String, String> {
    let key = js_trim(
        condition
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    if key.is_empty() {
        return Err(format!("{prefix} needs the tag's key."));
    }
    if key.encode_utf16().count() > CLOUD_COST_TAG_KEY_MAX_LENGTH {
        return Err(format!(
            "{prefix}: a tag's key is at most {CLOUD_COST_TAG_KEY_MAX_LENGTH} characters."
        ));
    }
    Ok(key.to_string())
}

fn read_values(
    raw: Option<&Value>,
    field: &'static str,
    prefix: &str,
) -> Result<Vec<String>, String> {
    let raw = match raw {
        Some(Value::Array(values)) if !values.is_empty() => values,
        _ => return Err(format!("{prefix} needs at least one value.")),
    };
    if raw.len() > CLOUD_COST_MAX_VALUES_PER_CONDITION {
        return Err(format!(
            "{prefix} can have at most {CLOUD_COST_MAX_VALUES_PER_CONDITION} values."
        ));
    }
    let max_length = match field {
        "tag" => CLOUD_COST_TAG_VALUE_MAX_LENGTH,
        _ => CLOUD_COST_RULE_VALUE_MAX_LENGTH,
    };
    let is_id_field = CLOUD_COST_ID_FIELDS
        .iter()
        .any(|(id_field, ..)| *id_field == field);
    let mut values: Vec<String> = Vec::new();
    for value in raw {
        let text = match value {
            Value::String(text) => js_trim(text).to_string(),
            Value::Number(number) => js_number_text(number.as_f64().unwrap_or_default()),
            Value::Bool(flag) => flag.to_string(),
            _ => return Err(format!("{prefix} has a value that is not text.")),
        };
        if text.is_empty() && field != "region" && field != "resource" {
            return Err(format!("{prefix} has an empty value."));
        }
        if text.encode_utf16().count() > max_length {
            return Err(format!(
                "{prefix} has a value longer than {max_length} characters."
            ));
        }
        if is_id_field && !is_uuid(&text) {
            return Err(format!(
                "{prefix} has a value that is not an ID. Pick the {field} from the list."
            ));
        }
        let lowered = text.to_lowercase();
        if field == "provider" && !["aws", "azure", "gcp"].contains(&lowered.as_str()) {
            return Err(format!("{prefix}: the cloud is aws, azure or gcp."));
        }
        let kept = if is_id_field || field == "provider" {
            lowered
        } else {
            text
        };
        if !values
            .iter()
            .any(|known| known.to_lowercase() == kept.to_lowercase())
        {
            values.push(kept);
        }
    }
    Ok(values)
}

/// `CloudCostGroupService.getRuleReferences`: each record the rules' ID conditions name, which
/// may name one no record has; none for rules that are not rules (their own check refuses them).
fn cloud_cost_rule_references(value: &Value) -> Vec<ProjectScopedReference> {
    let rules = read_cloud_cost_rules(value).unwrap_or_default();
    let mut references = Vec::new();
    for condition in rules.iter().flat_map(|rule| &rule.conditions) {
        let named = CLOUD_COST_ID_FIELDS
            .iter()
            .find(|(field, ..)| *field == condition.field);
        if let Some((_, model_name, target)) = named {
            references.extend(condition.values.iter().map(|id| ProjectScopedReference {
                must_exist: false,
                ..ProjectScopedReference::new(*model_name, id.clone(), target)
            }));
        }
    }
    references
}

/// `IncidentGroupingRuleService.getRoleAssignmentReferences`: the person and the role each
/// assignment names.
fn role_assignment_references(value: &Value) -> Vec<ProjectScopedReference> {
    let assignments = value.as_array().map(Vec::as_slice).unwrap_or_default();
    let mut references = Vec::new();
    for assignment in assignments.iter().filter_map(Value::as_object) {
        let named = [
            ("userId", "Episode Member Role Assignments (user)", "User"),
            (
                "incidentRoleId",
                "Episode Member Role Assignments (role)",
                "IncidentRole",
            ),
        ];
        for (key, model_name, target) in named {
            let id = assignment
                .get(key)
                .and_then(resolve_reference_id)
                .map(|id| js_trim(&id).to_string())
                .filter(|id| !id.is_empty());
            references.extend(id.map(|id| ProjectScopedReference::new(model_name, id, target)));
        }
    }
    references
}

/// `STEP_REFERENCE_SETTINGS`: each setting of a playbook step that names a record, whether it
/// names a list of them, and the record's name and table.
const STEP_REFERENCE_SETTINGS: [(&str, bool, &str, &str); 15] = [
    ("userId", false, "User", "User"),
    ("userIds", true, "User", "User"),
    ("assigneeUserId", false, "User", "User"),
    ("teamId", false, "Team", "Team"),
    ("teamIds", true, "Team", "Team"),
    ("labelIds", true, "Label", "Label"),
    (
        "onCallPolicyId",
        false,
        "On-Call Policy",
        "OnCallDutyPolicy",
    ),
    (
        "incidentSeverityId",
        false,
        "Incident Severity",
        "IncidentSeverity",
    ),
    (
        "connectionId",
        false,
        "Security Event Connection",
        "SecurityEventConnection",
    ),
    ("workflowId", false, "Workflow", "Workflow"),
    ("runbookId", false, "Runbook", "Runbook"),
    ("statusPageIds", true, "Status Page", "StatusPage"),
    (
        "priorityId",
        false,
        "Security Case Priority",
        "SecurityCasePriority",
    ),
    (
        "raisePriorityToId",
        false,
        "Security Case Priority",
        "SecurityCasePriority",
    ),
    (
        "statusId",
        false,
        "Security Case Status",
        "SecurityCaseStatus",
    ),
];

/// `SecurityPlaybookService.getStepReferences`: each record a step's settings name.
fn playbook_step_references(value: &Value) -> Vec<ProjectScopedReference> {
    let steps = parsed_list(value);
    let mut references = Vec::new();
    let configs = steps
        .iter()
        .filter_map(Value::as_object)
        .filter_map(|step| step.get("config").and_then(Value::as_object));
    for config in configs {
        for (key, is_list, model_name, target) in STEP_REFERENCE_SETTINGS {
            let raw = config.get(key).unwrap_or(&Value::Null);
            let ids: Vec<&Value> = match (is_list, raw) {
                (true, Value::Array(ids)) => ids.iter().collect(),
                (true, _) => Vec::new(),
                (false, raw) => vec![raw],
            };
            let ids = ids
                .into_iter()
                .filter_map(Value::as_str)
                .map(js_trim)
                .filter(|id| is_uuid(id));
            references.extend(ids.map(|id| ProjectScopedReference::new(model_name, id, target)));
        }
    }
    references
}

/// `AIAgentTaskPullRequest.aiRunId`: plain UUID column linking a PR record to an `AIRun`.
/// Enforces that callers cannot associate a PR with another tenant's AI run.
fn ai_run_id_reference(value: &Value) -> Vec<ProjectScopedReference> {
    single_uuid_reference(value, "AI Run", "AIRun")
}

fn single_uuid_reference(
    value: &Value,
    model_name: &'static str,
    target: &'static str,
) -> Vec<ProjectScopedReference> {
    resolve_reference_id(value)
        .and_then(|id| validate_uuid(&id).ok())
        .map(|id| ProjectScopedReference::new(model_name, id.to_string(), target))
        .into_iter()
        .collect()
}

fn time_log_on_call_policy_reference(value: &Value) -> Vec<ProjectScopedReference> {
    single_uuid_reference(value, "On-Call Policy", "OnCallDutyPolicy")
}

fn time_log_escalation_rule_reference(value: &Value) -> Vec<ProjectScopedReference> {
    single_uuid_reference(
        value,
        "On-Call Policy Escalation Rule",
        "OnCallDutyPolicyEscalationRule",
    )
}

fn time_log_schedule_reference(value: &Value) -> Vec<ProjectScopedReference> {
    single_uuid_reference(value, "On-Call Schedule", "OnCallDutyPolicySchedule")
}

fn time_log_team_reference(value: &Value) -> Vec<ProjectScopedReference> {
    single_uuid_reference(value, "Team", "Team")
}

/// `SecurityPlaybookService.getDetectionRuleReferences`: each detection rule a playbook is held
/// to (`readIdList`).
fn detection_rule_references(value: &Value) -> Vec<ProjectScopedReference> {
    let ids = parsed_list(value);
    let named = ids
        .iter()
        .map(|id| js_trim(id.as_str().unwrap_or_default()))
        .filter(|id| !id.is_empty() && is_uuid(id));
    each_once(named)
        .into_iter()
        .map(|id| ProjectScopedReference::new("Detection Rule", id, "DetectionRule"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_testkit::spellings_of_an_id;
    use serde_json::json;

    /// Each reference as (name, id, table, whether it must exist).
    fn named(references: &[ProjectScopedReference]) -> Vec<(&str, &str, &str, bool)> {
        references
            .iter()
            .map(|reference| {
                (
                    reference.model_name.as_str(),
                    reference.id.as_str(),
                    reference.target,
                    reference.must_exist,
                )
            })
            .collect()
    }

    fn read(table: &str, column: &str, value: &Value) -> Vec<ProjectScopedReference> {
        json_reference_reader(table, column).map_or_else(Vec::new, |read| read(value))
    }

    const A: &str = "8A8A8A8A-8A8A-4A8A-8A8A-8A8A8A8A8A8A";
    const B: &str = "9b9b9b9b-9b9b-4b9b-8b9b-9b9b9b9b9b9b";

    #[test]
    fn only_the_columns_node_reads_have_a_reader() {
        assert!(json_reference_reader("CloudCostGroup", "name").is_none());
        assert!(json_reference_reader("Incident", "rules").is_none());
        assert!(read("Incident", "rules", &json!([])).is_empty());
    }

    #[test]
    fn cost_rules_name_records_that_may_dangle() {
        let rules = json!([
            {"conditions": [
                {"field": "account", "operator": "is", "values": [A, format!(" {} ", A.to_lowercase()), B]},
                {"field": "region", "operator": "contains", "values": ["us-", "", 1.0, 1, 1.5, true]},
                {"field": "tag", "operator": "exists", "key": " team "},
            ]},
            {"conditions": [
                {"field": "ownerTeam", "operator": "isNot", "values": [B]},
                {"field": "label", "operator": "is", "values": [A]},
                {"field": "environment", "operator": "is", "values": [A]},
                {"field": "app", "operator": "is", "values": [A]},
                {"field": "kubernetesCluster", "operator": "is", "values": [A]},
                {"field": "provider", "operator": "is", "values": ["AWS", "aws"]},
            ]},
        ]);
        let a = A.to_lowercase();
        for (table, column) in [("CloudCostGroup", "rules"), ("CloudBudget", "filterRules")] {
            assert_eq!(
                named(&read(table, column, &rules)),
                vec![
                    ("Cloud Account", a.as_str(), "CloudAccount", false),
                    ("Cloud Account", B, "CloudAccount", false),
                    ("Team", B, "Team", false),
                    ("Label", a.as_str(), "Label", false),
                    (
                        "App Platforms Environment",
                        a.as_str(),
                        "CloudResource",
                        false
                    ),
                    ("App", a.as_str(), "CloudApp", false),
                    ("Kubernetes Cluster", a.as_str(), "KubernetesCluster", false),
                ]
            );
        }
        let read_back = read_cloud_cost_rules(&rules);
        let conditions: Vec<CloudCostRuleCondition> = read_back
            .unwrap_or_default()
            .into_iter()
            .flat_map(|rule| rule.conditions)
            .collect();
        assert_eq!(
            conditions.get(1).map(|condition| condition.values.clone()),
            Some(vec![
                "us-".to_string(),
                String::new(),
                "1".to_string(),
                "1.5".to_string(),
                "true".to_string()
            ])
        );
        assert_eq!(
            conditions.get(2),
            Some(&CloudCostRuleCondition {
                field: "tag",
                operator: "exists",
                key: Some("team".to_string()),
                values: Vec::new(),
            })
        );
        assert_eq!(
            conditions.last().map(|condition| condition.values.clone()),
            Some(vec!["aws".to_string()])
        );
        assert_eq!(read_cloud_cost_rules(&Value::Null), Ok(Vec::new()));
        // Rules that are not rules name nothing: their own check refuses them.
        assert!(read("CloudCostGroup", "rules", &json!("rules")).is_empty());
    }

    #[test]
    fn cost_rules_are_refused_in_nodes_words() {
        let condition = |condition: Value| json!([{"conditions": [condition]}]);
        let many = |count: usize, item: Value| Value::Array(vec![item; count]);
        let prefix = "Rule 1, condition 1";
        let cases = [
            (json!({}), "A cost group's rules must be a list. Send each rule as an object with its conditions.".to_string()),
            (many(26, json!({})), "A cost group can have at most 25 rules. Combine some of them, or split the group in two.".to_string()),
            (json!([{"conditions": "x"}]), "Rule 1 must be an object with a list of conditions.".to_string()),
            (json!(["rule"]), "Rule 1 must be an object with a list of conditions.".to_string()),
            (json!([{"conditions": []}]), "Rule 1 has no conditions. Add a condition, or remove the rule.".to_string()),
            (json!([{"conditions": many(21, json!({}))}]), "Rule 1 can have at most 20 conditions.".to_string()),
            (condition(json!("x")), format!("{prefix} must be an object with a field, an operator and values.")),
            (condition(json!({"field": "cost"})), format!("{prefix} has no field OneUptime knows. Use one of: account, provider, service, region, resource, tag, ownerTeam, label, environment, app, kubernetesCluster, kubernetesNamespace.")),
            (condition(json!({"field": "account", "operator": "contains"})), format!("{prefix} cannot use that operator on account. Use one of: is, isNot.")),
            (condition(json!({"field": "service", "operator": "exists"})), format!("{prefix} cannot use that operator on service. Use one of: is, isNot, contains, doesNotContain, startsWith, endsWith.")),
            (condition(json!({"field": "tag", "operator": "is", "key": " "})), format!("{prefix} needs the tag's key.")),
            (condition(json!({"field": "tag", "operator": "is", "key": "k".repeat(129)})), format!("{prefix}: a tag's key is at most 128 characters.")),
            (condition(json!({"field": "tag", "operator": "is", "key": "k", "values": []})), format!("{prefix} needs at least one value.")),
            (condition(json!({"field": "region", "operator": "is"})), format!("{prefix} needs at least one value.")),
            (condition(json!({"field": "region", "operator": "is", "values": many(201, json!("x"))})), format!("{prefix} can have at most 200 values.")),
            (condition(json!({"field": "region", "operator": "is", "values": [null]})), format!("{prefix} has a value that is not text.")),
            (condition(json!({"field": "service", "operator": "is", "values": [" "]})), format!("{prefix} has an empty value.")),
            (condition(json!({"field": "service", "operator": "is", "values": ["s".repeat(1025)]})), format!("{prefix} has a value longer than 1024 characters.")),
            (condition(json!({"field": "tag", "operator": "is", "key": "k", "values": ["v".repeat(257)]})), format!("{prefix} has a value longer than 256 characters.")),
            (condition(json!({"field": "account", "operator": "is", "values": ["123"]})), format!("{prefix} has a value that is not an ID. Pick the account from the list.")),
            (condition(json!({"field": "provider", "operator": "is", "values": ["ibm"]})), format!("{prefix}: the cloud is aws, azure or gcp.")),
        ];
        for (rules, message) in cases {
            assert_eq!(read_cloud_cost_rules(&rules), Err(message));
        }
        // Lengths are counted as JavaScript counts them, in UTF-16 units.
        let wide = condition(
            json!({"field": "service", "operator": "is", "values": ["\u{1F600}".repeat(512)]}),
        );
        assert!(read_cloud_cost_rules(&wide).is_ok());
        let wider = condition(
            json!({"field": "service", "operator": "is", "values": ["\u{1F600}".repeat(513)]}),
        );
        assert!(read_cloud_cost_rules(&wider).is_err());
    }

    #[test]
    fn numbers_are_written_as_javascript_writes_them() {
        for (number, text) in [
            (0.0, "0"),
            (-0.0, "0"),
            (-2.5, "-2.5"),
            (100.0, "100"),
            (123.456, "123.456"),
            (0.000_001_5, "0.0000015"),
            (1.5e-7, "1.5e-7"),
            (1e-7, "1e-7"),
            (1e21, "1e+21"),
            (1.25e22, "1.25e+22"),
            (1e20, "100000000000000000000"),
        ] {
            assert_eq!(js_number_text(number), text);
        }
    }

    #[test]
    fn role_assignments_name_a_person_and_a_role() {
        let assignments = json!([
            {"userId": A, "incidentRoleId": {"_id": B}},
            {"userId": " ", "incidentRoleId": null},
            "not an assignment",
        ]);
        assert_eq!(
            named(&read(
                "IncidentGroupingRule",
                "episodeMemberRoleAssignments",
                &assignments
            )),
            vec![
                ("Episode Member Role Assignments (user)", A, "User", true),
                (
                    "Episode Member Role Assignments (role)",
                    B,
                    "IncidentRole",
                    true
                ),
            ]
        );
        assert!(read(
            "IncidentGroupingRule",
            "episodeMemberRoleAssignments",
            &json!({})
        )
        .is_empty());
    }

    #[test]
    fn playbook_steps_and_detection_rules_name_records() {
        let steps = json!([
            {"config": {
                "userId": format!(" {A} "),
                "userIds": [A, "x", 7],
                "teamIds": "not a list",
                "labelIds": [B],
                "onCallPolicyId": B,
                "statusId": A,
            }},
            {"config": "not settings"},
            {"name": "no config"},
            7,
        ]);
        let expected = vec![
            ("User", A, "User", true),
            ("User", A, "User", true),
            ("Label", B, "Label", true),
            ("On-Call Policy", B, "OnCallDutyPolicy", true),
            ("Security Case Status", A, "SecurityCaseStatus", true),
        ];
        assert_eq!(named(&read("SecurityPlaybook", "steps", &steps)), expected);
        // Steps as stored, in text.
        let text = Value::String(steps.to_string());
        assert_eq!(named(&read("SecurityPlaybook", "steps", &text)), expected);
        assert!(read("SecurityPlaybook", "steps", &json!("not json")).is_empty());
        assert!(read("SecurityPlaybook", "steps", &json!({"config": {}})).is_empty());

        let rules = json!([A, format!(" {A} "), "x", 7, B, ""]);
        assert_eq!(
            named(&read("SecurityPlaybook", "detectionRuleIds", &rules)),
            vec![
                ("Detection Rule", A, "DetectionRule", true),
                ("Detection Rule", B, "DetectionRule", true),
            ]
        );
        let text = Value::String(rules.to_string());
        assert_eq!(read("SecurityPlaybook", "detectionRuleIds", &text).len(), 2);
    }

    #[test]
    fn ai_agent_task_pull_request_ai_run_id_names_ai_run() {
        for run in spellings_of_an_id(B) {
            for sent in [
                json!(run),
                json!({ "_id": run }),
                json!({ "_type": "ObjectID", "value": run }),
            ] {
                assert_eq!(
                    named(&read("AIAgentTaskPullRequest", "aiRunId", &sent)),
                    vec![("AI Run", B, "AIRun", true)],
                    "{sent}"
                );
            }
        }
        assert!(read("AIAgentTaskPullRequest", "aiRunId", &Value::Null).is_empty());
        assert!(read("AIAgentTaskPullRequest", "aiRunId", &json!("not-a-uuid")).is_empty());
    }

    #[test]
    fn on_call_time_log_scalar_ids_name_project_scoped_targets() {
        for (column, model, target) in [
            ("onCallDutyPolicyId", "On-Call Policy", "OnCallDutyPolicy"),
            (
                "onCallDutyPolicyEscalationRuleId",
                "On-Call Policy Escalation Rule",
                "OnCallDutyPolicyEscalationRule",
            ),
            (
                "onCallDutyPolicyScheduleId",
                "On-Call Schedule",
                "OnCallDutyPolicySchedule",
            ),
            ("teamId", "Team", "Team"),
        ] {
            for id in spellings_of_an_id(B) {
                assert_eq!(
                    named(&read("OnCallDutyPolicyTimeLog", column, &json!(id))),
                    vec![(model, B, target, true)],
                    "{id}"
                );
            }
            assert!(read("OnCallDutyPolicyTimeLog", column, &Value::Null).is_empty());
        }
    }

    #[test]
    fn many_detection_rules_are_read_in_a_time_in_line_with_their_number() {
        let ids = ou_testkit::very_many_ids();
        let twice = json!([ids.as_slice(), &[ids[0].clone()]].concat());
        assert_eq!(detection_rule_references(&twice).len(), ids.len());
    }
}
