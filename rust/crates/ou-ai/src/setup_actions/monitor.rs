//! `set_up_monitor` (Node's `SetUpMonitorTool`, #11669): an SSL certificate, TCP port, Ping,
//! Metric or Log monitor from one sentence, as Create Monitor makes it - its defaults, the
//! criteria a metric's threshold or a log filter needs - shown on a card in every mode and made
//! as the person once they approve it.

use async_trait::async_trait;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::DbError;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::cards::{
    checked_every_minutes, ActionCard, CardFact, LinePart, ADDRESS_FACT, MONITOR_KIND,
    MONITOR_SET_UP, OPENS_ALERTS_FOR_TEAM,
};
use super::monitor_records::{
    build_monitor_steps, destination_of, fit_name_with_suffix, is_ip, is_valid_hostname,
    monitoring_interval_for_minutes, parse_website_address, read_check_every_minutes, utf16_prefix,
    HostDestination, MetricOperator, MonitorStepsPlan, RecordWords, StepTarget,
    WebsiteMonitorSeeds, DEFAULT_CHECK_EVERY_MINUTES, DEFAULT_SSL_WARNING_DAYS,
    MONITOR_NAME_MAX_LENGTH,
};
use super::plan_limits::{monitor_plan_refused, read_monitor_plan_refusal};
use super::reads::{
    create_with_free_name, describe_monitor_price, read_as_person, read_monitor_seeds,
    read_setup_records_language, row_id, LIMIT_PER_PROJECT,
};
use super::words::{json_text, number, text, CardWords, Sentence};
use super::{
    arg_bool, arg_number, arg_optional_number, arg_string, create_permissions, ActionFailure,
    ActionResult, Prepared, SetupAction, SetupActionContext, SetupRefusal, ToolRefusal,
};

/// The tool's name.
pub const SET_UP_MONITOR: &str = "set_up_monitor";

/// Where it runs in a plan (`SETUP_PLAN_ORDER.monitor`).
const PLAN_ORDER: u32 = 22;

/// How often an SSL certificate is checked when nobody said (`DEFAULT_SSL_CHECK_EVERY_MINUTES`).
const DEFAULT_SSL_CHECK_EVERY_MINUTES: i64 = 60;

/// What the model is told it does.
const DESCRIPTION: &str = "Set up an SSL certificate, TCP Port, Ping, Metric, or Log monitor in one call, with sensible default criteria and monitoring interval. Use set_up_website_monitoring for Website/API HTTP monitors, and set_up_service_monitor for recommended service monitors; use this tool for SSL expiry checks, TCP port checks, ping reachability checks, metric threshold monitors, and log pattern/severity monitors. Always shows an approval card in every permission mode.";

/// The card's title (`AI_ACTION_TITLES.setUpMonitor`).
const TITLE: &str = "Set up {{kind}} monitor {{monitor}}";
/// The card's title before the call names one (`AI_ACTION_TITLES.setUpMonitorUnnamed`).
const TITLE_UNNAMED: &str = "Set up a monitor";
/// `AI_ACTION_LINES.sslMonitorChecks`.
const SSL_MONITOR_CHECKS: &str =
    "Checks the SSL certificate on {{target}} and warns {{days}} days before expiry.";
/// `AI_ACTION_LINES.portMonitorChecks`.
const PORT_MONITOR_CHECKS: &str = "Checks TCP port {{port}} on {{target}}.";
/// `AI_ACTION_LINES.pingMonitorChecks`.
const PING_MONITOR_CHECKS: &str = "Pings {{target}} to verify reachability.";
/// `AI_ACTION_LINES.metricMonitorChecks`.
const METRIC_MONITOR_CHECKS: &str =
    "Watches metric {{metric}} and alerts when it crosses the threshold.";
/// `AI_ACTION_LINES.logMonitorChecks`.
const LOG_MONITOR_CHECKS: &str = "Watches matching logs and alerts when new entries arrive.";

/// What the model is told of a project without the statuses and severities a monitor needs.
const SEEDS_MISSING: &str = "Nothing proposed: this project is missing its default operational/offline monitor statuses or incident/alert severities. Configure them under Monitors > Settings > Monitor Status and Incidents/Alerts > Settings.";

/// The kinds of monitor it sets up (`SetupMonitorKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupMonitorKind {
    /// An SSL certificate's expiry.
    Ssl,
    /// A TCP port.
    Port,
    /// An ICMP ping.
    Ping,
    /// A metric's threshold.
    Metric,
    /// Matching logs.
    Log,
}

impl SetupMonitorKind {
    /// Every kind, as the model names them (`SETUP_MONITOR_KINDS`).
    pub const ALL: [Self; 5] = [Self::Ssl, Self::Port, Self::Ping, Self::Metric, Self::Log];

    /// As the model names it.
    pub fn word(self) -> &'static str {
        match self {
            Self::Ssl => "ssl",
            Self::Port => "port",
            Self::Ping => "ping",
            Self::Metric => "metric",
            Self::Log => "log",
        }
    }

    /// As a card says it (`KIND_LABELS`).
    pub fn label(self) -> &'static str {
        match self {
            Self::Ssl => "SSL certificate",
            Self::Port => "port",
            Self::Ping => "ping",
            Self::Metric => "metric",
            Self::Log => "log",
        }
    }

    /// The monitor type it makes (`KIND_TO_MONITOR_TYPE`).
    pub fn monitor_type(self) -> &'static str {
        match self {
            Self::Ssl => "SSL Certificate",
            Self::Port => "Port",
            Self::Ping => "Ping",
            Self::Metric => "Metrics",
            Self::Log => "Logs",
        }
    }

    /// The kind a call names (`readSetupMonitorKind`).
    pub fn read(args: &Map<String, Value>) -> Option<Self> {
        let word = arg_string(args, "kind")?.to_lowercase();
        Self::ALL.into_iter().find(|kind| kind.word() == word)
    }
}

/// A host or an IP address a person typed, as a Port or Ping monitor checks it
/// (`parseHostOrIp`): an IP address; else, from a URL, its authority; else what comes before
/// the first slash; when that is an IP address or a host name OneUptime takes.
pub fn parse_host_or_ip(raw: &str) -> Option<HostDestination> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if is_ip(trimmed) {
        return Some(HostDestination::Ip(trimmed.to_string()));
    }
    let lower = trimmed.to_ascii_lowercase();
    let bare = if let Some(scheme) = ["https://", "http://"]
        .into_iter()
        .find(|scheme| lower.starts_with(scheme))
    {
        // OneUptime's URL: the authority ends at the first "?", "#" or "/", and a host it does
        // not take is no URL at all.
        let rest = &trimmed[scheme.len()..];
        let before_query = rest.split('?').next().unwrap_or_default();
        let authority_and_path = before_query.split('#').next().unwrap_or_default();
        let authority = authority_and_path.split('/').next().unwrap_or_default();
        if !authority.is_empty() && !is_valid_hostname(authority) {
            return None;
        }
        if !is_valid_route(&before_query[authority.len()..]) {
            return None;
        }
        authority
    } else if trimmed.contains('/') {
        trimmed.split('/').next().unwrap_or_default()
    } else {
        trimmed
    };
    if is_ip(bare) {
        return Some(HostDestination::Ip(bare.to_string()));
    }
    is_valid_hostname(bare).then(|| HostDestination::Hostname(bare.to_string()))
}

/// Whether OneUptime's URL takes what follows an authority as its path (`Route`): RFC 3986's
/// path, query and fragment characters.
fn is_valid_route(route: &str) -> bool {
    route.chars().all(|character| {
        character.is_ascii_alphanumeric() || "_-!#$%&'()*+,./:;=?@[]~".contains(character)
    })
}

/// What a call asks for, read as the monitor it makes (`ParsedMonitorPlan`).
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorPlan {
    /// The kind.
    pub kind: SetupMonitorKind,
    /// The monitor's name.
    pub monitor_name: String,
    /// The minutes between checks: one of Create Monitor's.
    pub check_every_minutes: i64,
    /// What a card and the model are told it checks.
    pub target_display: String,
    /// What its step checks.
    pub target: StepTarget,
    /// Whether it opens an incident, not an alert (metric and log monitors).
    pub open_incident: bool,
}

/// What reading a call came to (`MonitorPlanReading`).
#[derive(Debug, Clone, PartialEq)]
enum PlanReading {
    /// Nothing can be proposed, and why.
    Refused(SetupRefusal),
    /// The monitor, and the statuses and severities its criteria name.
    Plan(MonitorPlan, WebsiteMonitorSeeds),
}

/// `Nothing proposed: ...`, as the model is told.
fn refused(told_model: impl Into<String>) -> PlanReading {
    PlanReading::Refused(SetupRefusal::told(told_model))
}

/// The project's telemetry service of this name, without case, read as the person
/// (`resolveOptionalService`): none asked for is none; one not found is why nothing is proposed.
async fn resolve_optional_service(
    ctx: &SetupActionContext,
    name: Option<&str>,
) -> Result<Result<Option<(Uuid, String)>, String>, DbError> {
    let Some(name) = name.map(str::trim).filter(|name| !name.is_empty()) else {
        return Ok(Ok(None));
    };
    let mut query = Map::new();
    query.insert(
        "name".to_string(),
        json!({ "_type": "Search", "value": name }),
    );
    // `LOWER(name)` against the name asked for, trimmed and in lower case (`findWithSameText`).
    let wanted = name.to_lowercase();
    let found = read_as_person(
        ctx,
        "Service",
        query,
        &["_id", "name"],
        None,
        LIMIT_PER_PROJECT,
    )
    .await?
    .into_iter()
    .find(|row| {
        row.get("name")
            .and_then(Value::as_str)
            .is_some_and(|candidate| candidate.to_lowercase() == wanted)
    });
    let Some((row, id)) = found.and_then(|row| row_id(&row, "_id").map(|id| (row, id))) else {
        return Ok(Err(format!(
            "Nothing proposed: no telemetry service named \"{name}\" was found in this project. Call query_telemetry_resources to list existing services, or omit service to watch across the whole project."
        )));
    };
    let found_name = row
        .get("name")
        .and_then(Value::as_str)
        .filter(|found| !found.is_empty())
        .unwrap_or(name)
        .to_string();
    Ok(Ok(Some((id, found_name))))
}

/// The monitor's name: the one asked for, else one from what it checks
/// (`buildDefaultMonitorName`).
fn default_monitor_name(
    kind: SetupMonitorKind,
    args: &Map<String, Value>,
    target_display: &str,
) -> String {
    if let Some(explicit) = arg_string(args, "name") {
        return utf16_prefix(explicit, MONITOR_NAME_MAX_LENGTH)
            .trim_end()
            .to_string();
    }
    match kind {
        SetupMonitorKind::Ssl => {
            fit_name_with_suffix(target_display, " SSL", MONITOR_NAME_MAX_LENGTH)
        }
        SetupMonitorKind::Port => {
            fit_name_with_suffix(target_display, " Port", MONITOR_NAME_MAX_LENGTH)
        }
        SetupMonitorKind::Ping => {
            fit_name_with_suffix(target_display, " Ping", MONITOR_NAME_MAX_LENGTH)
        }
        SetupMonitorKind::Metric => {
            fit_name_with_suffix(target_display, " Metric Monitor", MONITOR_NAME_MAX_LENGTH)
        }
        SetupMonitorKind::Log if target_display.is_empty() => "Log Monitor".to_string(),
        SetupMonitorKind::Log => {
            fit_name_with_suffix(target_display, " Log Monitor", MONITOR_NAME_MAX_LENGTH)
        }
    }
}

/// A call read as the monitor it makes, read as the person (`readMonitorPlan`).
async fn read_monitor_plan(
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> Result<PlanReading, DbError> {
    let Some(kind) = SetupMonitorKind::read(args) else {
        let kinds: Vec<&str> = SetupMonitorKind::ALL
            .iter()
            .map(|kind| kind.word())
            .collect();
        return Ok(refused(format!(
            "Nothing proposed: set kind to one of {}.",
            kinds.join(", ")
        )));
    };
    // Asked for at all - even as null - it is read as Create Monitor's nearest.
    let check_every_minutes = if args.contains_key("checkEveryMinutes") {
        read_check_every_minutes(args)
    } else if kind == SetupMonitorKind::Ssl {
        DEFAULT_SSL_CHECK_EVERY_MINUTES
    } else {
        DEFAULT_CHECK_EVERY_MINUTES
    };
    let open_incident = arg_bool(args, "openIncident") == Some(true);
    let operator = MetricOperator::read(arg_string(args, "operator"));
    let service = match resolve_optional_service(ctx, arg_string(args, "service")).await? {
        Ok(service) => service,
        Err(told_model) => return Ok(refused(told_model)),
    };

    let (target_display, target) = match kind {
        SetupMonitorKind::Ssl => {
            let raw = arg_string(args, "address").unwrap_or_default();
            let Some(parsed) = parse_website_address(raw) else {
                return Ok(refused(
                    "Nothing proposed: an SSL certificate monitor needs a domain or HTTPS address (for example \"example.com\" or \"https://api.example.com\"). Ask the person which domain to check.",
                ));
            };
            let https_url = match parsed.url.strip_prefix("http://") {
                Some(rest) => format!("https://{rest}"),
                None => parsed.url.clone(),
            };
            let Some(url) = destination_of(&https_url) else {
                return Ok(refused(format!(
                    "Nothing proposed: \"{raw}\" is not a valid HTTPS address for an SSL monitor."
                )));
            };
            let warning_days = arg_number(args, "warningDays", DEFAULT_SSL_WARNING_DAYS, 1, 365);
            (
                parsed.host,
                StepTarget::Ssl {
                    url,
                    warning_days: Some(warning_days),
                },
            )
        }
        SetupMonitorKind::Port => {
            let Some(host) = parse_host_or_ip(arg_string(args, "address").unwrap_or_default())
            else {
                return Ok(refused(
                    "Nothing proposed: a Port monitor needs a hostname or IP address (for example \"db.internal\" or \"10.0.0.5\"). Ask the person which host to check.",
                ));
            };
            let port = arg_optional_number(args, "port")
                .filter(|port| port.fract() == 0.0 && (1.0..=65_535.0).contains(port));
            let Some(port) = port else {
                return Ok(refused(
                    "Nothing proposed: a Port monitor needs a TCP port number between 1 and 65535 (for example 443, 5432, or 6379). Ask the person which port to check.",
                ));
            };
            // A whole number from 1 to 65535: the cast is exact.
            let port = port as i64;
            (
                format!("{}:{port}", host.as_str()),
                StepTarget::Port { host, port },
            )
        }
        SetupMonitorKind::Ping => {
            let Some(host) = parse_host_or_ip(arg_string(args, "address").unwrap_or_default())
            else {
                return Ok(refused(
                    "Nothing proposed: a Ping monitor needs a hostname or IP address (for example \"example.com\" or \"1.1.1.1\"). Ask the person which host to ping.",
                ));
            };
            (host.as_str().to_string(), StepTarget::Ping { host })
        }
        SetupMonitorKind::Metric => {
            let Some(metric_name) = arg_string(args, "metricName") else {
                return Ok(refused(
                    "Nothing proposed: a Metric monitor needs metricName (for example \"system.cpu.utilization\" or \"http.server.request.duration\"). Use lookup_context to find exact metric names in this project.",
                ));
            };
            let threshold = arg_optional_number(args, "threshold");
            if threshold.is_some_and(|threshold| !threshold.is_finite()) {
                return Ok(refused(
                    "Nothing proposed: threshold must be a finite number.",
                ));
            }
            let display = match &service {
                Some((_, name)) => format!("{name} ({metric_name})"),
                None => metric_name.to_string(),
            };
            (
                display,
                StepTarget::Metric {
                    metric_name: metric_name.to_string(),
                    threshold,
                    operator,
                    service_id: service.as_ref().map(|(id, _)| *id),
                },
            )
        }
        SetupMonitorKind::Log => {
            let contains = arg_string(args, "logContains").map(str::to_string);
            let mut severities: Vec<&'static str> = Vec::new();
            if let Some(raw) = arg_string(args, "logSeverity") {
                let Some((severity, _)) = ou_telemetry::pipelines::normalize_log_severity(raw)
                else {
                    return Ok(refused(format!(
                        "Nothing proposed: \"{raw}\" is not a valid log severity. Use one of Error, Fatal, Warning, Information, Debug, or Trace."
                    )));
                };
                severities.push(severity);
            } else if contains.is_none() && service.is_none() {
                // Nothing to filter by: Error and Fatal logs are watched.
                severities.extend(["Error", "Fatal"]);
            }
            let count_threshold = arg_optional_number(args, "threshold")
                .filter(|threshold| threshold.is_finite() && *threshold >= 0.0)
                // Floored, and saturated at the ends of a whole number.
                .map_or(0, |threshold| threshold.floor() as i64);
            let display = service
                .as_ref()
                .map(|(_, name)| name.clone())
                .or_else(|| contains.clone())
                .unwrap_or_else(|| {
                    if severities.is_empty() {
                        "Logs".to_string()
                    } else {
                        severities.join("/")
                    }
                });
            (
                display,
                StepTarget::Log {
                    severities,
                    contains,
                    count_threshold,
                    service_id: service.as_ref().map(|(id, _)| *id),
                    last_seconds: (check_every_minutes * 60).max(60),
                },
            )
        }
    };

    let Some(seeds) = read_monitor_seeds(ctx).await? else {
        return Ok(refused(SEEDS_MISSING));
    };
    let monitor_name = default_monitor_name(kind, args, &target_display);
    Ok(PlanReading::Plan(
        MonitorPlan {
            kind,
            monitor_name,
            check_every_minutes,
            target_display,
            target,
            open_incident,
        },
        seeds,
    ))
}

/// What the card says the monitor checks (`describePlanForApprovalCard`).
fn describe_plan(plan: &MonitorPlan) -> Vec<Sentence> {
    let sentence = match &plan.target {
        StepTarget::Ssl { warning_days, .. } => Sentence::of(
            SSL_MONITOR_CHECKS,
            vec![
                ("target", text(&plan.target_display)),
                (
                    "days",
                    number(warning_days.unwrap_or(DEFAULT_SSL_WARNING_DAYS) as f64),
                ),
            ],
        ),
        StepTarget::Port { host, port } => Sentence::of(
            PORT_MONITOR_CHECKS,
            vec![
                ("target", text(host.as_str())),
                ("port", number(*port as f64)),
            ],
        ),
        StepTarget::Ping { .. } => Sentence::of(
            PING_MONITOR_CHECKS,
            vec![("target", text(&plan.target_display))],
        ),
        StepTarget::Metric { metric_name, .. } => {
            Sentence::of(METRIC_MONITOR_CHECKS, vec![("metric", text(metric_name))])
        }
        StepTarget::Log { .. } => Sentence::plain(LOG_MONITOR_CHECKS),
    };
    vec![sentence]
}

/// The steps of the monitor a plan makes, worded for the person.
fn steps_of(plan: &MonitorPlan, seeds: &WebsiteMonitorSeeds, words: &RecordWords) -> Value {
    build_monitor_steps(
        &MonitorStepsPlan {
            monitor_type: plan.kind.monitor_type(),
            monitor_name: &plan.monitor_name,
            target: &plan.target,
            open_incident: plan.open_incident,
        },
        seeds,
        words,
    )
}

/// `set_up_monitor`.
#[derive(Debug, Clone, Copy)]
pub struct SetUpMonitor;

#[async_trait]
impl SetupAction for SetUpMonitor {
    fn name(&self) -> &'static str {
        SET_UP_MONITOR
    }

    fn description(&self) -> &'static str {
        DESCRIPTION
    }

    fn input_schema(&self) -> Value {
        let kinds: Vec<&str> = SetupMonitorKind::ALL
            .iter()
            .map(|kind| kind.word())
            .collect();
        json!({
            "type": "object",
            "properties": {
                "kind": {
                    "type": "string",
                    "enum": kinds,
                    "description": "Monitor type to create: ssl (SSL certificate expiry), port (TCP port), ping (ICMP ping), metric (metric threshold), or log (log pattern/severity)."
                },
                "name": {
                    "type": "string",
                    "description": "Optional monitor name. Defaults to a sensible name from the target or metric."
                },
                "address": {
                    "type": "string",
                    "description": "Domain, URL, hostname, or IP address (required for ssl, port, and ping monitors)."
                },
                "port": {
                    "type": "number",
                    "description": "TCP port number 1–65535 (required when kind is port)."
                },
                "warningDays": {
                    "type": "number",
                    "description": "For ssl monitors: warn this many days before expiry (1–365). Defaults to 14."
                },
                "metricName": {
                    "type": "string",
                    "description": "For metric monitors: exact metric name to watch (use lookup_context to discover metric names)."
                },
                "threshold": {
                    "type": "number",
                    "description": "For metric monitors: numeric threshold value. For log monitors: matching log count above which to alert (defaults to 0)."
                },
                "operator": {
                    "type": "string",
                    "enum": ["greater_than", "greater_than_or_equal", "less_than", "less_than_or_equal"],
                    "description": "For metric monitors with a threshold: comparison operator. Defaults to greater_than."
                },
                "logSeverity": {
                    "type": "string",
                    "enum": ["Error", "Fatal", "Warning", "Information", "Debug", "Trace"],
                    "description": "For log monitors: log severity to match (defaults to Error and Fatal when no text filter is given)."
                },
                "logContains": {
                    "type": "string",
                    "description": "For log monitors: substring the log body must contain."
                },
                "service": {
                    "type": "string",
                    "description": "Optional telemetry service name to scope a metric or log monitor to."
                },
                "checkEveryMinutes": {
                    "type": "number",
                    "description": "Check interval in minutes: 1, 2, 5, 10, 15, 30, or 60. Defaults to 60 for ssl and 5 for other kinds."
                },
                "openIncident": {
                    "type": "boolean",
                    "description": "For metric and log monitors: open an incident instead of an alert when triggered. Defaults to false (opens an alert)."
                }
            },
            "required": ["kind"]
        })
    }

    fn required_permission_groups(&self, _args: &Map<String, Value>) -> Vec<Vec<&'static str>> {
        vec![create_permissions("Monitor")]
    }

    fn products(&self) -> &'static [ProductKey] {
        &[ProductKey::Monitors]
    }

    fn plan_order(&self) -> u32 {
        PLAN_ORDER
    }

    fn title(&self, args: &Map<String, Value>) -> Sentence {
        let label = ["name", "address", "metricName", "logContains"]
            .into_iter()
            .find_map(|key| arg_string(args, key));
        match (SetupMonitorKind::read(args), label) {
            (Some(kind), Some(label)) => Sentence::of(
                TITLE,
                vec![("kind", text(kind.label())), ("monitor", json_text(label))],
            ),
            _ => Sentence::plain(TITLE_UNNAMED),
        }
    }

    async fn prepare(&self, args: Map<String, Value>, ctx: &SetupActionContext) -> Prepared {
        let Ok(PlanReading::Plan(plan, _)) = read_monitor_plan(&args, ctx).await else {
            return Prepared {
                arguments: args,
                words: CardWords::default(),
                not_run_without_approval: None,
            };
        };
        let mut arguments = args;
        arguments.insert("name".to_string(), json!(plan.monitor_name));
        arguments.insert(
            "checkEveryMinutes".to_string(),
            json!(plan.check_every_minutes),
        );
        let mut description = describe_plan(&plan);
        description.extend(describe_monitor_price(ctx));
        Prepared {
            arguments,
            words: CardWords {
                title: Some(Sentence::of(
                    TITLE,
                    vec![
                        ("kind", text(plan.kind.label())),
                        ("monitor", json_text(&plan.monitor_name)),
                    ],
                )),
                description,
                named_arguments: vec!["kind".to_string(), "name".to_string()],
                described_arguments: vec![
                    "address".to_string(),
                    "port".to_string(),
                    "warningDays".to_string(),
                    "metricName".to_string(),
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
        if let Ok(PlanReading::Refused(refusal)) = read_monitor_plan(args, ctx).await {
            return Some(refusal);
        }
        // The plan's room, for the whole plan.
        match read_monitor_plan_refusal(ctx).await {
            Ok(Some(refusal)) => Some(SetupRefusal {
                told_model: monitor_plan_refused(&refusal),
                refusal: Some(ToolRefusal::Plan),
            }),
            _ => None,
        }
    }

    async fn execute(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Result<ActionResult, ActionFailure> {
        let (plan, seeds) = match read_monitor_plan(args, ctx).await? {
            PlanReading::Refused(refusal) => {
                return Err(ActionFailure::BadData(refusal.told_model));
            }
            PlanReading::Plan(plan, seeds) => (plan, seeds),
        };
        let language = read_setup_records_language(ctx).await;
        // The steps a plan makes are always ones Create Monitor takes
        // (`MonitorSteps.getValidationError`): `monitor_records`' tests hold Node's verdict.
        let steps = steps_of(
            &plan,
            &seeds,
            &RecordWords::for_language(language.as_deref()),
        );
        let mut monitor = Map::new();
        monitor.insert("name".to_string(), json!(plan.monitor_name));
        monitor.insert("monitorType".to_string(), json!(plan.kind.monitor_type()));
        monitor.insert(
            "monitoringInterval".to_string(),
            json!(monitoring_interval_for_minutes(plan.check_every_minutes)),
        );
        monitor.insert("monitorSteps".to_string(), steps);
        monitor.insert(
            "currentMonitorStatusId".to_string(),
            json!(seeds.operational_status_id.to_string()),
        );
        let created = create_with_free_name(ctx, "Monitor", monitor, Map::new()).await?;
        let monitor_id = row_id(&created, "_id")
            .ok_or_else(|| ActionFailure::Failed("the new monitor has no id".to_string()))?;
        let monitor_name = created
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .unwrap_or(&plan.monitor_name)
            .to_string();
        Ok(ActionResult {
            text_for_llm: format!(
                "Created {} monitor \"{monitor_name}\" (id: {monitor_id}), checked every {} minute(s).",
                plan.kind.label(),
                plan.check_every_minutes
            ),
            row_count: 1,
            citation: Sentence::of(
                super::website::SET_UP_MONITOR_CITATION,
                vec![("name", text(&monitor_name))],
            ),
            citation_target: Some(json!({
                "type": "MonitorView",
                "params": { "monitorId": monitor_id.to_string() }
            })),
            card: Some(monitor_card(&plan, &monitor_name, monitor_id)),
            record_seen: None,
        })
    }
}

/// The card a monitor leaves once it is set up (Node's `WidgetBuilder.actionCard` of
/// `set_up_monitor`): how often it is checked, that a metric or log monitor opens alerts for the
/// team unless it opens incidents, and what it checks.
fn monitor_card(plan: &MonitorPlan, monitor_name: &str, monitor_id: Uuid) -> ActionCard {
    let mut line = vec![LinePart::Sentence(checked_every_minutes(
        plan.check_every_minutes,
    ))];
    if matches!(plan.kind, SetupMonitorKind::Metric | SetupMonitorKind::Log) && !plan.open_incident
    {
        line.push(LinePart::Sentence(Sentence::plain(OPENS_ALERTS_FOR_TEAM)));
    }
    ActionCard {
        title: MONITOR_SET_UP,
        heading: monitor_name.to_string(),
        kind: MONITOR_KIND,
        line,
        facts: Some(if plan.target_display.is_empty() {
            Vec::new()
        } else {
            vec![CardFact::text(ADDRESS_FACT, &plan.target_display)]
        }),
        link: Some(json!({
            "type": "MonitorView",
            "params": { "monitorId": monitor_id.to_string() }
        })),
        test_page: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_host_is_read_as_node_reads_it() {
        let read = |typed: &str| parse_host_or_ip(typed).map(|host| host.to_json());
        assert_eq!(
            read("10.0.0.5"),
            Some(json!({ "_type": "IP", "value": "10.0.0.5" }))
        );
        assert_eq!(
            read(" db.internal "),
            Some(json!({ "_type": "Hostname", "value": "db.internal" }))
        );
        // From a URL, its authority as written; from a path, what comes before it.
        assert_eq!(
            read("https://Example.com:8443/health?x=1"),
            Some(json!({ "_type": "Hostname", "value": "Example.com:8443" }))
        );
        assert_eq!(
            read("HTTP://1.1.1.1/"),
            Some(json!({ "_type": "IP", "value": "1.1.1.1" }))
        );
        assert_eq!(
            read("example.com/status"),
            Some(json!({ "_type": "Hostname", "value": "example.com" }))
        );
        assert_eq!(read("::1"), Some(json!({ "_type": "IP", "value": "::1" })));
        for typed in [
            "",
            "  ",
            "my host",
            "-bad-.com",
            "https://",
            "https://example.com/a b",
        ] {
            assert_eq!(read(typed), None, "{typed}");
        }
    }

    #[test]
    fn a_kind_and_its_name_are_read_as_node_reads_them() {
        let args = object(json!({ "kind": " SSL " }));
        assert_eq!(SetupMonitorKind::read(&args), Some(SetupMonitorKind::Ssl));
        assert_eq!(
            SetupMonitorKind::read(&object(json!({ "kind": "http" }))),
            None
        );
        assert_eq!(
            default_monitor_name(SetupMonitorKind::Log, &Map::new(), ""),
            "Log Monitor"
        );
        assert_eq!(
            default_monitor_name(SetupMonitorKind::Port, &Map::new(), "db:5432"),
            "db:5432 Port"
        );
        assert_eq!(
            default_monitor_name(
                SetupMonitorKind::Ping,
                &object(json!({ "name": " Edge " })),
                "1.1.1.1"
            ),
            "Edge"
        );
    }

    #[test]
    fn the_title_names_the_kind_and_what_it_checks() {
        let title = SetUpMonitor.title(&object(
            json!({ "kind": "port", "address": "db.internal", "port": 5432 }),
        ));
        assert_eq!(title.english(), "Set up port monitor \"db.internal\"");
        assert_eq!(
            SetUpMonitor
                .title(&object(json!({ "address": "x" })))
                .english(),
            "Set up a monitor"
        );
    }

    #[test]
    fn the_card_says_what_each_kind_checks() {
        let plan = |target: StepTarget, display: &str| MonitorPlan {
            kind: SetupMonitorKind::Ssl,
            monitor_name: "m".to_string(),
            check_every_minutes: 5,
            target_display: display.to_string(),
            target,
            open_incident: false,
        };
        let said = |plan: &MonitorPlan| {
            describe_plan(plan)
                .iter()
                .map(Sentence::english)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            said(&plan(
                StepTarget::Ssl {
                    url: "https://example.com/".to_string(),
                    warning_days: Some(30)
                },
                "example.com"
            )),
            vec!["Checks the SSL certificate on example.com and warns 30 days before expiry."]
        );
        let port = plan(
            StepTarget::Port {
                host: HostDestination::Hostname("db.internal".to_string()),
                port: 5432,
            },
            "db.internal:5432",
        );
        assert_eq!(said(&port), vec!["Checks TCP port 5432 on db.internal."]);
        assert_eq!(
            describe_plan(&port)[0].to_json(),
            json!({
                "template": "Checks TCP port {{port}} on {{target}}.",
                "values": { "target": "db.internal", "port": 5432 }
            })
        );
    }
}

#[cfg(test)]
#[path = "monitor_tests.rs"]
mod coverage_tests;
