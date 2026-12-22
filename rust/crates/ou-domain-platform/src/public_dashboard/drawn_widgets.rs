//! Drawn public-dashboard view-config sanitization, widget extraction, and PromQL interpolation.

use super::*;

pub(super) fn is_valid_refresh_interval(raw: &str) -> bool {
    matches!(
        raw,
        "Off" | "10s" | "30s" | "1m" | "5m" | "15m" | "30m" | "1h"
    )
}

pub(super) fn is_valid_time_range(val: &Value) -> bool {
    match val {
        Value::String(s) => !s.trim().is_empty() && s.len() <= 64,
        Value::Object(obj) => obj.contains_key("startAndEndDate") || obj.contains_key("startDate"),
        _ => false,
    }
}

pub(super) fn sanitize_variable(raw: &Value) -> Option<Value> {
    let parsed = raw.as_str().and_then(parse_json_string);
    let obj = parsed.as_ref().unwrap_or(raw).as_object()?;
    let mut served = Map::new();
    const BASE_FIELDS: &[&str] = &[
        "id",
        "name",
        "label",
        "type",
        "selectedValue",
        "selectedValues",
        "isMultiSelect",
        "defaultValue",
    ];
    for &field in BASE_FIELDS {
        if let Some(v) = obj.get(field) {
            served.insert(field.to_string(), v.clone());
        }
    }
    let var_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
    let extra_fields: &[&str] = match var_type {
        "TelemetryAttribute" | "Telemetry Attribute" => &["attributeKey", "resourceScope"],
        "ProjectLabel" | "Project Label" | "Project Labels" => &["labelOptions"],
        _ => &["customListValues"],
    };
    for &field in extra_fields {
        if let Some(v) = obj.get(field) {
            served.insert(field.to_string(), v.clone());
        }
    }
    // Never serve a legacy Query variable's `query`.
    served.remove("query");
    if served.is_empty() {
        return None;
    }
    Some(Value::Object(served))
}

pub(super) fn read_sanitized_variables(config_obj: &Map<String, Value>) -> Option<Vec<Value>> {
    let raw = config_obj.get("variables")?;
    let parsed = raw.as_str().and_then(parse_json_string);
    let arr = parsed.as_ref().unwrap_or(raw).as_array()?;
    let vars: Vec<Value> = arr.iter().filter_map(sanitize_variable).collect();
    if vars.is_empty() {
        None
    } else {
        Some(vars)
    }
}

/// Sanitizes a stored `dashboardViewConfig` for public delivery
/// (`PublicDashboardViewConfig.sanitize`), returning `None` when input is null.
///
/// - Unwraps `{ _type: "DashboardViewConfig", value: ... }` envelopes and JSON strings.
/// - Strips external `DataSource*` widgets so raw SQL/PromQL/dataSourceIds never leave the server.
/// - Strips unknown or withheld widget `arguments` (unknown widget types like `HostMetricChart`
///   keep only safe layout and `componentType` so the UI renders its fallback card).
/// - Keeps all safe allowlisted arguments (including `Slo`, `Text`, `Chart`, etc.).
/// - Strips `query` from variables.
pub fn sanitize_public_dashboard_view_config(raw: &Value) -> Option<Value> {
    if raw.is_null() {
        return None;
    }
    let config_obj = unwrap_stored_config(raw).unwrap_or_default();
    let raw_components = read_component_entries(&config_obj);

    let mut served_components = Vec::new();
    for raw_entry in &raw_components {
        let Some(entry) = unwrap_component_entry(raw_entry) else {
            continue;
        };
        let comp_type = entry
            .get("componentType")
            .and_then(Value::as_str)
            .unwrap_or("");
        let args = read_arguments_object(&entry);

        if is_data_source_component_type(comp_type) {
            let queries = read_configured_data_source_queries(comp_type, &args);
            let reads_only_project_metrics = !queries.is_empty()
                && queries
                    .iter()
                    .all(|(_, ds_id, _, _)| ds_id == PROJECT_METRICS_DATA_SOURCE_ID);
            if !reads_only_project_metrics {
                continue;
            }
        }

        let mut comp = Map::new();
        comp.insert(
            "_type".to_string(),
            Value::String("DashboardComponent".to_string()),
        );
        if let Some(comp_id) = read_non_empty_id(entry.get("componentId")) {
            comp.insert("componentId".to_string(), Value::String(comp_id));
        }
        comp.insert(
            "componentType".to_string(),
            Value::String(comp_type.to_string()),
        );
        comp.insert(
            "topInDashboardUnits".to_string(),
            json!(read_unit_number(entry.get("topInDashboardUnits"), true, 0)),
        );
        comp.insert(
            "leftInDashboardUnits".to_string(),
            json!(read_unit_number(entry.get("leftInDashboardUnits"), true, 0)),
        );
        comp.insert(
            "widthInDashboardUnits".to_string(),
            json!(read_unit_number(
                entry.get("widthInDashboardUnits"),
                false,
                FALLBACK_WIDGET_WIDTH_IN_UNITS,
            )),
        );
        comp.insert(
            "heightInDashboardUnits".to_string(),
            json!(read_unit_number(
                entry.get("heightInDashboardUnits"),
                false,
                FALLBACK_WIDGET_HEIGHT_IN_UNITS,
            )),
        );
        comp.insert(
            "minWidthInDashboardUnits".to_string(),
            json!(read_unit_number(
                entry.get("minWidthInDashboardUnits"),
                false,
                1,
            )),
        );
        comp.insert(
            "minHeightInDashboardUnits".to_string(),
            json!(read_unit_number(
                entry.get("minHeightInDashboardUnits"),
                false,
                1,
            )),
        );

        let sanitized_args = sanitize_widget_arguments(comp_type, &args);
        if !sanitized_args.is_empty() || is_known_dashboard_component_type(comp_type) {
            comp.insert("arguments".to_string(), Value::Object(sanitized_args));
        }
        served_components.push(Value::Object(comp));
    }

    let mut out = Map::new();
    out.insert(
        "_type".to_string(),
        Value::String("DashboardViewConfig".to_string()),
    );
    out.insert("components".to_string(), Value::Array(served_components));
    out.insert(
        "heightInDashboardUnits".to_string(),
        json!(read_unit_number(
            config_obj.get("heightInDashboardUnits"),
            false,
            DEFAULT_DASHBOARD_HEIGHT_IN_UNITS,
        )),
    );
    if let Some(tr) = config_obj
        .get("timeRange")
        .filter(|v| is_valid_time_range(v))
    {
        out.insert("timeRange".to_string(), tr.clone());
    }
    if let Some(ri) = config_obj
        .get("refreshInterval")
        .and_then(Value::as_str)
        .filter(|s| is_valid_refresh_interval(s))
    {
        out.insert("refreshInterval".to_string(), Value::String(ri.to_string()));
    }
    if let Some(vars) = read_sanitized_variables(&config_obj) {
        out.insert("variables".to_string(), Value::Array(vars));
    }
    Some(Value::Object(out))
}

pub(super) fn assign_derived_component_ids(components: &mut [Value]) {
    let raw_ids: Vec<Option<String>> = components
        .iter()
        .map(|entry| {
            entry
                .as_object()
                .and_then(|o| read_non_empty_id(o.get("componentId").or_else(|| o.get("id"))))
        })
        .collect();
    let held: HashSet<String> = raw_ids.iter().flatten().cloned().collect();
    let mut claimed: HashSet<String> = HashSet::new();
    let mut seq: u64 = 1;

    for (entry, raw_id) in components.iter_mut().zip(raw_ids) {
        let comp_id = match raw_id {
            Some(id) if !claimed.contains(&id) => {
                claimed.insert(id.clone());
                id
            }
            _ => loop {
                let candidate = format!("00000000-0000-4000-8000-{seq:012x}");
                seq = seq.saturating_add(1);
                if !held.contains(&candidate) && !claimed.contains(&candidate) {
                    claimed.insert(candidate.clone());
                    break candidate;
                }
            },
        };
        if let Some(obj) = entry.as_object_mut() {
            obj.insert("componentId".to_string(), Value::String(comp_id));
            if !obj.get("arguments").is_some_and(Value::is_object) {
                obj.insert("arguments".to_string(), Value::Object(Map::new()));
            }
        }
    }
}

/// Returns the normalized config as the public page draws it
/// (`PublicDashboardViewConfig.getDrawnConfig`): sanitized, with deterministic
/// 1-based UUIDs assigned for widgets lacking unique valid UUIDs and guaranteed
/// `arguments` objects.
pub fn get_drawn_view_config(raw: &Value) -> Value {
    let mut sanitized = sanitize_public_dashboard_view_config(raw).unwrap_or_else(|| {
        json!({
            "_type": "DashboardViewConfig",
            "components": [],
            "heightInDashboardUnits": DEFAULT_DASHBOARD_HEIGHT_IN_UNITS,
        })
    });
    if let Some(components) = sanitized
        .as_object_mut()
        .and_then(|o| o.get_mut("components"))
        .and_then(Value::as_array_mut)
    {
        assign_derived_component_ids(components);
    }
    sanitized
}

/// One drawn `DataSource*` widget that reads only the built-in project metrics
/// source (`oneuptime-metrics`), preserving all its stored queries in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrawnDataSourceWidget {
    /// Drawn component ID (explicit or deterministic derived UUID).
    pub component_id: String,
    /// Widget type (`DataSourceChart`, `DataSourceValue`, `DataSourceGauge`, `DataSourceTable`).
    pub component_type: String,
    /// Stored PromQL query texts in order (`queryIndex`).
    pub queries: Vec<String>,
    /// Optional legend templates in order (parallel to `queries`).
    pub query_legends: Vec<Option<String>>,
    /// `"Table"` for `DataSourceTable`, otherwise `"TimeSeries"`.
    pub result_kind: &'static str,
}

/// Extracts every drawn project-metrics `DataSource*` widget with all of its
/// stored queries in order (`PublicDashboardViewConfig.getDrawnDataSourceWidgets`).
pub fn extract_drawn_data_source_widgets(raw: &Value) -> Vec<DrawnDataSourceWidget> {
    let mut out = Vec::new();
    let Some(config_obj) = unwrap_stored_config(raw) else {
        return out;
    };
    let raw_components = read_component_entries(&config_obj);

    let mut served: Vec<Map<String, Value>> = Vec::new();
    for raw_entry in &raw_components {
        let Some(entry) = unwrap_component_entry(raw_entry) else {
            continue;
        };
        let comp_type = entry
            .get("componentType")
            .and_then(Value::as_str)
            .unwrap_or("");
        if is_data_source_component_type(comp_type) {
            let args = read_arguments_object(&entry);
            let queries = read_configured_data_source_queries(comp_type, &args);
            let reads_only_project_metrics = !queries.is_empty()
                && queries
                    .iter()
                    .all(|(_, ds_id, _, _)| ds_id == PROJECT_METRICS_DATA_SOURCE_ID);
            if !reads_only_project_metrics {
                continue;
            }
        }
        served.push(entry);
    }

    let raw_ids: Vec<Option<String>> = served
        .iter()
        .map(|entry| read_non_empty_id(entry.get("componentId").or_else(|| entry.get("id"))))
        .collect();
    let held: HashSet<String> = raw_ids.iter().flatten().cloned().collect();
    let mut claimed: HashSet<String> = HashSet::new();
    let mut seq: u64 = 1;

    for (entry, raw_id) in served.iter().zip(raw_ids) {
        let comp_id = match raw_id {
            Some(id) if !claimed.contains(&id) => {
                claimed.insert(id.clone());
                id
            }
            _ => loop {
                let candidate = format!("00000000-0000-4000-8000-{seq:012x}");
                seq = seq.saturating_add(1);
                if !held.contains(&candidate) && !claimed.contains(&candidate) {
                    claimed.insert(candidate.clone());
                    break candidate;
                }
            },
        };
        let comp_type = entry
            .get("componentType")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !is_data_source_component_type(comp_type) {
            continue;
        }
        let args = read_arguments_object(entry);
        let configured = read_configured_data_source_queries(comp_type, &args);
        let queries: Vec<String> = configured.iter().map(|(_, _, q, _)| q.clone()).collect();
        let query_legends: Vec<Option<String>> = configured
            .into_iter()
            .map(|(_, _, _, legend)| legend)
            .collect();
        if !queries.is_empty() {
            out.push(DrawnDataSourceWidget {
                component_id: comp_id,
                component_type: comp_type.to_string(),
                queries,
                query_legends,
                result_kind: if comp_type == "DataSourceTable" {
                    "Table"
                } else {
                    "TimeSeries"
                },
            });
        }
    }
    out
}

/// Extracts stored `oneuptime-metrics` PromQL queries keyed by the drawn widget
/// ID (`StoredDashboardViewConfig.assignIds` 1-based derived UUIDs), so public
/// `/promql-query` executes only stored queries on project-metrics widgets.
pub fn extract_stored_promql_queries(raw: &Value) -> BTreeMap<String, String> {
    extract_drawn_data_source_widgets(raw)
        .into_iter()
        .filter_map(|w| w.queries.into_iter().next().map(|q| (w.component_id, q)))
        .collect()
}

/// Interpolates resolved dashboard variable selections into a stored PromQL query
/// (`{{varName}}` and `$varName`), escaping label matchers and rejecting control characters or
/// nested tokens.
pub fn interpolate_dashboard_promql_variables(
    query: &str,
    variables: &[Value],
) -> Result<String, PlatformError> {
    let typed: Vec<ValidatedDashboardVariable> = variables
        .iter()
        .filter_map(|var| {
            let obj = var.as_object()?;
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?
                .to_string();
            let text = |key: &str| obj.get(key).and_then(Value::as_str).map(str::to_string);
            let selected_values = obj
                .get("selectedValues")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                });
            let label_option_values = obj
                .get("labelOptions")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|o| o.get("value").and_then(Value::as_str).map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            Some(ValidatedDashboardVariable {
                id: text("id").unwrap_or_default(),
                name,
                label: text("label"),
                variable_type: text("type").unwrap_or_default(),
                custom_list_values: text("customListValues"),
                label_option_values,
                is_multi_select: obj.get("isMultiSelect").and_then(Value::as_bool) == Some(true),
                default_value: text("defaultValue"),
                selected_value: text("selectedValue"),
                selected_values,
            })
        })
        .collect();
    interpolate_promql_variables(query, &typed)
}

/// Collects the allowlist of telemetry attribute keys configured on this dashboard's
/// variables (`DashboardAPI.collectDashboardVariableAttributeKeys`).
pub fn collect_dashboard_variable_attribute_keys(drawn_config: &Value) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    let Some(vars) = drawn_config.get("variables").and_then(Value::as_array) else {
        return keys;
    };
    for var in vars {
        if let Some(key) = var
            .get("attributeKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            keys.insert(key.to_string());
        }
    }
    keys
}

pub(super) fn collect_metric_names_recursive(val: &Value, out: &mut BTreeSet<String>) {
    match val {
        Value::Array(arr) => {
            for item in arr {
                collect_metric_names_recursive(item, out);
            }
        }
        Value::Object(obj) => {
            if let Some(name) = obj
                .get("metricName")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                out.insert(name.to_string());
            }
            for (k, v) in obj {
                if k != "__proto__" {
                    collect_metric_names_recursive(v, out);
                }
            }
        }
        _ => {}
    }
}

/// Builds `DashboardAPI.buildPublicComponentSummaries` from the drawn view config:
/// strictly `{ componentType, title, description, text, metricNames }`.
pub fn build_public_component_summaries(drawn_config: &Value) -> Vec<Value> {
    let Some(components) = drawn_config.get("components").and_then(Value::as_array) else {
        return Vec::new();
    };
    components
        .iter()
        .map(|component| {
            let comp_type = component
                .get("componentType")
                .and_then(Value::as_str)
                .unwrap_or("");
            let args = component.get("arguments").and_then(Value::as_object);
            let get_str = |key: &str| -> Option<String> {
                args.and_then(|m| m.get(key))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(String::from)
            };
            let title = get_str("chartTitle")
                .or_else(|| get_str("gaugeTitle"))
                .or_else(|| get_str("tableTitle"))
                .or_else(|| get_str("widgetTitle"))
                .or_else(|| get_str("title"));
            let description = get_str("chartDescription");
            let text = get_str("text");

            let mut metric_names = BTreeSet::new();
            if is_metric_component_type(comp_type) {
                if let Some(args_val) = component.get("arguments") {
                    collect_metric_names_recursive(args_val, &mut metric_names);
                }
            }

            json!({
                "componentType": comp_type,
                "title": title,
                "description": description,
                "text": text,
                "metricNames": metric_names.into_iter().collect::<Vec<String>>(),
            })
        })
        .collect()
}

/// Collects the sorted deduplicated list of `metricName` values across all
/// drawn metric widgets (`Chart`, `Value`, `Gauge`, `Table`).
pub fn collect_public_dashboard_metrics_used(drawn_config: &Value) -> Vec<String> {
    let Some(components) = drawn_config.get("components").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut metric_names = BTreeSet::new();
    for component in components {
        let comp_type = component
            .get("componentType")
            .and_then(Value::as_str)
            .unwrap_or("");
        if is_metric_component_type(comp_type) {
            if let Some(args_val) = component.get("arguments") {
                collect_metric_names_recursive(args_val, &mut metric_names);
            }
        }
    }
    metric_names.into_iter().collect()
}

/// Selects the exact widget on `drawn_config` matching one of `allowed_types`
/// and `requested_component_id` (`DashboardAPI.selectPublicResourceWidget`).
pub fn select_public_resource_widget<'a>(
    drawn_config: &'a Value,
    allowed_types: &[&str],
    requested_component_id: Option<&Value>,
) -> Result<&'a Value, PlatformError> {
    let components = drawn_config
        .get("components")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let matching: Vec<&Value> = components
        .iter()
        .filter(|w| {
            w.get("componentType")
                .and_then(Value::as_str)
                .is_some_and(|ct| allowed_types.contains(&ct))
        })
        .collect();

    if matching.is_empty() {
        return Err(PlatformError::BadData(
            PUBLIC_RESOURCE_NOT_ON_DASHBOARD_MESSAGE.to_string(),
        ));
    }

    let requested = match requested_component_id {
        None | Some(Value::Null) => {
            if matching.len() == 1 {
                if let Some(&only) = matching.first() {
                    return Ok(only);
                }
            }
            return Err(PlatformError::BadData(
                PUBLIC_RESOURCE_COMPONENT_ID_REQUIRED_MESSAGE.to_string(),
            ));
        }
        Some(Value::String(s)) => s.as_str(),
        Some(_) => {
            return Err(PlatformError::BadData(
                "componentId must be a string UUID.".to_string(),
            ));
        }
    };

    // `ObjectID.validateUUID`'s words.
    let Some(requested_uuid) = read_valid_uuid(requested) else {
        return Err(PlatformError::BadData(format!(
            "Invalid ID format: \"{}\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\").",
            crate::public_dashboard_lists::refused_value(requested)
        )));
    };
    let requested_lower = requested_uuid.to_string();

    matching
        .into_iter()
        .find(|w| {
            w.get("componentId")
                .and_then(Value::as_str)
                .and_then(read_valid_uuid)
                .is_some_and(|u| u.to_string() == requested_lower)
        })
        .ok_or_else(|| PlatformError::BadData(PUBLIC_RESOURCE_NOT_ON_DASHBOARD_MESSAGE.to_string()))
}
