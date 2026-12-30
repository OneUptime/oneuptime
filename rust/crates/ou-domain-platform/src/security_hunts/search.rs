//! The security events search, compiled on the server (Node's `Utils/SecurityEvent/
//! SecurityEventSearch` and `SecurityHuntSearch`): the Events search bar's text and the facet
//! sidebar's chips, as the query a read of the `SecurityEvent` table sends.
//!
//! The Events page compiles them in the browser and sends the query; a saved hunt's scheduled
//! run compiles them here, into the same `{_type, value}` wire query the page sends, and
//! counts with the same read (`ou_analytics_api::reads::count_rows_as`), so a hunt finds on
//! its schedule exactly what its page shows.
//!
//! The search speaks the shared telemetry grammar ([`crate::slo_request_filter`], Node's
//! `TelemetrySearchQuery`): `severity:High`, `-@threat.matched:true`, `user:(alice OR bob)`
//! and `@device.hostname:web-*` mean here what they mean in the other explorers. This module
//! supplies what the grammar cannot know - which field names this signal has, which of its
//! columns are numeric or read as "contains", and how a token and a chip land on the query.

use super::hunt::{arrival_event_time_bounds, messages, read_filters, SecurityHuntFilters};
use crate::slo_request_filter::{
    parse_search_query, predicate_to_wire_value, SearchToken, SearchTokenType, SearchValueOperator,
};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_model_hooks::js;
use ou_security::sigma::watchlists::is_watchlist_name;
use serde_json::{json, Map, Value};

/// What a person may type on the left of the colon, lowercased, and the column it filters
/// (`SECURITY_EVENT_FIELD_ALIASES`): the friendly name and the column's own.
pub const SECURITY_EVENT_FIELD_ALIASES: [(&str, &str); 63] = [
    ("severity", "severityName"),
    ("severityname", "severityName"),
    ("severityid", "severityId"),
    ("class", "className"),
    ("eventclass", "className"),
    ("classname", "className"),
    ("classuid", "classUid"),
    ("category", "categoryName"),
    ("categoryname", "categoryName"),
    ("categoryuid", "categoryUid"),
    ("activity", "activityName"),
    ("activityname", "activityName"),
    ("status", "statusName"),
    ("outcome", "statusName"),
    ("statusname", "statusName"),
    ("message", "message"),
    ("vendor", "vendorName"),
    ("vendorname", "vendorName"),
    ("product", "productName"),
    ("productname", "productName"),
    ("rule", "ruleName"),
    ("rulename", "ruleName"),
    ("ruleid", "ruleId"),
    ("user", "principalUser"),
    ("principaluser", "principalUser"),
    ("host", "principalHost"),
    ("principalhost", "principalHost"),
    ("ip", "principalIp"),
    ("principalip", "principalIp"),
    ("process", "principalProcess"),
    ("principalprocess", "principalProcess"),
    ("processname", "processName"),
    ("image", "processPath"),
    ("processpath", "processPath"),
    ("commandline", "processCommandLine"),
    ("cmdline", "processCommandLine"),
    ("processcommandline", "processCommandLine"),
    ("parentprocessname", "parentProcessName"),
    ("parentimage", "parentProcessPath"),
    ("parentprocesspath", "parentProcessPath"),
    ("parentcommandline", "parentProcessCommandLine"),
    ("parentprocesscommandline", "parentProcessCommandLine"),
    ("targetuser", "targetUser"),
    ("targethost", "targetHost"),
    ("targetip", "targetIp"),
    ("targetport", "targetPort"),
    ("resource", "targetResource"),
    ("targetresource", "targetResource"),
    ("observable", "observables"),
    ("observables", "observables"),
    ("tactic", "mitreTactics"),
    ("mitretactics", "mitreTactics"),
    ("technique", "mitreTechniques"),
    ("mitretechniques", "mitreTechniques"),
    ("uid", "eventUid"),
    ("eventuid", "eventUid"),
    ("trace", "traceId"),
    ("traceid", "traceId"),
    ("span", "spanId"),
    ("spanid", "spanId"),
    ("session", "sessionId"),
    ("sessionid", "sessionId"),
    ("requestoutcome", "requestOutcome"),
];

/// Columns stored as numbers: an equality typed against one reaches ClickHouse as a number
/// (`SECURITY_EVENT_NUMERIC_FIELDS`).
pub const SECURITY_EVENT_NUMERIC_FIELDS: [&str; 4] =
    ["severityId", "categoryUid", "classUid", "targetPort"];

/// Columns where a bare value means "contains" (`SECURITY_EVENT_CONTAINS_FIELDS`): a sentence,
/// an array, a command line or a path.
pub const SECURITY_EVENT_CONTAINS_FIELDS: [&str; 10] = [
    "message",
    "observables",
    "mitreTactics",
    "mitreTechniques",
    "principalProcess",
    "processPath",
    "processCommandLine",
    "parentProcessPath",
    "parentProcessCommandLine",
    "targetResource",
];

/// The column a typed field name filters, read lowercased (`COLUMN_BY_FIELD_ALIAS`).
pub fn column_of_field(typed: &str) -> Option<&'static str> {
    let lowered = typed.to_lowercase();
    SECURITY_EVENT_FIELD_ALIASES
        .iter()
        .find(|(alias, _)| *alias == lowered)
        .map(|(_, column)| *column)
}

/// The field names the grammar glues back together across a space
/// (`SECURITY_EVENT_SEARCH_FIELD_KEYS`): every alias, and nothing else.
fn search_field_keys() -> Vec<&'static str> {
    SECURITY_EVENT_FIELD_ALIASES
        .iter()
        .map(|(alias, _)| *alias)
        .collect()
}

/// The search, read (`SecurityEventSearchFilters`): its words, and each field and attribute
/// with its compiled predicate, in the order a JavaScript object keeps them - each key where it
/// was first written, holding every condition typed on it (with two exact values keeping the
/// later one).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SecurityEventSearchFilters {
    /// The words that were part of no filter, joined: a substring of `message`.
    pub free_text: Option<String>,
    /// Column and compiled predicate.
    pub fields: Vec<(String, Value)>,
    /// Source attribute key and compiled predicate.
    pub attributes: Vec<(String, Value)>,
}

/// A condition typed on a field or source attribute, beside those typed on it before
/// (`addCondition`): an event has to meet them all, so `host:web-* -host:web-1` excludes `web-1`
/// and `severityId:>=3 severityId:<=4` is a range. A condition typed twice is one. Of two that
/// name the value itself the later one is meant: no event meets both, so a saved hunt would find
/// nothing from then on.
fn add_condition(entries: &mut Vec<(String, Value)>, key: &str, condition: Value) {
    let Some((_, held)) = entries.iter_mut().find(|(k, _)| k == key) else {
        entries.push((key.to_string(), condition));
        return;
    };
    let mut all = match held.take() {
        Value::Array(conditions) => conditions,
        only => vec![only],
    };
    if names_the_value(&condition) {
        all.retain(|other| !names_the_value(other));
    }
    if !all.contains(&condition) {
        all.push(condition);
    }
    *held = match <[Value; 1]>::try_from(all) {
        Ok([only]) => only,
        Err(all) => all.into_iter().map(as_operator).collect(),
    };
}

/// Whether a condition names the value itself, of which an event has one.
fn names_the_value(condition: &Value) -> bool {
    let type_name = condition.get("_type").and_then(Value::as_str);
    condition.is_string()
        || condition.is_number()
        || matches!(type_name, Some("EqualTo" | "Includes"))
}

/// A condition as a list of conditions holds it: the read takes a list as "all of these" when
/// each entry is an operator, so a plain text or number goes in as an `EqualTo`.
fn as_operator(condition: Value) -> Value {
    match condition {
        Value::String(text) => json!({ "_type": "EqualTo", "value": text }),
        Value::Number(number) => json!({ "_type": "EqualTo", "value": number }),
        operator => operator,
    }
}

/// The watchlist a value names between % signs (`readSecurityWatchlistPlaceholder`): the whole
/// value, trimmed, a list's name between two % signs and nothing more.
pub fn read_watchlist_placeholder(value: &str) -> Option<&str> {
    let text = js::trim(value);
    if js::length(text) < 3 {
        return None;
    }
    let name = text.strip_prefix('%')?.strip_suffix('%')?;
    (!name.contains('%') && is_watchlist_name(name)).then_some(name)
}

/// A field or an attribute read against a watchlist (`compileWatchlistSearchValue`):
/// `user:%vip_users%` is on the list, `-ip:%admins%` or `ip:!%admins%` is not.
pub fn compile_watchlist_value(token: &SearchToken) -> Option<Value> {
    let operator = token.predicate.operator;
    if !matches!(
        operator,
        SearchValueOperator::Equals | SearchValueOperator::NotEquals
    ) {
        return None;
    }
    let name = read_watchlist_placeholder(&token.predicate.value)?;
    let kind = if operator == SearchValueOperator::NotEquals {
        "NotOnWatchlist"
    } else {
        "OnWatchlist"
    };
    Some(json!({ "_type": kind, "value": name }))
}

/// A field token's predicate on its column (`compileFieldValue`).
fn compile_field_value(column: &str, token: &SearchToken) -> Value {
    let is_numeric = SECURITY_EVENT_NUMERIC_FIELDS.contains(&column);
    // A number is never on a list: `targetPort:%x%` is the value as typed.
    if !is_numeric {
        if let Some(watchlist) = compile_watchlist_value(token) {
            return watchlist;
        }
    }
    let compiled = predicate_to_wire_value(&token.predicate);
    // Only a bare equality is read again; every other operator carries its own type.
    let Value::String(text) = &compiled else {
        return compiled;
    };
    if is_numeric {
        let number = js::string_to_number(text);
        return if number.is_finite() {
            js::number_value(number)
        } else {
            compiled
        };
    }
    if SECURITY_EVENT_CONTAINS_FIELDS.contains(&column)
        && token.predicate.operator == SearchValueOperator::Equals
        && !token.negated
    {
        return json!({ "_type": "Search", "value": text });
    }
    compiled
}

/// A search read into the predicates it stands for (`parseSecurityEventSearch`). Each field and
/// attribute holds every condition typed on it that an event can meet together, with two exact
/// values keeping the later one. A field that is no column of this table is a source attribute.
pub fn parse_security_event_search(raw: &str) -> SecurityEventSearchFilters {
    let keys = search_field_keys();
    let mut filters = SecurityEventSearchFilters::default();
    let mut free_text: Vec<String> = Vec::new();
    for token in parse_search_query(raw, &keys) {
        match token.token_type {
            SearchTokenType::FreeText => {
                let text = js::trim(&token.predicate.value);
                if !text.is_empty() {
                    free_text.push(text.to_string());
                }
            }
            SearchTokenType::Attribute => {
                if token.key.is_empty() {
                    continue;
                }
                let value = compile_watchlist_value(&token)
                    .unwrap_or_else(|| predicate_to_wire_value(&token.predicate));
                add_condition(&mut filters.attributes, &token.key, value);
            }
            SearchTokenType::Field => match column_of_field(&token.key) {
                Some(column) => {
                    let value = compile_field_value(column, &token);
                    add_condition(&mut filters.fields, column, value);
                }
                None => {
                    let value = compile_watchlist_value(&token)
                        .unwrap_or_else(|| predicate_to_wire_value(&token.predicate));
                    add_condition(&mut filters.attributes, &token.key, value);
                }
            },
        }
    }
    if !free_text.is_empty() {
        filters.free_text = Some(free_text.join(" "));
    }
    filters
}

/// The attributes a query names already, as an object.
fn attributes_of(query: &Map<String, Value>) -> Map<String, Value> {
    match query.get("attributes") {
        Some(Value::Object(attributes)) => attributes.clone(),
        _ => Map::new(),
    }
}

/// The search laid over `query` (`applySecurityEventSearchToQuery`): its words on `message`, its
/// fields on their columns, and its attributes merged into those the query names.
pub fn apply_search_to_query(
    query: &Map<String, Value>,
    filters: &SecurityEventSearchFilters,
) -> Map<String, Value> {
    let mut query = query.clone();
    if let Some(text) = &filters.free_text {
        query.insert(
            "message".to_string(),
            json!({ "_type": "Search", "value": text }),
        );
    }
    for (column, value) in &filters.fields {
        query.insert(column.clone(), value.clone());
    }
    if !filters.attributes.is_empty() {
        let mut attributes = attributes_of(&query);
        for (key, value) in &filters.attributes {
            attributes.insert(key.clone(), value.clone());
        }
        query.insert("attributes".to_string(), Value::Object(attributes));
    }
    query
}

// ---------------------------------------------------------------------------------------------
// The chips
// ---------------------------------------------------------------------------------------------

/// What a chip for a source attribute starts with (`SECURITY_EVENT_ATTRIBUTE_FACET_PREFIX`).
pub const SECURITY_EVENT_ATTRIBUTE_FACET_PREFIX: &str = "attributes.";

/// What an excluded chip's key starts with (`SECURITY_EVENT_EXCLUDE_FACET_PREFIX`).
pub const SECURITY_EVENT_EXCLUDE_FACET_PREFIX: &str = "!";

/// The columns the facet sidebar offers, in its order (`SECURITY_EVENT_FACET_COLUMNS`).
pub const SECURITY_EVENT_FACET_COLUMNS: [&str; 14] = [
    "primaryEntityId",
    "severityName",
    "requestOutcome",
    "className",
    "categoryName",
    "activityName",
    "statusName",
    "vendorName",
    "productName",
    "ruleName",
    "principalUser",
    "principalHost",
    "processName",
    "parentProcessName",
];

/// Whether a chip's key leaves its values out (`isSecurityEventExcludeFacetKey`).
pub fn is_exclude_facet_key(facet_key: &str) -> bool {
    facet_key.starts_with(SECURITY_EVENT_EXCLUDE_FACET_PREFIX)
}

/// The plain key an include-or-exclude key stands for (`getSecurityEventBaseFacetKey`).
pub fn base_facet_key(facet_key: &str) -> &str {
    facet_key
        .strip_prefix(SECURITY_EVENT_EXCLUDE_FACET_PREFIX)
        .unwrap_or(facet_key)
}

/// Whether a chip is a source attribute's (`isSecurityEventAttributeFacetKey`).
pub fn is_attribute_facet_key(facet_key: &str) -> bool {
    base_facet_key(facet_key).starts_with(SECURITY_EVENT_ATTRIBUTE_FACET_PREFIX)
}

/// The source attribute a chip names (`getSecurityEventAttributeKey`).
pub fn attribute_key_of(facet_key: &str) -> &str {
    let base = base_facet_key(facet_key);
    base.get(SECURITY_EVENT_ATTRIBUTE_FACET_PREFIX.len()..)
        .unwrap_or_default()
}

/// Whether a chip's key is one the sidebar can make: a facet column, or a source attribute with
/// a key, included or excluded (`isSecurityEventChipKey`).
pub fn is_chip_key(facet_key: &str) -> bool {
    let base = base_facet_key(facet_key);
    if is_attribute_facet_key(base) {
        return !attribute_key_of(base).is_empty();
    }
    SECURITY_EVENT_FACET_COLUMNS.contains(&base)
}

/// One chip's values as a predicate (`compileFacetSelection`): one value as equality, several as
/// `IN`, and left out as their opposites.
fn compile_facet_selection(values: &[String], is_excluded: bool) -> Value {
    match (values, is_excluded) {
        ([only], true) => json!({ "_type": "NotEqual", "value": only }),
        (_, true) => json!({ "_type": "IncludesNone", "value": values }),
        ([only], false) => Value::String(only.clone()),
        (_, false) => json!({ "_type": "Includes", "value": values }),
    }
}

/// The chips laid over `query` (`applySecurityEventFacetFiltersToQuery`): the excluded first,
/// so an include on the same column wins; an attribute's chip in the attributes.
pub fn apply_facet_filters_to_query(
    query: &Map<String, Value>,
    filters: &SecurityHuntFilters,
) -> Map<String, Value> {
    let mut query = query.clone();
    let mut attributes = attributes_of(&query);
    let excluded_first = filters
        .iter()
        .filter(|(key, _)| is_exclude_facet_key(key))
        .chain(filters.iter().filter(|(key, _)| !is_exclude_facet_key(key)));
    for (facet_key, values) in excluded_first {
        let values: Vec<String> = values.iter().filter(|v| !v.is_empty()).cloned().collect();
        if values.is_empty() {
            continue;
        }
        let compiled = compile_facet_selection(&values, is_exclude_facet_key(facet_key));
        if is_attribute_facet_key(facet_key) {
            let key = attribute_key_of(facet_key);
            if key.is_empty() {
                continue;
            }
            attributes.insert(key.to_string(), compiled);
            continue;
        }
        query.insert(base_facet_key(facet_key).to_string(), compiled);
    }
    if !attributes.is_empty() {
        query.insert("attributes".to_string(), Value::Object(attributes));
    }
    query
}

/// The search and the chips over a base query, the search first and the chips second
/// (`buildSecurityEventSearchQuery`): a chip on a column the search names is the one steered
/// with.
pub fn build_security_event_search_query(
    base: &Map<String, Value>,
    search: &str,
    filters: &SecurityHuntFilters,
) -> Map<String, Value> {
    apply_facet_filters_to_query(
        &apply_search_to_query(base, &parse_security_event_search(search)),
        filters,
    )
}

// ---------------------------------------------------------------------------------------------
// A hunt's search
// ---------------------------------------------------------------------------------------------

/// What is wrong with a hunt's chips, in the shared words (`getSecurityHuntFiltersProblem`): a
/// key the Events sidebar cannot make, more values than a hunt keeps, or a value too long.
pub fn get_filters_problem(value: Option<&Value>) -> Option<&'static str> {
    let mut count = 0;
    for (key, values) in read_filters(value) {
        if !is_chip_key(&key) {
            return Some(messages::UNKNOWN_FILTER);
        }
        if values
            .iter()
            .any(|item| js::length(item) > super::hunt::SECURITY_HUNT_FILTER_VALUE_MAX_LENGTH)
        {
            return Some(messages::FILTER_VALUE_TOO_LONG);
        }
        count += values.len();
    }
    (count > super::hunt::SECURITY_HUNT_FILTER_VALUES_MAX)
        .then_some(messages::TOO_MANY_FILTER_VALUES)
}

/// The watchlists a hunt's search reads (`user:%vip_users%`), by name, each once, in the order
/// the query the search lays names them (`getSecurityHuntWatchlistNames`): what a save checks
/// the project has. A chip names values, never a list.
pub fn get_watchlist_names(search: Option<&str>) -> Vec<String> {
    let search = search.unwrap_or_default();
    if search.is_empty() || !search.contains('%') {
        return Vec::new();
    }
    let filters = parse_security_event_search(search);
    // The query the search lays over `{}`: `message` first when there are words, then each
    // field where it was first written, then the attributes.
    let mut values: Vec<&Value> = Vec::new();
    fn push_into<'a>(out: &mut Vec<&'a Value>, value: &'a Value) {
        match value {
            Value::Array(conditions) => out.extend(conditions),
            only => out.push(only),
        }
    }
    let has_words = filters.free_text.is_some();
    if has_words {
        for (_, value) in filters
            .fields
            .iter()
            .filter(|(column, _)| column == "message")
        {
            push_into(&mut values, value);
        }
    }
    for (_, value) in filters
        .fields
        .iter()
        .filter(|(column, _)| !(has_words && column == "message"))
    {
        push_into(&mut values, value);
    }
    for (_, value) in &filters.attributes {
        push_into(&mut values, value);
    }
    let mut names: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for value in values {
        let is_watchlist = matches!(
            value.get("_type").and_then(Value::as_str),
            Some("OnWatchlist" | "NotOnWatchlist")
        );
        let Some(name) = value.get("value").and_then(Value::as_str) else {
            continue;
        };
        let key = js::trim(name).to_lowercase();
        if is_watchlist && !key.is_empty() && !seen.contains(&key) {
            seen.push(key);
            names.push(js::trim(name).to_string());
        }
    }
    names
}

/// What a hunt's read covers (`buildSecurityHuntQuery`'s window).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HuntRead {
    /// The events that happened from `start` to `end`, as the Events page reads them.
    Happened {
        /// The first moment.
        start: DateTime<Utc>,
        /// The last moment, taken in.
        end: DateTime<Utc>,
    },
    /// A scheduled run (#10488): the events that arrived after `after` and up to `until`,
    /// whenever they happened within a day before.
    Arrived {
        /// Exclusive.
        after: DateTime<Utc>,
        /// Inclusive.
        until: DateTime<Utc>,
    },
}

/// A moment as a query carries it: UTC, to the millisecond.
fn moment(at: DateTime<Utc>) -> Value {
    Value::String(at.to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// The read of a hunt's search over one project (`buildSecurityHuntQuery`): the events that
/// happened in a window, or those that arrived in a run's range, held to the times they can
/// have happened, so the read stays on the parts of the table they are in.
pub fn build_security_hunt_query(
    project_id: &str,
    search: Option<&str>,
    filters: &SecurityHuntFilters,
    read: HuntRead,
) -> Map<String, Value> {
    let mut base = Map::new();
    base.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let in_between = |start, end| json!({ "_type": "InBetween", "startValue": moment(start), "endValue": moment(end) });
    match read {
        HuntRead::Happened { start, end } => {
            base.insert("time".to_string(), in_between(start, end));
        }
        HuntRead::Arrived { after, until } => {
            let (happened_after, happened_before) = arrival_event_time_bounds(after, until);
            base.insert(
                "time".to_string(),
                in_between(happened_after, happened_before),
            );
            base.insert(
                "securityEventArrival".to_string(),
                json!({ "arrivedAfter": moment(after), "arrivedUntil": moment(until) }),
            );
        }
    }
    build_security_event_search_query(&base, search.unwrap_or_default(), filters)
}

#[cfg(test)]
mod tests {
    use super::super::hunt::{floor_to_second, read_filters};
    use super::*;

    fn parsed(search: &str) -> SecurityEventSearchFilters {
        parse_security_event_search(search)
    }

    fn fields(search: &str) -> Value {
        Value::Object(parsed(search).fields.into_iter().collect())
    }

    fn chips(value: Value) -> SecurityHuntFilters {
        read_filters(Some(&value))
    }

    const PROJECT: &str = "10000000-0000-4000-8000-000000000001";

    #[test]
    fn every_alias_names_a_column_read_whatever_its_case() {
        assert_eq!(column_of_field("Severity"), Some("severityName"));
        assert_eq!(column_of_field("REQUESTOUTCOME"), Some("requestOutcome"));
        assert_eq!(column_of_field("constructor"), None);
        assert_eq!(column_of_field("note"), None);
    }

    #[test]
    fn a_field_lands_on_its_column_by_any_of_its_names() {
        assert_eq!(
            fields("processname:powershell.exe commandline:-enc severity:High"),
            json!({
                "processName": "powershell.exe",
                "processCommandLine": { "_type": "Search", "value": "-enc" },
                "severityName": "High",
            })
        );
        // A number column is compared as a number; a word there stays the word typed.
        assert_eq!(fields("targetport:3389"), json!({ "targetPort": 3389 }));
        assert_eq!(fields("targetPort:ssh"), json!({ "targetPort": "ssh" }));
        // An explicit operator wins over "contains".
        assert_eq!(
            fields("-commandline:-enc"),
            json!({ "processCommandLine": { "_type": "NotEqual", "value": "-enc" } })
        );
        assert_eq!(
            fields("user:svc-*"),
            json!({ "principalUser": { "_type": "Wildcard", "value": ["svc-*"] } })
        );
        // Later tokens on the same key win.
        assert_eq!(
            fields("severity:Low severity:High"),
            json!({ "severityName": "High" })
        );
    }

    #[test]
    fn a_name_that_is_no_column_is_a_source_attribute_and_words_search_the_message() {
        let filters = parsed("failed logon zone:dmz @threat.matched:true -host:bastion-01");
        assert_eq!(filters.free_text.as_deref(), Some("failed logon"));
        assert_eq!(
            Value::Object(filters.attributes.into_iter().collect()),
            json!({ "zone": "dmz", "threat.matched": "true" })
        );
        assert_eq!(
            Value::Object(filters.fields.into_iter().collect()),
            json!({ "principalHost": { "_type": "NotEqual", "value": "bastion-01" } })
        );
        // Prose with a colon stays prose.
        assert_eq!(
            parsed("at 12:30 https://example.com").free_text.as_deref(),
            Some("at 12:30 https://example.com")
        );
    }

    #[test]
    fn every_filter_typed_on_one_attribute_applies() {
        let attributes = |search: &str| -> Value {
            Value::Object(parsed(search).attributes.into_iter().collect())
        };
        // The later one took the earlier one's place, so a range was its last half.
        assert_eq!(
            attributes("@dst.port:>=1024 @dst.port:<=2048 team:a @team:*z"),
            json!({
                "dst.port": [
                    { "_type": "GreaterThanOrEqual", "value": 1024 },
                    { "_type": "LessThanOrEqual", "value": 2048 },
                ],
                "team": [
                    { "_type": "EqualTo", "value": "a" },
                    { "_type": "Wildcard", "value": ["*z"] },
                ],
            })
        );
        // Typed twice, a filter is one filter.
        assert_eq!(attributes("@team:a team:a"), json!({ "team": "a" }));
        assert_eq!(
            attributes("@team:a* @team:*z @team:a*"),
            json!({
                "team": [
                    { "_type": "Wildcard", "value": ["a*"] },
                    { "_type": "Wildcard", "value": ["*z"] },
                ],
            })
        );
        // No event has two values: a saved hunt would find nothing from then on.
        assert_eq!(attributes("@team:a @team:b"), json!({ "team": "b" }));
        assert_eq!(
            attributes("@dst.port:22 @dst.port:>=20 @dst.port:(80 OR 443)"),
            json!({
                "dst.port": [
                    { "_type": "GreaterThanOrEqual", "value": 20 },
                    { "_type": "Includes", "value": ["80", "443"] },
                ],
            })
        );
        // Each list that one of them names is a list the hunt reads.
        assert_eq!(
            get_watchlist_names(Some(
                "-@src.ip:%admin_addresses% @src.ip:10.* -@src.ip:%scanners% @src.zone:%dmz%"
            )),
            vec!["admin_addresses", "scanners", "dmz"]
        );
    }

    #[test]
    fn a_list_s_name_between_percent_signs_reads_the_list() {
        assert_eq!(
            fields("user:%vip_users%"),
            json!({ "principalUser": { "_type": "OnWatchlist", "value": "vip_users" } })
        );
        assert_eq!(
            fields("-ip:%admin_addresses%"),
            json!({ "principalIp": { "_type": "NotOnWatchlist", "value": "admin_addresses" } })
        );
        assert_eq!(
            fields("ip:!%admin_addresses%"),
            json!({ "principalIp": { "_type": "NotOnWatchlist", "value": "admin_addresses" } })
        );
        assert_eq!(
            Value::Object(
                parsed("@src.user:%vip_users%")
                    .attributes
                    .into_iter()
                    .collect()
            ),
            json!({ "src.user": { "_type": "OnWatchlist", "value": "vip_users" } })
        );
        // A port is never on a list, and only a whole name between the signs is one.
        assert_eq!(fields("targetPort:%x%"), json!({ "targetPort": "%x%" }));
        for search in [
            "user:%vip-users%",
            "user:%%",
            "user:%vip_users",
            "user:%a%b%",
            "user:x%vip_users%",
        ] {
            assert!(
                !fields(search).to_string().contains("Watchlist"),
                "{search}"
            );
        }
        assert_eq!(
            fields("user:~%vip_users%"),
            json!({ "principalUser": { "_type": "Search", "value": "%vip_users%" } })
        );
        assert_eq!(
            parsed("%vip_users%").free_text.as_deref(),
            Some("%vip_users%")
        );
    }

    #[test]
    fn the_lists_a_hunt_reads_each_once_in_the_order_its_query_names_them() {
        assert_eq!(
            get_watchlist_names(Some(
                "user:%vip_users% -ip:%admin_addresses% host:%VIP_USERS% @src.zone:%dmz%"
            )),
            vec!["vip_users", "admin_addresses", "dmz"]
        );
        assert!(get_watchlist_names(Some("failed logon user:alice")).is_empty());
        assert!(get_watchlist_names(Some("user:~%vip_users%")).is_empty());
        assert!(get_watchlist_names(Some("")).is_empty());
        assert!(get_watchlist_names(None).is_empty());
        // Multiple watchlist filters on the same field all apply in order.
        assert_eq!(
            get_watchlist_names(Some("user:%a% host:%b% user:%c%")),
            vec!["a", "c", "b"]
        );
        assert_eq!(
            get_watchlist_names(Some("ip:%office% -ip:%scanners%")),
            vec!["office", "scanners"]
        );
    }

    #[test]
    fn multiple_filters_on_one_column_field_are_anded_together(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            fields("host:web-* -host:web-1"),
            json!({
                "principalHost": [
                    { "_type": "Wildcard", "value": ["web-*"] },
                    { "_type": "NotEqual", "value": "web-1" },
                ],
            })
        );
        assert_eq!(
            fields("product:zhunt -product:*5"),
            json!({
                "productName": [
                    { "_type": "EqualTo", "value": "zhunt" },
                    { "_type": "NotWildcard", "value": ["*5"] },
                ],
            })
        );
        assert_eq!(
            fields("user:admin -user:admin"),
            json!({
                "principalUser": [
                    { "_type": "EqualTo", "value": "admin" },
                    { "_type": "NotEqual", "value": "admin" },
                ],
            })
        );
        assert_eq!(
            fields("severityId:>=3 severityId:<=4"),
            json!({
                "severityId": [
                    { "_type": "GreaterThanOrEqual", "value": 3 },
                    { "_type": "LessThanOrEqual", "value": 4 },
                ],
            })
        );
        // Two exact values on one column keep the later one.
        assert_eq!(
            fields("severityId:3 severityId:4"),
            json!({ "severityId": 4 })
        );
        assert_eq!(
            fields("severity:Low severity:High"),
            json!({ "severityName": "High" })
        );
        // Every multi-filter column query compiles cleanly to ClickHouse SQL.
        let table = ou_schema_ir::find_ch_table("SecurityEventItemV1")
            .ok_or("SecurityEventItemV1 is missing from the schema")?;
        let generator = ou_db_ch::StatementGenerator::new(table, "oneuptime");
        for search in [
            "host:web-* -host:web-1",
            "product:zhunt -product:*5",
            "user:admin -user:admin",
            "severityId:>=3 severityId:<=4",
            "severityId:3 -severityId:4",
        ] {
            let query = build_security_hunt_query(
                PROJECT,
                Some(search),
                &Vec::new(),
                HuntRead::Happened {
                    start: at("2026-10-28T12:00:00Z"),
                    end: at("2026-10-29T12:00:00Z"),
                },
            );
            let stmt = generator.to_count_statement(&ou_db_ch::CountRequest {
                query,
                group_by: Vec::new(),
                exact: true,
            })?;
            assert!(
                stmt.statement.sql.contains(" AND "),
                "{search}: {}",
                stmt.statement.sql
            );
        }
        Ok(())
    }

    #[test]
    fn a_chip_names_a_sidebar_column_or_a_source_attribute_with_a_key() {
        for column in SECURITY_EVENT_FACET_COLUMNS {
            assert!(is_chip_key(column), "{column}");
            assert!(is_chip_key(&format!("!{column}")), "!{column}");
        }
        assert!(is_chip_key("attributes.threat.matched"));
        assert!(is_chip_key("!attributes.device.hostname"));
        for key in [
            "",
            "!",
            "attributes.",
            "!attributes.",
            "message",
            "projectId",
            "severity",
            "SeverityName",
            "attributes",
        ] {
            assert!(!is_chip_key(key), "{key}");
        }
        assert_eq!(
            attribute_key_of("!attributes.threat.matched"),
            "threat.matched"
        );
    }

    #[test]
    fn the_chips_compile_one_value_as_equality_several_as_in_and_excluded_as_not() {
        let base = Map::from_iter([("projectId".to_string(), json!(PROJECT))]);
        let query = build_security_event_search_query(
            &base,
            "",
            &chips(json!({
                "severityName": ["High", "Critical"],
                "!statusName": ["Success"],
                "!vendorName": ["Okta", "Linux"],
                "className": [],
            })),
        );
        assert_eq!(
            Value::Object(query),
            json!({
                "projectId": PROJECT,
                "severityName": { "_type": "Includes", "value": ["High", "Critical"] },
                "statusName": { "_type": "NotEqual", "value": "Success" },
                "vendorName": { "_type": "IncludesNone", "value": ["Okta", "Linux"] },
            })
        );
        // The search first, then the chips: a chip on the same column is the one steered with.
        let steered = build_security_event_search_query(
            &base,
            "severity:Low powershell",
            &chips(json!({ "severityName": ["High"], "!severityName": ["Low"] })),
        );
        assert_eq!(steered.get("severityName"), Some(&json!("High")));
        assert_eq!(
            steered.get("message"),
            Some(&json!({ "_type": "Search", "value": "powershell" }))
        );
    }

    #[test]
    fn attribute_chips_merge_with_the_attributes_a_search_and_the_base_name() {
        let base = Map::from_iter([
            ("projectId".to_string(), json!(PROJECT)),
            ("attributes".to_string(), json!({ "tenant.id": "acme" })),
        ]);
        let query = build_security_event_search_query(
            &base,
            "@device.os:linux",
            &chips(json!({ "attributes.threat.matched": ["true"] })),
        );
        assert_eq!(
            query.get("attributes"),
            Some(&json!({ "tenant.id": "acme", "device.os": "linux", "threat.matched": "true" }))
        );
    }

    #[test]
    fn a_hunt_s_chips_are_those_the_sidebar_makes_within_their_limits() {
        assert_eq!(get_filters_problem(None), None);
        assert_eq!(
            get_filters_problem(Some(&json!({
                "severityName": ["High"],
                "!statusName": ["Success"],
                "attributes.threat.matched": ["true"],
                "primaryEntityId": ["3d000000-0000-4000-8000-000000000001"],
            }))),
            None
        );
        for key in ["projectId", "message", "attributes.", "severity"] {
            assert_eq!(
                get_filters_problem(Some(&json!({ key: ["x"] }))),
                Some(messages::UNKNOWN_FILTER),
                "{key}"
            );
        }
        assert_eq!(
            get_filters_problem(Some(&json!({ "principalUser": ["u".repeat(500)] }))),
            None
        );
        assert_eq!(
            get_filters_problem(Some(&json!({ "principalUser": ["u".repeat(501)] }))),
            Some(messages::FILTER_VALUE_TOO_LONG)
        );
        let values = |count: usize, prefix: &str| -> Vec<String> {
            (0..count).map(|i| format!("{prefix}-{i}")).collect()
        };
        assert_eq!(
            get_filters_problem(Some(&json!({
                "principalHost": values(30, "host"),
                "principalUser": values(20, "user"),
            }))),
            None
        );
        assert_eq!(
            get_filters_problem(Some(&json!({
                "principalHost": values(30, "host"),
                "principalUser": values(21, "user"),
            }))),
            Some(messages::TOO_MANY_FILTER_VALUES)
        );
        // Repeated and empty values do not count.
        assert_eq!(
            get_filters_problem(Some(&json!({
                "principalHost": vec!["web-03"; 80],
                "projectId": [],
            }))),
            None
        );
    }

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn a_scheduled_run_reads_what_arrived_held_to_the_day_before_it() {
        let query = build_security_hunt_query(
            PROJECT,
            Some("processname:powershell.exe commandline:-enc"),
            &chips(json!({ "!statusName": ["Failure"] })),
            HuntRead::Arrived {
                after: floor_to_second(at("2026-10-29T10:58:00Z")),
                until: at("2026-10-29T11:58:00Z"),
            },
        );
        assert_eq!(
            Value::Object(query),
            json!({
                "projectId": PROJECT,
                "time": {
                    "_type": "InBetween",
                    "startValue": "2026-10-28T10:58:00.000Z",
                    "endValue": "2026-10-29T12:59:00.000Z",
                },
                "securityEventArrival": {
                    "arrivedAfter": "2026-10-29T10:58:00.000Z",
                    "arrivedUntil": "2026-10-29T11:58:00.000Z",
                },
                "processName": "powershell.exe",
                "processCommandLine": { "_type": "Search", "value": "-enc" },
                "statusName": { "_type": "NotEqual", "value": "Failure" },
            })
        );
        // Chips alone narrow by themselves and nothing else.
        let chips_only = build_security_hunt_query(
            PROJECT,
            None,
            &chips(json!({ "attributes.threat.matched": ["true"] })),
            HuntRead::Happened {
                start: at("2026-10-28T12:00:00Z"),
                end: at("2026-10-29T12:00:00Z"),
            },
        );
        let mut keys: Vec<&String> = chips_only.keys().collect();
        keys.sort();
        assert_eq!(keys, vec!["attributes", "projectId", "time"]);
    }

    /// Every starter of the Hunt Library compiles to a read the security events table takes
    /// (`SecurityHuntLibrary.test`).
    #[test]
    fn every_starter_of_the_hunt_library_compiles_to_a_read_of_the_events_table(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let table = ou_schema_ir::find_ch_table("SecurityEventItemV1")
            .ok_or("SecurityEventItemV1 is missing from the schema")?;
        let generator = ou_db_ch::StatementGenerator::new(table, "oneuptime");
        for starter in super::super::library::SECURITY_HUNT_LIBRARY {
            let query = build_security_hunt_query(
                PROJECT,
                Some(starter.search_query),
                &Vec::new(),
                HuntRead::Arrived {
                    after: at("2026-10-29T10:58:00Z"),
                    until: at("2026-10-29T11:58:00Z"),
                },
            );
            assert!(
                query.len() > 3,
                "{}: its search filters nothing",
                starter.id
            );
            generator
                .to_count_statement(&ou_db_ch::CountRequest {
                    query,
                    group_by: Vec::new(),
                    exact: true,
                })
                .map_err(|error| format!("{}: {error}", starter.id))?;
        }
        Ok(())
    }
}
