//! Server-side matching for `POST /monitor/kubernetes-warning-events-monitors` and
//! `POST /monitor/host-service-monitors` (Node's `KubernetesWarningEventsMonitorsQuery`,
//! `HostServiceMonitorsQuery`, `HostServiceMonitorMatch`, and `HostServicePromQL`, #12433/#16135).

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use ou_analytics_api::promql_loki::{
    compile_label_pattern, parse_promql, to_promql_label_name, BinaryOp, LabelMatcher, MatchOp,
    PromAggOp, PromExpr, VectorSelector,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::monitor_lifecycle::{steps_of, unwrap_step_container};
use crate::state::{MonitorRecord, MonitorStatusRecord};
use crate::DomainError;

/// `ColumnLength.LongText` — longest cluster, service, or host text accepted on these routes.
pub(super) const MAX_SUBJECT_LENGTH: usize = 500;

/// `KUBERNETES_CLUSTER_NAME_LOG_ATTRIBUTE` (`AlertScopeAttributes.ts`).
const KUBERNETES_CLUSTER_NAME_LOG_ATTRIBUTE: &str = "resource.k8s.cluster.name";
/// `KubernetesEventAttribute.Type` (`KubernetesEvent.ts`).
const KUBERNETES_EVENT_TYPE_ATTRIBUTE: &str = "k8s.event.type";
/// `KubernetesEventType.Warning`.
const KUBERNETES_EVENT_TYPE_WARNING: &str = "Warning";

/// `HOST_SERVICE_HOST_NAME_ATTRIBUTE` (`HostServiceMonitors.ts`).
const HOST_SERVICE_HOST_NAME_ATTRIBUTE: &str = "resource.host.name";
/// How Windows starts a service (`auto_start`, `demand_start`), beside its state.
const WINDOWS_SERVICE_STARTUP_MODE_ATTRIBUTE: &str = "startup_mode";
/// `SYSTEMD_UNIT_ACTIVE_STATE_ATTRIBUTE` (`HostServiceMonitors.ts`).
const SYSTEMD_UNIT_ACTIVE_STATE_ATTRIBUTE: &str = "systemd.unit.active_state";
/// `SYSTEMD_UNIT_ACTIVE_STATES` (`HostServiceMonitors.ts`).
const SYSTEMD_UNIT_ACTIVE_STATES: [&str; 8] = [
    "active",
    "reloading",
    "inactive",
    "failed",
    "activating",
    "deactivating",
    "maintenance",
    "refreshing",
];

/// Maximum compiled NFA size for PromQL label regexes (guards against pathological patterns).
const MAX_PROMQL_REGEX_NFA_BYTES: usize = 2 * 1024 * 1024;

// ============================================================================
// Kubernetes Warning Events Monitors
// ============================================================================

/// Parses and validates `POST /monitor/kubernetes-warning-events-monitors` body
/// (Node's `readKubernetesWarningEventsMonitorsRequest`).
pub(super) fn parse_kubernetes_warning_events_request(
    payload: &Map<String, Value>,
) -> Result<String, DomainError> {
    let cluster_identifier = payload
        .get("clusterIdentifier")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            DomainError::BadData(
                "The request must name the cluster by the k8s.cluster.name it reports (clusterIdentifier)."
                    .to_string(),
            )
        })?;
    if cluster_identifier.chars().count() > MAX_SUBJECT_LENGTH {
        return Err(DomainError::BadData(format!(
            "The cluster identifier must be at most {MAX_SUBJECT_LENGTH} characters."
        )));
    }
    Ok(cluster_identifier.to_string())
}

fn is_kubernetes_warning_events_filter(
    attributes: Option<&Map<String, Value>>,
    cluster_identifier: &str,
) -> bool {
    let Some(attrs) = attributes else {
        return false;
    };
    if cluster_identifier.is_empty() {
        return false;
    }
    attrs
        .get(KUBERNETES_CLUSTER_NAME_LOG_ATTRIBUTE)
        .and_then(Value::as_str)
        == Some(cluster_identifier)
        && attrs
            .get(KUBERNETES_EVENT_TYPE_ATTRIBUTE)
            .and_then(Value::as_str)
            == Some(KUBERNETES_EVENT_TYPE_WARNING)
}

/// Whether `monitor` alerts on `cluster_identifier`'s Warning events
/// (Node's `isKubernetesWarningEventsMonitor`).
pub(super) fn is_kubernetes_warning_events_monitor(
    monitor: &MonitorRecord,
    cluster_identifier: &str,
) -> bool {
    if monitor.monitor_type != "Logs" || monitor.is_monitoring_off {
        return false;
    }
    steps_of(monitor.monitor_steps.as_ref()).iter().any(|step| {
        let attrs = unwrap_step_container(step)
            .and_then(|step| step.get("logMonitor"))
            .and_then(|lm| lm.get("attributes"))
            .and_then(Value::as_object);
        is_kubernetes_warning_events_filter(attrs, cluster_identifier)
    })
}

/// Filters and orders matching Logs monitors by `(name ASC, _id ASC)`.
pub(super) fn find_kubernetes_warning_events_monitors(
    monitors: Vec<MonitorRecord>,
    cluster_identifier: &str,
) -> Vec<MonitorRecord> {
    let mut matching: Vec<MonitorRecord> = monitors
        .into_iter()
        .filter(|m| is_kubernetes_warning_events_monitor(m, cluster_identifier))
        .collect();
    matching.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
    matching
}

// ============================================================================
// Host Service Monitors
// ============================================================================

/// Kind of service on a host (Node's `HostServiceKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HostServiceKind {
    WindowsService,
    SystemdUnit,
}

#[derive(Debug, Clone, Copy)]
struct HostServiceStateDefinition {
    metric_name: &'static str,
    name_attribute: &'static str,
    canonical_promql_name: &'static str,
    promql_aliases: &'static [&'static str],
}

impl HostServiceKind {
    fn state(self) -> HostServiceStateDefinition {
        match self {
            Self::WindowsService => HostServiceStateDefinition {
                metric_name: "windows.service.status",
                name_attribute: "name",
                canonical_promql_name: "windows_service_status",
                promql_aliases: &[
                    "windows.service.status",
                    "windows_service_status",
                    "windows_service_status_total",
                ],
            },
            Self::SystemdUnit => HostServiceStateDefinition {
                metric_name: "systemd.unit.state",
                name_attribute: "resource.systemd.unit.name",
                canonical_promql_name: "systemd_unit_state_ratio",
                promql_aliases: &[
                    "systemd.unit.state",
                    "systemd_unit_state",
                    "systemd_unit_state_total",
                    "systemd_unit_state_ratio",
                ],
            },
        }
    }
}

/// Validated subject from `POST /monitor/host-service-monitors` (Node's `HostServiceMonitorSubject`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HostServiceMonitorSubject {
    pub(super) kind: HostServiceKind,
    pub(super) service_name: String,
    pub(super) host_id: String,
    pub(super) host_identifier: String,
    /// How Windows starts the service, when the page knows it.
    pub(super) startup_mode: Option<String>,
}

/// Why a PromQL monitor match is uncertain (Node's `HostServiceMonitorDoubt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HostServiceMonitorDoubt {
    pub(super) uncertain_labels: Vec<String>,
}

/// One matched monitor with specificity and optional doubt (Node's `HostServiceMonitorMatch`).
#[derive(Debug, Clone)]
pub(super) struct HostServiceMonitorMatch {
    pub(super) monitor: MonitorRecord,
    pub(super) is_for_this_service: bool,
    pub(super) doubt: Option<HostServiceMonitorDoubt>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StepWatch {
    is_for_this_service: bool,
    doubt: Option<HostServiceMonitorDoubt>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FilterMatch {
    Named,
    Other,
    None,
}

fn read_text_field(payload: &Map<String, Value>, key: &str) -> Result<String, DomainError> {
    let value = payload
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::BadData(format!("The request must say {key}, as text.")))?;
    if value.chars().count() > MAX_SUBJECT_LENGTH {
        return Err(DomainError::BadData(format!(
            "{key} must be at most {MAX_SUBJECT_LENGTH} characters."
        )));
    }
    Ok(value.to_string())
}

/// Parses and validates `POST /monitor/host-service-monitors` body
/// (Node's `readHostServiceMonitorsRequest`).
pub(super) fn parse_host_service_monitors_request(
    payload: &Map<String, Value>,
) -> Result<HostServiceMonitorSubject, DomainError> {
    let kind = match payload.get("kind").and_then(Value::as_str) {
        Some("WindowsService") => HostServiceKind::WindowsService,
        Some("SystemdUnit") => HostServiceKind::SystemdUnit,
        _ => {
            return Err(DomainError::BadData(
                "The request must say which kind of service it names (kind: WindowsService or SystemdUnit)."
                    .to_string(),
            ));
        }
    };
    let service_name = read_text_field(payload, "serviceName")?;
    if service_name.is_empty() {
        return Err(DomainError::BadData(
            "The request must name the service.".to_string(),
        ));
    }
    let host_id = read_text_field(payload, "hostId")?;
    if Uuid::parse_str(&host_id).is_err() {
        return Err(DomainError::BadData(
            "The request must name the host by its id.".to_string(),
        ));
    }
    let host_identifier = read_text_field(payload, "hostIdentifier")?;
    let startup_mode = match payload.get("startupMode") {
        None | Some(Value::Null) => None,
        Some(_) => Some(read_text_field(payload, "startupMode")?),
    };
    Ok(HostServiceMonitorSubject {
        kind,
        service_name,
        host_id,
        host_identifier,
        startup_mode,
    })
}

fn canonicalize_entity_value(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

fn is_same_host_name(a: &str, b: &str) -> bool {
    let ca = canonicalize_entity_value(a);
    !ca.is_empty() && ca == canonicalize_entity_value(b)
}

fn is_same_service_name(a: &str, b: &str) -> bool {
    a == b
}

fn json_string_value(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Object(map)
            if map.get("_type").and_then(Value::as_str) == Some("ObjectID")
                && map.get("value").and_then(Value::as_str).is_some() =>
        {
            map.get("value")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        }
        other => other.to_string(),
    }
}

/// The values of a filter that holds a list, if it is one of the kind `operator`.
fn listed_values(filter: &Value, operator: &str) -> Option<Vec<String>> {
    if filter.get("_type").and_then(Value::as_str) != Some(operator) {
        return None;
    }
    let values = filter.get("value")?.as_array()?;
    Some(values.iter().map(json_string_value).collect())
}

/// Whether `glob` takes in all of `name`, as the monitor's query reads it: `*` is any text, `?` one
/// character, a backslash takes the next one as it is, and case makes no difference.
fn glob_takes_in(glob: &str, name: &str) -> bool {
    let mut pattern = "(?is)".to_string();
    let mut characters = glob.chars();
    while let Some(character) = characters.next() {
        let literal = match character {
            '*' => {
                pattern.push_str(".*");
                continue;
            }
            '?' => {
                pattern.push('.');
                continue;
            }
            '\\' => characters.next().unwrap_or(character),
            _ => character,
        };
        let _ = write!(pattern, "\\x{{{:x}}}", u32::from(literal));
    }
    compile_label_pattern(&pattern, MAX_PROMQL_REGEX_NFA_BYTES)
        .is_some_and(|whole_name| whole_name.is_match(name))
}

fn match_filter(
    value: Option<&Value>,
    name: &str,
    is_same_name: fn(&str, &str) -> bool,
) -> FilterMatch {
    let Some(val) = value else {
        return FilterMatch::None;
    };
    if val.is_null() || val.as_str() == Some("") {
        return FilterMatch::None;
    }
    // One that leaves names out reads every other, and names none of them.
    if let Some(left_out) = listed_values(val, "NotWildcard") {
        return if left_out.iter().any(|glob| glob_takes_in(glob, name)) {
            FilterMatch::Other
        } else {
            FilterMatch::None
        };
    }
    let is_named = match val.as_str() {
        Some(one) => is_same_name(one, name),
        None => listed_values(val, "Includes")
            .is_some_and(|values| values.iter().any(|one| is_same_name(one, name))),
    };
    if is_named {
        FilterMatch::Named
    } else {
        FilterMatch::Other
    }
}

fn is_host_monitor_of_host(
    host_monitor: &Map<String, Value>,
    subject: &HostServiceMonitorSubject,
) -> bool {
    let resource_id = host_monitor
        .get("resourceId")
        .map(json_string_value)
        .unwrap_or_default();
    let trimmed_id = resource_id.trim();
    if !trimmed_id.is_empty() {
        return trimmed_id.eq_ignore_ascii_case(subject.host_id.trim());
    }
    let host_identifier = host_monitor
        .get("hostIdentifier")
        .and_then(Value::as_str)
        .unwrap_or_default();
    is_same_host_name(host_identifier, &subject.host_identifier)
}

fn reads_service_state(
    query_config: &Value,
    state: HostServiceStateDefinition,
    subject: &HostServiceMonitorSubject,
    is_host_in_query: bool,
) -> Option<StepWatch> {
    let filter_data = query_config
        .get("metricQueryData")
        .and_then(|v| v.get("filterData"))
        .and_then(Value::as_object);
    let metric_name = filter_data
        .and_then(|f| f.get("metricName"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if metric_name != state.metric_name {
        return None;
    }
    let empty_attrs = Map::new();
    let attributes = filter_data
        .and_then(|f| f.get("attributes"))
        .and_then(Value::as_object)
        .unwrap_or(&empty_attrs);

    if is_host_in_query
        && match_filter(
            attributes.get(HOST_SERVICE_HOST_NAME_ATTRIBUTE),
            &subject.host_identifier,
            is_same_host_name,
        ) == FilterMatch::Other
    {
        return None;
    }

    // A query of the services started one way does not read one that is started another.
    if subject.startup_mode.as_deref().is_some_and(|startup_mode| {
        match_filter(
            attributes.get(WINDOWS_SERVICE_STARTUP_MODE_ATTRIBUTE),
            startup_mode,
            is_same_service_name,
        ) == FilterMatch::Other
    }) {
        return None;
    }

    match match_filter(
        attributes.get(state.name_attribute),
        &subject.service_name,
        is_same_service_name,
    ) {
        FilterMatch::Other => None,
        FilterMatch::Named => Some(StepWatch {
            is_for_this_service: true,
            doubt: None,
        }),
        FilterMatch::None => Some(StepWatch {
            is_for_this_service: false,
            doubt: None,
        }),
    }
}

fn is_better_watch(candidate: &StepWatch, current: Option<&StepWatch>) -> bool {
    let Some(cur) = current else {
        return true;
    };
    if candidate.doubt.is_some() != cur.doubt.is_some() {
        return candidate.doubt.is_none();
    }
    candidate.is_for_this_service && !cur.is_for_this_service
}

// ============================================================================
// HostServicePromQL — PromQL Expression Analysis (#10452)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelectorPart {
    Result,
    Subset,
    Keeps,
    LeavesOut,
}

struct PlacedSelector<'a> {
    selector: &'a VectorSelector,
    part: SelectorPart,
}

fn place_selectors<'a>(
    expr: &'a PromExpr,
    part: SelectorPart,
    placed: &mut Vec<PlacedSelector<'a>>,
) {
    match expr {
        PromExpr::VectorSelector(selector) => placed.push(PlacedSelector { selector, part }),
        PromExpr::MatrixSelector { selector, .. } => {
            placed.push(PlacedSelector { selector, part });
        }
        PromExpr::Subquery { expr, .. } | PromExpr::UnaryNeg(expr) => {
            place_selectors(expr, part, placed);
        }
        PromExpr::Call { args, .. } => {
            for arg in args {
                place_selectors(arg, part, placed);
            }
        }
        PromExpr::Aggregation { op, expr, .. } => {
            let next_part = if matches!(op, PromAggOp::Topk | PromAggOp::Bottomk)
                && part == SelectorPart::Result
            {
                SelectorPart::Subset
            } else {
                part
            };
            place_selectors(expr, next_part, placed);
        }
        PromExpr::Binary { op, lhs, rhs, .. } => {
            place_selectors(lhs, part, placed);
            let rhs_part = match op {
                BinaryOp::And => SelectorPart::Keeps,
                BinaryOp::Unless => SelectorPart::LeavesOut,
                _ => part,
            };
            place_selectors(rhs, rhs_part, placed);
        }
        PromExpr::Number(_) | PromExpr::String(_) => {}
    }
}

struct SelectorReading {
    is_for_this_service: bool,
    uncertain_labels: Vec<String>,
}

struct ServiceSeries {
    state: HostServiceStateDefinition,
    service_name: String,
    service_label: String,
    label_sets: Vec<HashMap<String, String>>,
    known_labels: HashSet<String>,
}

impl ServiceSeries {
    fn new(subject: &HostServiceMonitorSubject) -> Self {
        let state = subject.kind.state();
        let service_label = to_promql_label_name(state.name_attribute);
        let host_label = to_promql_label_name(HOST_SERVICE_HOST_NAME_ATTRIBUTE);
        let canonical_host = canonicalize_entity_value(&subject.host_identifier);

        let mut base = HashMap::new();
        base.insert(
            "__name__".to_string(),
            state.canonical_promql_name.to_string(),
        );
        if !subject.service_name.is_empty() {
            base.insert(service_label.clone(), subject.service_name.clone());
        }
        if !canonical_host.is_empty() {
            base.insert(host_label, canonical_host);
        }

        let label_sets: Vec<HashMap<String, String>> = match subject.kind {
            HostServiceKind::SystemdUnit => {
                let state_label = to_promql_label_name(SYSTEMD_UNIT_ACTIVE_STATE_ATTRIBUTE);
                SYSTEMD_UNIT_ACTIVE_STATES
                    .iter()
                    .map(|active_state| {
                        let mut set = base.clone();
                        set.insert(state_label.clone(), (*active_state).to_string());
                        set
                    })
                    .collect()
            }
            HostServiceKind::WindowsService => vec![base],
        };

        let known_labels: HashSet<String> = label_sets
            .iter()
            .flat_map(|set| set.keys().cloned())
            .collect();

        Self {
            state,
            service_name: subject.service_name.clone(),
            service_label,
            label_sets,
            known_labels,
        }
    }

    fn is_named_by(&self, name: &str) -> bool {
        let lower = name.to_ascii_lowercase();
        self.state.promql_aliases.contains(&lower.as_str())
    }

    fn read(&self, selector: &VectorSelector) -> Option<SelectorReading> {
        if let Some(name) = selector.metric_name.as_deref() {
            if !self.is_named_by(name) {
                return None;
            }
        }

        let mut known: Vec<&LabelMatcher> = Vec::new();
        let mut uncertain_labels: Vec<String> = Vec::new();

        for matcher in &selector.matchers {
            if selector.metric_name.is_some()
                && matcher.name == "__name__"
                && matcher.op == MatchOp::Eq
                && Some(matcher.value.as_str()) == selector.metric_name.as_deref()
            {
                continue;
            }
            if self.known_labels.contains(&matcher.name) {
                known.push(matcher);
            } else if !uncertain_labels.contains(&matcher.name) {
                uncertain_labels.push(matcher.name.clone());
            }
        }

        let mut takes_in = false;
        for labels in &self.label_sets {
            match matches_promql_matchers(labels, &known) {
                Ok(true) => {
                    takes_in = true;
                    break;
                }
                Ok(false) => {}
                Err(()) => return None,
            }
        }
        if !takes_in {
            return None;
        }

        let is_for_this_service = known.iter().any(|matcher| {
            matcher.name == self.service_label
                && matcher.op == MatchOp::Eq
                && matcher.value == self.service_name
        });

        Some(SelectorReading {
            is_for_this_service,
            uncertain_labels,
        })
    }

    fn reads_state_metric(&self, selector: &VectorSelector) -> bool {
        if let Some(name) = selector.metric_name.as_deref() {
            return self.is_named_by(name);
        }
        let name_matchers: Vec<&LabelMatcher> = selector
            .matchers
            .iter()
            .filter(|m| m.name == "__name__")
            .collect();
        let Some(first) = self.label_sets.first() else {
            return false;
        };
        matches_promql_matchers(first, &name_matchers).unwrap_or(false)
    }
}

fn matches_promql_matchers(
    labels: &HashMap<String, String>,
    matchers: &[&LabelMatcher],
) -> Result<bool, ()> {
    for matcher in matchers {
        let actual = labels
            .get(&matcher.name)
            .map(String::as_str)
            .unwrap_or_default();
        let matched = match matcher.op {
            MatchOp::Eq => actual == matcher.value,
            MatchOp::Neq => actual != matcher.value,
            MatchOp::RegexEq | MatchOp::RegexNeq => {
                let regex = compile_label_pattern(&matcher.value, MAX_PROMQL_REGEX_NFA_BYTES);
                let hit = regex.ok_or(())?.is_match(actual);
                if matcher.op == MatchOp::RegexEq {
                    hit
                } else {
                    !hit
                }
            }
        };
        if !matched {
            return Ok(false);
        }
    }
    Ok(true)
}

fn read_host_service_promql_watch(
    expression: &str,
    subject: &HostServiceMonitorSubject,
) -> Option<StepWatch> {
    let trimmed = expression.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = parse_promql(trimmed).ok()?;
    let series = ServiceSeries::new(subject);
    let mut placed = Vec::new();
    place_selectors(&parsed, SelectorPart::Result, &mut placed);

    let may_be_left_out = placed.iter().any(|entry| {
        if !matches!(entry.part, SelectorPart::LeavesOut | SelectorPart::Keeps) {
            return false;
        }
        if !series.reads_state_metric(entry.selector) {
            return false;
        }
        let reading = series.read(entry.selector);
        match entry.part {
            SelectorPart::LeavesOut => reading.is_some(),
            SelectorPart::Keeps => {
                reading.is_none() || reading.is_some_and(|r| !r.uncertain_labels.is_empty())
            }
            _ => false,
        }
    });

    let mut best: Option<StepWatch> = None;
    for entry in &placed {
        if !matches!(entry.part, SelectorPart::Result | SelectorPart::Subset) {
            continue;
        }
        let Some(reading) = series.read(entry.selector) else {
            continue;
        };
        let is_certain = reading.uncertain_labels.is_empty()
            && entry.part == SelectorPart::Result
            && !may_be_left_out;
        let candidate = StepWatch {
            is_for_this_service: reading.is_for_this_service,
            doubt: (!is_certain).then_some(HostServiceMonitorDoubt {
                uncertain_labels: reading.uncertain_labels,
            }),
        };
        if is_better_watch(&candidate, best.as_ref()) {
            best = Some(candidate);
        }
    }
    best
}

fn step_watches_service(step: &Value, subject: &HostServiceMonitorSubject) -> Option<StepWatch> {
    let data = unwrap_step_container(step)?;
    let state = subject.kind.state();

    let (query_configs, is_host_in_query) =
        if let Some(host_monitor) = data.get("hostMonitor").and_then(Value::as_object) {
            if !is_host_monitor_of_host(host_monitor, subject) {
                return None;
            }
            let configs = host_monitor
                .get("metricViewConfig")
                .and_then(|v| v.get("queryConfigs"))
                .and_then(Value::as_array);
            (configs, false)
        } else {
            let metric_monitor = data.get("metricMonitor").and_then(Value::as_object)?;
            if metric_monitor.get("queryLanguage").and_then(Value::as_str) == Some("PromQL") {
                let expr = metric_monitor
                    .get("promQLQuery")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                return read_host_service_promql_watch(expr, subject);
            }
            let configs = metric_monitor
                .get("metricViewConfig")
                .and_then(|v| v.get("queryConfigs"))
                .and_then(Value::as_array);
            (configs, true)
        };

    let mut found: Option<StepWatch> = None;
    for query_config in query_configs.into_iter().flatten() {
        if let Some(reads) = reads_service_state(query_config, state, subject, is_host_in_query) {
            if is_better_watch(&reads, found.as_ref()) {
                found = Some(reads);
            }
        }
    }
    found
}

/// Evaluates `Host` and `Metrics` monitors (non-archived) against `subject`, sorted by
/// `(name ASC, _id ASC)` (Node's `HostServiceMonitorsQuery` + `findMonitorsWatchingHostService`).
pub(super) fn find_monitors_watching_host_service(
    monitors: Vec<MonitorRecord>,
    subject: &HostServiceMonitorSubject,
) -> Vec<HostServiceMonitorMatch> {
    let mut candidates: Vec<MonitorRecord> = monitors
        .into_iter()
        .filter(|m| !m.is_archived && matches!(m.monitor_type.as_str(), "Host" | "Metrics"))
        .collect();
    candidates.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));

    let mut matches = Vec::new();
    for monitor in candidates {
        let mut found: Option<StepWatch> = None;
        for step in steps_of(monitor.monitor_steps.as_ref()) {
            if let Some(watch) = step_watches_service(step, subject) {
                if is_better_watch(&watch, found.as_ref()) {
                    found = Some(watch);
                }
            }
        }
        if let Some(watch) = found {
            matches.push(HostServiceMonitorMatch {
                monitor,
                is_for_this_service: watch.is_for_this_service,
                doubt: watch.doubt,
            });
        }
    }
    matches
}

/// Serializes one `HostServiceMonitorMatch` to Node's `HostServiceMonitorMatchJSON`
/// (monitor without `monitorSteps`, plus `isForThisService` and optional `doubt`).
pub(super) fn serialize_host_service_monitor_match(
    entry: &HostServiceMonitorMatch,
    statuses_by_id: &HashMap<String, &MonitorStatusRecord>,
) -> Value {
    let m = &entry.monitor;
    let mut monitor_json = Map::new();
    monitor_json.insert("_id".to_string(), json!(m.id));
    monitor_json.insert("name".to_string(), json!(m.name));
    monitor_json.insert("monitorType".to_string(), json!(m.monitor_type));
    monitor_json.insert("isArchived".to_string(), json!(m.is_archived));
    monitor_json.insert(
        "disableActiveMonitoring".to_string(),
        json!(m.is_monitoring_off),
    );
    monitor_json.insert(
        "disableActiveMonitoringBecauseOfManualIncident".to_string(),
        json!(m.is_disabled_by_manual_incident),
    );
    monitor_json.insert(
        "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent".to_string(),
        json!(m.is_disabled_by_scheduled_maintenance),
    );
    if !m.current_monitor_status_id.is_empty() {
        if let Some(status) = statuses_by_id.get(&m.current_monitor_status_id.to_ascii_lowercase())
        {
            monitor_json.insert(
                "currentMonitorStatus".to_string(),
                json!({
                    "_id": status.id,
                    "name": status.name,
                    "color": { "_type": "Color", "value": status.color },
                }),
            );
        }
    }

    let mut out = Map::new();
    out.insert("monitor".to_string(), Value::Object(monitor_json));
    out.insert(
        "isForThisService".to_string(),
        json!(entry.is_for_this_service),
    );
    if let Some(doubt) = &entry.doubt {
        out.insert(
            "doubt".to_string(),
            json!({ "uncertainLabels": doubt.uncertain_labels }),
        );
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The steps of a monitor with this one, as the column holds them.
    fn stored_steps(step: Value) -> Option<Value> {
        Some(json!({
            "_type": "MonitorSteps",
            "value": { "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": step }] },
        }))
    }

    fn subject_windows() -> HostServiceMonitorSubject {
        HostServiceMonitorSubject {
            kind: HostServiceKind::WindowsService,
            service_name: "Spooler".to_string(),
            host_id: "12433000-0000-4000-8000-0000000000a1".to_string(),
            host_identifier: "Web-01".to_string(),
            startup_mode: None,
        }
    }

    fn subject_systemd() -> HostServiceMonitorSubject {
        HostServiceMonitorSubject {
            kind: HostServiceKind::SystemdUnit,
            service_name: "nginx.service".to_string(),
            host_id: "12433000-0000-4000-8000-0000000000a2".to_string(),
            host_identifier: "app-01".to_string(),
            startup_mode: None,
        }
    }

    #[test]
    fn k8s_warning_events_matching_checks_type_disabled_and_attributes() {
        let mut logs_match = MonitorRecord {
            id: "00000000-0000-4000-8000-000000000002".to_string(),
            name: "B warnings".to_string(),
            monitor_type: "Logs".to_string(),
            monitor_steps: stored_steps(json!({
                "logMonitor": {
                    "attributes": {
                        "resource.k8s.cluster.name": "prod-eu",
                        "k8s.event.type": "Warning",
                        "k8s.event.reason": "OOMKilling"
                    }
                }
            })),
            ..MonitorRecord::default()
        };
        let mut archived_match = logs_match.clone();
        archived_match.id = "00000000-0000-4000-8000-000000000001".to_string();
        archived_match.name = "A archived warnings".to_string();
        archived_match.is_archived = true;

        let mut disabled = logs_match.clone();
        disabled.is_monitoring_off = true;

        let mut wrong_cluster = logs_match.clone();
        wrong_cluster.monitor_steps = stored_steps(json!({
            "logMonitor": {
                "attributes": {
                    "resource.k8s.cluster.name": "staging",
                    "k8s.event.type": "Warning"
                }
            }
        }));

        let mut normal_event = logs_match.clone();
        normal_event.monitor_steps = stored_steps(json!({
            "logMonitor": {
                "attributes": {
                    "resource.k8s.cluster.name": "prod-eu",
                    "k8s.event.type": "Normal"
                }
            }
        }));

        logs_match.name = "B warnings".to_string();
        let found = find_kubernetes_warning_events_monitors(
            vec![
                logs_match,
                disabled,
                wrong_cluster,
                normal_event,
                archived_match,
            ],
            "prod-eu",
        );
        let names: Vec<&str> = found.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, vec!["A archived warnings", "B warnings"]);
    }

    #[test]
    fn host_service_promql_handles_exact_quoted_systemd_ratio_and_doubt() {
        let win = subject_windows();
        let exact = read_host_service_promql_watch(
            r#"windows_service_status{name="Spooler", resource_host_name="web-01"} != 4"#,
            &win,
        );
        assert_eq!(
            exact,
            Some(StepWatch {
                is_for_this_service: true,
                doubt: None,
            })
        );

        let quoted = read_host_service_promql_watch(
            r#"{"windows.service.status", name="Spooler"} != 4"#,
            &win,
        );
        assert_eq!(
            quoted,
            Some(StepWatch {
                is_for_this_service: true,
                doubt: None,
            })
        );

        let uncertain = read_host_service_promql_watch(
            r#"windows_service_status{name="Spooler", startup_mode="auto"} != 4"#,
            &win,
        );
        assert_eq!(
            uncertain,
            Some(StepWatch {
                is_for_this_service: true,
                doubt: Some(HostServiceMonitorDoubt {
                    uncertain_labels: vec!["startup_mode".to_string()],
                }),
            })
        );

        let topk_doubt = read_host_service_promql_watch(
            r#"topk(5, windows_service_status{name="Spooler"})"#,
            &win,
        );
        assert_eq!(
            topk_doubt,
            Some(StepWatch {
                is_for_this_service: true,
                doubt: Some(HostServiceMonitorDoubt {
                    uncertain_labels: Vec::new(),
                }),
            })
        );

        let over_a_subquery = read_host_service_promql_watch(
            r#"max_over_time((windows_service_status{name="Spooler"} != bool 4)[10m:1m]) == 1"#,
            &win,
        );
        assert_eq!(
            over_a_subquery,
            Some(StepWatch {
                is_for_this_service: true,
                doubt: None,
            })
        );

        let other_service =
            read_host_service_promql_watch(r#"windows_service_status{name="W32Time"} != 4"#, &win);
        assert_eq!(other_service, None);

        let sys = subject_systemd();
        let sys_match = read_host_service_promql_watch(
            r#"systemd_unit_state_ratio{resource_systemd_unit_name="nginx.service", systemd_unit_active_state="active"} == 0"#,
            &sys,
        );
        assert_eq!(
            sys_match,
            Some(StepWatch {
                is_for_this_service: true,
                doubt: None,
            })
        );

        let all_units = read_host_service_promql_watch(
            r#"systemd_unit_state{systemd_unit_active_state="failed"} == 1"#,
            &sys,
        );
        assert_eq!(
            all_units,
            Some(StepWatch {
                is_for_this_service: false,
                doubt: None,
            })
        );

        // The dash is one, as in Prometheus.
        let by_pattern = read_host_service_promql_watch(
            r#"systemd_unit_state{resource_systemd_unit_name=~"[\\w-.]+[.]service"} == 1"#,
            &sys,
        );
        assert_eq!(by_pattern, all_units);
    }

    #[test]
    fn host_service_builder_matches_host_id_name_includes_and_excludes_archived() {
        let win = subject_windows();
        let host_by_id = MonitorRecord {
            id: "00000000-0000-4000-8000-000000000001".to_string(),
            name: "Host Spooler".to_string(),
            monitor_type: "Host".to_string(),
            monitor_steps: stored_steps(json!({
                "hostMonitor": {
                    "resourceId": win.host_id,
                    "metricViewConfig": {
                        "queryConfigs": [{
                            "metricQueryData": {
                                "filterData": {
                                    "metricName": "windows.service.status",
                                    "attributes": { "name": "Spooler" }
                                }
                            }
                        }]
                    }
                }
            })),
            ..MonitorRecord::default()
        };
        let metrics_includes = MonitorRecord {
            id: "00000000-0000-4000-8000-000000000002".to_string(),
            name: "Fleet services".to_string(),
            monitor_type: "Metrics".to_string(),
            monitor_steps: stored_steps(json!({
                "metricMonitor": {
                    "metricViewConfig": {
                        "queryConfigs": [{
                            "metricQueryData": {
                                "filterData": {
                                    "metricName": "windows.service.status",
                                    "attributes": {
                                        "resource.host.name": { "_type": "Includes", "value": ["WEB-01", "web-02"] }
                                    }
                                }
                            }
                        }]
                    }
                }
            })),
            ..MonitorRecord::default()
        };
        let mut archived = host_by_id.clone();
        archived.id = "00000000-0000-4000-8000-000000000003".to_string();
        archived.is_archived = true;

        let found =
            find_monitors_watching_host_service(vec![host_by_id, metrics_includes, archived], &win);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].monitor.name, "Fleet services");
        assert!(!found[0].is_for_this_service);
        assert_eq!(found[1].monitor.name, "Host Spooler");
        assert!(found[1].is_for_this_service);
    }

    /// Whether a monitor of the host whose query has these `attributes` is listed on the page of
    /// a service that Windows starts by `startup_mode`, and whether it names the service.
    fn named_when_listed(
        attributes: &Value,
        service: &str,
        startup_mode: Option<&str>,
    ) -> Option<bool> {
        let subject = HostServiceMonitorSubject {
            service_name: service.to_string(),
            startup_mode: startup_mode.map(str::to_string),
            ..subject_windows()
        };
        let monitor = MonitorRecord {
            monitor_type: "Host".to_string(),
            monitor_steps: stored_steps(json!({
                "hostMonitor": {
                    "resourceId": subject.host_id,
                    "metricViewConfig": {
                        "queryConfigs": [{
                            "metricQueryData": {
                                "filterData": {
                                    "metricName": "windows.service.status",
                                    "attributes": attributes
                                }
                            }
                        }]
                    }
                }
            })),
            ..MonitorRecord::default()
        };
        let found = find_monitors_watching_host_service(vec![monitor], &subject);
        found.first().map(|entry| entry.is_for_this_service)
    }

    #[test]
    fn a_monitor_of_every_service_but_some_is_listed_for_the_others() {
        let left_out = json!({
            "name": {
                "_type": "NotWildcard",
                "value": ["edgeupdate", "CDPUserSvc_*", "clr_v4.0*", "a?c", r"50\*", "MSSQL$*", ""]
            }
        });
        for (service, listed) in [
            ("Spooler", true),
            // The query reads a glob in any case, and as a whole.
            ("edgeupdate", false),
            ("EdgeUpdate", false),
            ("edgeupdatem", true),
            ("myedgeupdate", true),
            ("CDPUserSvc_3f2a1", false),
            ("CDPUserSvc_", false),
            ("CDPUserSvc", true),
            // What means something else in another kind of pattern is only itself here.
            ("clr_v4.0_64", false),
            ("clr_v4x0_64", true),
            ("MSSQL$SQLEXPRESS", false),
            ("abc", false),
            ("a\u{e9}c", false),
            ("ac", true),
            ("50*", false),
            ("50x", true),
        ] {
            let expected = listed.then_some(false);
            assert_eq!(
                named_when_listed(&left_out, service, None),
                expected,
                "{service}"
            );
        }
        for nothing_left_out in [json!([]), json!(["\\"])] {
            let filter = json!({ "name": { "_type": "NotWildcard", "value": nothing_left_out } });
            assert_eq!(named_when_listed(&filter, "Spooler", None), Some(false));
        }
    }

    #[test]
    fn a_monitor_of_automatic_services_is_listed_only_for_one() {
        let automatic = json!({ "startup_mode": "auto_start" });
        let either = json!({
            "startup_mode": { "_type": "Includes", "value": ["auto_start", "demand_start"] }
        });
        let both = json!({ "startup_mode": "auto_start", "name": "Spooler" });
        let named = json!({ "name": "Spooler" });
        for (attributes, startup_mode, expected) in [
            (&automatic, Some("auto_start"), Some(false)),
            (&automatic, Some("demand_start"), None),
            (&automatic, Some("disabled"), None),
            // The page knows no mode while it has no metrics: then the filter says nothing.
            (&automatic, None, Some(false)),
            (&either, Some("demand_start"), Some(false)),
            (&either, Some("disabled"), None),
            (&both, Some("auto_start"), Some(true)),
            (&both, Some("demand_start"), None),
            (&named, Some("demand_start"), Some(true)),
        ] {
            assert_eq!(
                named_when_listed(attributes, "Spooler", startup_mode),
                expected,
                "{attributes} {startup_mode:?}"
            );
        }
    }

    #[test]
    fn a_question_says_how_a_service_starts_or_leaves_it_out() {
        let asked = |startup_mode: Option<Value>| {
            let mut question = json!({
                "kind": "WindowsService",
                "serviceName": "Spooler",
                "hostId": "12433000-0000-4000-8000-0000000000a1",
                "hostIdentifier": "Web-01",
            });
            if let Some(mode) = startup_mode {
                question["startupMode"] = mode;
            }
            let question = question.as_object().cloned().unwrap_or_default();
            parse_host_service_monitors_request(&question).ok()
        };
        for left_out in [None, Some(Value::Null)] {
            assert_eq!(asked(left_out), Some(subject_windows()));
        }
        assert_eq!(
            asked(Some(json!("auto_start"))),
            Some(HostServiceMonitorSubject {
                startup_mode: Some("auto_start".to_string()),
                ..subject_windows()
            })
        );
        for refused in [json!(2), json!(["auto_start"]), json!("a".repeat(501))] {
            assert_eq!(asked(Some(refused)), None);
        }
    }

    #[test]
    fn json_string_value_reads_state_metric_and_promql_watch_branches() {
        assert_eq!(json_string_value(&json!("abc")), "abc");
        assert_eq!(json_string_value(&Value::Null), "");
        assert_eq!(json_string_value(&json!(true)), "true");
        assert_eq!(json_string_value(&json!(42)), "42");
        assert_eq!(
            json_string_value(&json!({ "_type": "ObjectID", "value": "oid-1" })),
            "oid-1"
        );
        assert_eq!(json_string_value(&json!([1, 2])), "[1,2]");

        let subject = subject_systemd();
        let series = ServiceSeries::new(&subject);
        let named_sel = VectorSelector {
            metric_name: Some(series.state.metric_name.to_string()),
            matchers: Vec::new(),
            offset_ms: 0,
        };
        assert!(series.reads_state_metric(&named_sel));
        let matcher_sel = VectorSelector {
            metric_name: None,
            matchers: vec![LabelMatcher {
                name: "__name__".to_string(),
                op: MatchOp::RegexEq,
                value: format!("^{}$", series.state.canonical_promql_name),
            }],
            offset_ms: 0,
        };
        assert!(series.reads_state_metric(&matcher_sel));

        assert!(read_host_service_promql_watch("   ", &subject).is_none());
        assert!(read_host_service_promql_watch("not valid (((", &subject).is_none());
        let expr = format!(
            r#"{}{{unit="nginx.service",host_name="app-01"}} unless {}{{state="active"}}"#,
            series.state.metric_name, series.state.metric_name
        );
        assert!(read_host_service_promql_watch(&expr, &subject).is_some());
    }
}
