//! `set_up_slo` (Node's `SetUpSloTool`, #11669): a Service Level Objective from one sentence -
//! Monitor Uptime of named monitors, or Request Success or Request Latency of named services -
//! with a target and a rolling window, shown on a card in every mode and made as the person
//! once they approve it.

use async_trait::async_trait;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::DbError;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::cards::{ActionCard, LinePart};
use super::monitor::SET_UP_MONITOR;
use super::monitor_records::parse_website_address;
use super::reads::{create_with_free_name, read_as_person, row_id, LIMIT_PER_PROJECT};
use super::website::SET_UP_WEBSITE_MONITORING;
use super::words::{json_text, list, number, percent, text, CardWords, Sentence};
use super::{
    arg_optional_number, arg_string, create_permissions, ActionFailure, ActionResult, PlannedCall,
    Prepared, SetupAction, SetupActionContext, SetupRefusal,
};

/// The tool's name.
pub const SET_UP_SLO: &str = "set_up_slo";

/// Where it runs in a plan (`SETUP_PLAN_ORDER.slo`): after the monitors it measures.
const PLAN_ORDER: u32 = 28;

/// What it measures, as the model names it (`SETUP_SLO_SLI_TYPES`).
const SLI_TYPES: [&str; 3] = ["monitor_uptime", "request_success", "request_latency"];

/// The target when nobody said (`DEFAULT_SLO_TARGET_PERCENTAGE`).
const DEFAULT_TARGET_PERCENTAGE: f64 = 99.9;
/// The highest target `ServiceLevelObjective` accepts (`validate_slo_target_percentage`).
const MAX_TARGET_PERCENTAGE: f64 = 99.999;
/// The longest `ServiceLevelObjective.name` (`varchar(100)`).
const MAX_SLO_NAME_LENGTH: usize = 100;
/// The longest `ServiceLevelObjective.description` (`varchar(500)`).
const MAX_SLO_DESCRIPTION_LENGTH: usize = 500;
/// The window when nobody said, in days (`DEFAULT_SLO_WINDOW_DAYS`).
const DEFAULT_WINDOW_DAYS: f64 = 30.0;
/// The shortest window, in days (`MIN_SLO_WINDOW_DAYS`).
const MIN_WINDOW_DAYS: f64 = 1.0;
/// The longest window, in days (`MAX_SLO_WINDOW_DAYS`).
const MAX_WINDOW_DAYS: f64 = 365.0;
/// The longest latency threshold, in milliseconds (`SLO_MAX_LATENCY_THRESHOLD_IN_MILLISECONDS`).
const MAX_LATENCY_THRESHOLD_MS: f64 = 3_600_000.0;
/// The most names a list of a call is read with (`MAX_SETUP_NAMES`).
const MAX_SETUP_NAMES: usize = 25;

/// What the model is told it does.
const DESCRIPTION: &str = "Create a Service Level Objective (SLO) with a target percentage and rolling compliance window, measuring either Monitor Uptime (monitors), Request Success (services), or Request Latency (services + latencyThresholdMs). Always shows an approval card in every permission mode.";

/// The card's title (`AI_ACTION_TITLES.setUpSlo`).
const TITLE: &str = "Create SLO {{name}}";
/// The card's title before the call names one (`AI_ACTION_TITLES.setUpSloUnnamed`).
const TITLE_UNNAMED: &str = "Create an SLO";
/// `AI_ACTION_LINES.sloTargetAndWindow`.
const SLO_TARGET_AND_WINDOW: &str = "Target: {{target}} over a rolling {{days}}-day window.";
/// `AI_ACTION_LINES.sloMeasuresMonitors`.
const SLO_MEASURES_MONITORS: &str = "Measures uptime of {{monitors}}.";
/// `AI_ACTION_LINES.sloMeasuresServices`.
const SLO_MEASURES_SERVICES: &str = "Measures requests for {{services}}.";
/// `AI_ACTION_LINES.sloLatencyThreshold`.
const SLO_LATENCY_THRESHOLD: &str = "Requests within {{ms}} ms count as good.";
/// A name in a card's list (`AI_ACTION_NAME`).
const NAME: &str = "{{name}}";
/// The chip under the answer (`AI_TOOL_CITATIONS.setUpSlo`).
const SET_UP_SLO_CITATION: &str = "Created SLO \"{{name}}\"";

/// What an SLO measures (`SliType`), as its row keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SliType {
    /// The share of time its monitors are up.
    MonitorUptime,
    /// The share of its services' requests that did not fail.
    RequestSuccess,
    /// The share of its services' requests served within a threshold.
    RequestLatency,
}

impl SliType {
    /// As the SLO's row keeps it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MonitorUptime => "Monitor Uptime",
            Self::RequestSuccess => "Request Success",
            Self::RequestLatency => "Request Latency",
        }
    }

    /// The end of a name made for an SLO of it.
    fn default_suffix(self) -> &'static str {
        match self {
            Self::MonitorUptime => "Availability SLO",
            Self::RequestLatency => "Latency SLO",
            Self::RequestSuccess => "Success Rate SLO",
        }
    }
}

/// The names a call hands a list (`readNames`): trimmed, each once without case, at most
/// `MAX_SETUP_NAMES`.
pub fn read_names(args: &Map<String, Value>, key: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let Some(values) = args.get(key).and_then(Value::as_array) else {
        return names;
    };
    for value in values {
        let Some(name) = value
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        else {
            continue;
        };
        if names
            .iter()
            .any(|seen| seen.to_lowercase() == name.to_lowercase())
        {
            continue;
        }
        names.push(name.to_string());
        if names.len() >= MAX_SETUP_NAMES {
            break;
        }
    }
    names
}

/// What a call measures (`resolveSliType`): the type it names, else one worked out from what
/// it names - a latency threshold, services, or monitors; `None` for a type it names wrongly.
fn resolve_sli_type(args: &Map<String, Value>) -> Option<SliType> {
    let word = arg_string(args, "sliType")
        .unwrap_or_default()
        .to_lowercase();
    match word.as_str() {
        "monitor_uptime" | "monitor uptime" => return Some(SliType::MonitorUptime),
        "request_success" | "request success" => return Some(SliType::RequestSuccess),
        "request_latency" | "request latency" => return Some(SliType::RequestLatency),
        "" => {}
        _ => return None,
    }
    if arg_optional_number(args, "latencyThresholdMs").is_some() {
        return Some(SliType::RequestLatency);
    }
    if !read_names(args, "services").is_empty() {
        return Some(SliType::RequestSuccess);
    }
    Some(SliType::MonitorUptime)
}

/// The monitors the same plan sets up, by the names they will have
/// (`getPlannedMonitorNamesInSamePlan`).
fn monitor_names_set_up_in_plan(planned: &[PlannedCall]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for call in planned {
        let name = if call.name == SET_UP_WEBSITE_MONITORING {
            parse_website_address(arg_string(&call.arguments, "address").unwrap_or_default())
                .map(|address| address.monitor_name)
        } else if call.name == SET_UP_MONITOR {
            arg_string(&call.arguments, "name")
                .or_else(|| arg_string(&call.arguments, "address"))
                .map(str::to_string)
        } else {
            None
        };
        if let Some(name) = name.filter(|name| !names.contains(name)) {
            names.push(name);
        }
    }
    names
}

/// A record a call names, found (`ResolvedRecordRef`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordRef {
    /// Its id.
    pub id: Uuid,
    /// Its name.
    pub name: String,
}

/// The project's records of `table` with any of these names, without case, read as the person,
/// by name; the first of a name stands.
async fn read_by_names(
    ctx: &SetupActionContext,
    table: &str,
    names: &[String],
) -> Result<Vec<(String, RecordRef)>, DbError> {
    let mut by_name: Vec<(String, RecordRef)> = Vec::new();
    let wanted: Vec<String> = names
        .iter()
        .map(|name| name.trim().to_lowercase())
        .collect();
    // One read per name: the service matches a name by its text, and keeps none it may not read.
    for name in names {
        let mut query = Map::new();
        query.insert(
            "name".to_string(),
            json!({ "_type": "Search", "value": name.trim() }),
        );
        let rows = read_as_person(
            ctx,
            table,
            query,
            &["_id", "name"],
            Some(("name", "ASC")),
            LIMIT_PER_PROJECT,
        )
        .await?;
        for row in rows {
            let Some(found_name) = row.get("name").and_then(Value::as_str) else {
                continue;
            };
            let key = found_name.trim().to_lowercase();
            if !wanted.contains(&found_name.to_lowercase()) || key.is_empty() {
                continue;
            }
            let Some(id) = row_id(&row, "_id") else {
                continue;
            };
            if !by_name.iter().any(|(seen, _)| *seen == key) {
                by_name.push((
                    key,
                    RecordRef {
                        id,
                        name: found_name.to_string(),
                    },
                ));
            }
        }
    }
    Ok(by_name)
}

/// What a lookup of names found, in the order asked, each record once, and what it did not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Resolved {
    found: Vec<RecordRef>,
    not_found: Vec<String>,
}

/// The monitors named, by name or by the address of a website monitor
/// (`resolveMonitorsByNameOrId`).
async fn resolve_monitors(
    ctx: &SetupActionContext,
    requested: &[String],
) -> Result<Resolved, DbError> {
    if requested.is_empty() {
        return Ok(Resolved::default());
    }
    let mut candidates: Vec<String> = Vec::new();
    for item in requested {
        candidates.push(item.clone());
        if let Some(address) = parse_website_address(item) {
            candidates.push(address.monitor_name);
        }
    }
    let by_name = read_by_names(ctx, "Monitor", &candidates).await?;
    let find = |key: &str| {
        by_name
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, record)| record.clone())
    };
    let mut resolved = Resolved::default();
    for item in requested {
        let matched = find(&item.trim().to_lowercase()).or_else(|| {
            parse_website_address(item)
                .and_then(|address| find(&address.monitor_name.to_lowercase()))
        });
        match matched {
            Some(record) => {
                if !resolved.found.iter().any(|found| found.id == record.id) {
                    resolved.found.push(record);
                }
            }
            None => resolved.not_found.push(item.clone()),
        }
    }
    Ok(resolved)
}

/// The services named, by name (`resolveServicesByName`).
async fn resolve_services(
    ctx: &SetupActionContext,
    requested: &[String],
) -> Result<Resolved, DbError> {
    if requested.is_empty() {
        return Ok(Resolved::default());
    }
    let by_name = read_by_names(ctx, "Service", requested).await?;
    let mut resolved = Resolved::default();
    for item in requested {
        let key = item.trim().to_lowercase();
        match by_name.iter().find(|(name, _)| *name == key) {
            Some((_, record)) => {
                if !resolved.found.iter().any(|found| found.id == record.id) {
                    resolved.found.push(record.clone());
                }
            }
            None => resolved.not_found.push(item.clone()),
        }
    }
    Ok(resolved)
}

/// What a call asks for, read as the SLO it makes (`ParsedSloPlan`).
#[derive(Debug, Clone, PartialEq)]
pub struct SloPlan {
    /// Its name.
    pub name: String,
    /// Its description, when there is one.
    pub description: Option<String>,
    /// What it measures.
    pub sli_type: SliType,
    /// Its target, a share of a hundred.
    pub target_percentage: f64,
    /// Its rolling window, in days.
    pub window_days: i64,
    /// The monitors it measures that exist.
    pub monitors: Vec<RecordRef>,
    /// The monitors it measures that the same plan sets up.
    pub planned_monitor_names: Vec<String>,
    /// The services it measures.
    pub services: Vec<RecordRef>,
    /// Its latency threshold, in milliseconds.
    pub latency_threshold_ms: Option<i64>,
}

/// Clips `text` to at most `max_chars` Unicode characters and trims trailing whitespace.
fn clip_chars(text: &str, max_chars: usize) -> String {
    text.trim()
        .chars()
        .take(max_chars)
        .collect::<String>()
        .trim_end()
        .to_string()
}

/// Fits an explicit or generated SLO name within `ServiceLevelObjective.name`'s `varchar(100)`
/// limit, shortening the monitor/service prefix rather than cutting off the suffix.
fn fit_slo_name(explicit: Option<&str>, first_subject: &str, suffix: &str) -> String {
    if let Some(name) = explicit {
        return clip_chars(name, MAX_SLO_NAME_LENGTH);
    }
    let subject = first_subject.trim();
    if subject.is_empty() {
        return clip_chars(suffix, MAX_SLO_NAME_LENGTH);
    }
    let max_subject = MAX_SLO_NAME_LENGTH.saturating_sub(suffix.chars().count() + 1);
    let subject = clip_chars(subject, max_subject);
    if subject.is_empty() {
        clip_chars(suffix, MAX_SLO_NAME_LENGTH)
    } else {
        format!("{subject} {suffix}")
    }
}

/// `Nothing proposed: ...`, as the model is told.
fn refused(told_model: impl Into<String>) -> Result<SloPlan, SetupRefusal> {
    Err(SetupRefusal::told(told_model))
}

/// A call read as the SLO it makes, read as the person (`readSloPlan`): a monitor the same plan
/// sets up counts as found while the card is drawn, not once it runs.
async fn read_slo_plan(
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
    allow_planned_monitors: bool,
) -> Result<Result<SloPlan, SetupRefusal>, DbError> {
    let Some(sli_type) = resolve_sli_type(args) else {
        return Ok(refused(format!(
            "Nothing proposed: sliType must be one of {}.",
            SLI_TYPES.join(", ")
        )));
    };
    let target_percentage =
        arg_optional_number(args, "targetPercentage").unwrap_or(DEFAULT_TARGET_PERCENTAGE);
    if !target_percentage.is_finite()
        || target_percentage <= 0.0
        || target_percentage > MAX_TARGET_PERCENTAGE
    {
        return Ok(refused(
            "Nothing proposed: targetPercentage must be a number greater than 0 and at most 99.999 (for example 99.9). A 100% target leaves no error budget.",
        ));
    }
    let window = arg_optional_number(args, "windowDays").unwrap_or(DEFAULT_WINDOW_DAYS);
    if window.fract() != 0.0 || !(MIN_WINDOW_DAYS..=MAX_WINDOW_DAYS).contains(&window) {
        return Ok(refused(
            "Nothing proposed: windowDays must be a whole number of days from 1 to 365 (for example 30).",
        ));
    }
    // A whole number from 1 to 365: the cast is exact.
    let window_days = window as i64;
    let mut latency_threshold_ms = None;
    if sli_type == SliType::RequestLatency {
        let latency = arg_optional_number(args, "latencyThresholdMs")
            .filter(|ms| ms.fract() == 0.0 && (1.0..=MAX_LATENCY_THRESHOLD_MS).contains(ms));
        let Some(latency) = latency else {
            return Ok(refused(
                "Nothing proposed: a Request Latency SLO needs latencyThresholdMs as a whole number of milliseconds from 1 to 3600000 (for example 300).",
            ));
        };
        // A whole number from 1 to 3600000: the cast is exact.
        latency_threshold_ms = Some(latency as i64);
    }

    let mut monitors = Vec::new();
    let mut planned_monitor_names = Vec::new();
    let mut services = Vec::new();
    if sli_type == SliType::MonitorUptime {
        let requested = read_names(args, "monitors");
        if requested.is_empty() {
            return Ok(refused(
                "Nothing proposed: name at least one monitor for a Monitor Uptime SLO (call query_monitors to list existing monitors).",
            ));
        }
        let resolved = resolve_monitors(ctx, &requested).await?;
        monitors = resolved.found;
        let planned = if allow_planned_monitors {
            monitor_names_set_up_in_plan(&ctx.planned)
        } else {
            Vec::new()
        };
        let mut still_missing = Vec::new();
        for missing in resolved.not_found {
            let address = parse_website_address(&missing);
            let matched = planned.iter().find(|planned_name| {
                planned_name.to_lowercase() == missing.to_lowercase()
                    || address.as_ref().is_some_and(|address| {
                        planned_name.to_lowercase() == address.monitor_name.to_lowercase()
                    })
            });
            match matched {
                Some(name) => planned_monitor_names.push(name.clone()),
                None => still_missing.push(missing),
            }
        }
        if monitors.is_empty() && planned_monitor_names.is_empty() {
            return Ok(refused(format!(
                "Nothing proposed: none of the named monitors were found in this project ({}). Call query_monitors to find existing monitor names.",
                still_missing.join(", ")
            )));
        }
    } else {
        let requested = read_names(args, "services");
        if requested.is_empty() {
            return Ok(refused(
                "Nothing proposed: name at least one telemetry service for a Request Success or Request Latency SLO (call query_telemetry_resources to list existing services).",
            ));
        }
        let resolved = resolve_services(ctx, &requested).await?;
        services = resolved.found;
        if services.is_empty() {
            return Ok(refused(format!(
                "Nothing proposed: none of the named telemetry services were found in this project ({}). Call query_telemetry_resources to list existing services.",
                resolved.not_found.join(", ")
            )));
        }
    }

    let first_subject = monitors
        .first()
        .map(|monitor| monitor.name.clone())
        .or_else(|| planned_monitor_names.first().cloned())
        .or_else(|| services.first().map(|service| service.name.clone()))
        .unwrap_or_default();
    let suffix = sli_type.default_suffix();
    let name = fit_slo_name(arg_string(args, "name"), &first_subject, suffix);
    let description = arg_string(args, "description")
        .map(|text| clip_chars(text, MAX_SLO_DESCRIPTION_LENGTH))
        .filter(|text| !text.is_empty());
    Ok(Ok(SloPlan {
        name,
        description,
        sli_type,
        target_percentage,
        window_days,
        monitors,
        planned_monitor_names,
        services,
        latency_threshold_ms,
    }))
}

/// A name in a card's list, in quotes (`quotedName`).
fn quoted_name(name: &str) -> Sentence {
    Sentence::of(NAME, vec![("name", json_text(name))])
}

/// What the card says the SLO measures, and against what.
fn describe_plan(plan: &SloPlan) -> Vec<Sentence> {
    let mut lines = vec![Sentence::of(
        SLO_TARGET_AND_WINDOW,
        vec![
            ("target", percent(plan.target_percentage)),
            ("days", number(plan.window_days as f64)),
        ],
    )];
    if plan.sli_type == SliType::MonitorUptime {
        let items: Vec<Sentence> = plan
            .monitors
            .iter()
            .map(|monitor| quoted_name(&monitor.name))
            .chain(
                plan.planned_monitor_names
                    .iter()
                    .map(|name| quoted_name(name)),
            )
            .collect();
        if !items.is_empty() {
            lines.push(Sentence::of(
                SLO_MEASURES_MONITORS,
                vec![("monitors", list(items))],
            ));
        }
    } else if !plan.services.is_empty() {
        lines.push(Sentence::of(
            SLO_MEASURES_SERVICES,
            vec![(
                "services",
                list(
                    plan.services
                        .iter()
                        .map(|service| quoted_name(&service.name))
                        .collect(),
                ),
            )],
        ));
    }
    if let (SliType::RequestLatency, Some(ms)) = (plan.sli_type, plan.latency_threshold_ms) {
        lines.push(Sentence::of(
            SLO_LATENCY_THRESHOLD,
            vec![("ms", number(ms as f64))],
        ));
    }
    lines
}

/// `set_up_slo`.
#[derive(Debug, Clone, Copy)]
pub struct SetUpSlo;

#[async_trait]
impl SetupAction for SetUpSlo {
    fn name(&self) -> &'static str {
        SET_UP_SLO
    }

    fn description(&self) -> &'static str {
        DESCRIPTION
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "Optional SLO name. Defaults to a clear name based on the monitor or service."
                },
                "sliType": {
                    "type": "string",
                    "enum": SLI_TYPES,
                    "description": "What the SLO measures: monitor_uptime, request_success, or request_latency."
                },
                "targetPercentage": {
                    "type": "number",
                    "description": "Target compliance percentage (> 0 and <= 99.999), e.g. 99.9. Defaults to 99.9."
                },
                "windowDays": {
                    "type": "number",
                    "description": "Rolling compliance window length in days (1–365). Defaults to 30."
                },
                "monitors": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "For monitor_uptime SLOs: monitor names or addresses to measure."
                },
                "services": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "For request_success and request_latency SLOs: telemetry service names to measure."
                },
                "latencyThresholdMs": {
                    "type": "number",
                    "description": "For request_latency SLOs: threshold in milliseconds (1–3600000) within which a request counts as good."
                },
                "description": {
                    "type": "string",
                    "description": "Optional short description for the SLO."
                }
            }
        })
    }

    fn required_permission_groups(&self, _args: &Map<String, Value>) -> Vec<Vec<&'static str>> {
        vec![create_permissions("ServiceLevelObjective")]
    }

    fn products(&self) -> &'static [ProductKey] {
        &[ProductKey::Slos]
    }

    fn plan_order(&self) -> u32 {
        PLAN_ORDER
    }

    fn title(&self, args: &Map<String, Value>) -> Sentence {
        match arg_string(args, "name") {
            Some(name) => Sentence::of(
                TITLE,
                vec![("name", json_text(&clip_chars(name, MAX_SLO_NAME_LENGTH)))],
            ),
            None => Sentence::plain(TITLE_UNNAMED),
        }
    }

    async fn prepare(&self, args: Map<String, Value>, ctx: &SetupActionContext) -> Prepared {
        let Ok(Ok(plan)) = read_slo_plan(&args, ctx, true).await else {
            return Prepared {
                arguments: args,
                words: CardWords::default(),
                not_run_without_approval: None,
            };
        };
        let mut arguments = args;
        arguments.insert("name".to_string(), json!(plan.name));
        arguments.insert(
            "targetPercentage".to_string(),
            super::words::number_json(plan.target_percentage),
        );
        arguments.insert("windowDays".to_string(), json!(plan.window_days));
        Prepared {
            arguments,
            words: CardWords {
                title: Some(Sentence::of(TITLE, vec![("name", json_text(&plan.name))])),
                description: describe_plan(&plan),
                named_arguments: vec!["name".to_string()],
                described_arguments: vec![
                    "targetPercentage".to_string(),
                    "windowDays".to_string(),
                    "monitors".to_string(),
                    "services".to_string(),
                    "latencyThresholdMs".to_string(),
                ],
                ..CardWords::default()
            },
            not_run_without_approval: None,
        }
    }

    async fn check(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Option<SetupRefusal> {
        // Unreadable now: running it says what went wrong.
        match read_slo_plan(args, ctx, true).await {
            Ok(Err(refusal)) => Some(refusal),
            _ => None,
        }
    }

    async fn execute(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Result<ActionResult, ActionFailure> {
        // Run after the plan's monitors: by now they exist, or are named as not found.
        let plan = read_slo_plan(args, ctx, false)
            .await?
            .map_err(|refusal| ActionFailure::BadData(refusal.told_model))?;
        let mut slo = Map::new();
        slo.insert("name".to_string(), json!(plan.name));
        if let Some(description) = &plan.description {
            slo.insert("description".to_string(), json!(description));
        }
        slo.insert("isEnabled".to_string(), json!(true));
        slo.insert("sliType".to_string(), json!(plan.sli_type.as_str()));
        slo.insert(
            "targetPercentage".to_string(),
            super::words::number_json(plan.target_percentage),
        );
        slo.insert("windowType".to_string(), json!("Rolling"));
        slo.insert("windowDays".to_string(), json!(plan.window_days));
        slo.insert("multiMonitorMode".to_string(), json!("Any Monitor Down"));
        let ids = |records: &[RecordRef]| -> Value {
            Value::Array(
                records
                    .iter()
                    .map(|record| json!({ "_id": record.id.to_string() }))
                    .collect(),
            )
        };
        if plan.sli_type == SliType::MonitorUptime {
            slo.insert("monitors".to_string(), ids(&plan.monitors));
        } else {
            slo.insert("services".to_string(), ids(&plan.services));
            if let (SliType::RequestLatency, Some(ms)) = (plan.sli_type, plan.latency_threshold_ms)
            {
                slo.insert("latencyThresholdInMilliseconds".to_string(), json!(ms));
            }
        }
        let created = create_with_free_name(ctx, "ServiceLevelObjective", slo, Map::new()).await?;
        let slo_id = row_id(&created, "_id")
            .ok_or_else(|| ActionFailure::Failed("the new SLO has no id".to_string()))?;
        let slo_name = created
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .unwrap_or(&plan.name)
            .to_string();
        Ok(ActionResult {
            text_for_llm: format!(
                "Created SLO \"{slo_name}\" (id: {slo_id}) with target {}% over a rolling {}-day window ({}).",
                super::monitor_records::js_number_text(plan.target_percentage),
                plan.window_days,
                plan.sli_type.as_str()
            ),
            row_count: 1,
            citation: Sentence::of(SET_UP_SLO_CITATION, vec![("name", text(&slo_name))]),
            citation_target: Some(json!({
                "type": "SloView",
                "params": { "sloId": slo_id.to_string() }
            })),
            // Its card: its target and window (`WidgetBuilder.actionCard`).
            card: Some(ActionCard {
                title: SLO_CREATED,
                heading: slo_name.clone(),
                kind: SLO_KIND,
                line: vec![LinePart::Sentence(Sentence::of(
                    SLO_TARGET_OVER_DAYS,
                    vec![
                        ("target", percent(plan.target_percentage)),
                        ("days", number(plan.window_days as f64)),
                    ],
                ))],
                facts: None,
                link: Some(json!({
                    "type": "SloView",
                    "params": { "sloId": slo_id.to_string() }
                })),
                test_page: None,
            }),
            record_seen: None,
        })
    }
}

/// An SLO's card: its title, its kind and its line (`AI_ACTION_CARD_LINES.sloCreated`).
const SLO_CREATED: &str = "SLO created";
const SLO_KIND: &str = "SLO";
const SLO_TARGET_OVER_DAYS: &str = "Target {{target}} over {{days}} days";

#[cfg(test)]
#[path = "slo_tests.rs"]
mod coverage_tests;
