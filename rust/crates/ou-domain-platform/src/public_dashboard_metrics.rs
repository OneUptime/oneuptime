//! Public dashboard `/metrics-aggregate` & `/attribute-values` security policies:
//! - Saved service scopes (`PublicDashboardMetricServices`, `#6280`)
//! - Resource scopes (`PublicDashboardResourceScopes`, `#11258`) & fixed widget attribute filters
//! - Group-by allowlists (`collectDashboardGroupByAttributeKeys`, `collectDashboardGroupByColumns`)
//! - Time-window & bucket-count bounds
//! - The answer, worked out by the code that answers the signed-in dashboard.

use crate::public_dashboard::{
    collect_dashboard_variable_attribute_keys, collect_public_dashboard_metrics_used,
    is_metric_component_type, read_chart_timezone,
};
use crate::public_dashboard_lists::{
    is_valid_uuid, read_drawn_variables, resource_scope_attributes,
};
use crate::PlatformError;
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::base_api::{answer_aggregate, parse_sort_terms};
use ou_analytics_api::scope::SnappedWindowCache;
use ou_analytics_api::AnalyticsApiError;
use ou_db_ch::{
    parse_datetime_value, AggregateRequest, AggregationInterval, AggregationType, ClickHouseClient,
    TopKConfig, MAX_GROUP_BY_ATTRIBUTE_KEYS,
};
use ou_schema_ir::find_ch_table;
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};

/// Refusal message when `/metrics-aggregate` requests services that match no saved query of the metric.
pub const PUBLIC_DASHBOARD_SERVICES_REFUSED_MESSAGE: &str =
    "This dashboard does not chart this metric for these services.";

/// Refusal message when `/metrics-aggregate` or `/attribute-values` references a foreign attribute.
pub const PUBLIC_DASHBOARD_FOREIGN_ATTRIBUTE_MESSAGE: &str =
    "This attribute is not part of this dashboard.";

/// Refusal message when `/attribute-values` requests a resource scope not declared on the dashboard.
pub const PUBLIC_DASHBOARD_FOREIGN_RESOURCE_SCOPE_MESSAGE: &str =
    "This kind of resource is not part of this dashboard.";

/// Maximum allowed time window on public `/metrics-aggregate` (400 days).
pub const MAX_PUBLIC_METRICS_WINDOW_DAYS: i64 = 400;

/// Maximum allowed time buckets on public `/metrics-aggregate` (`LIMIT_PER_PROJECT`).
pub const MAX_PUBLIC_METRICS_BUCKETS: i64 = 10_000;

/// Maximum rows returned by public `/metrics-aggregate` (`LIMIT_PER_PROJECT`).
pub const MAX_PUBLIC_METRICS_LIMIT: u32 = 10_000;

/// Known `DashboardResourceScope` names (`DashboardResourceScope.ts`).
const KNOWN_RESOURCE_SCOPES: &[&str] = &[
    "KubernetesCluster",
    "Host",
    "DockerSwarmCluster",
    "ProxmoxCluster",
    "OpenStackCloud",
    "VMwareVCenter",
    "XcpNgPool",
    "CephCluster",
    "StorageArray",
];

fn is_telemetry_attribute_type(raw: Option<&str>) -> bool {
    matches!(raw, Some("TelemetryAttribute" | "Telemetry Attribute"))
}

fn walk_metric_widget_settings<F>(drawn_config: &Value, mut visit: F)
where
    F: FnMut(&Map<String, Value>),
{
    fn recurse<F: FnMut(&Map<String, Value>)>(val: &Value, visit: &mut F) {
        match val {
            Value::Array(items) => {
                for item in items {
                    recurse(item, visit);
                }
            }
            Value::Object(obj) => {
                visit(obj);
                for (k, v) in obj {
                    if k != "__proto__" {
                        recurse(v, visit);
                    }
                }
            }
            _ => {}
        }
    }

    let Some(components) = drawn_config.get("components").and_then(Value::as_array) else {
        return;
    };
    for component in components {
        let comp_type = component
            .get("componentType")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !is_metric_component_type(comp_type) {
            continue;
        }
        if let Some(args) = component.get("arguments") {
            recurse(args, &mut visit);
        }
    }
}

/// Normalizes a saved `telemetryServiceIds` field (`MetricQueryServices.normalize`).
fn normalize_saved_service_ids(value: Option<&Value>) -> Vec<String> {
    let Some(arr) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for item in arr {
        let id = match item {
            Value::String(s) => Some(s.trim().to_string()),
            Value::Object(obj) if obj.get("_type").and_then(Value::as_str) == Some("ObjectID") => {
                obj.get("value")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string())
            }
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        };
        if let Some(id) = id.filter(|s| !s.is_empty()) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

/// Collects, for each metric name charted by drawn metric widgets, the distinct sets of service
/// IDs saved on its queries (`PublicDashboardMetricServices.getSavedServices`, `#6280`).
/// An empty inner `Vec` means a query saved for every service.
pub fn collect_saved_metric_services(drawn_config: &Value) -> HashMap<String, Vec<Vec<String>>> {
    let mut saved: HashMap<String, Vec<Vec<String>>> = HashMap::new();
    let mut seen_keys: HashMap<String, HashSet<Vec<String>>> = HashMap::new();

    walk_metric_widget_settings(drawn_config, |settings| {
        let Some(metric_name) = settings
            .get("metricName")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        else {
            return;
        };
        let service_ids = normalize_saved_service_ids(settings.get("telemetryServiceIds"));
        let mut sorted_key = service_ids.clone();
        sorted_key.sort();
        let metric_seen = seen_keys.entry(metric_name.to_string()).or_default();
        if metric_seen.insert(sorted_key) {
            saved
                .entry(metric_name.to_string())
                .or_default()
                .push(service_ids);
        }
    });

    saved
}

/// Reads the requested `primaryEntityId` service filter (`PublicDashboardMetricServices.readRequestedServiceIds`).
/// Returns `Some(empty)` when absent/null, `Some(ids)` for a valid `Includes` of unique valid UUIDs,
/// or `None` for any disallowed operator or malformed value.
fn read_requested_service_ids(filter: Option<&Value>) -> Option<HashSet<String>> {
    match filter {
        None | Some(Value::Null) => Some(HashSet::new()),
        Some(Value::Object(obj)) => {
            if obj.get("_type").and_then(Value::as_str) != Some("Includes") {
                return None;
            }
            let values = obj.get("value").and_then(Value::as_array)?;
            if values.is_empty() {
                return None;
            }
            let mut ids = HashSet::with_capacity(values.len());
            for item in values {
                let text = item.as_str()?;
                if !is_valid_uuid(text) || !ids.insert(text.to_string()) {
                    return None;
                }
            }
            Some(ids)
        }
        Some(_) => None,
    }
}

/// Resolves the mandatory `primaryEntityId` service filter for a public metric query
/// (`PublicDashboardMetricServices.getServiceQuery`, `#6280`).
/// Returns `Ok(Some(ids))` when restricted to specific saved services, `Ok(None)` when a query
/// of this metric is saved for every service and the caller requested no service filter, or
/// `Err(BadData)` if the requested service filter does not exactly match any saved query.
pub fn resolve_metric_service_query(
    saved_services: &HashMap<String, Vec<Vec<String>>>,
    metric_name: &str,
    requested_service_filter: Option<&Value>,
) -> Result<Option<Vec<String>>, PlatformError> {
    let Some(requested_ids) = read_requested_service_ids(requested_service_filter) else {
        return Err(PlatformError::BadData(
            PUBLIC_DASHBOARD_SERVICES_REFUSED_MESSAGE.to_string(),
        ));
    };
    let matched = saved_services
        .get(metric_name)
        .and_then(|sets| {
            sets.iter().find(|saved_set| {
                saved_set.len() == requested_ids.len()
                    && saved_set.iter().all(|id| requested_ids.contains(id))
            })
        })
        .cloned();

    let Some(saved_ids) = matched else {
        return Err(PlatformError::BadData(
            PUBLIC_DASHBOARD_SERVICES_REFUSED_MESSAGE.to_string(),
        ));
    };

    if saved_ids.is_empty() {
        Ok(None)
    } else {
        Ok(Some(saved_ids))
    }
}

/// Operator kind used by `DashboardResourceScope` (`IsNull` or `NotNull`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeOperator {
    /// Attribute must be unset (`IsNull`).
    IsNull,
    /// Attribute must be present (`NotNull`).
    NotNull,
}

impl ScopeOperator {
    fn from_value(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        match obj.get("_type").and_then(Value::as_str) {
            Some("IsNull") => Some(Self::IsNull),
            Some("NotNull") => Some(Self::NotNull),
            _ => None,
        }
    }

    fn to_value(self) -> Value {
        match self {
            Self::IsNull => json!({ "_type": "IsNull" }),
            Self::NotNull => json!({ "_type": "NotNull" }),
        }
    }
}

/// Collects resource-scope attribute predicates declared by drawn `Telemetry Attribute` variables
/// in declaration order (`PublicDashboardResourceScopes.getDeclaredScopeAttributes`, `#11258`).
pub fn collect_declared_resource_scope_attributes(
    drawn_config: &Value,
) -> Vec<(String, Vec<ScopeOperator>)> {
    let mut order: Vec<String> = Vec::new();
    let mut by_key: HashMap<String, Vec<ScopeOperator>> = HashMap::new();

    for var in read_drawn_variables(drawn_config) {
        if !is_telemetry_attribute_type(var.get("type").and_then(Value::as_str)) {
            continue;
        }
        let Some(scope) = var
            .get("resourceScope")
            .and_then(Value::as_str)
            .filter(|s| KNOWN_RESOURCE_SCOPES.contains(s))
        else {
            continue;
        };
        for (key, op_val) in resource_scope_attributes(scope) {
            let Some(op) = ScopeOperator::from_value(&op_val) else {
                continue;
            };
            let entry = by_key.entry(key.clone()).or_insert_with(|| {
                order.push(key);
                Vec::new()
            });
            if !entry.contains(&op) {
                entry.push(op);
            }
        }
    }

    order
        .into_iter()
        .filter_map(|k| by_key.remove(&k).map(|ops| (k, ops)))
        .collect()
}

/// Collects fixed literal attribute constraints from saved metric widgets for `metric_name`.
/// For each non-variable attribute key, tracks whether ANY saved query of `metric_name` leaves
/// that key unconstrained (or variable-interpolated), and otherwise the exact set of saved literal
/// filter values.
#[derive(Debug, Default)]
struct FixedWidgetAttributeConstraints {
    /// Keys that are fixed across every saved query of `metric_name`, mapped to their allowed
    /// saved JSON values (deduplicated).
    fixed_values: HashMap<String, Vec<Value>>,
}

fn value_contains_template(value: &Value) -> bool {
    match value {
        Value::String(s) => s.contains("{{") || s.contains('$'),
        Value::Array(arr) => arr.iter().any(value_contains_template),
        Value::Object(obj) => obj.values().any(value_contains_template),
        _ => false,
    }
}

/// Scalar JSON value coerced to its JavaScript `String(x)` text (`EqualTo` wrapping in arrays).
fn scalar_filter_text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// JavaScript `String(value ?? "")` for operator wrapper payloads (`detectOperatorFromValue`).
fn operator_payload_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Array(arr) => arr
            .iter()
            .map(operator_payload_text)
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// Normalizes a stored or requested dictionary filter value by the browser's own rule
/// (`getAppliedDictionaryFilterValue` in `DictionaryFilterOperator.ts`, `#21739`):
/// - Returns `None` for values that filter nothing (null, blank text, operators whose value is
///   blank, empty `Includes` / `IncludesNone`, or arrays containing only such values).
/// - Collapses a 1-element filtered array to its single element.
/// - In a multi-element same-key AND array, wraps plain scalars as `{"_type": "EqualTo", "value": ...}`.
fn applied_dictionary_filter_value(value: &Value) -> Option<Value> {
    match value {
        Value::Null => None,
        Value::String(s) => (!s.trim().is_empty()).then(|| Value::String(s.clone())),
        Value::Number(_) | Value::Bool(_) => Some(value.clone()),
        Value::Array(items) => {
            let mut applied = Vec::new();
            for element in items {
                if element.is_array() {
                    continue;
                }
                if let Some(kept) = applied_dictionary_filter_value(element) {
                    applied.push(kept);
                }
            }
            match applied.len() {
                0 => None,
                1 => applied.into_iter().next(),
                _ => Some(Value::Array(
                    applied
                        .into_iter()
                        .map(|element| match scalar_filter_text(&element) {
                            Some(text) => json!({ "_type": "EqualTo", "value": text }),
                            None => element,
                        })
                        .collect(),
                )),
            }
        }
        Value::Object(obj) => match obj.get("_type").and_then(Value::as_str) {
            Some("IsNull" | "NotNull") => Some(value.clone()),
            Some("Includes" | "IncludesNone") => {
                let has_members = obj
                    .get("value")
                    .and_then(Value::as_array)
                    .is_some_and(|arr| !arr.is_empty());
                has_members.then(|| value.clone())
            }
            Some("Wildcard" | "NotWildcard") => {
                let joined = match obj.get("value") {
                    Some(Value::Array(arr)) => arr
                        .iter()
                        .map(operator_payload_text)
                        .collect::<Vec<_>>()
                        .join(" OR "),
                    Some(other) => operator_payload_text(other),
                    None => String::new(),
                };
                (!joined.trim().is_empty()).then(|| value.clone())
            }
            _ => {
                let raw = obj
                    .get("value")
                    .map(operator_payload_text)
                    .unwrap_or_default();
                (!raw.trim().is_empty()).then(|| value.clone())
            }
        },
    }
}

/// What the saved queries of a metric say about one attribute.
#[derive(Default)]
struct FilterOfQueries {
    /// How many of the queries filter by it.
    queries: usize,
    /// The normalized values they filter by, each once.
    values: Vec<Value>,
    seen: HashSet<String>,
    /// Whether one of them leaves the value to a variable.
    is_open: bool,
}

impl FilterOfQueries {
    fn add(&mut self, value: Value, queries: usize) {
        self.queries += queries;
        if self.seen.insert(value.to_string()) {
            self.is_open |= value_contains_template(&value);
            self.values.push(value);
        }
    }
}

/// The filters of each saved query of `metric_name` in `settings`, wherever it stands there.
fn collect_filters_of_metric_queries<'a>(
    settings: &'a Value,
    metric_name: &str,
    out: &mut Vec<Option<&'a Map<String, Value>>>,
) {
    match settings {
        Value::Array(items) => {
            for item in items {
                collect_filters_of_metric_queries(item, metric_name, out);
            }
        }
        Value::Object(fields) => {
            if fields.get("metricName").and_then(Value::as_str) == Some(metric_name) {
                out.push(fields.get("attributes").and_then(Value::as_object));
            }
            for (key, value) in fields {
                if key != "__proto__" {
                    collect_filters_of_metric_queries(value, metric_name, out);
                }
            }
        }
        _ => {}
    }
}

fn collect_fixed_widget_attribute_constraints(
    drawn_config: &Value,
    metric_name: &str,
    variable_attribute_keys: &BTreeSet<String>,
) -> FixedWidgetAttributeConstraints {
    let mut all_queries = 0;
    let mut filters: HashMap<&str, FilterOfQueries> = HashMap::new();

    let components = drawn_config.get("components").and_then(Value::as_array);
    for component in components.into_iter().flatten() {
        let comp_type = component
            .get("componentType")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !is_metric_component_type(comp_type) {
            continue;
        }
        let Some(args) = component.get("arguments") else {
            continue;
        };
        let mut queries = Vec::new();
        collect_filters_of_metric_queries(args, metric_name, &mut queries);
        all_queries += queries.len();

        // A query's own value stands before the widget's, which the other queries take.
        // Values that filter nothing (empty text, blank operators, empty Includes) count as no filter.
        let mut own: HashMap<&str, usize> = HashMap::new();
        for (key, value) in queries.iter().copied().flatten().flatten() {
            if let Some(applied) = applied_dictionary_filter_value(value) {
                *own.entry(key).or_default() += 1;
                filters.entry(key).or_default().add(applied, 1);
            }
        }
        let of_the_widget = args.get("attributeFilters").and_then(Value::as_object);
        for (key, value) in of_the_widget.into_iter().flatten() {
            if let Some(applied) = applied_dictionary_filter_value(value) {
                let others = queries.len() - own.get(key.as_str()).copied().unwrap_or_default();
                if others > 0 {
                    filters.entry(key).or_default().add(applied, others);
                }
            }
        }
    }

    // A key is fixed only if every saved query of the metric filters by it, and by no variable.
    let fixed_values = filters
        .into_iter()
        .filter(|(key, filter)| {
            filter.queries == all_queries
                && !filter.is_open
                && !variable_attribute_keys.contains(*key)
        })
        .map(|(key, filter)| (key.to_string(), filter.values))
        .collect();
    FixedWidgetAttributeConstraints { fixed_values }
}

/// Collects every attribute key a public dashboard's metric widgets or variables
/// are permitted to filter by (`DashboardAPI.collectDashboardFilterAttributeKeys`).
pub fn collect_dashboard_filter_attribute_keys(drawn_config: &Value) -> BTreeSet<String> {
    let mut keys = collect_dashboard_variable_attribute_keys(drawn_config);
    walk_metric_widget_settings(drawn_config, |settings| {
        if let Some(filter_data) = settings.get("filterData").and_then(Value::as_object) {
            if let Some(attrs) = filter_data.get("attributes").and_then(Value::as_object) {
                for key in attrs.keys() {
                    if !key.is_empty() && key != "__proto__" {
                        keys.insert(key.clone());
                    }
                }
            }
        }
        if let Some(attr_filters) = settings.get("attributeFilters").and_then(Value::as_object) {
            for key in attr_filters.keys() {
                if !key.is_empty() && key != "__proto__" {
                    keys.insert(key.clone());
                }
            }
        }
    });
    keys
}

/// Validates and constructs the sanitized `attributes` map for `/metrics-aggregate`
/// (`PublicDashboardResourceScopes.getMetricQueryAttributes`, `#11258`) while also locking
/// saved non-variable widget attribute filters so anonymous callers cannot drop or override them.
pub fn resolve_metric_query_attributes(
    drawn_config: &Value,
    metric_name: &str,
    requested_attributes: Option<&Map<String, Value>>,
) -> Result<Map<String, Value>, PlatformError> {
    let allowed_filter_keys = collect_dashboard_filter_attribute_keys(drawn_config);
    let variable_attr_keys = collect_dashboard_variable_attribute_keys(drawn_config);
    let declared_list = collect_declared_resource_scope_attributes(drawn_config);
    let declared_map: HashMap<&str, &[ScopeOperator]> = declared_list
        .iter()
        .map(|(k, ops)| (k.as_str(), ops.as_slice()))
        .collect();
    let fixed_constraints =
        collect_fixed_widget_attribute_constraints(drawn_config, metric_name, &variable_attr_keys);

    let mut sanitized = Map::new();

    if let Some(req_attrs) = requested_attributes {
        for (key, value) in req_attrs {
            if allowed_filter_keys.contains(key) {
                // If this key is locked by fixed literal widget filters, refuse caller overrides
                // (comparing after the same clean-up the browser applies, #21739).
                if let Some(allowed_vals) = fixed_constraints.fixed_values.get(key) {
                    let normalized = applied_dictionary_filter_value(value);
                    if !normalized
                        .as_ref()
                        .is_some_and(|norm| allowed_vals.contains(norm))
                    {
                        return Err(PlatformError::BadData(
                            PUBLIC_DASHBOARD_FOREIGN_ATTRIBUTE_MESSAGE.to_string(),
                        ));
                    }
                    if let Some(norm) = normalized {
                        sanitized.insert(key.clone(), norm);
                    }
                } else {
                    sanitized.insert(key.clone(), value.clone());
                }
                continue;
            }

            let Some(declared_ops) = declared_map.get(key.as_str()) else {
                return Err(PlatformError::BadData(
                    PUBLIC_DASHBOARD_FOREIGN_ATTRIBUTE_MESSAGE.to_string(),
                ));
            };
            let Some(req_op) = ScopeOperator::from_value(value) else {
                return Err(PlatformError::BadData(
                    PUBLIC_DASHBOARD_FOREIGN_ATTRIBUTE_MESSAGE.to_string(),
                ));
            };
            if !declared_ops.contains(&req_op) {
                return Err(PlatformError::BadData(
                    PUBLIC_DASHBOARD_FOREIGN_ATTRIBUTE_MESSAGE.to_string(),
                ));
            }
            sanitized.insert(key.clone(), req_op.to_value());
        }
    }

    // Enforce every declared resource-scope attribute that the caller omitted.
    for (key, ops) in &declared_list {
        if sanitized.contains_key(key) {
            continue;
        }
        if let Some(&first_op) = ops.first() {
            sanitized.insert(key.clone(), first_op.to_value());
        }
    }

    // Enforce fixed literal widget filters that the caller omitted.
    for (key, allowed_vals) in &fixed_constraints.fixed_values {
        if sanitized.contains_key(key) {
            continue;
        }
        if allowed_vals.len() == 1 {
            if let Some(only) = allowed_vals.first() {
                sanitized.insert(key.clone(), only.clone());
            }
        } else {
            return Err(PlatformError::BadData(
                PUBLIC_DASHBOARD_FOREIGN_ATTRIBUTE_MESSAGE.to_string(),
            ));
        }
    }

    Ok(sanitized)
}

/// Resolves the `DashboardResourceScope` for `/attribute-values`
/// (`PublicDashboardResourceScopes.getAttributeValueScope`, `#11258`).
pub fn resolve_attribute_value_scope(
    drawn_config: &Value,
    attribute_key: &str,
    requested_scope: Option<&Value>,
) -> Result<Option<String>, PlatformError> {
    let has_request = !matches!(requested_scope, None | Some(Value::Null));
    let requested_str = if has_request {
        let Some(s) = requested_scope
            .and_then(Value::as_str)
            .filter(|s| KNOWN_RESOURCE_SCOPES.contains(s))
        else {
            return Err(PlatformError::BadData(
                PUBLIC_DASHBOARD_FOREIGN_RESOURCE_SCOPE_MESSAGE.to_string(),
            ));
        };
        Some(s)
    } else {
        None
    };

    let scopes: Vec<Option<String>> = read_drawn_variables(drawn_config)
        .into_iter()
        .filter(|var| {
            is_telemetry_attribute_type(var.get("type").and_then(Value::as_str))
                && var
                    .get("attributeKey")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    == Some(attribute_key)
        })
        .map(|var| {
            var.get("resourceScope")
                .and_then(Value::as_str)
                .filter(|s| KNOWN_RESOURCE_SCOPES.contains(s))
                .map(str::to_string)
        })
        .collect();

    let distinct: HashSet<Option<&str>> = scopes.iter().map(|s| s.as_deref()).collect();
    if distinct.is_empty() {
        if has_request {
            return Err(PlatformError::BadData(
                PUBLIC_DASHBOARD_FOREIGN_RESOURCE_SCOPE_MESSAGE.to_string(),
            ));
        }
        return Ok(None);
    }
    if distinct.len() == 1 {
        let only = scopes.first().cloned().flatten();
        if has_request && requested_str != only.as_deref() {
            return Err(PlatformError::BadData(
                PUBLIC_DASHBOARD_FOREIGN_RESOURCE_SCOPE_MESSAGE.to_string(),
            ));
        }
        return Ok(only);
    }
    if !has_request {
        if distinct.contains(&None) {
            return Ok(None);
        }
        return Err(PlatformError::BadData(
            PUBLIC_DASHBOARD_FOREIGN_RESOURCE_SCOPE_MESSAGE.to_string(),
        ));
    }
    if !distinct.contains(&requested_str) {
        return Err(PlatformError::BadData(
            PUBLIC_DASHBOARD_FOREIGN_RESOURCE_SCOPE_MESSAGE.to_string(),
        ));
    }
    Ok(requested_str.map(str::to_string))
}

/// Collects every OpenTelemetry attribute key that drawn metric widgets group by
/// (`DashboardAPI.collectDashboardGroupByAttributeKeys`).
pub fn collect_dashboard_group_by_attribute_keys(drawn_config: &Value) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    walk_metric_widget_settings(drawn_config, |settings| {
        if let Some(arr) = settings
            .get("groupByAttributeKeys")
            .and_then(Value::as_array)
        {
            for item in arr {
                if let Some(k) = item.as_str().filter(|s| !s.is_empty()) {
                    keys.insert(k.to_string());
                }
            }
        }
        if let Some(arr) = settings.get("groupByAttributes").and_then(Value::as_array) {
            for item in arr {
                if let Some(k) = item
                    .get("key")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    keys.insert(k.to_string());
                }
            }
        }
    });
    keys
}

/// Collects every model column that drawn metric widgets group by
/// (`DashboardAPI.collectDashboardGroupByColumns`).
pub fn collect_dashboard_group_by_columns(drawn_config: &Value) -> BTreeSet<String> {
    let mut cols = BTreeSet::new();
    walk_metric_widget_settings(drawn_config, |settings| {
        if let Some(gb) = settings.get("groupBy").and_then(Value::as_object) {
            for (col, val) in gb {
                let truthy = match val {
                    Value::Bool(b) => *b,
                    Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
                    Value::String(s) => !s.is_empty(),
                    Value::Null => false,
                    _ => true,
                };
                if truthy {
                    cols.insert(col.clone());
                }
            }
        }
    });
    cols
}

fn parse_aggregation_type(raw: Option<&Value>) -> Result<AggregationType, PlatformError> {
    let Some(val) = raw.filter(|v| !v.is_null()) else {
        return Ok(AggregationType::Avg);
    };
    let Some(s) = val.as_str().map(str::trim) else {
        return Err(PlatformError::BadData(
            "Invalid aggregationType.".to_string(),
        ));
    };
    match s {
        "Sum" | "sum" => Ok(AggregationType::Sum),
        "Avg" | "avg" => Ok(AggregationType::Avg),
        "Min" | "min" => Ok(AggregationType::Min),
        "Max" | "max" => Ok(AggregationType::Max),
        "Count" | "count" => Ok(AggregationType::Count),
        "P50" | "p50" => Ok(AggregationType::P50),
        "P75" | "p75" => Ok(AggregationType::P75),
        "P90" | "p90" => Ok(AggregationType::P90),
        "P95" | "p95" => Ok(AggregationType::P95),
        "P99" | "p99" => Ok(AggregationType::P99),
        _ => Err(PlatformError::BadData(
            "Invalid aggregationType.".to_string(),
        )),
    }
}

fn parse_aggregation_interval(
    raw: Option<&Value>,
) -> Result<Option<AggregationInterval>, PlatformError> {
    let Some(val) = raw.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let Some(s) = val.as_str().map(str::trim) else {
        return Err(PlatformError::BadData(
            "Invalid aggregationInterval.".to_string(),
        ));
    };
    if s.is_empty() {
        return Ok(None);
    }
    let iv = match s {
        "1m" | "1 Minute" | "Minute" => AggregationInterval::Minute,
        "5m" | "5 Minutes" | "FiveMinutes" => AggregationInterval::FiveMinutes,
        "15m" | "15 Minutes" | "FifteenMinutes" => AggregationInterval::FifteenMinutes,
        "30m" | "30 Minutes" | "ThirtyMinutes" => AggregationInterval::ThirtyMinutes,
        "1h" | "1 Hour" | "Hour" => AggregationInterval::Hour,
        "1d" | "1 Day" | "Day" => AggregationInterval::Day,
        "1w" | "1 Week" | "Week" => AggregationInterval::Week,
        "1mo" | "1 Month" | "Month" => AggregationInterval::Month,
        "1y" | "1 Year" | "Year" => AggregationInterval::Year,
        "Total" | "total" => AggregationInterval::Total,
        _ => {
            return Err(PlatformError::BadData(
                "Invalid aggregationInterval.".to_string(),
            ))
        }
    };
    Ok(Some(iv))
}

fn interval_seconds(interval: AggregationInterval) -> Option<i64> {
    match interval {
        AggregationInterval::Minute => Some(60),
        AggregationInterval::FiveMinutes => Some(5 * 60),
        AggregationInterval::FifteenMinutes => Some(15 * 60),
        AggregationInterval::ThirtyMinutes => Some(30 * 60),
        AggregationInterval::Hour => Some(3600),
        AggregationInterval::Day => Some(86_400),
        AggregationInterval::Week => Some(7 * 86_400),
        AggregationInterval::Month => Some(30 * 86_400),
        AggregationInterval::Year => Some(365 * 86_400),
        AggregationInterval::Total => None,
    }
}

/// Validates and builds an [`AggregateRequest`] for `POST /api/dashboard/metrics-aggregate/:id`,
/// enforcing metric allowlist, service scopes (`#6280`), resource scopes (`#11258`), fixed widget
/// filters, group-by allowlists, fixed column names, and time-window/bucket bounds.
pub fn build_public_metrics_aggregate_request(
    drawn_config: &Value,
    project_id: &str,
    aggregate_by: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Result<AggregateRequest, PlatformError> {
    let query_obj = aggregate_by
        .get("query")
        .and_then(Value::as_object)
        .ok_or_else(|| PlatformError::BadData("aggregateBy.query is required.".to_string()))?;

    let requested_name = query_obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PlatformError::BadData("Metric name is required.".to_string()))?;

    let allowed_names = collect_public_dashboard_metrics_used(drawn_config);
    if !allowed_names.iter().any(|n| n == requested_name) {
        return Err(PlatformError::BadData(
            "This metric is not part of this dashboard.".to_string(),
        ));
    }

    // Fixed aggregate & timestamp column names (`DashboardAPI.ts:1925-1934`).
    if let Some(col_val) = aggregate_by
        .get("aggregateColumnName")
        .filter(|v| !v.is_null())
    {
        if col_val.as_str() != Some("value") {
            return Err(PlatformError::BadData(
                "Invalid aggregateColumnName.".to_string(),
            ));
        }
    }
    if let Some(ts_val) = aggregate_by
        .get("aggregationTimestampColumnName")
        .filter(|v| !v.is_null())
    {
        if ts_val.as_str() != Some("time") {
            return Err(PlatformError::BadData(
                "Invalid aggregationTimestampColumnName.".to_string(),
            ));
        }
    }

    // Group-by attribute keys allowlist.
    let allowed_gb_attrs = collect_dashboard_group_by_attribute_keys(drawn_config);
    let mut group_by_attribute_keys = Vec::new();
    if let Some(raw_gb_attrs) = aggregate_by
        .get("groupByAttributeKeys")
        .filter(|v| !v.is_null())
    {
        let Some(arr) = raw_gb_attrs.as_array() else {
            return Err(PlatformError::BadData(
                "groupByAttributeKeys must be an array of attribute keys.".to_string(),
            ));
        };
        if arr.len() > MAX_GROUP_BY_ATTRIBUTE_KEYS {
            return Err(PlatformError::BadData(format!(
                "groupByAttributeKeys supports at most {MAX_GROUP_BY_ATTRIBUTE_KEYS} keys."
            )));
        }
        for item in arr {
            let Some(key) = item.as_str() else {
                return Err(PlatformError::BadData(
                    PUBLIC_DASHBOARD_FOREIGN_ATTRIBUTE_MESSAGE.to_string(),
                ));
            };
            if !allowed_gb_attrs.contains(key) {
                return Err(PlatformError::BadData(
                    PUBLIC_DASHBOARD_FOREIGN_ATTRIBUTE_MESSAGE.to_string(),
                ));
            }
            if !group_by_attribute_keys.iter().any(|k| k == key) {
                group_by_attribute_keys.push(key.to_string());
            }
        }
    }

    // Group-by columns allowlist (`groupBy: { attributes: true }` is blocked unless explicitly allowed).
    let allowed_gb_cols = collect_dashboard_group_by_columns(drawn_config);
    let mut group_by = Vec::new();
    if let Some(raw_gb) = aggregate_by.get("groupBy").filter(|v| !v.is_null()) {
        let Some(obj) = raw_gb.as_object() else {
            return Err(PlatformError::BadData(
                "groupBy must be an object.".to_string(),
            ));
        };
        for (col, val) in obj {
            if !allowed_gb_cols.contains(col) {
                return Err(PlatformError::BadData(
                    "This grouping is not part of this dashboard.".to_string(),
                ));
            }
            if val.as_bool() != Some(false) && !val.is_null() {
                group_by.push(col.clone());
            }
        }
    }

    // Time window & bucket bounds.
    let start_ts = match aggregate_by.get("startTimestamp").filter(|v| !v.is_null()) {
        Some(v) => parse_datetime_value(v).map_err(|_| {
            PlatformError::BadData("startTimestamp is not a valid date.".to_string())
        })?,
        None => now - Duration::hours(1),
    };
    let end_ts = match aggregate_by.get("endTimestamp").filter(|v| !v.is_null()) {
        Some(v) => parse_datetime_value(v)
            .map_err(|_| PlatformError::BadData("endTimestamp is not a valid date.".to_string()))?,
        None => now,
    };
    if start_ts >= end_ts {
        return Err(PlatformError::BadData(
            "startTimestamp must be before endTimestamp.".to_string(),
        ));
    }
    let span_secs = (end_ts - start_ts).num_seconds();
    if span_secs > MAX_PUBLIC_METRICS_WINDOW_DAYS * 86_400 {
        return Err(PlatformError::BadData(format!(
            "Time range exceeds the maximum allowed window of {MAX_PUBLIC_METRICS_WINDOW_DAYS} days."
        )));
    }

    let aggregation_type = parse_aggregation_type(aggregate_by.get("aggregationType"))?;
    let explicit_interval = parse_aggregation_interval(aggregate_by.get("aggregationInterval"))?;
    if let Some(iv) = explicit_interval {
        if let Some(iv_secs) = interval_seconds(iv) {
            let estimated_buckets = (span_secs + iv_secs - 1) / iv_secs;
            if estimated_buckets > MAX_PUBLIC_METRICS_BUCKETS {
                return Err(PlatformError::BadData(
                    "Requested aggregation interval is too fine for the selected time range."
                        .to_string(),
                ));
            }
        }
    }

    let timezone = read_chart_timezone(aggregate_by.get("timezone"))?;

    // Saved service scope (#6280).
    let saved_services = collect_saved_metric_services(drawn_config);
    let service_ids = resolve_metric_service_query(
        &saved_services,
        requested_name,
        query_obj.get("primaryEntityId"),
    )?;

    // Resource scope (#11258) & fixed widget attribute filters.
    let requested_attrs = match query_obj.get("attributes").filter(|v| !v.is_null()) {
        Some(Value::Object(map)) => Some(map),
        Some(_) => {
            return Err(PlatformError::BadData(
                "query.attributes must be an object.".to_string(),
            ))
        }
        None => None,
    };
    let sanitized_attrs =
        resolve_metric_query_attributes(drawn_config, requested_name, requested_attrs)?;

    // Rebuild query strictly from validated fields, pinning `projectId` and `time`.
    let mut query = Map::new();
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    query.insert(
        "name".to_string(),
        Value::String(requested_name.to_string()),
    );
    query.insert(
        "time".to_string(),
        json!({
            "_type": "InBetween",
            "startValue": { "_type": "DateTime", "value": start_ts.to_rfc3339() },
            "endValue": { "_type": "DateTime", "value": end_ts.to_rfc3339() },
        }),
    );
    if !sanitized_attrs.is_empty() {
        query.insert("attributes".to_string(), Value::Object(sanitized_attrs));
    }
    if let Some(ids) = service_ids {
        query.insert(
            "primaryEntityId".to_string(),
            json!({ "_type": "Includes", "value": ids }),
        );
    }

    // Only by what the answer holds.
    let sort = parse_sort_terms(aggregate_by.get("sort"))
        .map_err(|refused| PlatformError::BadData(refused.to_string()))?;
    if sort
        .iter()
        .any(|(column, _)| column != "time" && column != "value" && !group_by.contains(column))
    {
        return Err(PlatformError::BadData(
            "The points of this dashboard are sorted by time or by value.".to_string(),
        ));
    }
    // The chart's cap on its series, the ones with the highest values first.
    let top_k = aggregate_by
        .get("topK")
        .filter(|v| !v.is_null())
        .map(|v| serde_json::from_value::<TopKConfig>(v.clone()))
        .transpose()
        .map_err(|_| PlatformError::BadData("Invalid topK.".to_string()))?;

    let limit = aggregate_by
        .get("limit")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .map(|n| n.clamp(1, MAX_PUBLIC_METRICS_LIMIT))
        .unwrap_or(MAX_PUBLIC_METRICS_LIMIT);
    let skip = aggregate_by
        .get("skip")
        .and_then(Value::as_u64)
        .unwrap_or(0);

    Ok(AggregateRequest {
        query,
        start_timestamp: start_ts,
        end_timestamp: end_ts,
        aggregation_type,
        aggregate_column_name: "value".to_string(),
        aggregation_timestamp_column_name: "time".to_string(),
        aggregation_interval: explicit_interval,
        timezone,
        group_by,
        group_by_attribute_keys,
        include_sample_attributes: false,
        top_k,
        sort,
        limit,
        skip,
    })
}

/// Answers a validated public dashboard [`AggregateRequest`] with the code that answers the team's
/// own dashboard, so a visitor sees the numbers the team sees (`MetricService.aggregateBy`).
pub async fn execute_public_metrics_aggregate(
    ch: &ClickHouseClient,
    cache: &SnappedWindowCache,
    dashboard_id: &str,
    project_id: &str,
    req: AggregateRequest,
) -> Result<Value, PlatformError> {
    let metric_table = find_ch_table("MetricItemV3").ok_or_else(|| {
        PlatformError::Internal("MetricItemV3 schema descriptor missing.".to_string())
    })?;
    answer_aggregate(ch, cache, metric_table, Some(project_id), req)
        .await
        .map_err(|error| match error {
            AnalyticsApiError::BadData(message) => PlatformError::BadData(message),
            other => {
                tracing::warn!(
                    error = %other,
                    dashboard_id = %dashboard_id,
                    "Failed to query MetricItemV3 from ClickHouse for public dashboard."
                );
                PlatformError::Internal(
                    "Failed to query metric data for public dashboard.".to_string(),
                )
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A dashboard with one chart: `filters` of the widget, and a query of `latency` for each of
    /// `queries`, which are the queries' own filters.
    fn chart(filters: Value, queries: Vec<Value>) -> Value {
        let query = |attributes| json!({ "metricName": "latency", "attributes": attributes });
        let queries: Vec<Value> = queries.into_iter().map(query).collect();
        let arguments = json!({ "attributeFilters": filters, "metricQueryConfigs": queries });
        json!({ "componentType": "Chart", "arguments": arguments })
    }

    fn fixed(charts: Vec<Value>) -> std::collections::BTreeMap<String, Vec<Value>> {
        let dashboard = json!({ "components": charts });
        let variables = BTreeSet::from(["host".to_string()]);
        let fixed = collect_fixed_widget_attribute_constraints(&dashboard, "latency", &variables);
        fixed.fixed_values.into_iter().collect()
    }

    #[test]
    fn a_filter_is_fixed_when_every_query_of_the_metric_has_it() {
        let one = chart(
            json!({ "env": "prod", "region": "eu", "host": "a", "shard": "$shard" }),
            vec![
                json!({}),
                json!({ "region": "us", "tier": "gold" }),
                json!({ "region": null }),
            ],
        );
        // The widget's filters hold for each query that has none of its own.
        let expected = [
            ("env".to_string(), vec![json!("prod")]),
            ("region".to_string(), vec![json!("us"), json!("eu")]),
        ];
        assert_eq!(fixed(vec![one.clone()]), expected.clone().into());

        // Another widget with a query of the metric has a say too.
        let same = chart(json!({ "env": "prod" }), vec![json!({ "region": "eu" })]);
        assert_eq!(fixed(vec![one.clone(), same]), expected.into());
        let without = chart(json!({}), vec![json!({ "env": "prod" })]);
        let env = [("env".to_string(), vec![json!("prod")])];
        assert_eq!(fixed(vec![one.clone(), without]), env.clone().into());
        let open = chart(json!({}), vec![json!({ "env": "{{env}}" })]);
        assert!(fixed(vec![one.clone(), open]).is_empty());
        // One without a query of it has none.
        let other = chart(json!({ "team": "a" }), Vec::new());
        assert_eq!(fixed(vec![other.clone()]), [].into());
        let both = fixed(vec![one, other]);
        assert_eq!(both.keys().collect::<Vec<_>>(), ["env", "region"]);
    }

    #[test]
    fn the_filters_of_a_metric_are_read_in_one_walk() {
        let filters = (0..20_000).map(|at| (format!("key.{at}"), json!("value")));
        let filters = Value::Object(filters.collect());
        let fixed = fixed(vec![chart(filters, vec![json!({}); 20_000])]);
        assert_eq!(fixed.len(), 20_000);
        assert_eq!(fixed["key.0"], [json!("value")]);
    }
    use chrono::TimeZone;
    use uuid::Uuid;

    #[test]
    fn saved_service_scope_resource_scope_group_by_and_time_bounds_enforced(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let svc_a = Uuid::new_v4().to_string();
        let svc_b = Uuid::new_v4().to_string();
        let now = Utc
            .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
            .single()
            .ok_or("now")?;
        let drawn = json!({
            "variables": [
                {
                    "id": "v-cluster",
                    "name": "cluster",
                    "type": "Telemetry Attribute",
                    "attributeKey": "resource.k8s.cluster.name",
                    "resourceScope": "KubernetesCluster"
                }
            ],
            "components": [
                {
                    "componentId": Uuid::new_v4().to_string(),
                    "componentType": "Chart",
                    "arguments": {
                        "metricQueryConfig": {
                            "metricQueryData": {
                                "filterData": {
                                    "metricName": "http.latency",
                                    "telemetryServiceIds": [svc_a],
                                    "attributes": { "http.route": "/public" }
                                },
                                "groupByAttributeKeys": ["http.method"]
                            }
                        }
                    }
                }
            ]
        });

        // Omitting primaryEntityId when chart is scoped to svc_a -> refused.
        let missing_svc = build_public_metrics_aggregate_request(
            &drawn,
            "proj-1",
            json!({
                "query": { "name": "http.latency" },
                "startTimestamp": (now - Duration::hours(1)).to_rfc3339(),
                "endTimestamp": now.to_rfc3339()
            })
            .as_object()
            .ok_or("obj")?,
            now,
        );
        assert!(missing_svc.is_err());

        // Wrong service -> refused.
        let wrong_svc = build_public_metrics_aggregate_request(
            &drawn,
            "proj-1",
            json!({
                "query": {
                    "name": "http.latency",
                    "primaryEntityId": { "_type": "Includes", "value": [svc_b] }
                },
                "startTimestamp": (now - Duration::hours(1)).to_rfc3339(),
                "endTimestamp": now.to_rfc3339()
            })
            .as_object()
            .ok_or("obj")?,
            now,
        );
        assert!(wrong_svc.is_err());

        // Matching service, omitting resourceScope & fixed filter -> both automatically injected!
        let ok = build_public_metrics_aggregate_request(
            &drawn,
            "proj-1",
            json!({
                "query": {
                    "name": "http.latency",
                    "primaryEntityId": { "_type": "Includes", "value": [svc_a] }
                },
                "groupByAttributeKeys": ["http.method"],
                "startTimestamp": (now - Duration::hours(1)).to_rfc3339(),
                "endTimestamp": now.to_rfc3339()
            })
            .as_object()
            .ok_or("obj")?,
            now,
        )?;
        assert_eq!(ok.group_by_attribute_keys, vec!["http.method"]);
        assert_eq!(
            ok.query["attributes"]["resource.k8s.cluster.name"],
            json!({ "_type": "NotNull" })
        );
        assert_eq!(ok.query["attributes"]["http.route"], json!("/public"));
        assert_eq!(
            ok.query["primaryEntityId"],
            json!({ "_type": "Includes", "value": [svc_a] })
        );

        // Altering fixed widget attribute -> refused.
        let bad_fixed = build_public_metrics_aggregate_request(
            &drawn,
            "proj-1",
            json!({
                "query": {
                    "name": "http.latency",
                    "primaryEntityId": { "_type": "Includes", "value": [svc_a] },
                    "attributes": { "http.route": "/admin" }
                },
                "startTimestamp": (now - Duration::hours(1)).to_rfc3339(),
                "endTimestamp": now.to_rfc3339()
            })
            .as_object()
            .ok_or("obj")?,
            now,
        );
        assert!(bad_fixed.is_err());

        // Foreign groupByAttributeKeys or groupBy: { attributes: true } -> refused.
        let bad_gb_attr = build_public_metrics_aggregate_request(
            &drawn,
            "proj-1",
            json!({
                "query": {
                    "name": "http.latency",
                    "primaryEntityId": { "_type": "Includes", "value": [svc_a] }
                },
                "groupByAttributeKeys": ["enduser.id"],
                "startTimestamp": (now - Duration::hours(1)).to_rfc3339(),
                "endTimestamp": now.to_rfc3339()
            })
            .as_object()
            .ok_or("obj")?,
            now,
        );
        assert!(bad_gb_attr.is_err());

        let bad_gb_col = build_public_metrics_aggregate_request(
            &drawn,
            "proj-1",
            json!({
                "query": {
                    "name": "http.latency",
                    "primaryEntityId": { "_type": "Includes", "value": [svc_a] }
                },
                "groupBy": { "attributes": true },
                "startTimestamp": (now - Duration::hours(1)).to_rfc3339(),
                "endTimestamp": now.to_rfc3339()
            })
            .as_object()
            .ok_or("obj")?,
            now,
        );
        assert!(bad_gb_col.is_err());

        // Unbounded time window (> 400 days) or excessive buckets (30d @ 1m = 43,200 > 10,000) -> refused.
        let too_wide = build_public_metrics_aggregate_request(
            &drawn,
            "proj-1",
            json!({
                "query": {
                    "name": "http.latency",
                    "primaryEntityId": { "_type": "Includes", "value": [svc_a] }
                },
                "startTimestamp": (now - Duration::days(500)).to_rfc3339(),
                "endTimestamp": now.to_rfc3339()
            })
            .as_object()
            .ok_or("obj")?,
            now,
        );
        assert!(too_wide.is_err());

        let too_fine = build_public_metrics_aggregate_request(
            &drawn,
            "proj-1",
            json!({
                "query": {
                    "name": "http.latency",
                    "primaryEntityId": { "_type": "Includes", "value": [svc_a] }
                },
                "aggregationInterval": "1m",
                "startTimestamp": (now - Duration::days(30)).to_rfc3339(),
                "endTimestamp": now.to_rfc3339()
            })
            .as_object()
            .ok_or("obj")?,
            now,
        );
        assert!(too_fine.is_err());

        Ok(())
    }

    #[test]
    fn metrics_aggregation_scopes_and_validation_edge_cases_are_covered(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. All AggregationType variants & errors.
        for raw in [
            "Sum", "Avg", "Min", "Max", "Count", "P50", "P75", "P90", "P95", "P99",
        ] {
            assert!(parse_aggregation_type(Some(&json!(raw))).is_ok());
        }
        assert!(parse_aggregation_type(None).is_ok());
        assert!(parse_aggregation_type(Some(&json!(123))).is_err());
        assert!(parse_aggregation_type(Some(&json!("Median"))).is_err());

        // 2. All AggregationInterval variants, empty string, errors, and interval_seconds.
        for raw in [
            "1m", "5m", "15m", "30m", "1h", "1d", "1w", "1mo", "1y", "Total",
        ] {
            let parsed = parse_aggregation_interval(Some(&json!(raw)))?;
            let iv = parsed.ok_or("expected interval")?;
            let _ = interval_seconds(iv);
        }
        assert_eq!(parse_aggregation_interval(Some(&json!("  ")))?, None);
        assert!(parse_aggregation_interval(Some(&json!(42))).is_err());
        assert!(parse_aggregation_interval(Some(&json!("2h"))).is_err());

        // 3. Service ID normalization (ObjectID + Number + dedupe) & request validation errors.
        let svc_id = "11111111-1111-1111-1111-111111111111";
        let normalized = normalize_saved_service_ids(Some(&json!([
            { "_type": "ObjectID", "value": svc_id },
            42,
            svc_id,
            null
        ])));
        assert_eq!(normalized, vec![svc_id.to_string(), "42".to_string()]);
        assert!(
            read_requested_service_ids(Some(&json!({ "_type": "EqualTo", "value": svc_id })))
                .is_none()
        );
        assert!(
            read_requested_service_ids(Some(&json!({ "_type": "Includes", "value": [] })))
                .is_none()
        );
        assert!(read_requested_service_ids(Some(
            &json!({ "_type": "Includes", "value": ["not-uuid"] })
        ))
        .is_none());
        assert!(read_requested_service_ids(Some(&json!("raw"))).is_none());

        // 4. ScopeOperator IsNull & NotNull round-trip.
        assert_eq!(
            ScopeOperator::from_value(&json!({ "_type": "IsNull" })),
            Some(ScopeOperator::IsNull)
        );
        assert_eq!(
            ScopeOperator::IsNull.to_value(),
            json!({ "_type": "IsNull" })
        );
        assert_eq!(
            ScopeOperator::from_value(&json!({ "_type": "Other" })),
            None
        );

        // 5. Template detection in arrays and objects, plus mixed fixed/variable widget queries.
        assert!(value_contains_template(&json!(["plain", "{{env}}"])));
        assert!(value_contains_template(&json!({ "nested": "$host" })));
        assert!(!value_contains_template(&json!(42)));

        let cfg = json!({
            "variables": [
                {
                    "id": "v1",
                    "name": "host",
                    "type": "Telemetry Attribute",
                    "attributeKey": "host.name",
                    "resourceScope": "Host"
                },
                {
                    "id": "v2",
                    "name": "host_unscoped",
                    "type": "Telemetry Attribute",
                    "attributeKey": "host.name"
                },
                {
                    "id": "v3",
                    "name": "k8s_pod",
                    "type": "Telemetry Attribute",
                    "attributeKey": "k8s.pod.name",
                    "resourceScope": "KubernetesCluster"
                },
                {
                    "id": "v4",
                    "name": "k8s_host",
                    "type": "Telemetry Attribute",
                    "attributeKey": "k8s.pod.name",
                    "resourceScope": "Host"
                },
                {
                    "id": "v5",
                    "name": "custom_only",
                    "type": "Custom",
                    "attributeKey": "ignored"
                }
            ],
            "components": [
                {
                    "componentType": "Text",
                    "arguments": {}
                },
                {
                    "componentType": "Chart",
                    "arguments": {
                        "attributeFilters": { "region": "us-east" },
                        "groupBy": {
                            "serviceId": true,
                            "numCol": 1,
                            "strCol": "yes",
                            "nullCol": null,
                            "objCol": {}
                        },
                        "groupByAttributeKeys": ["env"],
                        "groupByAttributes": [{ "key": "tier" }],
                        "metricQueryConfig": {
                            "metricName": "cpu.usage",
                            "attributes": { "region": "us-east", "dynamic": "{{env}}" }
                        },
                        "secondaryQuery": {
                            "metricName": "cpu.usage",
                            "attributes": { "region": "eu-west" }
                        }
                    }
                }
            ]
        });

        let gb_cols = collect_dashboard_group_by_columns(&cfg);
        assert!(gb_cols.contains("serviceId"));
        assert!(gb_cols.contains("numCol"));
        assert!(gb_cols.contains("strCol"));
        assert!(gb_cols.contains("objCol"));
        assert!(!gb_cols.contains("nullCol"));
        let gb_attrs = collect_dashboard_group_by_attribute_keys(&cfg);
        assert!(gb_attrs.contains("env"));
        assert!(gb_attrs.contains("tier"));

        // Attribute value scope resolution: unknown scope, unknown key, single/multi scope ambiguity.
        assert!(
            resolve_attribute_value_scope(&cfg, "host.name", Some(&json!("BadScope"))).is_err()
        );
        assert_eq!(
            resolve_attribute_value_scope(&cfg, "unknown.key", None)?,
            None
        );
        assert!(resolve_attribute_value_scope(&cfg, "unknown.key", Some(&json!("Host"))).is_err());
        assert_eq!(
            resolve_attribute_value_scope(&cfg, "host.name", None)?,
            None
        );
        assert_eq!(
            resolve_attribute_value_scope(&cfg, "host.name", Some(&json!("Host")))?,
            Some("Host".to_string())
        );
        assert!(resolve_attribute_value_scope(
            &cfg,
            "host.name",
            Some(&json!("KubernetesCluster"))
        )
        .is_err());
        // Ambiguous scoped-only key requires explicit scope.
        assert!(resolve_attribute_value_scope(&cfg, "k8s.pod.name", None).is_err());
        assert_eq!(
            resolve_attribute_value_scope(&cfg, "k8s.pod.name", Some(&json!("KubernetesCluster")))?,
            Some("KubernetesCluster".to_string())
        );

        // Build aggregate request validation errors: bad columns, groupBy, timestamps, timezone, attributes.
        let now = Utc::now();
        let proj = "22222222-2222-2222-2222-222222222222";
        let run_req = |body: Value| {
            let Some(obj) = body.as_object() else {
                return Err(PlatformError::BadData("not obj".to_string()));
            };
            build_public_metrics_aggregate_request(&cfg, proj, obj, now)
        };
        assert!(run_req(json!({})).is_err());
        assert!(run_req(json!({ "query": {} })).is_err());
        assert!(run_req(json!({ "query": { "name": "other.metric" } })).is_err());
        assert!(run_req(json!({
            "query": { "name": "cpu.usage" },
            "aggregateColumnName": "other"
        }))
        .is_err());
        assert!(run_req(json!({
            "query": { "name": "cpu.usage" },
            "aggregationTimestampColumnName": "other"
        }))
        .is_err());
        assert!(run_req(json!({
            "query": { "name": "cpu.usage" },
            "groupByAttributeKeys": "not-array"
        }))
        .is_err());
        assert!(run_req(json!({
            "query": { "name": "cpu.usage" },
            "groupByAttributeKeys": ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k"]
        }))
        .is_err());
        assert!(run_req(json!({
            "query": { "name": "cpu.usage" },
            "groupByAttributeKeys": [123]
        }))
        .is_err());
        assert!(run_req(json!({
            "query": { "name": "cpu.usage" },
            "groupByAttributeKeys": ["foreign"]
        }))
        .is_err());
        assert!(run_req(json!({
            "query": { "name": "cpu.usage" },
            "groupBy": "not-obj"
        }))
        .is_err());
        assert!(run_req(json!({
            "query": { "name": "cpu.usage" },
            "groupBy": { "foreignCol": true }
        }))
        .is_err());
        assert!(run_req(json!({
            "query": { "name": "cpu.usage" },
            "startTimestamp": "not-a-date"
        }))
        .is_err());
        assert!(run_req(json!({
            "query": { "name": "cpu.usage" },
            "endTimestamp": "not-a-date"
        }))
        .is_err());
        assert!(run_req(json!({
            "query": { "name": "cpu.usage" },
            "startTimestamp": now.to_rfc3339(),
            "endTimestamp": (now - Duration::hours(1)).to_rfc3339()
        }))
        .is_err());
        assert!(run_req(json!({
            "query": { "name": "cpu.usage" },
            "startTimestamp": (now - Duration::days(400)).to_rfc3339(),
            "endTimestamp": now.to_rfc3339()
        }))
        .is_err());
        assert!(run_req(json!({
            "query": { "name": "cpu.usage" },
            "timezone": "Mars/Olympus"
        }))
        .is_err());
        assert!(run_req(json!({
            "query": { "name": "cpu.usage", "attributes": "not-obj" }
        }))
        .is_err());
        // Ambiguous fixed attribute ("us-east" vs "eu-west") rejected if caller omits it, accepted when matching.
        assert!(run_req(json!({
            "query": { "name": "cpu.usage" },
            "timezone": "UTC"
        }))
        .is_err());
        let ok_req = run_req(json!({
            "query": {
                "name": "cpu.usage",
                "attributes": { "region": "us-east" }
            },
            "groupBy": { "serviceId": true },
            "groupByAttributeKeys": ["env"],
            "timezone": "UTC",
            "limit": 50,
            "skip": 5
        }))?;
        assert_eq!(ok_req.group_by, vec!["serviceId".to_string()]);
        assert_eq!(ok_req.group_by_attribute_keys, vec!["env".to_string()]);
        assert_eq!(ok_req.timezone.as_deref(), Some("UTC"));

        Ok(())
    }

    /// Regression for #21739: empty saved filter rows (blank text, blank operators, empty
    /// Includes/IncludesNone, arrays of only blank entries) filter nothing on a public dashboard,
    /// and multi-filter arrays compare after the browser's EqualTo clean-up.
    #[test]
    fn empty_saved_filter_rows_filter_nothing_and_multi_filter_arrays_normalize(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. Single chart with a blank text filter: omitting the attribute must NOT re-inject "".
        let single_blank = json!({
            "components": [
                {
                    "componentType": "Chart",
                    "arguments": {
                        "metricQueryConfig": {
                            "metricQueryData": {
                                "filterData": {
                                    "metricName": "http.requests",
                                    "attributes": {
                                        "http.method": "",
                                        "http.route": { "_type": "Search", "value": "   " },
                                        "region": { "_type": "Includes", "value": [] },
                                        "zone": { "_type": "IncludesNone", "value": [] },
                                        "pattern": { "_type": "Wildcard", "value": [""] },
                                        "arr": ["", { "_type": "NotEqual", "value": "" }]
                                    }
                                }
                            }
                        }
                    }
                }
            ]
        });
        let attrs = resolve_metric_query_attributes(&single_blank, "http.requests", None)?;
        assert!(
            attrs.is_empty(),
            "blank saved filters must not be injected into the public query, got {attrs:?}"
        );

        // 2. Two charts of the same metric: chart A has empty Includes([]), chart B has "eu".
        // Chart A omits `region` -> must succeed with no `region` filter (not 400);
        // Chart B passes `region: "eu"` -> must succeed with `region: "eu"`.
        let mixed_charts = json!({
            "components": [
                {
                    "componentType": "Chart",
                    "arguments": {
                        "metricQueryConfig": {
                            "metricQueryData": {
                                "filterData": {
                                    "metricName": "events.delta",
                                    "attributes": {
                                        "region": { "_type": "Includes", "value": [] },
                                        "http.method": ""
                                    }
                                }
                            }
                        }
                    }
                },
                {
                    "componentType": "Chart",
                    "arguments": {
                        "metricQueryConfig": {
                            "metricQueryData": {
                                "filterData": {
                                    "metricName": "events.delta",
                                    "attributes": {
                                        "region": "eu",
                                        "http.method": "GET"
                                    }
                                }
                            }
                        }
                    }
                }
            ]
        });
        let chart_a = resolve_metric_query_attributes(&mixed_charts, "events.delta", None)?;
        assert!(
            chart_a.is_empty(),
            "chart A should be unfiltered, got {chart_a:?}"
        );

        let chart_b_req = json!({ "region": "eu", "http.method": "GET" });
        let chart_b = resolve_metric_query_attributes(
            &mixed_charts,
            "events.delta",
            chart_b_req.as_object(),
        )?;
        assert_eq!(chart_b.get("region"), Some(&json!("eu")));
        assert_eq!(chart_b.get("http.method"), Some(&json!("GET")));

        // 3. Same-key AND array with a plain value saved on the chart vs browser's EqualTo form,
        // plus IsNull/NotNull which have no value input and still enforce as fixed filters.
        let multi_and = json!({
            "components": [
                {
                    "componentType": "Chart",
                    "arguments": {
                        "metricQueryConfig": {
                            "metricQueryData": {
                                "filterData": {
                                    "metricName": "http.latency",
                                    "attributes": {
                                        "env": ["prod", { "_type": "NotEqual", "value": "staging" }, ""],
                                        "host": { "_type": "NotNull" }
                                    }
                                }
                            }
                        }
                    }
                }
            ]
        });
        let browser_sent = json!({
            "env": [
                { "_type": "EqualTo", "value": "prod" },
                { "_type": "NotEqual", "value": "staging" }
            ]
        });
        let normalized =
            resolve_metric_query_attributes(&multi_and, "http.latency", browser_sent.as_object())?;
        assert_eq!(normalized.get("env"), browser_sent.get("env"));
        assert_eq!(normalized.get("host"), Some(&json!({ "_type": "NotNull" })));

        // Trying to bypass a real fixed filter with a blank value is still refused.
        let bypass = json!({ "env": "" });
        assert!(
            resolve_metric_query_attributes(&multi_and, "http.latency", bypass.as_object())
                .is_err()
        );

        Ok(())
    }
}
