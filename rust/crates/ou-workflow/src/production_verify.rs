//! `verify-production-health` workflow step.
//!
//! Evaluates a service's live production health in either single-service threshold mode or
//! baseline-vs-canary cohort mode, checking span error rate, p99 latency, exception rate,
//! active SLO burn rates / deployment freezes, and linked monitor status.

use std::fmt::Debug;

use async_trait::async_trait;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::components::{ComponentRunContext, ComponentRunOutcome};
use crate::types::WorkflowError;

/// Default lookback window in minutes (`DEFAULT_PRODUCTION_VERIFY_WINDOW_MINUTES`).
pub const DEFAULT_PRODUCTION_VERIFY_WINDOW_MINUTES: u64 = 10;
/// Minimum lookback window in minutes.
pub const MIN_PRODUCTION_VERIFY_WINDOW_MINUTES: u64 = 1;
/// Maximum lookback window in minutes (24 hours).
pub const MAX_PRODUCTION_VERIFY_WINDOW_MINUTES: u64 = 1_440;
/// Default maximum span error rate percent (`DEFAULT_PRODUCTION_VERIFY_MAX_ERROR_RATE_PERCENT`).
pub const DEFAULT_PRODUCTION_VERIFY_MAX_ERROR_RATE_PERCENT: f64 = 5.0;
/// Default maximum SLO burn rate (`DEFAULT_PRODUCTION_VERIFY_MAX_SLO_BURN_RATE`).
pub const DEFAULT_PRODUCTION_VERIFY_MAX_SLO_BURN_RATE: f64 = 1.0;

/// Validated settings parsed from `verify-production-health` arguments.
#[derive(Debug, Clone)]
pub struct ProductionHealthQuery {
    /// Target project ID.
    pub project_id: String,
    /// Target service UUID.
    pub service_id: String,
    /// Lookback window in minutes (`1..=1440`).
    pub window_minutes: u64,
    /// Optional baseline release version (paired with `canary_version`).
    pub baseline_version: Option<String>,
    /// Optional canary release version (paired with `baseline_version`).
    pub canary_version: Option<String>,
    /// Maximum allowed span error rate percentage (`0..=100`).
    pub max_error_rate_percent: f64,
    /// Optional maximum p99 span latency in milliseconds.
    pub max_p99_latency_ms: Option<f64>,
    /// Optional maximum exception rate percentage (`0..=100`).
    pub max_exception_rate_percent: Option<f64>,
    /// Whether to evaluate linked SLOs.
    pub check_slos: bool,
    /// Maximum allowed SLO burn rate.
    pub max_slo_burn_rate: f64,
    /// Whether to evaluate linked monitors.
    pub check_monitors: bool,
    /// Whether insufficient telemetry should route to `"healthy"` instead of `"regressed"`.
    pub allow_insufficient_data: bool,
}

/// Telemetry & entity metrics for one release cohort (or the whole service).
#[derive(Debug, Clone, Default)]
pub struct CohortMetrics {
    /// Total observed spans in the window.
    pub span_count: u64,
    /// Span error rate percentage (`0.0..=100.0`).
    pub error_rate_percent: f64,
    /// P99 span duration in milliseconds.
    pub p99_latency_ms: f64,
    /// Exception rate percentage of spans (`0.0..=100.0`).
    pub exception_rate_percent: f64,
}

/// SLO health status observed for the target service.
#[derive(Debug, Clone)]
pub struct SloObservation {
    /// SLO name.
    pub name: String,
    /// Observed burn rate multiplier.
    pub burn_rate: f64,
    /// Whether this SLO currently freezes deployments.
    pub deployment_frozen: bool,
}

/// Monitor health observation linked to the target service.
#[derive(Debug, Clone)]
pub struct MonitorObservation {
    /// Monitor name.
    pub name: String,
    /// Current status name (e.g. `"Operational"`, `"Offline"`, `"Degraded"`).
    pub status_name: String,
    /// Whether this monitor status counts as operational.
    pub is_operational: bool,
}

/// Combined live telemetry, SLO, and monitor snapshot returned by a [`ProductionHealthReader`].
#[derive(Debug, Clone, Default)]
pub struct ProductionHealthSnapshot {
    /// Service name (for summary text).
    pub service_name: Option<String>,
    /// Single-service telemetry (used when not running canary mode).
    pub service: Option<CohortMetrics>,
    /// Baseline cohort telemetry (used in canary mode).
    pub baseline: Option<CohortMetrics>,
    /// Canary cohort telemetry (used in canary mode).
    pub canary: Option<CohortMetrics>,
    /// Active SLOs linked to the service.
    pub slos: Vec<SloObservation>,
    /// Active monitors linked to the service.
    pub monitors: Vec<MonitorObservation>,
}

/// Backend trait supplying live ClickHouse / Postgres telemetry for `verify-production-health`.
#[async_trait]
pub trait ProductionHealthReader: Send + Sync + Debug {
    /// Reads telemetry, SLOs, and monitors for `query`.
    async fn read_health(
        &self,
        query: &ProductionHealthQuery,
    ) -> Result<ProductionHealthSnapshot, WorkflowError>;
}

/// Runs `verify-production-health`.
pub async fn run_verify_production_health(
    args: &Map<String, Value>,
    reader: Option<&dyn ProductionHealthReader>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let query = match parse_query(args, ctx.project_id) {
        Ok(q) => q,
        Err(reason) => {
            ctx.logs.push(format!(
                "Verify Production Health validation error: {reason}"
            ));
            return Ok(regressed_error(reason, "single-service"));
        }
    };

    let mode = if query.baseline_version.is_some() && query.canary_version.is_some() {
        "canary"
    } else {
        "single-service"
    };

    let snapshot = match reader {
        Some(live_reader) => match live_reader.read_health(&query).await {
            Ok(snap) => snap,
            Err(err) => {
                let reason = format!("Could not read production health telemetry: {err}");
                ctx.logs.push(reason.clone());
                return Ok(regressed_error(reason, mode));
            }
        },
        None => match read_snapshot_from_model_store(&query, ctx).await {
            Ok(snap) => snap,
            Err(reason) => {
                ctx.logs.push(reason.clone());
                return Ok(regressed_error(reason, mode));
            }
        },
    };

    let eval = evaluate_snapshot(&query, &snapshot);
    ctx.logs.push(eval.summary.clone());

    let port = if eval.is_healthy {
        "healthy"
    } else {
        "regressed"
    };
    Ok(ComponentRunOutcome {
        return_values: json!({
            "health-score": eval.health_score,
            "verdict": eval.verdict,
            "summary": eval.summary,
            "metrics": eval.metrics,
            "mode": eval.mode,
            "breaches": eval.breaches,
        })
        .into(),
        execute_port: port.to_string(),
        execute_port_reason: if eval.is_healthy {
            None
        } else {
            Some(eval.summary)
        },
        suspend_for_ms: None,
        reenter_current_component_on_resume: false,
    })
}

fn regressed_error(reason: String, mode: &str) -> ComponentRunOutcome {
    ComponentRunOutcome {
        return_values: json!({
            "health-score": 0,
            "verdict": "Error",
            "summary": reason,
            "metrics": {},
            "mode": mode,
            "breaches": [{
                "kind": "ValidationOrReadError",
                "message": reason,
            }],
        })
        .into(),
        execute_port: "regressed".to_string(),
        execute_port_reason: Some(reason),
        suspend_for_ms: None,
        reenter_current_component_on_resume: false,
    }
}

fn parse_query(
    args: &Map<String, Value>,
    project_id: &str,
) -> Result<ProductionHealthQuery, String> {
    let service_id_raw = read_optional_str(args, "service-id", "Service ID")?;
    if service_id_raw.is_empty() {
        return Err("Service ID is required.".to_string());
    }
    let service_id = Uuid::parse_str(&service_id_raw)
        .map(|u| u.to_string())
        .map_err(|_| format!("Service ID \"{service_id_raw}\" is not a valid UUID."))?;

    let window_minutes = read_optional_u64(
        args,
        "window-minutes",
        "Window (Minutes)",
        DEFAULT_PRODUCTION_VERIFY_WINDOW_MINUTES,
        MIN_PRODUCTION_VERIFY_WINDOW_MINUTES,
        MAX_PRODUCTION_VERIFY_WINDOW_MINUTES,
    )?;

    let baseline_raw = read_optional_str(args, "baseline-version", "Baseline Version")?;
    let canary_raw = read_optional_str(args, "canary-version", "Canary Version")?;
    let baseline_version = (!baseline_raw.is_empty()).then_some(baseline_raw);
    let canary_version = (!canary_raw.is_empty()).then_some(canary_raw);

    if baseline_version.is_some() != canary_version.is_some() {
        return Err(
            "Both Baseline Version and Canary Version must be provided together for canary scoring."
                .to_string(),
        );
    }

    let max_error_rate_percent = read_optional_f64(
        args,
        "max-error-rate-percent",
        "Max Error Rate (%)",
        Some(DEFAULT_PRODUCTION_VERIFY_MAX_ERROR_RATE_PERCENT),
        Some(0.0),
        Some(100.0),
        false,
    )?
    .unwrap_or(DEFAULT_PRODUCTION_VERIFY_MAX_ERROR_RATE_PERCENT);

    let max_p99_latency_ms = read_optional_f64(
        args,
        "max-p99-latency-ms",
        "Max P99 Latency (ms)",
        None,
        Some(0.0),
        None,
        true,
    )?;

    let max_exception_rate_percent = read_optional_f64(
        args,
        "max-exception-rate-percent",
        "Max Exception Rate (%)",
        None,
        Some(0.0),
        Some(100.0),
        false,
    )?;

    let check_slos = read_bool(args, "check-slos");
    let max_slo_burn_rate = read_optional_f64(
        args,
        "max-slo-burn-rate",
        "Max SLO Burn Rate",
        Some(DEFAULT_PRODUCTION_VERIFY_MAX_SLO_BURN_RATE),
        Some(0.0),
        None,
        true,
    )?
    .unwrap_or(DEFAULT_PRODUCTION_VERIFY_MAX_SLO_BURN_RATE);

    let check_monitors = read_bool(args, "check-monitors");
    let allow_insufficient_data = read_bool(args, "allow-insufficient-data");

    Ok(ProductionHealthQuery {
        project_id: project_id.to_string(),
        service_id,
        window_minutes,
        baseline_version,
        canary_version,
        max_error_rate_percent,
        max_p99_latency_ms,
        max_exception_rate_percent,
        check_slos,
        max_slo_burn_rate,
        check_monitors,
        allow_insufficient_data,
    })
}

fn read_optional_str(args: &Map<String, Value>, key: &str, label: &str) -> Result<String, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s)) => Ok(s.trim().to_string()),
        _ => Err(format!("{label} must be text.")),
    }
}

fn read_bool(args: &Map<String, Value>, key: &str) -> bool {
    match args.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => {
            matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes")
        }
        _ => false,
    }
}

fn read_optional_u64(
    args: &Map<String, Value>,
    key: &str,
    label: &str,
    default: u64,
    min: u64,
    max: u64,
) -> Result<u64, String> {
    let val = match args.get(key) {
        None | Some(Value::Null) => return Ok(default),
        Some(Value::String(s)) if s.trim().is_empty() => return Ok(default),
        Some(Value::Number(n)) => n
            .as_u64()
            .ok_or_else(|| format!("{label} must be a whole number."))?,
        Some(Value::String(s)) => s
            .trim()
            .parse::<u64>()
            .map_err(|_| format!("{label} must be a whole number."))?,
        _ => return Err(format!("{label} must be a number.")),
    };
    if val < min {
        return Err(format!("{label} must be at least {min}."));
    }
    if val > max {
        return Err(format!("{label} must be at most {max}."));
    }
    Ok(val)
}

fn read_optional_f64(
    args: &Map<String, Value>,
    key: &str,
    label: &str,
    default: Option<f64>,
    min: Option<f64>,
    max: Option<f64>,
    exclusive_min: bool,
) -> Result<Option<f64>, String> {
    let num = match args.get(key) {
        None | Some(Value::Null) => return Ok(default),
        Some(Value::String(s)) if s.trim().is_empty() => return Ok(default),
        Some(Value::Number(n)) => n
            .as_f64()
            .ok_or_else(|| format!("{label} must be a valid number."))?,
        Some(Value::String(s)) => s
            .trim()
            .parse::<f64>()
            .map_err(|_| format!("{label} must be a valid number."))?,
        _ => return Err(format!("{label} must be a number.")),
    };
    if !num.is_finite() {
        return Err(format!("{label} must be a finite number."));
    }
    if let Some(lo) = min {
        if exclusive_min && num <= lo {
            return Err(format!("{label} must be greater than {lo}."));
        }
        if !exclusive_min && num < lo {
            return Err(format!("{label} must be at least {lo}."));
        }
    }
    if let Some(hi) = max {
        if num > hi {
            return Err(format!("{label} must be at most {hi}."));
        }
    }
    Ok(Some(num))
}

async fn read_snapshot_from_model_store(
    query: &ProductionHealthQuery,
    ctx: &ComponentRunContext<'_>,
) -> Result<ProductionHealthSnapshot, String> {
    let mut svc_query = Map::new();
    svc_query.insert("_id".to_string(), Value::String(query.service_id.clone()));
    let services = ctx
        .model_store
        .find_many("Service", ctx.principal, &svc_query, None, 1)
        .await
        .map_err(|e| format!("Could not read Service {}: {e}", query.service_id))?;
    let Some(service) = services.first() else {
        return Err(format!(
            "Service {} was not found in this project.",
            query.service_id
        ));
    };

    let service_name = service
        .get("name")
        .and_then(Value::as_str)
        .map(ToString::to_string);

    let mut monitors = Vec::new();
    if query.check_monitors {
        let mut mon_query = Map::new();
        mon_query.insert(
            "serviceId".to_string(),
            Value::String(query.service_id.clone()),
        );
        let mon_rows = ctx
            .model_store
            .find_many("Monitor", ctx.principal, &mon_query, None, 100)
            .await
            .unwrap_or_default();
        for mon in mon_rows {
            let name = mon
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Monitor")
                .to_string();
            let status_name = mon
                .get("currentMonitorStatus")
                .and_then(|s| s.get("name"))
                .and_then(Value::as_str)
                .or_else(|| mon.get("currentMonitorStatusName").and_then(Value::as_str))
                .unwrap_or("Operational")
                .to_string();
            let is_operational = mon
                .get("currentMonitorStatus")
                .and_then(|s| s.get("isOperationalState"))
                .and_then(Value::as_bool)
                .unwrap_or_else(|| status_name.eq_ignore_ascii_case("Operational"));
            monitors.push(MonitorObservation {
                name,
                status_name,
                is_operational,
            });
        }
    }

    let mut slos = Vec::new();
    if query.check_slos {
        let mut slo_query = Map::new();
        slo_query.insert(
            "serviceId".to_string(),
            Value::String(query.service_id.clone()),
        );
        let slo_rows = ctx
            .model_store
            .find_many(
                "ServiceLevelObjective",
                ctx.principal,
                &slo_query,
                None,
                100,
            )
            .await
            .unwrap_or_default();
        for slo in slo_rows {
            let name = slo
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("SLO")
                .to_string();
            let burn_rate = slo
                .get("currentBurnRate")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let deployment_frozen = slo
                .get("isDeploymentFrozen")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            slos.push(SloObservation {
                name,
                burn_rate,
                deployment_frozen,
            });
        }
    }

    Ok(ProductionHealthSnapshot {
        service_name,
        service: None,
        baseline: None,
        canary: None,
        slos,
        monitors,
    })
}

struct EvaluationOutput {
    is_healthy: bool,
    health_score: u64,
    verdict: &'static str,
    summary: String,
    metrics: Value,
    mode: &'static str,
    breaches: Vec<Value>,
}

fn evaluate_snapshot(
    query: &ProductionHealthQuery,
    snapshot: &ProductionHealthSnapshot,
) -> EvaluationOutput {
    let is_canary = query.baseline_version.is_some() && query.canary_version.is_some();
    let mode = if is_canary {
        "canary"
    } else {
        "single-service"
    };
    let service_label = snapshot
        .service_name
        .as_deref()
        .unwrap_or(&query.service_id);

    let mut breaches: Vec<Value> = Vec::new();
    let mut penalty: u64 = 0;
    let mut insufficient_data = false;

    if is_canary {
        match (&snapshot.baseline, &snapshot.canary) {
            (Some(base), Some(canary)) if base.span_count > 0 && canary.span_count > 0 => {
                let err_delta = canary.error_rate_percent - base.error_rate_percent;
                if canary.error_rate_percent > query.max_error_rate_percent || err_delta > 2.0 {
                    penalty = penalty.saturating_add(40);
                    breaches.push(json!({
                        "kind": "CanaryErrorRateRegression",
                        "message": format!(
                            "Canary error rate {:.2}% exceeded baseline {:.2}% (limit {:.2}%).",
                            canary.error_rate_percent, base.error_rate_percent, query.max_error_rate_percent
                        ),
                        "observed": canary.error_rate_percent,
                        "baseline": base.error_rate_percent,
                        "threshold": query.max_error_rate_percent,
                    }));
                }
                if let Some(max_p99) = query.max_p99_latency_ms {
                    if canary.p99_latency_ms > max_p99 {
                        penalty = penalty.saturating_add(25);
                        breaches.push(json!({
                            "kind": "CanaryLatencyRegression",
                            "message": format!(
                                "Canary p99 latency {:.1}ms exceeded limit {:.1}ms (baseline {:.1}ms).",
                                canary.p99_latency_ms, max_p99, base.p99_latency_ms
                            ),
                            "observed": canary.p99_latency_ms,
                            "baseline": base.p99_latency_ms,
                            "threshold": max_p99,
                        }));
                    }
                } else if base.p99_latency_ms > 0.0
                    && canary.p99_latency_ms > base.p99_latency_ms * 1.5
                {
                    penalty = penalty.saturating_add(25);
                    breaches.push(json!({
                        "kind": "CanaryLatencyRegression",
                        "message": format!(
                            "Canary p99 latency {:.1}ms regressed >50% over baseline {:.1}ms.",
                            canary.p99_latency_ms, base.p99_latency_ms
                        ),
                        "observed": canary.p99_latency_ms,
                        "baseline": base.p99_latency_ms,
                    }));
                }
                if let Some(max_exc) = query.max_exception_rate_percent {
                    if canary.exception_rate_percent > max_exc {
                        penalty = penalty.saturating_add(25);
                        breaches.push(json!({
                            "kind": "CanaryExceptionRateRegression",
                            "message": format!(
                                "Canary exception rate {:.2}% exceeded limit {:.2}%.",
                                canary.exception_rate_percent, max_exc
                            ),
                            "observed": canary.exception_rate_percent,
                            "threshold": max_exc,
                        }));
                    }
                }
            }
            _ => {
                insufficient_data = true;
            }
        }
    } else {
        match &snapshot.service {
            Some(svc) if svc.span_count > 0 => {
                if svc.error_rate_percent > query.max_error_rate_percent {
                    penalty = penalty.saturating_add(40);
                    breaches.push(json!({
                        "kind": "ErrorRateBreach",
                        "message": format!(
                            "Span error rate {:.2}% exceeded maximum {:.2}%.",
                            svc.error_rate_percent, query.max_error_rate_percent
                        ),
                        "observed": svc.error_rate_percent,
                        "threshold": query.max_error_rate_percent,
                    }));
                }
                if let Some(max_p99) = query.max_p99_latency_ms {
                    if svc.p99_latency_ms > max_p99 {
                        penalty = penalty.saturating_add(25);
                        breaches.push(json!({
                            "kind": "LatencyBreach",
                            "message": format!(
                                "P99 latency {:.1}ms exceeded maximum {:.1}ms.",
                                svc.p99_latency_ms, max_p99
                            ),
                            "observed": svc.p99_latency_ms,
                            "threshold": max_p99,
                        }));
                    }
                }
                if let Some(max_exc) = query.max_exception_rate_percent {
                    if svc.exception_rate_percent > max_exc {
                        penalty = penalty.saturating_add(25);
                        breaches.push(json!({
                            "kind": "ExceptionRateBreach",
                            "message": format!(
                                "Exception rate {:.2}% exceeded maximum {:.2}%.",
                                svc.exception_rate_percent, max_exc
                            ),
                            "observed": svc.exception_rate_percent,
                            "threshold": max_exc,
                        }));
                    }
                }
            }
            _ => {
                if (!query.check_monitors && !query.check_slos)
                    || (snapshot.monitors.is_empty() && snapshot.slos.is_empty())
                {
                    insufficient_data = true;
                }
            }
        }
    }

    if query.check_slos {
        for slo in &snapshot.slos {
            if slo.deployment_frozen {
                penalty = penalty.saturating_add(35);
                breaches.push(json!({
                    "kind": "SloDeploymentFreeze",
                    "message": format!("SLO \"{}\" has frozen deployments.", slo.name),
                    "slo": slo.name,
                }));
            } else if slo.burn_rate > query.max_slo_burn_rate {
                penalty = penalty.saturating_add(30);
                breaches.push(json!({
                    "kind": "SloBurnRateBreach",
                    "message": format!(
                        "SLO \"{}\" burn rate {:.2} exceeded limit {:.2}.",
                        slo.name, slo.burn_rate, query.max_slo_burn_rate
                    ),
                    "observed": slo.burn_rate,
                    "threshold": query.max_slo_burn_rate,
                }));
            }
        }
    }

    if query.check_monitors {
        for mon in &snapshot.monitors {
            if !mon.is_operational {
                penalty = penalty.saturating_add(35);
                breaches.push(json!({
                    "kind": "MonitorUnhealthy",
                    "message": format!(
                        "Monitor \"{}\" is {} (not operational).",
                        mon.name, mon.status_name
                    ),
                    "monitor": mon.name,
                    "status": mon.status_name,
                }));
            }
        }
    }

    let metrics = json!({
        "windowMinutes": query.window_minutes,
        "baselineVersion": query.baseline_version,
        "canaryVersion": query.canary_version,
        "service": snapshot.service.as_ref().map(cohort_json),
        "baseline": snapshot.baseline.as_ref().map(cohort_json),
        "canary": snapshot.canary.as_ref().map(cohort_json),
        "slosChecked": snapshot.slos.len(),
        "monitorsChecked": snapshot.monitors.len(),
    });

    if !breaches.is_empty() {
        let health_score = 100u64.saturating_sub(penalty);
        let summary = format!(
            "Service {service_label} regressed with {} breach(es) over the last {} minute(s).",
            breaches.len(),
            query.window_minutes
        );
        return EvaluationOutput {
            is_healthy: false,
            health_score,
            verdict: "Regressed",
            summary,
            metrics,
            mode,
            breaches,
        };
    }

    if insufficient_data {
        let summary = format!(
            "Insufficient telemetry data for service {service_label} over the last {} minute(s).",
            query.window_minutes
        );
        if query.allow_insufficient_data {
            return EvaluationOutput {
                is_healthy: true,
                health_score: 100,
                verdict: "InsufficientData",
                summary,
                metrics,
                mode,
                breaches,
            };
        }
        breaches.push(json!({
            "kind": "InsufficientData",
            "message": summary,
        }));
        return EvaluationOutput {
            is_healthy: false,
            health_score: 0,
            verdict: "InsufficientData",
            summary,
            metrics,
            mode,
            breaches,
        };
    }

    let summary = format!(
        "Service {service_label} passed all {mode} health checks over the last {} minute(s).",
        query.window_minutes
    );
    EvaluationOutput {
        is_healthy: true,
        health_score: 100,
        verdict: "Healthy",
        summary,
        metrics,
        mode,
        breaches,
    }
}

fn cohort_json(c: &CohortMetrics) -> Value {
    json!({
        "spanCount": c.span_count,
        "errorRatePercent": c.error_rate_percent,
        "p99LatencyMs": c.p99_latency_ms,
        "exceptionRatePercent": c.exception_rate_percent,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_step_context::StepHarness;

    #[derive(Debug)]
    struct StaticReader(ProductionHealthSnapshot);

    #[async_trait]
    impl ProductionHealthReader for StaticReader {
        async fn read_health(
            &self,
            _query: &ProductionHealthQuery,
        ) -> Result<ProductionHealthSnapshot, WorkflowError> {
            Ok(self.0.clone())
        }
    }

    #[tokio::test]
    async fn routes_healthy_and_regressed_based_on_error_rate_and_monitors() {
        let mut harness = StepHarness::new();
        let service_id = Uuid::new_v4().to_string();

        let healthy_reader = StaticReader(ProductionHealthSnapshot {
            service_name: Some("checkout".to_string()),
            service: Some(CohortMetrics {
                span_count: 500,
                error_rate_percent: 0.4,
                p99_latency_ms: 120.0,
                exception_rate_percent: 0.1,
            }),
            monitors: vec![MonitorObservation {
                name: "API".to_string(),
                status_name: "Operational".to_string(),
                is_operational: true,
            }],
            ..Default::default()
        });

        let args = json!({
            "service-id": service_id,
            "window-minutes": 15,
            "max-error-rate-percent": 2.0,
            "max-p99-latency-ms": 500,
            "check-monitors": true
        })
        .as_object()
        .cloned()
        .unwrap_or_default();

        let ok_out =
            run_verify_production_health(&args, Some(&healthy_reader), &mut harness.context())
                .await
                .unwrap_or_else(|e| ComponentRunOutcome::ok("err", json!({ "e": e.to_string() })));
        assert_eq!(ok_out.execute_port, "healthy");
        assert_eq!(ok_out.return_values["verdict"], json!("Healthy"));
        assert_eq!(ok_out.return_values["health-score"], json!(100));

        let bad_reader = StaticReader(ProductionHealthSnapshot {
            service_name: Some("checkout".to_string()),
            service: Some(CohortMetrics {
                span_count: 500,
                error_rate_percent: 8.5,
                p99_latency_ms: 820.0,
                exception_rate_percent: 0.1,
            }),
            monitors: vec![MonitorObservation {
                name: "API".to_string(),
                status_name: "Offline".to_string(),
                is_operational: false,
            }],
            ..Default::default()
        });

        let reg_out =
            run_verify_production_health(&args, Some(&bad_reader), &mut harness.context())
                .await
                .unwrap_or_else(|e| ComponentRunOutcome::ok("err", json!({ "e": e.to_string() })));
        assert_eq!(reg_out.execute_port, "regressed");
        assert_eq!(reg_out.return_values["verdict"], json!("Regressed"));
        assert_eq!(
            reg_out.return_values["breaches"]
                .as_array()
                .map_or(0, <[_]>::len),
            3
        );
    }
}
