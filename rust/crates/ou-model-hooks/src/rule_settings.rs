//! What a rule applies to can be written in two ways: as conditions (`criteria`), which the
//! Dashboard writes, or as one setting for each (`hostNamePattern`, `hostLabels`), which people
//! write through the API, Terraform and workflows. `criteria` decides while it is set.
//!
//! What was written last counts, whichever way it was written. Settings written to a rule with
//! conditions take their place, together with what the conditions say of the settings that the
//! write leaves out. A change that settings cannot say is refused, and so are conditions and
//! settings that say different things. So the settings beside `criteria` are empty or say the
//! same as it does, and nobody reads one that decides nothing.

use crate::feed::is_uuid;
use crate::js;
use crate::rule_criteria::{self, operator};
use crate::rule_criteria_hooks::{self, fields_of, is_pattern};
use crate::rule_matching::text_pattern;
use crate::service_references::rows_of_update;
use crate::wave4_defaults_and_checks::project_id_of;
use ou_db_pg::metadata::{find_column, find_relation};
use ou_db_pg::project_references::{unavailable_references, ProjectScopedReference};
use ou_db_pg::query::written_boolean;
use ou_db_pg::{
    relation_id, CreateBy, DbError, HookContext, ListChange, PgRow, UpdateBy, REMINDER_RULE_TABLES,
};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// A pattern that never matches. A Dashboard of an older version wrote it into a rule's first
/// pattern beside its conditions, where it says nothing.
pub(crate) const NEVER_MATCHES: &str = "(?!)";

/// What a setting says.
#[derive(Debug, Clone, PartialEq)]
enum Setting {
    Text(String),
    /// The ids of records, in lower case, or words.
    List(BTreeSet<String>),
}

/// What a rule's settings say, by their columns. One that is empty is not here.
type Settings = BTreeMap<&'static str, Setting>;

/// What `value` says as a setting; `None` when it is empty.
fn setting(value: &Value) -> Option<Setting> {
    match value {
        Value::String(text) if js::trim(text).is_empty() || text == NEVER_MATCHES => None,
        Value::String(text) => Some(Setting::Text(text.clone())),
        Value::Array(entries) => list(entries.iter().filter_map(relation_id::read)),
        _ => None,
    }
}

fn list(entries: impl IntoIterator<Item = String>) -> Option<Setting> {
    let entries: BTreeSet<String> = entries
        .into_iter()
        .map(|entry| match js::trim(&entry) {
            id if is_uuid(id) => id.to_lowercase(),
            word => word.to_string(),
        })
        .collect();
    (!entries.is_empty()).then_some(Setting::List(entries))
}

/// The settings `row` gives a value.
fn settings_in(table: &PgTableDescriptor, row: &PgRow) -> Settings {
    let says = |field: &&'static str| Some((*field, setting(row.get(*field)?)?));
    fields_of(table).iter().filter_map(says).collect()
}

/// The settings `row` names and leaves empty.
fn emptied_in(table: &PgTableDescriptor, row: &PgRow) -> Vec<&'static str> {
    let is_emptied = |field: &&str| row.get(*field).is_some_and(|held| setting(held).is_none());
    fields_of(table)
        .iter()
        .copied()
        .filter(is_emptied)
        .collect()
}

/// `settings` as a rule's columns hold them, every other one empty.
fn columns_of(table: &PgTableDescriptor, settings: &Settings) -> PgRow {
    let stored = |field: &&'static str| {
        let names_records = find_relation(table, field).is_some();
        let value = match settings.get(field) {
            Some(Setting::Text(text)) => json!(text),
            Some(Setting::List(ids)) if names_records => {
                ids.iter().map(|id| json!({ "_id": id })).collect()
            }
            Some(Setting::List(words)) => json!(words),
            None if names_records => json!([]),
            None => Value::Null,
        };
        (field.to_string(), value)
    };
    fields_of(table).iter().map(stored).collect()
}

/// The columns of `rule` once it goes by `settings` alone. Whether a reminder rule is on, its
/// conditions said.
fn without_criteria(table: &PgTableDescriptor, rule: &PgRow, settings: &Settings) -> PgRow {
    let mut columns = columns_of(table, settings);
    columns.insert("criteria".to_string(), Value::Null);
    let is_on = rule.get("isEnabled").cloned();
    columns.extend(is_on.map(|is_on| ("isEnabled".to_string(), is_on)));
    columns
}

/// The conditions in `row`, if it has any.
fn criteria_in(row: &PgRow) -> Option<&Value> {
    row.get("criteria").filter(|criteria| !criteria.is_null())
}

fn filters_of(criteria: &Value) -> &[Value] {
    let filters = criteria.get("filters").and_then(Value::as_array);
    filters.map_or(&[], Vec::as_slice)
}

/// What `criteria` says as settings, all of which must hold; `None` when they cannot say it.
fn as_settings(table: &PgTableDescriptor, criteria: &Value) -> Option<Settings> {
    if rule_criteria::validation_error(criteria).is_some() {
        return None;
    }
    let filters = filters_of(criteria);
    if filters.len() > 1 && criteria.get("filterCondition")? != "All" {
        return None;
    }
    let mut settings = Settings::new();
    for filter in filters {
        let (field, says) = as_setting(table, filter)?;
        if settings.insert(field, says).is_some() {
            return None;
        }
    }
    Some(settings)
}

fn as_setting(table: &PgTableDescriptor, filter: &Value) -> Option<(&'static str, Setting)> {
    let named = filter.get("field")?.as_str()?;
    let field = *fields_of(table).iter().find(|field| **field == named)?;
    let (compared, value) = (filter.get("operator")?.as_str()?, filter.get("value")?);
    if let Value::Array(values) = value {
        let is_any_of = compared == operator::HAS_ANY_OF
            || (compared == operator::HAS_ALL_OF && values.len() == 1);
        let says = list(values.iter().filter_map(relation_id::read));
        return says.filter(|_| is_any_of).map(|says| (field, says));
    }
    let column = find_column(table, field)?;
    let is_type = column.column_type == Some("Monitor Type");
    let text = match compared {
        operator::MATCHES_PATTERN => js::to_string(value),
        operator::EQUALS if is_type => js::to_string(value),
        _ if is_pattern(field) => {
            let (pattern, is_negated) = text_pattern(compared, value)?;
            (!is_negated).then_some(pattern)?
        }
        _ => return None,
    };
    // Some settings are read without the spaces around them.
    let is_kept = js::trim(&text) == text && rule_criteria_hooks::fits(column, &text);
    let says = setting(&json!(text)).filter(|_| is_kept);
    says.map(|says| (field, says))
}

/// [`as_settings`] but for the records that are gone, which no setting can name. A condition on
/// none but those matches nothing, and no setting says that.
async fn said_by(
    ctx: HookContext<'_>,
    project_id: Option<&str>,
    criteria: &Value,
) -> Result<Option<Settings>, DbError> {
    let Some(mut said) = as_settings(ctx.table, criteria) else {
        return Ok(None);
    };
    for (field, says) in &mut said {
        let (Setting::List(ids), Some(list)) = (says, find_relation(ctx.table, field)) else {
            continue;
        };
        let named: Vec<ProjectScopedReference> = ids
            .iter()
            .map(|id| ProjectScopedReference::new(*field, id, list.target_table))
            .collect();
        for gone in unavailable_references(ctx.service, project_id, &named, None).await? {
            ids.remove(&gone.id);
        }
        if ids.is_empty() {
            return Ok(None);
        }
    }
    Ok(Some(said))
}

/// The settings that go with the `criteria` in `written`: the same as it says where somebody goes
/// by the settings, as this write says them too or the rule had some (`has_settings`), else none.
async fn beside_criteria(
    ctx: HookContext<'_>,
    project_id: Option<&str>,
    written: &PgRow,
    has_settings: bool,
) -> Result<Settings, DbError> {
    let says = settings_in(ctx.table, written);
    let Some(criteria) = criteria_in(written).filter(|_| has_settings || !says.is_empty()) else {
        return Ok(Settings::new());
    };
    let said = said_by(ctx, project_id, criteria).await?;
    let is_the_same = |said: &Settings| {
        let is_said = |(field, says): (&&str, &Setting)| said.get(*field) == Some(says);
        let emptied = emptied_in(ctx.table, written);
        says.iter().all(is_said) && !emptied.iter().any(|field| said.contains_key(field))
    };
    if let Some(said) = said.filter(is_the_same) {
        return Ok(said);
    }
    if says.is_empty() {
        return Ok(says);
    }
    // One that can never match is refused as that.
    rule_criteria_hooks::check(ctx.table, written)?;
    Err(DbError::BadData(format!(
        "criteria and {} say different things about what this rule applies to. Send only one of them: criteria, or the settings with criteria as null.",
        names(says.keys())
    )))
}

fn names<'a>(fields: impl IntoIterator<Item = &'a &'static str>) -> String {
    let fields: Vec<&str> = fields.into_iter().copied().collect();
    fields.join(", ")
}

/// Empties the patterns that never match beside the conditions in `written`.
fn empty_shadows(table: &PgTableDescriptor, written: &mut PgRow) {
    if criteria_in(written).is_none() {
        return;
    }
    for field in fields_of(table) {
        let shadow = written.get_mut(*field);
        if let Some(shadow) = shadow.filter(|says| **says == NEVER_MATCHES) {
            *shadow = Value::Null;
        }
    }
}

/// Whether `written` says that a reminder rule is on, as its conditions may do too. They win: a
/// Dashboard of an older version sends an `isEnabled` of false beside them, always.
fn switch_in(written: &PgRow) -> Option<bool> {
    let in_criteria = criteria_in(written).and_then(|criteria| criteria.get("isEnabled"));
    let beside_them = || written.get("isEnabled").and_then(written_boolean);
    in_criteria.and_then(Value::as_bool).or_else(beside_them)
}

/// Writes in the conditions of a reminder rule, where its table keeps it, whether the rule is on.
fn set_switch(written: &mut PgRow, is_on: bool) {
    if let Some(Value::Object(criteria)) = written.get_mut("criteria") {
        criteria.insert("isEnabled".to_string(), json!(is_on));
        written.insert("isEnabled".to_string(), json!(is_on));
    }
}

/// Settles what a new rule applies to.
pub(crate) async fn settle_create(
    ctx: HookContext<'_>,
    create_by: &mut CreateBy,
) -> Result<(), DbError> {
    empty_shadows(ctx.table, &mut create_by.data);
    if REMINDER_RULE_TABLES.contains(&ctx.table.table_name) {
        let is_on = switch_in(&create_by.data).unwrap_or(true);
        set_switch(&mut create_by.data, is_on);
    }
    let project_id = project_id_of(&create_by.data, &create_by.props);
    let settings = beside_criteria(ctx, project_id.as_deref(), &create_by.data, false).await?;
    for (field, value) in columns_of(ctx.table, &settings) {
        if settings.contains_key(field.as_str()) {
            create_by.data.entry(field).or_insert(value);
        }
    }
    Ok(())
}

/// Settles what the rules that an update writes apply to after it.
pub(crate) async fn settle_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let table = ctx.table;
    let fields = fields_of(table);
    empty_shadows(table, &mut update_by.data);
    let writes_criteria = update_by.data.contains_key("criteria");
    if !writes_criteria
        && !fields
            .iter()
            .any(|field| update_by.data.contains_key(*field))
    {
        return Ok(());
    }
    let (lists, mut columns): (Vec<&str>, Vec<&str>) = fields
        .iter()
        .partition(|field| find_relation(table, field).is_some());
    columns.push("criteria");
    let is_reminder_rule = REMINDER_RULE_TABLES.contains(&table.table_name);
    if is_reminder_rule {
        columns.push("isEnabled");
    }
    let rules = rows_of_update(ctx, update_by, &columns, &lists).await?;
    if rules.is_empty() {
        return Ok(());
    }

    let settled = if criteria_in(&update_by.data).is_some() {
        let have_settings = rules
            .iter()
            .all(|rule| !settings_in(table, rule).is_empty());
        let project_id = rules.first().and_then(project_of);
        let written = &update_by.data;
        let settings = beside_criteria(ctx, project_id.as_deref(), written, have_settings).await?;
        if is_reminder_rule {
            let is_on = switch_in(written).or_else(|| switch_of(&rules));
            let is_on = is_on.ok_or_else(|| {
                DbError::BadData(
                    "Some of these rules are on and some are off. Send isEnabled together with criteria.".to_string(),
                )
            })?;
            set_switch(&mut update_by.data, is_on);
        }
        Some(columns_of(table, &settings))
    } else {
        let mut each = Vec::with_capacity(rules.len());
        for rule in &rules {
            each.push(match criteria_in(rule) {
                None => None,
                Some(criteria) if writes_criteria => {
                    Some(criteria_taken_off(table, rule, criteria, &update_by.data)?)
                }
                Some(criteria) => settings_written(ctx, rule, criteria, update_by).await?,
            });
        }
        each.dedup();
        if each.len() > 1 {
            return Err(DbError::BadData(
                "These rules apply to different things, so this change would mean something else for each. Change what they apply to one rule at a time.".to_string(),
            ));
        }
        each.pop().flatten()
    };
    for (column, value) in settled.into_iter().flatten() {
        // Whether a rule is on is stored in another way while it has conditions.
        let is_so = |rule: &PgRow| {
            let held = rule.get(&column).unwrap_or(&Value::Null);
            let says_the_same = || setting(held).is_some_and(|says| Some(says) == setting(&value));
            column != "isEnabled" && (*held == value || says_the_same())
        };
        if !update_by.data.contains_key(&column) && !rules.iter().all(is_so) {
            update_by.data.insert(column, value);
        }
    }
    Ok(())
}

/// Whether the reminder rules in `rules` are on; `None` when some are and some are not.
fn switch_of(rules: &[PgRow]) -> Option<bool> {
    let is_on = |rule: &PgRow| rule.get("isEnabled").and_then(written_boolean);
    let first = rules.first().and_then(is_on)?;
    rules
        .iter()
        .all(|rule| is_on(rule) == Some(first))
        .then_some(first)
}

fn project_of(rule: &PgRow) -> Option<String> {
    rule.get("projectId").and_then(relation_id::read)
}

/// `rule` once `written` takes its `criteria` off it: it goes by its settings. One that has none,
/// and is written none, is refused: nobody said that it should apply to everything.
fn criteria_taken_off(
    table: &PgTableDescriptor,
    rule: &PgRow,
    criteria: &Value,
    written: &PgRow,
) -> Result<PgRow, DbError> {
    let mut settings = settings_in(table, rule);
    let (says, emptied) = (settings_in(table, written), emptied_in(table, written));
    let has_none = settings.is_empty() && says.is_empty() && emptied.is_empty();
    if has_none && !filters_of(criteria).is_empty() {
        return Err(DbError::BadData(
            "Without its criteria this rule would have nothing to go by: its settings are empty. Send the settings it should go by together with criteria as null. If it should apply to everything, send criteria with no filters.".to_string(),
        ));
    }
    settings.retain(|field, _| !emptied.contains(field));
    settings.extend(says);
    Ok(without_criteria(table, rule, &settings))
}

/// `rule`, which goes by `criteria`, once `update_by` writes settings to it; `None` when they say
/// nothing of it.
async fn settings_written(
    ctx: HookContext<'_>,
    rule: &PgRow,
    criteria: &Value,
    update_by: &mut UpdateBy,
) -> Result<Option<PgRow>, DbError> {
    let table = ctx.table;
    let UpdateBy {
        data, entries_sent, ..
    } = update_by;
    // Entries come into the list the rule goes by, and off it, not the one that stands beside it.
    let entries: Vec<(&'static str, &ListChange)> = fields_of(table)
        .iter()
        .filter_map(|field| Some((*field, entries_sent.get(*field)?)))
        .collect();
    for (field, _) in &entries {
        data.remove(*field);
    }
    let says = settings_in(table, data);
    let mut emptied = emptied_in(table, data);
    emptied.retain(|field| {
        let is_on_it = |filter: &Value| filter.get("field").and_then(Value::as_str) == Some(*field);
        let says_nothing = data.get(*field).and_then(Value::as_str) == Some(NEVER_MATCHES);
        !says_nothing && filters_of(criteria).iter().any(is_on_it)
    });
    let shown = settings_in(table, rule);
    if let Some(field) = emptied.iter().find(|field| !shown.contains_key(*field)) {
        return Err(DbError::BadData(format!(
            "{field} is empty already: what limits this rule by it is a condition in criteria. Send criteria without that condition, or leave {field} out."
        )));
    }
    let changed = names(
        says.keys()
            .chain(&emptied)
            .chain(entries.iter().map(|(field, _)| field)),
    );
    if changed.is_empty() {
        return Ok(None);
    }
    let said = said_by(ctx, project_of(rule).as_deref(), criteria).await?;
    let said = said.ok_or_else(|| {
        DbError::BadData(format!(
            "This rule goes by its criteria, which its settings cannot say: with {changed} alone it would lose the rest of what it applies to. Send criteria with the conditions the rule should have, or send criteria as null together with every setting it should go by."
        ))
    })?;
    let mut settings = said.clone();
    settings.retain(|field, _| !emptied.contains(field));
    for (field, change) in entries {
        let mut ids = match settings.remove(field) {
            Some(Setting::List(ids)) => ids,
            _ => BTreeSet::new(),
        };
        ids.extend(change.add.iter().map(ToString::to_string));
        ids.retain(|id| !change.remove.iter().any(|gone| gone.to_string() == *id));
        settings.extend(list(ids).map(|left| (field, left)));
    }
    settings.extend(says);
    Ok(Some(if settings == said {
        columns_of(table, &settings)
    } else {
        without_criteria(table, rule, &settings)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::find_table;
    use ou_schema_ir::pg_tables;

    const LABEL: &str = "11111111-1111-4111-8111-111111111111";
    const OTHER: &str = "22222222-2222-4222-8222-222222222222";

    fn condition(field: &str, compared: &str, value: Value) -> Value {
        json!({ "field": field, "operator": compared, "value": value })
    }

    /// What a rule of `rule` with `filters` says as the settings its columns hold, or `None`.
    fn said(rule: &str, all_or_any: &str, filters: &[Value]) -> Option<Value> {
        let table = find_table(rule)?;
        let criteria = json!({
            "schemaVersion": 1,
            "filterCondition": all_or_any,
            "filters": filters,
        });
        let settings = as_settings(table, &criteria)?;
        let mut columns = columns_of(table, &settings);
        columns.retain(|field, _| settings.contains_key(field.as_str()));
        Some(Value::Object(columns))
    }

    /// Whoever writes a rule by its settings reads there which of the two decides: in the API
    /// reference, Terraform's documentation and the help of the CLI.
    #[test]
    fn every_setting_says_that_conditions_decide() {
        let mut settings = 0;
        for table in pg_tables() {
            for field in fields_of(table) {
                let relation = || find_relation(table, field)?.description;
                let said = find_column(table, field).map_or_else(relation, |of| of.description);
                assert!(
                    said.is_some_and(|said| said.ends_with(
                        "A rule that has criteria goes by them until a setting like this one is written: see criteria."
                    )),
                    "{}.{field}: {said:?}",
                    table.table_name
                );
                settings += 1;
            }
        }
        assert!(settings > 350, "{settings} settings were found");
    }

    #[test]
    fn conditions_that_must_all_hold_are_settings() {
        for (rule, filters, settings) in [
            ("HostLabelRule", vec![], json!({})),
            (
                "HostLabelRule",
                vec![
                    condition("hostNamePattern", "MatchesPattern", json!("^db-")),
                    condition("hostLabels", "HasAnyOf", json!([OTHER, LABEL])),
                ],
                json!({
                    "hostNamePattern": "^db-",
                    "hostLabels": [{ "_id": LABEL }, { "_id": OTHER }],
                }),
            ),
            (
                "HostLabelRule",
                vec![condition(
                    "hostLabels",
                    "HasAllOf",
                    json!([LABEL.to_uppercase()]),
                )],
                json!({ "hostLabels": [{ "_id": LABEL }] }),
            ),
            (
                "IncidentOnCallRule",
                vec![condition("incidentTitlePattern", "Contains", json!("a.b"))],
                json!({ "incidentTitlePattern": "a\\.b" }),
            ),
            (
                "IncidentOnCallRule",
                vec![condition("incidentTitlePattern", "Equals", json!("down"))],
                json!({ "incidentTitlePattern": "^down$" }),
            ),
            (
                "AlertGroupingRule",
                vec![condition("monitorType", "Equals", json!("Website"))],
                json!({ "monitorType": "Website" }),
            ),
            (
                "AutoRemediationRule",
                vec![condition(
                    "dataStoreKinds",
                    "HasAnyOf",
                    json!(["Table", "Bucket"]),
                )],
                json!({ "dataStoreKinds": ["Bucket", "Table"] }),
            ),
            (
                "NetworkSiteAssignmentRule",
                vec![
                    condition("subnetCidr", "MatchesPattern", json!("10.0.0.0/8")),
                    condition("hostnamePattern", "MatchesPattern", json!("store-*")),
                ],
                json!({ "subnetCidr": "10.0.0.0/8", "hostnamePattern": "store-*" }),
            ),
        ] {
            assert_eq!(said(rule, "All", &filters), Some(settings), "{rule}");
        }
        let one = [condition("hostNamePattern", "StartsWith", json!("db"))];
        let settings = json!({ "hostNamePattern": "^db" });
        assert_eq!(said("HostLabelRule", "Any", &one), Some(settings));
    }

    #[test]
    fn what_settings_cannot_say_is_not_said_for_them() {
        let name =
            |compared: &str, value: &str| condition("hostNamePattern", compared, json!(value));
        let labels = |compared: &str| condition("hostLabels", compared, json!([LABEL, OTHER]));
        for (rule, filters) in [
            ("HostLabelRule", vec![name("NotEquals", "db")]),
            ("HostLabelRule", vec![name("DoesNotContain", "db")]),
            ("HostLabelRule", vec![name("DoesNotMatchPattern", "db")]),
            ("HostLabelRule", vec![labels("HasNoneOf")]),
            ("HostLabelRule", vec![labels("HasAllOf")]),
            // Twice the same setting.
            (
                "HostLabelRule",
                vec![name("Contains", "db"), name("Contains", "prod")],
            ),
            // Longer than the column once its signs are escaped, and read without its spaces.
            ("HostLabelRule", vec![name("Contains", &".".repeat(300))]),
            ("HostLabelRule", vec![name("Contains", " db")]),
            ("HostLabelRule", vec![name("MatchesPattern", NEVER_MATCHES)]),
            // One no column holds, and one that cannot match.
            (
                "AlertOnCallRule",
                vec![condition("alertOwners", "HasAnyOf", json!([LABEL]))],
            ),
            ("HostLabelRule", vec![name("MatchesPattern", "[unclosed")]),
            // A subnet and a wildcard are no regular expressions.
            (
                "NetworkSiteAssignmentRule",
                vec![condition("hostnamePattern", "Contains", json!("store"))],
            ),
            (
                "NetworkDeviceAutoImportRule",
                vec![condition("ipMatchTarget", "StartsWith", json!("10."))],
            ),
        ] {
            assert_eq!(said(rule, "All", &filters), None, "{rule}: {filters:?}");
        }
        let either = [name("Contains", "db"), labels("HasAnyOf")];
        assert_eq!(said("HostLabelRule", "Any", &either), None);
    }
}
