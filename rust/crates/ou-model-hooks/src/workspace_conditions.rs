//! The conditions of a chat notification rule and of a scheduled summary: the fields each kind of
//! record has, what each is compared with, and the check that they can match a record at all. A
//! rule whose conditions cannot posts nothing, and nothing says so, so it is refused as it is
//! saved. What a rule named before stays as it is changed, found or not: a severity deleted since,
//! somebody who left the project, a policy archived since.

use crate::{js, project_records};
use ou_db_pg::workspace_messaging::{SloChanges, WorkspaceEventType};
use ou_db_pg::{find_table, relation_id, DbError, PgService, EXAMPLE_UUID};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;
use Compared::{Changes, Owners, Records, Text, WordsOf};

/// How a condition compares a field with its value (`ConditionType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConditionType {
    EqualTo,
    NotEqualTo,
    GreaterThan,
    LessThan,
    GreaterThanOrEqualTo,
    LessThanOrEqualTo,
    Contains,
    ContainsAny,
    ContainsAll,
    NotContains,
    StartsWith,
    EndsWith,
    IsEmpty,
    IsNotEmpty,
    True,
    False,
}

impl ConditionType {
    const ALL: [Self; 16] = [
        Self::EqualTo,
        Self::NotEqualTo,
        Self::GreaterThan,
        Self::LessThan,
        Self::GreaterThanOrEqualTo,
        Self::LessThanOrEqualTo,
        Self::Contains,
        Self::ContainsAny,
        Self::ContainsAll,
        Self::NotContains,
        Self::StartsWith,
        Self::EndsWith,
        Self::IsEmpty,
        Self::IsNotEmpty,
        Self::True,
        Self::False,
    ];

    /// The comparison as a condition writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EqualTo => "Equal To",
            Self::NotEqualTo => "Not Equal To",
            Self::GreaterThan => "Greater Than",
            Self::LessThan => "Less Than",
            Self::GreaterThanOrEqualTo => "Greater Than Or Equal To",
            Self::LessThanOrEqualTo => "Less Than Or Equal To",
            Self::Contains => "Contains",
            Self::ContainsAny => "Contains Any",
            Self::ContainsAll => "Contains All",
            Self::NotContains => "Not Contains",
            Self::StartsWith => "Starts With",
            Self::EndsWith => "Ends With",
            Self::IsEmpty => "Is Empty",
            Self::IsNotEmpty => "Is Not Empty",
            Self::True => "True",
            Self::False => "False",
        }
    }

    /// The comparison `value` names, as a condition writes it.
    pub fn from_value(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|condition| condition.as_str() == value)
    }

    /// Whether it asks something of the field alone, and compares it with no value.
    pub fn takes_no_value(self) -> bool {
        matches!(
            self,
            Self::IsEmpty | Self::IsNotEmpty | Self::True | Self::False
        )
    }
}

/// What a field is compared with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Compared {
    /// Any text: a title, a description, a name.
    Text,
    /// Records of the project in this table, by their IDs.
    Records(&'static str),
    /// People and teams of the project, by their IDs.
    Owners,
    /// The words that this column of this table takes, the same in every project.
    WordsOf(&'static str, &'static str),
    /// What can change of an SLO.
    Changes(&'static [&'static str]),
}

/// The fields a record of `kind` has, by the name a condition gives them (`checkOn`), in the
/// order the rule form offers them.
fn fields_of(kind: WorkspaceEventType) -> &'static [(&'static str, Compared)] {
    match kind {
        WorkspaceEventType::Incident => &[
            ("Incident Title", Text),
            ("Incident Description", Text),
            ("Incident Severity", Records("IncidentSeverity")),
            ("Incident State", Records("IncidentState")),
            ("Incident Labels", Records("Label")),
            ("Incident Owner", Owners),
            ("Monitor Labels", Records("Label")),
            ("Monitors", Records("Monitor")),
        ],
        WorkspaceEventType::Alert => &[
            ("Alert Title", Text),
            ("Alert Description", Text),
            ("Alert Severity", Records("AlertSeverity")),
            ("Alert State", Records("AlertState")),
            ("Alert Labels", Records("Label")),
            ("Alert Owner", Owners),
            ("Monitor Labels", Records("Label")),
            ("Monitors", Records("Monitor")),
        ],
        WorkspaceEventType::AlertEpisode => &[
            ("Alert Episode Title", Text),
            ("Alert Episode Description", Text),
            ("Alert Episode Severity", Records("AlertSeverity")),
            ("Alert Episode State", Records("AlertState")),
            ("Alert Episode Labels", Records("Label")),
            ("Alert Episode Owner", Owners),
        ],
        WorkspaceEventType::IncidentEpisode => &[
            ("Incident Episode Title", Text),
            ("Incident Episode Description", Text),
            ("Incident Episode Severity", Records("IncidentSeverity")),
            ("Incident Episode State", Records("IncidentState")),
            ("Incident Episode Labels", Records("Label")),
            ("Incident Episode Owner", Owners),
        ],
        WorkspaceEventType::Monitor => &[
            ("Monitor Name", Text),
            ("Monitor Status", Records("MonitorStatus")),
            ("Monitor Type", WordsOf("Monitor", "monitorType")),
            ("Monitors", Records("Monitor")),
            ("Monitor Labels", Records("Label")),
            ("Monitor Owner", Owners),
        ],
        WorkspaceEventType::ScheduledMaintenance => &[
            ("Scheduled Maintenance Title", Text),
            ("Scheduled Maintenance Description", Text),
            (
                "Scheduled Maintenance State",
                Records("ScheduledMaintenanceState"),
            ),
            ("Scheduled Maintenance Labels", Records("Label")),
            ("Scheduled Maintenance Owner", Owners),
            ("Monitor Labels", Records("Label")),
            ("Monitors", Records("Monitor")),
        ],
        WorkspaceEventType::OnCallDutyPolicy => &[
            ("On-Call Policy", Records("OnCallDutyPolicy")),
            ("On Call Duty Policy Name", Text),
            ("On Call Duty Policy Description", Text),
            ("On Call Duty Policy Labels", Records("Label")),
            ("On-Call Policy Owner", Owners),
        ],
        WorkspaceEventType::SecurityCase => &[
            ("Security Case Priority", Records("SecurityCasePriority")),
            ("Security Case Title", Text),
            ("Security Case Description", Text),
            ("Security Case Status", Records("SecurityCaseStatus")),
            ("Security Case Source", WordsOf("SecurityCase", "source")),
            ("Security Case Labels", Records("Label")),
        ],
        WorkspaceEventType::SecurityHunt => &[("Security Hunt Name", Text)],
        WorkspaceEventType::ServiceLevelObjective => &[
            ("SLOs", Records("ServiceLevelObjective")),
            ("SLO Labels", Records("Label")),
            ("SLO Name", Text),
            (
                "Error Budget Policy Change",
                Changes(&SloChanges::OF_POLICY),
            ),
            ("SLO Status Change", Changes(&SloChanges::OF_STATUS)),
            ("SLO Owner", Owners),
        ],
    }
}

/// The names of the fields a record of `kind` has.
pub fn field_names(kind: WorkspaceEventType) -> impl Iterator<Item = &'static str> {
    fields_of(kind).iter().map(|(name, _)| *name)
}

/// What `field` is compared with: the same in every kind of record that has it.
fn compared_with(field: &str) -> Option<Compared> {
    let mut fields = WorkspaceEventType::ALL.into_iter().flat_map(fields_of);
    fields
        .find(|(name, _)| *name == field)
        .map(|(_, compared)| *compared)
}

impl Compared {
    /// The comparisons that go with it, as the rule form offers them.
    fn comparisons(self) -> &'static [ConditionType] {
        use ConditionType as Is;
        match self {
            Text => &[
                Is::EqualTo,
                Is::NotEqualTo,
                Is::Contains,
                Is::NotContains,
                Is::StartsWith,
                Is::EndsWith,
            ],
            Records("Label" | "Monitor") => &[Is::ContainsAny, Is::NotContains, Is::ContainsAll],
            _ => &[Is::ContainsAny, Is::NotContains],
        }
    }

    /// The words it can be, where there is a list of them.
    fn words(self) -> &'static [&'static str] {
        match self {
            WordsOf(table, column) => find_table(table)
                .and_then(|table| table.find_column(column))
                .map_or(&[], |column| column.values_it_takes()),
            Changes(words) => words,
            Text | Records(_) | Owners => &[],
        }
    }

    /// What a condition's value is to be, as a refusal says it.
    fn what_to_give(self) -> String {
        match self {
            Text => "the text to compare with".to_string(),
            Records(table) => format!("the IDs of {} of the project", called(table).1),
            Owners => "the IDs of people and teams of the project".to_string(),
            WordsOf(..) | Changes(_) => format!("any of: {}", self.words().join(", ")),
        }
    }

    /// Why a condition on `field` cannot name `name`, which is none of those it can.
    fn refusal(self, field: &str, name: &str) -> DbError {
        let (what, pick) = match self {
            Records(table) => {
                let (record, records) = called(table);
                let is_vowel = record.starts_with(['a', 'e', 'i', 'o', 'u']);
                let a = if is_vowel { "an" } else { "a" };
                (
                    format!("{a} {record} that is not in this project, or is archived: {name}"),
                    format!("one of the project's {records}"),
                )
            }
            Owners => (
                format!("a person or team that is not in this project: {name}"),
                "people and teams of the project".to_string(),
            ),
            Text | WordsOf(..) | Changes(_) => (
                format!("\"{}\", which is not in its list", js::refused_value(name)),
                self.what_to_give(),
            ),
        };
        bad(format!(
            "The \"{field}\" condition names {what}. Pick {pick}."
        ))
    }

    /// What `value` names, as the database and the lists write it.
    fn read(self, field: &str, value: &Value) -> Result<String, DbError> {
        match self {
            Records(_) | Owners => canonical_id(value).ok_or_else(|| no_id(field, value)),
            Text | WordsOf(..) | Changes(_) => text_of(value).ok_or_else(|| no_value(field, self)),
        }
    }
}

/// What the middle of a sentence calls one record of `table`, and several.
fn called(table: &'static str) -> (String, &'static str) {
    find_table(table).map_or_else(
        || (table.to_string(), table),
        |table| (table.record_in_sentence(), table.records_in_sentence),
    )
}

fn bad(problem: String) -> DbError {
    DbError::BadData(problem)
}

fn no_id(field: &str, value: &Value) -> DbError {
    bad(format!(
        "Invalid ID in the \"{field}\" condition: {}. An ID is a UUID, such as \"{EXAMPLE_UUID}\".",
        js::refused_value(&value.to_string())
    ))
}

fn no_value(field: &str, compared: Compared) -> DbError {
    bad(format!(
        "The \"{field}\" condition needs a value: {}.",
        compared.what_to_give()
    ))
}

/// An ID as the database writes it, of any text PostgreSQL reads as one (`toCanonicalId`), and of
/// an ID as the API writes one.
fn canonical_id(value: &Value) -> Option<String> {
    let text = relation_id::read(value)?;
    let text = js::trim(&text);
    let braced = text.strip_prefix('{').and_then(|id| id.strip_suffix('}'));
    let digits = braced.unwrap_or(text).replace('-', "");
    let id = Uuid::parse_str(&digits).ok()?;
    Some(id.to_string())
}

/// The text a value is, or that a number or a switch is written as; none for a blank one.
fn text_of(value: &Value) -> Option<String> {
    let text = match value {
        Value::String(text) => js::trim(text).to_string(),
        Value::Number(_) | Value::Bool(_) => value.to_string(),
        _ => return None,
    };
    Some(text).filter(|text| !text.is_empty())
}

/// What a condition is compared with: nothing where nothing is picked.
fn values_of(condition: &Value) -> &[Value] {
    match condition.get("value") {
        None | Some(Value::Null) => &[],
        Some(Value::String(text)) if text.is_empty() => &[],
        Some(Value::Array(values)) => values,
        Some(value) => std::slice::from_ref(value),
    }
}

/// The field a condition for records of `kind` checks, and what that is compared with.
fn checked_field(
    condition: &Value,
    kind: WorkspaceEventType,
) -> Result<(&'static str, Compared), DbError> {
    let written = condition.get("checkOn").filter(|field| !field.is_null());
    let known = fields_of(kind)
        .iter()
        .find(|(name, _)| written.is_some_and(|field| field == name));
    known.copied().ok_or_else(|| {
        let kind_name = kind.as_str();
        let problem = written.map_or_else(
            || "A condition has no checkOn, which names the field it checks".to_string(),
            |field| {
                let field = js::refused_value(&field.to_string());
                format!("{field} is not a field of {kind_name} conditions")
            },
        );
        let names: Vec<&str> = field_names(kind).collect();
        let names = names.join(", ");
        bad(format!("{problem}. Set checkOn to one of: {names}."))
    })
}

/// How a condition compares `field`. No field is true or false.
fn comparison_of(
    condition: &Value,
    field: &str,
    compared: Compared,
) -> Result<ConditionType, DbError> {
    let written = condition
        .get("conditionType")
        .filter(|how| !how.is_null() && *how != "");
    let known = written
        .and_then(Value::as_str)
        .and_then(ConditionType::from_value)
        .filter(|how| !matches!(how, ConditionType::True | ConditionType::False));
    known.ok_or_else(|| {
        let problem = written.map_or_else(
            || "has no conditionType, which says how it compares".to_string(),
            |how| {
                let how = js::refused_value(&how.to_string());
                format!("cannot compare by {how}")
            },
        );
        let offered: Vec<&str> = compared
            .comparisons()
            .iter()
            .map(|how| how.as_str())
            .collect();
        let offered = offered.join(", ");
        bad(format!(
            "The \"{field}\" condition {problem}. Set conditionType to one of: {offered}."
        ))
    })
}

/// What `conditions` name of the project's records and of the lists, with what it is of.
fn named_by(conditions: Option<&Value>) -> HashSet<(Compared, String)> {
    let conditions = conditions.and_then(Value::as_array).into_iter().flatten();
    conditions
        .filter_map(|condition| {
            let field = condition.get("checkOn")?.as_str()?;
            Some((field, compared_with(field)?, values_of(condition)))
        })
        .flat_map(|(field, compared, values)| {
            let named = values
                .iter()
                .filter_map(move |value| compared.read(field, value).ok());
            named.map(move |name| (compared, name))
        })
        .collect()
}

/// Refuses a rule's JSON with conditions that does not say whether all of them have to match or
/// any one: such a rule matches nothing.
pub(crate) fn check_filter_condition(rule: &Value) -> Result<(), DbError> {
    let has_conditions = rule["filters"]
        .as_array()
        .is_some_and(|conditions| !conditions.is_empty());
    let how = &rule["filterCondition"];
    if has_conditions && how != "All" && how != "Any" {
        return Err(bad(
            "filterCondition must be All or Any: whether a record has to match all of the conditions, or any one of them.".to_string(),
        ));
    }
    Ok(())
}

/// Refuses conditions, `filters`, that no record of `kind` can match: one on a field the records
/// do not have, one that compares in no way there is, or with nothing, and one that names a record
/// of the project by something else than its ID, or a record that is not the project's or is
/// archived. What `stored`, the conditions before the write, names stays. IDs are written back as
/// the database writes them, which is what a record's are compared with.
pub async fn check_conditions(
    service: &PgService,
    project_id: &str,
    kind: WorkspaceEventType,
    filters: &mut Value,
    stored: Option<&Value>,
) -> Result<(), DbError> {
    let conditions = match filters {
        Value::Null => return Ok(()),
        Value::Array(conditions) => conditions,
        _ => return Err(bad("filters is a list of conditions, each with checkOn, conditionType and value. Leave it out to match every record.".to_string())),
    };
    let kept = named_by(stored);
    let mut added: BTreeMap<Compared, Vec<(&'static str, String)>> = BTreeMap::new();
    for condition in conditions {
        let (field, compared) = checked_field(condition, kind)?;
        if comparison_of(condition, field, compared)?.takes_no_value() {
            continue;
        }
        let values = values_of(condition)
            .iter()
            .map(|value| compared.read(field, value))
            .collect::<Result<Vec<_>, _>>()?;
        if values.is_empty() {
            return Err(no_value(field, compared));
        }
        if compared == Text {
            continue;
        }
        let named = values.iter().map(|value| (compared, value.clone()));
        let new = named.filter(|named| !kept.contains(named));
        let new = new.map(|(_, name)| (field, name));
        added.entry(compared).or_default().extend(new);
        if matches!(compared, Records(_) | Owners) {
            write_ids(condition, values);
        }
    }
    for (compared, named) in added {
        check_named(service, project_id, compared, &named).await?;
    }
    Ok(())
}

/// Writes the IDs a condition names, one or a list, as the database writes them.
fn write_ids(condition: &mut Value, ids: Vec<String>) {
    let mut ids = ids.into_iter().map(Value::from);
    match condition.get_mut("value") {
        Some(Value::Array(values)) => *values = ids.collect(),
        Some(value) => *value = ids.next().unwrap_or_default(),
        None => {}
    }
}

/// Refuses what conditions name, each by its field, that is not among the project's records in
/// use, its people and teams, or the words of the list.
async fn check_named(
    service: &PgService,
    project_id: &str,
    compared: Compared,
    named: &[(&'static str, String)],
) -> Result<(), DbError> {
    let names: Vec<String> = named.iter().map(|(_, name)| name.clone()).collect();
    let found = match compared {
        Records(table) => {
            project_records::records_in_use(service, project_id, table, &names).await?
        }
        Owners => project_records::owners(service, project_id, &names).await?,
        // Part of a word is enough: that is how they are compared.
        Text | WordsOf(..) | Changes(_) => names
            .into_iter()
            .filter(|name| compared.words().iter().any(|word| word.contains(name)))
            .collect(),
    };
    let missing = named.iter().find(|(_, name)| !found.contains(name));
    missing.map_or(Ok(()), |(field, name)| Err(compared.refusal(field, name)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn each_comparison_has_a_name_of_its_own() {
        for how in ConditionType::ALL {
            assert_eq!(ConditionType::from_value(how.as_str()), Some(how));
        }
        for other in ["", "Equals", "equal to", "Equal To "] {
            assert_eq!(ConditionType::from_value(other), None, "{other}");
        }
    }

    #[test]
    fn a_field_is_compared_with_the_same_in_every_kind_of_record_that_has_it() {
        for kind in WorkspaceEventType::ALL {
            for (field, compared) in fields_of(kind) {
                assert_eq!(compared_with(field), Some(*compared), "{kind:?} {field}");
            }
        }
        assert_eq!(compared_with("Incident Colour"), None);
    }

    /// What a condition names is looked up among the records of the project that are in use, so
    /// each table has to say both.
    #[test]
    fn what_a_field_is_compared_with_is_there() {
        for (field, compared) in WorkspaceEventType::ALL.into_iter().flat_map(fields_of) {
            match compared {
                Text | Owners => {}
                Records(table) => {
                    let has = |column| find_table(table)?.find_column(column);
                    assert!(has("projectId").is_some(), "{field}: {table}");
                    assert!(has("isArchived").is_some(), "{field}: {table}");
                }
                WordsOf(..) | Changes(_) => assert!(!compared.words().is_empty(), "{field}"),
            }
        }
    }

    /// The API reference and Terraform's documentation are made from the columns' descriptions,
    /// which `WorkspaceConditionDescriptions.test.ts` holds to what the forms offer.
    #[test]
    fn the_api_reference_says_what_a_condition_can_check_and_how() {
        let said_of = |table, column| find_table(table)?.find_column(column)?.description;
        let of_rules = said_of("WorkspaceNotificationRule", "notificationRule");
        let of_summaries = said_of("WorkspaceNotificationSummary", "filters");
        let (of_rules, of_summaries) = (
            of_rules.unwrap_or_default(),
            of_summaries.unwrap_or_default(),
        );
        for kind in WorkspaceEventType::ALL {
            let names: Vec<&str> = field_names(kind).collect();
            let fields = format!("{} ({})", kind.as_str(), names.join(", "));
            assert!(of_rules.contains(&fields), "{fields}");
            let has_summaries = matches!(
                kind,
                WorkspaceEventType::Incident
                    | WorkspaceEventType::Alert
                    | WorkspaceEventType::IncidentEpisode
                    | WorkspaceEventType::AlertEpisode
            );
            assert_eq!(of_summaries.contains(&fields), has_summaries, "{fields}");

            for (field, compared) in fields_of(kind) {
                let ends_in = |words: &[&str]| words.iter().any(|word| field.ends_with(word));
                let ways: Vec<&str> = (compared.comparisons().iter())
                    .map(|how| how.as_str())
                    .collect();
                let said = if ends_in(&[" Title", " Description", " Name"]) {
                    "Equal To, Not Equal To, Contains, Not Contains, Starts With, Ends With"
                } else if ends_in(&[" Labels"]) || *field == "Monitors" {
                    "Contains Any, Not Contains, Contains All"
                } else {
                    "Contains Any, Not Contains"
                };
                assert_eq!(ways.join(", "), said, "{field}");
                for how in ways {
                    assert!(of_rules.contains(how), "{how}");
                }
                if let Changes(words) = compared {
                    for word in *words {
                        assert!(of_rules.contains(word), "{word}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_rule_with_conditions_says_whether_all_have_to_match_or_any() {
        for (rule, is_said) in [
            (json!({ "filters": [{}], "filterCondition": "All" }), true),
            (json!({ "filters": [{}], "filterCondition": "Any" }), true),
            (json!({ "filters": [{}], "filterCondition": "any" }), false),
            (json!({ "filters": [{}], "filterCondition": null }), false),
            (json!({ "filters": [{}] }), false),
            // Without conditions there is nothing to say.
            (json!({ "filters": [], "filterCondition": "any" }), true),
            (json!({ "filters": null }), true),
            (json!({}), true),
            (json!("text"), true),
        ] {
            assert_eq!(check_filter_condition(&rule).is_ok(), is_said, "{rule}");
        }
    }

    #[test]
    fn an_id_is_written_as_the_database_writes_it() {
        let id = "550e8400-e29b-41d4-a716-446655440000";
        for written in [
            json!(id),
            json!(" 550E8400-E29B-41D4-A716-446655440000 "),
            json!("{550e8400e29b41d4a716446655440000}"),
            json!({ "_type": "ObjectID", "value": id }),
            json!({ "_id": id }),
        ] {
            assert_eq!(canonical_id(&written).as_deref(), Some(id), "{written}");
        }
        for other in [json!("payments"), json!(""), json!(7), Value::Null] {
            assert_eq!(canonical_id(&other), None, "{other}");
        }
    }
}
