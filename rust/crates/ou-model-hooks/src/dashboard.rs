//! Hooks for `Dashboard` (Node's `DashboardService`).
//!
//! - On create & update (before project reference checks): validates `theme` (`Light`, `Dark`,
//!   `System`) and unwrapped `dashboardViewConfig` settings (`timeRange`, `refreshInterval`,
//!   `rowHeight` and the order of each widget).
//! - On create:
//!   - enforces the Free-plan 1-dashboard limit when billing is enabled and `props.current_plan`
//!     is `Free`;
//!   - populates the default empty `dashboardViewConfig` (`{"_type": "DashboardViewConfig",
//!     "components": [], "heightInDashboardUnits": 60}`) when absent, null, or containing zero
//!     components after unwrapping envelopes / JSON strings, while preserving any non-empty
//!     `dashboardViewConfig` completely untouched (including `{ "_type", "value" }` envelopes and
//!     JSON string shapes, issue #4571);
//!   - gives a dashboard made from a template (`miscDataProps.dashboardTemplateType`) the
//!     template's widgets;
//!   - defaults `theme` to `"System"` when absent or null.

use crate::dashboard_widget_sorts::widget_sorts_problem;
use crate::js;
use async_trait::async_trait;
use ou_db_pg::hooks::create_limit::ProjectCountLimit;
use ou_db_pg::query::validate_uuid;
use ou_db_pg::relation_id;
use ou_db_pg::{
    CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, PgRow, PlanType,
    UpdateBy,
};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Maximum number of dashboards allowed per project on the Free plan.
pub const ALLOWED_DASHBOARD_COUNT_IN_FREE_PLAN: u64 = 1;

/// Refusal when a Free-plan project attempts to create more than one dashboard.
pub const FREE_PLAN_DASHBOARD_LIMIT_MESSAGE: &str =
    "Free plan can only have 1 dashboard. Please upgrade your plan.";

/// The template a create's misc data names (`DASHBOARD_TEMPLATE_MISC_DATA_KEY`).
pub const TEMPLATE_KEY: &str = "dashboardTemplateType";

/// The layouts of `DashboardTemplates.ts`, by their templates' types, with `{{id 1}}` and so on
/// where it makes an id. `RustDashboardTemplates.test.ts` writes them and keeps them the same.
const TEMPLATES: &str = include_str!("dashboard_templates.json");

/// Default theme stamped on newly created dashboards when no theme is provided.
pub const NEW_DASHBOARD_THEME: &str = "System";

/// Default height of a new blank dashboard in dashboard grid units.
pub const DEFAULT_DASHBOARD_HEIGHT_IN_UNITS: i64 = 60;

/// Allowed values of `Dashboard.theme` (`PublicPageTheme`).
pub const DASHBOARD_THEMES: &[&str] = &["Light", "Dark", "System"];

/// Refusal for an invalid `Dashboard.theme`.
pub const DASHBOARD_THEME_PROBLEM: &str = "Theme must be Light, Dark or System.";

/// Allowed values of `dashboardViewConfig.timeRange` (`DASHBOARD_TIME_RANGES`).
pub const DASHBOARD_TIME_RANGES: &[&str] = &[
    "Past 5 Mins",
    "Past 15 Mins",
    "Past 30 Mins",
    "Past 1 Hour",
    "Past 2 Hours",
    "Past 3 Hours",
    "Past 1 Day",
    "Past 2 Days",
    "Past 1 Week",
    "Past 2 Weeks",
    "Past 1 Month",
    "Past 3 Months",
];

/// Refusal for an invalid `dashboardViewConfig.timeRange`.
pub const DASHBOARD_TIME_RANGE_PROBLEM: &str = "dashboardViewConfig.timeRange must be one of Past 5 Mins, Past 15 Mins, Past 30 Mins, Past 1 Hour, Past 2 Hours, Past 3 Hours, Past 1 Day, Past 2 Days, Past 1 Week, Past 2 Weeks, Past 1 Month or Past 3 Months, or left out for Past 1 Hour.";

/// Allowed values of `dashboardViewConfig.refreshInterval` (`DASHBOARD_AUTO_REFRESH_INTERVALS`).
pub const DASHBOARD_AUTO_REFRESH_INTERVALS: &[&str] =
    &["off", "5s", "10s", "30s", "1m", "5m", "15m"];

/// Refusal for an invalid `dashboardViewConfig.refreshInterval`.
pub const DASHBOARD_AUTO_REFRESH_PROBLEM: &str = "dashboardViewConfig.refreshInterval must be one of off, 5s, 10s, 30s, 1m, 5m or 15m, or left out for off.";

/// Allowed values of `dashboardViewConfig.rowHeight` (`DASHBOARD_ROW_HEIGHTS`).
pub const DASHBOARD_ROW_HEIGHTS: &[&str] = &["Standard", "Compact"];

/// Refusal for an invalid `dashboardViewConfig.rowHeight`.
pub const DASHBOARD_ROW_HEIGHT_PROBLEM: &str =
    "dashboardViewConfig.rowHeight must be Standard or Compact, or left out for Standard.";

/// Maximum number of JSON-string / envelope unwrap layers (`StoredDashboardViewConfig`).
const MAX_UNWRAP_STEPS: usize = 4;

/// Model hooks for `Dashboard`.
#[derive(Debug, Clone, Copy, Default)]
pub struct DashboardHooks {
    billing_enabled: bool,
}

impl DashboardHooks {
    /// Creates `DashboardHooks` configured with whether billing limits are enabled.
    pub const fn new(billing_enabled: bool) -> Self {
        Self { billing_enabled }
    }

    fn is_held_to_free_plan_limit(&self, ctx: HookContext<'_>, props: &InteractionProps) -> bool {
        let billing_enabled = self.billing_enabled || ctx.service.rbac().is_billing_enabled;
        billing_enabled
            && !props.is_root
            && !props.is_master_admin
            && props.current_plan == Some(PlanType::Free)
    }
}

/// Default empty `DashboardViewConfig` (`DashboardViewConfigUtil.createDefaultDashboardViewConfig`).
pub fn default_dashboard_view_config() -> Value {
    json!({
        "_type": "DashboardViewConfig",
        "components": [],
        "heightInDashboardUnits": DEFAULT_DASHBOARD_HEIGHT_IN_UNITS,
    })
}

/// The layout of the template `template_type`, with ids of its own for its widgets and variables.
/// `None` when there is no such template, or it is `Blank`.
pub fn template_view_config(template_type: &str) -> Option<Value> {
    let mut templates: Map<String, Value> = serde_json::from_str(TEMPLATES).ok()?;
    let mut config = templates.remove(template_type)?;
    give_ids(&mut config, &mut HashMap::new());
    Some(config)
}

/// Puts a new id in place of each `{{id 1}}` in `value`, the same for the same.
fn give_ids(value: &mut Value, given: &mut HashMap<String, String>) {
    match value {
        Value::String(text) if text.starts_with("{{id ") => {
            *text = given
                .entry(std::mem::take(text))
                .or_insert_with(|| Uuid::new_v4().to_string())
                .clone();
        }
        Value::Array(entries) => {
            for entry in entries {
                give_ids(entry, given);
            }
        }
        Value::Object(fields) => {
            for field in fields.values_mut() {
                give_ids(field, given);
            }
        }
        _ => {}
    }
}

fn read_json_text(value: &Value) -> Option<Value> {
    match value {
        Value::String(text) => {
            let trimmed = js::trim(text);
            if trimmed.is_empty() {
                None
            } else {
                serde_json::from_str::<Value>(trimmed).ok()
            }
        }
        other => Some(other.clone()),
    }
}

fn is_config_envelope(map: &Map<String, Value>) -> bool {
    if matches!(map.get("components"), Some(Value::Array(_))) {
        return false;
    }
    if let Some(ty) = map.get("_type") {
        if ty.as_str() != Some("DashboardViewConfig") {
            return false;
        }
    }
    matches!(
        map.get("value"),
        Some(Value::String(_) | Value::Array(_) | Value::Object(_))
    )
}

/// Unwraps a stored `dashboardViewConfig` through JSON strings and `{ _type, value }` envelopes
/// (`StoredDashboardViewConfig.unwrap`), without mutating the original value.
pub fn unwrap_dashboard_view_config(value: &Value) -> Map<String, Value> {
    let mut current = value.clone();
    for _ in 0..=MAX_UNWRAP_STEPS {
        match current {
            Value::String(text) => {
                let trimmed = js::trim(&text);
                if trimmed.is_empty() {
                    return Map::new();
                }
                let Ok(parsed) = serde_json::from_str::<Value>(trimmed) else {
                    return Map::new();
                };
                current = parsed;
            }
            Value::Array(items) => {
                let mut map = Map::new();
                map.insert("components".to_string(), Value::Array(items));
                return map;
            }
            Value::Object(mut map) => {
                if is_config_envelope(&map) {
                    if let Some(inner) = map.remove("value") {
                        current = inner;
                        continue;
                    }
                    return Map::new();
                }
                return map;
            }
            _ => return Map::new(),
        }
    }
    Map::new()
}

fn is_digits_only(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

fn get_component_list(config: &Map<String, Value>) -> Vec<Value> {
    let Some(raw) = config.get("components") else {
        return Vec::new();
    };
    let Some(components) = read_json_text(raw) else {
        return Vec::new();
    };
    match components {
        Value::Array(items) => items,
        Value::Object(obj) => {
            if !obj.is_empty() && obj.keys().all(|k| is_digits_only(k)) {
                let mut indexed: Vec<(u128, Value)> = obj
                    .into_iter()
                    .filter_map(|(k, v)| k.parse::<u128>().ok().map(|idx| (idx, v)))
                    .collect();
                indexed.sort_by_key(|(idx, _)| *idx);
                indexed.into_iter().map(|(_, v)| v).collect()
            } else if obj.contains_key("componentType") {
                vec![Value::Object(obj)]
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
}

fn unwrap_component_entry(entry: Value) -> Value {
    let original = entry.clone();
    let mut current = entry;
    for _ in 0..=MAX_UNWRAP_STEPS {
        match current {
            Value::String(text) => {
                let trimmed = js::trim(&text);
                if trimmed.is_empty() {
                    return original;
                }
                let Ok(Value::Object(parsed)) = serde_json::from_str::<Value>(trimmed) else {
                    return original;
                };
                current = Value::Object(parsed);
            }
            Value::Object(obj) => {
                let has_component_type = obj.contains_key("componentType");
                let type_ok = obj
                    .get("_type")
                    .is_none_or(|ty| ty.as_str() == Some("DashboardComponent"));
                if !has_component_type && type_ok {
                    if let Some(inner_val) = obj.get("value") {
                        if let Some(Value::Object(inner_obj)) = read_json_text(inner_val) {
                            current = Value::Object(inner_obj);
                            continue;
                        }
                    }
                }
                return Value::Object(obj);
            }
            other => return other,
        }
    }
    current
}

/// The stored widget list of an unwrapped config, each entry read as the widget it holds
/// (`StoredDashboardViewConfig.getComponentEntries`): junk entries included, in order.
pub fn dashboard_component_entries(config: &Map<String, Value>) -> Vec<Value> {
    get_component_list(config)
        .into_iter()
        .map(unwrap_component_entry)
        .collect()
}

/// The id a stored `componentId` names (`StoredDashboardViewConfig.getComponentIdString`): a text,
/// a finite number, or the `{_type: "ObjectID", value}` an ObjectID is stored as.
pub fn dashboard_component_id(component_id: &Value) -> Option<String> {
    match component_id {
        Value::String(text) => Some(js::trim(text).to_string()).filter(|id| !id.is_empty()),
        Value::Number(number) => Some(number.to_string()),
        Value::Object(record) => {
            let is_object_id = record
                .get("_type")
                .is_none_or(|kind| kind.as_str() == Some("ObjectID"));
            record
                .get("value")
                .and_then(Value::as_str)
                .map(js::trim)
                .filter(|id| is_object_id && !id.is_empty())
                .map(str::to_string)
        }
        _ => None,
    }
}

/// The namespace of the ids derived for widgets stored without one (`COMPONENT_ID_NAMESPACE`).
const COMPONENT_ID_NAMESPACE: &str = "8000";

/// Every id given a usable one (`assignIds`): the first holder of an id keeps it, and a missing id
/// or one an earlier entry took gets a derived one that no entry holds.
fn assign_ids(ids: &[Option<String>], namespace: &str) -> Vec<String> {
    let held: HashSet<&str> = ids.iter().flatten().map(String::as_str).collect();
    let mut claimed: HashSet<String> = HashSet::new();
    let mut sequence: u64 = 0;
    ids.iter()
        .map(|id| {
            if let Some(id) = id.as_ref().filter(|id| !claimed.contains(*id)) {
                claimed.insert(id.clone());
                return id.clone();
            }
            loop {
                sequence += 1;
                let derived = format!("00000000-0000-4000-{namespace}-{sequence:012x}");
                if !held.contains(derived.as_str()) && claimed.insert(derived.clone()) {
                    return derived;
                }
            }
        })
        .collect()
}

/// The id each stored entry is drawn under, in order (`StoredDashboardViewConfig.getComponentIds`):
/// none for an entry no widget is read from.
pub fn dashboard_component_ids(entries: &[Value]) -> Vec<Option<String>> {
    let own: Vec<Option<String>> = entries
        .iter()
        .filter(|entry| entry.is_object())
        .map(|entry| entry.get("componentId").and_then(dashboard_component_id))
        .collect();
    let mut assigned = assign_ids(&own, COMPONENT_ID_NAMESPACE).into_iter();
    entries
        .iter()
        .map(|entry| {
            if entry.is_object() {
                assigned.next()
            } else {
                None
            }
        })
        .collect()
}

/// A stored widget entry with its `arguments` written as JSON text read as the object that text
/// says (`StoredDashboardViewConfig.withArgumentsRead`); any other entry as it is.
pub fn with_dashboard_arguments_read(entry: &Map<String, Value>) -> Map<String, Value> {
    let mut read = entry.clone();
    if let Some(text @ Value::String(_)) = entry.get("arguments") {
        if let Some(arguments @ Value::Object(_)) = read_json_text(text) {
            read.insert("arguments".to_string(), arguments);
        }
    }
    read
}

/// Counts valid widget entries inside a stored `dashboardViewConfig`, matching
/// `StoredDashboardViewConfig.read(value).components.length`.
pub fn count_dashboard_components(value: &Value) -> usize {
    let stored = unwrap_dashboard_view_config(value);
    get_component_list(&stored)
        .into_iter()
        .map(unwrap_component_entry)
        .filter(Value::is_object)
        .count()
}

/// Refuses a setting of a `dashboardViewConfig` that is given and is none of the words it can be.
fn assert_setting(
    stored: &Map<String, Value>,
    setting: &str,
    allowed: &[&str],
    problem: &str,
) -> Result<(), DbError> {
    let Some(value) = stored.get(setting).filter(|value| !value.is_null()) else {
        return Ok(());
    };
    if value.as_str().is_some_and(|word| allowed.contains(&word)) {
        return Ok(());
    }
    Err(DbError::BadData(problem.to_string()))
}

/// Validates `theme` and `dashboardViewConfig` (`timeRange`, `refreshInterval`, `rowHeight`, the
/// order of each widget) on a create or update payload (`assertDashboardWriteValues`).
pub fn assert_dashboard_write_values(data: &PgRow) -> Result<(), DbError> {
    if let Some(theme) = data.get("theme") {
        if !theme.is_null() {
            let valid = theme
                .as_str()
                .is_some_and(|s| DASHBOARD_THEMES.contains(&s));
            if !valid {
                return Err(DbError::BadData(DASHBOARD_THEME_PROBLEM.to_string()));
            }
        }
    }

    if let Some(view_config) = data.get("dashboardViewConfig") {
        if !view_config.is_null() {
            let stored = unwrap_dashboard_view_config(view_config);

            assert_setting(
                &stored,
                "timeRange",
                DASHBOARD_TIME_RANGES,
                DASHBOARD_TIME_RANGE_PROBLEM,
            )?;
            assert_setting(
                &stored,
                "refreshInterval",
                DASHBOARD_AUTO_REFRESH_INTERVALS,
                DASHBOARD_AUTO_REFRESH_PROBLEM,
            )?;
            assert_setting(
                &stored,
                "rowHeight",
                DASHBOARD_ROW_HEIGHTS,
                DASHBOARD_ROW_HEIGHT_PROBLEM,
            )?;

            if let Some(problem) = widget_sorts_problem(&stored) {
                return Err(DbError::BadData(problem));
            }
        }
    }

    if let Some(ip_whitelist) = data.get("ipWhitelist") {
        if let Some(problem) = crate::form::validate_page_ip_allowlist(ip_whitelist) {
            return Err(DbError::BadData(problem));
        }
    }

    Ok(())
}

#[async_trait]
impl ModelHooks for DashboardHooks {
    async fn check_create_before_references(
        &self,
        _ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        assert_dashboard_write_values(&create_by.data)
    }

    async fn check_update_before_references(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        assert_dashboard_write_values(&update_by.data)
    }

    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if self.is_held_to_free_plan_limit(ctx, &create_by.props) {
            let project_id = match create_by.props.normalized_tenant_id() {
                Some(id) => Some(id),
                None => relation_id::read_consistent(
                    &create_by.data,
                    &["projectId", "project"],
                    "Project",
                )?,
            };
            if let Some(project_id) = project_id {
                ProjectCountLimit::new(
                    "free-plan-dashboards",
                    validate_uuid(&project_id)?,
                    ctx.table,
                    ALLOWED_DASHBOARD_COUNT_IN_FREE_PLAN,
                    FREE_PLAN_DASHBOARD_LIMIT_MESSAGE,
                )
                .hold(ctx, &mut create_by)
                .await?;
            }
        }

        let from_template = create_by
            .misc_data_props
            .get(TEMPLATE_KEY)
            .and_then(Value::as_str)
            .and_then(template_view_config);
        if let Some(config) = from_template {
            create_by
                .data
                .insert("dashboardViewConfig".to_string(), config);
        }

        let has_components = create_by
            .data
            .get("dashboardViewConfig")
            .filter(|v| !v.is_null())
            .is_some_and(|v| count_dashboard_components(v) > 0);
        if !has_components {
            create_by.data.insert(
                "dashboardViewConfig".to_string(),
                default_dashboard_view_config(),
            );
        }

        if create_by.data.get("theme").is_none_or(Value::is_null) {
            create_by.data.insert(
                "theme".to_string(),
                Value::String(NEW_DASHBOARD_THEME.to_string()),
            );
        }

        Ok(OnCreate::new(create_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn widgets_are_read_from_their_entries_and_drawn_under_their_ids() {
        let config = unwrap_dashboard_view_config(&json!({
            "_type": "DashboardViewConfig",
            "value": {
                "components": [
                    { "componentType": "LogStream", "componentId": " ABC " },
                    "junk",
                    { "_type": "DashboardComponent", "value": "{\"componentType\":\"TraceChart\"}" },
                    { "componentType": "Text", "componentId": "ABC" },
                    { "componentType": "Text", "componentId": { "_type": "ObjectID", "value": "00000000-0000-4000-8000-000000000001" } },
                    { "componentType": "Text", "componentId": 7 },
                ],
            },
        }));
        let entries = dashboard_component_entries(&config);
        assert_eq!(entries.len(), 6);
        assert_eq!(entries[1], json!("junk"));
        assert_eq!(entries[2], json!({ "componentType": "TraceChart" }));
        // The first holder keeps an id; a widget with none or a taken one gets a derived one no
        // widget holds.
        assert_eq!(
            dashboard_component_ids(&entries),
            vec![
                Some("ABC".to_string()),
                None,
                Some("00000000-0000-4000-8000-000000000002".to_string()),
                Some("00000000-0000-4000-8000-000000000003".to_string()),
                Some("00000000-0000-4000-8000-000000000001".to_string()),
                Some("7".to_string()),
            ]
        );
        assert_eq!(
            dashboard_component_id(&json!({ "_type": "Text", "value": "x" })),
            None
        );

        let entry = |arguments: Value| {
            let Value::Object(entry) =
                json!({ "componentType": "LogChart", "arguments": arguments })
            else {
                return Map::new();
            };
            with_dashboard_arguments_read(&entry)
        };
        assert_eq!(
            entry(json!("{\"bodyContains\":\"timeout\"}"))["arguments"],
            json!({ "bodyContains": "timeout" })
        );
        // Text that says no object is left as it is.
        assert_eq!(entry(json!("[1]"))["arguments"], json!("[1]"));
        assert_eq!(entry(json!({ "a": 1 }))["arguments"], json!({ "a": 1 }));
    }

    #[test]
    fn unwrap_and_count_components_across_shapes() -> TestResult {
        // Empty / null / missing components -> 0
        assert_eq!(count_dashboard_components(&json!(null)), 0);
        assert_eq!(count_dashboard_components(&json!({})), 0);
        assert_eq!(
            count_dashboard_components(&json!({
                "_type": "DashboardViewConfig",
                "components": [],
            })),
            0
        );
        assert_eq!(
            count_dashboard_components(&json!({
                "_type": "DashboardViewConfig",
                "value": { "components": [] },
            })),
            0
        );

        // Documented envelope with widgets -> preserves count
        let envelope = json!({
            "_type": "DashboardViewConfig",
            "value": {
                "components": [
                    { "componentType": "Text", "arguments": { "text": "hello" } },
                    { "_type": "DashboardComponent", "value": { "componentType": "HostMetricChart" } }
                ]
            }
        });
        assert_eq!(count_dashboard_components(&envelope), 2);

        // JSON-string encoded envelope -> preserves count
        let encoded = Value::String(serde_json::to_string(&envelope)?);
        assert_eq!(count_dashboard_components(&encoded), 2);

        // Indexed object components ("0", "1") -> preserves count
        let indexed = json!({
            "components": {
                "0": { "componentType": "Text" },
                "1": { "componentType": "Value" }
            }
        });
        assert_eq!(count_dashboard_components(&indexed), 2);

        // Non-object junk entries do not count as widgets
        let junk = json!({ "components": [null, 42, "not-json"] });
        assert_eq!(count_dashboard_components(&junk), 0);

        Ok(())
    }

    #[test]
    fn validate_theme_time_range_and_refresh_interval() -> TestResult {
        // Valid values pass (including unwrapped envelope)
        assert_dashboard_write_values(&row(json!({
            "theme": "Dark",
            "dashboardViewConfig": {
                "_type": "DashboardViewConfig",
                "value": {
                    "timeRange": "Past 1 Day",
                    "refreshInterval": "30s",
                    "components": []
                }
            }
        })))?;

        // Invalid theme rejected
        assert_eq!(
            assert_dashboard_write_values(&row(json!({ "theme": "dark" }))),
            Err(DbError::BadData(DASHBOARD_THEME_PROBLEM.to_string()))
        );

        // "Custom" or unknown timeRange rejected
        assert_eq!(
            assert_dashboard_write_values(&row(json!({
                "dashboardViewConfig": { "timeRange": "Custom" }
            }))),
            Err(DbError::BadData(DASHBOARD_TIME_RANGE_PROBLEM.to_string()))
        );

        // Invalid refreshInterval inside JSON-encoded envelope rejected
        let bad_refresh = serde_json::to_string(&json!({
            "_type": "DashboardViewConfig",
            "value": { "refreshInterval": "2m" }
        }))?;
        assert_eq!(
            assert_dashboard_write_values(&row(json!({ "dashboardViewConfig": bad_refresh }))),
            Err(DbError::BadData(DASHBOARD_AUTO_REFRESH_PROBLEM.to_string()))
        );

        Ok(())
    }

    /// #22008: the row height a dashboard is saved with is one a board can be drawn with.
    #[test]
    fn a_dashboard_is_saved_with_a_row_height_that_a_board_can_be_drawn_with() {
        let write = |row_height: Value| {
            assert_dashboard_write_values(&row(json!({
                "dashboardViewConfig": {
                    "_type": "DashboardViewConfig",
                    "components": [],
                    "rowHeight": row_height,
                }
            })))
        };

        for saved in [json!("Standard"), json!("Compact"), Value::Null] {
            assert_eq!(write(saved.clone()), Ok(()), "{saved}");
        }
        for refused in [json!("compact"), json!("Comfortable"), json!(70), json!("")] {
            assert_eq!(
                write(refused.clone()),
                Err(DbError::BadData(DASHBOARD_ROW_HEIGHT_PROBLEM.to_string())),
                "{refused}"
            );
        }
        // Each word that it can be is in what the refusal says.
        for word in DASHBOARD_ROW_HEIGHTS {
            assert!(DASHBOARD_ROW_HEIGHT_PROBLEM.contains(word), "{word}");
        }
    }

    /// The first change to a dashboard saves again all that its template gave it.
    #[test]
    fn a_dashboard_made_from_any_template_can_be_saved_again() -> TestResult {
        let templates: Map<String, Value> = serde_json::from_str(TEMPLATES)?;
        assert!(templates.len() > 20, "{} templates", templates.len());

        for name in templates.keys() {
            let config = template_view_config(name).ok_or(name.as_str())?;
            assert!(count_dashboard_components(&config) > 0, "{name}");
            assert!(!config.to_string().contains("{{id "), "{name}");

            let mut stored = Map::new();
            stored.insert("dashboardViewConfig".to_string(), config);
            assert_eq!(assert_dashboard_write_values(&stored), Ok(()), "{name}");
        }

        Ok(())
    }

    /// Regression for #21743: dashboards and status pages validate `ipWhitelist` on save with
    /// the same rules as forms, accepting IPv6 CIDR ranges and refusing invalid entries or /0.
    #[test]
    fn dashboard_and_status_page_validate_ip_allowlist_including_ipv6_ranges() {
        let mut ok_dash = Map::new();
        ok_dash.insert(
            "ipWhitelist".to_string(),
            json!("198.51.100.0/24\n2001:db8::/32\n2001:db8::1\n"),
        );
        assert_eq!(assert_dashboard_write_values(&ok_dash), Ok(()));

        let mut bad_dash = Map::new();
        bad_dash.insert("ipWhitelist".to_string(), json!("not-an-ip"));
        assert!(matches!(
            assert_dashboard_write_values(&bad_dash),
            Err(DbError::BadData(msg)) if msg.contains("CIDR range")
        ));

        let mut zero_v6_dash = Map::new();
        zero_v6_dash.insert("ipWhitelist".to_string(), json!("2001:db8::/0"));
        assert!(matches!(
            assert_dashboard_write_values(&zero_v6_dash),
            Err(DbError::BadData(msg)) if msg.contains("/0 range")
        ));

        let mut ok_sp = Map::new();
        ok_sp.insert("ipWhitelist".to_string(), json!("2001:db8::/32\n"));
        assert_eq!(
            crate::resource_defaults::validate_status_page_write(&mut ok_sp),
            Ok(())
        );

        let mut bad_sp = Map::new();
        bad_sp.insert("ipWhitelist".to_string(), json!("2001:db8::/129"));
        assert!(matches!(
            crate::resource_defaults::validate_status_page_write(&mut bad_sp),
            Err(DbError::BadData(_))
        ));
    }

    /// A list of blank lines would let nobody open the page or the dashboard: refused in the
    /// Dashboard's own words (`IpAllowlistCopy.blank`). Cleared, it lets everybody in, and a
    /// form's may be blank, which is no list.
    #[test]
    fn dashboard_and_status_page_refuse_an_ip_allowlist_of_blank_lines() {
        let refused = Err(DbError::BadData(
            "Enter at least one IP address or range, or clear the list to allow every address."
                .to_string(),
        ));
        let asked = |list: Value| Map::from_iter([("ipWhitelist".to_string(), list)]);
        for blank in ["\n", " ", "\r\n\t\n", "\u{a0}"] {
            let mut data = asked(json!(blank));
            assert_eq!(assert_dashboard_write_values(&data), refused, "{blank:?}");
            assert_eq!(
                crate::resource_defaults::validate_status_page_write(&mut data),
                refused,
                "{blank:?}"
            );
            assert_eq!(crate::form::validate_form_ip_allowlist(&json!(blank)), None);
        }
        for cleared in [json!(""), Value::Null, json!("\n203.0.113.7\n")] {
            let mut data = asked(cleared);
            assert_eq!(assert_dashboard_write_values(&data), Ok(()));
            assert_eq!(
                crate::resource_defaults::validate_status_page_write(&mut data),
                Ok(())
            );
        }
    }
}
