//! Dashboard variable parsing, validation, and label/column application.

use super::*;
use crate::public_dashboard_promql::{
    resolve_public_slo_history_variables, ValidatedDashboardVariable,
};
use crate::PlatformError;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Applies validated viewer toolbar variable selections onto the dashboard's
/// drawn variable definitions (`PublicDashboardResourceListPolicy.resolveDashboardVariableSelections`),
/// enforcing selection bounds, `isMultiSelect`, and `CustomList`/`ProjectLabel` allowlists.
pub fn resolve_dashboard_variable_selections(
    drawn_config: &Value,
    requested_variables: Option<&Value>,
) -> Result<Vec<Value>, PlatformError> {
    let validated = resolve_public_slo_history_variables(drawn_config, requested_variables)?;
    Ok(validated
        .iter()
        .map(ValidatedDashboardVariable::to_json_value)
        .collect())
}

// ============================================================================
// The dashboard's variables
// ============================================================================

/// How a variable's pick reads (`ResolvedVariableValue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedVariableValue {
    /// One value.
    Scalar(String),
    /// Several values, never none.
    Multi(Vec<String>),
}

/// A variable the public page's toolbar draws and a public widget's query may read: a Telemetry
/// Attribute or Project Label variable, with the visitor's pick.
#[derive(Debug, Clone, PartialEq)]
pub struct ListVariable {
    /// Its id, as the page draws it.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its type (`"Telemetry Attribute"` or `"Project Labels"`).
    pub variable_type: &'static str,
    /// Whether it takes several values.
    pub is_multi_select: bool,
    /// Its stored default.
    pub default_value: Option<String>,
    /// The visitor's pick, for a single-value variable.
    pub selected_value: Option<String>,
    /// The visitor's picks, for a multi-value variable.
    pub selected_values: Option<Vec<String>>,
    /// The labels a Project Label variable offers, as drawn.
    pub label_options: Option<Vec<Value>>,
    /// The attribute key a Telemetry Attribute variable binds to.
    pub attribute_key: Option<String>,
    /// The kind of resource a Telemetry Attribute variable picks among.
    pub resource_scope: Option<String>,
}

impl ListVariable {
    pub(super) fn is_telemetry_attribute(&self) -> bool {
        self.variable_type == TELEMETRY_ATTRIBUTE_VARIABLE
    }

    pub(super) fn is_project_label(&self) -> bool {
        self.variable_type == PROJECT_LABEL_VARIABLE
    }

    /// What the variable currently means (`DashboardVariableInterpolation.resolveValue`): a
    /// multi-select one its non-empty picks (no default: an empty list is "All"), a single one
    /// its pick or else its default ("" is "All").
    pub fn resolve_value(&self) -> Option<ResolvedVariableValue> {
        if self.is_multi_select {
            let values: Vec<String> = self
                .selected_values
                .iter()
                .flatten()
                .filter(|v| !v.is_empty())
                .cloned()
                .collect();
            return (!values.is_empty()).then_some(ResolvedVariableValue::Multi(values));
        }
        let value = self
            .selected_value
            .as_ref()
            .or(self.default_value.as_ref())?;
        (!value.is_empty()).then(|| ResolvedVariableValue::Scalar(value.clone()))
    }
}

/// `readText`: text, or a number or flag written as text.
pub(super) fn read_text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => number
            .as_f64()
            .filter(|n| n.is_finite())
            .map(|_| number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

/// `readJSONText`: JSON text read as what it says.
pub(super) fn read_json_text(value: &Value) -> Option<Value> {
    match value {
        Value::String(text) => {
            let text = text.trim();
            if text.is_empty() {
                return None;
            }
            serde_json::from_str(text).ok()
        }
        other => Some(other.clone()),
    }
}

/// The variables the public page draws, as its toolbar reads them
/// (`StoredDashboardViewConfig.readVariables` over the served config): each under an id of its
/// own, its text fields as text, `isMultiSelect` written as text read as a flag, and a
/// resource scope this build does not know left out.
pub fn read_drawn_variables(drawn_config: &Value) -> Vec<Map<String, Value>> {
    let Some(list) = drawn_config
        .get("variables")
        .and_then(read_json_text)
        .and_then(|v| v.as_array().cloned())
    else {
        return Vec::new();
    };
    let entries: Vec<Map<String, Value>> = list
        .into_iter()
        .filter_map(|entry| match entry {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .collect();
    let stored_ids: Vec<Option<String>> = entries
        .iter()
        .map(|entry| {
            read_text(entry.get("id"))
                .map(|id| id.trim().to_string())
                .filter(|id| !id.is_empty())
        })
        .collect();
    let ids = assign_variable_ids(&stored_ids);
    entries
        .into_iter()
        .zip(ids)
        .map(|(entry, id)| read_drawn_variable(entry, id))
        .collect()
}

/// `assignIds` in the variables' namespace: the first holder of an id keeps it, and a missing id
/// or one an earlier variable has gets a derived one no variable holds.
pub(super) fn assign_variable_ids(stored: &[Option<String>]) -> Vec<String> {
    let held: HashSet<&str> = stored.iter().flatten().map(String::as_str).collect();
    let mut claimed: HashSet<String> = HashSet::new();
    let mut sequence: u64 = 0;
    stored
        .iter()
        .map(|id| {
            if let Some(id) = id {
                if !claimed.contains(id) {
                    claimed.insert(id.clone());
                    return id.clone();
                }
            }
            loop {
                sequence += 1;
                let derived = format!("00000000-0000-4000-9000-{sequence:012x}");
                if !held.contains(derived.as_str()) && !claimed.contains(&derived) {
                    claimed.insert(derived.clone());
                    return derived;
                }
            }
        })
        .collect()
}

/// `readVariable`.
pub(super) fn read_drawn_variable(entry: Map<String, Value>, id: String) -> Map<String, Value> {
    let mut variable = entry.clone();
    variable.insert("id".to_string(), Value::String(id));
    variable.insert(
        "name".to_string(),
        Value::String(read_text(entry.get("name")).unwrap_or_default()),
    );
    if !entry.get("type").is_some_and(Value::is_string) {
        variable.remove("type");
    }
    for field in [
        "label",
        "query",
        "attributeKey",
        "selectedValue",
        "defaultValue",
        "customListValues",
    ] {
        match read_text(entry.get(field)) {
            Some(text) => variable.insert(field.to_string(), Value::String(text)),
            None => variable.remove(field),
        };
    }
    if let Some(items) = entry.get("customListValues").and_then(Value::as_array) {
        let joined: Vec<String> = items.iter().filter_map(|i| read_text(Some(i))).collect();
        variable.insert(
            "customListValues".to_string(),
            Value::String(joined.join(",")),
        );
    }
    match entry.get("labelOptions").and_then(Value::as_array) {
        Some(options) => {
            let options: Vec<Value> = options
                .iter()
                .filter_map(|option| {
                    let option = option.as_object()?;
                    let value = read_text(option.get("value"))?;
                    let label = read_text(option.get("label")).unwrap_or_else(|| value.clone());
                    Some(json!({ "label": label, "value": value }))
                })
                .collect();
            variable.insert("labelOptions".to_string(), Value::Array(options));
        }
        None => {
            variable.remove("labelOptions");
        }
    }
    match entry.get("selectedValues").and_then(Value::as_array) {
        Some(items) => {
            let values: Vec<Value> = items
                .iter()
                .filter_map(|item| read_text(Some(item)).map(Value::String))
                .collect();
            variable.insert("selectedValues".to_string(), Value::Array(values));
        }
        None => {
            variable.remove("selectedValues");
        }
    }
    match entry.get("isMultiSelect") {
        Some(Value::Bool(flag)) => {
            variable.insert("isMultiSelect".to_string(), Value::Bool(*flag));
        }
        Some(Value::String(text)) if text == "true" || text == "false" => {
            variable.insert("isMultiSelect".to_string(), Value::Bool(text == "true"));
        }
        _ => {
            variable.remove("isMultiSelect");
        }
    }
    let scope_known = entry
        .get("resourceScope")
        .and_then(Value::as_str)
        .is_some_and(|scope| DASHBOARD_RESOURCE_SCOPES.contains(&scope));
    if !scope_known {
        variable.remove("resourceScope");
    }
    variable
}

/// A visitor's pick for one variable, as sent.
#[derive(Debug, Clone, Default)]
pub(crate) struct RequestedSelection {
    pub(crate) selected_value: Option<String>,
    pub(crate) selected_values: Option<Vec<String>>,
}

/// `validateRequestedVariableSelections`: the request's picks, bounded, keyed by variable id.
pub(crate) fn validate_requested_variable_selections(
    requested: Option<&Value>,
) -> Result<HashMap<String, RequestedSelection>, PlatformError> {
    let mut selections: HashMap<String, RequestedSelection> = HashMap::new();
    if is_unset(requested) {
        return Ok(selections);
    }
    let Some(list) = requested.and_then(Value::as_array) else {
        return Err(bad(
            "Public dashboard variable selections must be an array.",
        ));
    };
    if list.len() > MAX_REQUESTED_VARIABLES {
        return Err(bad("Too many public dashboard variable selections."));
    }
    let mut total_selected_values = 0usize;
    for requested in list {
        let Some(requested) = requested.as_object() else {
            return Err(bad(
                "Public dashboard variable selection must be an object.",
            ));
        };
        let id = match requested.get("id") {
            Some(Value::String(id)) if !id.is_empty() && js_len(id) <= MAX_VARIABLE_ID_LENGTH => {
                id.clone()
            }
            _ => {
                return Err(bad(
                    "Public dashboard variable selection has an invalid id.",
                ))
            }
        };
        if selections.contains_key(&id) {
            return Err(bad(
                "Public dashboard variable selections contain a duplicate id.",
            ));
        }
        let selected_value = match requested.get("selectedValue") {
            None | Some(Value::Null) => None,
            Some(Value::String(value)) if js_len(value) <= MAX_VARIABLE_VALUE_LENGTH => {
                Some(value.clone())
            }
            Some(_) => {
                return Err(bad(
                    "Public dashboard variable selection has an invalid value.",
                ))
            }
        };
        let selected_values = match requested.get("selectedValues") {
            None | Some(Value::Null) => None,
            Some(Value::Array(values)) => {
                if values.len() > MAX_SELECTED_VALUES_PER_VARIABLE {
                    return Err(bad(
                        "Too many values in a public dashboard variable selection.",
                    ));
                }
                total_selected_values += values.len();
                if total_selected_values > MAX_TOTAL_SELECTED_VALUES {
                    return Err(bad("Too many public dashboard variable selection values."));
                }
                let mut texts = Vec::with_capacity(values.len());
                for value in values {
                    match value {
                        Value::String(text) if js_len(text) <= MAX_VARIABLE_VALUE_LENGTH => {
                            texts.push(text.clone());
                        }
                        _ => {
                            return Err(bad(
                                "Public dashboard variable selection has an invalid value.",
                            ))
                        }
                    }
                }
                Some(texts)
            }
            Some(_) => {
                return Err(bad(
                    "Public dashboard variable selection values must be an array.",
                ))
            }
        };
        selections.insert(
            id,
            RequestedSelection {
                selected_value,
                selected_values,
            },
        );
    }
    Ok(selections)
}

/// `PublicDashboardResourceListPolicy.resolveDashboardVariableSelections`: the Telemetry
/// Attribute and Project Label variables the page draws, each with the pick the request sends
/// under its id. Every id, type, key, default and label choice is the drawn variable's; the
/// request only ever adds bounded picks, and a pick under an id no drawn variable has is not
/// read at all.
pub fn resolve_variable_selections(
    drawn: &[Map<String, Value>],
    requested: Option<&Value>,
) -> Result<Vec<ListVariable>, PlatformError> {
    let selections = validate_requested_variable_selections(requested)?;
    let mut variables = Vec::new();
    let mut drawn_ids: HashSet<String> = HashSet::new();
    for variable in drawn {
        let variable_type = match variable.get("type").and_then(Value::as_str) {
            Some(TELEMETRY_ATTRIBUTE_VARIABLE) => TELEMETRY_ATTRIBUTE_VARIABLE,
            Some(PROJECT_LABEL_VARIABLE) => PROJECT_LABEL_VARIABLE,
            _ => continue,
        };
        let malformed = || bad("Stored dashboard variable is malformed.");
        let id = match variable.get("id") {
            Some(Value::String(id)) if !id.is_empty() && js_len(id) <= MAX_VARIABLE_ID_LENGTH => {
                id.clone()
            }
            _ => return Err(malformed()),
        };
        if !drawn_ids.insert(id.clone()) {
            return Err(bad("Dashboard variable IDs must be unique."));
        }
        let is_multi_select = match variable.get("isMultiSelect") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => return Err(malformed()),
        };
        let default_value = match variable.get("defaultValue") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) if js_len(text) <= MAX_VARIABLE_VALUE_LENGTH => {
                Some(text.clone())
            }
            Some(_) => return Err(malformed()),
        };
        let selection = selections.get(&id).cloned().unwrap_or_default();
        let mut list_variable = ListVariable {
            id,
            name: variable
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            variable_type,
            is_multi_select,
            default_value,
            selected_value: selection.selected_value.filter(|_| !is_multi_select),
            selected_values: selection.selected_values.filter(|_| is_multi_select),
            label_options: None,
            attribute_key: None,
            resource_scope: None,
        };
        if variable_type == PROJECT_LABEL_VARIABLE {
            list_variable.label_options = variable
                .get("labelOptions")
                .and_then(Value::as_array)
                .cloned();
        } else {
            list_variable.attribute_key = match variable.get("attributeKey") {
                None | Some(Value::Null) => None,
                Some(Value::String(key)) if js_len(key) <= MAX_VARIABLE_VALUE_LENGTH => {
                    Some(key.clone())
                }
                Some(_) => return Err(malformed()),
            };
            list_variable.resource_scope = variable
                .get("resourceScope")
                .and_then(Value::as_str)
                .filter(|scope| DASHBOARD_RESOURCE_SCOPES.contains(scope))
                .map(str::to_string);
        }
        variables.push(list_variable);
    }
    Ok(variables)
}

/// A label filter a widget asks for (`DashboardLabelVariable.getFilter`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LabelFilter {
    /// Records carrying any of these labels (`Includes`).
    AnyOf(Vec<String>),
    /// Records carrying at least one label of each group (`IncludesAnyOfGroups`).
    AnyOfEachGroup(Vec<Vec<String>>),
}

pub(super) fn unique(values: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    values
        .into_iter()
        .filter(|value| seen.insert(value.clone()))
        .collect()
}

/// `DashboardLabelVariable.getOptions`: the labels a Project Label variable offers.
pub(super) fn label_variable_options(
    variable: &ListVariable,
) -> Result<Vec<String>, PlatformError> {
    let options = variable.label_options.as_deref().unwrap_or_default();
    if options.is_empty() || options.len() > 1000 {
        return Err(bad(
            "A project label variable must offer between 1 and 1000 labels.",
        ));
    }
    let mut seen: HashSet<String> = HashSet::new();
    for option in options {
        let value = option.get("value").and_then(Value::as_str);
        let label = option.get("label").and_then(Value::as_str);
        let valid = match (value, label) {
            (Some(value), Some(label)) => {
                is_valid_uuid(value)
                    && !label.trim().is_empty()
                    && js_len(label) <= 1024
                    && !seen.contains(value)
            }
            _ => false,
        };
        if !valid {
            return Err(bad(
                "Project label variable choices must have unique label IDs and nonempty display names.",
            ));
        }
        if let Some(value) = value {
            seen.insert(value.to_string());
        }
    }
    Ok(options
        .iter()
        .filter_map(|o| o.get("value").and_then(Value::as_str).map(str::to_string))
        .collect())
}

/// `ObjectID.isValidUUID`: a hyphenated UUID.
pub(crate) fn is_valid_uuid(text: &str) -> bool {
    text.len() == 36
        && text
            .char_indices()
            .all(|(i, c)| matches!(i, 8 | 13 | 18 | 23) == (c == '-'))
        && Uuid::parse_str(text).is_ok()
}

/// `IncludesAnyOfGroups`' own bounds.
pub(super) fn check_label_groups(groups: &[Vec<String>]) -> Result<(), PlatformError> {
    if groups.is_empty() || groups.len() > 32 {
        return Err(bad("IncludesAnyOfGroups requires between 1 and 32 groups."));
    }
    let mut total = 0usize;
    for group in groups {
        if group.len() > 1000 {
            return Err(bad(
                "IncludesAnyOfGroups requires arrays of at most 1000 ids.",
            ));
        }
        total += group.len();
        if group.iter().any(|id| id.is_empty() || js_len(id) > 256) {
            return Err(bad(
                "IncludesAnyOfGroups ids must be nonempty strings of at most 256 characters.",
            ));
        }
    }
    if total > 10_000 {
        return Err(bad(
            "IncludesAnyOfGroups supports at most 10000 ids in total.",
        ));
    }
    Ok(())
}

/// `DashboardLabelVariable.getFilter`: the widget's own labels, and the labels the visitor
/// picked in the label variable it follows - each one of that variable's own choices.
pub(super) fn label_filter(
    label_ids: Option<Vec<String>>,
    label_variable_id: Option<String>,
    variables: &[ListVariable],
) -> Result<Option<LabelFilter>, PlatformError> {
    let fixed = unique(label_ids.unwrap_or_default());
    let fixed_filter = || (!fixed.is_empty()).then(|| LabelFilter::AnyOf(fixed.clone()));
    let Some(label_variable_id) = label_variable_id else {
        return Ok(fixed_filter());
    };
    let matching: Vec<&ListVariable> = variables
        .iter()
        .filter(|variable| variable.id == label_variable_id)
        .collect();
    let variable = match matching.as_slice() {
        [only] if only.is_project_label() => *only,
        _ => {
            return Err(bad(
                "The monitor widget's label variable is missing or is not a project label variable. Edit the widget to select a label variable.",
            ))
        }
    };
    let allowed: HashSet<String> = label_variable_options(variable)?.into_iter().collect();
    let selected: Vec<String> = match variable.resolve_value() {
        Some(ResolvedVariableValue::Multi(values)) => values,
        Some(ResolvedVariableValue::Scalar(value)) => vec![value],
        None => Vec::new(),
    };
    if selected.len() > 100 || selected.iter().any(|value| !allowed.contains(value)) {
        return Err(bad(
            "Choose up to 100 labels offered by this dashboard variable, or select All.",
        ));
    }
    if selected.is_empty() {
        return Ok(fixed_filter());
    }
    let dynamic = unique(selected);
    if fixed.is_empty() {
        return Ok(Some(LabelFilter::AnyOf(dynamic)));
    }
    let groups = vec![fixed.clone(), dynamic];
    check_label_groups(&groups)?;
    Ok(Some(LabelFilter::AnyOfEachGroup(groups)))
}

/// The column a widget maps the attribute `key` to. An attribute of the resource is the same one
/// by either of its names, `host.name` and `resource.host.name`.
fn column_of<'a>(attribute_to_column: &[(&str, &'a str)], key: &str) -> Option<&'a str> {
    let find = |key: &str| {
        let mapped = attribute_to_column.iter().find(|(attr, _)| *attr == key);
        mapped.map(|&(_, column)| column)
    };
    find(key).or_else(|| find(key.strip_prefix("resource.")?))
}

/// `DashboardModelQueryInterpolation.applyToQuery`: each Telemetry Attribute variable whose key
/// the widget maps to one of its columns narrows that column to the pick, and "All" lifts any
/// filter on it.
pub(super) fn apply_variables_to_columns(
    query: &mut Map<String, Value>,
    variables: &[ListVariable],
    attribute_to_column: &[(&str, &str)],
) {
    for variable in variables {
        if !variable.is_telemetry_attribute() {
            continue;
        }
        let Some(key) = variable.attribute_key.as_deref().filter(|k| !k.is_empty()) else {
            continue;
        };
        let Some(column) = column_of(attribute_to_column, key) else {
            continue;
        };
        match variable.resolve_value() {
            None => {
                query.remove(column);
            }
            Some(ResolvedVariableValue::Multi(values)) => {
                query.insert(column.to_string(), includes(&values));
            }
            Some(ResolvedVariableValue::Scalar(value)) => {
                query.insert(column.to_string(), Value::String(value));
            }
        }
    }
}
