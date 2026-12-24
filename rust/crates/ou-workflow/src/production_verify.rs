//! The "Verify Production Health" step (`VerifyProductionHealth.ts`, `ProductionHealthVerifier.ts`):
//! whether a service did well in production over the last minutes.
//!
//! With a baseline and a canary version it goes by the scorecard of the canary release gate, which
//! weighs the requests of both in the same window. With neither it holds the requests that reached
//! the service to the step's limits. The service's SLOs and monitors are looked at too when the
//! step asks for that. A [`ProductionHealthReader`] reads it all; this module reads the settings
//! and judges.
//!
//! What cannot be read is never taken for missing data: the run goes on at "Regressed" with the
//! verdict `Error`, also when the step allows missing data.

use std::fmt::Debug;

use async_trait::async_trait;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_config::js::{json_number, number, number_to_string, trim, utf16_len, utf16_prefix};
use ou_db_pg::InteractionProps;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::child_workflow::is_uuid;
use crate::components::{ComponentRunContext, ComponentRunOutcome};
use crate::types::WorkflowError;

/// How many minutes back a step looks when it does not say (`DEFAULT_PRODUCTION_VERIFY_WINDOW_MINUTES`).
const DEFAULT_WINDOW_MINUTES: f64 = 10.0;
/// The shortest and the longest window, in minutes (`MIN_…`, `MAX_PRODUCTION_VERIFY_WINDOW_MINUTES`).
const WINDOW_MINUTES: (f64, f64) = (1.0, 1_440.0);
/// The part of the requests that may fail when a step does not say
/// (`DEFAULT_PRODUCTION_VERIFY_MAX_ERROR_RATE_PERCENT`).
const DEFAULT_MAX_ERROR_RATE_PERCENT: f64 = 5.0;
/// How fast an SLO's budget may burn when a step does not say
/// (`DEFAULT_PRODUCTION_VERIFY_MAX_SLO_BURN_RATE`).
const DEFAULT_MAX_SLO_BURN_RATE: f64 = 1.0;
/// The longest version a step takes, in UTF-16 code units (`SLO_RELEASE_CHECK_MAX_VERSION_LENGTH`).
const LONGEST_VERSION: usize = 200;
/// The most a failed step says, in UTF-16 code units.
const LONGEST_FAILURE: usize = 2_000;

/// The two releases a step compares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComparedVersions {
    /// The one that is known to work.
    pub baseline: String,
    /// The new one.
    pub canary: String,
}

/// What of a service is to be read, and over which window.
#[derive(Debug, Clone)]
pub struct ProductionHealthQuery {
    /// The run's project.
    pub project_id: String,
    /// The service.
    pub service_id: Uuid,
    /// When the window starts.
    pub start: DateTime<Utc>,
    /// The moment of the step, at which the window ends.
    pub end: DateTime<Utc>,
    /// The releases to compare; none when the service is checked as a whole.
    pub versions: Option<ComparedVersions>,
    /// Whether to read its SLOs.
    pub check_slos: bool,
    /// Whether to read its monitors.
    pub check_monitors: bool,
}

/// The requests that reached a service, and the exceptions it raised (`ServiceSpanHealthSnapshot`).
#[derive(Debug, Clone, Default)]
pub struct ServiceRequests {
    /// How many there were.
    pub total: u64,
    /// How many of them failed.
    pub failed: u64,
    /// What half of them took at most, in milliseconds; none when there were no requests.
    pub p50_ms: Option<f64>,
    /// What 95 in a hundred took at most.
    pub p95_ms: Option<f64>,
    /// What 99 in a hundred took at most.
    pub p99_ms: Option<f64>,
    /// The exceptions, each counted once.
    pub exceptions: u64,
}

/// What the scorecard makes of a new release (`CanaryVerdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseVerdict {
    /// As good as the old one.
    Pass,
    /// Somewhat worse.
    Marginal,
    /// Worse.
    Fail,
    /// Too few requests to tell.
    InsufficientData,
}

impl ReleaseVerdict {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "Pass",
            Self::Marginal => "Marginal",
            Self::Fail => "Fail",
            Self::InsufficientData => "InsufficientData",
        }
    }
}

/// What one release had to do in the window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReleaseTraffic {
    /// Its requests.
    pub requests: u64,
    /// How many of them failed.
    pub failed: u64,
    /// Its exceptions.
    pub exceptions: u64,
}

/// Something the new release does worse than the old one.
#[derive(Debug, Clone)]
pub struct WorseMetric {
    /// The metric's id, such as `error_rate`.
    pub id: String,
    /// How much worse, in words.
    pub explanation: String,
}

/// Two releases beside each other (`CanaryEvaluationReport`).
#[derive(Debug, Clone)]
pub struct ReleaseComparison {
    /// What the scorecard makes of it.
    pub verdict: ReleaseVerdict,
    /// From 0 to 100.
    pub score: f64,
    /// The lowest score that passes.
    pub pass_threshold: f64,
    /// The metrics that fail a release on their own, and did.
    pub critical_failures: Vec<String>,
    /// Those of them there was too little data for.
    pub critical_without_data: Vec<String>,
    /// All that got worse.
    pub worse: Vec<WorseMetric>,
    /// What the old release had to do.
    pub baseline: ReleaseTraffic,
    /// What the new one had to do.
    pub canary: ReleaseTraffic,
    /// The scorecard in words.
    pub summary: String,
}

/// The requests that were read.
#[derive(Debug, Clone)]
pub enum ObservedRequests {
    /// Those of the service as a whole.
    OfService(ServiceRequests),
    /// Those of two releases of it.
    OfReleases(ReleaseComparison),
}

/// An SLO of the service (`ServiceSloHealthSnapshot`).
#[derive(Debug, Clone)]
pub struct SloObservation {
    /// Its name.
    pub name: String,
    /// Whether nothing of its error budget is left.
    pub is_budget_exhausted: bool,
    /// Whether its error budget policy lets the service be deployed.
    pub are_deployments_allowed: bool,
    /// The tier of that policy it is in.
    pub policy_tier: Option<String>,
    /// How fast its budget burnt in the window; none when it was never measured.
    pub burn_rate: Option<f64>,
}

/// A monitor of the service (`ServiceMonitorHealthSnapshot`).
#[derive(Debug, Clone)]
pub struct MonitorObservation {
    /// Its name.
    pub name: String,
    /// The name of the status it is in.
    pub status_name: String,
    /// Whether that status is a good one.
    pub is_operational: bool,
}

/// What was read of a service.
#[derive(Debug, Clone)]
pub struct ProductionHealthSnapshot {
    /// The service.
    pub service_id: Uuid,
    /// Its name.
    pub service_name: String,
    /// Its requests.
    pub requests: ObservedRequests,
    /// Its SLOs, when they were asked for.
    pub slos: Vec<SloObservation>,
    /// Its monitors, when they were asked for.
    pub monitors: Vec<MonitorObservation>,
}

/// Reads how a service does in production.
#[async_trait]
pub trait ProductionHealthReader: Send + Sync + Debug {
    /// What `query` asks for, as far as `caller` may read it; none when the project has no such
    /// service, or has archived it. An error is something that could not be read, and its words are
    /// shown to whoever looks at the run.
    async fn read_health(
        &self,
        query: &ProductionHealthQuery,
        caller: &InteractionProps,
    ) -> Result<Option<ProductionHealthSnapshot>, WorkflowError>;
}

/// Runs the step. It fails nothing: whatever stops it goes on at "Regressed", with why.
pub(crate) async fn run_verify_production_health(
    args: &Map<String, Value>,
    reader: Option<&dyn ProductionHealthReader>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let mode = mode_of(args);
    let settings = match Settings::read(args) {
        Ok(settings) => settings,
        Err(refusal) => return Ok(stopped(mode, "validation_error", &refusal, ctx)),
    };
    let window = Window {
        start: ctx.now - Duration::minutes(settings.window_minutes),
        end: ctx.now,
    };
    let judgement = match read(&settings, &window, reader, ctx).await {
        Ok(Some(snapshot)) => settings.judge(&snapshot, &window),
        Ok(None) => settings.without_service(ctx.project_id),
        Err(error) => return Ok(stopped(mode, "read_error", &error.to_string(), ctx)),
    };
    ctx.logs.push(judgement.summary.clone());
    Ok(judgement.into_outcome(mode))
}

async fn read(
    settings: &Settings,
    window: &Window,
    reader: Option<&dyn ProductionHealthReader>,
    ctx: &ComponentRunContext<'_>,
) -> Result<Option<ProductionHealthSnapshot>, WorkflowError> {
    let reader = reader.ok_or_else(|| {
        WorkflowError::ServiceUnavailable(
            "This server is not set up to read how a service does in production.".to_string(),
        )
    })?;
    let grant = ctx
        .principal
        .grant()
        .map_err(WorkflowError::NotAuthorized)?;
    let query = ProductionHealthQuery {
        project_id: ctx.project_id.to_string(),
        service_id: settings.service_id,
        start: window.start,
        end: window.end,
        versions: settings.versions.clone(),
        check_slos: settings.check_slos,
        check_monitors: settings.check_monitors,
    };
    reader
        .read_health(&query, &ctx.principal.props(&grant))
        .await
}

/// The way on for a step that could not judge: a setting was refused, or something could not be read.
fn stopped(
    mode: &str,
    kind: &str,
    reason: &str,
    ctx: &mut ComponentRunContext<'_>,
) -> ComponentRunOutcome {
    let reason = utf16_prefix(reason, LONGEST_FAILURE);
    ctx.logs
        .push(format!("Production health verification failed: {reason}"));
    Judgement {
        is_healthy: false,
        score: 0.0,
        verdict: "Error",
        summary: reason.to_string(),
        breaches: vec![json!({ "kind": kind, "message": reason })],
        metrics: json!({ "projectId": ctx.project_id }),
    }
    .into_outcome(mode)
}

const CANARY_MODE: &str = "canary";
const SERVICE_MODE: &str = "single-service";

/// The mode a step was set up in, whatever stops it: comparing releases as soon as it names one
/// (`getProductionHealthMode`).
fn mode_of(args: &Map<String, Value>) -> &'static str {
    let is_given = |id: &str| match args.get(id) {
        None | Some(Value::Null) => false,
        Some(Value::String(version)) => !trim(version).is_empty(),
        Some(_) => true,
    };
    if is_given("baseline-version") || is_given("canary-version") {
        CANARY_MODE
    } else {
        SERVICE_MODE
    }
}

struct Window {
    start: DateTime<Utc>,
    end: DateTime<Utc>,
}

/// What a step checks and how (`ProductionHealthSettings`).
struct Settings {
    service_id: Uuid,
    /// The service as the step names it.
    service: String,
    window_minutes: i64,
    versions: Option<ComparedVersions>,
    max_error_rate_percent: f64,
    max_p99_ms: Option<f64>,
    max_exception_rate_percent: Option<f64>,
    check_slos: bool,
    max_slo_burn_rate: f64,
    check_monitors: bool,
    allows_missing_data: bool,
}

/// What a number of the settings may be.
#[derive(Clone, Copy)]
enum Allowed {
    /// From the one to the other.
    Between(f64, f64),
    /// The same, without a fraction.
    Whole(f64, f64),
    Above(f64),
}

/// A text of the settings, without the spaces around it (`readOptionalString`).
fn text(args: &Map<String, Value>, id: &str, label: &str) -> Result<String, String> {
    match args.get(id) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(text)) => Ok(trim(text).to_string()),
        Some(_) => Err(format!("{label} must be text.")),
    }
}

/// A number of the settings, or none when it is left empty (`readOptionalNumber`).
fn number_in(
    args: &Map<String, Value>,
    id: &str,
    label: &str,
    allowed: Allowed,
) -> Result<Option<f64>, String> {
    let value = match args.get(id) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Number(value)) => value.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) if trim(text).is_empty() => return Ok(None),
        Some(Value::String(text)) => number(trim(text)),
        Some(_) => return Err(format!("{label} must be a number.")),
    };
    if !value.is_finite() {
        return Err(format!("{label} must be a valid number."));
    }
    match allowed {
        Allowed::Whole(..) if value.fract() != 0.0 => {
            Err(format!("{label} must be a whole number."))
        }
        Allowed::Between(least, _) | Allowed::Whole(least, _) if value < least => Err(format!(
            "{label} must be at least {}.",
            number_to_string(least)
        )),
        Allowed::Between(_, most) | Allowed::Whole(_, most) if value > most => Err(format!(
            "{label} must be at most {}.",
            number_to_string(most)
        )),
        Allowed::Above(limit) if value <= limit => Err(format!(
            "{label} must be greater than {}.",
            number_to_string(limit)
        )),
        _ => Ok(Some(value)),
    }
}

/// A switch of the settings, or none when it is left empty (`readOptionalBoolean`).
fn switch(args: &Map<String, Value>, id: &str, label: &str) -> Result<Option<bool>, String> {
    match args.get(id) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(is_on)) => Ok(Some(*is_on)),
        Some(Value::String(text)) => match text.as_str() {
            "" => Ok(None),
            "true" => Ok(Some(true)),
            "false" => Ok(Some(false)),
            _ => Err(format!("{label} must be true or false.")),
        },
        Some(_) => Err(format!("{label} must be true or false.")),
    }
}

/// The releases a step compares: both or neither, and not the same one twice (`checkSettings`).
fn versions(baseline: String, canary: String) -> Result<Option<ComparedVersions>, String> {
    if baseline.is_empty() != canary.is_empty() {
        return Err("Provide both Baseline Version and Canary Version for canary cohort comparison, or leave both empty for single-service health verification.".to_string());
    }
    if baseline.is_empty() {
        return Ok(None);
    }
    if utf16_len(&baseline) > LONGEST_VERSION || utf16_len(&canary) > LONGEST_VERSION {
        return Err(format!(
            "Version strings must be at most {LONGEST_VERSION} characters."
        ));
    }
    if baseline == canary {
        return Err("Baseline Version and Canary Version must be different versions.".to_string());
    }
    Ok(Some(ComparedVersions { baseline, canary }))
}

impl Settings {
    /// The step's settings, or what is wrong with the first bad one.
    fn read(args: &Map<String, Value>) -> Result<Self, String> {
        let service = text(args, "service-id", "Service ID")?;
        if service.is_empty() {
            return Err("Service ID is required.".to_string());
        }
        let service_id = Some(&service)
            .filter(|id| is_uuid(id))
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| format!("Service ID must be a valid service ID: \"{service}\"."))?;
        let (shortest, longest) = WINDOW_MINUTES;
        let window_minutes = number_in(
            args,
            "window-minutes",
            "Window (Minutes)",
            Allowed::Whole(shortest, longest),
        )?
        .unwrap_or(DEFAULT_WINDOW_MINUTES) as i64;
        let baseline = text(args, "baseline-version", "Baseline Version")?;
        let canary = text(args, "canary-version", "Canary Version")?;
        let percent = Allowed::Between(0.0, 100.0);
        let max_error_rate_percent = number_in(
            args,
            "max-error-rate-percent",
            "Max Error Rate (%)",
            percent,
        )?
        .unwrap_or(DEFAULT_MAX_ERROR_RATE_PERCENT);
        let max_p99_ms = number_in(
            args,
            "max-p99-latency-ms",
            "Max P99 Latency (ms)",
            Allowed::Above(0.0),
        )?;
        let max_exception_rate_percent = number_in(
            args,
            "max-exception-rate-percent",
            "Max Exception Rate (%)",
            percent,
        )?;
        let check_slos = switch(args, "check-slos", "Check SLOs")?.unwrap_or(false);
        let max_slo_burn_rate = number_in(
            args,
            "max-slo-burn-rate",
            "Max SLO Burn Rate",
            Allowed::Above(0.0),
        )?
        .unwrap_or(DEFAULT_MAX_SLO_BURN_RATE);
        let check_monitors = switch(args, "check-monitors", "Check Monitors")?.unwrap_or(false);
        let is_allowed = switch(args, "allow-insufficient-data", "Allow Insufficient Data")?;
        // The same said the other way round, as a caller of the API may.
        let allows_missing_data = is_allowed == Some(true)
            || switch(
                args,
                "fail-on-insufficient-data",
                "Fail on Insufficient Data",
            )? == Some(false);
        Ok(Self {
            service_id,
            service,
            window_minutes,
            versions: versions(baseline, canary)?,
            max_error_rate_percent,
            max_p99_ms,
            max_exception_rate_percent,
            check_slos,
            max_slo_burn_rate,
            check_monitors,
            allows_missing_data,
        })
    }
}

/// One thing that is wrong (`ProductionHealthBreach`).
struct Breach {
    kind: &'static str,
    /// What it is about: a figure, an SLO or a monitor.
    metric: String,
    /// What was found, and what is allowed.
    figures: Option<(Value, Value)>,
    message: String,
    /// What it takes off the score.
    penalty: f64,
}

impl Breach {
    fn json(&self) -> Value {
        let mut breach = json!({
            "kind": self.kind,
            "metric": self.metric,
            "message": self.message,
        });
        if let Some((observed, threshold)) = &self.figures {
            breach["observed"] = observed.clone();
            breach["threshold"] = threshold.clone();
        }
        breach
    }
}

fn penalty(breaches: &[Breach]) -> f64 {
    breaches.iter().map(|breach| breach.penalty).sum()
}

fn messages(breaches: &[Breach]) -> String {
    let messages: Vec<&str> = breaches
        .iter()
        .map(|breach| breach.message.as_str())
        .collect();
    messages.join(" ")
}

/// `Math.round`.
fn round(value: f64) -> f64 {
    (value + 0.5).floor()
}

fn round_to(value: f64, decimals: i32) -> f64 {
    let factor = 10_f64.powi(decimals);
    round(value * factor) / factor
}

/// `value` to at most `decimals` decimals, as a person reads it.
fn figure(value: f64, decimals: i32) -> String {
    number_to_string(round_to(value, decimals))
}

/// A score from 0 to 100 (`clampScore`).
fn score(value: f64) -> f64 {
    if value.is_finite() {
        round(value).clamp(0.0, 100.0)
    } else {
        0.0
    }
}

fn plural(count: usize) -> &'static str {
    if count == 1 {
        ""
    } else {
        "s"
    }
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `part` in a hundred of `whole`.
fn percent_of(part: u64, whole: u64) -> f64 {
    round_to(part as f64 / whole as f64 * 100.0, 4)
}

/// What the step says and where the run goes on.
struct Judgement {
    is_healthy: bool,
    score: f64,
    verdict: &'static str,
    summary: String,
    breaches: Vec<Value>,
    metrics: Value,
}

impl Judgement {
    fn into_outcome(self, mode: &str) -> ComponentRunOutcome {
        let port = if self.is_healthy {
            "healthy"
        } else {
            "regressed"
        };
        ComponentRunOutcome {
            return_values: json!({
                "health-score": json_number(self.score),
                "verdict": self.verdict,
                "summary": self.summary,
                "metrics": self.metrics,
                "mode": mode,
                "breaches": self.breaches,
            })
            .into(),
            execute_port: port.to_string(),
            execute_port_reason: Some(self.summary),
            suspend_for_ms: None,
            reenter_current_component_on_resume: false,
        }
    }
}

const HEALTHY: &str = "Healthy";
const REGRESSED: &str = "Regressed";
const INSUFFICIENT_DATA: &str = "InsufficientData";

/// What is wrong with the service's SLOs (`evaluateSloSnapshots`).
fn slo_breaches(slos: &[SloObservation], max_burn_rate: f64) -> Vec<Breach> {
    let mut breaches = Vec::new();
    for slo in slos {
        let name = &slo.name;
        let mut add = |kind, observed: Value, threshold: Value, message, penalty| {
            breaches.push(Breach {
                kind,
                metric: name.clone(),
                figures: Some((observed, threshold)),
                message,
                penalty,
            });
        };
        if !slo.are_deployments_allowed {
            let (observed, message) = match slo.policy_tier.as_deref().filter(|t| !t.is_empty()) {
                Some(tier) => (
                    tier,
                    format!("SLO \"{name}\" froze deployments (policy tier \"{tier}\")."),
                ),
                None => (
                    "frozen",
                    format!("SLO \"{name}\" froze deployments via its error budget policy."),
                ),
            };
            add(
                "slo_deployment_freeze",
                json!(observed),
                json!("deploymentsAllowed=true"),
                message,
                40.0,
            );
        }
        if slo.is_budget_exhausted {
            add(
                "slo_budget_exhausted",
                json!("Budget Exhausted"),
                json!("Healthy"),
                format!("SLO \"{name}\" has exhausted its error budget."),
                35.0,
            );
        }
        if let Some(rate) = slo
            .burn_rate
            .filter(|rate| rate.is_finite() && *rate > max_burn_rate)
        {
            add(
                "slo_burn_rate",
                json_number(round_to(rate, 3)),
                json_number(max_burn_rate),
                format!(
                    "SLO \"{name}\" burn rate is {}x (max allowed {}x).",
                    figure(rate, 2),
                    number_to_string(max_burn_rate)
                ),
                35.0,
            );
        }
    }
    breaches
}

/// Which of the service's monitors are in a bad status (`evaluateMonitorSnapshots`).
fn monitor_breaches(monitors: &[MonitorObservation]) -> Vec<Breach> {
    monitors
        .iter()
        .filter(|monitor| !monitor.is_operational)
        .map(|monitor| Breach {
            kind: "monitor_unhealthy",
            metric: monitor.name.clone(),
            figures: Some((json!(monitor.status_name), json!("Operational"))),
            message: format!(
                "Monitor \"{}\" is in non-operational state \"{}\".",
                monitor.name, monitor.status_name
            ),
            penalty: 35.0,
        })
        .collect()
}

impl Settings {
    /// The answer for a service the project does not have, or has archived.
    fn without_service(&self, project_id: &str) -> Judgement {
        let message = format!("Service {} was not found in this project.", self.service);
        Judgement {
            is_healthy: false,
            score: 0.0,
            verdict: "Error",
            breaches: vec![json!({
                "kind": "validation_error",
                "metric": "service_id",
                "observed": self.service,
                "message": message,
            })],
            metrics: json!({
                "projectId": project_id,
                "serviceId": self.service,
                "windowMinutes": self.window_minutes,
            }),
            summary: message,
        }
    }

    /// Judges what was read (`ProductionHealthVerifier.verify`).
    fn judge(&self, snapshot: &ProductionHealthSnapshot, window: &Window) -> Judgement {
        let mut of_slos_and_monitors = slo_breaches(&snapshot.slos, self.max_slo_burn_rate);
        of_slos_and_monitors.extend(monitor_breaches(&snapshot.monitors));
        let mut judgement = match &snapshot.requests {
            ObservedRequests::OfReleases(comparison) => {
                self.judge_releases(&snapshot.service_name, comparison, of_slos_and_monitors)
            }
            ObservedRequests::OfService(requests) => {
                self.judge_service(snapshot, requests, of_slos_and_monitors)
            }
        };
        // Both put their figures into an object, so indexing it inserts.
        let metrics = &mut judgement.metrics;
        metrics["serviceId"] = json!(snapshot.service_id.to_string());
        metrics["serviceName"] = json!(snapshot.service_name);
        metrics["windowMinutes"] = json!(self.window_minutes);
        metrics["startTime"] = json!(iso(window.start));
        metrics["endTime"] = json!(iso(window.end));
        metrics["slosChecked"] = json!(snapshot.slos.len());
        metrics["monitorsChecked"] = json!(snapshot.monitors.len());
        judgement
    }

    /// The new release beside the old one, by the scorecard, and what else is wrong.
    fn judge_releases(
        &self,
        name: &str,
        comparison: &ReleaseComparison,
        elsewhere: Vec<Breach>,
    ) -> Judgement {
        let (baseline, canary) = self.versions.as_ref().map_or(("", ""), |versions| {
            (versions.baseline.as_str(), versions.canary.as_str())
        });
        let lacks_data = comparison.verdict == ReleaseVerdict::InsufficientData;
        let is_all_else_well = elsewhere.is_empty();
        let taken_off = penalty(&elsewhere);
        let mut breaches = elsewhere;
        breaches.extend(self.release_breaches(comparison, (baseline, canary)));

        let base = match (lacks_data, self.allows_missing_data) {
            (false, _) => comparison.score,
            (true, true) => 100.0,
            (true, false) => 0.0,
        };
        let score = score(base - taken_off);
        let (verdict, is_healthy) = if lacks_data && is_all_else_well {
            (INSUFFICIENT_DATA, self.allows_missing_data)
        } else if breaches.is_empty() {
            (HEALTHY, true)
        } else {
            (REGRESSED, false)
        };
        let minutes = self.window_minutes;
        let summary = if !is_healthy {
            format!(
                "Service {name} failed verification ({} issue{}): {}",
                breaches.len(),
                plural(breaches.len()),
                messages(&breaches)
            )
        } else if lacks_data {
            format!("Insufficient canary telemetry for {name} ({baseline} vs {canary}) over the last {minutes}m; continuing as healthy because Allow Insufficient Data is enabled.")
        } else {
            format!("Service {name} canary {canary} passed against baseline {baseline} (score {}/100) over the last {minutes}m.", number_to_string(score))
        };
        let metrics = json!({
            "canary": {
                "baselineVersion": baseline,
                "canaryVersion": canary,
                "verdict": comparison.verdict.as_str(),
                "score": json_number(comparison.score),
                "passThreshold": json_number(comparison.pass_threshold),
                "criticalFailures": comparison.critical_failures,
                "insufficientCriticalMetrics": comparison.critical_without_data,
                "cohortTraffic": {
                    "baselineSpanCount": comparison.baseline.requests,
                    "canarySpanCount": comparison.canary.requests,
                    "baselineErrorSpanCount": comparison.baseline.failed,
                    "canaryErrorSpanCount": comparison.canary.failed,
                    "baselineExceptionCount": comparison.baseline.exceptions,
                    "canaryExceptionCount": comparison.canary.exceptions,
                },
                "summary": comparison.summary,
            },
        });
        Judgement {
            is_healthy,
            score,
            verdict,
            summary,
            breaches: breaches.iter().map(Breach::json).collect(),
            metrics,
        }
    }

    /// What the scorecard holds against the new release.
    fn release_breaches(
        &self,
        comparison: &ReleaseComparison,
        (baseline, canary): (&str, &str),
    ) -> Vec<Breach> {
        let found = json_number(comparison.score);
        let needed = json_number(comparison.pass_threshold);
        let breach = |kind, metric: &str, figures, message| Breach {
            kind,
            metric: metric.to_string(),
            figures,
            message,
            // The score is the scorecard's own already.
            penalty: 0.0,
        };
        match comparison.verdict {
            ReleaseVerdict::Pass => Vec::new(),
            ReleaseVerdict::Fail if comparison.worse.is_empty() => vec![breach(
                "canary_regression",
                "canary_score",
                Some((found, needed)),
                comparison.summary.clone(),
            )],
            ReleaseVerdict::Fail => comparison
                .worse
                .iter()
                .map(|metric| {
                    breach(
                        "canary_regression",
                        &metric.id,
                        None,
                        metric.explanation.clone(),
                    )
                })
                .collect(),
            ReleaseVerdict::Marginal => {
                let message = format!(
                    "Canary score {} is marginal (below pass threshold {}). {}",
                    number_to_string(comparison.score),
                    number_to_string(comparison.pass_threshold),
                    comparison.summary
                );
                vec![breach(
                    "canary_marginal",
                    "canary_score",
                    Some((found, needed)),
                    message,
                )]
            }
            ReleaseVerdict::InsufficientData if self.allows_missing_data => Vec::new(),
            ReleaseVerdict::InsufficientData => {
                let message = format!(
                    "Insufficient telemetry for canary comparison between \"{baseline}\" and \"{canary}\": {}",
                    comparison.summary
                );
                vec![breach("insufficient_data", "canary_traffic", None, message)]
            }
        }
    }

    /// The service's requests by the step's limits, and what else is wrong.
    fn judge_service(
        &self,
        snapshot: &ProductionHealthSnapshot,
        requests: &ServiceRequests,
        elsewhere: Vec<Breach>,
    ) -> Judgement {
        let was_used = requests.total > 0;
        let error_rate = was_used.then(|| percent_of(requests.failed, requests.total));
        let exception_rate = was_used.then(|| percent_of(requests.exceptions, requests.total));
        let or_null = |value: Option<f64>| value.map_or(Value::Null, json_number);
        let latency = |value: Option<f64>| or_null(value.map(|value| round_to(value, 2)));
        let metrics = json!({
            "totalSpans": requests.total,
            "errorSpans": requests.failed,
            "errorRatePercent": or_null(error_rate),
            "p50LatencyMs": latency(requests.p50_ms),
            "p95LatencyMs": latency(requests.p95_ms),
            "p99LatencyMs": latency(requests.p99_ms),
            "exceptionCount": requests.exceptions,
            "exceptionRatePercent": or_null(exception_rate),
        });
        if !was_used && snapshot.slos.is_empty() && snapshot.monitors.is_empty() {
            return self.without_anything(&snapshot.service_name, metrics);
        }

        let mut breaches = Vec::new();
        if let (Some(error_rate), Some(exception_rate)) = (error_rate, exception_rate) {
            breaches = self.request_breaches(requests, error_rate, exception_rate);
        }
        breaches.extend(elsewhere);
        let score = score(100.0 - penalty(&breaches));
        let is_healthy = breaches.is_empty();
        let shown_score = number_to_string(score);
        let (name, minutes) = (&snapshot.service_name, self.window_minutes);
        let summary = if is_healthy {
            let checked = healthy_details(snapshot, requests, error_rate);
            format!("Service {name} is healthy over the last {minutes}m (score {shown_score}/100): {checked}.")
        } else {
            format!(
                "Service {name} regressed over the last {minutes}m (score {shown_score}/100): {}",
                messages(&breaches)
            )
        };
        Judgement {
            is_healthy,
            score,
            verdict: if is_healthy { HEALTHY } else { REGRESSED },
            summary,
            breaches: breaches.iter().map(Breach::json).collect(),
            metrics,
        }
    }

    /// The answer when nothing at all was found to judge the service by.
    fn without_anything(&self, name: &str, metrics: Value) -> Judgement {
        let slos = if self.check_slos { ", active SLOs" } else { "" };
        let monitors = if self.check_monitors {
            ", or active monitors"
        } else {
            ""
        };
        let message = format!(
            "No span telemetry{slos}{monitors} found for service {name} in the last {}m.",
            self.window_minutes
        );
        let is_healthy = self.allows_missing_data;
        let (score, breaches, goes_on) = if is_healthy {
            let goes_on = "Continuing on Healthy because Allow Insufficient Data is enabled.";
            (100.0, Vec::new(), goes_on)
        } else {
            let breach = json!({
                "kind": "insufficient_data",
                "metric": "spans",
                "observed": 0,
                "threshold": 1,
                "message": message,
            });
            (0.0, vec![breach], "Failing closed to Regressed.")
        };
        Judgement {
            is_healthy,
            score,
            verdict: INSUFFICIENT_DATA,
            summary: format!("{message} {goes_on}"),
            breaches,
            metrics,
        }
    }

    /// Which of the step's limits the service's requests broke (`evaluateSingleServiceTelemetry`).
    fn request_breaches(
        &self,
        requests: &ServiceRequests,
        error_rate: f64,
        exception_rate: f64,
    ) -> Vec<Breach> {
        let mut breaches = Vec::new();
        let limit = self.max_error_rate_percent;
        if error_rate > limit {
            let excess = if limit > 0.0 {
                (error_rate - limit) / limit
            } else {
                1.0
            };
            breaches.push(Breach {
                kind: "error_rate",
                metric: "error_rate_percent".to_string(),
                figures: Some((json_number(error_rate), json_number(limit))),
                message: format!(
                    "Span error rate {}% exceeds maximum {}% ({}/{} spans).",
                    figure(error_rate, 2),
                    number_to_string(limit),
                    requests.failed,
                    requests.total
                ),
                penalty: round(35.0 + excess * 20.0).clamp(35.0, 60.0),
            });
        }
        let too_slow = self
            .max_p99_ms
            .zip(requests.p99_ms)
            .filter(|(limit, took)| took > limit);
        if let Some((limit, took)) = too_slow {
            breaches.push(Breach {
                kind: "p99_latency",
                metric: "p99_latency_ms".to_string(),
                figures: Some((json_number(round_to(took, 2)), json_number(limit))),
                message: format!(
                    "Span p99 latency {}ms exceeds maximum {}ms.",
                    figure(took, 2),
                    number_to_string(limit)
                ),
                penalty: 30.0,
            });
        }
        if let Some(limit) = self
            .max_exception_rate_percent
            .filter(|limit| exception_rate > *limit)
        {
            breaches.push(Breach {
                kind: "exception_rate",
                metric: "exception_rate_percent".to_string(),
                figures: Some((json_number(exception_rate), json_number(limit))),
                message: format!(
                    "Exception rate {}% exceeds maximum {}% ({} exceptions across {} spans).",
                    figure(exception_rate, 2),
                    number_to_string(limit),
                    requests.exceptions,
                    requests.total
                ),
                penalty: 30.0,
            });
        }
        breaches
    }
}

/// What a healthy service was found healthy by.
fn healthy_details(
    snapshot: &ProductionHealthSnapshot,
    requests: &ServiceRequests,
    error_rate: Option<f64>,
) -> String {
    let mut details = Vec::new();
    if let Some(error_rate) = error_rate {
        let latency = requests
            .p99_ms
            .map(|took| format!(", p99 {}ms", figure(took, 1)))
            .unwrap_or_default();
        details.push(format!(
            "{} spans ({}% error rate{latency})",
            requests.total,
            figure(error_rate, 2)
        ));
    }
    let (slos, monitors) = (snapshot.slos.len(), snapshot.monitors.len());
    if slos > 0 {
        details.push(format!("{slos} SLO{} healthy", plural(slos)));
    }
    if monitors > 0 {
        details.push(format!(
            "{monitors} monitor{} operational",
            plural(monitors)
        ));
    }
    details.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_step_context::StepHarness;

    /// What Node's step answered at `9d77202ce4e`, for many settings and reads: its own code and
    /// scorecard, given what a case says was read.
    const NODE: &str = include_str!("../tests/fixtures/node_production_health.json");

    type Tested = Result<(), Box<dyn std::error::Error>>;

    /// Answers what a case of the fixture says was read.
    #[derive(Debug)]
    struct Given {
        reads: Value,
        /// The service every case but one has.
        service_id: Uuid,
    }

    fn count(value: &Value) -> u64 {
        value.as_u64().unwrap_or_default()
    }

    fn words(value: &Value) -> String {
        value.as_str().unwrap_or_default().to_string()
    }

    fn each<T>(rows: &Value, read: impl Fn(&Value) -> T) -> Vec<T> {
        rows.as_array().into_iter().flatten().map(read).collect()
    }

    fn comparison(read: &Value) -> ReleaseComparison {
        let traffic = &read["cohortTraffic"];
        let of = |release: &str| ReleaseTraffic {
            requests: count(&traffic[format!("{release}SpanCount")]),
            failed: count(&traffic[format!("{release}ErrorSpanCount")]),
            exceptions: count(&traffic[format!("{release}ExceptionCount")]),
        };
        ReleaseComparison {
            verdict: match read["verdict"].as_str() {
                Some("Pass") => ReleaseVerdict::Pass,
                Some("Marginal") => ReleaseVerdict::Marginal,
                Some("Fail") => ReleaseVerdict::Fail,
                _ => ReleaseVerdict::InsufficientData,
            },
            score: read["score"].as_f64().unwrap_or(f64::NAN),
            pass_threshold: read["passThreshold"].as_f64().unwrap_or(f64::NAN),
            critical_failures: each(&read["criticalFailures"], words),
            critical_without_data: each(&read["insufficientCriticalMetrics"], words),
            worse: each(&read["worse"], |metric| WorseMetric {
                id: words(&metric["id"]),
                explanation: words(&metric["explanation"]),
            }),
            baseline: of("baseline"),
            canary: of("canary"),
            summary: words(&read["summary"]),
        }
    }

    impl Given {
        fn requests(&self) -> ServiceRequests {
            let spans = &self.reads["spans"];
            ServiceRequests {
                total: count(&spans["totalSpans"]),
                failed: count(&spans["errorSpans"]),
                p50_ms: spans["p50LatencyMs"].as_f64(),
                p95_ms: spans["p95LatencyMs"].as_f64(),
                p99_ms: spans["p99LatencyMs"].as_f64(),
                exceptions: count(&self.reads["exceptions"]),
            }
        }

        fn slos(&self) -> Vec<SloObservation> {
            each(&self.reads["slos"], |slo| SloObservation {
                name: words(&slo["name"]),
                is_budget_exhausted: slo["sloStatus"] == "Budget Exhausted",
                are_deployments_allowed: slo["deploymentsAllowed"] != false,
                policy_tier: slo["errorBudgetPolicyTierName"]
                    .as_str()
                    .map(str::to_string),
                burn_rate: slo["burnRate"].as_f64(),
            })
        }

        fn monitors(&self) -> Vec<MonitorObservation> {
            each(&self.reads["monitors"], |monitor| MonitorObservation {
                name: words(&monitor["name"]),
                status_name: words(&monitor["statusName"]),
                is_operational: monitor["isOperational"] == true,
            })
        }
    }

    #[async_trait]
    impl ProductionHealthReader for Given {
        async fn read_health(
            &self,
            query: &ProductionHealthQuery,
            _caller: &InteractionProps,
        ) -> Result<Option<ProductionHealthSnapshot>, WorkflowError> {
            if self.reads["failing"].is_string() {
                return Err(WorkflowError::ServiceUnavailable(
                    "Telemetry storage is not answering right now. Try again in a few seconds."
                        .to_string(),
                ));
            }
            // A case names its service only to say that there is none.
            if self.reads.get("service").is_some() {
                return Ok(None);
            }
            Ok(Some(ProductionHealthSnapshot {
                service_id: self.service_id,
                service_name: "checkout".to_string(),
                requests: match query.versions {
                    Some(_) => ObservedRequests::OfReleases(comparison(&self.reads["comparison"])),
                    None => ObservedRequests::OfService(self.requests()),
                },
                slos: if query.check_slos {
                    self.slos()
                } else {
                    Vec::new()
                },
                monitors: if query.check_monitors {
                    self.monitors()
                } else {
                    Vec::new()
                },
            }))
        }
    }

    #[tokio::test]
    async fn the_step_answers_as_nodes_does() -> Tested {
        let node: Value = serde_json::from_str(NODE)?;
        let project_id = words(&node["projectId"]);
        let now: DateTime<Utc> = words(&node["now"]).parse()?;
        let cases = node["cases"].as_array().ok_or("cases")?;
        assert!(cases.len() > 130, "{} cases", cases.len());
        let mut differ = Vec::new();
        for case in cases {
            let args = case["args"].as_object().ok_or("args")?;
            let reader = Given {
                reads: case["reads"].clone(),
                service_id: Uuid::parse_str("c4000000-0000-4000-8000-000000000002")?,
            };
            let mut harness = StepHarness::new();
            let mut ctx = harness.context();
            ctx.project_id = &project_id;
            ctx.now = now;
            let outcome = run_verify_production_health(args, Some(&reader), &mut ctx).await?;
            let answer = json!({
                "port": outcome.execute_port,
                "reason": outcome.execute_port_reason,
                "logs": &ctx.logs[..],
                "returnValues": outcome.return_values,
            });
            if answer != case["answer"] {
                differ.push(format!(
                    "{}\n  Node: {}\n  Rust: {answer}",
                    case["name"], case["answer"]
                ));
            }
        }
        assert!(
            differ.is_empty(),
            "{} of {} cases differ:\n{}",
            differ.len(),
            cases.len(),
            differ.join("\n")
        );
        Ok(())
    }

    #[tokio::test]
    async fn routes_healthy_and_regressed_based_on_error_rate_and_monitors() -> Tested {
        let mut harness = StepHarness::new();
        let service_id = Uuid::new_v4();
        let args = json!({
            "service-id": service_id,
            "window-minutes": 15,
            "max-error-rate-percent": 2.0,
            "max-p99-latency-ms": 500,
            "check-monitors": true
        });
        let args = args.as_object().ok_or("args")?;
        let read = |failed: u64, p99: f64, status: &str, is_operational: bool| Given {
            reads: json!({
                "spans": { "totalSpans": 1000, "errorSpans": failed, "p99LatencyMs": p99 },
                "exceptions": 1,
                "monitors": [
                    { "name": "API", "statusName": status, "isOperational": is_operational }
                ],
            }),
            service_id,
        };

        let good = read(4, 120.0, "Operational", true);
        let outcome =
            run_verify_production_health(args, Some(&good), &mut harness.context()).await?;
        assert_eq!(outcome.execute_port, "healthy");
        assert_eq!(outcome.return_values["verdict"], json!("Healthy"));
        assert_eq!(outcome.return_values["health-score"], json!(100));

        let bad = read(85, 820.0, "Offline", false);
        let outcome =
            run_verify_production_health(args, Some(&bad), &mut harness.context()).await?;
        assert_eq!(outcome.execute_port, "regressed");
        assert_eq!(outcome.return_values["verdict"], json!("Regressed"));
        let breaches = outcome.return_values["breaches"].as_array().map(<[_]>::len);
        assert_eq!(breaches, Some(3));
        Ok(())
    }

    #[tokio::test]
    async fn a_server_that_cannot_read_health_says_so() -> Tested {
        let mut harness = StepHarness::new();
        let args = json!({ "service-id": Uuid::new_v4(), "allow-insufficient-data": true });
        let args = args.as_object().ok_or("args")?;
        let outcome = run_verify_production_health(args, None, &mut harness.context()).await?;
        assert_eq!(outcome.execute_port, "regressed");
        assert_eq!(outcome.return_values["verdict"], json!("Error"));
        assert_eq!(
            outcome.return_values["breaches"][0]["kind"],
            json!("read_error")
        );
        Ok(())
    }
}
