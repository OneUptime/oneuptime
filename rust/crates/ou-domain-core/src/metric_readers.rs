//! Which saved records read a metric by name (Node's `Server/Utils/Telemetry/MetricReaders.ts`
//! and `Types/Metrics/MetricOutputReaders.ts`, issues `#9757`, `#9946`, `#10084`, `#10085`).
//!
//! A metric is read by name in a query a record keeps:
//! - a `Monitor`'s `monitorSteps` (walked whole as JSON, inheriting `telemetryServiceIds` and
//!   `attributeFilters`);
//! - a `Dashboard`'s `dashboardViewConfig` widget by widget (via `StoredDashboardViewConfig`
//!   unwrapping and widget ID assignment) plus what it reads outside its widgets;
//! - an unarchived `ServiceLevelObjective` with `sliType == "Metric"` and at least one service,
//!   reading its `metricQueryConfig.metricName` with its `@key:value` equality filter terms;
//! - a `MetricRecordingRule`'s `definition.sources`, reading each source's metric across every
//!   service with any `filterAttributeKey` / `filterAttributeValue` pair.
//!
//! Records are loaded server-side so every reader is counted, and checked against the caller's
//! own `PgService::find_by` permissions so only records the caller may open are named; the rest
//! are counted without leaking their names. When `follows_output_metrics` is set, recording rules
//! are followed breadth-first up to [`MAX_OUTPUT_METRIC_DEPTH`] steps down the chain, each part
//! named once at its first encounter, ordering visible rules before hidden ones.

use crate::cloud_shared::read_text;
use crate::retired_cloud_metrics::slo_search::parse_slo_metric_search;
use crate::shown_image_access::{enrich_props_for_project, extract_row_uuid};
use crate::telemetry_search::SearchValueOperator;
use ou_base_api::session_token::is_uuid_text;
use ou_config::js;
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use ou_model_hooks::dashboard::{
    dashboard_component_entries, dashboard_component_ids, unwrap_dashboard_view_config,
    with_dashboard_arguments_read,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// How many output metrics down a chain of recording rules their readers are named
/// (`MAX_OUTPUT_METRIC_DEPTH`).
pub const MAX_OUTPUT_METRIC_DEPTH: usize = 3;

/// Maximum JSON recursion depth when walking a record's queries (`MAX_DEPTH`).
const MAX_DEPTH: usize = 64;

/// Maximum JSON values visited when walking a record's queries (`MAX_VALUES`).
const MAX_VALUES: usize = 100_000;

/// Maximum records loaded per project (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;

/// Widget title argument keys in priority order (`WIDGET_TITLE_ARGUMENTS`).
const WIDGET_TITLE_ARGUMENTS: &[&str] = &[
    "title",
    "chartTitle",
    "widgetTitle",
    "tableTitle",
    "gaugeTitle",
];

/// Maximum UTF-16 code units kept of a widget's title (`MAX_WIDGET_TITLE_LENGTH`).
const MAX_WIDGET_TITLE_LENGTH: usize = 200;

/// Exact `sliType` value for a Metric SLO (`SliType.Metric`).
pub const SLI_TYPE_METRIC: &str = "Metric";

/// A dashboard's widget that reads a metric (`MetricOutputReaderWidget` / `MetricReaderWidget`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricReaderWidget {
    /// The id the board draws it under, in lower case (`#10084`).
    pub id: String,
    /// Its title, or `""` when it has none.
    pub title: String,
    /// Its `componentType` (e.g. `"Chart"`), which names it when it has no title.
    #[serde(rename = "type")]
    pub r#type: String,
}

/// A record that reads a recording rule's output metric (`MetricOutputReader`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricOutputReader {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub widgets: Option<Vec<MetricReaderWidget>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_metric_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_readers: Option<MetricOutputReaders>,
}

/// What reads a recording rule's output metric for one kind (`MetricOutputReadersOfKind`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricOutputReadersOfKind {
    pub readers: Vec<MetricOutputReader>,
    pub hidden: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden_output_readers: Option<Box<MetricOutputReaders>>,
}

/// What reads a recording rule's output metric, kind by kind (`MetricOutputReaders`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricOutputReaders {
    pub monitors: MetricOutputReadersOfKind,
    pub dashboards: MetricOutputReadersOfKind,
    pub slos: MetricOutputReadersOfKind,
    pub recording_rules: MetricOutputReadersOfKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_past_depth: Option<bool>,
}

impl MetricOutputReaders {
    /// Whether this output-reader tree says nothing (`isMetricOutputReadersEmpty`).
    pub fn is_empty(&self) -> bool {
        if self.is_past_depth == Some(true) {
            return false;
        }
        [
            &self.monitors,
            &self.dashboards,
            &self.slos,
            &self.recording_rules,
        ]
        .into_iter()
        .all(|of_kind| {
            of_kind.readers.is_empty()
                && of_kind.hidden == 0
                && of_kind
                    .hidden_output_readers
                    .as_deref()
                    .is_none_or(Self::is_empty)
        })
    }

    /// How many records this answer names or counts across every step (`countMetricOutputReaders`).
    pub fn count(&self) -> usize {
        let mut total = 0usize;
        for of_kind in [
            &self.monitors,
            &self.dashboards,
            &self.slos,
            &self.recording_rules,
        ] {
            total += of_kind.readers.len() + of_kind.hidden;
            if let Some(hidden_outputs) = of_kind.hidden_output_readers.as_deref() {
                total += hidden_outputs.count();
            }
            for reader in &of_kind.readers {
                if let Some(outputs) = reader.output_readers.as_ref() {
                    total += outputs.count();
                }
            }
        }
        total
    }
}

/// The kinds of saved record that read metrics by name (`MetricReaderKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MetricReaderKind {
    Monitor,
    Dashboard,
    ServiceLevelObjective,
    MetricRecordingRule,
}

impl MetricReaderKind {
    /// PostgreSQL table name for this reader kind.
    pub const fn table_name(self) -> &'static str {
        match self {
            Self::Monitor => "Monitor",
            Self::Dashboard => "Dashboard",
            Self::ServiceLevelObjective => "ServiceLevelObjective",
            Self::MetricRecordingRule => "MetricRecordingRule",
        }
    }
}

/// All reader kinds in canonical order (`METRIC_READER_KINDS`).
pub const METRIC_READER_KINDS: [MetricReaderKind; 4] = [
    MetricReaderKind::Monitor,
    MetricReaderKind::Dashboard,
    MetricReaderKind::ServiceLevelObjective,
    MetricReaderKind::MetricRecordingRule,
];

/// A metric a record reads, the services it limits to, and the attributes it filters by
/// (`MetricNameReference`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetricNameReference {
    pub metric_name: String,
    /// Services the query is limited to (lowercase UUIDs); `None` means every service.
    pub service_ids: Option<Vec<String>>,
    /// Attributes the query keeps series by, as stored; `None` means every series.
    pub attributes: Option<Map<String, Value>>,
}

/// A saved record that reads the metric (`MetricReader`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetricReader {
    pub id: String,
    pub name: String,
    pub widgets: Option<Vec<MetricReaderWidget>>,
    pub output_metric_name: Option<String>,
    pub references: Option<Vec<MetricNameReference>>,
    pub output_readers: Option<MetricOutputReaders>,
}

/// Readers of one record kind (`MetricReadersOfKind`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MetricReadersOfKind {
    pub readers: Vec<MetricReader>,
    pub hidden_count: usize,
    pub is_checked: bool,
    pub hidden_references: Option<Vec<MetricNameReference>>,
    pub hidden_output_readers: Option<MetricOutputReaders>,
}

impl MetricReadersOfKind {
    const fn unchecked() -> Self {
        Self {
            readers: Vec::new(),
            hidden_count: 0,
            is_checked: false,
            hidden_references: None,
            hidden_output_readers: None,
        }
    }
}

/// Readers across all four saved-record kinds (`MetricReaders`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MetricReaders {
    pub monitor: MetricReadersOfKind,
    pub dashboard: MetricReadersOfKind,
    pub service_level_objective: MetricReadersOfKind,
    pub metric_recording_rule: MetricReadersOfKind,
}

impl MetricReaders {
    /// Returns the entry for `kind`.
    pub const fn get(&self, kind: MetricReaderKind) -> &MetricReadersOfKind {
        match kind {
            MetricReaderKind::Monitor => &self.monitor,
            MetricReaderKind::Dashboard => &self.dashboard,
            MetricReaderKind::ServiceLevelObjective => &self.service_level_objective,
            MetricReaderKind::MetricRecordingRule => &self.metric_recording_rule,
        }
    }

    /// Returns a mutable reference to the entry for `kind`.
    pub fn get_mut(&mut self, kind: MetricReaderKind) -> &mut MetricReadersOfKind {
        match kind {
            MetricReaderKind::Monitor => &mut self.monitor,
            MetricReaderKind::Dashboard => &mut self.dashboard,
            MetricReaderKind::ServiceLevelObjective => &mut self.service_level_objective,
            MetricReaderKind::MetricRecordingRule => &mut self.metric_recording_rule,
        }
    }
}

/// A dashboard's metric references split into per-widget and dashboard-level queries
/// (`DashboardMetricReferences`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DashboardMetricReferences {
    pub widgets: Vec<DashboardWidgetReferences>,
    pub dashboard: Vec<MetricNameReference>,
}

/// One widget and the metric references extracted from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DashboardWidgetReferences {
    pub widget: MetricReaderWidget,
    pub references: Vec<MetricNameReference>,
}

/// Options controlling [`find_metric_readers_in_records`] and [`find_metric_readers_pg`].
#[derive(Debug, Clone, Copy, Default)]
pub struct FindMetricReadersOptions {
    pub keeps_references: bool,
    pub follows_output_metrics: bool,
}

/// Input records for pure/in-memory evaluation (`ReadingRecords` input before indexing).
#[derive(Debug, Clone, Default)]
pub struct ProjectMetricReaderRecords {
    pub monitors: Option<Vec<MonitorSourceRecord>>,
    pub dashboards: Option<Vec<DashboardSourceRecord>>,
    pub slos: Option<Vec<SloSourceRecord>>,
    pub recording_rules: Option<Vec<RecordingRuleSourceRecord>>,
}

/// Raw `Monitor` columns needed for metric reader extraction.
#[derive(Debug, Clone)]
pub struct MonitorSourceRecord {
    pub id: String,
    pub name: String,
    pub monitor_steps: Option<Value>,
}

/// Raw `Dashboard` columns needed for metric reader extraction.
#[derive(Debug, Clone)]
pub struct DashboardSourceRecord {
    pub id: String,
    pub name: String,
    pub dashboard_view_config: Option<Value>,
}

/// Raw `ServiceLevelObjective` columns needed for metric reader extraction.
#[derive(Debug, Clone)]
pub struct SloSourceRecord {
    pub id: String,
    pub name: String,
    pub sli_type: String,
    pub metric_query_config: Option<Value>,
    pub service_ids: Vec<String>,
}

/// Raw `MetricRecordingRule` columns needed for metric reader extraction.
#[derive(Debug, Clone)]
pub struct RecordingRuleSourceRecord {
    pub id: String,
    pub name: String,
    pub output_metric_name: String,
    pub definition: Option<Value>,
}

// ============================================================================
// Extraction of metric references from stored JSON
// ============================================================================

fn as_stored(value: &Value) -> Value {
    match value {
        Value::String(text) => serde_json::from_str::<Value>(text).unwrap_or(Value::Null),
        other => other.clone(),
    }
}

fn read_id(value: &Value) -> String {
    match value {
        Value::String(s) => js::trim(s).to_lowercase(),
        Value::Object(map) => map
            .get("value")
            .and_then(Value::as_str)
            .map(|s| js::trim(s).to_lowercase())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn read_service_scope(value: Option<&Value>) -> Option<Vec<String>> {
    let items = value.and_then(Value::as_array)?;
    let ids: Vec<String> = items
        .iter()
        .map(read_id)
        .filter(|id| is_uuid_text(id))
        .collect();
    if ids.is_empty() {
        None
    } else {
        Some(ids)
    }
}

fn read_attribute_filter(value: Option<&Value>) -> Option<Map<String, Value>> {
    let map = value.and_then(Value::as_object)?;
    if map.is_empty() {
        None
    } else {
        Some(map.clone())
    }
}

fn read_query_attributes(
    query: &Map<String, Value>,
    around: Option<&Map<String, Value>>,
) -> Option<Map<String, Value>> {
    if query.contains_key("attributes") {
        return read_attribute_filter(query.get("attributes"));
    }

    // As stored: the recording rule cron filters by the key as written.
    if let (Some(key), Some(value)) = (
        query.get("filterAttributeKey").and_then(Value::as_str),
        query.get("filterAttributeValue").and_then(Value::as_str),
    ) {
        if !js::trim(key).is_empty() && !value.is_empty() {
            let mut attrs = Map::new();
            attrs.insert(key.to_string(), Value::String(value.to_string()));
            return Some(attrs);
        }
    }

    around.cloned()
}

/// Truncates `text` to at most `max_utf16` UTF-16 code units without splitting a character.
fn slice_utf16(text: &str, max_utf16: usize) -> String {
    let mut out = String::new();
    let mut units = 0usize;
    for ch in text.chars() {
        let len = ch.len_utf16();
        if units + len > max_utf16 {
            break;
        }
        units += len;
        out.push(ch);
    }
    out
}

/// Every metric name a monitor's steps or a dashboard's widgets query, each with its nearest
/// `telemetryServiceIds` scope and attribute filter (`findMetricNameReferences`).
pub fn find_metric_name_references(value: &Value) -> Vec<MetricNameReference> {
    let plain = as_stored(value);
    let mut references = Vec::new();
    let mut visited = 0usize;

    fn walk(
        node: &Value,
        scope: Option<&Vec<String>>,
        filter: Option<&Map<String, Value>>,
        depth: usize,
        visited: &mut usize,
        references: &mut Vec<MetricNameReference>,
    ) {
        let current = *visited;
        *visited += 1;
        if current >= MAX_VALUES || depth > MAX_DEPTH {
            return;
        }
        match node {
            Value::Array(items) => {
                for item in items {
                    walk(item, scope, filter, depth + 1, visited, references);
                }
            }
            Value::Object(entries) => {
                let own_scope = read_service_scope(entries.get("telemetryServiceIds"));
                let active_scope = own_scope.as_ref().or(scope);

                let own_filter = read_attribute_filter(entries.get("attributeFilters"));
                let active_filter = own_filter.as_ref().or(filter);

                if let Some(metric_name) = entries.get("metricName").and_then(Value::as_str) {
                    if !js::trim(metric_name).is_empty() {
                        references.push(MetricNameReference {
                            metric_name: metric_name.to_string(),
                            service_ids: active_scope.cloned(),
                            attributes: read_query_attributes(entries, active_filter),
                        });
                    }
                }

                for (key, child) in entries {
                    if key != "metricName" && key != "telemetryServiceIds" {
                        walk(
                            child,
                            active_scope,
                            active_filter,
                            depth + 1,
                            visited,
                            references,
                        );
                    }
                }
            }
            _ => {}
        }
    }

    walk(&plain, None, None, 0, &mut visited, &mut references);
    references
}

/// A dashboard's metric names, widget by widget, and what the rest of the dashboard reads
/// (`findDashboardMetricReferences`).
pub fn find_dashboard_metric_references(
    dashboard_view_config: &Value,
) -> DashboardMetricReferences {
    let mut found = DashboardMetricReferences::default();
    let stored = as_stored(dashboard_view_config);
    let config = unwrap_dashboard_view_config(&stored);
    let entries = dashboard_component_entries(&config);
    let ids = dashboard_component_ids(&entries);

    for (entry, maybe_id) in entries.iter().zip(ids) {
        let (Some(id), Some(entry_obj)) = (maybe_id, entry.as_object()) else {
            continue;
        };
        let component = with_dashboard_arguments_read(entry_obj);
        let widget_arguments = component.get("arguments").and_then(Value::as_object);
        let mut title = String::new();
        if let Some(args) = widget_arguments {
            for key in WIDGET_TITLE_ARGUMENTS {
                let candidate = read_text(args.get(*key));
                if !candidate.is_empty() {
                    title = candidate;
                    break;
                }
            }
        }
        let widget = MetricReaderWidget {
            id: id.to_lowercase(),
            title: slice_utf16(&title, MAX_WIDGET_TITLE_LENGTH),
            r#type: read_text(component.get("componentType")),
        };
        let references = find_metric_name_references(&Value::Object(component));
        found
            .widgets
            .push(DashboardWidgetReferences { widget, references });
    }

    let mut rest = config;
    rest.remove("components");
    found.dashboard = find_metric_name_references(&Value::Object(rest));
    found
}

fn read_slo_filter_attributes(filter: Option<&Value>) -> Option<Map<String, Value>> {
    let raw = filter.and_then(Value::as_str)?;
    if js::trim(raw).is_empty() {
        return None;
    }
    let parsed = parse_slo_metric_search(Some(raw));
    if parsed.has_problem {
        return None;
    }
    let mut attributes = Map::new();
    for term in parsed.terms {
        if !term.key.is_empty()
            && term.predicate.operator == SearchValueOperator::Equals
            && !attributes.contains_key(&term.key)
        {
            attributes.insert(term.key, Value::String(term.predicate.value));
        }
    }
    if attributes.is_empty() {
        None
    } else {
        Some(attributes)
    }
}

/// What a Metric SLO reads: its metric query's metric, of its own services, with the equality
/// attributes its filter names (`findSloMetricReferences`).
pub fn find_slo_metric_references(
    sli_type: Option<&str>,
    metric_query_config: &Value,
    service_ids: &[String],
) -> Vec<MetricNameReference> {
    let normalized_services: Vec<String> = service_ids
        .iter()
        .map(|s| js::trim(s).to_lowercase())
        .filter(|id| is_uuid_text(id))
        .collect();
    if sli_type != Some(SLI_TYPE_METRIC) || normalized_services.is_empty() {
        return Vec::new();
    }
    let stored = as_stored(metric_query_config);
    let Some(config) = stored.as_object() else {
        return Vec::new();
    };
    let metric_name = read_text(config.get("metricName"));
    if metric_name.is_empty() {
        return Vec::new();
    }
    vec![MetricNameReference {
        metric_name,
        service_ids: Some(normalized_services),
        attributes: read_slo_filter_attributes(config.get("filter")),
    }]
}

/// What a metric recording rule reads: each of its sources' metrics, of every service, with any
/// source attribute filter (`findRecordingRuleMetricReferences`).
pub fn find_recording_rule_metric_references(definition: &Value) -> Vec<MetricNameReference> {
    let stored = as_stored(definition);
    let Some(sources) = stored.as_object().and_then(|o| o.get("sources")) else {
        return Vec::new();
    };
    find_metric_name_references(sources)
        .into_iter()
        .map(|reference| MetricNameReference {
            metric_name: reference.metric_name,
            service_ids: None,
            attributes: reference.attributes,
        })
        .collect()
}

// ============================================================================
// In-memory graph walk & recording-rule chain following
// ============================================================================

#[derive(Debug, Clone)]
struct ReadingPart {
    key: String,
    references: Vec<MetricNameReference>,
    widget: Option<MetricReaderWidget>,
    is_outside_widgets: bool,
}

#[derive(Debug, Clone)]
struct ReadingRecord {
    kind: MetricReaderKind,
    id: String,
    name: String,
    parts: Vec<ReadingPart>,
    output_metric_name: Option<String>,
}

#[derive(Debug, Clone)]
struct FoundReader {
    record: ReadingRecord,
    parts: Vec<ReadingPart>,
    widgets: Vec<MetricReaderWidget>,
    references: Vec<MetricNameReference>,
}

#[derive(Debug, Clone, Default)]
struct FoundByKind {
    monitor: Vec<FoundReader>,
    dashboard: Vec<FoundReader>,
    service_level_objective: Vec<FoundReader>,
    metric_recording_rule: Vec<FoundReader>,
}

impl FoundByKind {
    fn get(&self, kind: MetricReaderKind) -> &[FoundReader] {
        match kind {
            MetricReaderKind::Monitor => &self.monitor,
            MetricReaderKind::Dashboard => &self.dashboard,
            MetricReaderKind::ServiceLevelObjective => &self.service_level_objective,
            MetricReaderKind::MetricRecordingRule => &self.metric_recording_rule,
        }
    }

    fn get_mut(&mut self, kind: MetricReaderKind) -> &mut Vec<FoundReader> {
        match kind {
            MetricReaderKind::Monitor => &mut self.monitor,
            MetricReaderKind::Dashboard => &mut self.dashboard,
            MetricReaderKind::ServiceLevelObjective => &mut self.service_level_objective,
            MetricReaderKind::MetricRecordingRule => &mut self.metric_recording_rule,
        }
    }

    fn is_empty(&self) -> bool {
        self.monitor.is_empty()
            && self.dashboard.is_empty()
            && self.service_level_objective.is_empty()
            && self.metric_recording_rule.is_empty()
    }
}

#[derive(Debug, Clone, Default)]
struct FoundOutput {
    readers: FoundByKind,
    is_past_depth: bool,
}

struct ReadingRecords {
    monitor: Option<Vec<ReadingRecord>>,
    dashboard: Option<Vec<ReadingRecord>>,
    service_level_objective: Option<Vec<ReadingRecord>>,
    metric_recording_rule: Option<Vec<ReadingRecord>>,
}

impl ReadingRecords {
    fn get(&self, kind: MetricReaderKind) -> Option<&[ReadingRecord]> {
        match kind {
            MetricReaderKind::Monitor => self.monitor.as_deref(),
            MetricReaderKind::Dashboard => self.dashboard.as_deref(),
            MetricReaderKind::ServiceLevelObjective => self.service_level_objective.as_deref(),
            MetricReaderKind::MetricRecordingRule => self.metric_recording_rule.as_deref(),
        }
    }
}

/// Visibility sets per kind: `None` means the kind could not be checked (`uncheckedKinds`).
#[derive(Debug, Clone, Default)]
pub struct VisibleReaderIds {
    pub monitor: Option<HashSet<String>>,
    pub dashboard: Option<HashSet<String>>,
    pub service_level_objective: Option<HashSet<String>>,
    pub metric_recording_rule: Option<HashSet<String>>,
}

impl VisibleReaderIds {
    fn get(&self, kind: MetricReaderKind) -> Option<&HashSet<String>> {
        match kind {
            MetricReaderKind::Monitor => self.monitor.as_ref(),
            MetricReaderKind::Dashboard => self.dashboard.as_ref(),
            MetricReaderKind::ServiceLevelObjective => self.service_level_objective.as_ref(),
            MetricReaderKind::MetricRecordingRule => self.metric_recording_rule.as_ref(),
        }
    }

    fn is_visible(&self, reader: &FoundReader) -> bool {
        self.get(reader.record.kind)
            .is_some_and(|set| set.contains(&reader.record.id.to_lowercase()))
    }
}

/// Candidate record IDs found per kind before checking caller visibility.
#[derive(Debug, Clone, Default)]
pub struct CandidateReaderIds {
    pub monitor: Vec<String>,
    pub dashboard: Vec<String>,
    pub service_level_objective: Vec<String>,
    pub metric_recording_rule: Vec<String>,
}

fn compare_names(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| a.cmp(b))
}

fn output_name_of(name: Option<&str>) -> String {
    js::trim(name.unwrap_or("")).to_lowercase()
}

fn whole_record(
    kind: MetricReaderKind,
    id: String,
    name: String,
    references: Vec<MetricNameReference>,
    output_metric_name: Option<String>,
) -> ReadingRecord {
    let key = format!("{}:{id}", kind.table_name());
    ReadingRecord {
        kind,
        id,
        name,
        parts: vec![ReadingPart {
            key,
            references,
            widget: None,
            is_outside_widgets: false,
        }],
        output_metric_name,
    }
}

fn dashboard_record(dashboard: &DashboardSourceRecord) -> Option<ReadingRecord> {
    if dashboard.id.is_empty() {
        return None;
    }
    let found = find_dashboard_metric_references(
        dashboard
            .dashboard_view_config
            .as_ref()
            .unwrap_or(&Value::Null),
    );
    let prefix = format!(
        "{}:{}/",
        MetricReaderKind::Dashboard.table_name(),
        dashboard.id
    );
    let mut parts = Vec::with_capacity(found.widgets.len() + 1);
    for entry in found.widgets {
        parts.push(ReadingPart {
            key: format!("{prefix}{}", entry.widget.id),
            references: entry.references,
            widget: Some(entry.widget),
            is_outside_widgets: false,
        });
    }
    parts.push(ReadingPart {
        key: prefix,
        references: found.dashboard,
        widget: None,
        is_outside_widgets: true,
    });
    Some(ReadingRecord {
        kind: MetricReaderKind::Dashboard,
        id: dashboard.id.clone(),
        name: dashboard.name.clone(),
        parts,
        output_metric_name: None,
    })
}

fn build_reading_records(source: &ProjectMetricReaderRecords) -> ReadingRecords {
    let monitor = source.monitors.as_ref().map(|rows| {
        rows.iter()
            .filter(|m| !m.id.is_empty())
            .map(|m| {
                whole_record(
                    MetricReaderKind::Monitor,
                    m.id.clone(),
                    m.name.clone(),
                    find_metric_name_references(m.monitor_steps.as_ref().unwrap_or(&Value::Null)),
                    None,
                )
            })
            .collect()
    });
    let dashboard = source
        .dashboards
        .as_ref()
        .map(|rows| rows.iter().filter_map(dashboard_record).collect());
    let service_level_objective = source.slos.as_ref().map(|rows| {
        rows.iter()
            .filter(|s| !s.id.is_empty())
            .map(|s| {
                whole_record(
                    MetricReaderKind::ServiceLevelObjective,
                    s.id.clone(),
                    s.name.clone(),
                    find_slo_metric_references(
                        Some(&s.sli_type),
                        s.metric_query_config.as_ref().unwrap_or(&Value::Null),
                        &s.service_ids,
                    ),
                    None,
                )
            })
            .collect()
    });
    let metric_recording_rule = source.recording_rules.as_ref().map(|rows| {
        rows.iter()
            .filter(|r| !r.id.is_empty())
            .map(|r| {
                whole_record(
                    MetricReaderKind::MetricRecordingRule,
                    r.id.clone(),
                    r.name.clone(),
                    find_recording_rule_metric_references(
                        r.definition.as_ref().unwrap_or(&Value::Null),
                    ),
                    Some(r.output_metric_name.clone()),
                )
            })
            .collect()
    });
    ReadingRecords {
        monitor,
        dashboard,
        service_level_objective,
        metric_recording_rule,
    }
}

fn find_reader_parts<F, N>(
    record: &ReadingRecord,
    reading: &F,
    is_named: &N,
    asks_every_part: bool,
) -> Option<FoundReader>
where
    F: Fn(&[MetricNameReference]) -> Option<Vec<MetricNameReference>>,
    N: Fn(&ReadingPart) -> bool,
{
    let mut found = FoundReader {
        record: record.clone(),
        parts: Vec::new(),
        widgets: Vec::new(),
        references: Vec::new(),
    };

    let ask = |found: &mut FoundReader, part: &ReadingPart| {
        if is_named(part) {
            return;
        }
        let Some(matched) = reading(&part.references) else {
            return;
        };
        found.parts.push(part.clone());
        found.references.extend(matched);
        if let Some(widget) = part.widget.as_ref() {
            found.widgets.push(widget.clone());
        }
    };

    for part in &record.parts {
        if !part.is_outside_widgets {
            ask(&mut found, part);
        }
    }
    for part in &record.parts {
        if part.is_outside_widgets && (asks_every_part || found.parts.is_empty()) {
            ask(&mut found, part);
        }
    }

    if found.parts.is_empty() {
        None
    } else {
        Some(found)
    }
}

fn index_by_metric_name(records: &ReadingRecords) -> HashMap<String, Vec<ReadingRecord>> {
    let mut index: HashMap<String, Vec<ReadingRecord>> = HashMap::new();
    for kind in METRIC_READER_KINDS {
        let Some(rows) = records.get(kind) else {
            continue;
        };
        for record in rows {
            let mut names = HashSet::new();
            for part in &record.parts {
                for reference in &part.references {
                    let normalized = output_name_of(Some(&reference.metric_name));
                    if !normalized.is_empty() {
                        names.insert(normalized);
                    }
                }
            }
            for name in names {
                index.entry(name).or_default().push(record.clone());
            }
        }
    }
    index
}

fn follow_output_metrics(
    direct: &FoundByKind,
    index: &HashMap<String, Vec<ReadingRecord>>,
    is_first: Option<&dyn Fn(&FoundReader) -> bool>,
) -> HashMap<String, FoundOutput> {
    let mut outputs: HashMap<String, FoundOutput> = HashMap::new();
    let mut named: HashSet<String> = HashSet::new();

    for kind in METRIC_READER_KINDS {
        for reader in direct.get(kind) {
            for part in &reader.parts {
                named.insert(part.key.clone());
            }
        }
    }

    let ordered = |rules: &[FoundReader]| -> Vec<FoundReader> {
        let mut sorted = rules.to_vec();
        sorted.sort_by(|a, b| {
            let first_a = is_first.is_none_or(|f| f(a));
            let first_b = is_first.is_none_or(|f| f(b));
            if first_a != first_b {
                return if first_a {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Greater
                };
            }
            compare_names(&a.record.name, &b.record.name)
        });
        sorted
    };

    let mut step = ordered(direct.get(MetricReaderKind::MetricRecordingRule));
    let mut depth = 1usize;

    while !step.is_empty() {
        let mut next: Vec<FoundReader> = Vec::new();
        for rule in &step {
            let output_name = output_name_of(rule.record.output_metric_name.as_deref());
            if output_name.is_empty() {
                continue;
            }
            let Some(candidates) = index.get(&output_name) else {
                continue;
            };
            let reads_output =
                |references: &[MetricNameReference]| -> Option<Vec<MetricNameReference>> {
                    if references.iter().any(|reference| {
                        output_name_of(Some(&reference.metric_name)) == output_name
                    }) {
                        Some(Vec::new())
                    } else {
                        None
                    }
                };

            if depth > MAX_OUTPUT_METRIC_DEPTH {
                let is_read_further = candidates.iter().any(|record| {
                    find_reader_parts(
                        record,
                        &reads_output,
                        &|part| named.contains(&part.key),
                        false,
                    )
                    .is_some()
                });
                if is_read_further {
                    outputs.insert(
                        rule.record.id.clone(),
                        FoundOutput {
                            readers: FoundByKind::default(),
                            is_past_depth: true,
                        },
                    );
                }
                continue;
            }

            let mut readers = FoundByKind::default();
            for record in candidates {
                let Some(found) = find_reader_parts(
                    record,
                    &reads_output,
                    &|part| named.contains(&part.key),
                    false,
                ) else {
                    continue;
                };
                for part in &found.parts {
                    named.insert(part.key.clone());
                }
                readers.get_mut(record.kind).push(found);
            }

            let next_rules = readers.metric_recording_rule.clone();
            if !readers.is_empty() {
                outputs.insert(
                    rule.record.id.clone(),
                    FoundOutput {
                        readers,
                        is_past_depth: false,
                    },
                );
            }
            next.extend(next_rules);
        }
        step = ordered(&next);
        depth += 1;
    }

    outputs
}

fn merge_outputs(found: &[Option<&FoundOutput>]) -> Option<FoundOutput> {
    let mut outputs_iter = found.iter().flatten().peekable();
    outputs_iter.peek()?;

    let mut merged = FoundOutput::default();
    for output in outputs_iter {
        merged.is_past_depth = merged.is_past_depth || output.is_past_depth;
        for kind in METRIC_READER_KINDS {
            for reader in output.readers.get(kind) {
                let dest = merged.readers.get_mut(kind);
                if let Some(same) = dest
                    .iter_mut()
                    .find(|other| other.record.id == reader.record.id)
                {
                    same.parts.extend(reader.parts.clone());
                    same.widgets.extend(reader.widgets.clone());
                } else {
                    dest.push(reader.clone());
                }
            }
        }
    }
    Some(merged)
}

fn collect_candidate_ids(
    direct: &FoundByKind,
    outputs: &HashMap<String, FoundOutput>,
) -> CandidateReaderIds {
    let mut sets: HashMap<MetricReaderKind, HashSet<String>> = HashMap::new();
    for kind in METRIC_READER_KINDS {
        sets.insert(kind, HashSet::new());
    }
    let mut add = |found: &FoundByKind| {
        for kind in METRIC_READER_KINDS {
            if let Some(set) = sets.get_mut(&kind) {
                for reader in found.get(kind) {
                    set.insert(reader.record.id.clone());
                }
            }
        }
    };
    add(direct);
    for output in outputs.values() {
        add(&output.readers);
    }
    let take = |sets: &mut HashMap<MetricReaderKind, HashSet<String>>, kind: MetricReaderKind| {
        let mut ids: Vec<String> = sets
            .remove(&kind)
            .map(|s| s.into_iter().collect())
            .unwrap_or_default();
        ids.sort();
        ids
    };
    CandidateReaderIds {
        monitor: take(&mut sets, MetricReaderKind::Monitor),
        dashboard: take(&mut sets, MetricReaderKind::Dashboard),
        service_level_objective: take(&mut sets, MetricReaderKind::ServiceLevelObjective),
        metric_recording_rule: take(&mut sets, MetricReaderKind::MetricRecordingRule),
    }
}

fn to_output_readers(
    found: Option<&FoundOutput>,
    visible: &VisibleReaderIds,
    outputs: &HashMap<String, FoundOutput>,
) -> Option<MetricOutputReaders> {
    let found = found?;
    let mut answer = MetricOutputReaders::default();

    for kind in METRIC_READER_KINDS {
        if visible.get(kind).is_none() {
            continue;
        }
        let of_kind = found.readers.get(kind);
        let mut visible_readers: Vec<&FoundReader> = Vec::new();
        let mut hidden_readers: Vec<&FoundReader> = Vec::new();
        for reader in of_kind {
            if visible.is_visible(reader) {
                visible_readers.push(reader);
            } else {
                hidden_readers.push(reader);
            }
        }
        visible_readers.sort_by(|a, b| compare_names(&a.record.name, &b.record.name));

        let mut answered = MetricOutputReadersOfKind {
            readers: visible_readers
                .into_iter()
                .map(|r| to_output_reader(r, visible, outputs))
                .collect(),
            hidden: hidden_readers.len(),
            hidden_output_readers: None,
        };

        if kind == MetricReaderKind::MetricRecordingRule {
            let hidden_outputs: Vec<Option<&FoundOutput>> = hidden_readers
                .iter()
                .map(|rule| outputs.get(&rule.record.id))
                .collect();
            let merged = merge_outputs(&hidden_outputs);
            if let Some(resolved) = to_output_readers(merged.as_ref(), visible, outputs) {
                answered.hidden_output_readers = Some(Box::new(resolved));
            }
        }

        match kind {
            MetricReaderKind::Monitor => answer.monitors = answered,
            MetricReaderKind::Dashboard => answer.dashboards = answered,
            MetricReaderKind::ServiceLevelObjective => answer.slos = answered,
            MetricReaderKind::MetricRecordingRule => answer.recording_rules = answered,
        }
    }

    if found.is_past_depth {
        answer.is_past_depth = Some(true);
    }

    if answer.is_empty() {
        None
    } else {
        Some(answer)
    }
}

fn to_output_reader(
    reader: &FoundReader,
    visible: &VisibleReaderIds,
    outputs: &HashMap<String, FoundOutput>,
) -> MetricOutputReader {
    let widgets = if reader.record.kind == MetricReaderKind::Dashboard {
        Some(reader.widgets.clone())
    } else {
        None
    };
    let output_metric_name = reader
        .record
        .output_metric_name
        .as_ref()
        .filter(|name| !name.is_empty())
        .cloned();
    let output_readers = to_output_readers(outputs.get(&reader.record.id), visible, outputs);
    MetricOutputReader {
        id: reader.record.id.clone(),
        name: reader.record.name.clone(),
        widgets,
        output_metric_name,
        output_readers,
    }
}

fn to_direct_reader(
    reader: &FoundReader,
    keeps_references: bool,
    visible: &VisibleReaderIds,
    outputs: &HashMap<String, FoundOutput>,
) -> MetricReader {
    let widgets = if reader.record.kind == MetricReaderKind::Dashboard {
        Some(reader.widgets.clone())
    } else {
        None
    };
    let output_metric_name = if reader.record.kind == MetricReaderKind::MetricRecordingRule {
        Some(reader.record.output_metric_name.clone().unwrap_or_default())
    } else {
        None
    };
    let references = if keeps_references {
        Some(reader.references.clone())
    } else {
        None
    };
    let output_readers = to_output_readers(outputs.get(&reader.record.id), visible, outputs);
    MetricReader {
        id: reader.record.id.clone(),
        name: reader.record.name.clone(),
        widgets,
        output_metric_name,
        references,
        output_readers,
    }
}

struct Pass1Result {
    direct: FoundByKind,
    index: Option<HashMap<String, Vec<ReadingRecord>>>,
    reachable: HashMap<String, FoundOutput>,
    candidates: CandidateReaderIds,
}

fn run_pass1<R>(
    records: &ReadingRecords,
    reads: &R,
    options: FindMetricReadersOptions,
) -> Pass1Result
where
    R: Fn(&MetricNameReference) -> bool,
{
    let reading_of = |references: &[MetricNameReference]| -> Option<Vec<MetricNameReference>> {
        if !options.keeps_references {
            return if references.iter().any(reads) {
                Some(Vec::new())
            } else {
                None
            };
        }
        let matched: Vec<MetricNameReference> =
            references.iter().filter(|r| reads(r)).cloned().collect();
        if matched.is_empty() {
            None
        } else {
            Some(matched)
        }
    };

    let mut direct = FoundByKind::default();
    for kind in METRIC_READER_KINDS {
        let Some(rows) = records.get(kind) else {
            continue;
        };
        for record in rows {
            if let Some(found) =
                find_reader_parts(record, &reading_of, &|_| false, options.keeps_references)
            {
                direct.get_mut(kind).push(found);
            }
        }
    }

    let index = options
        .follows_output_metrics
        .then(|| index_by_metric_name(records));
    let reachable = index
        .as_ref()
        .map(|idx| follow_output_metrics(&direct, idx, None))
        .unwrap_or_default();
    let candidates = collect_candidate_ids(&direct, &reachable);
    Pass1Result {
        direct,
        index,
        reachable,
        candidates,
    }
}

fn assemble_metric_readers(
    records: &ReadingRecords,
    direct: &FoundByKind,
    index: Option<&HashMap<String, Vec<ReadingRecord>>>,
    reachable: HashMap<String, FoundOutput>,
    raw_visible: VisibleReaderIds,
    keeps_references: bool,
) -> MetricReaders {
    // A kind that could not be read server-side has no visible set either.
    let visible = VisibleReaderIds {
        monitor: records.monitor.as_ref().and(raw_visible.monitor),
        dashboard: records.dashboard.as_ref().and(raw_visible.dashboard),
        service_level_objective: records
            .service_level_objective
            .as_ref()
            .and(raw_visible.service_level_objective),
        metric_recording_rule: records
            .metric_recording_rule
            .as_ref()
            .and(raw_visible.metric_recording_rule),
    };

    // Re-run output chain following with visible rules prioritized at every step.
    let outputs = if let Some(idx) = index {
        let is_first = |reader: &FoundReader| visible.is_visible(reader);
        follow_output_metrics(direct, idx, Some(&is_first))
    } else {
        reachable
    };

    let mut answer = MetricReaders::default();
    for kind in METRIC_READER_KINDS {
        if records.get(kind).is_none() || visible.get(kind).is_none() {
            *answer.get_mut(kind) = MetricReadersOfKind::unchecked();
            continue;
        }
        let mut visible_direct: Vec<&FoundReader> = Vec::new();
        let mut hidden_direct: Vec<&FoundReader> = Vec::new();
        for reader in direct.get(kind) {
            if visible.is_visible(reader) {
                visible_direct.push(reader);
            } else {
                hidden_direct.push(reader);
            }
        }
        visible_direct.sort_by(|a, b| compare_names(&a.record.name, &b.record.name));

        let mut of_kind = MetricReadersOfKind {
            readers: visible_direct
                .into_iter()
                .map(|r| to_direct_reader(r, keeps_references, &visible, &outputs))
                .collect(),
            hidden_count: hidden_direct.len(),
            is_checked: true,
            hidden_references: None,
            hidden_output_readers: None,
        };

        if keeps_references {
            of_kind.hidden_references = Some(
                hidden_direct
                    .iter()
                    .flat_map(|r| r.references.clone())
                    .collect(),
            );
        }

        if kind == MetricReaderKind::MetricRecordingRule && index.is_some() {
            let hidden_outputs: Vec<Option<&FoundOutput>> = hidden_direct
                .iter()
                .map(|rule| outputs.get(&rule.record.id))
                .collect();
            let merged = merge_outputs(&hidden_outputs);
            of_kind.hidden_output_readers = to_output_readers(merged.as_ref(), &visible, &outputs);
        }

        *answer.get_mut(kind) = of_kind;
    }

    answer
}

/// Evaluates which records in `source` read what `reads` matches, using `resolve_visible` to
/// determine caller-visible IDs per kind (pure/testable core of `findMetricReaders`).
#[cfg(test)]
pub fn find_metric_readers_in_records<R, V>(
    source: &ProjectMetricReaderRecords,
    reads: R,
    options: FindMetricReadersOptions,
    resolve_visible: V,
) -> MetricReaders
where
    R: Fn(&MetricNameReference) -> bool,
    V: FnOnce(&CandidateReaderIds) -> VisibleReaderIds,
{
    let records = build_reading_records(source);
    let pass1 = run_pass1(&records, &reads, options);
    let raw_visible = resolve_visible(&pass1.candidates);
    assemble_metric_readers(
        &records,
        &pass1.direct,
        pass1.index.as_ref(),
        pass1.reachable,
        raw_visible,
        options.keeps_references,
    )
}

// ============================================================================
// PostgreSQL loading + caller permission filtering
// ============================================================================

/// A refusal of the person's own permissions: what they may not read, not what failed
/// (`isPermissionRefusal`).
const fn is_permission_refusal(error: &DbError) -> bool {
    matches!(
        error,
        DbError::NotAuthorized(_) | DbError::NotAuthenticated(_) | DbError::PaymentRequired(_)
    )
}

async fn load_monitors_pg(pool: &PgPool, project_id: Uuid) -> Option<Vec<MonitorSourceRecord>> {
    match sqlx::query(
        r#"SELECT "_id", COALESCE("name", '')::text AS "name", "monitorSteps"
           FROM "Monitor"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => {
            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                    continue;
                };
                out.push(MonitorSourceRecord {
                    id: id.to_string(),
                    name: row.try_get("name").unwrap_or_default(),
                    monitor_steps: row.try_get("monitorSteps").ok().flatten(),
                });
            }
            Some(out)
        }
        Err(error) => {
            tracing::warn!(%project_id, %error, "Metric readers: could not read Monitor records");
            None
        }
    }
}

async fn load_dashboards_pg(pool: &PgPool, project_id: Uuid) -> Option<Vec<DashboardSourceRecord>> {
    match sqlx::query(
        r#"SELECT "_id", COALESCE("name", '')::text AS "name", "dashboardViewConfig"
           FROM "Dashboard"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => {
            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                    continue;
                };
                out.push(DashboardSourceRecord {
                    id: id.to_string(),
                    name: row.try_get("name").unwrap_or_default(),
                    dashboard_view_config: row.try_get("dashboardViewConfig").ok().flatten(),
                });
            }
            Some(out)
        }
        Err(error) => {
            tracing::warn!(%project_id, %error, "Metric readers: could not read Dashboard records");
            None
        }
    }
}

async fn load_slos_pg(pool: &PgPool, project_id: Uuid) -> Option<Vec<SloSourceRecord>> {
    match sqlx::query(
        r#"SELECT s."_id",
                  COALESCE(s."name", '')::text AS "name",
                  COALESCE(s."sliType", '')::text AS "sliType",
                  s."metricQueryConfig",
                  COALESCE(
                    ARRAY_AGG(svc."_id") FILTER (WHERE svc."_id" IS NOT NULL),
                    ARRAY[]::uuid[]
                  ) AS "serviceIds"
           FROM "ServiceLevelObjective" s
           LEFT JOIN "ServiceLevelObjectiveService" j
             ON j."serviceLevelObjectiveId" = s."_id"
           LEFT JOIN "Service" svc
             ON svc."_id" = j."serviceId" AND svc."deletedAt" IS NULL
           WHERE s."projectId" = $1
             AND s."deletedAt" IS NULL
             AND s."sliType" = $2
             AND COALESCE(s."isArchived", FALSE) = FALSE
           GROUP BY s."_id", s."name", s."sliType", s."metricQueryConfig"
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(SLI_TYPE_METRIC)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => {
            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                    continue;
                };
                let service_uuids: Vec<Uuid> = row.try_get("serviceIds").unwrap_or_default();
                out.push(SloSourceRecord {
                    id: id.to_string(),
                    name: row.try_get("name").unwrap_or_default(),
                    sli_type: row.try_get("sliType").unwrap_or_default(),
                    metric_query_config: row.try_get("metricQueryConfig").ok().flatten(),
                    service_ids: service_uuids.into_iter().map(|u| u.to_string()).collect(),
                });
            }
            Some(out)
        }
        Err(error) => {
            tracing::warn!(%project_id, %error, "Metric readers: could not read ServiceLevelObjective records");
            None
        }
    }
}

async fn load_recording_rules_pg(
    pool: &PgPool,
    project_id: Uuid,
) -> Option<Vec<RecordingRuleSourceRecord>> {
    match sqlx::query(
        r#"SELECT "_id",
                  COALESCE("name", '')::text AS "name",
                  COALESCE("outputMetricName", '')::text AS "outputMetricName",
                  "definition"
           FROM "MetricRecordingRule"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => {
            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                    continue;
                };
                out.push(RecordingRuleSourceRecord {
                    id: id.to_string(),
                    name: row.try_get("name").unwrap_or_default(),
                    output_metric_name: row.try_get("outputMetricName").unwrap_or_default(),
                    definition: row.try_get("definition").ok().flatten(),
                });
            }
            Some(out)
        }
        Err(error) => {
            tracing::warn!(%project_id, %error, "Metric readers: could not read MetricRecordingRule records");
            None
        }
    }
}

async fn find_visible_ids_pg(
    service: &PgService,
    project_id: &str,
    kind: MetricReaderKind,
    ids: &[String],
    props: &InteractionProps,
) -> Option<HashSet<String>> {
    if ids.is_empty() {
        return Some(HashSet::new());
    }
    let table_name = kind.table_name();
    let Some(table) = find_table(table_name) else {
        tracing::warn!(%project_id, table = table_name, "Metric readers: missing table descriptor");
        return None;
    };
    let mut query = Map::new();
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    query.insert(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": ids }),
    );
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    let limit = u32::try_from(ids.len()).unwrap_or(10_000).max(1);

    match service
        .find_by(table, query, Some(&select), None, 0, limit, props, false)
        .await
    {
        Ok(res) => Some(
            res.rows
                .iter()
                .filter_map(|row| extract_row_uuid(row.get("_id")))
                .collect(),
        ),
        Err(err) if is_permission_refusal(&err) => Some(HashSet::new()),
        Err(err) => {
            tracing::warn!(
                %project_id,
                table = table_name,
                %err,
                "Metric readers: could not tell which records the person asking may read"
            );
            None
        }
    }
}

/// Finds all saved records in `project_id` that read what `reads` matches, scoped to the caller's
/// `props` via `PgService::find_by` (`findMetricReaders`).
pub async fn find_metric_readers_pg<R>(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
    options: FindMetricReadersOptions,
    reads: R,
) -> MetricReaders
where
    R: Fn(&MetricNameReference) -> bool,
{
    let project_str = project_id.to_string();
    let (monitors, dashboards, slos, recording_rules) = tokio::join!(
        load_monitors_pg(pool, project_id),
        load_dashboards_pg(pool, project_id),
        load_slos_pg(pool, project_id),
        load_recording_rules_pg(pool, project_id),
    );
    let source = ProjectMetricReaderRecords {
        monitors,
        dashboards,
        slos,
        recording_rules,
    };

    // Pass 1: find direct readers and reachable output chain to collect candidate IDs once.
    let records = build_reading_records(&source);
    let pass1 = run_pass1(&records, &reads, options);

    let enriched = match enrich_props_for_project(pool, props, &project_str).await {
        Ok(enriched) => Some(enriched),
        Err(error) => {
            tracing::warn!(%project_id, %error, "Metric readers: failed loading caller team memberships");
            None
        }
    };

    let raw_visible = match enriched.as_ref() {
        Some(caller_props) => {
            let (vis_mon, vis_dash, vis_slo, vis_rule) = tokio::join!(
                async {
                    if records.monitor.is_none() {
                        None
                    } else {
                        find_visible_ids_pg(
                            service,
                            &project_str,
                            MetricReaderKind::Monitor,
                            &pass1.candidates.monitor,
                            caller_props,
                        )
                        .await
                    }
                },
                async {
                    if records.dashboard.is_none() {
                        None
                    } else {
                        find_visible_ids_pg(
                            service,
                            &project_str,
                            MetricReaderKind::Dashboard,
                            &pass1.candidates.dashboard,
                            caller_props,
                        )
                        .await
                    }
                },
                async {
                    if records.service_level_objective.is_none() {
                        None
                    } else {
                        find_visible_ids_pg(
                            service,
                            &project_str,
                            MetricReaderKind::ServiceLevelObjective,
                            &pass1.candidates.service_level_objective,
                            caller_props,
                        )
                        .await
                    }
                },
                async {
                    if records.metric_recording_rule.is_none() {
                        None
                    } else {
                        find_visible_ids_pg(
                            service,
                            &project_str,
                            MetricReaderKind::MetricRecordingRule,
                            &pass1.candidates.metric_recording_rule,
                            caller_props,
                        )
                        .await
                    }
                },
            );
            VisibleReaderIds {
                monitor: vis_mon,
                dashboard: vis_dash,
                service_level_objective: vis_slo,
                metric_recording_rule: vis_rule,
            }
        }
        None => VisibleReaderIds::default(),
    };

    assemble_metric_readers(
        &records,
        &pass1.direct,
        pass1.index.as_ref(),
        pass1.reachable,
        raw_visible,
        options.keeps_references,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHECKOUT: &str = "0192f1a0-0000-7000-8000-0000000e9411";
    const PAYMENTS: &str = "0192f1a0-0000-7000-8000-0000000e9412";
    const LEAKED: &str = "signups.jane.doe@acme-corp.com.count";

    fn metric_query(metric_name: &str, service_ids: Option<&[&str]>) -> Value {
        let mut filter = Map::new();
        filter.insert("metricName".to_string(), json!(metric_name));
        if let Some(ids) = service_ids {
            filter.insert("telemetryServiceIds".to_string(), json!(ids));
        }
        json!({ "metricQueryData": { "filterData": filter } })
    }

    fn chart_of(title: &str, metric_name: &str, component_id: &str) -> Value {
        json!({
            "_type": "DashboardComponent",
            "componentType": "Chart",
            "componentId": { "_type": "ObjectID", "value": component_id },
            "arguments": {
                "chartTitle": title,
                "metricQueryConfigs": [metric_query(metric_name, None)],
            },
        })
    }

    fn all_visible(candidates: &CandidateReaderIds) -> VisibleReaderIds {
        VisibleReaderIds {
            monitor: Some(
                candidates
                    .monitor
                    .iter()
                    .map(|s| s.to_lowercase())
                    .collect(),
            ),
            dashboard: Some(
                candidates
                    .dashboard
                    .iter()
                    .map(|s| s.to_lowercase())
                    .collect(),
            ),
            service_level_objective: Some(
                candidates
                    .service_level_objective
                    .iter()
                    .map(|s| s.to_lowercase())
                    .collect(),
            ),
            metric_recording_rule: Some(
                candidates
                    .metric_recording_rule
                    .iter()
                    .map(|s| s.to_lowercase())
                    .collect(),
            ),
        }
    }

    #[test]
    fn all_metric_reader_tables_exist_in_schema_ir() {
        for kind in METRIC_READER_KINDS {
            assert!(
                find_table(kind.table_name()).is_some(),
                "missing schema IR table {}",
                kind.table_name()
            );
        }
    }

    #[test]
    fn extracts_monitor_steps_with_service_scope_and_attributes() {
        let steps = json!({
            "monitorStepsInstanceArray": [{
                "data": {
                    "metricMonitor": {
                        "telemetryServiceIds": [{ "_type": "ObjectID", "value": CHECKOUT }],
                        "metricViewConfig": {
                            "queryConfigs": [
                                metric_query(LEAKED, None),
                                metric_query("orders", Some(&[&PAYMENTS.to_uppercase()])),
                            ],
                        },
                    },
                },
            }],
        });
        assert_eq!(
            find_metric_name_references(&steps),
            vec![
                MetricNameReference {
                    metric_name: LEAKED.to_string(),
                    service_ids: Some(vec![CHECKOUT.to_string()]),
                    attributes: None,
                },
                MetricNameReference {
                    metric_name: "orders".to_string(),
                    service_ids: Some(vec![PAYMENTS.to_string()]),
                    attributes: None,
                },
            ]
        );

        // Stringified JSON steps and non-JSON text.
        assert_eq!(
            find_metric_name_references(&Value::String(metric_query("orders", None).to_string())),
            vec![MetricNameReference {
                metric_name: "orders".to_string(),
                service_ids: None,
                attributes: None,
            }]
        );
        assert!(find_metric_name_references(&json!("plain text")).is_empty());
        assert!(find_metric_name_references(&Value::Null).is_empty());

        // Table attributeFilters inherited by columns, overridden by empty `attributes: {}`.
        let table = json!({
            "arguments": {
                "attributeFilters": { "Namespace": "AWS/RDS" },
                "columns": [
                    { "metricName": "swap" },
                    { "metricName": "cpu", "attributes": {} },
                ],
            }
        });
        let refs = find_metric_name_references(&table);
        assert_eq!(refs.len(), 2);
        assert_eq!(
            refs[0]
                .attributes
                .as_ref()
                .and_then(|a| a.get("Namespace"))
                .and_then(Value::as_str),
            Some("AWS/RDS")
        );
        assert!(refs[1].attributes.is_none());
    }

    #[test]
    fn extracts_dashboard_widgets_envelopes_titles_and_outside_widgets() {
        let chart_id = "0192f1a0-0000-7000-8000-0000000e9420";
        let value_id = "0192F1A0-0000-7000-8000-0000000E9421";
        let config = json!({
            "_type": "DashboardViewConfig",
            "value": {
                "components": [
                    chart_of("Signups", LEAKED, chart_id).to_string(),
                    {
                        "componentType": "Value",
                        "componentId": value_id,
                        "arguments": json!({
                            "title": "x".repeat(300),
                            "metricQueryConfig": metric_query("errors", Some(&[CHECKOUT])),
                        }).to_string(),
                    },
                    "not a widget",
                ],
                "variables": [{ "name": "v", "metricName": "queue.depth" }],
            },
        });
        let found = find_dashboard_metric_references(&config);
        assert_eq!(found.widgets.len(), 2);
        assert_eq!(
            found.widgets[0].widget,
            MetricReaderWidget {
                id: chart_id.to_string(),
                title: "Signups".to_string(),
                r#type: "Chart".to_string(),
            }
        );
        assert_eq!(found.widgets[1].widget.id, value_id.to_lowercase());
        assert_eq!(found.widgets[1].widget.title.len(), MAX_WIDGET_TITLE_LENGTH);
        assert_eq!(found.widgets[1].widget.r#type, "Value");
        assert_eq!(
            found.dashboard,
            vec![MetricNameReference {
                metric_name: "queue.depth".to_string(),
                service_ids: None,
                attributes: None,
            }]
        );
    }

    #[test]
    fn extracts_slo_and_recording_rule_references() {
        let slo_refs = find_slo_metric_references(
            Some(SLI_TYPE_METRIC),
            &json!({
                "metricName": "amazonaws.com/aws/rds/swapusage",
                "filter": "@Namespace:AWS/RDS @Dimensions.DBInstanceIdentifier:orders @Role:<2",
            }),
            &[CHECKOUT.to_uppercase(), "not-a-uuid".to_string()],
        );
        assert_eq!(slo_refs.len(), 1);
        assert_eq!(slo_refs[0].service_ids, Some(vec![CHECKOUT.to_string()]));
        let attrs = slo_refs[0].attributes.as_ref();
        assert_eq!(
            attrs
                .and_then(|a| a.get("Namespace"))
                .and_then(Value::as_str),
            Some("AWS/RDS")
        );
        assert_eq!(
            attrs
                .and_then(|a| a.get("Dimensions.DBInstanceIdentifier"))
                .and_then(Value::as_str),
            Some("orders")
        );
        assert!(attrs.and_then(|a| a.get("Role")).is_none());

        // Non-Metric SLO or no services -> empty.
        assert!(find_slo_metric_references(
            Some("Request Success"),
            &json!({ "metricName": "m" }),
            &[CHECKOUT.to_string()],
        )
        .is_empty());
        assert!(find_slo_metric_references(
            Some(SLI_TYPE_METRIC),
            &json!({ "metricName": "m" }),
            &[]
        )
        .is_empty());

        let rule_refs = find_recording_rule_metric_references(&json!({
            "sources": [
                { "alias": "A", "metricName": LEAKED },
                {
                    "alias": "B",
                    "metricName": "http.requests",
                    "filterAttributeKey": "service.name",
                    "filterAttributeValue": "checkout",
                    "telemetryServiceIds": [CHECKOUT],
                },
            ],
            "expression": "A / B",
        }));
        assert_eq!(rule_refs.len(), 2);
        assert!(rule_refs[1].service_ids.is_none());
        assert_eq!(
            rule_refs[1]
                .attributes
                .as_ref()
                .and_then(|a| a.get("service.name"))
                .and_then(Value::as_str),
            Some("checkout")
        );
    }

    #[test]
    fn follows_output_metrics_chain_depth_cycles_and_hidden_rules() {
        let id = |n: u32| format!("5f8b9c1e-9999-4999-8999-{n:012}");
        let rule = |n: u32, name: &str, out: &str, src: &str| RecordingRuleSourceRecord {
            id: id(n),
            name: name.to_string(),
            output_metric_name: out.to_string(),
            definition: Some(json!({ "sources": [{ "alias": "A", "metricName": src }] })),
        };
        let mon = |n: u32, name: &str, metric: &str| MonitorSourceRecord {
            id: id(n),
            name: name.to_string(),
            monitor_steps: Some(metric_query(metric, None)),
        };

        // Chain of depth 4: r1 -> r2 -> r3 -> r4 -> m_deep (depth 4 triggers isPastDepth on r3).
        let source = ProjectMetricReaderRecords {
            monitors: Some(vec![mon(10, "Deep monitor", "m4")]),
            dashboards: Some(Vec::new()),
            slos: Some(Vec::new()),
            recording_rules: Some(vec![
                rule(1, "R1", "m1", "base"),
                rule(2, "R2", "m2", "m1"),
                rule(3, "R3", "m3", "m2"),
                rule(4, "R4", "m4", "m3"),
            ]),
        };

        let found = find_metric_readers_in_records(
            &source,
            |r| r.metric_name == "base",
            FindMetricReadersOptions {
                keeps_references: false,
                follows_output_metrics: true,
            },
            all_visible,
        );
        let r1 = &found.metric_recording_rule.readers[0];
        assert_eq!(r1.name, "R1");
        let r2 = r1
            .output_readers
            .as_ref()
            .and_then(|o| o.recording_rules.readers.first());
        assert_eq!(r2.map(|r| r.name.as_str()), Some("R2"));
        let r3 = r2
            .and_then(|r| r.output_readers.as_ref())
            .and_then(|o| o.recording_rules.readers.first());
        assert_eq!(r3.map(|r| r.name.as_str()), Some("R3"));
        let r4 = r3
            .and_then(|r| r.output_readers.as_ref())
            .and_then(|o| o.recording_rules.readers.first());
        assert_eq!(r4.map(|r| r.name.as_str()), Some("R4"));
        assert_eq!(
            r4.and_then(|r| r.output_readers.as_ref())
                .and_then(|o| o.is_past_depth),
            Some(true)
        );
        assert_eq!(
            r4.and_then(|r| r.output_readers.as_ref())
                .map(|o| o.monitors.readers.is_empty()),
            Some(true)
        );

        // Visible rule wins a shared downstream monitor over a hidden rule at the same step.
        let shared_source = ProjectMetricReaderRecords {
            monitors: Some(vec![mon(20, "Shared alert", "out_a")]),
            dashboards: Some(Vec::new()),
            slos: Some(Vec::new()),
            recording_rules: Some(vec![
                rule(11, "Alpha hidden", "out_a", "base"),
                rule(12, "Zeta visible", "out_a", "base"),
            ]),
        };
        let shared = find_metric_readers_in_records(
            &shared_source,
            |r| r.metric_name == "base",
            FindMetricReadersOptions {
                keeps_references: false,
                follows_output_metrics: true,
            },
            |_| VisibleReaderIds {
                monitor: Some(HashSet::from([id(20)])),
                dashboard: Some(HashSet::new()),
                service_level_objective: Some(HashSet::new()),
                metric_recording_rule: Some(HashSet::from([id(12)])),
            },
        );
        assert_eq!(shared.metric_recording_rule.hidden_count, 1);
        assert!(shared.metric_recording_rule.hidden_output_readers.is_none());
        assert_eq!(shared.metric_recording_rule.readers.len(), 1);
        assert_eq!(shared.metric_recording_rule.readers[0].name, "Zeta visible");
        assert_eq!(
            shared.metric_recording_rule.readers[0]
                .output_readers
                .as_ref()
                .map(|o| o.monitors.readers.len()),
            Some(1)
        );
    }

    #[tokio::test]
    async fn metric_readers_coverage_push_counts_hidden_chains_and_pg_queries(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. MetricOutputReaders::count + merge_outputs duplicate merging + hidden_references + unchecked kind
        let id_u = |n: u128| uuid::Uuid::from_u128(0x2000_0000 + n).to_string();
        let m1_id = id_u(1);
        let d1_id = id_u(2);
        let slo_id = id_u(3);
        let r1_id = id_u(4);
        let r2_id = id_u(5);
        let r3_id = id_u(6);

        let source = ProjectMetricReaderRecords {
            monitors: Some(vec![MonitorSourceRecord {
                id: m1_id.clone(),
                name: "Downstream Mon".into(),
                monitor_steps: Some(json!({
                    "value": {
                        "monitorStepsInstanceArray": [{
                            "value": {
                                "metricMonitor": {
                                    "metricViewConfig": {
                                        "queryConfigs": [metric_query("out_shared", None)]
                                    }
                                }
                            }
                        }]
                    }
                })),
            }]),
            dashboards: Some(vec![DashboardSourceRecord {
                id: d1_id.clone(),
                name: "Ops Dash".into(),
                dashboard_view_config: Some(json!({
                    "components": [chart_of("CPU", "out_shared", &id_u(99))]
                })),
            }]),
            slos: Some(vec![SloSourceRecord {
                id: slo_id.clone(),
                name: "Latency SLO".into(),
                sli_type: SLI_TYPE_METRIC.into(),
                metric_query_config: Some(json!({
                    "metricName": "base_m",
                    "filter": "env = prod"
                })),
                service_ids: vec![CHECKOUT.into()],
            }]),
            recording_rules: Some(vec![
                RecordingRuleSourceRecord {
                    id: r1_id.clone(),
                    name: "Hidden Rule 1".into(),
                    output_metric_name: "out_shared".into(),
                    definition: Some(json!({
                        "sources": [{ "alias": "A", "metricName": "base_m" }]
                    })),
                },
                RecordingRuleSourceRecord {
                    id: r2_id.clone(),
                    name: "Hidden Rule 2".into(),
                    output_metric_name: "out_shared".into(),
                    definition: Some(json!({
                        "sources": [{ "alias": "A", "metricName": "base_m" }]
                    })),
                },
                RecordingRuleSourceRecord {
                    id: r3_id.clone(),
                    name: "Visible Rule 3".into(),
                    output_metric_name: "out_leaf".into(),
                    definition: Some(json!({
                        "sources": [{ "alias": "A", "metricName": "out_shared" }]
                    })),
                },
            ]),
        };

        let found = find_metric_readers_in_records(
            &source,
            |r| r.metric_name == "base_m",
            FindMetricReadersOptions {
                keeps_references: true,
                follows_output_metrics: true,
            },
            |_| VisibleReaderIds {
                monitor: Some(HashSet::from([m1_id.clone()])),
                dashboard: Some(HashSet::from([d1_id.clone()])),
                service_level_objective: Some(HashSet::new()),
                metric_recording_rule: Some(HashSet::from([r3_id.clone()])),
            },
        );
        assert!(found.get(MetricReaderKind::Monitor).is_checked);
        assert_eq!(
            found
                .get(MetricReaderKind::ServiceLevelObjective)
                .hidden_count,
            1
        );
        assert!(found
            .get(MetricReaderKind::ServiceLevelObjective)
            .hidden_references
            .as_ref()
            .is_some_and(|refs| !refs.is_empty()));
        assert_eq!(
            found
                .get(MetricReaderKind::MetricRecordingRule)
                .hidden_count,
            2
        );
        let hidden_out = found
            .metric_recording_rule
            .hidden_output_readers
            .as_ref()
            .ok_or("expected hidden output readers")?;
        assert!(hidden_out.count() >= 2);
        assert!(!hidden_out.is_empty());

        // Unchecked kinds when source has None
        let unchecked = find_metric_readers_in_records(
            &ProjectMetricReaderRecords::default(),
            |_| true,
            FindMetricReadersOptions::default(),
            |_| VisibleReaderIds::default(),
        );
        assert!(!unchecked.monitor.is_checked);
        assert!(!unchecked.dashboard.is_checked);
        assert!(!unchecked.service_level_objective.is_checked);
        assert!(!unchecked.metric_recording_rule.is_checked);

        // 2. Real PostgreSQL test of find_metric_readers_pg (all 4 tables + root vs unauthorized caller)
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = ou_db_pg::PgService::new(
            std::sync::Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        );
        let pid = Uuid::new_v4();
        let mon_id = Uuid::new_v4();
        let dash_id = Uuid::new_v4();
        let svc_id = Uuid::new_v4();
        let slo_pg_id = Uuid::new_v4();
        let rule_pg_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'MR Proj', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("mr-{}", pid.simple()))
        .execute(&pool)
        .await?;
        let ms_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "isOperationalState", "priority", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Operational', 'op', '#00aa00', TRUE, 1, NOW(), NOW(), 1)"#,
        )
        .bind(ms_id)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'CPU Mon', 'cpu-mon', 'Metrics', $3, $4, NOW(), NOW(), 1)"#,
        )
        .bind(mon_id)
        .bind(pid)
        .bind(ms_id)
        .bind(json!({
            "value": {
                "monitorStepsInstanceArray": [{
                    "value": {
                        "metricMonitor": {
                            "metricViewConfig": {
                                "queryConfigs": [metric_query("sys.cpu.util", None)]
                            }
                        }
                    }
                }]
            }
        }))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Dashboard" ("_id", "projectId", "name", "slug", "dashboardViewConfig", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'CPU Dash', 'cpu-dash', $3, NOW(), NOW(), 1)"#,
        )
        .bind(dash_id)
        .bind(pid)
        .bind(json!({
            "components": [chart_of("CPU Chart", "sys.cpu.derived", &Uuid::new_v4().to_string())]
        }))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'API Svc', 'api-svc', NOW(), NOW(), 1)"#,
        )
        .bind(svc_id)
        .bind(pid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjective" (
                   "_id", "projectId", "name", "slug", "sliType", "metricQueryConfig",
                   "targetPercentage", "atRiskThresholdPercentage", "windowDays", "windowType",
                   "multiMonitorMode", "sloStatus", "deploymentsAllowed", "isEnabled", "isArchived",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, 'CPU SLO', 'cpu-slo', $3, $4, 99.9, 99.5, 30, 'Rolling', 'All', 'Healthy', TRUE, TRUE, FALSE, NOW(), NOW(), 1)"#,
        )
        .bind(slo_pg_id)
        .bind(pid)
        .bind(SLI_TYPE_METRIC)
        .bind(json!({ "metricName": "sys.cpu.util" }))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjectiveService" ("serviceLevelObjectiveId", "serviceId") VALUES ($1, $2)"#,
        )
        .bind(slo_pg_id)
        .bind(svc_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MetricRecordingRule" (
                   "_id", "projectId", "name", "outputMetricName", "definition", "isEnabled", "sortOrder", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, 'CPU Rollup', 'sys.cpu.derived', $3, TRUE, 1, NOW(), NOW(), 1)"#,
        )
        .bind(rule_pg_id)
        .bind(pid)
        .bind(json!({ "sources": [{ "alias": "A", "metricName": "sys.cpu.util" }] }))
        .execute(&pool)
        .await?;

        let root_res = find_metric_readers_pg(
            &pool,
            &service,
            pid,
            &InteractionProps::root(),
            FindMetricReadersOptions {
                keeps_references: true,
                follows_output_metrics: true,
            },
            |r| r.metric_name == "sys.cpu.util",
        )
        .await;
        assert_eq!(root_res.monitor.readers.len(), 1);
        assert_eq!(root_res.service_level_objective.readers.len(), 1);
        assert_eq!(root_res.metric_recording_rule.readers.len(), 1);
        assert_eq!(
            root_res.metric_recording_rule.readers[0]
                .output_readers
                .as_ref()
                .map(|o| o.dashboards.readers.len()),
            Some(1)
        );

        // Unauthorized caller triggers is_permission_refusal -> all readers become hidden_count
        let unauth = InteractionProps {
            tenant_id: Some(pid.to_string()),
            ..Default::default()
        };
        let hidden_res = find_metric_readers_pg(
            &pool,
            &service,
            pid,
            &unauth,
            FindMetricReadersOptions {
                keeps_references: false,
                follows_output_metrics: true,
            },
            |r| r.metric_name == "sys.cpu.util",
        )
        .await;
        assert_eq!(hidden_res.monitor.hidden_count, 1);
        assert_eq!(hidden_res.monitor.readers.len(), 0);
        Ok(())
    }
}
